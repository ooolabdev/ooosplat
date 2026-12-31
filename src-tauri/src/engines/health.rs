use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, Instant, SystemTime},
};

use serde::{Deserialize, Serialize};

use crate::{
    engines::colmap::{detect_cli_family, ColmapCliFamily},
    pipeline::run_observation::EngineRelease,
    process::{ProcessManager, ProcessSpec},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EngineKind {
    Ffmpeg,
    Ffprobe,
    Colmap,
    Brush,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineStatus {
    pub kind: EngineKind,
    pub path: PathBuf,
    pub exists: bool,
    pub can_start: bool,
    pub version: Option<String>,
    pub cpu_only: Option<bool>,
    pub acceleration: Option<ColmapAccelerationStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub colmap_cli_family: Option<ColmapCliFamily>,
    /// Desktop-only optional inference resource status; never an engine gate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry_model: Option<crate::pipeline::geometry_supervision::GeometryModelHealth>,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColmapBackend {
    Cpu,
    Gpu,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GpuDetectionState {
    Ready,
    TemporarilyUnavailable,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AccelerationReasonCode {
    GpuReady,
    MacOsCpuOnly,
    ColmapUnavailable,
    ColmapCudaUnavailable,
    RequirementsUnavailable,
    NvidiaSmiNotFound,
    ProbeFailed,
    ProbeTimeout,
    NoNvidiaGpu,
    DriverVersionUnknown,
    DriverTooOld,
    ComputeCapabilityUnknown,
    ComputeCapabilityTooLow,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuDeviceInfo {
    pub index: u32,
    pub name: String,
    pub driver_version: String,
    pub compute_capability: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_memory_mb: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccelerationRequirements {
    pub minimum_driver_version: String,
    pub minimum_compute_capability: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ColmapAccelerationStatus {
    pub backend: ColmapBackend,
    pub detection_state: GpuDetectionState,
    pub reason_code: AccelerationReasonCode,
    pub reason: String,
    pub device: Option<GpuDeviceInfo>,
    pub requirements: AccelerationRequirements,
    #[serde(default)]
    pub detected_nvidia_device_count: usize,
}

impl ColmapAccelerationStatus {
    pub const fn use_gpu(&self) -> bool {
        matches!(self.backend, ColmapBackend::Gpu)
    }

    /// Returns total VRAM only for a GPU that passed the existing NVIDIA
    /// compatibility checks. CPU fallbacks may still retain diagnostic device
    /// information, but must not opt Brush into a higher-memory profile.
    pub fn usable_gpu_total_memory_mb(&self) -> Option<u64> {
        self.use_gpu()
            .then(|| {
                self.device
                    .as_ref()
                    .and_then(|device| device.total_memory_mb)
            })
            .flatten()
    }

    /// Planning may keep using a recent, successful session probe while a
    /// background refresh is temporarily unavailable. Task execution never
    /// calls this fallback path and always performs a fresh probe.
    pub fn planning_gpu_total_memory_mb(&self) -> Option<u64> {
        (self.use_gpu()
            && matches!(
                self.detection_state,
                GpuDetectionState::Ready | GpuDetectionState::TemporarilyUnavailable
            ))
        .then(|| {
            self.device
                .as_ref()
                .and_then(|device| device.total_memory_mb)
        })
        .flatten()
    }

    pub fn gpu_index(&self) -> Option<u32> {
        self.use_gpu()
            .then(|| self.device.as_ref().map(|device| device.index))
            .flatten()
    }
}

const DEFAULT_MINIMUM_DRIVER: &str = "580.00";
const DEFAULT_MINIMUM_COMPUTE_CAPABILITY: &str = "7.5";
const NVIDIA_SMI_TIMEOUT: Duration = Duration::from_secs(5);
const ACCELERATION_CACHE_TTL: Duration = Duration::from_secs(10 * 60);
const ACCELERATION_DIAGNOSTIC_LIMIT: u64 = 512 * 1024;
const ACCELERATION_OUTPUT_LIMIT: usize = 4 * 1024;
const ACCELERATION_ERROR_LOG_INTERVAL: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbePolicy {
    Cached,
    Startup,
    Refresh,
    Task,
}

impl ProbePolicy {
    fn cached(self) -> bool {
        matches!(self, Self::Cached | Self::Startup)
    }
}

#[derive(Clone, Copy)]
enum ProbeDiagnosticKind {
    DeviceQuery,
    Outcome,
}

#[derive(Default)]
struct ProbeDiagnosticHistory {
    device_query: Option<(Instant, String)>,
    outcome: Option<(Instant, String)>,
}

impl ProbeDiagnosticHistory {
    fn should_log(
        &mut self,
        kind: ProbeDiagnosticKind,
        message: &str,
        now: Instant,
        transient: bool,
        force: bool,
    ) -> bool {
        let slot = match kind {
            ProbeDiagnosticKind::DeviceQuery => &mut self.device_query,
            ProbeDiagnosticKind::Outcome => &mut self.outcome,
        };
        if !force
            && slot.as_ref().is_some_and(|(at, previous)| {
                previous == message
                    && (!transient
                        || now.saturating_duration_since(*at) < ACCELERATION_ERROR_LOG_INTERVAL)
            })
        {
            return false;
        }
        *slot = Some((now, message.to_owned()));
        true
    }
}

#[derive(Clone, Default)]
pub struct AccelerationProbeService {
    state: Arc<tokio::sync::Mutex<AccelerationProbeState>>,
    run_lock: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Default)]
struct AccelerationProbeState {
    last_good: Option<(Instant, ColmapAccelerationStatus)>,
}

fn acceleration_probe_service() -> &'static AccelerationProbeService {
    static SERVICE: OnceLock<AccelerationProbeService> = OnceLock::new();
    SERVICE.get_or_init(AccelerationProbeService::default)
}

/// A planning hint, not an execution authorization. Invalidate on ordinary
/// executable/runtime replacement and on manifest changes. Actual task
/// admission still runs the complete engine and GPU checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FileProbeStamp {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}

pub(super) fn file_probe_stamp(path: &Path) -> Option<FileProbeStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    Some(FileProbeStamp {
        path: path.canonicalize().ok()?,
        size: metadata.len(),
        modified: metadata.modified().ok()?,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ColmapHealthKey {
    path: PathBuf,
    root: PathBuf,
    executable: Option<FileProbeStamp>,
    manifest: Option<FileProbeStamp>,
    runtime: Option<FileProbeStamp>,
    release_info: Option<FileProbeStamp>,
    release_inventory: Option<FileProbeStamp>,
}

pub(super) fn colmap_health_key(path: &Path, root: &Path) -> ColmapHealthKey {
    ColmapHealthKey {
        path: path.to_owned(),
        root: root.to_owned(),
        executable: file_probe_stamp(path),
        manifest: file_probe_stamp(&requirements_manifest_path(root)),
        runtime: path.parent().and_then(file_probe_stamp),
        release_info: path
            .parent()
            .and_then(Path::parent)
            .and_then(|dir| file_probe_stamp(&dir.join("BUILD-INFO.json"))),
        release_inventory: path
            .parent()
            .and_then(Path::parent)
            .and_then(|dir| file_probe_stamp(&dir.join("SHA256SUMS"))),
    }
}

#[derive(Default)]
struct ColmapHealthCache {
    latest: std::sync::Mutex<Option<(Instant, ColmapHealthKey, EngineStatus, bool)>>,
    gate: tokio::sync::Mutex<()>,
}

impl ColmapHealthCache {
    fn fresh_status(&self, key: &ColmapHealthKey) -> Option<EngineStatus> {
        self.latest
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .filter(|(at, saved, _, _)| saved == key && at.elapsed() <= ACCELERATION_CACHE_TTL)
            .map(|(_, _, status, _)| status.clone())
    }
}

fn colmap_health_cache() -> &'static ColmapHealthCache {
    static CACHE: OnceLock<ColmapHealthCache> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Reuse the actual help + distribution verification. Never start a probe for analytics.
pub(crate) fn observed_colmap_release(path: &Path) -> Option<EngineRelease> {
    let cache = colmap_health_cache().latest.lock().ok()?;
    let (_, key, status, pinned) = cache.as_ref()?;
    if !pinned
        || !status.can_start
        || key.path != path
        || colmap_health_key(path, &key.root) != *key
    {
        return None;
    }
    colmap_release_lock(std::env::consts::OS).map(|(_, release)| release)
}

#[derive(Debug, Clone)]
pub struct EnginePaths {
    pub root: PathBuf,
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub colmap: PathBuf,
    pub brush: PathBuf,
}

impl EnginePaths {
    pub fn from_root(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        #[cfg(windows)]
        let paths = Self {
            ffmpeg: root.join("ffmpeg").join("ffmpeg.exe"),
            ffprobe: root.join("ffmpeg").join("ffprobe.exe"),
            colmap: root.join("colmap").join("bin").join("colmap.exe"),
            brush: root.join("brush").join("brush_app.exe"),
            root,
        };
        #[cfg(target_os = "macos")]
        let paths = Self {
            ffmpeg: root.join("bin").join("ffmpeg"),
            ffprobe: root.join("bin").join("ffprobe"),
            colmap: macos_colmap_path(&root),
            brush: root.join("bin").join("brush_app"),
            root,
        };
        #[cfg(all(not(windows), not(target_os = "macos")))]
        let paths = Self {
            ffmpeg: root.join("ffmpeg"),
            ffprobe: root.join("ffprobe"),
            colmap: root.join("linux").join("colmap").join("bin").join("colmap"),
            brush: root.join("linux").join("brush").join("brush_app"),
            root,
        };
        // Diagnostic development override only: a version string or PATH
        // lookup is not sufficient to admit a different Brush runtime.
        if cfg!(debug_assertions) {
            if let Some(override_path) = std::env::var_os("OOOSPLAT_BRUSH")
                .map(PathBuf::from)
                .filter(|p| {
                    super::brush::is_pinned_runtime(p)
                        || crate::pipeline::geometry_supervision::local_brush_support(p)
                })
            {
                return Self {
                    brush: override_path,
                    ..paths
                };
            }
        }
        paths
    }

    fn from_candidates(root: PathBuf) -> Self {
        #[cfg(windows)]
        let paths = {
            // Windows releases are self-contained. Never let a missing bundled
            // executable silently select an unrelated program from PATH.
            Self::from_root(root)
        };

        #[cfg(target_os = "macos")]
        let paths = {
            // macOS releases are self-contained. Homebrew and PATH are build-time
            // conveniences only and must never become end-user dependencies.
            Self::from_root(root)
        };

        #[cfg(all(not(windows), not(target_os = "macos")))]
        let paths = {
            let defaults = Self::from_root(root.clone());
            Self {
                ffmpeg: resolve_engine(
                    "OOOSPLAT_FFMPEG",
                    std::slice::from_ref(&defaults.ffmpeg),
                    "ffmpeg",
                ),
                ffprobe: resolve_engine(
                    "OOOSPLAT_FFPROBE",
                    std::slice::from_ref(&defaults.ffprobe),
                    "ffprobe",
                ),
                colmap: defaults.colmap,
                // Do not silently choose an old official Brush from PATH.
                // Explicit diagnostic overrides are checked for the new CLI below.
                brush: std::env::var_os("OOOSPLAT_BRUSH")
                    .map(PathBuf::from)
                    .unwrap_or(defaults.brush),
                root,
            }
        };
        paths
    }

    pub fn discover(resource_dir: Option<&Path>) -> Self {
        #[cfg(feature = "e2e")]
        if crate::testing::enabled() {
            return Self::from_root(crate::testing::engines_root().expect("E2E initialization"));
        }
        if let Some(value) = std::env::var_os("OOOSPLAT_ENGINE_DIR") {
            return Self::from_candidates(value.into());
        }

        let current = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut roots = vec![resource_dir.map(|path| path.join("engines"))];
        let source_roots = [
            Some(current.join("engines")),
            Some(current.join("..").join("engines")),
        ];
        if cfg!(debug_assertions) {
            roots.extend(source_roots.clone());
        }
        if let Ok(executable) = std::env::current_exe() {
            // Standalone CLI in installed APP/DEB layouts has no AppHandle.
            // Prefer its actual installed resources over the caller's cwd.
            #[cfg(target_os = "macos")]
            if let Some(contents) = executable.parent().and_then(Path::parent) {
                roots.push(Some(contents.join("Resources/engines")));
            }
            #[cfg(target_os = "linux")]
            if let Some(prefix) = executable.parent().and_then(Path::parent) {
                roots.push(Some(prefix.join("lib/OOOSplat/engines")));
                roots.push(Some(prefix.join("lib/ooo-splat/engines")));
            }
            roots.extend(
                executable
                    .ancestors()
                    .skip(1)
                    .map(|ancestor| Some(ancestor.join("engines"))),
            );
        }
        if !cfg!(debug_assertions) {
            roots.extend(source_roots);
        }
        #[cfg(target_os = "macos")]
        let candidates = roots
            .into_iter()
            .map(|candidate| candidate.map(|path| path.join("macos/arm64")));
        #[cfg(not(target_os = "macos"))]
        let candidates = roots.into_iter();
        let fallback = if cfg!(target_os = "macos") {
            current.join("engines").join("macos").join("arm64")
        } else {
            current.join("engines")
        };
        let root = candidates
            .flatten()
            .find(|path| path.is_dir())
            .unwrap_or(fallback);
        Self::from_candidates(root)
    }

    pub async fn check_all(&self) -> Vec<EngineStatus> {
        self.check_all_with_policy(ProbePolicy::Cached).await
    }

    pub(crate) async fn check_all_at_startup(&self) -> Vec<EngineStatus> {
        self.check_all_with_policy(ProbePolicy::Startup).await
    }

    pub async fn check_all_for_task(&self) -> Vec<EngineStatus> {
        self.check_all_with_policy(ProbePolicy::Task).await
    }

    async fn check_all_with_policy(&self, policy: ProbePolicy) -> Vec<EngineStatus> {
        #[cfg(feature = "e2e")]
        if crate::testing::enabled() {
            return crate::testing::health(self).expect("E2E initialization");
        }
        let (ffmpeg, ffprobe, colmap, brush) = tokio::join!(
            check_basic(EngineKind::Ffmpeg, &self.ffmpeg, &["-version"]),
            check_basic(EngineKind::Ffprobe, &self.ffprobe, &["-version"]),
            check_colmap(&self.colmap, &self.root, policy),
            check_brush(&self.brush),
        );
        vec![ffmpeg, ffprobe, colmap, brush]
    }
}

#[cfg(any(target_os = "macos", test))]
fn macos_colmap_path(root: &Path) -> PathBuf {
    let standalone = root.join("colmap").join("bin").join("colmap");
    if standalone.is_file() {
        standalone
    } else {
        root.join("bin").join("colmap")
    }
}

#[cfg(all(not(windows), not(target_os = "macos")))]
fn resolve_engine(env_name: &str, managed: &[PathBuf], executable_name: &str) -> PathBuf {
    if let Some(path) = std::env::var_os(env_name) {
        return path.into();
    }
    managed
        .iter()
        .find(|path| path.is_file())
        .cloned()
        .or_else(|| find_on_path(executable_name))
        .unwrap_or_else(|| managed[0].clone())
}

#[cfg(all(not(windows), not(target_os = "macos")))]
fn find_on_path(executable_name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join(executable_name))
        .find(|candidate| candidate.is_file())
}

fn missing(kind: EngineKind, path: &Path) -> EngineStatus {
    EngineStatus {
        kind,
        path: path.to_path_buf(),
        exists: false,
        can_start: false,
        version: None,
        cpu_only: None,
        acceleration: None,
        colmap_cli_family: None,
        geometry_model: None,
        detail: format!("未找到 {}", path.display()),
    }
}

async fn check_basic(kind: EngineKind, path: &Path, args: &[&str]) -> EngineStatus {
    if !path.is_file() {
        return missing(kind, path);
    }
    let manager = ProcessManager::new();
    let result = manager
        .run(ProcessSpec {
            executable: path.to_path_buf(),
            args: args.iter().map(OsString::from).collect(),
            working_directory: path.parent().map(Path::to_path_buf),
            log_path: None,
            observer: None,
        })
        .await;

    match result {
        Ok(output) => {
            let combined = format!("{}\n{}", output.stdout, output.stderr);
            let first_line = combined
                .lines()
                .find(|line| !line.trim().is_empty())
                .map(|line| line.trim().to_owned());
            EngineStatus {
                kind,
                path: path.to_path_buf(),
                exists: true,
                can_start: output.success,
                version: first_line,
                cpu_only: None,
                acceleration: None,
                colmap_cli_family: None,
                geometry_model: None,
                detail: if output.success {
                    "引擎可启动".into()
                } else {
                    format!(
                        "帮助命令退出码：{}\n{}",
                        output
                            .exit_code
                            .map_or_else(|| "N/A".into(), |code| code.to_string()),
                        output.failure_detail()
                    )
                },
            }
        }
        Err(error) => EngineStatus {
            kind,
            path: path.to_path_buf(),
            exists: true,
            can_start: false,
            version: None,
            cpu_only: None,
            acceleration: None,
            colmap_cli_family: None,
            geometry_model: None,
            detail: error.to_string(),
        },
    }
}

// Reuse only the CLI contract, never a model or execution authorization.
// A timestamp alone cannot distinguish a same-sized replacement. If the
// filesystem cannot supply change evidence, keep the standalone help check.
#[derive(Debug, PartialEq, Eq)]
struct BrushHelpKey {
    binary: FileProbeStamp,
    change: crate::pipeline::artifacts::FileChangeIdentity,
}

impl BrushHelpKey {
    fn read(path: &Path) -> Option<Self> {
        let binary = file_probe_stamp(path)?;
        let metadata = binary.path.metadata().ok()?;
        let change =
            crate::pipeline::artifacts::file_change_identity(&binary.path, &metadata).ok()??;
        Some(Self { binary, change })
    }

    fn remember(self, path: &Path, supported: BrushCli) {
        // Only cache a completed, successful help command if its executable
        // is still the one that was present immediately before launching it.
        if Self::read(path).as_ref() == Some(&self) {
            *BRUSH_HELP.lock().unwrap_or_else(|e| e.into_inner()) = Some((self, supported));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BrushCli {
    pub geometry: bool,
    pub quant16_m8: bool,
}

impl BrushCli {
    fn from_help(stdout: &str) -> Self {
        // Only accept the exact value in --sh-storage's own Clap value list,
        // never an example in the description of an unrelated argument.
        let storage = stdout
            .split_whitespace()
            .skip_while(|t| *t != "--sh-storage")
            .skip(1)
            .take_while(|t| !t.starts_with('-'))
            .collect::<Vec<_>>()
            .join(" ");
        let quant16_m8 = stdout
            .split_whitespace()
            .any(|t| t == "--compact-sh-gradients")
            && storage
                .split_once("[possible values:")
                .and_then(|(_, rest)| rest.split_once(']'))
                .is_some_and(|(list, _)| list.split(',').any(|v| v.trim() == "quant16-m8"));
        Self {
            geometry: supports_geometry_cli(stdout),
            quant16_m8,
        }
    }
}

static BRUSH_HELP: std::sync::Mutex<Option<(BrushHelpKey, BrushCli)>> = std::sync::Mutex::new(None);

fn cached_brush_cli(path: &Path) -> Option<BrushCli> {
    let key = BrushHelpKey::read(path)?;
    BRUSH_HELP
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .filter(|(saved, _)| *saved == key)
        .map(|(_, supported)| *supported)
}

fn supports_geometry_cli(stdout: &str) -> bool {
    super::brush::GEOMETRY_CLI_FLAGS
        .iter()
        .all(|flag| stdout.split_whitespace().any(|token| token == *flag))
}

/// Share the core help probe with training and geometry. No inference
/// resources, GPU qualification or runtime authorization are involved here.
pub(crate) async fn brush_cli(
    path: &Path,
    process: &ProcessManager,
    log_path: Option<PathBuf>,
) -> crate::error::Result<BrushCli> {
    use crate::error::SplatError;
    let token = process.child_token();
    if token.is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    if let Some(cli) = cached_brush_cli(path) {
        return Ok(cli);
    }
    let key = BrushHelpKey::read(path);
    let output = process
        .clone()
        .with_output_capture_limit(256 * 1024)
        .run(ProcessSpec {
            executable: path.to_owned(),
            args: vec!["--help".into()],
            working_directory: None,
            log_path,
            observer: None,
        })
        .await?;
    if token.is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    if !output.success {
        return Err(SplatError::UnsupportedEngine("Brush CLI help".into()));
    }
    let cli = BrushCli::from_help(&output.stdout);
    if let Some(key) = key {
        key.remember(path, cli);
    }
    Ok(cli)
}

async fn check_brush(path: &Path) -> EngineStatus {
    let mut status = check_basic(EngineKind::Brush, path, &["--version"]).await;
    if !status.can_start {
        return status;
    }
    if status.version.as_deref() != Some("brush-cli 1.0.0") {
        status.can_start = false;
        let tag = super::brush::locked_release_tag().map_or(String::new(), |tag| format!(" {tag}"));
        status.detail = format!("需要 OOOBrush{tag} 的无界面 brush-cli；请重新准备 Brush");
        return status;
    }
    let key = BrushHelpKey::read(path);
    let manager = ProcessManager::new();
    let started = std::time::Instant::now();
    match manager
        .run(ProcessSpec {
            executable: path.to_path_buf(),
            args: vec![OsString::from("--help")],
            working_directory: path.parent().map(Path::to_path_buf),
            log_path: None,
            observer: None,
        })
        .await
    {
        Ok(output) => {
            let help = format!("{}\n{}", output.stdout, output.stderr);
            let missing: Vec<_> = super::brush::REQUIRED_CLI_FLAGS
                .iter()
                .filter(|flag| !help.split_whitespace().any(|token| token == **flag))
                .copied()
                .collect();
            status.can_start = output.success && missing.is_empty();
            let supported = BrushCli::from_help(&output.stdout);
            let outcome = if !status.can_start {
                "failed"
            } else if supported.geometry {
                "supported"
            } else {
                "core-only"
            };
            crate::auxiliary_log::record("brush-help", outcome, started.elapsed());
            status.detail = if status.can_start {
                if let Some(key) = key {
                    key.remember(path, supported);
                }
                let executable = path.to_owned();
                let pinned = tokio::task::spawn_blocking(move || {
                    super::brush::is_pinned_runtime(&executable)
                })
                .await
                .unwrap_or(false);
                if let Some(tag) = super::brush::locked_release_tag().filter(|_| pinned) {
                    format!("OOOBrush {tag} 无界面 CLI 可启动；GPU 训练将在任务中验证")
                } else {
                    "Brush 无界面 CLI 可启动；GPU 训练将在任务中验证".into()
                }
            } else {
                format!(
                    "OOOBrush CLI 参数检查失败，缺失参数：{}，退出码：{:?}",
                    missing.join(", "),
                    output.exit_code
                )
            };
        }
        Err(error) => {
            crate::auxiliary_log::record("brush-help", "start-failed", started.elapsed());
            status.can_start = false;
            status.detail = error.to_string();
        }
    }
    status
}

async fn check_colmap(path: &Path, engines_root: &Path, probe_policy: ProbePolicy) -> EngineStatus {
    check_colmap_with_cache(path, engines_root, probe_policy, false)
        .await
        .expect("waiting engine check always returns a status")
}

async fn check_colmap_with_cache(
    path: &Path,
    engines_root: &Path,
    probe_policy: ProbePolicy,
    nonblocking: bool,
) -> Option<EngineStatus> {
    // Count time queued behind the other startup reader in the same budget.
    // In particular, do not run a second nine-second check after a timeout.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(9);
    let timed_out = || {
        let mut status = missing(EngineKind::Colmap, path);
        status.exists = path.is_file();
        status.detail = "COLMAP detection timed out".into();
        status.acceleration = Some(probe_error_status(
            ProbeError::Timeout,
            default_requirements(),
        ));
        Some(status)
    };
    let cache = colmap_health_cache();
    let key = colmap_health_key(path, engines_root);
    if probe_policy.cached() {
        if let Some(status) = cache.fresh_status(&key) {
            return Some(status);
        }
    }
    let _guard = if nonblocking {
        cache.gate.try_lock().ok()?
    } else if probe_policy == ProbePolicy::Startup {
        match tokio::time::timeout_at(deadline, cache.gate.lock()).await {
            Ok(guard) => guard,
            Err(_) => return timed_out(),
        }
    } else {
        cache.gate.lock().await
    };
    let key = colmap_health_key(path, engines_root);
    if probe_policy.cached() {
        if let Some(status) = cache.fresh_status(&key) {
            return Some(status);
        }
    }
    let check = check_colmap_uncached(path, engines_root, probe_policy, deadline);
    let (status, pinned) = if probe_policy == ProbePolicy::Startup {
        // A startup engine check may own the same gate as GPU discovery.
        // Bound its help commands too. Dropping the run closes the Windows
        // job / Unix process group. A timeout is never a cached engine verdict.
        if tokio::time::Instant::now() >= deadline {
            return timed_out();
        }
        match tokio::time::timeout_at(deadline, check).await {
            Ok(result) => result,
            Err(_) => return timed_out(),
        }
    } else {
        check.await
    };
    if let Some(acceleration) = status.acceleration.as_ref() {
        append_acceleration_diagnostic(
            ProbeDiagnosticKind::Outcome,
            &format!(
                "outcome={:?} backend={:?} devices={} reason={}",
                acceleration.detection_state,
                acceleration.backend,
                acceleration.detected_nvidia_device_count,
                bounded_diagnostic(&acceleration.reason)
            ),
            acceleration.detection_state == GpuDetectionState::TemporarilyUnavailable,
            probe_policy == ProbePolicy::Task,
        );
    }
    if key == colmap_health_key(path, engines_root) {
        *cache.latest.lock().unwrap_or_else(|p| p.into_inner()) =
            Some((Instant::now(), key, status.clone(), pinned));
    }
    Some(status)
}

async fn check_colmap_uncached(
    path: &Path,
    engines_root: &Path,
    probe_policy: ProbePolicy,
    deadline: tokio::time::Instant,
) -> (EngineStatus, bool) {
    if !path.is_file() {
        let mut status = missing(EngineKind::Colmap, path);
        status.acceleration = Some(cpu_status(
            AccelerationReasonCode::ColmapUnavailable,
            format!("未找到 COLMAP：{}", path.display()),
            None,
            requirements_or_default(engines_root),
        ));
        return (status, false);
    }
    let manager = ProcessManager::new();
    let mut help = String::new();
    let mut feature_help = String::new();
    let mut matching_help = String::new();
    let mut successful = true;
    for args in [
        vec!["feature_extractor", "-h"],
        vec!["sequential_matcher", "-h"],
        vec!["exhaustive_matcher", "-h"],
        vec!["matches_importer", "-h"],
        vec!["mapper", "-h"],
        vec!["bundle_adjuster", "-h"],
    ] {
        let command_name = args[0];
        match manager
            .run(ProcessSpec {
                executable: path.to_path_buf(),
                args: args.into_iter().map(OsString::from).collect(),
                working_directory: path.parent().map(Path::to_path_buf),
                log_path: None,
                observer: None,
            })
            .await
        {
            Ok(output) => {
                let command_help = format!("{}\n{}", output.stdout, output.stderr);
                successful &= output.success
                    && colmap_command_has_required_options(command_name, &command_help);
                match command_name {
                    "feature_extractor" => feature_help = command_help.clone(),
                    "sequential_matcher" => matching_help = command_help.clone(),
                    _ => {}
                }
                help.push_str(&command_help);
            }
            Err(error) => {
                return (
                    EngineStatus {
                        kind: EngineKind::Colmap,
                        path: path.to_path_buf(),
                        exists: true,
                        can_start: false,
                        version: None,
                        cpu_only: None,
                        acceleration: Some(cpu_status(
                            AccelerationReasonCode::ColmapUnavailable,
                            format!("COLMAP 无法启动：{error}"),
                            None,
                            requirements_or_default(engines_root),
                        )),
                        colmap_cli_family: None,
                        geometry_model: None,
                        detail: error.to_string(),
                    },
                    false,
                )
            }
        }
    }

    let cli_family = detect_cli_family(&feature_help, &matching_help);
    // The upstream banner cannot distinguish the XMP fix or Windows index patch.
    let locked_build = super::colmap::is_locked_build(&feature_help)
        && path
            .parent()
            .and_then(Path::parent)
            .is_some_and(pinned_colmap_release);
    successful &= colmap_identity_accepted(locked_build);
    successful &= cli_family.is_some();
    #[cfg(target_os = "macos")]
    let cpu_only = Some(true);
    #[cfg(not(target_os = "macos"))]
    let cpu_only = {
        let lower = help.to_ascii_lowercase();
        let explicit_cpu = [
            "cuda: no",
            "cuda support: no",
            "without cuda",
            "no cuda support",
        ]
        .iter()
        .any(|marker| lower.contains(marker));
        let bundled_cuda =
            lower.contains("with cuda") || path.parent().is_some_and(runtime_contains_cuda);
        if bundled_cuda {
            Some(false)
        } else if explicit_cpu {
            Some(true)
        } else {
            None
        }
    };
    let first_line = help
        .lines()
        .find(|line| !line.trim().is_empty())
        .map(|line| line.trim().to_owned());
    let unavailable_reason = if cli_family.is_none() {
        "COLMAP 缺少 OOOSplat 所需的 SIFT 提取或匹配参数".into()
    } else if !colmap_identity_accepted(locked_build) {
        "COLMAP 版本/commit 不匹配；请安装锁定的 COLMAP 4.2.1 引擎包".into()
    } else {
        "COLMAP 必需命令无法正常启动".into()
    };
    let acceleration = if !successful {
        cpu_status(
            AccelerationReasonCode::ColmapUnavailable,
            unavailable_reason,
            None,
            requirements_or_default(engines_root),
        )
    } else if cfg!(target_os = "macos") {
        cpu_status(
            AccelerationReasonCode::MacOsCpuOnly,
            "macOS Alpha 当前内置 COLMAP CPU 构建；Brush 仍会使用可用的 Metal 后端".into(),
            None,
            requirements_or_default(engines_root),
        )
    } else if cpu_only != Some(false) {
        cpu_status(
            AccelerationReasonCode::ColmapCudaUnavailable,
            "内置 COLMAP 未检测到完整 CUDA 运行时，已使用 CPU".into(),
            None,
            requirements_or_default(engines_root),
        )
    } else {
        detect_acceleration(engines_root, probe_policy, deadline).await
    };
    let family_label = cli_family.map_or("不支持的 CLI", ColmapCliFamily::label);
    #[cfg(target_os = "macos")]
    let detail = format!("三个必需命令可启动；{family_label}；macOS arm64 CPU-only 构建");
    #[cfg(not(target_os = "macos"))]
    let detail = match cpu_only {
        Some(true) => {
            format!("三个必需命令可启动；{family_label}；帮助输出明确报告无 CUDA")
        }
        Some(false) => format!("{family_label}；{}", acceleration.reason),
        None => format!("三个必需命令可启动；{family_label}；未明确报告 CUDA 构建状态"),
    };
    // The automatic Windows inventory contains management row numbers, not
    // CUDA ordinals. Only select_for_mapper has both the actual binding and
    // the database statistics required to justify an execution probe.
    let mut detail = detail;
    let detail = if !locked_build && cfg!(feature = "local-colmap") {
        detail.push_str("；本地开发模式接受能力兼容的非锁定 COLMAP");
        detail
    } else if !locked_build {
        "COLMAP 版本/commit 不匹配；请安装锁定的 COLMAP 4.2.1 引擎包".into()
    } else {
        detail
    };
    #[cfg(not(windows))]
    let detail = if locked_build || cfg!(feature = "local-colmap") {
        let ba = super::colmap_ba::select(path, acceleration.gpu_index()).await;
        format!("{detail}；{}", ba.detail)
    } else {
        detail
    };
    (
        EngineStatus {
            kind: EngineKind::Colmap,
            path: path.to_path_buf(),
            exists: true,
            can_start: successful,
            version: first_line,
            cpu_only,
            acceleration: Some(acceleration),
            colmap_cli_family: cli_family,
            geometry_model: None,
            detail,
        },
        locked_build,
    )
}

fn colmap_identity_accepted(locked_build: bool) -> bool {
    locked_build || cfg!(feature = "local-colmap")
}

fn colmap_release(os: &str, revision: u64, tag: &str) -> Option<EngineRelease> {
    match (os, revision, tag) {
        ("windows" | "linux" | "macos", 3, "colmap-4.2.1-runtime.3") => {
            Some(EngineRelease::Colmap421Runtime3)
        }
        ("linux" | "macos", 2, "colmap-4.2.1-runtime.2") => Some(EngineRelease::Colmap421Runtime2),
        _ => None,
    }
}

fn colmap_release_lock(os: &str) -> Option<(&'static serde_json::Value, EngineRelease)> {
    static LOCK: OnceLock<serde_json::Value> = OnceLock::new();
    let lock = LOCK.get_or_init(|| {
        serde_json::from_str(include_str!("../../../engines/colmap-runtime.json"))
            .expect("packaged COLMAP release lock must be valid JSON")
    });
    if lock["colmapVersion"] != "4.2.1" {
        return None;
    }
    let platform = lock["platforms"].get(os)?;
    let tag = platform["releaseTag"].as_str()?;
    let release = colmap_release(os, platform["runtimeRevision"].as_u64()?, tag)?;
    let arch = if os == "macos" { "arm64" } else { "x64" };
    if platform["architecture"] != arch
        || !platform["archiveName"]
            .as_str()?
            .starts_with(&format!("{tag}-{os}-{arch}-"))
    {
        return None;
    }
    Some((platform, release))
}

pub(crate) fn pinned_colmap_release(dir: &Path) -> bool {
    let Some((platform, _)) = colmap_release_lock(std::env::consts::OS) else {
        return false;
    };
    matches_release_file(
        &dir.join("BUILD-INFO.json"),
        platform["buildInfoSha256"].as_str(),
    ) && matches_release_file(
        &dir.join("SHA256SUMS"),
        platform["integritySha256"].as_str(),
    )
}

// Installation verifies the full payload. Runtime discovery need only check the
// small, pinned release identities; do not hash the engine tree on each poll.
fn matches_release_file(path: &Path, expected: Option<&str>) -> bool {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let Some(expected) = expected else {
        return false;
    };
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut bytes = Vec::new();
    const LIMIT: u64 = 1024 * 1024;
    file.take(LIMIT + 1).read_to_end(&mut bytes).is_ok()
        && bytes.len() as u64 <= LIMIT
        && format!("{:x}", Sha256::digest(bytes)) == expected
}

fn colmap_command_has_required_options(command: &str, help: &str) -> bool {
    let required: &[&str] = match command {
        "feature_extractor" => &[
            "--database_path",
            "--image_path",
            "--image_list_path",
            "--ImageReader.camera_model",
            "--ImageReader.mask_path",
            "--ImageReader.existing_camera_id",
        ],
        "sequential_matcher" => &["--database_path", "--SequentialMatching.overlap"],
        "exhaustive_matcher" => &["--database_path"],
        "matches_importer" => &["--database_path", "--match_list_path", "--match_type"],
        "mapper" => &[
            "--database_path",
            "--image_path",
            "--input_path",
            "--output_path",
            "--Mapper.image_list_path",
            "--Mapper.fix_existing_frames",
        ],
        "bundle_adjuster" => &["--input_path", "--output_path"],
        _ => return false,
    };
    required.iter().all(|option| help.contains(option))
}

#[cfg(any(not(target_os = "macos"), test))]
fn runtime_contains_cuda(directory: &Path) -> bool {
    let mut found = [false; 2];
    scan_cuda_runtime(directory, &mut found);
    found.into_iter().all(|present| present)
}

#[cfg(any(not(target_os = "macos"), test))]
fn scan_cuda_runtime(directory: &Path, found: &mut [bool; 2]) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && !path.is_symlink() {
            scan_cuda_runtime(&path, found);
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        found[0] |= name.contains("cudart64_") || name.starts_with("libcudart.so");
        found[1] |= name.contains("curand64_") || name.starts_with("libcurand.so");
    }
}

pub async fn check_colmap_acceleration(paths: &EnginePaths) -> ColmapAccelerationStatus {
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() {
        return crate::testing::acceleration().expect("E2E initialization");
    }
    check_colmap(&paths.colmap, &paths.root, ProbePolicy::Refresh)
        .await
        .acceleration
        .unwrap_or_else(|| {
            cpu_status(
                AccelerationReasonCode::ColmapUnavailable,
                "无法读取 COLMAP 加速状态，已使用 CPU".into(),
                None,
                requirements_or_default(&paths.root),
            )
        })
}

pub async fn check_colmap_acceleration_cached(paths: &EnginePaths) -> ColmapAccelerationStatus {
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() {
        return crate::testing::acceleration().expect("E2E initialization");
    }
    let Some(status) =
        check_colmap_with_cache(&paths.colmap, &paths.root, ProbePolicy::Cached, true).await
    else {
        return transient_probe_status(
            ProbeError::Failed,
            requirements_or_default(&paths.root),
            None,
        );
    };
    status.acceleration.unwrap_or_else(|| {
        cpu_status(
            AccelerationReasonCode::ColmapUnavailable,
            "无法读取 COLMAP 加速状态，已使用 CPU".into(),
            None,
            requirements_or_default(&paths.root),
        )
    })
}

/// Startup can subscribe to the engine check already in progress. Planning
/// requests keep their nonblocking behaviour and task admission still probes
/// the engines independently.
pub(super) async fn inventory_acceleration(
    paths: &EnginePaths,
    refresh: bool,
) -> ColmapAccelerationStatus {
    if refresh {
        return check_colmap_acceleration(paths).await;
    }
    check_colmap(&paths.colmap, &paths.root, ProbePolicy::Startup)
        .await
        .acceleration
        .unwrap_or_else(|| probe_error_status(ProbeError::Failed, default_requirements()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct NumericVersion(u32, u32);

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EngineManifest {
    #[serde(default)]
    engines: Vec<ManifestEngine>,
    colmap: Option<ManifestEngine>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManifestEngine {
    name: String,
    cuda_compatibility: Option<ManifestCudaCompatibility>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManifestCudaCompatibility {
    #[serde(alias = "minimumDriver")]
    minimum_windows_driver: String,
    minimum_compute_capability: String,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum ProbeError {
    NotFound,
    Failed,
    Timeout,
    NoGpu,
    InvalidOutput,
}

impl ProbeError {
    const fn is_transient(self) -> bool {
        matches!(self, Self::Failed | Self::Timeout | Self::InvalidOutput)
    }
}

fn default_requirements() -> AccelerationRequirements {
    AccelerationRequirements {
        minimum_driver_version: DEFAULT_MINIMUM_DRIVER.into(),
        minimum_compute_capability: DEFAULT_MINIMUM_COMPUTE_CAPABILITY.into(),
    }
}

fn requirements_or_default(engines_root: &Path) -> AccelerationRequirements {
    load_requirements(engines_root).unwrap_or_else(|_| default_requirements())
}

fn requirements_manifest_path(engines_root: &Path) -> PathBuf {
    engines_root.join(if cfg!(target_os = "linux") {
        "manifest.linux.json"
    } else {
        "manifest.json"
    })
}

fn load_requirements(engines_root: &Path) -> std::result::Result<AccelerationRequirements, String> {
    let path = requirements_manifest_path(engines_root);
    let bytes =
        std::fs::read(&path).map_err(|error| format!("无法读取 {}：{error}", path.display()))?;
    let manifest: EngineManifest = serde_json::from_slice(&bytes)
        .map_err(|error| format!("无法解析 {}：{error}", path.display()))?;
    let compatibility = manifest
        .engines
        .into_iter()
        .chain(manifest.colmap)
        .find(|engine| engine.name.eq_ignore_ascii_case("COLMAP"))
        .and_then(|engine| engine.cuda_compatibility)
        .ok_or_else(|| "引擎清单缺少 COLMAP cudaCompatibility".to_string())?;
    parse_version(&compatibility.minimum_windows_driver)
        .ok_or_else(|| "引擎清单中的最低驱动版本无效".to_string())?;
    parse_version(&compatibility.minimum_compute_capability)
        .ok_or_else(|| "引擎清单中的最低 Compute Capability 无效".to_string())?;
    Ok(AccelerationRequirements {
        minimum_driver_version: compatibility.minimum_windows_driver,
        minimum_compute_capability: compatibility.minimum_compute_capability,
    })
}

fn cpu_status(
    reason_code: AccelerationReasonCode,
    reason: String,
    device: Option<GpuDeviceInfo>,
    requirements: AccelerationRequirements,
) -> ColmapAccelerationStatus {
    ColmapAccelerationStatus {
        backend: ColmapBackend::Cpu,
        detection_state: GpuDetectionState::Unavailable,
        reason_code,
        reason,
        device,
        requirements,
        detected_nvidia_device_count: 0,
    }
}

async fn detect_acceleration(
    engines_root: &Path,
    policy: ProbePolicy,
    deadline: tokio::time::Instant,
) -> ColmapAccelerationStatus {
    let requirements = match load_requirements(engines_root) {
        Ok(requirements) => requirements,
        Err(error) => {
            return cpu_status(
                AccelerationReasonCode::RequirementsUnavailable,
                format!("{error}，已为兼容性使用 CPU"),
                None,
                default_requirements(),
            )
        }
    };
    let probe = acceleration_probe_service().probe(requirements.clone(), policy);
    if policy == ProbePolicy::Startup {
        // The optional NVIDIA query must not turn working COLMAP binaries
        // into a failed core engine check if the driver stops responding.
        let budget = (deadline - Duration::from_millis(300))
            .saturating_duration_since(tokio::time::Instant::now())
            .min(Duration::from_secs(6));
        if budget.is_zero() {
            return probe_error_status(ProbeError::Timeout, requirements);
        }
        tokio::time::timeout(budget, probe)
            .await
            .unwrap_or_else(|_| probe_error_status(ProbeError::Timeout, requirements))
    } else {
        probe.await
    }
}

impl AccelerationProbeService {
    async fn probe(
        &self,
        requirements: AccelerationRequirements,
        policy: ProbePolicy,
    ) -> ColmapAccelerationStatus {
        if policy.cached() {
            if let Some(status) = self.fresh_status(&requirements).await {
                return status;
            }
        }

        // Serialize nvidia-smi calls. A white-screen recovery and a source
        // analysis can otherwise start several copies at the same time. A
        // planning-only request never waits behind a slow startup probe.
        let _run_guard = if policy.cached() {
            match self.run_lock.try_lock() {
                Ok(guard) => guard,
                Err(_) => return transient_probe_status(ProbeError::Failed, requirements, None),
            }
        } else {
            self.run_lock.lock().await
        };
        if policy.cached() {
            if let Some(status) = self.fresh_status(&requirements).await {
                return status;
            }
        }

        let attempts = if policy == ProbePolicy::Refresh { 1 } else { 3 };
        let mut last_error = ProbeError::Failed;
        for attempt in 0..attempts {
            match probe_gpu_devices().await {
                Ok(devices) => {
                    let status = choose_acceleration(devices, requirements.clone());
                    self.state.lock().await.last_good = Some((Instant::now(), status.clone()));
                    return status;
                }
                Err(error) => {
                    last_error = error;
                    if !error.is_transient() {
                        self.state.lock().await.last_good = None;
                        return probe_error_status(error, requirements);
                    }
                    if attempt + 1 < attempts {
                        tokio::time::sleep(Duration::from_secs((attempt + 1) as u64)).await;
                    }
                }
            }
        }

        let cached = if policy == ProbePolicy::Task {
            None
        } else {
            self.fresh_status(&requirements).await
        };
        transient_probe_status(last_error, requirements, cached)
    }

    async fn fresh_status(
        &self,
        requirements: &AccelerationRequirements,
    ) -> Option<ColmapAccelerationStatus> {
        self.state
            .lock()
            .await
            .last_good
            .as_ref()
            .filter(|(recorded, status)| {
                recorded.elapsed() <= ACCELERATION_CACHE_TTL && &status.requirements == requirements
            })
            .map(|(_, status)| status.clone())
    }
}

fn transient_probe_status(
    error: ProbeError,
    requirements: AccelerationRequirements,
    cached: Option<ColmapAccelerationStatus>,
) -> ColmapAccelerationStatus {
    let fallback = probe_error_status(error, requirements);
    if let Some(mut status) = cached {
        status.detection_state = GpuDetectionState::TemporarilyUnavailable;
        status.reason_code = fallback.reason_code;
        status.reason = format!(
            "NVIDIA 显卡暂时无法检测；继续显示本次运行中最近一次有效结果。{}",
            fallback.reason
        );
        status
    } else {
        fallback
    }
}

fn probe_error_status(
    error: ProbeError,
    requirements: AccelerationRequirements,
) -> ColmapAccelerationStatus {
    let (reason_code, reason) = match error {
        ProbeError::NotFound => (
            AccelerationReasonCode::NvidiaSmiNotFound,
            "未检测到 NVIDIA 驱动，已使用 CPU",
        ),
        ProbeError::Timeout => (
            AccelerationReasonCode::ProbeTimeout,
            "NVIDIA 显卡检测超时，已使用 CPU",
        ),
        ProbeError::NoGpu => (
            AccelerationReasonCode::NoNvidiaGpu,
            "未检测到 NVIDIA 显卡，已使用 CPU",
        ),
        ProbeError::InvalidOutput => (
            AccelerationReasonCode::ComputeCapabilityUnknown,
            "无法读取显卡驱动或 Compute Capability，已使用 CPU",
        ),
        ProbeError::Failed => (
            AccelerationReasonCode::ProbeFailed,
            "NVIDIA 显卡检测失败，已使用 CPU",
        ),
    };
    let mut status = cpu_status(reason_code, reason.into(), None, requirements);
    if error.is_transient() {
        status.detection_state = GpuDetectionState::TemporarilyUnavailable;
    }
    status
}

fn choose_acceleration(
    devices: Vec<GpuDeviceInfo>,
    requirements: AccelerationRequirements,
) -> ColmapAccelerationStatus {
    let detected_nvidia_device_count = devices.len();
    let minimum_driver = parse_version(&requirements.minimum_driver_version)
        .expect("validated acceleration requirement");
    let minimum_compute = parse_version(&requirements.minimum_compute_capability)
        .expect("validated acceleration requirement");

    let mut compatible = devices
        .iter()
        .filter_map(|device| {
            let driver = parse_version(&device.driver_version)?;
            let compute = parse_version(&device.compute_capability)?;
            (driver >= minimum_driver && compute >= minimum_compute).then_some((
                compute,
                device.index,
                device.clone(),
            ))
        })
        .collect::<Vec<_>>();
    compatible.sort_by(|left, right| right.0.cmp(&left.0).then(left.1.cmp(&right.1)));
    if let Some((_, _, device)) = compatible.into_iter().next() {
        return ColmapAccelerationStatus {
            backend: ColmapBackend::Gpu,
            detection_state: GpuDetectionState::Ready,
            reason_code: AccelerationReasonCode::GpuReady,
            reason: format!(
                "已启用 {}（驱动 {}，Compute Capability {}）",
                device.name, device.driver_version, device.compute_capability
            ),
            device: Some(device),
            requirements,
            detected_nvidia_device_count,
        };
    }

    let driver_eligible = devices.iter().filter(|device| {
        parse_version(&device.driver_version).is_some_and(|version| version >= minimum_driver)
    });
    let mut low_compute = driver_eligible
        .clone()
        .filter_map(|device| {
            parse_version(&device.compute_capability)
                .filter(|version| *version < minimum_compute)
                .map(|version| (version, device.clone()))
        })
        .collect::<Vec<_>>();
    low_compute.sort_by_key(|item| std::cmp::Reverse(item.0));
    if let Some((_, device)) = low_compute.into_iter().next() {
        return cpu_status(
            AccelerationReasonCode::ComputeCapabilityTooLow,
            format!(
                "{} 的 Compute Capability {} 低于最低要求 {}，已使用 CPU",
                device.name, device.compute_capability, requirements.minimum_compute_capability
            ),
            Some(device),
            requirements,
        );
    }
    if let Some(device) = devices.iter().find(|device| {
        parse_version(&device.driver_version).is_some_and(|version| version >= minimum_driver)
            && parse_version(&device.compute_capability).is_none()
    }) {
        return cpu_status(
            AccelerationReasonCode::ComputeCapabilityUnknown,
            format!("无法读取 {} 的 Compute Capability，已使用 CPU", device.name),
            Some(device.clone()),
            requirements,
        );
    }

    let mut old_driver = devices
        .iter()
        .filter_map(|device| parse_version(&device.driver_version).map(|v| (v, device.clone())))
        .collect::<Vec<_>>();
    old_driver.sort_by_key(|item| std::cmp::Reverse(item.0));
    if let Some((_, device)) = old_driver.into_iter().next() {
        return cpu_status(
            AccelerationReasonCode::DriverTooOld,
            format!(
                "NVIDIA 驱动 {} 低于最低要求 {}，已使用 CPU",
                device.driver_version, requirements.minimum_driver_version
            ),
            Some(device),
            requirements,
        );
    }
    let device = devices.into_iter().next();
    cpu_status(
        AccelerationReasonCode::DriverVersionUnknown,
        "无法读取 NVIDIA 驱动版本，已使用 CPU".into(),
        device,
        requirements,
    )
}

pub(crate) async fn diagnostic_gpu_devices() -> Vec<GpuDeviceInfo> {
    probe_gpu_devices().await.unwrap_or_default()
}

/// Local-only NVIDIA identity used to correlate CUDA ordinals with WGPU
/// adapters. PCI/UUID values must never be serialized into task, diagnostic,
/// telemetry, MCP, or frontend payloads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LocalGpuIdentity {
    pub index: u32,
    pub name: String,
    pub pci_bus_id: Option<String>,
    pub uuid: Option<String>,
}

pub(crate) async fn gpu_inventory_snapshot() -> (Vec<GpuDeviceInfo>, Vec<LocalGpuIdentity>) {
    probe_gpu_inventory().await.unwrap_or_default()
}

pub(super) async fn probe_gpu_inventory(
) -> std::result::Result<(Vec<GpuDeviceInfo>, Vec<LocalGpuIdentity>), ProbeError> {
    let candidate = nvidia_smi_candidates()
        .into_iter()
        .find(|candidate| candidate.is_file())
        .ok_or(ProbeError::NotFound)?;
    let manager = ProcessManager::new().short_probe();
    let run = manager.run(ProcessSpec {
        executable: candidate,
        args: vec![
            OsString::from(
                "--query-gpu=index,name,driver_version,compute_cap,memory.total,pci.bus_id,uuid",
            ),
            OsString::from("--format=csv,noheader,nounits"),
        ],
        working_directory: None,
        log_path: None,
        observer: None,
    });
    tokio::pin!(run);
    let result = match tokio::time::timeout(NVIDIA_SMI_TIMEOUT, &mut run).await {
        Ok(Ok(result)) if result.success => result,
        Ok(Ok(_)) | Ok(Err(_)) => return Err(ProbeError::Failed),
        Err(_) => {
            manager.cancel();
            let _ = run.await;
            return Err(ProbeError::Timeout);
        }
    };
    // Management indices identify rows only. Neither the PCI address nor UUID
    // is included in the normal (diagnostic) GPU query or its log.
    let mut public = String::new();
    let mut private = String::new();
    for line in result.stdout.lines().filter(|line| !line.trim().is_empty()) {
        let fields = line.split(',').collect::<Vec<_>>();
        if fields.len() < 7 {
            return Err(ProbeError::InvalidOutput);
        }
        let end = fields.len();
        public.push_str(&fields[..end - 2].join(","));
        public.push('\n');
        private.push_str(&fields[..end - 5].join(","));
        private.push(',');
        private.push_str(&fields[end - 2..].join(","));
        private.push('\n');
    }
    Ok((
        parse_nvidia_smi_csv(&public)?,
        parse_nvidia_smi_identity_csv(&private)?,
    ))
}

fn parse_nvidia_smi_identity_csv(
    output: &str,
) -> std::result::Result<Vec<LocalGpuIdentity>, ProbeError> {
    let mut devices = Vec::new();
    for line in output.lines().filter(|line| !line.trim().is_empty()) {
        let fields = line.split(',').map(str::trim).collect::<Vec<_>>();
        if fields.len() < 4 {
            return Err(ProbeError::InvalidOutput);
        }
        let index = fields[0]
            .parse::<u32>()
            .map_err(|_| ProbeError::InvalidOutput)?;
        let pci = fields[fields.len() - 2];
        let uuid = fields[fields.len() - 1];
        devices.push(LocalGpuIdentity {
            index,
            name: fields[1..fields.len() - 2].join(", "),
            pci_bus_id: (!pci.is_empty() && !pci.eq_ignore_ascii_case("N/A"))
                .then(|| pci.to_owned()),
            uuid: (!uuid.is_empty() && !uuid.eq_ignore_ascii_case("N/A")).then(|| uuid.to_owned()),
        });
    }
    if devices.is_empty() {
        Err(ProbeError::NoGpu)
    } else {
        Ok(devices)
    }
}

async fn probe_gpu_devices() -> std::result::Result<Vec<GpuDeviceInfo>, ProbeError> {
    let candidate = nvidia_smi_candidates()
        .into_iter()
        .find(|candidate| candidate.is_file());
    let Some(candidate) = candidate else {
        append_acceleration_diagnostic(
            ProbeDiagnosticKind::DeviceQuery,
            "outcome=NotFound path=nvidia-smi",
            false,
            false,
        );
        return Err(ProbeError::NotFound);
    };
    let manager = ProcessManager::new().short_probe();
    let run = manager.run(ProcessSpec {
        executable: candidate.clone(),
        args: vec![
            OsString::from("--query-gpu=index,name,driver_version,compute_cap,memory.total"),
            OsString::from("--format=csv,noheader,nounits"),
        ],
        working_directory: None,
        log_path: None,
        observer: None,
    });
    tokio::pin!(run);
    let result = match tokio::time::timeout(NVIDIA_SMI_TIMEOUT, &mut run).await {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => {
            append_acceleration_diagnostic(
                ProbeDiagnosticKind::DeviceQuery,
                &format!(
                    "path={} process_error={}",
                    candidate.display(),
                    bounded_diagnostic(&error.to_string())
                ),
                true,
                false,
            );
            return Err(ProbeError::Failed);
        }
        Err(_) => {
            manager.cancel();
            let _ = run.await;
            append_acceleration_diagnostic(
                ProbeDiagnosticKind::DeviceQuery,
                &format!(
                    "path={} timeout_ms={}",
                    candidate.display(),
                    NVIDIA_SMI_TIMEOUT.as_millis()
                ),
                true,
                false,
            );
            return Err(ProbeError::Timeout);
        }
    };
    let parsed = if result.success {
        parse_nvidia_smi_csv(&result.stdout)
    } else {
        Err(ProbeError::Failed)
    };
    append_acceleration_diagnostic(
        ProbeDiagnosticKind::DeviceQuery,
        &format!(
            "path={} exit={:?} stdout={} stderr={}",
            candidate.display(),
            result.exit_code,
            bounded_diagnostic(&result.stdout),
            bounded_diagnostic(&result.stderr)
        ),
        parsed
            .as_ref()
            .err()
            .is_some_and(|error| error.is_transient()),
        false,
    );
    parsed
}

fn bounded_diagnostic(value: &str) -> String {
    let normalized = value.replace(['\r', '\n'], " ");
    if normalized.len() <= ACCELERATION_OUTPUT_LIMIT {
        return normalized;
    }
    let mut end = ACCELERATION_OUTPUT_LIMIT;
    while !normalized.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &normalized[..end])
}

fn acceleration_diagnostic_path() -> Option<PathBuf> {
    #[cfg(all(test, windows))]
    if let Some(root) = crate::project::catalog::INSV_TEST_APP_DATA.get() {
        return Some(root.join("engine-health.log"));
    }
    #[cfg(ooosplat_native_qa)]
    let root = Some(crate::native_qa::data());
    #[cfg(all(windows, not(ooosplat_native_qa)))]
    let root = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let root = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join("Library").join("Logs"));
    #[cfg(all(not(windows), not(target_os = "macos")))]
    let root = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .map(|home| home.join(".local").join("state"))
        });
    root.map(|root| root.join("SplatStudio").join("engine-health.log"))
}

fn append_acceleration_diagnostic(
    kind: ProbeDiagnosticKind,
    message: &str,
    transient: bool,
    force: bool,
) {
    use std::io::Write;

    static HISTORY: OnceLock<std::sync::Mutex<ProbeDiagnosticHistory>> = OnceLock::new();
    let mut history = HISTORY
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if !history.should_log(kind, message, Instant::now(), transient, force) {
        return;
    }
    let Some(path) = acceleration_diagnostic_path() else {
        return;
    };
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    if path
        .metadata()
        .is_ok_and(|metadata| metadata.len() >= ACCELERATION_DIAGNOSTIC_LIMIT)
    {
        let _ = std::fs::write(&path, []);
    }
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(file, "{timestamp} {message}");
    }
}

fn parse_nvidia_smi_csv(output: &str) -> std::result::Result<Vec<GpuDeviceInfo>, ProbeError> {
    let mut devices = Vec::new();
    for line in output.lines().filter(|line| !line.trim().is_empty()) {
        let fields = line.split(',').map(str::trim).collect::<Vec<_>>();
        if fields.len() < 5 {
            return Err(ProbeError::InvalidOutput);
        }
        let index = fields[0]
            .parse::<u32>()
            .map_err(|_| ProbeError::InvalidOutput)?;
        devices.push(GpuDeviceInfo {
            index,
            name: fields[1..fields.len() - 3].join(", "),
            driver_version: fields[fields.len() - 3].to_string(),
            compute_capability: fields[fields.len() - 2].to_string(),
            total_memory_mb: fields[fields.len() - 1].parse().ok(),
        });
    }
    if devices.is_empty() {
        Err(ProbeError::NoGpu)
    } else {
        Ok(devices)
    }
}

fn parse_version(value: &str) -> Option<NumericVersion> {
    let mut parts = value.trim().split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    Some(NumericVersion(major, minor))
}

pub(crate) fn nvidia_smi_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    #[cfg(windows)]
    match std::env::var_os("SystemRoot") {
        Some(root) => candidates.push(PathBuf::from(root).join("System32").join("nvidia-smi.exe")),
        None => candidates.push(PathBuf::from(r"C:\Windows\System32\nvidia-smi.exe")),
    }
    #[cfg(windows)]
    let executable_name = "nvidia-smi.exe";
    #[cfg(not(windows))]
    let executable_name = "nvidia-smi";
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            candidates.push(dir.join(executable_name));
        }
    }
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_requires_every_exact_auxiliary_token_separately_from_core_help() {
        let core = super::super::brush::REQUIRED_CLI_FLAGS.join(" ");
        let flags = super::super::brush::GEOMETRY_CLI_FLAGS;
        assert!(!supports_geometry_cli(&core));
        let full = format!("{core}\n{}", flags.join("\n"));
        assert!(supports_geometry_cli(&full));
        for flag in flags {
            let missing = full
                .split_whitespace()
                .filter(|token| token != flag)
                .collect::<Vec<_>>()
                .join(" ");
            assert!(!supports_geometry_cli(&missing));
            assert!(!supports_geometry_cli(&format!("{missing} {flag}-extra")));
        }
    }

    #[test]
    fn low_memory_requires_the_actual_storage_option_and_compact_contract() {
        let help = "--compact-sh-gradients\n--sh-storage <SH_STORAGE>\n  Store higher SH bands [default: fp32] [possible values: fp32, quant16,\n  quant16-m8]\n--lr-mean <LR_MEAN>";
        let cli = BrushCli::from_help(help);
        assert!(cli.quant16_m8 && !cli.geometry);
        for invalid in [
            help.replace("--sh-storage", "--sh-storage-extra"),
            help.replace("quant16-m8", "quant16-m8-extra"),
            help.replace("--compact-sh-gradients", "--compact-sh-gradients-extra"),
            help.replace("[possible values:", "--other [possible values:"),
            help.replace("[possible values:", "[example:"),
            super::super::brush::GEOMETRY_CLI_FLAGS.join(" "),
        ] {
            assert!(!BrushCli::from_help(&invalid).quant16_m8);
        }
    }

    #[test]
    fn brush_help_never_reuses_a_different_binary_or_an_inflight_replacement() {
        let root = tempfile::tempdir().unwrap();
        let brush = root.path().join("brush");
        std::fs::write(&brush, b"old").unwrap();
        let Some(old) = BrushHelpKey::read(&brush) else {
            // Volumes without a change identity must never give a hit.
            assert_eq!(cached_brush_cli(&brush), None);
            return;
        };
        let full = BrushCli {
            geometry: true,
            quant16_m8: true,
        };
        old.remember(&brush, full);
        assert_eq!(cached_brush_cli(&brush), Some(full));
        let pending = BrushHelpKey::read(&brush).unwrap();
        std::fs::write(&brush, b"new runtime").unwrap();
        pending.remember(&brush, full);
        assert_eq!(cached_brush_cli(&brush), None);
        let legacy = BrushCli::from_help("");
        BrushHelpKey::read(&brush).unwrap().remember(&brush, legacy);
        assert_eq!(cached_brush_cli(&brush), Some(legacy));
    }

    #[test]
    fn parses_local_nvidia_identity_without_exposing_it_in_public_device_info() {
        let devices = parse_nvidia_smi_identity_csv(
            "0, NVIDIA RTX 4090, 00000000:01:00.0, GPU-private-a\n\
             1, NVIDIA RTX, Special, 00000000:02:00.0, GPU-private-b\n",
        )
        .unwrap();
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].pci_bus_id.as_deref(), Some("00000000:01:00.0"));
        assert_eq!(devices[1].name, "NVIDIA RTX, Special");
        assert_eq!(devices[1].index, 1);
    }

    fn requirements() -> AccelerationRequirements {
        default_requirements()
    }

    #[cfg(all(not(windows), not(target_os = "macos")))]
    #[test]
    fn finds_executable_on_path() {
        assert!(find_on_path("cargo").is_some());
    }

    #[cfg(all(not(windows), not(target_os = "macos")))]
    #[test]
    fn linux_colmap_is_managed_without_path_fallback() {
        let paths = EnginePaths::from_root("/opt/ooosplat-engines");
        assert_eq!(
            paths.colmap,
            PathBuf::from("/opt/ooosplat-engines/linux/colmap/bin/colmap")
        );
        let discovered = EnginePaths::from_candidates(PathBuf::from("/missing/engines"));
        assert_eq!(
            discovered.colmap,
            PathBuf::from("/missing/engines/linux/colmap/bin/colmap")
        );
        // FFmpeg is not installed on every contributor machine or CI runner, so assert
        // the resolver contract instead of requiring the binary: an explicit override
        // wins, then PATH, and otherwise the managed path is kept so engine health can
        // report the exact file it expected.
        let expected = std::env::var_os("OOOSPLAT_FFMPEG")
            .map(PathBuf::from)
            .or_else(|| find_on_path("ffmpeg"))
            .unwrap_or_else(|| PathBuf::from("/missing/engines/ffmpeg"));
        assert_eq!(discovered.ffmpeg, expected);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_candidates_stay_inside_the_managed_arm64_root() {
        let root = PathBuf::from("/missing/ooosplat-engines/macos/arm64");
        let paths = EnginePaths::from_candidates(root.clone());
        assert_eq!(paths.ffmpeg, root.join("bin").join("ffmpeg"));
        assert_eq!(paths.ffprobe, root.join("bin").join("ffprobe"));
        assert_eq!(paths.colmap, root.join("bin").join("colmap"));
        assert_eq!(paths.brush, root.join("bin").join("brush_app"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_candidates_stay_inside_the_managed_root() {
        let root = PathBuf::from(r"Z:\missing\ooosplat-engines");
        let paths = EnginePaths::from_candidates(root.clone());
        assert_eq!(paths.ffmpeg, root.join("ffmpeg").join("ffmpeg.exe"));
        assert_eq!(paths.ffprobe, root.join("ffmpeg").join("ffprobe.exe"));
        assert_eq!(
            paths.colmap,
            root.join("colmap").join("bin").join("colmap.exe")
        );
        assert_eq!(paths.brush, root.join("brush").join("brush_app.exe"));
    }

    #[tokio::test]
    #[ignore = "Requires a compatible low-memory Brush and the previous FP32 runtime; help only"]
    async fn native_brush_storage_contract() {
        for (key, quant16_m8) in [
            ("OOOSPLAT_TEST_BRUSH_LOW_MEMORY", true),
            ("OOOSPLAT_TEST_BRUSH_FP32", false),
        ] {
            let exe = PathBuf::from(std::env::var_os(key).expect("absolute path to Brush"));
            assert!(exe.is_absolute() && exe.is_file());
            let status = check_brush(&exe).await;
            assert!(status.can_start, "{}", status.detail);
            let cli = brush_cli(&exe, &ProcessManager::new(), None).await.unwrap();
            assert_eq!(
                cli,
                BrushCli {
                    geometry: true,
                    quant16_m8
                }
            );
        }
    }

    #[tokio::test]
    #[ignore = "Requires npm run setup:brush on a matching native host"]
    async fn managed_ooobrush_cli_health_smoke() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("engines");
        #[cfg(target_os = "macos")]
        let root = root.join("macos").join("arm64");
        let paths = EnginePaths::from_root(root);
        let status = check_brush(&paths.brush).await;
        assert!(
            status.can_start,
            "{}: {}",
            paths.brush.display(),
            status.detail
        );
        assert_eq!(status.version.as_deref(), Some("brush-cli 1.0.0"));
    }

    fn device(index: u32, driver: &str, compute: &str) -> GpuDeviceInfo {
        GpuDeviceInfo {
            index,
            name: format!("GPU {index}"),
            driver_version: driver.into(),
            compute_capability: compute.into(),
            total_memory_mb: Some(8_192),
        }
    }

    #[test]
    fn parses_nvidia_smi_csv() {
        let devices = parse_nvidia_smi_csv(
            "0, NVIDIA GeForce RTX 3060 Ti, 560.81, 8.6, 8192\n1, NVIDIA RTX 4090, 560.81, 8.9, 24564\n",
        )
        .unwrap();
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].name, "NVIDIA GeForce RTX 3060 Ti");
        assert_eq!(devices[1].compute_capability, "8.9");
        assert_eq!(devices[0].total_memory_mb, Some(8_192));
    }

    #[test]
    fn unavailable_memory_does_not_hide_a_compatible_gpu() {
        let devices =
            parse_nvidia_smi_csv("0, NVIDIA GeForce RTX 3060 Ti, 560.81, 8.6, N/A\n").unwrap();
        assert_eq!(devices[0].total_memory_mb, None);
        let devices = devices
            .into_iter()
            .map(|mut device| {
                device.driver_version = DEFAULT_MINIMUM_DRIVER.into();
                device
            })
            .collect();
        assert_eq!(
            choose_acceleration(devices, requirements()).backend,
            ColmapBackend::Gpu
        );
    }

    #[test]
    fn rejects_malformed_nvidia_smi_output() {
        assert!(matches!(
            parse_nvidia_smi_csv("not a gpu row"),
            Err(ProbeError::InvalidOutput)
        ));
        assert!(matches!(parse_nvidia_smi_csv("\n"), Err(ProbeError::NoGpu)));
    }

    #[test]
    fn accepts_exact_compatibility_boundaries() {
        let status = choose_acceleration(vec![device(0, "580.00", "7.5")], requirements());
        assert_eq!(status.backend, ColmapBackend::Gpu);
        assert_eq!(status.reason_code, AccelerationReasonCode::GpuReady);
        assert_eq!(status.usable_gpu_total_memory_mb(), Some(8_192));
        assert_eq!(status.detected_nvidia_device_count, 1);
    }

    #[test]
    fn rejects_old_driver_and_low_compute_capability() {
        let old_driver = choose_acceleration(vec![device(0, "579.99", "8.6")], requirements());
        assert_eq!(old_driver.backend, ColmapBackend::Cpu);
        assert_eq!(old_driver.reason_code, AccelerationReasonCode::DriverTooOld);
        assert_eq!(
            old_driver.device.as_ref().unwrap().total_memory_mb,
            Some(8_192)
        );
        assert_eq!(old_driver.usable_gpu_total_memory_mb(), None);
        assert_eq!(old_driver.planning_gpu_total_memory_mb(), None);

        let old_gpu = choose_acceleration(vec![device(0, "580.00", "7.4")], requirements());
        assert_eq!(old_gpu.backend, ColmapBackend::Cpu);
        assert_eq!(
            old_gpu.reason_code,
            AccelerationReasonCode::ComputeCapabilityTooLow
        );
    }

    #[test]
    fn selects_highest_compute_capability_then_lowest_index() {
        let status = choose_acceleration(
            vec![
                device(2, "580.00", "8.6"),
                device(1, "580.00", "8.9"),
                device(0, "580.00", "8.9"),
            ],
            requirements(),
        );
        assert_eq!(status.detected_nvidia_device_count, 3);
        assert_eq!(status.device.unwrap().index, 0);
    }

    #[test]
    fn maps_probe_failures_to_conservative_cpu_reasons() {
        for (error, reason) in [
            (
                ProbeError::NotFound,
                AccelerationReasonCode::NvidiaSmiNotFound,
            ),
            (ProbeError::Failed, AccelerationReasonCode::ProbeFailed),
            (ProbeError::Timeout, AccelerationReasonCode::ProbeTimeout),
            (ProbeError::NoGpu, AccelerationReasonCode::NoNvidiaGpu),
            (
                ProbeError::InvalidOutput,
                AccelerationReasonCode::ComputeCapabilityUnknown,
            ),
        ] {
            let status = probe_error_status(error, requirements());
            assert_eq!(status.backend, ColmapBackend::Cpu);
            assert_eq!(status.reason_code, reason);
            assert_eq!(
                status.detection_state,
                if error.is_transient() {
                    GpuDetectionState::TemporarilyUnavailable
                } else {
                    GpuDetectionState::Unavailable
                }
            );
        }
    }

    #[test]
    fn transient_probe_keeps_a_recent_result_for_planning_only() {
        let cached = choose_acceleration(vec![device(0, "580.00", "8.6")], requirements());
        let status = transient_probe_status(ProbeError::Timeout, requirements(), Some(cached));
        assert_eq!(status.backend, ColmapBackend::Gpu);
        assert_eq!(
            status.detection_state,
            GpuDetectionState::TemporarilyUnavailable
        );
        assert_eq!(status.planning_gpu_total_memory_mb(), Some(8_192));
    }

    #[tokio::test]
    async fn cached_planning_probe_never_waits_behind_an_active_probe() {
        let service = AccelerationProbeService::default();
        let _active_probe = service.run_lock.lock().await;
        let status = service.probe(requirements(), ProbePolicy::Cached).await;
        assert_eq!(status.backend, ColmapBackend::Cpu);
        assert_eq!(
            status.detection_state,
            GpuDetectionState::TemporarilyUnavailable
        );
    }

    #[test]
    fn repeated_probe_logs_are_bounded_without_hiding_changes_or_task_checks() {
        let mut history = ProbeDiagnosticHistory::default();
        let now = Instant::now();
        let kind = ProbeDiagnosticKind::Outcome;
        assert!(history.should_log(kind, "ready", now, false, false));
        assert!(!history.should_log(kind, "ready", now + Duration::from_secs(900), false, false));
        assert!(history.should_log(kind, "timeout", now, true, false));
        assert!(!history.should_log(kind, "timeout", now + Duration::from_secs(299), true, false));
        assert!(history.should_log(
            kind,
            "timeout",
            now + ACCELERATION_ERROR_LOG_INTERVAL,
            true,
            false
        ));
        assert!(history.should_log(kind, "ready", now + Duration::from_secs(301), false, false));
        assert!(history.should_log(kind, "ready", now + Duration::from_secs(302), false, true));
        assert!(history.should_log(ProbeDiagnosticKind::DeviceQuery, "ready", now, false, false));
    }

    #[tokio::test]
    async fn planning_probe_does_not_reuse_a_different_requirement_set() {
        let service = AccelerationProbeService::default();
        let original = requirements();
        service.state.lock().await.last_good = Some((
            Instant::now(),
            choose_acceleration(vec![device(0, "580.00", "8.6")], original.clone()),
        ));
        assert!(service.fresh_status(&original).await.is_some());
        let changed = AccelerationRequirements {
            minimum_compute_capability: "9.0".into(),
            ..original
        };
        assert!(service.fresh_status(&changed).await.is_none());
    }

    #[test]
    fn planning_health_key_tracks_executable_and_manifest_changes() {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("colmap");
        let before = colmap_health_key(&executable, root.path());
        std::fs::write(&executable, b"binary").unwrap();
        let installed = colmap_health_key(&executable, root.path());
        assert_ne!(before, installed);
        std::fs::write(requirements_manifest_path(root.path()), b"manifest").unwrap();
        let configured = colmap_health_key(&executable, root.path());
        assert_ne!(installed, configured);
        std::fs::write(&executable, b"different executable").unwrap();
        assert_ne!(configured, colmap_health_key(&executable, root.path()));
    }

    #[test]
    fn requires_the_complete_locked_cuda_runtime_set() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("cudart64_12.dll"), []).unwrap();
        std::fs::write(directory.path().join("curand64_10.dll"), []).unwrap();
        assert!(runtime_contains_cuda(directory.path()));
    }

    #[test]
    fn macos_prefers_standalone_colmap_without_changing_other_engine_paths() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let legacy = root.join("bin").join("colmap");
        assert_eq!(macos_colmap_path(root), legacy);
        let standalone = root.join("colmap").join("bin").join("colmap");
        std::fs::create_dir_all(standalone.parent().unwrap()).unwrap();
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(&legacy, []).unwrap();
        std::fs::write(&standalone, []).unwrap();
        assert_eq!(macos_colmap_path(root), standalone);
        std::fs::remove_file(&standalone).unwrap();
        assert_eq!(macos_colmap_path(root), legacy);
    }

    #[test]
    fn locked_colmap_identity_is_always_accepted() {
        assert!(colmap_identity_accepted(true));
    }

    #[test]
    fn colmap_observation_uses_the_platform_whose_release_files_are_pinned() {
        for os in ["windows", "linux", "macos"] {
            let (lock, release) = colmap_release_lock(os).unwrap();
            let revision = lock["runtimeRevision"].as_u64().unwrap();
            let tag = format!("colmap-4.2.1-runtime.{revision}");
            assert_eq!(serde_json::to_value(release).unwrap(), tag);
            assert_eq!(lock["releaseTag"], tag);
            assert!(revision == 3 || (os != "windows" && revision == 2));
            assert!(lock["archiveName"]
                .as_str()
                .unwrap()
                .starts_with(&format!("{tag}-{os}-")));
        }
        assert!(colmap_release_lock("unknown").is_none());
    }

    #[test]
    fn colmap_release_requires_a_matching_platform_revision_and_tag() {
        let old = "colmap-4.2.1-runtime.2";
        let new = "colmap-4.2.1-runtime.3";
        for os in ["windows", "linux", "macos"] {
            assert!(matches!(
                colmap_release(os, 3, new),
                Some(EngineRelease::Colmap421Runtime3)
            ));
            assert_eq!(colmap_release(os, 2, old).is_some(), os != "windows");
            assert!(colmap_release(os, 3, old).is_none());
            assert!(colmap_release(os, 2, new).is_none());
            assert!(colmap_release(os, 3, "colmap-4.2.2-runtime.3").is_none());
        }
        assert!(colmap_release("unknown", 3, new).is_none());
    }

    #[test]
    fn release_metadata_is_required_and_refreshes_the_probe_identity() {
        use sha2::{Digest, Sha256};
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("colmap");
        let exe = dir.join("bin").join("colmap");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        let before = colmap_health_key(&exe, root.path());
        let info = dir.join("BUILD-INFO.json");
        let old = br#"{"colmapVersion":"4.2.1","runtimeRevision":1}"#;
        let new = br#"{"colmapVersion":"4.2.1","runtimeRevision":2}"#;
        let pin = format!("{:x}", Sha256::digest(new));
        assert!(!matches_release_file(&info, Some(&pin)));
        std::fs::write(&info, old).unwrap();
        assert_ne!(before, colmap_health_key(&exe, root.path()));
        assert!(!matches_release_file(&info, Some(&pin)));
        std::fs::write(&info, new).unwrap();
        assert!(matches_release_file(&info, Some(&pin)));
        assert!(!pinned_colmap_release(&dir));
    }

    #[test]
    fn local_colmap_capability_check_rejects_missing_options() {
        let mapper = [
            "--database_path",
            "--image_path",
            "--input_path",
            "--output_path",
            "--Mapper.image_list_path",
            "--Mapper.fix_existing_frames",
        ]
        .join("\n");
        assert!(colmap_command_has_required_options("mapper", &mapper));
        assert!(!colmap_command_has_required_options(
            "mapper",
            &mapper.replace("--Mapper.fix_existing_frames", "")
        ));
        assert!(!colmap_command_has_required_options("unknown", &mapper));
    }

    #[test]
    #[cfg(not(feature = "local-colmap"))]
    fn formal_build_rejects_an_unlocked_colmap_identity() {
        assert!(!colmap_identity_accepted(false));
    }

    #[test]
    #[cfg(feature = "local-colmap")]
    fn local_build_accepts_an_unlocked_colmap_identity() {
        assert!(colmap_identity_accepted(false));
    }
}
