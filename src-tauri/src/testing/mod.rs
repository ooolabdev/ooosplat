//! Debug-only native E2E host. Production planners, validators and task service
//! are unchanged. Only external facts and process execution are substituted.
mod artifacts;
mod engine;
mod gpu;
pub mod lifecycle;

use crate::{
    engines::gpu_selection::GpuInventory,
    error::{Result, SplatError},
};
pub use engine::execute;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};
use tokio::sync::Notify;

pub fn enabled() -> bool {
    // Native E2E binaries always fail closed, even before initialize(). Rust
    // unit tests retain their existing temp-directory/process fixtures.
    !cfg!(test) || HARNESS.get().is_some()
}
pub(super) fn invalid(message: impl std::fmt::Display) -> SplatError {
    SplatError::Process(format!("E2E harness: {message}"))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InputFixture {
    pub name: String,
    pub kind: String,
    #[serde(default = "default_count")]
    pub count: u32,
    #[serde(default = "default_width")]
    pub width: u32,
    #[serde(default = "default_height")]
    pub height: u32,
    #[serde(default)]
    pub portrait: bool,
    #[serde(default)]
    pub alpha: bool,
    #[serde(default)]
    pub transparent: bool,
    #[serde(default)]
    pub erp: bool,
    #[serde(default)]
    pub jpeg: bool,
    #[serde(default)]
    pub mismatched_dimensions: bool,
    #[serde(default)]
    pub focal_mm: Option<u16>,
    #[serde(default = "default_fps")]
    pub fps: f64,
    #[serde(default = "default_duration")]
    pub duration: f64,
    #[serde(default)]
    pub timestamps: Vec<f64>,
    /// Zero-based decoder ordinals overridden only in FFprobe's frame rows.
    #[serde(default)]
    pub probe_timestamp_overrides: BTreeMap<usize, ProbeTimestampOverride>,
    #[serde(default)]
    pub reported_frame_count: Option<u64>,
    #[serde(default)]
    pub missing_frames: Vec<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum ProbeTimestampOverride {
    Unavailable,
    Missing,
    Seconds { seconds: f64 },
}

fn default_count() -> u32 {
    30
}
fn default_width() -> u32 {
    96
}
fn default_height() -> u32 {
    64
}
fn default_fps() -> f64 {
    30.
}
fn default_duration() -> f64 {
    2.
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Fault {
    pub operation: String,
    pub occurrence: usize,
    pub outcome: String,
    #[serde(default)]
    pub gate: Option<String>,
    /// Simulate a bounded CPU capability workload for the deadline case.
    #[serde(default)]
    pub cpu_preflight_ms: Option<u64>,
    pub gpu_probe_ms: Option<u64>,
    /// Emit a Brush iteration through the real observer before entering a test gate.
    pub training_iteration: Option<u64>,
    #[serde(default)]
    pub registered: Option<usize>,
    #[serde(default)]
    pub task: Option<usize>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub registered_by_source: std::collections::BTreeMap<String, usize>,
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Scenario {
    pub name: String,
    /// Opt-in dense registration fixture for review routing.
    #[serde(default)]
    pub review_fixture: bool,
    /// Explicit simulated segmentation worker; never load real weights.
    #[serde(default)]
    pub mask_fixture: bool,
    pub inputs: Vec<InputFixture>,
    pub allowed_operations: Vec<String>,
    #[serde(default)]
    pub faults: Vec<Fault>,
    #[serde(default)]
    pub multiple_gpus: bool,
    #[serde(default)]
    gpu_adapters: Option<Vec<gpu::Adapter>>,
    #[serde(default)]
    gpu_adapters_after_restart: Option<Vec<gpu::Adapter>>,
    /// Explicit, trusted per-device memory for point-limit tests. Unspecified
    /// fixtures retain their historical ordered-adapter behavior.
    #[serde(default)]
    pub gpu_memory_mib: Option<Vec<Option<u64>>>,
    #[serde(default)]
    pub cpu_colmap: bool,
    #[serde(default)]
    pub shared_json_readers: bool,
    #[serde(default)]
    pub legacy_brush: bool,
    #[serde(default)]
    pub geometry: bool,
    #[serde(default)]
    pub geometry_webgpu: bool,
    #[serde(default)]
    pub geometry_bundled: bool,
    #[serde(default)]
    pub bundled_brush_quant16_m8: bool,
    #[serde(default)]
    pub geometry_compute: bool,
    #[serde(default)]
    pub sog_sh3_fixture: bool,
    #[serde(default)]
    pub barriers: Vec<lifecycle::Barrier>,
    #[serde(default)]
    pub late_event: Option<lifecycle::LateRule>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Invocation {
    pub sequence: usize,
    pub engine: String,
    pub operation: String,
    pub args: Vec<String>,
    pub environment: Vec<(String, String)>,
    pub working_directory: Option<PathBuf>,
    pub log_path: Option<PathBuf>,
    pub outcome: String,
    pub dataset_init_files: Vec<String>,
    #[serde(default)]
    pub dataset_init_sha256: Vec<(String, String)>,
    #[serde(default)]
    pub run_id: Option<uuid::Uuid>,
    #[serde(default)]
    pub pipeline_operation: Option<crate::pipeline::event::PipelineOperation>,
    #[serde(default)]
    pub scope: lifecycle::Scope,
    #[serde(default)]
    pub input_lists: std::collections::BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capability_request: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gpu_proof: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webgpu_incompatible: Option<serde_json::Value>,
}
pub(super) struct Harness {
    pub root: PathBuf,
    pub scenario: Scenario,
    adapters: Vec<gpu::Adapter>,
    pub calls: Mutex<Vec<Invocation>>,
    pub released: Mutex<BTreeSet<String>>,
    pub pending: Mutex<BTreeSet<String>>,
    pub changed: Notify,
    pub lifecycle: lifecycle::Lifecycle,
    pub deferred: Mutex<std::collections::BTreeMap<String, lifecycle::Deferred>>,
}
static HARNESS: OnceLock<Harness> = OnceLock::new();

/// Durable test evidence, using same-directory staging and Windows-compatible rename.
pub(super) fn save_evidence(path: &Path, value: &impl Serialize) -> Result<()> {
    use std::io::Write;
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let bytes = serde_json::to_vec_pretty(value)?;
    file.write_all(&bytes)?;
    file.flush()?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&temporary, path)?;
    Ok(())
}

/// A deterministic read-only observer, not a replacement writer or an I/O
/// retry. Holding this ordinary handle reproduces the Windows overlap that
/// previously made creation/publication saves fail with OS5.
pub fn json_save_reader(path: &Path) -> Result<Option<std::fs::File>> {
    let Some(h) = HARNESS.get().filter(|h| h.scenario.shared_json_readers) else {
        return Ok(None);
    };
    safe_path(&h.root, path)?;
    match std::fs::File::open(path) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}
// Called by the real operation observer, not inferred from timestamps or the
// most recent task. Probe calls outside a pipeline intentionally have no run.
pub fn bind_process(
    process_id: u32,
    run_id: Option<uuid::Uuid>,
    operation: Option<&crate::pipeline::event::PipelineOperation>,
) {
    if let (Some(h), Some(index)) = (HARNESS.get(), process_id.checked_sub(1_000_001)) {
        if let Some(call) = h.calls.lock().unwrap().get_mut(index as usize) {
            call.run_id = run_id;
            call.pipeline_operation = operation.cloned();
            if let Some(op) = operation {
                call.scope.operation_id = Some(op.id);
                if op.source_id.is_some() {
                    call.scope.source_id = op.source_id.clone();
                    if let Some(bound) = call
                        .working_directory
                        .as_ref()
                        .and_then(|path| lifecycle::scope(path, op.source_id.as_deref()))
                    {
                        call.scope.source_name = bound.source_name;
                    }
                }
            }
        }
    }
}

/// Fault injection after a *real*, durable publication transition. Never
/// manufactures a candidate or marks any task complete.
pub async fn publication_checkpoint(path: &Path, phase: &str) -> Result<()> {
    if !enabled() {
        return Ok(());
    }
    let h = host()?;
    safe_path(&h.root, path)?;
    lifecycle::at(path, None, &format!("publication:{phase}"), "checkpoint", json!({"transaction":std::fs::read(path).ok().and_then(|b|serde_json::from_slice::<Value>(&b).ok())})).await?;
    let key = format!("publication:{phase}");
    if !h.scenario.faults.iter().any(|f| f.operation == key) {
        return Ok(());
    }
    let (sequence, fault) = {
        let mut calls = h.calls.lock().unwrap();
        let occurrence = calls
            .iter()
            .filter(|c| c.engine == "publication" && c.operation == phase)
            .count()
            + 1;
        let sequence = calls.len() + 1;
        let fault = h
            .scenario
            .faults
            .iter()
            .find(|f| f.operation == key && f.occurrence == occurrence)
            .cloned();
        calls.push(Invocation {
            sequence,
            engine: "publication".into(),
            operation: phase.into(),
            args: vec![],
            environment: vec![],
            working_directory: path.parent().map(Path::to_path_buf),
            log_path: None,
            outcome: "running".into(),
            dataset_init_files: vec![],
            dataset_init_sha256: vec![],
            run_id: None,
            pipeline_operation: None,
            scope: lifecycle::scope(path, None).unwrap_or_default(),
            input_lists: Default::default(),
            capability_request: None,
            gpu_proof: Vec::new(),
            started_at_ms: None,
            finished_at_ms: None,
            exit_code: None,
            webgpu_incompatible: None,
        });
        save_evidence(&h.root.join("invocations.json"), &*calls)?;
        (sequence, fault)
    };
    if let Some(gate) = fault.as_ref().and_then(|f| f.gate.as_ref()) {
        h.pending.lock().unwrap().insert(gate.clone());
        loop {
            let changed = h.changed.notified();
            if h.released.lock().unwrap().contains(gate) {
                break;
            }
            changed.await;
        }
        h.pending.lock().unwrap().remove(gate);
    }
    let fail = fault.is_some_and(|f| f.outcome == "io");
    {
        let mut calls = h.calls.lock().unwrap();
        calls[sequence - 1].outcome = if fail { "error" } else { "success" }.into();
        save_evidence(&h.root.join("invocations.json"), &*calls)?;
    }
    if fail {
        Err(SplatError::Io(std::io::Error::from_raw_os_error(5)))
    } else {
        Ok(())
    }
}
pub(super) fn host() -> Result<&'static Harness> {
    HARNESS
        .get()
        .ok_or_else(|| invalid("no scenario was initialized; external processes are forbidden"))
}
pub fn data_root() -> Result<PathBuf> {
    Ok(host()?.root.join("app-data"))
}
pub fn engines_root() -> Result<PathBuf> {
    Ok(host()?.root.join("engines"))
}
pub fn bundled_geometry() -> bool {
    HARNESS.get().is_some_and(|h| h.scenario.geometry_bundled)
}

pub(crate) fn mask_fixture() -> bool {
    HARNESS.get().is_some_and(|h| h.scenario.mask_fixture)
}

/// Simulate only the selection, before foreground inversion, per-frame
/// corrections, alpha composition, receipt writing and artifact validation.
pub(crate) fn mask_selection(width: u32, height: u32) -> Result<image::GrayImage> {
    let h = host()?;
    if !h.scenario.mask_fixture || width < 4 || height == 0 {
        return Err(invalid("mask inference not declared or invalid fixture"));
    }
    save_evidence(
        &h.root
            .join(format!("mask-call-{}.json", uuid::Uuid::new_v4())),
        &serde_json::json!({"width":width,"height":height,"selectedColumns":width/4}),
    )?;
    Ok(image::GrayImage::from_fn(width, height, |x, _| {
        image::Luma([if x < width / 4 { 255 } else { 0 }])
    }))
}
pub fn geometry_manifest() -> Option<PathBuf> {
    HARNESS
        .get()
        .filter(|h| h.scenario.geometry)
        .map(|h| h.root.join("engines/geometry/resources.json"))
}

pub(crate) async fn before_geometry_model_health(refresh: bool) {
    if HARNESS.get().is_some_and(|h| {
        h.scenario
            .barriers
            .iter()
            .any(|rule| rule.operation == lifecycle::GEOMETRY_MODEL_HEALTH)
    }) {
        lifecycle::at_scope(
            lifecycle::Scope::default(),
            lifecycle::GEOMETRY_MODEL_HEALTH,
            "entered",
            json!({ "refresh": refresh }),
        )
        .await
        .expect("E2E geometry resource barrier failed");
    }
}

/// The ordinary no-engine E2E scenarios own a deterministic mock model rather
/// than the distributable MoGe weights. Recheck its actual bytes and identity
/// when the host decides whether an inference failure is safe to isolate.
/// Bundled scenarios and every production build retain the real model lock.
pub fn verify_geometry_model_fixture(
    root: &Path,
    resources: &ooo_splat_inference::Resources,
) -> Result<()> {
    use sha2::{Digest, Sha256};
    let h = host()?;
    let expected_root = safe_path(&h.root, &h.root.join("engines/geometry"))?;
    if !h.scenario.geometry
        || h.scenario.geometry_bundled
        || resources.bundled
        || safe_path(&h.root, root)? != expected_root
    {
        return Err(invalid("unexpected simulated model resource root"));
    }
    let model = resources
        .models
        .get(ooo_splat_inference::MOGE2_MODEL_ID)
        .ok_or_else(|| invalid("missing simulated MoGe model"))?;
    let graph = model
        .graphs
        .get("geometry")
        .ok_or_else(|| invalid("missing simulated MoGe graph"))?;
    let expected_path = expected_root.join("model.onnx");
    if model.graphs.len() != 1
        || !model.auxiliary.is_empty()
        || safe_path(&h.root, &graph.path)? != expected_path
        || graph.sha256 != format!("{:x}", Sha256::digest(artifacts::RESOURCE_FIXTURE))
        || std::fs::read(&expected_path)? != artifacts::RESOURCE_FIXTURE
    {
        return Err(invalid("simulated MoGe graph identity changed"));
    }
    Ok(())
}
/// Stand-in for the distributable release hash only inside the native E2E host.
pub fn pinned_geometry_brush_digest(sha: &str) -> bool {
    use sha2::{Digest, Sha256};
    geometry_manifest().is_some()
        && if bundled_geometry() {
            crate::engines::brush::pinned_release_sha256(sha)
        } else {
            sha == format!("{:x}", Sha256::digest(artifacts::BRUSH_FIXTURE))
        }
}
pub fn validate_path(root: &Path, path: &Path) -> Result<()> {
    safe_path(root, path).map(|_| ())
}
pub fn configure_context(context: &mut tauri::Context<tauri::Wry>) -> Result<()> {
    let port = std::env::var("OOOSPLAT_E2E_CDP_PORT")
        .map_err(invalid)?
        .parse::<u16>()
        .map_err(invalid)?;
    if port == 0 {
        return Err(invalid("invalid debug port"));
    }
    let config = context.config_mut();
    config.identifier = "studio.ooo.splat.e2e".into();
    let window = config
        .app
        .windows
        .first_mut()
        .ok_or_else(|| invalid("missing test window"))?;
    window.additional_browser_args=Some(format!("--remote-debugging-port={port} --remote-debugging-address=127.0.0.1 --disable-background-networking"));
    Ok(())
}

/// Check every existing ancestor, not just the final component (junctions on
/// Windows are redirections too). Never follow a test path outside its owner.
pub(super) fn safe_path(root: &Path, path: &Path) -> Result<PathBuf> {
    let portable = |p: &Path| {
        PathBuf::from(
            p.to_string_lossy()
                .strip_prefix(r"\\?\")
                .unwrap_or(&p.to_string_lossy()),
        )
    };
    let root = portable(root);
    let path = std::path::absolute(portable(path))?;
    if !path.starts_with(&root)
        || path
            .components()
            .any(|p| matches!(p, std::path::Component::ParentDir))
    {
        return Err(invalid(format!(
            "path escapes the test root: {}",
            path.display()
        )));
    }
    let mut current = Some(path.as_path());
    while let Some(p) = current {
        if !p.starts_with(&root) {
            break;
        }
        if let Ok(meta) = std::fs::symlink_metadata(p) {
            let symlink = meta.file_type().is_symlink();
            #[cfg(windows)]
            let redirected = {
                use std::os::windows::fs::MetadataExt;
                symlink || meta.file_attributes() & 0x400 != 0
            };
            #[cfg(not(windows))]
            let redirected = symlink;
            if redirected {
                return Err(invalid("redirected test path"));
            }
        }
        current = p.parent();
    }
    Ok(path)
}

pub fn initialize() -> Result<()> {
    if HARNESS.get().is_some() {
        return Ok(());
    }
    let root = std::fs::canonicalize(
        std::env::var_os("OOOSPLAT_E2E_ROOT")
            .ok_or_else(|| invalid("OOOSPLAT_E2E_ROOT is required"))?,
    )?;
    let root = PathBuf::from(
        root.to_string_lossy()
            .strip_prefix(r"\\?\")
            .unwrap_or(&root.to_string_lossy()),
    );
    let workspace = std::fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap())?;
    let allowed = workspace.join(".cache/e2e/runs");
    safe_path(&allowed, &root)?;
    let token = std::env::var("OOOSPLAT_E2E_TOKEN").map_err(invalid)?;
    if token.len() < 32 || std::fs::read_to_string(root.join(".owner"))? != token {
        return Err(invalid("test-root ownership mismatch"));
    }
    let scenario_bytes = std::fs::read(root.join("scenario.json"))?;
    if scenario_bytes.len() > 65536 {
        return Err(invalid("scenario exceeds 64 KiB"));
    }
    let scenario: Scenario = serde_json::from_slice(&scenario_bytes)?;
    if scenario.inputs.is_empty()
        || scenario.inputs.len() > 8
        || scenario.allowed_operations.is_empty()
    {
        return Err(invalid("empty or oversized scenario"));
    }
    for fault in &scenario.faults {
        for (delay, operation, limit) in [
            (fault.cpu_preflight_ms, "inference:check-predict", 30_000),
            (fault.gpu_probe_ms, "inference:check-probe", 5_000),
        ] {
            if delay.is_some_and(|millis| {
                fault.operation != operation
                    || fault.outcome != "success"
                    || fault.gate.is_some()
                    || !(1..=limit).contains(&millis)
            }) {
                return Err(invalid("invalid timed capability fixture"));
            }
        }
    }
    let mut calls: Vec<Invocation> = match std::fs::read(root.join("invocations.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e.into()),
    };
    if calls.iter().any(|call| call.outcome == "running") {
        for call in &mut calls {
            if call.outcome == "running" {
                call.outcome = "interrupted".into();
            }
        }
        save_evidence(&root.join("invocations.json"), &calls)?;
    }
    let adapters = gpu::adapters(
        &scenario,
        calls.iter().any(|call| call.scope.task_id.is_some()),
    )?;
    let harness = Harness {
        root,
        scenario,
        adapters,
        calls: Mutex::new(calls),
        released: Mutex::default(),
        pending: Mutex::default(),
        changed: Notify::new(),
        lifecycle: lifecycle::Lifecycle::default(),
        deferred: Mutex::default(),
    };
    lifecycle::initialize(&harness)?;
    artifacts::prepare_inputs(&harness)?;
    HARNESS
        .set(harness)
        .map_err(|_| invalid("duplicate initialization"))?;
    Ok(())
}

pub fn inventory() -> Result<GpuInventory> {
    let h = host()?;
    let mut devices: Vec<_> = h
        .adapters
        .iter()
        .filter_map(|adapter| adapter.inventory_device(&h.scenario))
        .collect();
    let names: Vec<_> = devices.iter().map(|device| device.name.clone()).collect();
    for device in &mut devices {
        device.duplicate_model = names.iter().filter(|name| *name == &device.name).count() > 1;
    }
    let recommended_device_id = devices
        .iter()
        .find(|device| device.recommended)
        .map(|device| device.local_device_id.clone());
    Ok(GpuInventory {
        devices,
        recommended_device_id,
        single_render_device: h.adapters.len() == 1,
    })
}
pub fn acceleration() -> Result<crate::engines::ColmapAccelerationStatus> {
    use crate::engines::health::*;
    let mut devices = inventory()?.devices;
    let nvidia_count = devices
        .iter()
        .filter(|device| device.colmap_compatible)
        .count();
    let default = devices
        .iter()
        .position(|device| device.recommended)
        .unwrap_or(0);
    let d = devices.remove(default);
    Ok(ColmapAccelerationStatus {
        backend: if d.colmap_compatible {
            ColmapBackend::Gpu
        } else {
            ColmapBackend::Cpu
        },
        detection_state: GpuDetectionState::Ready,
        reason_code: if d.colmap_compatible {
            AccelerationReasonCode::GpuReady
        } else {
            AccelerationReasonCode::NoNvidiaGpu
        },
        reason: "E2E simulated hardware; not a hardware validation".into(),
        device: d.colmap_compatible.then(|| GpuDeviceInfo {
            index: d.colmap_gpu_index.unwrap_or(0),
            name: d.name,
            driver_version: "600.00".into(),
            compute_capability: "8.6".into(),
            total_memory_mb: Some(8192),
        }),
        requirements: AccelerationRequirements {
            minimum_driver_version: "580.00".into(),
            minimum_compute_capability: "7.5".into(),
        },
        detected_nvidia_device_count: nvidia_count,
    })
}
pub fn health(paths: &crate::engines::EnginePaths) -> Result<Vec<crate::engines::EngineStatus>> {
    use crate::engines::health::*;
    [
        (EngineKind::Ffmpeg, &paths.ffmpeg),
        (EngineKind::Ffprobe, &paths.ffprobe),
        (EngineKind::Colmap, &paths.colmap),
        (EngineKind::Brush, &paths.brush),
    ]
    .into_iter()
    .map(|(kind, path)| {
        Ok(EngineStatus {
            kind,
            path: path.clone(),
            exists: true,
            can_start: true,
            version: Some("E2E fixture".into()),
            cpu_only: None,
            acceleration: if kind == EngineKind::Colmap {
                Some(acceleration()?)
            } else {
                None
            },
            colmap_cli_family: (kind == EngineKind::Colmap)
                .then_some(crate::engines::colmap::ColmapCliFamily::Modern4),
            geometry_model: None,
            detail: "Simulated engine; real execution forbidden".into(),
        })
    })
    .collect()
}

// Measure the isolated executable itself, independently of the observed
// help calls. Report I/O errors as unknown, distinct from a volume without USN.
fn brush_change_identity_available(root: &Path) -> Option<bool> {
    let brush = crate::engines::EnginePaths::from_root(root.join("engines")).brush;
    let path = safe_path(root, &brush).ok()?;
    let metadata = path.metadata().ok().filter(|m| m.is_file())?;
    crate::pipeline::artifacts::file_change_identity(&path, &metadata)
        .ok()
        .map(|identity| identity.is_some())
}

#[tauri::command]
pub async fn e2e_snapshot(
    tasks: tauri::State<'_, crate::tasks::TaskService>,
) -> std::result::Result<Value, String> {
    let h = host().map_err(|e| e.to_string())?;
    let tasks = tasks.e2e_records();
    let mut projects = Vec::new();
    for task in &tasks {
        if let Some(path) = task
            .project_path
            .as_ref()
            .or_else(|| task.creation_intent.as_ref().map(|i| &i.project_path))
            .filter(|p| p.join("state.json").exists())
        {
            safe_path(&h.root, path).map_err(|e| e.to_string())?;
            let read = |name: &str| {
                let file = path.join(name);
                if safe_path(&h.root, &file).is_err() {
                    return Some(json!({"e2eReadError":"redirected state path"}));
                }
                if file.metadata().is_ok_and(|m| m.len() > 8 * 1024 * 1024) {
                    return Some(json!({"e2eReadError":"state exceeds test budget"}));
                }
                std::fs::read(file)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            };
            projects.push(json!({"taskId":task.task_id,"path":path,"state":read("state.json"),"metadata":read("project.json")}));
        }
    }
    Ok(
        json!({"scenario":h.scenario.name,"root":h.root,"inputs":h.scenario.inputs.iter().map(|i|h.root.join("fixtures").join(&i.name)).collect::<Vec<_>>(),
            "brushChangeIdentityAvailable":brush_change_identity_available(&h.root),
            "calls":*h.calls.lock().unwrap(),"pending":*h.pending.lock().unwrap(),"tasks":tasks,"projects":projects,"lifecycle":lifecycle::snapshot(h)}),
    )
}
#[tauri::command]
pub fn e2e_release(
    gate: String,
    task_id: uuid::Uuid,
    run_id: uuid::Uuid,
) -> std::result::Result<(), String> {
    let h = host().map_err(|e| e.to_string())?;
    if !h
        .scenario
        .faults
        .iter()
        .any(|f| f.gate.as_ref() == Some(&gate))
    {
        return Err("Unknown execution gate".into());
    }
    if !h.pending.lock().unwrap().contains(&gate)
        || !h.calls.lock().unwrap().iter().any(|call| {
            call.outcome == "running"
                && call.scope.task_id == Some(task_id)
                && call.scope.run_id == Some(run_id)
                && h.scenario.faults.iter().any(|fault| {
                    fault.gate.as_ref() == Some(&gate)
                        && fault.operation == format!("{}:{}", call.engine, call.operation)
                })
        })
    {
        return Err("Stale or foreign execution gate".into());
    }
    h.released.lock().unwrap().insert(gate);
    h.changed.notify_waiters();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_scenario_fields_are_rejected() {
        assert!(serde_json::from_value::<Scenario>(
            json!({"name":"x","inputs":[],"allowedOperations":[],"recipe":{}})
        )
        .is_err());
    }
    #[test]
    fn test_paths_cannot_escape() {
        let root = std::env::temp_dir().join("e2e-path-test");
        assert!(safe_path(&root, &root.join("../outside")).is_err());
        assert!(safe_path(&root, &root.join("frames/a.png")).is_ok());
    }
}
