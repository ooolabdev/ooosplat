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

impl From<preflight::Stop> for Issue {
    fn from(stop: preflight::Stop) -> Self {
        match stop {
            preflight::Stop::Cancelled => Self::Start,
            preflight::Stop::Stalled => Self::Timeout,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ComputeBackend {
    Cpu,
    Webgpu,
}

/// Optional desktop feedback only. A stage is neither device proof nor a
/// heartbeat for the worker's inactivity watchdog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CheckStage {
    Resources,
    Brush,
    Adapter,
    InferenceWebgpu,
    InferenceCpu,
    ComputeWebgpu,
    ComputeCpu,
}

type StageChannel = tauri::ipc::Channel<CheckStage>;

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

/// An explicit diagnostic can qualify both material modes. Display-only
/// startup estimates never populate the generation admission cache.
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
    fn label(self) -> &'static str {
        match self {
            Self::Resources => "resources",
            Self::Device => "device",
            Self::Unconfirmed => "unconfirmed",
            Self::Capacity => "capacity",
            Self::Start => "start",
            Self::Output => "output",
            Self::Timeout => "timeout",
        }
    }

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
    #[cfg(test)]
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
    revision: u64,
    selected: GpuDeviceOption,
    identity: Arc<AdmissionIdentity>,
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

fn cache_device(selected: &GpuDeviceOption) -> GpuDeviceOption {
    let mut key = selected.clone();
    // The inventory invalidates stale results on rebinding. Session-local
    // registry IDs never identify a reusable model or compute result.
    if let Some(gpu) = &mut key.physical {
        gpu.registry_id = None;
    }
    if let Some(adapter) = &mut key.geometry_adapter {
        adapter.registry_id = None;
    }
    key
}

pub(in crate::pipeline) fn qualified_index(selected: &GpuDeviceOption, sha: &str) -> Option<u32> {
    let key = cache_device(selected);
    let entries = cache().lock().unwrap_or_else(|e| e.into_inner());
    let e = entries
        .iter()
        .find(|e| e.selected == key && e.identity.sha == sha)?;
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
static PUBLISHED: AtomicU64 = AtomicU64::new(0);
static SERIAL: OnceLock<Arc<tokio::sync::Mutex<()>>> = OnceLock::new();
static PREVIEW_BLOCKS: AtomicU64 = AtomicU64::new(0);

// Register before any await, including inventory, hashing and lock acquisition.
// Every optional waiter belongs to the selected card's cancellation tree.
#[derive(Default)]
struct Checks {
    all: ProcessManager,
    preview: Option<(GpuSelection, ProcessManager)>,
    phases: BTreeMap<String, std::sync::Weak<tokio::sync::Mutex<()>>>,
}
impl Checks {
    // Share a card's ongoing phase even while it releases the native lane
    // for a disk recheck. Neither other cards nor generation wait on this.
    fn phase(&mut self, device: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.phases.retain(|_, phase| phase.strong_count() != 0);
        let slot = self.phases.entry(device.to_owned()).or_default();
        slot.upgrade().unwrap_or_else(|| {
            let phase = Arc::default();
            *slot = Arc::downgrade(&phase);
            phase
        })
    }

    fn begin(
        &mut self,
        selection: &GpuSelection,
        preview: bool,
        refresh: bool,
    ) -> std::result::Result<ProcessManager, Issue> {
        if self.all.child_token().is_cancelled() {
            return Err(Issue::Start);
        }
        if !preview {
            return Ok(self.all.short_probe());
        }
        if PREVIEW_BLOCKS.load(Ordering::Acquire) != 0 {
            return Err(Issue::Start);
        }
        if self
            .preview
            .as_ref()
            .is_some_and(|(current, _)| refresh || current != selection)
        {
            self.cancel_preview();
        }
        let (_, group) = self
            .preview
            .get_or_insert_with(|| (selection.clone(), self.all.short_probe()));
        Ok(group.short_probe())
    }

    fn cancel_preview(&mut self) {
        if let Some((_, group)) = self.preview.take() {
            group.cancel();
        }
    }
}

fn serial() -> Arc<tokio::sync::Mutex<()>> {
    SERIAL.get_or_init(Default::default).clone()
}
fn checks() -> std::sync::MutexGuard<'static, Checks> {
    static CHECKS: OnceLock<Mutex<Checks>> = OnceLock::new();
    CHECKS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}
fn cache() -> &'static Mutex<Vec<Entry>> {
    CACHE.get_or_init(Default::default)
}

pub(crate) fn cancel_preview() {
    checks().cancel_preview();
}

/// Exit only. Formal generation has a separate ProcessManager. Static
/// verification may finish independently and never owns the execution lane.
pub(crate) async fn shutdown_checks() {
    checks().all.cancel();
    drop(serial().lock_owned().await);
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

pub(crate) fn invalidate(selection: &GpuSelection) {
    cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|entry| !entry.selected.matches_selection(selection));
}

// A manual retry of failed geometry need not repeat successful inference.
// Pack::cached still requires the freshly verified resource identity. A full
// refresh of a working route, a changed device or a resource failure starts over.
fn reset_preview(entries: &mut Vec<Entry>, key: &GpuDeviceOption, normals_only: bool) -> bool {
    let selection = key.selection();
    let mut retry_compute = false;
    entries.retain_mut(|entry| {
        if !entry.selected.matches_selection(&selection) {
            return true;
        }
        if !normals_only
            && entry.selected == *key
            && matches!(entry.report.inference, Some(Ok(_)))
            && matches!(
                entry.report.compute,
                Some(Err(Issue::Timeout
                    | Issue::Device
                    | Issue::Capacity
                    | Issue::Output))
            )
        {
            entry.report.compute = None;
            retry_compute = true;
            return true;
        }
        false
    });
    retry_compute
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
    caller_cancel: Option<&CancellationToken>,
) -> std::result::Result<Route, Issue> {
    let mut route = Box::pin(check_selection_report(
        engines,
        selection,
        normals_only,
        refresh,
        execution_lock_path,
        preview,
        caller_cancel,
        None,
    ))
    .await?
    .route(normals_only)?;
    // Cache by the canonical physical device. Keep the task's frozen ID.
    route.selection = selection.clone();
    Ok(route)
}

pub(crate) async fn check_selection_view(
    engines: &EnginePaths,
    selection: &GpuSelection,
    normals_only: bool,
    refresh: bool,
    execution_lock_path: &Path,
    on_progress: Option<StageChannel>,
) -> View {
    let result = Box::pin(check_selection_report(
        engines,
        selection,
        normals_only,
        refresh,
        Some(execution_lock_path),
        true,
        None,
        on_progress,
    ))
    .await
    .and_then(|receipt| receipt.route(normals_only));
    View::from_result(&result)
}

pub(crate) async fn check_selection_views(
    engines: &EnginePaths,
    selection: &GpuSelection,
    refresh: bool,
    execution_lock_path: &Path,
    on_progress: Option<StageChannel>,
) -> Views {
    match Box::pin(check_selection_report(
        engines,
        selection,
        false,
        refresh,
        Some(execution_lock_path),
        true,
        None,
        on_progress,
    ))
    .await
    {
        Ok(receipt) => receipt.views(),
        Err(issue) => Views::failed(issue),
    }
}

#[allow(clippy::too_many_arguments)]
async fn check_selection_report(
    engines: &EnginePaths,
    selection: &GpuSelection,
    normals_only: bool,
    refresh: bool,
    execution_lock_path: Option<&Path>,
    preview: bool,
    caller_cancel: Option<&CancellationToken>,
    on_progress: Option<StageChannel>,
) -> std::result::Result<CheckedReport, Issue> {
    if caller_cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(Issue::Start);
    }
    let started = Instant::now();
    let process = checks().begin(selection, preview, refresh)?;
    let cancel = process.child_token();
    let work = async {
        // Reuse the snapshot already refreshed by the desktop. The driver
        // enumerators retain their own limits, independent of worker progress.
        let inventory = waiting(&cancel, gpu_selection::inventory(engines, false))
            .await?
            .map_err(|_| Issue::Unconfirmed)?;
        let selected = inventory.find(selection).ok_or(Issue::Unconfirmed)?;
        let root = crate::project::catalog::app_data_root().map_err(|_| Issue::Start)?;
        Box::pin(check_report(
            engines,
            selected,
            normals_only,
            refresh,
            execution_lock_path,
            &process,
            &root,
            inventory.single_physical(selected),
            on_progress,
        ))
        .await
    };
    let result = with_caller_cancel(&process, caller_cancel, work).await;
    let outcome = if cancel.is_cancelled() {
        "cancelled"
    } else {
        match result
            .as_ref()
            .map_err(|e| *e)
            .and_then(|r| r.route(normals_only))
        {
            Ok(_) => "verified",
            Err(reason) => reason.label(),
        }
    };
    crate::auxiliary_log::record(
        if normals_only { "normals" } else { "full" },
        outcome,
        started.elapsed(),
    );
    if cancel.is_cancelled() {
        Err(Issue::Start)
    } else {
        result
    }
}

// A GUI submission can be cancelled before a task/run exists. Cancel only
// its own manager and let the owner reap any already-started descendants.
async fn with_caller_cancel<T>(
    process: &ProcessManager,
    caller: Option<&CancellationToken>,
    work: impl std::future::Future<Output = std::result::Result<T, Issue>>,
) -> std::result::Result<T, Issue> {
    let Some(caller) = caller else {
        return work.await;
    };
    if caller.is_cancelled() {
        return Err(Issue::Start);
    }
    tokio::pin!(work);
    tokio::select! {
        biased;
        _ = caller.cancelled() => {
            process.cancel();
            let _ = work.await;
            Err(Issue::Start)
        }
        result = &mut work => result,
    }
}

// Only for waiters. A native work future must always be drained by its owner.
async fn waiting<T>(
    cancel: &CancellationToken,
    work: impl std::future::Future<Output = T>,
) -> std::result::Result<T, Issue> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Issue::Start),
        result = work => Ok(result),
    }
}

struct Pack {
    brush: PathBuf,
    identity: Arc<AdmissionIdentity>,
}

impl Pack {
    async fn ready(brush: &Path, refresh: bool) -> std::result::Result<Self, Issue> {
        let (health, identity) = verified_model_health(brush, refresh).await;
        if health.state != GeometryModelState::Ready {
            return Err(Issue::Resources);
        }
        Ok(Self {
            brush: brush.to_owned(),
            identity: identity.ok_or(Issue::Resources)?,
        })
    }

    // This includes content hashing on volumes without trustworthy change
    // records. Call only with both native execution guards released.
    async fn unchanged(&self, cancel: &CancellationToken) -> std::result::Result<(), Issue> {
        let current = waiting(
            cancel,
            sample_identity(&self.identity.manifest, &self.brush),
        )
        .await?;
        if current.is_ok_and(|identity| identity == *self.identity) {
            Ok(())
        } else {
            Err(Issue::Resources)
        }
    }

    // Brush --help may itself have taken a long time. Keep the original
    // whole-file checks of worker and runtime independent of cache digests.
    async fn confirm_worker(&self, cancel: &CancellationToken) -> std::result::Result<(), Issue> {
        let before = self.identity.clone();
        waiting(
            cancel,
            blocking(move || {
                #[cfg(feature = "e2e")]
                if crate::testing::enabled() && !crate::testing::bundled_geometry() {
                    return Ok(());
                }
                let root = before
                    .manifest
                    .parent()
                    .ok_or_else(|| geometry::invalid("Missing resource root"))?;
                for asset in [&before.resources.worker, &before.resources.runtime] {
                    before
                        .resources
                        .verify_asset(root, asset)
                        .map_err(inference_error)?;
                }
                Ok(())
            }),
        )
        .await?
        .map_err(|_| Issue::Resources)
    }

    fn cached(&self, key: &GpuDeviceOption, since: u64) -> Report {
        cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|entry| entry.identity == self.identity && entry.selected == *key)
            .map(|entry| {
                // A waiter shares the outcome of the phase it joined, including
                // a transient failure. A subsequent request can retry it.
                if entry.revision > since {
                    entry.report.clone()
                } else {
                    entry.report.reusable(entry.at.elapsed())
                }
            })
            .unwrap_or_default()
    }

    fn publish(
        &self,
        key: &GpuDeviceOption,
        report: &Report,
        cancel: &CancellationToken,
    ) -> std::result::Result<(), Issue> {
        // Cancellation and publication have a single ordering, including when
        // a refresh races the last native receipt.
        let _checks = checks();
        if cancel.is_cancelled() {
            return Err(Issue::Start);
        }
        let mut entries = cache().lock().unwrap_or_else(|e| e.into_inner());
        entries
            .retain(|e| e.identity == self.identity && e.selected.selection() != key.selection());
        entries.push(Entry {
            at: Instant::now(),
            revision: PUBLISHED.fetch_add(1, Ordering::AcqRel) + 1,
            selected: key.clone(),
            identity: self.identity.clone(),
            report: report.clone(),
        });
        Ok(())
    }
}

struct NativeLane<'a> {
    path: Option<&'a Path>,
    cancel: CancellationToken,
    progress: Option<StageChannel>,
    guards: Option<(Option<fs::File>, tokio::sync::OwnedMutexGuard<()>)>,
}

impl NativeLane<'_> {
    fn stage(&self, stage: CheckStage) {
        if let Some(channel) = &self.progress {
            if !self.cancel.is_cancelled() {
                // A closed webview must not affect admission or CPU recovery.
                let _ = channel.send(stage);
            }
        }
    }

    async fn acquire(&mut self, pack: &Pack) -> std::result::Result<(), Issue> {
        // After a queue wait, release the reservation before rechecking the
        // files. Never launch from a stale pre-wait snapshot.
        let serial = loop {
            if let Ok(guard) = serial().try_lock_owned() {
                break guard;
            }
            drop(waiting(&self.cancel, serial().lock_owned()).await?);
            pack.unchanged(&self.cancel).await?;
        };
        if self.cancel.is_cancelled() {
            return Err(Issue::Start);
        }
        let file = self
            .path
            .map(preview_lock)
            .transpose()
            .map_err(|_| Issue::Start)?;
        self.guards = Some((file, serial));
        Ok(())
    }

    async fn recheck(&mut self, pack: &Pack) -> std::result::Result<(), Issue> {
        // Never block normal generation or the viewer on a retry's disk I/O.
        self.guards = None;
        self.stage(CheckStage::Resources);
        let started = Instant::now();
        let result = waiting(
            &self.cancel,
            verify_pack(&pack.identity.manifest, &pack.identity.sha, &self.cancel),
        )
        .await?;
        if self.cancel.is_cancelled() {
            return Err(Issue::Start);
        }
        crate::auxiliary_log::record(
            "recheck",
            if result.is_ok() {
                "verified"
            } else {
                "resources"
            },
            started.elapsed(),
        );
        result.map_err(|_| Issue::Resources)?;
        pack.unchanged(&self.cancel).await?;
        self.acquire(pack).await
    }
}

#[allow(clippy::too_many_arguments)]
async fn check_report(
    engines: &EnginePaths,
    selected: &GpuDeviceOption,
    normals_only: bool,
    refresh: bool,
    execution_lock_path: Option<&Path>,
    process: &ProcessManager,
    temp_root: &Path,
    single_physical: bool,
    progress: Option<StageChannel>,
) -> std::result::Result<CheckedReport, Issue> {
    let started = Instant::now();
    let since = PUBLISHED.load(Ordering::Acquire);
    let cancel = process.child_token();
    let key = cache_device(selected);
    let mut retry_compute = false;
    if refresh {
        let _checks = checks();
        if cancel.is_cancelled() {
            return Err(Issue::Start);
        }
        let mut entries = cache().lock().unwrap_or_else(|e| e.into_inner());
        retry_compute = reset_preview(&mut entries, &key, normals_only);
    }
    let mut lane = NativeLane {
        path: execution_lock_path,
        cancel: cancel.clone(),
        progress,
        guards: None,
    };
    lane.stage(CheckStage::Resources);
    let brush = engines.brush.as_path();
    let pack = waiting(&cancel, Pack::ready(brush, refresh)).await??;
    timing("resource verification", started);
    let mut report = if refresh && !retry_compute {
        Report::default()
    } else {
        pack.cached(&key, since)
    };
    if report.complete(normals_only) {
        crate::auxiliary_log::record("capability", "cache-hit", started.elapsed());
    } else {
        // Simulated display health is not a pack verification. Check the
        // fixture independently on admission, still outside the native lane.
        #[cfg(feature = "e2e")]
        if crate::testing::enabled() {
            waiting(
                &cancel,
                verify_pack(&pack.identity.manifest, &pack.identity.sha, &cancel),
            )
            .await?
            .map_err(|_| Issue::Resources)?;
        }
        fs::create_dir_all(temp_root).map_err(|_| Issue::Start)?;
        let temp = tempfile::Builder::new()
            .prefix("geometry-capability-")
            .tempdir_in(temp_root)
            .map_err(|_| Issue::Start)?;
        let root = temp.path().canonicalize().map_err(|_| Issue::Start)?;
        let shared = checks().phase(&key.local_device_id);
        // Publish each verified phase separately. A normals-only reader may
        // take the receipt immediately, even while geometry is still running.
        for compute in [false, true] {
            if report.complete(normals_only) {
                break;
            }
            let _phase = match shared.try_lock() {
                Ok(guard) => guard,
                Err(_) => {
                    let guard = waiting(&cancel, shared.lock()).await?;
                    pack.unchanged(&cancel).await?;
                    guard
                }
            };
            if compute || !refresh || retry_compute {
                report = pack.cached(&key, since);
            }
            if report.complete(normals_only) {
                crate::auxiliary_log::record("capability", "shared", started.elapsed());
                break;
            }
            if !compute && report.inference.is_some() {
                continue;
            }
            lane.acquire(&pack).await?;
            let phase = Instant::now();
            if compute {
                if !matches!(report.inference, Some(Ok(_))) {
                    return Err(Issue::Start);
                }
                let result =
                    Box::pin(check_compute(&pack, selected, &root, process, &mut lane)).await;
                crate::auxiliary_log::record(
                    "geometry",
                    outcome(&cancel, &result),
                    phase.elapsed(),
                );
                report.compute = Some(result);
            } else {
                let result = Box::pin(check_inference(
                    brush,
                    &pack,
                    selected,
                    &root,
                    process,
                    &mut lane,
                    single_physical,
                ))
                .await;
                crate::auxiliary_log::record(
                    "inference",
                    outcome(&cancel, &result),
                    phase.elapsed(),
                );
                report.inference = Some(result);
            }
            lane.guards = None;
            if cancel.is_cancelled() {
                return Err(Issue::Start);
            }
            lane.stage(CheckStage::Resources);
            pack.unchanged(&cancel).await?;
            pack.publish(&key, &report, &cancel)?;
        }
    }
    if cancel.is_cancelled() {
        return Err(Issue::Start);
    }
    Ok(CheckedReport {
        selected: selected.clone(),
        sha256: pack.identity.sha.clone(),
        report,
    })
}

fn outcome<T>(cancel: &CancellationToken, result: &std::result::Result<T, Issue>) -> &'static str {
    if cancel.is_cancelled() {
        "cancelled"
    } else {
        result.as_ref().map_or_else(|e| e.label(), |_| "verified")
    }
}

// The inventory decision includes every DXGI render device, even those
// missing from Brush. An ordinal is only a hint for the worker's own MatMul.
pub(in crate::pipeline) fn direct_index(
    single_physical: bool,
    locked: bool,
    resources: &inference::Resources,
    selected: &GpuDeviceOption,
) -> Option<u32> {
    let provider = resources.webgpu.as_ref()?;
    let gpu = selected.physical.as_ref()?;
    (cfg!(windows)
        && single_physical
        && locked
        && resources.bundled
        && provider.auto_bind
        && provider.dawn_backend.as_deref() == Some("D3D12")
        && selected.selection_confidence == SelectionConfidence::PciIdentity
        && !selected.duplicate_model
        && gpu.luid != 0
        && gpu.vendor_id != 0
        && gpu.device_id != 0
        && !gpu.pci_bus_id.is_empty()
        && gpu.registry_id.is_none()
        && gpu.preferred_index < PROBE_ADAPTER_LIMIT
        && !selected.name.trim().is_empty()
        && selected.name.len() <= 160
        && !selected.name.chars().any(char::is_control))
    .then_some(gpu.preferred_index)
}

async fn check_inference(
    brush: &Path,
    pack: &Pack,
    selected: &GpuDeviceOption,
    root: &Path,
    process: &ProcessManager,
    lane: &mut NativeLane<'_>,
    single_physical: bool,
) -> std::result::Result<InferenceRoute, Issue> {
    let started = Instant::now();
    let cli = process.short_probe();
    lane.stage(CheckStage::Brush);
    preflight::Progress::new("brush_help")
        .run(&cli, verify_geometry_cli(brush, &cli, None))
        .await?
        .map_err(|_| Issue::Resources)?;
    timing("Brush verification", started);
    lane.guards = None;
    lane.stage(CheckStage::Resources);
    pack.confirm_worker(&lane.cancel).await?;
    lane.acquire(pack).await?;
    let started = Instant::now();
    let resources = &pack.identity.resources;
    let eligible = if cfg!(windows) {
        selected.selection_confidence != SelectionConfidence::Ordered
    } else {
        NativePlatform::current().is_some_and(|platform| {
            native_provider(platform, resources)
                && pack.identity.gpu_locked
                && platform.target(selected).is_some()
        })
    };
    let mut cpu_reason = (!eligible
        && (cfg!(windows) || resources.webgpu.as_ref().is_some_and(|p| p.auto_bind)))
    .then(|| "webgpu_adapter_unconfirmed".to_owned());
    if !eligible && NativePlatform::current() == Some(NativePlatform::Apple) {
        let cause = if !pack.identity.gpu_locked {
            "provenance"
        } else if !native_provider(NativePlatform::Apple, resources) {
            "provider"
        } else {
            "unconfirmed"
        };
        crate::auxiliary_log::record("metal_inference", cause, started.elapsed());
    }
    let mut gpu = None;
    let route = |index| InferenceRoute {
        device: Device::WebGpu { index },
        expected_adapter: resources.bundled.then(|| selected.name.clone()),
        reason: None,
    };
    if let Some(provider) = resources.webgpu.as_ref().filter(|_| eligible) {
        if resources.bundled && provider.auto_bind {
            // Only the locked Windows worker proves both its synthetic dispatch
            // and the real model dispatch inside --request. A mismatch still
            // needs the bounded search. A hung candidate goes straight to CPU.
            if let Some(index) = direct_index(
                single_physical,
                locked_pack(&pack.identity.sha),
                resources,
                selected,
            ) {
                let direct = route(index);
                lane.stage(CheckStage::InferenceWebgpu);
                let result = run_image(pack, &direct, selected, root, &process.short_probe()).await;
                crate::auxiliary_log::record(
                    "direct_request",
                    outcome(&lane.cancel, &result),
                    started.elapsed(),
                );
                match result {
                    Ok(()) => return Ok(direct),
                    Err(Issue::Resources) => return Err(Issue::Resources),
                    Err(issue) => {
                        lane.recheck(pack).await?;
                        if issue != Issue::Unconfirmed {
                            cpu_reason =
                                Some(format!("webgpu_preflight_{issue:?}").to_ascii_lowercase());
                        }
                    }
                }
            }
            if cpu_reason.is_none() {
                lane.stage(CheckStage::Adapter);
                let (result, recheck) = probe_adapters(
                    &pack.identity.manifest,
                    resources,
                    Some(&pack.identity),
                    &selected.name,
                    selected.physical.as_ref(),
                    None,
                    process,
                    root,
                )
                .await
                .map_err(|_| {
                    if lane.cancel.is_cancelled() {
                        Issue::Start
                    } else {
                        Issue::Resources
                    }
                })?;
                if recheck.is_some() {
                    lane.recheck(pack).await?;
                }
                match result {
                    ProbeResult::Qualified(index) => gpu = Some(route(index)),
                    ProbeResult::Cpu(reason) => cpu_reason = Some(reason),
                    ProbeResult::Isolated(failure) => {
                        cpu_reason = Some(failure.kind.code().to_owned())
                    }
                }
            }
        } else if !resources.bundled {
            let mut indices = provider
                .adapters
                .iter()
                .filter(|(_, name)| name.eq_ignore_ascii_case(&selected.name));
            if let Some((&index, _)) = indices.next().filter(|_| indices.next().is_none()) {
                gpu = Some(route(index));
            }
        }
    }
    timing("adapter qualification", started);
    if let Some(gpu) = gpu {
        lane.stage(CheckStage::InferenceWebgpu);
        match run_image(pack, &gpu, selected, root, &process.short_probe()).await {
            Ok(()) => return Ok(gpu),
            Err(Issue::Resources) => return Err(Issue::Resources),
            Err(issue) => {
                lane.recheck(pack).await?;
                cpu_reason = Some(format!("webgpu_preflight_{issue:?}").to_ascii_lowercase());
            }
        }
    }
    if lane.cancel.is_cancelled() {
        return Err(Issue::Start);
    }
    if cpu_reason.is_some() {
        crate::auxiliary_log::record("inference", "cpu-fallback", started.elapsed());
    }
    let cpu = InferenceRoute {
        device: Device::Cpu,
        expected_adapter: None,
        reason: cpu_reason,
    };
    lane.stage(CheckStage::InferenceCpu);
    run_image(pack, &cpu, selected, root, &process.short_probe()).await?;
    Ok(cpu)
}

fn timing(stage: &str, started: Instant) {
    let elapsed = started.elapsed().as_millis() as u64;
    tracing::debug!(stage, elapsed_ms = elapsed, "Geometry capability phase");
    #[cfg(test)]
    eprintln!("geometry capability {stage}: {elapsed} ms");
}

fn image_file_issue(
    platform: Option<NativePlatform>,
    device: Device,
    io: bool,
    fallback: Issue,
) -> Issue {
    if io && platform == Some(NativePlatform::Apple) && matches!(device, Device::WebGpu { .. }) {
        Issue::Resources
    } else {
        fallback
    }
}

async fn run_image(
    pack: &Pack,
    route: &InferenceRoute,
    selected: &GpuDeviceOption,
    root: &Path,
    process: &ProcessManager,
) -> std::result::Result<(), Issue> {
    let started = Instant::now();
    if process.child_token().is_cancelled() {
        return Err(Issue::Start);
    }
    let manifest = &pack.identity.manifest;
    let resources = &pack.identity.resources;
    let directory = root.join(uuid::Uuid::new_v4().to_string());
    let input = directory.join("input");
    // A failed local read/write says nothing about Metal compatibility.
    let file_issue =
        |io, fallback| image_file_issue(NativePlatform::current(), route.device, io, fallback);
    fs::create_dir_all(&input).map_err(|_| file_issue(true, Issue::Start))?;
    let path = input.join("sample.png");
    image::RgbImage::from_fn(320, 240, |x, y| {
        image::Rgb([
            ((x * 3 + y) % 256) as u8,
            ((y * 3 + x / 2) % 256) as u8,
            ((x / 16 + y / 16) % 2 * 160 + 64) as u8,
        ])
    })
    .save(&path)
    .map_err(|e| file_issue(matches!(e, image::ImageError::IoError(_)), Issue::Start))?;
    let image = ImageInput {
        name: "sample.png".into(),
        sha256: inference::sha256(&path).map_err(|_| file_issue(true, Issue::Start))?,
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
        resource_sha256: pack.identity.sha.clone(),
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
        .map_err(|e| file_issue(e.io_error().is_some(), Issue::Start))?;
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
    let gpu = !matches!(route.device, Device::Cpu);
    let progress = preflight::Progress::new(if gpu { "moge_gpu" } else { "moge_cpu" });
    let observer = Evidence::observer(
        &evidence,
        &request,
        false,
        Some(progress.model_observer(request.job_id.clone(), gpu)),
    );
    let run = process.run_with_environment(
        ProcessSpec {
            executable: worker,
            args: vec!["--request".into(), path.into_os_string()],
            working_directory: runtime.parent().map(Path::to_owned),
            log_path: Some(root.join("moge.log")),
            observer: Some(observer),
        },
        &environment,
    );
    let result = progress.run(process, run).await;
    let evidence = evidence.lock().unwrap_or_else(|e| e.into_inner());
    if evidence.operational_error() {
        return Err(Issue::Resources);
    }
    let output = result?.map_err(|error| {
        if matches!(error, SplatError::Io(_)) {
            Issue::Resources
        } else {
            Issue::Start
        }
    })?;
    if !output.success {
        tracing::debug!(detail = %output.failure_detail(), "Geometry model capability failed");
        let detail = output.failure_detail().to_ascii_lowercase();
        return Err(
            if detail.contains("out of memory") || detail.contains("0x8007000e") {
                Issue::Capacity
            } else if matches!(
                compatibility_exit(route.device, &output),
                Some(
                    inference::GpuCompatibility::AdapterUnavailable
                        | inference::GpuCompatibility::AdapterUnconfirmed
                )
            ) {
                Issue::Unconfirmed
            } else if output.exit_code == Some(inference::GPU_INCOMPATIBLE_EXIT) {
                Issue::Device
            } else {
                Issue::Start
            },
        );
    }
    if gpu && !evidence.model_verified() {
        return Err(Issue::Unconfirmed);
    }
    if !progress.image_completed() {
        return Err(Issue::Output);
    }
    let receipt = inference::read_receipt(&request, &image, true)
        .map_err(|e| {
            if e.is::<std::io::Error>() {
                Issue::Resources
            } else {
                Issue::Output
            }
        })?
        .ok_or(Issue::Output)?;
    let dir = inference::receipt_dir(&request, &image, true).map_err(|_| Issue::Output)?;
    let depth = geometry::read_depth(&dir.join("depth.png"))
        .map_err(|e| file_issue(e.io_error().is_some(), Issue::Output))?;
    let normal = image::open(dir.join("normal.png"))
        .map_err(|e| file_issue(matches!(e, image::ImageError::IoError(_)), Issue::Output))?;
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

async fn check_compute(
    pack: &Pack,
    selected: &GpuDeviceOption,
    root: &Path,
    process: &ProcessManager,
    lane: &mut NativeLane<'_>,
) -> std::result::Result<ComputeBackend, Issue> {
    let started = Instant::now();
    let manifest = &pack.identity.manifest;
    let resources = &pack.identity.resources;
    let sha = &pack.identity.sha;
    let fixture = root.join("compute");
    let (views, votes) = compute_fixture(&fixture).map_err(|_| Issue::Start)?;
    let cancel = process.child_token();
    let metal = NativePlatform::current() == Some(NativePlatform::Apple);
    let adapter = if cfg!(windows) {
        selected.geometry_adapter.clone().filter(|a| {
            a.backend == "Vulkan"
                && job::supports_views(resources.geometry_compute_protocol, true, true)
        })
    } else {
        // The worker requires exactly MIN_BUDGET for its bounded fixture.
        // Apply the full production memory gate before starting either kernel.
        use crate::pipeline::geometry_compute;
        let adapter =
            geometry_compute::native_compute_adapter(selected, resources, pack.identity.gpu_locked);
        let eligible =
            adapter.filter(|_| geometry_compute::native_buffer_limit(selected).is_some());
        if metal && eligible.is_none() {
            let cause = if !pack.identity.gpu_locked {
                "provenance"
            } else if adapter.is_some() {
                "capacity"
            } else {
                "unconfirmed"
            };
            crate::auxiliary_log::record("metal_geometry", cause, started.elapsed());
        }
        eligible.cloned()
    };
    if let Some(adapter) = adapter {
        let child = process.short_probe();
        lane.stage(CheckStage::ComputeWebgpu);
        match run_compute(
            manifest, resources, sha, &fixture, &views, &votes, adapter, true, &child,
        )
        .await
        {
            Ok(_) => return Ok(ComputeBackend::Webgpu),
            Err(Issue::Resources | Issue::Start) => return Err(Issue::Resources),
            Err(issue) => {
                tracing::info!(?issue, "Checking reference geometry after GPU failure");
                if metal {
                    crate::auxiliary_log::record(
                        "metal_geometry",
                        issue.label(),
                        started.elapsed(),
                    );
                }
                if cancel.is_cancelled() {
                    return Err(Issue::Start);
                }
                lane.recheck(pack).await?;
                crate::auxiliary_log::record("geometry", "cpu-fallback", started.elapsed());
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
        registry_id: None,
    };
    let child = process.short_probe();
    lane.stage(CheckStage::ComputeCpu);
    run_compute(
        manifest, resources, sha, &fixture, &views, &votes, cpu, false, &child,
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
        let evidence = Arc::new(Mutex::new(Evidence::default()));
        let events = evidence.clone();
        let progress = preflight::Progress::new("geometry_gpu");
        let monitor = progress.clone();
        let free_id = requests[0].0.job_id.clone();
        let votes_id = requests[1].0.job_id.clone();
        let run = process.run(ProcessSpec {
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
                    stream: ProcessStream::Stdout,
                    line,
                } = &event
                {
                    monitor.geometry_line(line, &free_id, &votes_id);
                }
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
        });
        let result = progress.run(process, run).await;
        if evidence
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .operational_error()
        {
            return Err(Issue::Resources);
        }
        let output = result?.map_err(|_| Issue::Start)?;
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
            let votes = matches!(&copy.operation, Operation::Votes { .. });
            let progress =
                preflight::Progress::new(if votes { "votes_cpu" } else { "free_space_cpu" });
            let monitor = progress.clone();
            // Spawn inside the watched future so a cancelled operation never
            // starts detached reference work.
            progress
                .run(process, async move {
                    tokio::task::spawn_blocking(move || -> inference::Result<()> {
                        let mut stats = job::Stats::default();
                        let output = job::execute_reference_observed(
                            &copy,
                            &token,
                            |current, total| {
                                monitor.geometry(votes, current, total, None);
                            },
                            &mut stats,
                        )?;
                        copy.seal(copy.device.name.clone(), output, stats)?;
                        Ok(())
                    })
                    .await
                })
                .await?
                .map_err(|_| Issue::Start)?
                .map_err(|_| Issue::Output)?;
        }
        let receipt = job::verify_receipt(&request).map_err(|e| {
            if e.is::<std::io::Error>() {
                Issue::Resources
            } else {
                Issue::Output
            }
        })?;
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
    fn preview_stages_are_request_local_and_never_control_the_worker() {
        let cancel = CancellationToken::new();
        let (tx, rx) = std::sync::mpsc::channel();
        let lane = NativeLane {
            path: None,
            cancel: cancel.clone(),
            progress: Some(StageChannel::new(move |body| {
                let tauri::ipc::InvokeResponseBody::Json(stage) = body else {
                    panic!("expected only a stage name")
                };
                tx.send(stage).unwrap();
                Err(std::io::Error::other("closed webview").into())
            })),
            guards: None,
        };
        for (stage, name) in [
            (CheckStage::Resources, "resources"),
            (CheckStage::Brush, "brush"),
            (CheckStage::Adapter, "adapter"),
            (CheckStage::InferenceWebgpu, "inferenceWebgpu"),
            (CheckStage::InferenceCpu, "inferenceCpu"),
            (CheckStage::ComputeWebgpu, "computeWebgpu"),
            (CheckStage::ComputeCpu, "computeCpu"),
        ] {
            lane.stage(stage);
            assert_eq!(rx.try_recv().unwrap(), serde_json::json!(name).to_string());
            assert!(!cancel.is_cancelled());
        }
        cancel.cancel();
        lane.stage(CheckStage::InferenceCpu);
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn gui_cancel_drains_only_its_own_admission_and_does_not_start_cpu_rescue() {
        let mut checks = Checks::default();
        let selected = fixture_device().selection();
        let request = checks.begin(&selected, false, false).unwrap();
        let other = checks.begin(&selected, false, false).unwrap();
        let caller = CancellationToken::new();
        let child = request.short_probe();
        let token = child.child_token();
        let mut drained = false;
        let work = async {
            let result = preflight::Progress::new("gpu")
                .run(&child, async {
                    caller.cancel();
                    token.cancelled().await;
                    tokio::task::yield_now().await;
                    drained = true;
                })
                .await;
            assert_eq!(result, Err(preflight::Stop::Cancelled));
            let mut lane = NativeLane {
                path: None,
                cancel: request.child_token(),
                progress: None,
                guards: None,
            };
            lane.acquire(&fixture_pack(Path::new("unused"))).await?;
            panic!("cancelled GUI request attempted a CPU rescue")
        };
        assert_eq!(
            with_caller_cancel::<()>(&request, Some(&caller), work).await,
            Err(Issue::Start)
        );
        assert!(drained);
        assert!(!other.child_token().is_cancelled());
        assert_eq!(
            with_caller_cancel::<()>(&other, Some(&caller), async { panic!("late operation") })
                .await,
            Err(Issue::Start)
        );
        assert_eq!(
            with_caller_cancel(&other, None, async { Ok(1) }).await,
            Ok(1)
        );
    }

    #[tokio::test]
    async fn preview_switch_refresh_and_shutdown_cancel_waiters_before_they_can_launch() {
        let mut registrations = Checks::default();
        let a = fixture_device().selection();
        let mut b = a.clone();
        b.local_device_id = "another".into();
        let explicit = registrations.begin(&a, false, false).unwrap();
        let old = registrations.begin(&a, true, false).unwrap();
        let related = registrations.begin(&a, true, false).unwrap();
        let blocked = old.child_token();
        let waiter = waiting(&blocked, std::future::pending::<()>());
        tokio::pin!(waiter);
        tokio::select! {
            biased;
            _ = &mut waiter => panic!("no health receipt yet"),
            _ = tokio::task::yield_now() => {}
        }
        assert!(!related.child_token().is_cancelled());
        let next = registrations.begin(&b, true, false).unwrap();
        assert_eq!(waiter.await, Err(Issue::Start));
        assert!(related.child_token().is_cancelled());
        let refresh = registrations.begin(&b, true, true).unwrap();
        assert!(next.child_token().is_cancelled());
        assert!(!refresh.child_token().is_cancelled());
        registrations.cancel_preview();
        assert!(refresh.child_token().is_cancelled());
        assert!(!explicit.child_token().is_cancelled());
        registrations.all.cancel();
        assert!(explicit.child_token().is_cancelled());
        assert!(registrations.begin(&a, false, false).is_err());
        assert!(registrations.begin(&a, true, false).is_err());
        let mut lane = NativeLane {
            path: None,
            cancel: explicit.child_token(),
            progress: None,
            guards: None,
        };
        assert_eq!(
            lane.acquire(&fixture_pack(Path::new("unused"))).await,
            Err(Issue::Start)
        );
        assert!(lane.guards.is_none());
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
    fn manual_compute_retry_keeps_only_matching_verified_inference() {
        let pack = fixture_pack(Path::new("unused"));
        let selected = fixture_device();
        let mut other = selected.clone();
        other.local_device_id = "other".into();
        let entry = |device: &GpuDeviceOption, compute| Entry {
            at: Instant::now(),
            revision: 1,
            selected: device.clone(),
            identity: pack.identity.clone(),
            report: Report {
                inference: Some(Ok(InferenceRoute {
                    device: Device::Cpu,
                    expected_adapter: None,
                    reason: None,
                })),
                compute: Some(compute),
            },
        };
        let failed = || entry(&selected, Err(Issue::Timeout));
        let mut entries = vec![failed(), entry(&other, Ok(ComputeBackend::Webgpu))];
        assert!(reset_preview(&mut entries, &selected, false));
        assert_eq!(entries.len(), 2);
        assert!(entries[0].report.complete(true));
        assert!(!entries[0].report.complete(false));
        assert!(entries[1].report.complete(false));

        let mut changed = selected.clone();
        changed.driver = Some("new".into());
        for (key, saved, normals) in [
            (&selected, failed(), true),
            (&changed, failed(), false),
            (&selected, entry(&selected, Err(Issue::Resources)), false),
            (&selected, entry(&selected, Ok(ComputeBackend::Cpu)), false),
        ] {
            let mut entries = vec![saved];
            assert!(!reset_preview(&mut entries, key, normals));
            assert!(entries.is_empty());
        }
    }

    #[test]
    fn registry_ids_are_execution_only_even_in_the_session_cache() {
        let mut selected = fixture_device();
        selected.physical = Some(inference::PhysicalAdapter {
            registry_id: Some(41),
            ..Default::default()
        });
        selected.geometry_adapter = Some(AdapterBinding {
            name: selected.name.clone(),
            vendor_id: 0,
            device_id: 0,
            backend: "Metal".into(),
            kind: "IntegratedGpu".into(),
            pci_bus_id: None,
            registry_id: Some(41),
        });
        let key = cache_device(&selected);
        assert_eq!(key.physical.as_ref().unwrap().registry_id, None);
        assert_eq!(key.geometry_adapter.as_ref().unwrap().registry_id, None);
        selected.physical.as_mut().unwrap().registry_id = Some(42);
        selected.geometry_adapter.as_mut().unwrap().registry_id = Some(42);
        assert_eq!(cache_device(&selected), key);
        selected.driver = Some("new driver".into());
        assert_ne!(cache_device(&selected), key);
    }

    fn fixture_device() -> GpuDeviceOption {
        GpuDeviceOption {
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
        }
    }

    #[test]
    fn metal_probe_file_io_does_not_authorize_a_cpu_rescue() {
        let metal = Some(NativePlatform::Apple);
        let gpu = Device::WebGpu { index: 0 };
        for fallback in [Issue::Start, Issue::Output] {
            assert_eq!(
                image_file_issue(metal, gpu, true, fallback),
                Issue::Resources
            );
            assert_eq!(image_file_issue(metal, gpu, false, fallback), fallback);
            assert_eq!(
                image_file_issue(metal, Device::Cpu, true, fallback),
                fallback
            );
            for other in [None, Some(NativePlatform::Linux)] {
                assert_eq!(image_file_issue(other, gpu, true, fallback), fallback);
            }
        }
    }

    #[test]
    fn alpha_admission_does_not_require_free_space_or_vote_compute() {
        let selected = fixture_device();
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
        report.inference = Some(Ok(InferenceRoute {
            device: Device::WebGpu { index: 1 },
            expected_adapter: Some(selected.name.clone()),
            reason: None,
        }));
        report.compute = Some(Ok(ComputeBackend::Cpu));
        let mixed = View::from_result(&report.result(&selected, "fixture", false));
        assert_eq!(mixed.state, Status::Mixed);
        assert_eq!(mixed.inference, Some(ComputeBackend::Webgpu));
        assert_eq!(mixed.compute, Some(ComputeBackend::Cpu));
    }

    fn fixture_resources() -> inference::Resources {
        serde_json::from_value(serde_json::json!({
            "version": 1,
            "platform": std::env::consts::OS,
            "architecture": std::env::consts::ARCH,
            "runtimeVersion": "fixture",
            "worker": {"path": "worker", "sha256": "0".repeat(64)},
            "runtime": {"path": "runtime", "sha256": "0".repeat(64)},
            "brushSha256": "0".repeat(64),
            "models": {}
        }))
        .unwrap()
    }

    #[test]
    fn direct_model_requires_a_locked_single_windows_physical_target_and_a_bounded_hint() {
        let mut resources = fixture_resources();
        resources.bundled = true;
        resources.webgpu = Some(inference::WebGpuResources {
            plugin: resources.worker.clone(),
            adapters: Default::default(),
            auto_bind: true,
            dawn_backend: Some("D3D12".into()),
        });
        let mut selected = fixture_device();
        selected.selection_confidence = SelectionConfidence::PciIdentity;
        selected.physical = Some(inference::PhysicalAdapter {
            name: selected.name.clone(),
            vendor_id: 4318,
            device_id: 4,
            luid: 5,
            pci_bus_id: "0000:01:00.0".into(),
            preferred_index: 2,
            registry_id: None,
        });
        assert_eq!(
            direct_index(true, true, &resources, &selected),
            cfg!(windows).then_some(2)
        );
        assert_eq!(direct_index(false, true, &resources, &selected), None);
        assert_eq!(direct_index(true, false, &resources, &selected), None);
        selected.physical.as_mut().unwrap().preferred_index = PROBE_ADAPTER_LIMIT;
        assert_eq!(direct_index(true, true, &resources, &selected), None);
        selected.physical.as_mut().unwrap().preferred_index = 0;
        selected.duplicate_model = true;
        assert_eq!(direct_index(true, true, &resources, &selected), None);
        selected.duplicate_model = false;
        resources.webgpu.as_mut().unwrap().dawn_backend = Some("Vulkan".into());
        assert_eq!(direct_index(true, true, &resources, &selected), None);
        resources.webgpu.as_mut().unwrap().dawn_backend = Some("D3D12".into());
        selected.physical = None;
        assert_eq!(direct_index(true, true, &resources, &selected), None);
    }

    fn fixture_pack(root: &Path) -> Pack {
        Pack {
            brush: root.join("brush"),
            identity: Arc::new(AdmissionIdentity {
                manifest: root.join("missing.json"),
                sha: "fixture".into(),
                gpu_locked: false,
                resources: fixture_resources(),
                files: vec![],
            }),
        }
    }

    #[tokio::test]
    async fn resource_recheck_drops_both_locks_even_before_a_disk_failure() {
        let temp = tempfile::tempdir().unwrap();
        let lock = temp.path().join("generation.lock");
        let pack = fixture_pack(temp.path());
        let cancel = CancellationToken::new();
        let mut lane = NativeLane {
            path: Some(&lock),
            cancel: cancel.clone(),
            progress: None,
            guards: None,
        };
        lane.acquire(&pack).await.unwrap();
        assert!(preview_lock(&lock).is_err());
        let check = lane.recheck(&pack);
        tokio::pin!(check);
        let ready = tokio::select! {
            biased;
            result = &mut check => Some(result),
            _ = std::future::ready(()) => None,
        };
        let _serial = serial().try_lock_owned().expect("release the native lane");
        let _file = preview_lock(&lock).expect("release the generation file");
        if let Some(result) = ready {
            assert_eq!(result, Err(Issue::Resources));
        } else {
            cancel.cancel();
            assert_eq!(check.await, Err(Issue::Start));
        }
    }

    #[test]
    fn waiters_share_failures_but_later_requests_retry_and_normals_survive_geometry() {
        let temp = tempfile::tempdir().unwrap();
        let pack = fixture_pack(temp.path());
        let a = fixture_device();
        let mut b = a.clone();
        b.local_device_id = "fixture-b".into();
        let revision = || PUBLISHED.load(Ordering::Acquire);
        let start = revision();
        let token = CancellationToken::new();
        let mut state = Report::failed(Issue::Output);
        pack.publish(&a, &state, &token).unwrap();
        assert_eq!(
            pack.cached(&a, start).result(&a, "fixture", true),
            Err(Issue::Output)
        );
        assert!(!pack.cached(&a, revision()).complete(true));
        state.inference = Some(Ok(InferenceRoute {
            device: Device::Cpu,
            expected_adapter: None,
            reason: None,
        }));
        pack.publish(&a, &state, &token).unwrap();
        pack.publish(&b, &state, &token).unwrap();
        let before_compute = revision();
        let early = pack.cached(&a, before_compute);
        assert!(early.complete(true));
        assert!(!early.complete(false));
        state.compute = Some(Err(Issue::Device));
        pack.publish(&a, &state, &token).unwrap();
        assert_eq!(
            pack.cached(&a, before_compute).result(&a, "fixture", false),
            Err(Issue::Device)
        );
        let later = pack.cached(&a, revision());
        assert!(later.complete(true) && !later.complete(false));
        invalidate(&a.selection());
        assert!(!pack.cached(&a, start).complete(true));
        assert!(pack.cached(&b, start).complete(true));
        token.cancel();
        assert_eq!(outcome::<()>(&token, &Err(Issue::Device)), "cancelled");
        assert_eq!(pack.publish(&a, &state, &token), Err(Issue::Start));
        assert!(!pack.cached(&a, start).complete(true));
        invalidate(&b.selection());
    }

    #[tokio::test]
    async fn capability_fixture_exercises_actual_reference_outputs() {
        let temp = tempfile::tempdir().unwrap();
        let (views, votes) = compute_fixture(temp.path()).unwrap();
        let resources = fixture_resources();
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
                registry_id: None,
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
                if let Some(platform) = NativePlatform::current() {
                    assert!(std::env::var_os("OOOSPLAT_INFERENCE_RESOURCES").is_none());
                    assert!(std::env::var_os("OOOSPLAT_BRUSH").is_none());
                    let paths = test_engine_paths(engines.clone());
                    let manifest = private_test_manifest(&engines, &paths.brush).unwrap();
                    let identity = admission_identity(&manifest, &paths.brush).unwrap();
                    assert!(identity.gpu_locked, "missing release provenance");
                    assert!(native_provider(platform, &identity.resources));
                    assert_eq!(
                        model_health_for_manifest(&manifest, &paths.brush).state,
                        GeometryModelState::Ready
                    );
                    let lock = root.join("generation.lock");
                    return NATIVE_TEST_ROOT
                        .scope(engines, exercise_capability(paths, root, lock))
                        .await;
                } else {
                    let manifest =
                        PathBuf::from(std::env::var_os("OOOSPLAT_INFERENCE_RESOURCES").unwrap());
                    assert_eq!(
                        manifest.canonicalize().unwrap(),
                        engines
                            .join("inference/bundle/resources.json")
                            .canonicalize()
                            .unwrap()
                    );
                }
                (
                    test_engine_paths(engines),
                    root.clone(),
                    root.join("generation.lock"),
                )
            }
            (None, None) if NativePlatform::current().is_none() => (
                test_engine_paths(workspace.join("engines")),
                workspace.join(".cache/p091-native-capability"),
                crate::tasks::TaskService::desktop_execution_lock().unwrap(),
            ),
            _ => panic!("Specify both private test roots"),
        };
        exercise_capability(engines, root, lock_path).await;
    }

    async fn exercise_capability(engines: EnginePaths, root: PathBuf, lock_path: PathBuf) {
        let _lock = preview_lock(&lock_path)
            .expect("native capability check requires an idle generation lock");
        let inventory = gpu_selection::inventory(&engines, true).await.unwrap();
        let selected = inventory.devices.iter().find(|d| d.recommended).unwrap();
        let single_physical = inventory.single_physical(selected);
        println!("single_physical={single_physical}");
        let process = ProcessManager::new().short_probe();
        let started = Instant::now();
        let gpu = check_report(
            &engines,
            selected,
            false,
            true,
            None,
            &process,
            &root,
            single_physical,
            None,
        )
        .await
        .and_then(|receipt| receipt.route(false));
        println!(
            "native qualified capability: {:?}, cold_ms={}",
            View::from_result(&gpu),
            started.elapsed().as_millis()
        );
        let gpu = gpu.expect("real full-capability check");
        assert!(matches!(gpu.device, Device::WebGpu { .. }));
        assert_eq!(gpu.compute, Some(ComputeBackend::Webgpu));
        let started = Instant::now();
        let cached = check_report(
            &engines,
            selected,
            false,
            false,
            None,
            &process,
            &root,
            single_physical,
            None,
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
            &process,
            &root,
            single_physical,
            None,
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
        cpu_selected.physical = None;
        let started = Instant::now();
        let cpu = check_report(
            &engines,
            &cpu_selected,
            false,
            true,
            None,
            &process,
            &root,
            false,
            None,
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
                registry_id: None,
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
