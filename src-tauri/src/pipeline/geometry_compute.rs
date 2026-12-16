//! Shared dispatch for training free-space maps and post-training vote
//! computation. It changes only the implementation of a deterministic
//! geometry algorithm, not the checkpoint/recipe/auto-retry identities.
use super::geometry_supervision as supervision;
use super::run_observation::{Backend, Fact, FallbackReason, Work, WorkTimer};
use crate::{
    engines::{
        gpu_selection::{self, GpuDeviceOption, NativePlatform, ResolvedHardwarePlan},
        EnginePaths,
    },
    error::{Result, SplatError},
    pipeline::runner::application_activity::ApplicationActivity,
    process::{
        ProcessManager, ProcessObserver, ProcessOutput, ProcessSpec, ProcessStream, ProcessUpdate,
    },
    reconstruction::geometry::{self, Calibration, View},
};
use ooo_splat_inference::{
    self as inference, geometry_core as core,
    geometry_job::{self as job, AdapterBinding, Fallback, Operation, Output},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use supervision::{capability::ComputeBackend, MogeFailure, MogeFailureKind};

#[derive(Clone, Default)]
pub(crate) struct Context {
    pub(super) selected: Option<gpu_selection::GpuDeviceOption>,
    pub(super) policy: Option<inference::geometry_schedule::Policy>,
    pub(super) resource_manifest: Option<PathBuf>,
    backend: Option<ComputeBackend>,
    resource_sha256: Option<String>,
    selection: Option<gpu_selection::GpuSelection>,
    metal_brush: Option<PathBuf>,
    adapter: Option<AdapterBinding>,
    memory_mb: Option<u64>,
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SavedBinding {
    version: u32,
    selection_id: String,
    brush_device: String,
    adapter: AdapterBinding,
}
impl SavedBinding {
    fn matches(&self, plan: &ResolvedHardwarePlan) -> bool {
        self.version == job::VERSION
            && self.adapter.registry_id.is_none()
            && self.selection_id == plan.selection.local_device_id
            && self.brush_device == plan.brush_device
            && self.adapter.name == plan.device_name
            && self.adapter.kind == format!("{:?}", plan.selection.device_kind)
    }
}
pub(super) fn verify_saved_binding(path: &Path, plan: &ResolvedHardwarePlan) -> Result<()> {
    let file = std::fs::File::open(path)?;
    if file.metadata()?.len() <= 8192
        && serde_json::from_reader::<_, SavedBinding>(file)?.matches(plan)
    {
        return Ok(());
    }
    Err(geometry::invalid("Unrecognized saved geometry binding"))
}

impl Context {
    pub async fn resolve(
        engines: &EnginePaths,
        hardware: Option<ResolvedHardwarePlan>,
        root: &Path,
        checkpoint: &supervision::GeometryCheckpoint,
    ) -> Self {
        let mut context = Self {
            resource_manifest: supervision::local_manifest(&engines.brush),
            backend: checkpoint.compute_backend,
            resource_sha256: checkpoint.resource_sha256.clone(),
            ..Self::default()
        };
        let Some(plan) = hardware else {
            return context;
        };
        let mut selected = gpu_selection::selected_device(engines, &plan).await;
        if selected.is_none()
            && checkpoint.raw.is_some()
            && context.backend == Some(ComputeBackend::Webgpu)
            && NativePlatform::current().is_some()
        {
            // A cold publication can reach this point without engine admission.
            // Only missing votes need a fresh inventory. Never restore an old
            // Metal registry ID or guess an adapter from device-binding.json.
            selected = gpu_selection::inventory(engines, false)
                .await
                .ok()
                .and_then(|inventory| inventory.find(&plan.selection).cloned())
                .filter(|device| {
                    device.name == plan.device_name && device.vendor == plan.device_vendor
                });
        }
        if NativePlatform::current() == Some(NativePlatform::Apple) {
            selected = selected.filter(|device| device.matches_metal_plan(&plan));
            if selected.is_some() {
                context.metal_brush = Some(engines.brush.clone());
            }
        }
        let mut adapter = selected.as_ref().and_then(|d| d.geometry_adapter.clone());
        // Windows publish-only continuation skips Brush/COLMAP probing.
        // Preserve the private binding from the original run instead of
        // requiring those engines again. The worker re-enumerates and verifies
        // the physical device before doing any compute. This optional local
        // evidence is not part of the training recipe or artifact identity.
        if let Some(path) = cfg!(windows)
            .then(|| {
                supervision::owned(root, Path::new("work/geometry-compute/device-binding.json"))
                    .ok()
            })
            .flatten()
        {
            if let Some(binding) = adapter.as_ref() {
                let record = SavedBinding {
                    version: job::VERSION,
                    selection_id: plan.selection.local_device_id.clone(),
                    brush_device: plan.brush_device.clone(),
                    adapter: binding.clone(),
                };
                if tokio::fs::create_dir_all(path.parent().unwrap())
                    .await
                    .is_ok()
                {
                    let _ = crate::project::manager::atomic_write_json(&path, &record).await;
                }
            } else if tokio::fs::metadata(&path)
                .await
                .is_ok_and(|m| m.len() <= 8192)
            {
                if let Ok(bytes) = tokio::fs::read(&path).await {
                    if let Ok(record) = serde_json::from_slice::<SavedBinding>(&bytes) {
                        if record.matches(&plan) {
                            adapter = Some(record.adapter);
                        }
                    }
                }
            }
        }
        context.selected = selected;
        context.selection = Some(plan.selection);
        context.adapter = adapter;
        if plan.selection_confidence != gpu_selection::SelectionConfidence::Ordered {
            context.memory_mb = plan.brush_total_memory_mb;
        }
        context
    }

    pub(super) async fn recheck_metal(
        &self,
        manifest: &Path,
        sha: &str,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<()> {
        let changed = || geometry::invalid("Frozen Metal resource or device identity changed");
        let brush = self.metal_brush.as_ref().ok_or_else(changed)?;
        if self.resource_sha256.as_deref() != Some(sha)
            || self
                .resource_manifest
                .as_deref()
                .ok_or_else(changed)?
                .canonicalize()?
                != manifest.canonicalize()?
        {
            return Err(changed());
        }
        supervision::verify_pack(manifest, sha, cancel).await?;
        let resources = supervision::read_resource_manifest(manifest).map_err(error)?;
        if !supervision::native_gpu_locked(manifest, &resources, sha)
            || supervision::hash(brush, cancel).await? != resources.brush_sha256
        {
            return Err(changed());
        }
        geometry::cancelled(cancel)
    }
}

fn reliable_vote_views<'a>(calibrations: impl Iterator<Item = &'a Calibration>) -> u64 {
    calibrations
        .filter(|c| core::calibration_valid(**c) && c.confidence >= core::RELIABLE_CONFIDENCE)
        .count() as u64
}

fn error(e: Box<dyn std::error::Error + Send + Sync>) -> SplatError {
    match e.downcast::<core::Error>() {
        Ok(e) => (*e).into(),
        Err(e) => match e.downcast::<std::io::Error>() {
            Ok(e) => SplatError::Io(*e),
            Err(e) => geometry::invalid(&format!("Geometry compute: {e}")),
        },
    }
}
fn relative(root: &Path, path: &Path) -> Result<PathBuf> {
    if let Ok(relative) = path.strip_prefix(root) {
        return Ok(relative.to_owned());
    }
    // PreparedGeometry::verify returns a canonical path. Windows may give
    // it a verbatim prefix even though ProjectPaths retains its original
    // spelling. Only accept that spelling of the same trusted root; do not
    // canonicalise an arbitrary supplied child through a symlink.
    let canonical_root = root.canonicalize()?;
    path.strip_prefix(canonical_root)
        .map(Path::to_owned)
        .map_err(|_| geometry::invalid("Geometry compute path outside project"))
}
fn budget(memory: Option<u64>) -> u64 {
    memory
        .filter(|m| *m > 0)
        .map(|mb| mb.saturating_mul(1024 * 1024) / 8)
        .unwrap_or(128 * 1024 * 1024)
        .min(job::MAX_BUDGET)
}

fn native_budget(total: Option<u64>, available: Option<u64>) -> Option<u64> {
    const UNKNOWN: u64 = 32 * 1024 * 1024;
    // Keep explicit GPU buffers below 1/32 of physical memory and 1/8 of
    // currently available RAM after reserving a GiB for the system.
    let cap = total
        .map_or(UNKNOWN, |bytes| bytes / 32)
        .min(available.map_or(UNKNOWN, |bytes| bytes.saturating_sub(1 << 30) / 8))
        .min(job::MAX_BUDGET);
    (cap >= job::MIN_BUDGET).then_some(cap)
}

pub(super) fn native_buffer_limit(device: &GpuDeviceOption) -> Option<u64> {
    let mut system = sysinfo::System::new();
    system.refresh_memory_specifics(sysinfo::MemoryRefreshKind::nothing().with_ram());
    let ram = system.total_memory();
    let total = match device.device_kind {
        gpu_selection::BrushDeviceKind::IntegratedGpu => (ram > 0).then_some(ram),
        gpu_selection::BrushDeviceKind::DiscreteGpu => device
            .total_memory_mb
            .filter(|mb| {
                *mb > 0
                    && device.selection_confidence
                        == gpu_selection::SelectionConfidence::PciIdentity
            })
            .and_then(|mb| mb.checked_mul(1024 * 1024)),
    };
    native_budget(total, (ram > 0).then(|| system.available_memory()))
}

/// The same gate is applied to the bounded capability fixture and to both
/// real operations. MoGe's independent provider does not participate here.
fn native_compute_enabled(
    platform: NativePlatform,
    resources: &inference::Resources,
    locked: bool,
) -> bool {
    locked
        && supervision::native_pack(platform, resources)
        && job::supports_views(resources.geometry_compute_protocol, true, true)
}

pub(super) fn native_compute_adapter<'a>(
    selected: &'a GpuDeviceOption,
    resources: &inference::Resources,
    locked: bool,
) -> Option<&'a AdapterBinding> {
    let platform = NativePlatform::current()?;
    if !native_compute_enabled(platform, resources, locked) {
        return None;
    }
    let (_, adapter) = platform.target(selected)?;
    Some(adapter)
}

fn use_gpu(backend: Option<ComputeBackend>, windows: bool) -> bool {
    match backend {
        Some(ComputeBackend::Cpu) => false,
        Some(ComputeBackend::Webgpu) => true,
        None => windows,
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkerFallback {
    event: String,
    version: u32,
    job_id: String,
    reason: Fallback,
}
fn fallback_for(output: &ProcessOutput, id: &str) -> Option<Fallback> {
    if output.success
        || output.exit_code != Some(job::FALLBACK_EXIT)
        || output.termination.exit_code != Some(job::FALLBACK_EXIT)
        || output.termination.signal.is_some()
        || output.termination.abnormal()
    {
        return None;
    }
    let last = output.stderr.lines().rfind(|v| !v.trim().is_empty())?;
    let parsed: WorkerFallback = serde_json::from_str(last).ok()?;
    (parsed.event == "geometryFallback" && parsed.version == job::VERSION && parsed.job_id == id)
        .then_some(parsed.reason)
}
fn worker_io_failure(output: &ProcessOutput, id: &str, op: &str) -> Option<SplatError> {
    if output.success
        || output.exit_code != Some(1)
        || output.termination.exit_code != Some(1)
        || output.termination.abnormal()
        || output.termination.signal.is_some()
    {
        return None;
    }
    for line in output
        .stderr
        .lines()
        .rev()
        .filter(|line| line.len() <= 2048)
    {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if value["event"] == "geometryIoFailure"
            && value["version"] == job::VERSION
            && value["jobId"] == id
        {
            let code = i32::try_from(value["osError"].as_i64()?).ok()?;
            return Some(
                SplatError::Io(std::io::Error::from_raw_os_error(code))
                    .with_io_diagnostic(format!("geometry_compute_operation={op}; worker_exit=1")),
            );
        }
    }
    None
}
fn unavailable_resource(e: &(dyn std::error::Error + 'static)) -> bool {
    e.downcast_ref::<std::io::Error>().is_some_and(|io| {
        io.kind() == std::io::ErrorKind::NotFound
            || (io.kind() == std::io::ErrorKind::InvalidData && io.raw_os_error().is_none())
    }) || e
        .downcast_ref::<serde_json::Error>()
        .is_some_and(|json| json.is_syntax() || json.is_data() || json.is_eof())
}

fn observer(id: String, total: u64, activity: Option<Arc<ApplicationActivity>>) -> ProcessObserver {
    let last = Mutex::new(0u64);
    Arc::new(move |update| {
        if let ProcessUpdate::Line {
            stream: ProcessStream::Stdout,
            line,
        } = update
        {
            if line.len() > 2048 {
                return;
            }
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
                return;
            };
            if v["version"] != job::VERSION || v["jobId"] != id {
                return;
            }
            if v["event"] == "geometryActivity" {
                // Decode, planning and guard counts use different domains.
                // They are activity, never completed maps / Gaussian rows.
                if let Some(a) = &activity {
                    a.touch();
                }
                return;
            }
            if v["event"] != "geometryProgress" || v["total"] != total {
                return;
            }
            let Some(current) = v["current"].as_u64().filter(|n| (1..=total).contains(n)) else {
                return;
            };
            let mut last = last.lock().unwrap_or_else(|p| p.into_inner());
            if current > *last {
                *last = current;
                if let Some(a) = &activity {
                    a.update(current, total);
                }
            }
        }
    })
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct FallbackRecord {
    version: u32,
    identity: String,
    reason: Fallback,
}

struct Completed {
    plan: Option<String>,
    output: Output,
    directory: PathBuf,
}

type Attempt<T> = Result<std::result::Result<T, MogeFailure>>;

fn isolated(detail: impl Into<String>) -> MogeFailure {
    MogeFailure {
        kind: MogeFailureKind::GeometryComputeFailed,
        detail: detail.into(),
    }
}

fn reference_limit(error: &(dyn std::error::Error + 'static)) -> Option<MogeFailure> {
    match error.downcast_ref::<core::Error>() {
        Some(core::Error::Invalid(message))
            if matches!(
                message.as_str(),
                "Geometry scratch size limit"
                    | "Geometry point scratch limit"
                    | "Geometry vote size overflow"
                    | "Geometry guard size overflow"
            ) =>
        {
            Some(isolated(message.clone()))
        }
        _ => None,
    }
}

fn unavailable_adapter(
    context: &Context,
    reason: &str,
) -> std::result::Result<Option<Completed>, MogeFailure> {
    if context.backend == Some(ComputeBackend::Webgpu) {
        if let Some(selection) = &context.selection {
            supervision::capability::invalidate(selection);
        }
        Err(isolated(reason))
    } else {
        Ok(None)
    }
}

fn operational_evidence(line: &str) -> bool {
    let s = line.to_ascii_lowercase();
    [
        "geometryiofailure",
        "permission denied",
        "access denied",
        "access is denied",
        "disk full",
        "disk is full",
        "no space left",
        "os error",
        "i/o error",
        "no such file",
        "file not found",
        "failed to open",
        "identity mismatch",
        "resource manifest",
        "hash mismatch",
        "sha256 mismatch",
        "input changed",
        "sharing violation",
        "checksum mismatch",
    ]
    .iter()
    .any(|word| s.contains(word))
}
fn cpu_path(log: &Path, op: &str, reason: &str, activity: Option<&ApplicationActivity>) {
    supervision::log(log, format!("{op} backend=cpu reason={reason}"));
    if let Some(activity) = activity {
        activity.log("几何计算使用 CPU 兼容路径".into());
    }
}
#[allow(clippy::too_many_arguments)]
async fn try_gpu(
    context: &Context,
    root: &Path,
    dataset: &Path,
    views: &[View],
    cal: &BTreeMap<String, Calibration>,
    operation: Operation,
    logs: &Path,
    process: &ProcessManager,
    activity: Option<Arc<ApplicationActivity>>,
) -> Attempt<Option<Completed>> {
    let cancel = process.child_token();
    let log = logs.join("geometry.log");
    let op = operation.name();
    let use_cpu = |reason: &str| {
        if op == "free_space" {
            if let Some(fallback) = FallbackReason::from_code(reason) {
                process.observe_fact(Fact::Fallback(Work::FreeSpace, fallback));
            }
        }
        cpu_path(&log, op, reason, activity.as_deref());
    };
    geometry::cancelled(&cancel)?;
    if !use_gpu(context.backend, cfg!(windows)) {
        return Ok(Ok(None));
    }
    let metal = NativePlatform::current() == Some(NativePlatform::Apple);
    let unconfirmed = |reason: &str| {
        if metal || (!cfg!(windows) && op == "free_space") {
            // A changed binding must never authorize a replacement device.
            // On Metal, only missing auxiliary evidence on the original
            // Brush device is recoverable, after an independent recheck.
            Err(geometry::invalid("Missing frozen native geometry binding"))
        } else {
            Ok(unavailable_adapter(context, reason))
        }
    };
    let Some(adapter) = context.adapter.clone() else {
        if context.backend != Some(ComputeBackend::Webgpu) {
            use_cpu("adapter_unconfirmed");
        }
        return unconfirmed("adapter_unconfirmed");
    };
    if cfg!(windows) && adapter.backend != "Vulkan" {
        if context.backend != Some(ComputeBackend::Webgpu) {
            use_cpu("backend_not_validated");
        }
        return Ok(unavailable_adapter(context, "backend_not_validated"));
    }
    let Some(manifest) = context.resource_manifest.clone() else {
        if !cfg!(windows) {
            return unconfirmed("worker_unavailable");
        }
        if context.backend == Some(ComputeBackend::Webgpu) {
            return Err(geometry::invalid(
                "Frozen geometry compute resources are unavailable",
            ));
        }
        use_cpu("worker_unavailable");
        return Ok(Ok(None));
    };
    let manifest_copy = manifest.clone();
    let policy = context.policy;
    let erp = cal.values().any(|c| c.erp_parent.is_some());
    let resource = supervision::blocking(move || {
        let resources = match supervision::read_resource_manifest(&manifest_copy) {
            Ok(r) => r,
            Err(e) if unavailable_resource(&*e) => return Ok(None),
            Err(e) => return Err(error(e)),
        };
        if !job::supports_views(resources.geometry_compute_protocol, policy.is_some(), erp) {
            return Ok(None);
        }
        let root = manifest_copy
            .parent()
            .ok_or_else(|| geometry::invalid("Missing geometry compute resources"))?;
        let worker = match resources.verify_asset(root, &resources.worker) {
            Ok(p) => p,
            Err(e) if unavailable_resource(&*e) => return Ok(None),
            Err(e) => return Err(error(e)),
        };
        Ok(Some((worker, resources)))
    })
    .await?;
    let Some((worker, resources)) = resource else {
        if !cfg!(windows) {
            return unconfirmed("worker_protocol_unavailable");
        }
        if context.backend == Some(ComputeBackend::Webgpu) {
            return Err(geometry::invalid(
                "Frozen geometry compute worker is unavailable",
            ));
        }
        use_cpu("worker_protocol_unavailable");
        return Ok(Ok(None));
    };
    let (budget, native_sha) =
        if cfg!(windows) {
            (budget(context.memory_mb), None)
        } else {
            let resource_sha256 = supervision::hash(&manifest, &cancel).await?;
            if context.resource_sha256.as_deref() != Some(resource_sha256.as_str()) {
                return unconfirmed("resource_identity_changed");
            }
            let locked = supervision::native_gpu_locked(&manifest, &resources, &resource_sha256);
            if metal
                && native_compute_enabled(NativePlatform::Apple, &resources, locked)
                && context
                    .selected
                    .as_ref()
                    .is_some_and(|d| NativePlatform::Apple.missing_registry(d))
            {
                context
                    .recheck_metal(&manifest, &resource_sha256, &cancel)
                    .await?;
                return Ok(unavailable_adapter(context, "adapter_unconfirmed"));
            }
            let Some(selected) = context.selected.as_ref().filter(|device| {
                native_compute_adapter(device, &resources, locked) == Some(&adapter)
            }) else {
                return unconfirmed("native_compute_unavailable");
            };
            (
                native_buffer_limit(selected).unwrap_or(0),
                Some(resource_sha256),
            )
        };
    if budget < job::MIN_BUDGET {
        if let Some(sha) = native_sha.as_deref().filter(|_| metal) {
            context.recheck_metal(&manifest, sha, &cancel).await?;
            return Ok(unavailable_adapter(context, "insufficient_buffer_budget"));
        }
        return Ok(Err(isolated("insufficient_buffer_budget")));
    }
    if !core::multiple_reliable_sources(cal.values()) {
        use_cpu("insufficient_reliable_views");
        return Ok(Ok(None));
    }
    let resource_sha256 = match native_sha {
        Some(sha) => sha,
        None => supervision::hash(&manifest, &cancel).await?,
    };
    let dataset_relative = relative(root, dataset)?;
    let views_copy = views.to_vec();
    let cal_copy = cal.clone();
    let project = root.to_owned();
    let relative_copy = dataset_relative.clone();
    let token = cancel.clone();
    let inputs = supervision::blocking(move || {
        let mut items = Vec::with_capacity(views_copy.len());
        for view in views_copy {
            geometry::cancelled(&token)?;
            let path = supervision::owned(
                &project,
                &relative_copy.join("depths").join(view.depth_name()),
            )?;
            let hash = crate::video::panorama::fingerprint_cancellable(&path, &token)?;
            let c = *cal_copy
                .get(&view.key())
                .ok_or_else(|| geometry::invalid("Missing geometry calibration"))?;
            items.push(job::ComputeView::new(&view, c, hash));
        }
        Ok(items)
    })
    .await?;
    let request = job::Request {
        policy,
        version: job::VERSION,
        job_id: uuid::Uuid::new_v4().to_string(),
        resource_manifest: manifest,
        resource_sha256,
        project_root: root.to_owned(),
        dataset_relative,
        views: inputs,
        device: adapter,
        budget_bytes: budget,
        operation,
    };
    let base = supervision::owned(root, Path::new("work/geometry-compute"))?;
    tokio::fs::create_dir_all(&base).await?;
    // Only legacy Windows work can have saved per-operation CPU fallbacks.
    // A Metal registry ID belongs to a live request, never a cache key.
    if context.backend.is_none() {
        let mut identity = inference::identity(&(
            job::VERSION,
            &request.resource_sha256,
            &request.dataset_relative,
            &request.views,
            &request.device,
            &request.operation,
            budget,
        ))
        .map_err(error)?;
        if let Some(policy) = policy {
            identity = inference::identity(&(identity, policy)).map_err(error)?;
        }
        let fallback_path = supervision::owned(
            root,
            &Path::new("work/geometry-compute").join(format!("fallback-{identity}.json")),
        )?;
        if let Ok(bytes) = tokio::fs::read(&fallback_path).await {
            if serde_json::from_slice::<FallbackRecord>(&bytes)
                .is_ok_and(|r| r.version == job::VERSION && r.identity == identity)
            {
                use_cpu("saved_compute_fallback");
                return Ok(Ok(None));
            }
        }
    }
    let total = match &request.operation {
        Operation::FreeSpace => views.len() as u64,
        Operation::Votes { count, .. } => *count,
    };
    {
        geometry::cancelled(&cancel)?;
        let directory = request.directory().map_err(error)?;
        tokio::fs::create_dir(&directory).await?;
        let path = directory.join("request.json");
        crate::project::manager::atomic_write_json(&path, &request).await?;
        let timer = (op == "free_space").then(|| WorkTimer::new(process, Work::FreeSpace));
        let mut observe = observer(request.job_id.clone(), total, activity.clone());
        if let Some(t) = &timer {
            observe = t.observer(observe);
        }
        let operational = Arc::new(Mutex::new(None::<String>));
        let observe: ProcessObserver = {
            let evidence = operational.clone();
            Arc::new(move |event| {
                if let ProcessUpdate::Line {
                    stream: ProcessStream::Stderr,
                    line,
                } = &event
                {
                    if operational_evidence(line) {
                        let mut saved = evidence.lock().unwrap_or_else(|p| p.into_inner());
                        if saved.is_none() {
                            *saved = Some(if crate::process::private_adapter_line(line) {
                                "GPU worker failed".into()
                            } else {
                                line.chars().take(2048).collect()
                            });
                        }
                    }
                }
                observe(event);
            })
        };
        let watch = metal.then(|| {
            let votes = matches!(request.operation, Operation::Votes { .. });
            let views = if votes {
                reliable_vote_views(views.iter().filter_map(|v| cal.get(&v.key())))
            } else {
                total
            };
            supervision::preflight::MetalWork::Geometry {
                job: request.job_id.clone(),
                votes,
                views,
                total,
            }
        });
        let output = supervision::preflight::run_worker(
            process,
            ProcessSpec {
                executable: worker.clone(),
                args: vec!["--geometry-request".into(), path.into_os_string()],
                working_directory: Some(directory.clone()),
                log_path: Some(logs.join("geometry-compute.log")),
                observer: Some(observe),
            },
            &[],
            watch,
        )
        .await?;
        geometry::cancelled(&cancel)?;
        let Some(output) = output else {
            if operational
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .is_some()
            {
                return Err(geometry::invalid(
                    "Metal geometry reported a resource or I/O failure",
                ));
            }
            verify_failure_inputs(context, &request, &cancel, true).await?;
            return Ok(unavailable_adapter(
                context,
                "Metal geometry worker stalled",
            ));
        };
        if output.success {
            if metal
                && operational
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .is_some()
            {
                return Err(geometry::invalid(
                    "Metal geometry reported a resource or I/O failure",
                ));
            }
            let copy = request.clone();
            let receipt = supervision::blocking(move || job::verify_receipt(&copy).map_err(error))
                .await
                .map_err(|e| e.in_geometry_operation(crate::error::GEOMETRY_COMPUTE_FAILURE))?;
            supervision::log(&log,format!("{op} backend=webgpu adapter={} elapsed_ms={} pairs={} corrected_pairs={} independent_corrections={} buffer_bytes={} dispatches={}",
                receipt.adapter,receipt.stats.elapsed_ms,receipt.stats.pairs,receipt.stats.corrected_pairs,
                receipt.stats.independent_corrections,receipt.stats.peak_buffer_bytes,receipt.stats.dispatches));
            if receipt.stats.dispatches > 0 {
                if op == "free_space" {
                    process.observe_fact(Fact::Verified(Work::FreeSpace, Backend::WebGpu));
                }
                if let Some(a) = &activity {
                    a.log(
                        if op == "free_space" {
                            "多视角自由空间使用 WebGPU 计算"
                        } else {
                            "多视角空域投票使用 WebGPU 计算"
                        }
                        .into(),
                    );
                }
            }
            supervision::log(
                &log,
                format!(
                    "{op} scheduling {}",
                    serde_json::to_string(&receipt.stats).unwrap_or_default()
                ),
            );
            return Ok(Ok(Some(Completed {
                plan: receipt.stats.plan_sha256,
                output: receipt.output,
                directory,
            })));
        }
        if let Some(error) = worker_io_failure(&output, &request.job_id, op) {
            return Err(error);
        }
        let detail = format!(
            "Geometry compute failed ({}): {}",
            output.termination,
            output.failure_detail()
        );
        if let Some(evidence) = operational.lock().unwrap_or_else(|p| p.into_inner()).take() {
            return Err(geometry::invalid(&format!("{detail}\n{evidence}")));
        }
        let reason = fallback_for(&output, &request.job_id);
        if op == "free_space" {
            if let Some(reason) =
                reason.and_then(|reason| FallbackReason::from_code(&format!("{reason:?}")))
            {
                process.observe_fact(Fact::Fallback(Work::FreeSpace, reason));
            }
        }
        let device_lost = output
            .stderr
            .lines()
            .any(|line| line.contains("Geometry compute GPU device lost"));
        if reason.is_none() && !output.termination.abnormal() && !device_lost {
            return Err(geometry::invalid(&detail)
                .in_geometry_operation(crate::error::GEOMETRY_COMPUTE_FAILURE));
        }
        // An abnormal process might not have reached its own input checks.
        // Establish the same request and locked-resource identities again
        // before authorizing isolation of the optional computation.
        verify_failure_inputs(context, &request, &cancel, metal).await?;
        if metal
            || matches!(
                reason,
                Some(Fallback::AdapterUnavailable | Fallback::AdapterUnconfirmed)
            )
            || device_lost
        {
            if let Some(selection) = &context.selection {
                supervision::capability::invalidate(selection);
            }
        }
        supervision::log(&log, &detail);
        Ok(Err(isolated(detail)))
    }
}

async fn verify_failure_inputs(
    context: &Context,
    request: &job::Request,
    cancel: &tokio_util::sync::CancellationToken,
    metal: bool,
) -> Result<()> {
    if metal {
        context
            .recheck_metal(&request.resource_manifest, &request.resource_sha256, cancel)
            .await?;
    } else {
        supervision::verify_pack(&request.resource_manifest, &request.resource_sha256, cancel)
            .await?;
    }
    let copy = request.clone();
    supervision::blocking(move || {
        copy.inputs().map_err(error)?;
        Ok(())
    })
    .await?;
    geometry::cancelled(cancel)
}

async fn install_free_space(
    root: &Path,
    dataset: &Path,
    directory: &Path,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<()> {
    let target = supervision::owned(root, &relative(root, dataset)?.join("free-space"))?;
    let output = supervision::owned(root, &relative(root, directory)?.join("output"))?;
    geometry::cancelled(cancel)?;
    match tokio::fs::symlink_metadata(&target).await {
        Ok(meta) if meta.is_dir() => {
            // Preserve interrupted work without exposing it as valid. Never
            // follow a stale nested path while writing the new maps.
            tokio::fs::rename(&target, directory.join("prior-free-space")).await?;
        }
        Ok(_) => return Err(geometry::invalid("Invalid free-space directory")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    geometry::cancelled(cancel)?;
    tokio::fs::rename(&output, &target).await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn free_space(
    context: &Context,
    root: &Path,
    dataset: &Path,
    views: Vec<View>,
    cal: BTreeMap<String, Calibration>,
    logs: &Path,
    process: &ProcessManager,
    activity: Option<Arc<ApplicationActivity>>,
) -> Attempt<Option<String>> {
    let cancel = process.child_token();
    let gpu = match Box::pin(try_gpu(
        context,
        root,
        dataset,
        &views,
        &cal,
        Operation::FreeSpace,
        logs,
        process,
        activity.clone(),
    ))
    .await?
    {
        Ok(value) => value,
        Err(failure) => return Ok(Err(failure)),
    };
    if let Some(result) = gpu {
        let Output::FreeSpace { .. } = result.output else {
            return Err(geometry::invalid("Unexpected geometry output"));
        };
        install_free_space(root, dataset, &result.directory, &cancel).await?;
        return Ok(Ok(result.plan));
    }
    let base = supervision::owned(root, Path::new("work/geometry-compute"))?;
    tokio::fs::create_dir_all(&base).await?;
    let directory = base.join(format!("cpu-{}", uuid::Uuid::new_v4()));
    tokio::fs::create_dir(&directory).await?;
    let output = directory.join("output");
    let dataset_copy = dataset.to_owned();
    let log = logs.join("geometry.log");
    let token = cancel.clone();
    let policy = context.policy;
    let timer = WorkTimer::new(process, Work::FreeSpace);
    let begin = timer.starter();
    let facts = process.clone();
    let plan = supervision::blocking(move || {
        begin();
        facts.observe_fact(Fact::Verified(Work::FreeSpace, Backend::Cpu));
        let mut stats = job::Stats::default();
        let outcome = inference::geometry_schedule::free(
            &inference::geometry_schedule::Scene {
                activity: Some(&|stage, n, total| {
                    supervision::log(&log, format!("{stage} {n}/{total}"))
                }),
                views: &views,
                cal: &cal,
                dataset: &dataset_copy,
                policy,
            },
            &output,
            &mut inference::geometry_schedule::Cpu,
            &token,
            |a, b| {
                if a == b || a % 32 == 0 {
                    supervision::log(&log, format!("free_space {a}/{b}"));
                }
                if let Some(a0) = &activity {
                    a0.update(a, b);
                }
            },
            &mut stats,
        );
        if let Err(cause) = outcome {
            if let Some(failure) = reference_limit(cause.as_ref()) {
                return Ok(Err(failure));
            }
            return Err(error(cause).in_geometry_operation(crate::error::GEOMETRY_COMPUTE_FAILURE));
        }
        supervision::log(
            &log,
            format!(
                "free_space cpu scheduling {}",
                serde_json::to_string(&stats).unwrap_or_default()
            ),
        );
        Ok(Ok(stats.plan_sha256))
    })
    .await?;
    drop(timer); // Installing the derived files is not CPU compute time.
    match plan {
        Ok(plan) => {
            install_free_space(root, dataset, &directory, &cancel).await?;
            Ok(Ok(plan))
        }
        Err(failure) => Ok(Err(failure)),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn votes(
    context: &Context,
    root: &Path,
    dataset: &Path,
    source: &Path,
    source_sha256: &str,
    count: u64,
    size: u64,
    destination: &Path,
    logs: &Path,
    process: &ProcessManager,
    activity: Arc<ApplicationActivity>,
) -> Attempt<(Option<u32>, Option<String>, Option<String>)> {
    let cancel = process.child_token();
    let copy = dataset.to_owned();
    let (views, cal) = supervision::blocking(move || {
        let model = crate::reconstruction::direct_input::read_model(&copy.join("sparse/0"))?;
        let views = geometry::views(&model)?;
        let cal: BTreeMap<String, Calibration> =
            serde_json::from_slice(&std::fs::read(copy.join("depth-calibration.json"))?)?;
        Ok((views, cal))
    })
    .await?;
    let gpu = match Box::pin(try_gpu(
        context,
        root,
        dataset,
        &views,
        &cal,
        Operation::Votes {
            source_relative: relative(root, source)?,
            source_sha256: source_sha256.into(),
            count,
            size,
        },
        logs,
        process,
        Some(activity.clone()),
    ))
    .await?
    {
        Ok(value) => value,
        Err(failure) => return Ok(Err(failure)),
    };
    if let Some(result) = gpu {
        let Output::Votes {
            maximum, sha256, ..
        } = result.output
        else {
            return Err(geometry::invalid("Unexpected geometry vote output"));
        };
        geometry::cancelled(&cancel)?;
        if maximum.is_some() {
            // The destination is a fresh UUID path; publication retains the
            // original raw Gaussian and verifies this exact vote file.
            if destination.try_exists()? {
                return Err(geometry::invalid(
                    "Geometry vote destination already exists",
                ));
            }
            tokio::fs::rename(result.directory.join("output/votes.bin"), destination).await?;
        }
        return Ok(Ok((maximum, sha256, context.policy.and(result.plan))));
    }
    let (dataset, source, destination) = (
        dataset.to_owned(),
        source.to_owned(),
        destination.to_owned(),
    );
    let log = logs.join("geometry.log");
    let policy = context.policy;
    supervision::blocking(move || {
        let mut stats = job::Stats::default();
        let outcome = inference::geometry_schedule::votes(
            &inference::geometry_schedule::Scene {
                activity: Some(&|stage, n, total| {
                    supervision::log(&log, format!("{stage} {n}/{total}"))
                }),
                views: &views,
                cal: &cal,
                dataset: &dataset,
                policy,
            },
            &source,
            &destination,
            &mut inference::geometry_schedule::Cpu,
            &cancel,
            |a, b| {
                supervision::log(&log, format!("votes {a}/{b}"));
                activity.update(a, b);
            },
            &mut stats,
            inference::geometry_schedule::GUARD_MAX,
        );
        let maximum = match outcome {
            Ok(maximum) => maximum,
            Err(cause) => {
                if let Some(failure) = reference_limit(cause.as_ref()) {
                    return Ok(Err(failure));
                }
                return Err(
                    error(cause).in_geometry_operation(crate::error::GEOMETRY_COMPUTE_FAILURE)
                );
            }
        };
        supervision::log(
            &log,
            format!(
                "votes cpu scheduling {}",
                serde_json::to_string(&stats).unwrap_or_default()
            ),
        );
        let hash = maximum
            .map(|_| crate::video::panorama::fingerprint_cancellable(&destination, &cancel))
            .transpose()?;
        Ok(Ok((maximum, hash, policy.and(stats.plan_sha256))))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_uses_only_verified_memory_and_caps_explicit_buffers() {
        assert_eq!(budget(None), 128 * 1024 * 1024);
        assert_eq!(budget(Some(512)), 64 * 1024 * 1024);
        assert_eq!(budget(Some(8192)), job::MAX_BUDGET);
        assert_eq!(budget(Some(0)), 128 * 1024 * 1024);
    }

    #[test]
    fn native_geometry_and_provider_can_be_admitted_independently() {
        let asset = serde_json::json!({"path":"asset","sha256":"0".repeat(64)});
        for (platform, os, arch) in [
            (NativePlatform::Linux, "linux", "x86_64"),
            (NativePlatform::Apple, "macos", "aarch64"),
        ] {
            let mut resources: inference::Resources = serde_json::from_value(serde_json::json!({
                "version":1, "platform":os, "architecture":arch, "bundled":true,
                "worker":asset, "runtime":asset, "runtimeVersion":"1.24.4",
                "brushSha256":"0".repeat(64), "models":{},
                "geometryComputeProtocol":job::ERP_PARENT_CAPABILITY,
                "webgpu":{"plugin":asset, "autoBind":false, "dawnBackend":platform.backend()}
            }))
            .unwrap();
            for auto in [false, true] {
                resources.webgpu.as_mut().unwrap().auto_bind = auto;
                assert_eq!(supervision::native_provider(platform, &resources), auto);
                assert!(native_compute_enabled(platform, &resources, true));
                assert!(!native_compute_enabled(platform, &resources, false));
            }
            resources.geometry_compute_protocol = Some(job::STREAMING_CAPABILITY);
            assert!(!native_compute_enabled(platform, &resources, true));
            assert!(supervision::native_provider(platform, &resources));
            resources.webgpu.as_mut().unwrap().dawn_backend = Some("D3D12".into());
            assert!(!supervision::native_provider(platform, &resources));
            resources.geometry_compute_protocol = Some(job::ERP_PARENT_CAPABILITY);
            resources.webgpu = None;
            assert!(native_compute_enabled(platform, &resources, true));
            resources.architecture = "other".into();
            assert!(!native_compute_enabled(platform, &resources, true));
            resources.architecture = arch.into();
            resources.bundled = false;
            assert!(!native_compute_enabled(platform, &resources, true));
        }
    }

    #[test]
    fn missing_compute_backend_stays_cpu_on_native_hosts_and_preserves_old_identity() {
        let mut legacy = supervision::rgb_checkpoint(None, false);
        legacy.effective = geometry::GeometryConfig::default();
        assert!(legacy.active() && legacy.effective.needs_calibration());
        let bytes = serde_json::to_vec(&legacy).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("computeBackend"));
        let frozen: supervision::GeometryCheckpoint = serde_json::from_slice(&bytes).unwrap();
        assert!(!use_gpu(frozen.compute_backend, false));
        assert!(use_gpu(frozen.compute_backend, true));
        assert_eq!(serde_json::to_vec(&frozen).unwrap(), bytes);
        for windows in [true, false] {
            assert!(!use_gpu(Some(ComputeBackend::Cpu), windows));
            assert!(use_gpu(Some(ComputeBackend::Webgpu), windows));
        }
    }

    #[test]
    fn metal_vote_progress_counts_only_valid_reliable_views() {
        let view = Calibration {
            erp_parent: None,
            scale: 1.,
            confidence: core::RELIABLE_CONFIDENCE,
            points: 1,
            coverage: 1.,
            check_error: None,
        };
        let all = [
            view,
            Calibration {
                confidence: 0.39,
                ..view
            },
            Calibration { scale: 0., ..view },
            Calibration {
                confidence: 1.,
                ..view
            },
            Calibration {
                confidence: 0.5,
                ..view
            },
        ];
        assert_eq!(reliable_vote_views(all.iter()), 3);
        assert_eq!(all.len(), 5);
    }

    #[test]
    fn native_buffer_limits_reserve_ram_and_reject_subminimum_budgets() {
        const GIB: u64 = 1 << 30;
        assert_eq!(native_budget(None, None), Some(32 << 20));
        assert_eq!(native_budget(Some(8 * GIB), Some(GIB)), None);
        assert_eq!(
            native_budget(None, Some(GIB + 8 * job::MIN_BUDGET - 1)),
            None
        );
        assert_eq!(
            native_budget(Some(8 * GIB), Some(GIB + 8 * job::MIN_BUDGET)),
            Some(job::MIN_BUDGET)
        );
        assert_eq!(native_budget(Some(2 * GIB), Some(8 * GIB)), Some(64 << 20));
        assert_eq!(
            native_budget(Some(16 * GIB), Some(2 * GIB)),
            Some(128 << 20)
        );
        assert_eq!(
            native_budget(Some(u64::MAX), Some(u64::MAX)),
            Some(job::MAX_BUDGET)
        );
    }

    #[test]
    fn canonical_prepared_dataset_remains_inside_original_project_spelling() {
        let root = tempfile::tempdir().unwrap();
        let dataset = root.path().join("work/brush/geometry/dataset");
        std::fs::create_dir_all(&dataset).unwrap();
        let canonical = dataset.canonicalize().unwrap();
        assert_eq!(
            relative(root.path(), &canonical).unwrap(),
            PathBuf::from("work/brush/geometry/dataset")
        );
        let outside = tempfile::tempdir().unwrap();
        assert!(relative(root.path(), outside.path()).is_err());
    }
    #[test]
    fn publication_only_binding_is_tied_to_the_saved_selection() {
        use crate::engines::{
            gpu_selection::{BaBackendPlan, BrushDeviceKind, GpuSelection, SelectionConfidence},
            ColmapBackend,
        };
        let mut plan = ResolvedHardwarePlan {
            selection: GpuSelection {
                local_device_id: "first".into(),
                device_kind: BrushDeviceKind::DiscreteGpu,
                selection_confidence: SelectionConfidence::PciIdentity,
            },
            device_name: "Test GPU".into(),
            device_vendor: "NVIDIA".into(),
            brush_device: "DiscreteGpu(0)".into(),
            brush_total_memory_mb: Some(8192),
            colmap_backend: ColmapBackend::Gpu,
            colmap_gpu_index: Some(0),
            ba_backend: BaBackendPlan::CasparEligible,
            device_summary: "Test GPU".into(),
            selection_confidence: SelectionConfidence::PciIdentity,
        };
        let record = SavedBinding {
            version: job::VERSION,
            selection_id: "first".into(),
            brush_device: plan.brush_device.clone(),
            adapter: AdapterBinding {
                name: plan.device_name.clone(),
                vendor_id: 4318,
                device_id: 1,
                kind: "DiscreteGpu".into(),
                backend: "Vulkan".into(),
                pci_bus_id: Some("0000:01:00.0".into()),
                registry_id: None,
            },
        };
        assert!(record.matches(&plan));
        plan.selection.local_device_id = "second".into();
        assert!(!record.matches(&plan));
        plan.selection.local_device_id = "first".into();
        plan.brush_device = "DiscreteGpu(1)".into();
        assert!(!record.matches(&plan));
    }

    #[test]
    fn only_current_typed_normal_exit_can_fall_back() {
        let mut out=ProcessOutput {
            success:false,exit_code:Some(job::FALLBACK_EXIT),
            termination:crate::process::ProcessTermination {exit_code:Some(job::FALLBACK_EXIT),..Default::default()},
            stdout:String::new(),
            stderr:serde_json::json!({"event":"geometryFallback","version":1,"jobId":"current","reason":"allocation_oom"}).to_string(),
        };
        assert_eq!(fallback_for(&out, "current"), Some(Fallback::AllocationOom));
        assert_eq!(fallback_for(&out, "previous"), None);
        out.termination.signal = Some(11);
        assert_eq!(fallback_for(&out, "current"), None);
        out.termination.signal = None;
        out.stderr.push_str("\nDisk write failed");
        assert_eq!(fallback_for(&out, "current"), None);
        out.stderr = "allocation_oom".into();
        assert_eq!(fallback_for(&out, "current"), None);
        out.exit_code = Some(1);
        out.termination.exit_code = Some(1);
        out.stderr=serde_json::json!({"event":"geometryIoFailure","version":1,"jobId":"current","osError":112}).to_string();
        let err = worker_io_failure(&out, "current", "votes").unwrap();
        assert_eq!(
            err.io_error().and_then(std::io::Error::raw_os_error),
            Some(112)
        );
        assert!(worker_io_failure(&out, "previous", "votes").is_none());
        assert_eq!(fallback_for(&out, "current"), None);
    }

    #[test]
    #[ignore = "read-only source project and explicit isolated benchmark directory required"]
    fn prepare_native_geometry_benchmark() {
        let source = PathBuf::from(std::env::var_os("OOOSPLAT_GEOMETRY_BENCHMARK_SOURCE").unwrap());
        let root = PathBuf::from(std::env::var_os("OOOSPLAT_GEOMETRY_BENCHMARK_ROOT").unwrap());
        let adapter: AdapterBinding =
            serde_json::from_str(&std::env::var("OOOSPLAT_GEOMETRY_GPU_TEST_ADAPTER").unwrap())
                .unwrap();
        let state: serde_json::Value =
            serde_json::from_slice(&std::fs::read(source.join("state.json")).unwrap()).unwrap();
        let checkpoint: supervision::GeometryCheckpoint =
            serde_json::from_value(state["brushTraining"]["geometry"].clone()).unwrap();
        let prepared = checkpoint.prepared.unwrap();
        let raw = checkpoint.raw.unwrap();
        let dataset = supervision::owned(&source, &prepared.dataset_relative).unwrap();
        let original = supervision::owned(&source, &raw.relative_path).unwrap();
        let model =
            crate::reconstruction::direct_input::read_model(&dataset.join("sparse/0")).unwrap();
        let views = geometry::views(&model).unwrap();
        let replay_erp = std::env::var_os("OOOSPLAT_GEOMETRY_BENCHMARK_ERP_VOTES_ONLY").is_some();
        let cal: BTreeMap<String, Calibration> = if replay_erp {
            let token = tokio_util::sync::CancellationToken::new();
            let source = geometry::erp::Source {
                model: source.join("work/colmap/authoritative"),
                manifest: source
                    .join("work/geometry-training-preparation/panorama-training/manifest.json"),
            };
            let anchors = source.load(&model, &token).unwrap();
            geometry::calibrate(&model, &views, &dataset, Some(&anchors), &token).unwrap()
        } else {
            serde_json::from_slice(&std::fs::read(dataset.join("depth-calibration.json")).unwrap())
                .unwrap()
        };
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        std::fs::create_dir_all(root.join("dataset/depths")).unwrap();
        let mut hashes = BTreeMap::new();
        for view in &views {
            let name = view.depth_name();
            let source = dataset.join("depths").join(&name);
            let target = root.join("dataset/depths").join(name);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            let sha = inference::sha256(&source).unwrap();
            std::fs::copy(&source, &target).unwrap();
            assert_eq!(inference::sha256(&target).unwrap(), sha);
            assert_eq!(inference::sha256(&source).unwrap(), sha);
            hashes.insert(view.key(), sha);
        }
        std::fs::copy(&original, root.join("raw.ply")).unwrap();
        assert_eq!(
            inference::sha256(&root.join("raw.ply")).unwrap(),
            raw.sha256
        );
        assert_eq!(inference::sha256(&original).unwrap(), raw.sha256);
        let token = tokio_util::sync::CancellationToken::new();
        let make_views = |max: Option<u32>| {
            views
                .iter()
                .map(|view| {
                    let mut view = view.clone();
                    if let Some(max) = max {
                        let c = &mut view.camera;
                        let (w, h) = crate::pipeline::splat_budget::training_raster_dimensions(
                            &dataset.join("images").join(&view.name),
                            (c.width, c.height),
                            max,
                            &token,
                        )
                        .unwrap();
                        let sx = w as f64 / c.width as f64;
                        let sy = h as f64 / c.height as f64;
                        c.width = w;
                        c.height = h;
                        c.fx *= sx;
                        c.cx *= sx;
                        c.fy *= sy;
                        c.cy *= sy;
                    }
                    job::ComputeView::new(&view, cal[&view.key()], hashes[&view.key()].clone())
                })
                .collect::<Vec<_>>()
        };
        for (start, max, operation) in [
            (1, Some(prepared.max_resolution), Operation::FreeSpace),
            (
                3,
                None,
                Operation::Votes {
                    source_relative: "raw.ply".into(),
                    source_sha256: raw.sha256.clone(),
                    count: raw.output.splat_count,
                    size: raw.output.file_size,
                },
            ),
            (
                5,
                Some(prepared.max_resolution.max(5712)),
                Operation::FreeSpace,
            ),
        ] {
            if replay_erp && !matches!(operation, Operation::Votes { .. }) {
                continue;
            }
            let views = make_views(max);
            for n in [start, start + 1] {
                let request = job::Request {
                    policy: None,
                    version: job::VERSION,
                    job_id: format!("00000000-0000-0000-0000-{n:012x}"),
                    resource_manifest: PathBuf::new(),
                    resource_sha256: String::new(),
                    project_root: root.clone(),
                    dataset_relative: "dataset".into(),
                    views: views.clone(),
                    device: adapter.clone(),
                    budget_bytes: job::MAX_BUDGET,
                    operation: operation.clone(),
                };
                let dir = request.directory().unwrap();
                std::fs::create_dir_all(&dir).unwrap();
                let file = std::fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(dir.join("request.json"))
                    .unwrap();
                serde_json::to_writer(file, &request).unwrap();
            }
        }
        println!("Benchmark requests: {}", root.display());
    }

    #[test]
    #[ignore = "requires the saved isolated native compute benchmark results"]
    fn verify_native_geometry_masks_and_filtered_ply() {
        use crate::reconstruction::splat_transform::geometry_culling;
        use std::io::Read;
        let root = PathBuf::from(std::env::var_os("OOOSPLAT_GEOMETRY_BENCHMARK_ROOT").unwrap());
        let source = root.join("raw.ply");
        let gpu_job = std::env::var("OOOSPLAT_GEOMETRY_FILTER_GPU_JOB")
            .ok()
            .map(|n| n.parse::<u32>().unwrap())
            .unwrap_or(4);
        let dirs = [3, gpu_job].map(|n| {
            root.join("work/geometry-compute")
                .join(format!("00000000-0000-0000-0000-{n:012x}"))
                .join("output/votes.bin")
        });
        assert_eq!(
            inference::sha256(&dirs[0]).unwrap(),
            inference::sha256(&dirs[1]).unwrap()
        );
        let (_, layout) = core::checked_layout(&source).unwrap();
        let mut reader = std::io::BufReader::new(std::fs::File::open(&dirs[0]).unwrap());
        let mut record = [0; core::RECORD_BYTES];
        let mut maximum = 0;
        for _ in 0..layout.count {
            reader.read_exact(&mut record).unwrap();
            let v = core::Votes::decode(record).unwrap();
            if v.eligible(2) {
                maximum = maximum.max(v.empty);
            }
        }
        let token = tokio_util::sync::CancellationToken::new();
        for threshold in 2..=maximum.max(2) {
            let a = geometry_culling::mask_from_votes(&dirs[0], layout.count, threshold, &token)
                .unwrap();
            let b = geometry_culling::mask_from_votes(&dirs[1], layout.count, threshold, &token)
                .unwrap();
            assert_eq!(a, b);
            if threshold == 2 {
                let suffix = uuid::Uuid::new_v4();
                let cpu = root.join(format!("cpu-filtered-{suffix}.ply"));
                let gpu = root.join(format!("gpu-filtered-{suffix}.ply"));
                geometry_culling::filter_records(&source, &cpu, &a, &token).unwrap();
                geometry_culling::filter_records(&source, &gpu, &b, &token).unwrap();
                assert_eq!(
                    inference::sha256(&cpu).unwrap(),
                    inference::sha256(&gpu).unwrap()
                );
                println!(
                    "filtered sha256={} votes_max={maximum}",
                    inference::sha256(&cpu).unwrap()
                );
            }
        }
    }
}
