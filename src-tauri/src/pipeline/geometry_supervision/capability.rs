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
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

const INFERENCE_DEADLINE: Duration = Duration::from_secs(10);
const COMPUTE_DEADLINE: Duration = Duration::from_secs(20);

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
    fn cacheable(&self) -> Option<Self> {
        if self.inference.is_none() || matches!(self.inference, Some(Err(Issue::Timeout))) {
            return None;
        }
        Some(Self {
            inference: self.inference.clone(),
            compute: self
                .compute
                .filter(|result| !matches!(result, Err(Issue::Timeout))),
        })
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
                }
            }
            Err(reason) => Self {
                state: if *reason == Issue::Timeout {
                    Status::Timeout
                } else {
                    Status::Unavailable
                },
                reason: Some(*reason),
            },
        }
    }
}

struct Entry {
    selected: GpuDeviceOption,
    identity: AdmissionIdentity,
    sha256: String,
    report: Report,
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
        .retain(|entry| entry.selected.selection() != *selection);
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
    check_selection_report(
        engines,
        selection,
        normals_only,
        refresh,
        execution_lock_path,
        preview,
    )
    .await?
    .route(normals_only)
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
    let deadline = tokio::time::Instant::now() + INFERENCE_DEADLINE;
    let inventory = tokio::time::timeout_at(deadline, gpu_selection::inventory(engines, false))
        .await
        .map_err(|_| Issue::Timeout)?
        .map_err(|_| Issue::Device)?;
    let selected = inventory
        .devices
        .iter()
        .find(|d| d.selection() == *selection)
        .ok_or(Issue::Device)?;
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
    let mut report = {
        let mut entries = cache().lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|e| e.identity == identity);
        if refresh {
            entries.retain(|e| e.selected.selection() != selected.selection());
        }
        if let Some(entry) = entries.iter().find(|e| e.selected == *selected) {
            if entry.report.complete(normals_only) {
                return Ok(CheckedReport {
                    selected: selected.clone(),
                    sha256: entry.sha256.clone(),
                    report: entry.report.clone(),
                });
            }
            entry.report.clone()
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
    let process = ProcessManager::new();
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
    let mut timed_out = false;
    if report.inference.is_none() {
        let inference_fut = check_inference(
            &engines.brush,
            &manifest,
            &identity.resources,
            &sha,
            selected,
            &root,
            &process,
        );
        tokio::pin!(inference_fut);
        match tokio::time::timeout_at(deadline, &mut inference_fut).await {
            Ok(result) => report.inference = Some(result),
            Err(_) => {
                process.cancel();
                // A timeout isn't a detached GPU job. Wait for the owned
                // ProcessManager to terminate its job/process group and reap it.
                let _ = inference_fut.await;
                timed_out = true;
            }
        }
    }
    if !timed_out
        && report.inference.as_ref().is_some_and(|r| r.is_ok())
        && !normals_only
        && report.compute.is_none()
        && !cancel.is_cancelled()
    {
        let compute_deadline = tokio::time::Instant::now() + COMPUTE_DEADLINE;
        let compute_fut = check_compute(
            &manifest,
            &identity.resources,
            &sha,
            selected,
            &root,
            &process,
        );
        tokio::pin!(compute_fut);
        match tokio::time::timeout_at(compute_deadline, &mut compute_fut).await {
            Ok(result) => report.compute = Some(result),
            Err(_) => {
                process.cancel();
                let _ = compute_fut.await;
                timed_out = true;
            }
        }
    }
    if !timed_out && cancel.is_cancelled() {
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
    if let Some(cacheable) = report.cacheable() {
        entries.push(Entry {
            selected: selected.clone(),
            identity,
            sha256: sha.clone(),
            report: cacheable,
        });
    }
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
) -> std::result::Result<InferenceRoute, Issue> {
    let started = Instant::now();
    let cancel = process.child_token();
    let health = tokio::select! {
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
    verify_geometry_cli(brush, process, None)
        .await
        .map_err(|_| Issue::Resources)?;
    timing("static and Brush verification", started);
    let started = Instant::now();
    let mut gpu = None;
    let mut cpu_reason = None;
    if selected.selection_confidence != SelectionConfidence::Ordered {
        if let Some(pack) = resources.webgpu.as_ref() {
            if resources.bundled && pack.auto_bind {
                match qualify_bundled_adapter(manifest, resources, &selected.name, process, root)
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
                        cpu_reason = Some("webgpu_preflight_failed".into());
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
            match run_image(
                manifest,
                resources,
                sha,
                &gpu,
                &selected.name,
                root,
                process,
            )
            .await
            {
                Ok(()) => return Ok(gpu),
                Err(issue) => {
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
    run_image(
        manifest,
        resources,
        sha,
        &cpu,
        &selected.name,
        root,
        process,
    )
    .await?;
    Ok(cpu)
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
    selected_name: &str,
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
    let verified = Arc::new(AtomicBool::new(false));
    let observer: ProcessObserver = {
        let (verified, job, name) = (
            verified.clone(),
            request.job_id.clone(),
            selected_name.to_owned(),
        );
        Arc::new(move |event| {
            if let ProcessUpdate::Line {
                stream: ProcessStream::Stdout,
                line,
            } = event
            {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
                    if v["version"] == inference::PROTOCOL_VERSION
                        && v["event"] == "backendVerified"
                        && v["jobId"] == job
                        && v["provider"] == "WebGPU"
                        && v["adapter"]
                            .as_str()
                            .is_some_and(|a| a.eq_ignore_ascii_case(&name))
                        && v["gpuComputeNodes"].as_u64().is_some_and(|n| n > 0)
                    {
                        verified.store(true, Ordering::Release);
                    }
                }
            }
        })
    };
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
        .map_err(|_| Issue::Start)?;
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
    if !matches!(route.device, Device::Cpu) && !verified.load(Ordering::Acquire) {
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
) -> std::result::Result<ComputeBackend, Issue> {
    let fixture = root.join("compute");
    let (views, votes) = compute_fixture(&fixture).map_err(|_| Issue::Start)?;
    let cancel = process.child_token();
    let adapter = selected.geometry_adapter.clone().filter(|a| {
        cfg!(windows)
            && a.backend == "Vulkan"
            && job::supports_views(resources.geometry_compute_protocol, true, true)
    });
    if let Some(adapter) = adapter {
        if run_compute(
            manifest, resources, sha, &fixture, &views, &votes, adapter, true, process,
        )
        .await
        .is_ok()
        {
            return Ok(ComputeBackend::Webgpu);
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
    run_compute(
        manifest, resources, sha, &fixture, &views, &votes, cpu, false, process,
    )
    .await?;
    Ok(ComputeBackend::Cpu)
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
                observer: None,
            })
            .await
            .map_err(|_| Issue::Start)?;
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

    #[test]
    fn alpha_admission_does_not_require_free_space_or_vote_compute() {
        let selected = GpuDeviceOption {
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

    #[test]
    fn timeout_outcomes_are_not_cached_to_poison_future_checks() {
        let timed_out_inference = Report::failed(Issue::Timeout);
        assert!(timed_out_inference.cacheable().is_none());

        let partial = Report {
            inference: Some(Ok(InferenceRoute {
                device: Device::WebGpu { index: 0 },
                expected_adapter: Some("NVIDIA GeForce RTX 4070 Ti SUPER".into()),
                reason: None,
            })),
            compute: Some(Err(Issue::Timeout)),
        };
        let cached = partial
            .cacheable()
            .expect("verified inference route should remain cached");
        assert!(cached.inference.as_ref().is_some_and(|r| r.is_ok()));
        assert!(cached.compute.is_none());
        assert!(!cached.complete(false));
        assert!(cached.complete(true));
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
        let engines = EnginePaths::from_root(workspace.join("engines"));
        let lock_path = crate::tasks::TaskService::desktop_execution_lock().unwrap();
        let _lock = preview_lock(&lock_path)
            .expect("native capability check requires an idle generation lock");
        let inventory = gpu_selection::inventory(&engines, true).await.unwrap();
        let selected = inventory.devices.iter().find(|d| d.recommended).unwrap();
        let root = workspace.join(".cache/p091-native-capability");
        let started = Instant::now();
        let gpu = check_report(
            &engines,
            selected,
            false,
            true,
            None,
            false,
            &root,
            tokio::time::Instant::now() + INFERENCE_DEADLINE,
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
            tokio::time::Instant::now() + INFERENCE_DEADLINE,
        )
        .await
        .and_then(|receipt| receipt.route(false))
        .unwrap();
        assert_eq!(gpu.device, cached.device);
        assert_eq!(gpu.compute, cached.compute);
        println!("cached_ms={}", started.elapsed().as_millis());
        assert!(started.elapsed() < Duration::from_millis(100));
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
            tokio::time::Instant::now() + INFERENCE_DEADLINE,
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
