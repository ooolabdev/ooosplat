//! Session-local, device-bound admission test. No project or user images
//! participate in this test, and no model/session is kept alive afterwards.
use super::*;
use crate::engines::{
    gpu_selection::{self, GpuDeviceOption, GpuSelection, SelectionConfidence},
    EnginePaths,
};
use inference::{
    geometry_core as core,
    geometry_job::{self as job, AdapterBinding, ComputeView, Operation, Output},
    Device, ImageInput, ModelRequest, Pinhole, Request,
};
use std::{
    fs,
    sync::atomic::{AtomicU64, Ordering},
};

const DEADLINE: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ComputeBackend {
    Cpu,
    Webgpu,
}

/// Only the small public status projection is sent to the desktop. Native
/// adapter identities and resource paths remain local.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Issue {
    Resources,
    Device,
    Unconfirmed,
    Capacity,
    Start,
    Output,
    Timeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Gpu,
    Cpu,
    Mixed,
    Unavailable,
    Timeout,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub state: Status,
    pub reason: Option<Issue>,
    pub inference: Option<ComputeBackend>,
    pub compute: Option<ComputeBackend>,
}

/// One startup qualification supplies both material modes. The actual route
/// stays in the same device/resource-bound cache used by generation admission.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Views {
    pub full: View,
    pub normals_only: View,
}

impl Views {
    pub(crate) fn failed(issue: Issue) -> Self {
        Self {
            full: View::from_result(&Err(issue)),
            normals_only: View::from_result(&Err(issue)),
        }
    }
}

#[derive(Debug, Clone)]
struct InferenceRoute {
    device: Device,
    expected_adapter: Option<String>,
    reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Route {
    pub device: Device,
    pub expected_adapter: Option<String>,
    pub compute: Option<ComputeBackend>,
    pub resource_sha256: String,
    pub selection: GpuSelection,
    pub reason: Option<String>,
}

impl Issue {
    pub(crate) fn detail(self) -> &'static str {
        match self {
            Self::Resources => "Model resource verification failed",
            Self::Device => "Assistance computation could not run on this device",
            Self::Unconfirmed => "Could not verify the selected GPU. Check again.",
            Self::Capacity => "Insufficient compute resources right now",
            Self::Start => "Assistance computation could not start",
            Self::Output => "Test calculation produced an invalid result",
            Self::Timeout => "Depth and normal assistance check timed out",
        }
    }
}

#[derive(Default, Clone)]
struct Report {
    inference: Option<std::result::Result<InferenceRoute, Issue>>,
    compute: Option<std::result::Result<ComputeBackend, Issue>>,
}

impl Report {
    fn failed(issue: Issue) -> Self {
        Self {
            inference: Some(Err(issue)),
            compute: None,
        }
    }
    fn complete(&self, normals_only: bool) -> bool {
        self.inference
            .as_ref()
            .is_some_and(|r| r.is_err() || normals_only || self.compute.is_some())
    }
    fn result(
        &self,
        selected: &GpuDeviceOption,
        resource_sha256: &str,
        normals_only: bool,
    ) -> std::result::Result<Route, Issue> {
        let inference = self
            .inference
            .as_ref()
            .ok_or(Issue::Start)?
            .as_ref()
            .map_err(|e| *e)?;
        let compute = if normals_only {
            None
        } else {
            Some(
                *self
                    .compute
                    .as_ref()
                    .ok_or(Issue::Start)?
                    .as_ref()
                    .map_err(|e| *e)?,
            )
        };
        Ok(Route {
            device: inference.device,
            expected_adapter: inference.expected_adapter.clone(),
            compute,
            resource_sha256: resource_sha256.to_owned(),
            selection: selected.selection(),
            reason: inference.reason.clone(),
        })
    }
}

impl View {
    pub(crate) fn from_result(result: &std::result::Result<Route, Issue>) -> Self {
        match result {
            Ok(route) => {
                let gpu = !matches!(route.device, Device::Cpu);
                let state = match (gpu, route.compute) {
                    (true, None | Some(ComputeBackend::Webgpu)) => Status::Gpu,
                    (false, None | Some(ComputeBackend::Cpu)) => Status::Cpu,
                    _ => Status::Mixed,
                };
                Self {
                    state,
                    reason: None,
                    inference: Some(if gpu {
                        ComputeBackend::Webgpu
                    } else {
                        ComputeBackend::Cpu
                    }),
                    compute: route.compute,
                }
            }
            Err(reason) => Self {
                state: if *reason == Issue::Timeout {
                    Status::Timeout
                } else {
                    Status::Unavailable
                },
                reason: Some(*reason),
                inference: None,
                compute: None,
            },
        }
    }
}

struct Entry {
    at: Instant,
    selected: GpuDeviceOption,
    identity: AdmissionIdentity,
    sha256: String,
    report: Report,
}

impl Report {
    fn reusable(&self, age: Duration) -> Report {
        let mut report = self.clone();
        let recent = age < Duration::from_secs(30);
        let discard = |e: &Issue| !recent || *e != Issue::Timeout;
        if report
            .inference
            .as_ref()
            .is_some_and(|r| r.as_ref().is_err_and(discard))
        {
            report.inference = None;
        }
        if report
            .compute
            .as_ref()
            .is_some_and(|r| r.as_ref().is_err_and(discard))
        {
            report.compute = None;
        }
        report
    }
}

pub(super) fn qualified_index(selected: &GpuDeviceOption, sha: &str) -> Option<u32> {
    let entries = cache().lock().unwrap_or_else(|e| e.into_inner());
    let e = entries
        .iter()
        .find(|e| e.selected == *selected && e.sha256 == sha)?;
    match e.report.inference.as_ref()?.as_ref().ok()?.device {
        Device::WebGpu { index } => Some(index),
        _ => None,
    }
}

struct CheckedReport {
    selected: GpuDeviceOption,
    sha256: String,
    report: Report,
}

impl CheckedReport {
    fn route(&self, normals_only: bool) -> std::result::Result<Route, Issue> {
        self.report
            .result(&self.selected, &self.sha256, normals_only)
    }

    fn views(&self) -> Views {
        Views {
            full: View::from_result(&self.route(false)),
            normals_only: View::from_result(&self.route(true)),
        }
    }
}

static CACHE: OnceLock<Mutex<Vec<Entry>>> = OnceLock::new();
static SERIAL: OnceLock<Arc<tokio::sync::Mutex<()>>> = OnceLock::new();
static EPOCH: AtomicU64 = AtomicU64::new(0);
static PREVIEW_BLOCKS: AtomicU64 = AtomicU64::new(0);
struct Active {
    preview: bool,
    selection: GpuSelection,
    process: ProcessManager,
}
static ACTIVE: OnceLock<Mutex<Option<Active>>> = OnceLock::new();

fn serial() -> Arc<tokio::sync::Mutex<()>> {
    SERIAL.get_or_init(Default::default).clone()
}
fn active() -> &'static Mutex<Option<Active>> {
    ACTIVE.get_or_init(Default::default)
}
fn cache() -> &'static Mutex<Vec<Entry>> {
    CACHE.get_or_init(Default::default)
}

pub(crate) fn cancel_preview() {
    EPOCH.fetch_add(1, Ordering::AcqRel);
    if let Some(current) = active().lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if current.preview {
            current.process.cancel();
        }
    }
}

/// Call before taking the normal generation execution lock. New previews
/// cannot acquire it in the gap between stopping the worker and starting a run.
#[derive(Debug)]
pub(crate) struct PreviewBlock {
    guard: Option<tokio::sync::OwnedMutexGuard<()>>,
}
impl Drop for PreviewBlock {
    fn drop(&mut self) {
        PREVIEW_BLOCKS.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(crate) async fn quiesce_preview() -> PreviewBlock {
    PREVIEW_BLOCKS.fetch_add(1, Ordering::AcqRel);
    let mut block = PreviewBlock { guard: None };
    cancel_preview();
    block.guard = Some(serial().lock_owned().await);
    block
}

/// A viewer holds the optional-probe barrier for its entire session but
/// does not hold the serial lock. Explicit task admission remains separate.
pub(crate) async fn suspend_for_viewer() -> PreviewBlock {
    let mut block = quiesce_preview().await;
    block.guard = None;
    block
}

pub(in crate::pipeline) fn invalidate(selection: &GpuSelection) {
    cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|entry| !entry.selected.matches_selection(selection));
}

struct ActiveGuard;
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        if let Some(current) = active().lock().unwrap_or_else(|e| e.into_inner()).take() {
            current.process.cancel();
        }
    }
}

// Only a preview (not the owner of an admitted generation) needs this lock.
fn preview_lock(path: &Path) -> std::io::Result<fs::File> {
    fs::create_dir_all(
        path.parent()
            .ok_or_else(|| std::io::Error::other("Missing lock directory"))?,
    )?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    file.try_lock().map_err(std::io::Error::other)?;
    Ok(file)
}

pub(crate) async fn check_selection(
    engines: &EnginePaths,
    selection: &GpuSelection,
    normals_only: bool,
    refresh: bool,
    execution_lock_path: Option<&Path>,
    preview: bool,
) -> std::result::Result<Route, Issue> {
    let mut route = check_selection_report(
        engines,
        selection,
        normals_only,
        refresh,
        execution_lock_path,
        preview,
    )
    .await?
    .route(normals_only)?;
    // Cache by the canonical physical device. Keep the task's frozen ID.
    route.selection = selection.clone();
    Ok(route)
}

pub(crate) async fn check_selection_views(
    engines: &EnginePaths,
    selection: &GpuSelection,
    refresh: bool,
    execution_lock_path: &Path,
) -> Views {
    match check_selection_report(
        engines,
        selection,
        false,
        refresh,
        Some(execution_lock_path),
        true,
    )
    .await
    {
        Ok(receipt) => receipt.views(),
        Err(issue) => Views::failed(issue),
    }
}

async fn check_selection_report(
    engines: &EnginePaths,
    selection: &GpuSelection,
    normals_only: bool,
    refresh: bool,
    execution_lock_path: Option<&Path>,
    preview: bool,
) -> std::result::Result<CheckedReport, Issue> {
    let deadline = tokio::time::Instant::now() + DEADLINE;
    if preview
        && active()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|a| a.preview && (refresh || a.selection != *selection))
    {
        cancel_preview();
    }
    let epoch = EPOCH.load(Ordering::Acquire);
    // The desktop refreshes the inventory first. Reuse that exact snapshot
    // instead of launching a second Brush and driver enumeration on refresh.
    let inventory = tokio::time::timeout_at(deadline, gpu_selection::inventory(engines, false))
        .await
        .map_err(|_| Issue::Timeout)?
        .map_err(|_| Issue::Unconfirmed)?;
    if preview && epoch != EPOCH.load(Ordering::Acquire) {
        return Err(Issue::Start);
    }
    let selected = inventory.find(selection).ok_or(Issue::Unconfirmed)?;
    let root = crate::project::catalog::app_data_root().map_err(|_| Issue::Start)?;
    Box::pin(check_report(
        engines,
        selected,
        normals_only,
        refresh,
        execution_lock_path,
        preview,
        &root,
        deadline,
    ))
    .await
}

#[allow(clippy::too_many_arguments)]
async fn check_report(
    engines: &EnginePaths,
    selected: &GpuDeviceOption,
    normals_only: bool,
    refresh: bool,
    execution_lock_path: Option<&Path>,
    preview: bool,
    temp_root: &Path,
    deadline: tokio::time::Instant,
) -> std::result::Result<CheckedReport, Issue> {
    let started = Instant::now();
    if preview && PREVIEW_BLOCKS.load(Ordering::Acquire) != 0 {
        return Err(Issue::Start);
    }
    if preview {
        let different = active()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|a| a.preview && (refresh || a.selection != selected.selection()));
        if different {
            cancel_preview();
        }
    }
    let epoch = EPOCH.load(Ordering::Acquire);
    let _serial = tokio::time::timeout_at(deadline, serial().lock_owned())
        .await
        .map_err(|_| Issue::Timeout)?;
    if preview
        && (epoch != EPOCH.load(Ordering::Acquire) || PREVIEW_BLOCKS.load(Ordering::Acquire) != 0)
    {
        return Err(Issue::Start);
    }
    let manifest = local_manifest(&engines.brush).ok_or(Issue::Resources)?;
    let manifest = manifest.canonicalize().map_err(|_| Issue::Resources)?;
    let identity = admission_identity(&manifest, &engines.brush).map_err(|_| Issue::Resources)?;
    let sha = inference::sha256(&manifest).map_err(|_| Issue::Resources)?;
    if refresh {
        if let Some(checks) = MODEL_HEALTH_CACHE.get() {
            checks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .refresh_failure(&identity);
        }
    }
    let mut report = {
        let mut entries = cache().lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|e| e.identity == identity);
        if refresh {
            entries.retain(|e| e.selected.selection() != selected.selection());
        }
        if let Some(entry) = entries.iter().find(|e| e.selected == *selected) {
            let reused = entry.report.reusable(entry.at.elapsed());
            if reused.complete(normals_only) {
                return Ok(CheckedReport {
                    selected: selected.clone(),
                    sha256: entry.sha256.clone(),
                    report: reused,
                });
            }
            reused
        } else {
            Report::default()
        }
    };
    let _lock = execution_lock_path
        .map(preview_lock)
        .transpose()
        .map_err(|_| Issue::Start)?;
    // Allocate only an owned, randomly named test directory. No project
    // paths are accepted. TempDir cleans this fixture after worker shutdown.
    fs::create_dir_all(temp_root).map_err(|_| Issue::Start)?;
    let temp = tempfile::Builder::new()
        .prefix("geometry-capability-")
        .tempdir_in(temp_root)
        .map_err(|_| Issue::Start)?;
    let root = temp.path().canonicalize().map_err(|_| Issue::Start)?;
    let process = ProcessManager::new().short_probe();
    let cancel = process.child_token();
    *active().lock().unwrap_or_else(|e| e.into_inner()) = Some(Active {
        preview,
        selection: selected.selection(),
        process: process.clone(),
    });
    let _active = ActiveGuard;
    if preview
        && (epoch != EPOCH.load(Ordering::Acquire) || PREVIEW_BLOCKS.load(Ordering::Acquire) != 0)
    {
        return Err(Issue::Start);
    }
    let worker = async {
        if report.inference.is_none() {
            report.inference = Some(
                Box::pin(check_inference(
                    &engines.brush,
                    &manifest,
                    &identity.resources,
                    &sha,
                    selected,
                    &root,
                    &process,
                    deadline,
                ))
                .await,
            );
        }
        if report.inference.as_ref().is_some_and(|r| r.is_ok())
            && !normals_only
            && report.compute.is_none()
            && !cancel.is_cancelled()
        {
            report.compute = Some(
                Box::pin(check_compute(
                    &manifest,
                    &identity.resources,
                    &sha,
                    selected,
                    &root,
                    &process,
                    deadline,
                    report.inference.as_ref().is_some_and(|r| {
                        r.as_ref().is_ok_and(|route| {
                            route.device == Device::Cpu && route.reason.is_some()
                        })
                    }),
                ))
                .await,
            );
        }
    };
    let timed_out = {
        tokio::pin!(worker);
        if tokio::time::timeout_at(deadline + DEADLINE, &mut worker)
            .await
            .is_err()
        {
            process.cancel();
            // A timeout isn't a detached GPU job. Wait for the owned
            // ProcessManager to terminate its job/process group and reap it.
            worker.await;
            true
        } else {
            false
        }
    };
    if (!timed_out && cancel.is_cancelled()) || (preview && EPOCH.load(Ordering::Acquire) != epoch)
    {
        return Err(Issue::Start);
    }
    if timed_out {
        if !report.inference.as_ref().is_some_and(|r| r.is_ok()) {
            report = Report::failed(Issue::Timeout);
        } else if !normals_only {
            report.compute = Some(Err(Issue::Timeout));
        }
    }
    if admission_identity(&manifest, &engines.brush).ok().as_ref() != Some(&identity) {
        return Err(Issue::Resources);
    }
    let result = report.result(selected, &sha, normals_only);
    tracing::debug!(elapsed_ms = started.elapsed().as_millis() as u64, state = ?View::from_result(&result).state, "Geometry capability check");
    let mut entries = cache().lock().unwrap_or_else(|e| e.into_inner());
    entries.retain(|e| e.selected.selection() != selected.selection());
    entries.push(Entry {
        at: Instant::now(),
        selected: selected.clone(),
        identity,
        sha256: sha.clone(),
        report: report.clone(),
    });
    Ok(CheckedReport {
        selected: selected.clone(),
        sha256: sha,
        report,
    })
}

#[allow(clippy::too_many_arguments)]
async fn check_inference(
    brush: &Path,
    manifest: &Path,
    resources: &inference::Resources,
    sha: &str,
    selected: &GpuDeviceOption,
    root: &Path,
    process: &ProcessManager,
    deadline: tokio::time::Instant,
) -> std::result::Result<InferenceRoute, Issue> {
    let started = Instant::now();
    let cancel = process.child_token();
    let health = tokio::select! {
        _ = tokio::time::sleep_until(deadline) => return Err(Issue::Timeout),
        _ = cancel.cancelled() => return Err(Issue::Start),
        value = check_model_health(brush) => value,
    };
    if health.state != GeometryModelState::Ready {
        return Err(Issue::Resources);
    }
    // In the harness the display health is simulated. Still establish
    // the corresponding content/pack identity before admitting real work.
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() {
        verify_pack(manifest, sha, &cancel)
            .await
            .map_err(|_| Issue::Resources)?;
    }
    let cli = process.short_probe();
    before(&cli, deadline, async {
        verify_geometry_cli(brush, &cli, None)
            .await
            .map_err(|_| Issue::Resources)
    })
    .await?;
    timing("static and Brush verification", started);
    let started = Instant::now();
    let mut gpu = None;
    let mut cpu_reason = (selected.selection_confidence == SelectionConfidence::Ordered
        && cfg!(windows))
    .then(|| "webgpu_adapter_unconfirmed".to_owned());
    if selected.selection_confidence != SelectionConfidence::Ordered {
        if let Some(pack) = resources.webgpu.as_ref() {
            if resources.bundled && pack.auto_bind {
                match qualify_bundled_adapter(
                    manifest,
                    resources,
                    &selected.name,
                    selected.physical.as_ref(),
                    None,
                    process,
                    root,
                    deadline - Duration::from_secs(2),
                )
                .await
                {
                    Ok(ProbeResult::Qualified(index)) => {
                        gpu = Some(InferenceRoute {
                            device: Device::WebGpu { index },
                            expected_adapter: Some(selected.name.clone()),
                            reason: None,
                        })
                    }
                    Ok(ProbeResult::Cpu(reason)) => cpu_reason = Some(reason),
                    Ok(ProbeResult::Isolated(failure)) => {
                        tracing::debug!(detail = %failure.detail, "Geometry capability adapter qualification failed");
                        cpu_reason = Some(failure.kind.code().to_owned());
                    }
                    Err(error) => {
                        tracing::debug!(detail = %error, "Geometry capability adapter could not start");
                        return Err(if cancel.is_cancelled() {
                            Issue::Start
                        } else {
                            Issue::Resources
                        });
                    }
                }
            } else if !resources.bundled {
                let mut indices = pack
                    .adapters
                    .iter()
                    .filter(|(_, name)| name.eq_ignore_ascii_case(&selected.name));
                if let Some((&index, _)) = indices.next().filter(|_| indices.next().is_none()) {
                    gpu = Some(InferenceRoute {
                        device: Device::WebGpu { index },
                        expected_adapter: None,
                        reason: None,
                    });
                }
            }
        }
    }
    timing("adapter qualification", started);
    if let Some(gpu) = gpu {
        if !cancel.is_cancelled() {
            let child = process.short_probe();
            match before(
                &child,
                deadline,
                run_image(manifest, resources, sha, &gpu, selected, root, &child),
            )
            .await
            {
                Ok(()) => return Ok(gpu),
                Err(Issue::Resources) => return Err(Issue::Resources),
                Err(issue) => {
                    verify_pack(manifest, sha, &cancel)
                        .await
                        .map_err(|_| Issue::Resources)?;
                    cpu_reason = Some(format!("webgpu_preflight_{issue:?}").to_ascii_lowercase())
                }
            }
        }
    }
    if cancel.is_cancelled() {
        return Err(Issue::Start);
    }
    let cpu = InferenceRoute {
        device: Device::Cpu,
        expected_adapter: None,
        reason: cpu_reason,
    };
    let end = if cpu.reason.is_some() {
        (tokio::time::Instant::now() + DEADLINE).min(deadline + DEADLINE)
    } else {
        deadline
    };
    tracing::info!(reason=?cpu.reason,"Checking MoGe CPU route");
    let child = process.short_probe();
    before(
        &child,
        end,
        run_image(manifest, resources, sha, &cpu, selected, root, &child),
    )
    .await?;
    Ok(cpu)
}

async fn before<T>(
    child: &ProcessManager,
    end: tokio::time::Instant,
    work: impl std::future::Future<Output = std::result::Result<T, Issue>>,
) -> std::result::Result<T, Issue> {
    if child.child_token().is_cancelled() {
        return Err(Issue::Start);
    }
    if tokio::time::Instant::now() >= end {
        return Err(Issue::Timeout);
    }
    tokio::pin!(work);
    match tokio::time::timeout_at(end, &mut work).await {
        Ok(result) => result,
        Err(_) => {
            child.cancel();
            let _ = work.await;
            Err(Issue::Timeout)
        }
    }
}

fn timing(stage: &str, started: Instant) {
    let elapsed = started.elapsed().as_millis() as u64;
    tracing::debug!(stage, elapsed_ms = elapsed, "Geometry capability phase");
    #[cfg(test)]
    eprintln!("geometry capability {stage}: {elapsed} ms");
}

async fn run_image(
    manifest: &Path,
    resources: &inference::Resources,
    sha: &str,
    route: &InferenceRoute,
    selected: &GpuDeviceOption,
    root: &Path,
    process: &ProcessManager,
) -> std::result::Result<(), Issue> {
    let started = Instant::now();
    let directory = root.join(uuid::Uuid::new_v4().to_string());
    let input = directory.join("input");
    fs::create_dir_all(&input).map_err(|_| Issue::Start)?;
    let path = input.join("sample.png");
    image::RgbImage::from_fn(320, 240, |x, y| {
        image::Rgb([
            ((x * 3 + y) % 256) as u8,
            ((y * 3 + x / 2) % 256) as u8,
            ((x / 16 + y / 16) % 2 * 160 + 64) as u8,
        ])
    })
    .save(&path)
    .map_err(|_| Issue::Start)?;
    let image = ImageInput {
        name: "sample.png".into(),
        sha256: inference::sha256(&path).map_err(|_| Issue::Start)?,
        camera: Pinhole {
            width: 320,
            height: 240,
            fx: 250.,
            fy: 250.,
            cx: 159.5,
            cy: 119.5,
        },
    };
    let request = Request {
        version: inference::PROTOCOL_VERSION,
        job_id: uuid::Uuid::new_v4().to_string(),
        resource_manifest: manifest.to_owned(),
        resource_sha256: sha.into(),
        model_id: inference::MOGE2_MODEL_ID.into(),
        device: route.device,
        expected_adapter: route.expected_adapter.clone(),
        webgpu_binding: match route.device {
            Device::WebGpu { index } if resources.bundled => {
                selected.physical.as_ref().map(|p| p.binding(index))
            }
            _ => None,
        },
        input_root: input,
        output_root: directory.join("output"),
        model: ModelRequest::Moge2 {
            images: vec![image.clone()],
            normals: true,
        },
    };
    let path = directory.join("request.json");
    crate::project::manager::atomic_write_json(&path, &request)
        .await
        .map_err(|_| Issue::Start)?;
    let pack_root = manifest.parent().ok_or(Issue::Resources)?;
    let worker = pack_root.join(&resources.worker.path);
    let runtime = pack_root.join(&resources.runtime.path);
    let plugin = resources
        .webgpu
        .as_ref()
        .and_then(|p| pack_root.join(&p.plugin.path).parent().map(Path::to_owned));
    let environment =
        inference_environment(&runtime, plugin, resources.bundled).map_err(|_| Issue::Start)?;
    let evidence = Arc::new(Mutex::new(Evidence::for_model(&selected.name)));
    let observer = Evidence::observer(&evidence, &request, false, None);
    let output = process
        .run_with_environment(
            ProcessSpec {
                executable: worker,
                args: vec!["--request".into(), path.into_os_string()],
                working_directory: runtime.parent().map(Path::to_owned),
                log_path: Some(root.join("moge.log")),
                observer: Some(observer),
            },
            &environment,
        )
        .await
        .map_err(|error| {
            if matches!(error, SplatError::Io(_)) {
                Issue::Resources
            } else {
                Issue::Start
            }
        })?;
    let evidence = evidence.lock().unwrap_or_else(|e| e.into_inner());
    if evidence.operational_error() {
        return Err(Issue::Resources);
    }
    if !output.success {
        tracing::debug!(detail = %output.failure_detail(), "Geometry model capability failed");
        let detail = output.failure_detail().to_ascii_lowercase();
        return Err(
            if detail.contains("out of memory") || detail.contains("0x8007000e") {
                Issue::Capacity
            } else if output.exit_code == Some(inference::GPU_INCOMPATIBLE_EXIT) {
                Issue::Device
            } else {
                Issue::Start
            },
        );
    }
    if !matches!(route.device, Device::Cpu) && !evidence.model_verified() {
        return Err(Issue::Output);
    }
    let receipt = inference::read_receipt(&request, &image, true)
        .map_err(|_| Issue::Output)?
        .ok_or(Issue::Output)?;
    let dir = inference::receipt_dir(&request, &image, true).map_err(|_| Issue::Output)?;
    let depth = geometry::read_depth(&dir.join("depth.png")).map_err(|_| Issue::Output)?;
    let normal = image::open(dir.join("normal.png")).map_err(|_| Issue::Output)?;
    if depth.dimensions() != (receipt.depth.width, receipt.depth.height)
        || depth.dimensions() != (320, 240)
        || !depth.pixels().any(|p| p.0[0] != 0 && p.0[0] != u16::MAX)
        || !matches!(normal, image::DynamicImage::ImageRgb8(ref map) if map.dimensions() == depth.dimensions() && map.pixels().any(|p| p.0 != [0,0,0]))
    {
        return Err(Issue::Output);
    }
    timing("actual MoGe inference and receipt", started);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn check_compute(
    manifest: &Path,
    resources: &inference::Resources,
    sha: &str,
    selected: &GpuDeviceOption,
    root: &Path,
    process: &ProcessManager,
    deadline: tokio::time::Instant,
    rescuing: bool,
) -> std::result::Result<ComputeBackend, Issue> {
    let fixture = root.join("compute");
    let (views, votes) = compute_fixture(&fixture).map_err(|_| Issue::Start)?;
    let cancel = process.child_token();
    let adapter = selected.geometry_adapter.clone().filter(|a| {
        cfg!(windows)
            && a.backend == "Vulkan"
            && job::supports_views(resources.geometry_compute_protocol, true, true)
    });
    let attempted = adapter.is_some();
    if let Some(adapter) = adapter.filter(|_| tokio::time::Instant::now() < deadline) {
        let child = process.short_probe();
        match before(
            &child,
            deadline,
            run_compute(
                manifest, resources, sha, &fixture, &views, &votes, adapter, true, &child,
            ),
        )
        .await
        {
            Ok(_) => return Ok(ComputeBackend::Webgpu),
            Err(Issue::Resources | Issue::Start) => return Err(Issue::Resources),
            Err(issue) => {
                tracing::info!(?issue, "Checking reference geometry after GPU failure");
                if cancel.is_cancelled() {
                    return Err(Issue::Start);
                }
                verify_pack(manifest, sha, &cancel)
                    .await
                    .map_err(|_| Issue::Resources)?;
            }
        }
    }
    if cancel.is_cancelled() {
        return Err(Issue::Start);
    }
    let cpu = AdapterBinding {
        name: "CPU".into(),
        kind: "Cpu".into(),
        backend: "Reference".into(),
        vendor_id: 0,
        device_id: 0,
        pci_bus_id: None,
    };
    let child = process.short_probe();
    let end = compute_cpu_deadline(deadline, attempted, rescuing);
    before(
        &child,
        end,
        run_compute(
            manifest, resources, sha, &fixture, &views, &votes, cpu, false, &child,
        ),
    )
    .await?;
    Ok(ComputeBackend::Cpu)
}

fn compute_cpu_deadline(
    deadline: tokio::time::Instant,
    had_gpu: bool,
    rescuing: bool,
) -> tokio::time::Instant {
    if had_gpu || rescuing {
        deadline + DEADLINE
    } else {
        deadline
    }
}

fn compute_fixture(root: &Path) -> inference::Result<(Vec<ComputeView>, Operation)> {
    fs::create_dir_all(root.join("dataset/depths"))?;
    let mut views = Vec::new();
    for i in 0..4 {
        let view = core::View {
            name: format!("view{i}.jpg"),
            camera: Pinhole {
                width: 97,
                height: 65,
                fx: 80.,
                fy: 82.,
                cx: 47.5,
                cy: 31.5,
            },
            rotation: core::quaternion_matrix([1., 0., 0., 0.])?,
            center: [i as f64 * 0.12 - 0.18, 0., 0.],
        };
        let path = root.join("dataset/depths").join(view.depth_name());
        core::Depth::from_fn(97, 65, |x, y| image::Luma([32000 + ((x + y) % 16) as u16]))
            .save(&path)?;
        views.push(ComputeView::new(
            &view,
            core::Calibration {
                erp_parent: None,
                scale: 4.,
                confidence: 0.9,
                points: 100,
                coverage: 1.,
                check_error: None,
            },
            inference::sha256(&path)?,
        ));
    }
    let source = root.join("raw.ply");
    let mut out = fs::File::create(&source)?;
    let count = 128u64;
    write!(
        out,
        "ply\nformat binary_little_endian 1.0\nelement vertex {count}\n"
    )?;
    for field in [
        "x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2", "opacity", "scale_0", "scale_1", "scale_2",
        "rot_0", "rot_1", "rot_2", "rot_3",
    ] {
        writeln!(out, "property float {field}")?;
    }
    writeln!(out, "end_header")?;
    for i in 0..count {
        let row: [f32; 14] = [
            (i % 8) as f32 * 0.07 - 0.25,
            (i / 8 % 4) as f32 * 0.07 - 0.1,
            [0.8, 1.3, 1.95, 3.5][(i / 32) as usize],
            0.,
            0.,
            0.,
            0.,
            -4.5,
            -5.,
            -5.5,
            1.,
            0.,
            0.,
            0.,
        ];
        for value in row {
            out.write_all(&value.to_le_bytes())?;
        }
    }
    out.flush()?;
    drop(out);
    Ok((
        views,
        Operation::Votes {
            source_relative: "raw.ply".into(),
            source_sha256: inference::sha256(&source)?,
            count,
            size: source.metadata()?.len(),
        },
    ))
}

#[allow(clippy::too_many_arguments)]
async fn run_compute(
    manifest: &Path,
    resources: &inference::Resources,
    sha: &str,
    root: &Path,
    views: &[ComputeView],
    votes: &Operation,
    adapter: AdapterBinding,
    gpu: bool,
    process: &ProcessManager,
) -> std::result::Result<Vec<Output>, Issue> {
    let started = Instant::now();
    let cancel = process.child_token();
    let mut requests = Vec::with_capacity(2);
    for operation in [Operation::FreeSpace, votes.clone()] {
        if cancel.is_cancelled() {
            return Err(Issue::Start);
        }
        let request = job::Request {
            version: job::VERSION,
            policy: Some(inference::geometry_schedule::Policy::Bounded64V2),
            job_id: uuid::Uuid::new_v4().to_string(),
            resource_manifest: manifest.to_owned(),
            resource_sha256: sha.into(),
            project_root: root.to_owned(),
            dataset_relative: "dataset".into(),
            views: views.to_vec(),
            device: adapter.clone(),
            budget_bytes: job::MIN_BUDGET,
            operation,
        };
        let directory = request.directory().map_err(|_| Issue::Start)?;
        fs::create_dir_all(&directory).map_err(|_| Issue::Start)?;
        let path = directory.join("request.json");
        crate::project::manager::atomic_write_json(&path, &request)
            .await
            .map_err(|_| Issue::Start)?;
        requests.push((request, path));
    }
    if gpu {
        let evidence = Arc::new(Mutex::new(Evidence::default()));
        let events = evidence.clone();
        let output = process
            .run(ProcessSpec {
                executable: manifest
                    .parent()
                    .ok_or(Issue::Resources)?
                    .join(&resources.worker.path),
                args: vec![
                    "--geometry-capability".into(),
                    requests[0].1.as_os_str().to_owned(),
                    requests[1].1.as_os_str().to_owned(),
                ],
                working_directory: Some(root.to_owned()),
                log_path: Some(root.join("compute.log")),
                observer: Some(Arc::new(move |event| {
                    if let ProcessUpdate::Line {
                        stream: ProcessStream::Stderr,
                        ..
                    } = event
                    {
                        events.lock().unwrap_or_else(|e| e.into_inner()).observe(
                            &event,
                            "",
                            Device::Cpu,
                            false,
                        );
                    }
                })),
            })
            .await
            .map_err(|_| Issue::Start)?;
        if evidence
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .operational_error()
        {
            return Err(Issue::Resources);
        }
        if !output.success {
            tracing::debug!(detail = %output.failure_detail(), "Geometry kernel capability failed");
            return Err(Issue::Device);
        }
    }
    let mut outputs = Vec::with_capacity(2);
    for (request, _) in requests {
        if !gpu {
            // The production reference implementation, not a fabricated
            // receipt. This bounded fixture is cancellation-aware as well.
            let copy = request.clone();
            let token = cancel.clone();
            tokio::task::spawn_blocking(move || -> inference::Result<()> {
                let mut stats = job::Stats::default();
                let output = job::execute_reference_observed(&copy, &token, |_, _| {}, &mut stats)?;
                copy.seal(copy.device.name.clone(), output, stats)?;
                Ok(())
            })
            .await
            .map_err(|_| Issue::Start)?
            .map_err(|_| Issue::Output)?;
        }
        let receipt = job::verify_receipt(&request).map_err(|_| Issue::Output)?;
        if gpu
            && (receipt.stats.dispatches == 0
                || receipt.stats.pairs <= receipt.stats.corrected_pairs)
        {
            return Err(Issue::Output);
        }
        if !matches!(&receipt.output, Output::FreeSpace { maps } if maps.len() == views.len())
            && !matches!(
                &receipt.output,
                Output::Votes {
                    maximum: Some(_),
                    count: 128,
                    ..
                }
            )
        {
            return Err(Issue::Output);
        }
        outputs.push(receipt.output);
    }
    timing(
        if gpu {
            "actual GPU geometry pair and receipts"
        } else {
            "actual CPU geometry pair and receipts"
        },
        started,
    );
    Ok(outputs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cpu_rescue_after_moge_timeout_uses_only_the_remaining_extra_budget() {
        let now = tokio::time::Instant::now();
        let ordinary = now - Duration::from_secs(1);
        for has_adapter in [false, true] {
            assert_eq!(
                compute_cpu_deadline(ordinary, has_adapter, true),
                now + Duration::from_secs(9)
            );
        }
        assert_eq!(compute_cpu_deadline(ordinary, false, false), ordinary);
        let child = ProcessManager::new().short_probe();
        let forbidden = || async { panic!("must not poll an expired or cancelled operation") };
        assert_eq!(
            before::<()>(&child, ordinary, forbidden()).await,
            Err(Issue::Timeout)
        );
        child.cancel();
        assert_eq!(
            before::<()>(&child, now + DEADLINE, forbidden()).await,
            Err(Issue::Start)
        );
    }

    #[test]
    fn only_timeout_is_cached_briefly_and_valid_inference_survives_compute_retry() {
        for issue in [
            Issue::Timeout,
            Issue::Start,
            Issue::Capacity,
            Issue::Resources,
        ] {
            let saved = Report {
                inference: Some(Ok(InferenceRoute {
                    device: Device::Cpu,
                    expected_adapter: None,
                    reason: None,
                })),
                compute: Some(Err(issue)),
            };
            assert_eq!(
                saved.reusable(Duration::from_secs(29)).complete(false),
                issue == Issue::Timeout
            );
            let retry = saved.reusable(Duration::from_secs(30));
            assert!(retry.complete(true));
            assert!(!retry.complete(false));
            assert_eq!(
                Report::failed(issue)
                    .reusable(Duration::ZERO)
                    .complete(true),
                issue == Issue::Timeout
            );
        }
    }

    #[test]
    fn alpha_admission_does_not_require_free_space_or_vote_compute() {
        let selected = GpuDeviceOption {
            legacy_ids: vec![],
            local_device_id: "fixture".into(),
            name: "Fixture GPU".into(),
            vendor: "fixture".into(),
            device_kind: gpu_selection::BrushDeviceKind::DiscreteGpu,
            adapter_index: 0,
            total_memory_mb: Some(8192),
            driver: None,
            compute_capability: None,
            colmap_compatible: false,
            colmap_gpu_index: None,
            recommended: true,
            selection_confidence: SelectionConfidence::UniqueModel,
            duplicate_model: false,
            geometry_adapter: None,
            physical: None,
        };
        let mut report = Report {
            inference: Some(Ok(InferenceRoute {
                device: Device::Cpu,
                expected_adapter: None,
                reason: None,
            })),
            compute: None,
        };
        assert!(report.complete(true));
        assert!(!report.complete(false));
        report.compute = Some(Err(Issue::Timeout));
        assert_eq!(
            report.result(&selected, "fixture", false),
            Err(Issue::Timeout)
        );
        let views = CheckedReport {
            selected: selected.clone(),
            sha256: "fixture".into(),
            report: report.clone(),
        }
        .views();
        // A failed full qualification must not hide the independently
        // verified normal-only route or require another GPU/CPU inference.
        assert_eq!(views.full.state, Status::Timeout);
        assert_eq!(views.full.reason, Some(Issue::Timeout));
        assert_eq!(views.normals_only.state, Status::Cpu);
        assert_eq!(views.normals_only.reason, None);
        report.compute = Some(Ok(ComputeBackend::Webgpu));
        let views = CheckedReport {
            selected: selected.clone(),
            sha256: "fixture".into(),
            report: report.clone(),
        }
        .views();
        assert_eq!(views.full.state, Status::Mixed);
        assert_eq!(views.normals_only.state, Status::Cpu);
        let result = report.result(&selected, "fixture", true);
        assert!(matches!(View::from_result(&result).state, Status::Cpu));
        let route = result.unwrap();
        assert_eq!(route.compute, None);
        assert_eq!(route.selection, selected.selection());
    }

    #[tokio::test]
    async fn capability_fixture_exercises_actual_reference_outputs() {
        let temp = tempfile::tempdir().unwrap();
        let (views, votes) = compute_fixture(temp.path()).unwrap();
        let resources: inference::Resources = serde_json::from_value(serde_json::json!({
            "version": 1,
            "platform": std::env::consts::OS,
            "architecture": std::env::consts::ARCH,
            "runtimeVersion": "fixture",
            "worker": {"path": "worker", "sha256": "0".repeat(64)},
            "runtime": {"path": "runtime", "sha256": "0".repeat(64)},
            "brushSha256": "0".repeat(64),
            "models": {}
        }))
        .unwrap();
        run_compute(
            Path::new("unused"),
            &resources,
            "",
            temp.path(),
            &views,
            &votes,
            AdapterBinding {
                name: "CPU".into(),
                kind: "Cpu".into(),
                backend: "Reference".into(),
                vendor_id: 0,
                device_id: 0,
                pci_bus_id: None,
            },
            false,
            &ProcessManager::new(),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    #[ignore = "Requires the locked local inference pack and an idle native GPU"]
    async fn native_complete_capability_and_cache_latency() {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let (engines, root, lock_path) = match (
            std::env::var_os("OOOSPLAT_P106_TEST_ENGINES"),
            std::env::var_os("OOOSPLAT_P106_TEST_ROOT"),
        ) {
            (Some(engines), Some(root)) => {
                let engines = PathBuf::from(engines).canonicalize().unwrap();
                let root = PathBuf::from(root);
                assert!(root.is_absolute());
                let manifest =
                    PathBuf::from(std::env::var_os("OOOSPLAT_INFERENCE_RESOURCES").unwrap());
                assert_eq!(
                    manifest.canonicalize().unwrap(),
                    engines
                        .join("inference/bundle/resources.json")
                        .canonicalize()
                        .unwrap()
                );
                (
                    EnginePaths::from_root(engines),
                    root.clone(),
                    root.join("generation.lock"),
                )
            }
            (None, None) => (
                EnginePaths::from_root(workspace.join("engines")),
                workspace.join(".cache/p091-native-capability"),
                crate::tasks::TaskService::desktop_execution_lock().unwrap(),
            ),
            _ => panic!("Specify both private test roots"),
        };
        let _lock = preview_lock(&lock_path)
            .expect("native capability check requires an idle generation lock");
        let inventory = gpu_selection::inventory(&engines, true).await.unwrap();
        let selected = inventory.devices.iter().find(|d| d.recommended).unwrap();
        let started = Instant::now();
        let gpu = check_report(
            &engines,
            selected,
            false,
            true,
            None,
            false,
            &root,
            tokio::time::Instant::now() + DEADLINE,
        )
        .await
        .and_then(|receipt| receipt.route(false));
        println!(
            "native qualified capability: {:?}, cold_ms={}",
            View::from_result(&gpu),
            started.elapsed().as_millis()
        );
        let gpu = gpu.expect("real full-capability check");
        assert_ne!(
            gpu.device,
            Device::Cpu,
            "native test requires actual inference GPU"
        );
        assert_eq!(gpu.compute, Some(ComputeBackend::Webgpu));
        let started = Instant::now();
        let cached = check_report(
            &engines,
            selected,
            false,
            false,
            None,
            false,
            &root,
            tokio::time::Instant::now() + DEADLINE,
        )
        .await
        .and_then(|receipt| receipt.route(false))
        .unwrap();
        assert_eq!(gpu.device, cached.device);
        assert_eq!(gpu.compute, cached.compute);
        println!("cached_ms={}", started.elapsed().as_millis());
        assert!(started.elapsed() < Duration::from_millis(100));
        let started = Instant::now();
        let refreshed = check_report(
            &engines,
            selected,
            false,
            true,
            None,
            false,
            &root,
            tokio::time::Instant::now() + DEADLINE,
        )
        .await
        .unwrap()
        .route(false)
        .unwrap();
        assert_eq!(gpu, refreshed);
        println!("refreshed_ms={}", started.elapsed().as_millis());
        // Exercise the same conservative CPU-only route used by unconfirmed
        // or unsupported adapters, still using the real locked worker/model.
        let mut cpu_selected = selected.clone();
        cpu_selected.selection_confidence = SelectionConfidence::Ordered;
        cpu_selected.geometry_adapter = None;
        let started = Instant::now();
        let cpu = check_report(
            &engines,
            &cpu_selected,
            false,
            true,
            None,
            false,
            &root,
            tokio::time::Instant::now() + DEADLINE,
        )
        .await
        .and_then(|receipt| receipt.route(false));
        println!(
            "native cpu capability: {:?}, cold_ms={}",
            View::from_result(&cpu),
            started.elapsed().as_millis()
        );
        let cpu = cpu.expect("real CPU inference and geometry check");
        assert_eq!(cpu.device, Device::Cpu);
        assert_eq!(cpu.compute, Some(ComputeBackend::Cpu));
        let fixture = root.join(format!("parity-{}", uuid::Uuid::new_v4()));
        let (views, votes) = compute_fixture(&fixture).unwrap();
        let manifest = local_manifest(&engines.brush)
            .unwrap()
            .canonicalize()
            .unwrap();
        let resources = read_resource_manifest(&manifest).unwrap();
        let sha = inference::sha256(&manifest).unwrap();
        let native = run_compute(
            &manifest,
            &resources,
            &sha,
            &fixture,
            &views,
            &votes,
            selected.geometry_adapter.clone().unwrap(),
            true,
            &ProcessManager::new(),
        )
        .await
        .unwrap();
        let reference = run_compute(
            &manifest,
            &resources,
            &sha,
            &fixture,
            &views,
            &votes,
            AdapterBinding {
                name: "CPU".into(),
                kind: "Cpu".into(),
                backend: "Reference".into(),
                vendor_id: 0,
                device_id: 0,
                pci_bus_id: None,
            },
            false,
            &ProcessManager::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            inference::identity(&native).unwrap(),
            inference::identity(&reference).unwrap()
        );
        println!("small native free-space/votes outputs equal CPU reference");
    }
}
