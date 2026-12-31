mod preview;
mod scan;

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::{
    error::{Result, SplatError},
    pipeline::{
        estimate::{RuntimeInputKind, RuntimeSample},
        PipelineStage,
    },
    project::{
        manager::{atomic_write_json, read_durable_json_bytes, read_durable_json_bytes_sync},
        steps, PipelineStateFile, ProjectMetadata, ProjectStatus, PROJECT_APP_ID,
    },
    reconstruction::ply::inspect_gaussian_ply,
};

static PROJECT_INDEX_LOCK: Mutex<()> = Mutex::const_new(());
static SETTINGS_LOCK: Mutex<()> = Mutex::const_new(());

/// Hold only while re-reading and replacing the final project view. Resolve
/// the registered path before taking this lock to avoid a nested index read.
pub(crate) async fn lock_project_updates() -> tokio::sync::MutexGuard<'static, ()> {
    PROJECT_INDEX_LOCK.lock().await
}

pub async fn runtime_samples() -> Vec<RuntimeSample> {
    let Ok(index) = load_index().await else {
        return Vec::new();
    };
    let mut samples = Vec::new();
    for item in index.projects.into_iter().rev() {
        let Ok(metadata_bytes) = read_durable_json_bytes(item.path.join("project.json")).await
        else {
            continue;
        };
        let Ok(metadata) = serde_json::from_slice::<ProjectMetadata>(&metadata_bytes) else {
            continue;
        };
        let Some(duration_ms) = metadata
            .duration_ms
            .filter(|_| metadata.status == ProjectStatus::Completed)
        else {
            continue;
        };
        let state_bytes = read_durable_json_bytes(item.path.join("state.json"))
            .await
            .ok();
        let state = state_bytes
            .as_deref()
            .and_then(|bytes| serde_json::from_slice::<PipelineStateFile>(bytes).ok());
        let brush = state
            .as_ref()
            .and_then(|state| state.brush_training.resolved);
        let Some(extracted_frames) = runtime_sample_frame_count(
            state_bytes.as_deref(),
            metadata.output.as_ref().map(|output| output.input_images),
        ) else {
            continue;
        };
        samples.push(RuntimeSample {
            quality: metadata.quality,
            input_kind: match metadata.input_type {
                crate::project::ProjectInputType::Video => RuntimeInputKind::Video,
                crate::project::ProjectInputType::Images => RuntimeInputKind::Images,
            },
            source_long_edge: state
                .as_ref()
                .and_then(|state| {
                    state
                        .video
                        .as_ref()
                        .map(|video| video.width.max(video.height))
                        .or_else(|| {
                            state
                                .image_sequence
                                .as_ref()
                                .map(|images| images.width.max(images.height))
                        })
                })
                .unwrap_or(1),
            working_long_edge: state
                .as_ref()
                .and_then(|state| state.resolution_plan)
                .map(|plan| plan.working_long_edge()),
            resolution_policy_version: state
                .as_ref()
                .and_then(|state| state.resolution_policy_version),
            extracted_frames,
            duration_ms,
            brush,
        });
        if samples.len() == 20 {
            break;
        }
    }
    samples
}

fn runtime_sample_frame_count(
    state_bytes: Option<&[u8]>,
    output_frames: Option<u64>,
) -> Option<u64> {
    state_bytes
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(bytes).ok())
        .and_then(|state| {
            state
                .pointer("/frames/extractedFrames")
                .and_then(|value| value.as_u64())
        })
        .or(output_frames)
        .filter(|count| *count > 0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HardwareSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_gpu: Option<crate::engines::gpu_selection::GpuSelection>,
    #[serde(default = "default_ask_on_multiple_gpus")]
    pub ask_on_multiple_gpus: bool,
}

const fn default_ask_on_multiple_gpus() -> bool {
    true
}

impl Default for HardwareSettings {
    fn default() -> Self {
        Self {
            default_gpu: None,
            ask_on_multiple_gpus: true,
        }
    }
}

pub async fn hardware_settings_for_inventory(
    inventory: &crate::engines::gpu_selection::GpuInventory,
) -> Result<HardwareSettings> {
    let _guard = SETTINGS_LOCK.lock().await;
    let mut settings = load_settings().await?;
    let normalized_default = settings
        .hardware
        .default_gpu
        .as_ref()
        .and_then(|selection| inventory.find(selection))
        .map(|device| device.selection());
    if normalized_default.is_none() {
        // A partial/temporary inventory must never rewrite the user's default.
        settings.hardware.ask_on_multiple_gpus = true;
    } else if settings.hardware.default_gpu != normalized_default {
        settings.hardware.default_gpu = normalized_default;
    }
    Ok(settings.hardware)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    #[serde(default)]
    pub mcp: crate::mcp::McpSettings,
    pub schema_version: u32,
    pub projects_root: PathBuf,
    #[serde(default = "default_planner_enabled")]
    pub planner_enabled: bool,
    #[serde(default)]
    pub hardware: HardwareSettings,
}

const fn default_planner_enabled() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexedProject {
    id: Uuid,
    path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProjectIndex {
    schema_version: u32,
    projects: Vec<IndexedProject>,
}

impl ProjectIndex {
    fn check_version(&self) -> Result<()> {
        if self.schema_version != 1 {
            return Err(SplatError::Process("不支持此版本的项目索引".into()));
        }
        Ok(())
    }

    fn registered(&self, id: Uuid) -> Result<&IndexedProject> {
        let mut entries = self.projects.iter().filter(|entry| entry.id == id);
        let item = entries.next().ok_or(SplatError::ProjectNotFound)?;
        if entries.next().is_some()
            || self
                .projects
                .iter()
                .any(|other| other.id != id && other.path == item.path)
        {
            return Err(SplatError::Process("项目 ID 或目录存在重复登记".into()));
        }
        Ok(item)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSummary {
    pub id: Uuid,
    pub workspace_task_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopted_artifact_id: Option<Uuid>,
    pub task_kind: &'static str,
    pub name: String,
    pub status: ProjectStatus,
    pub project_path: PathBuf,
    pub final_ply: Option<PathBuf>,
    pub file_size: Option<u64>,
    pub splat_count: Option<u64>,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    pub duration_ms: Option<u64>,
    pub quality: Option<crate::presets::Quality>,
    pub source_name: String,
    pub model_format: Option<crate::project::ImportedGaussianFormat>,
    pub source_available: Option<bool>,
    pub reshoot_eligible: Option<bool>,
    pub reshoot_reason: Option<String>,
    pub registered_ratio: Option<f64>,
    pub points_3d: Option<u64>,
    pub failure_message: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectOverview {
    pub projects_root: PathBuf,
    pub planner_enabled: bool,
    pub projects: Vec<ProjectSummary>,
    /// Last seen on an inaccessible volume. Never feed these to task recovery.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pending_projects: Vec<ProjectSummary>,
}

struct CompletionSnapshot {
    creation_ready: bool,
    inputs_reshoot_eligible: Option<bool>,
    path: Option<PathBuf>,
    info: Option<crate::reconstruction::ply::PlyInfo>,
    marked_complete: bool,
}

/// The large per-frame and per-camera checkpoint arrays are irrelevant after
/// validation. Keep just the three facts needed by the catalog, in memory.
#[derive(Clone, Copy, Default)]
struct CheckpointFacts {
    completed: bool,
    creation_pending: bool,
    inputs_reshoot_eligible: Option<bool>,
}

impl CheckpointFacts {
    fn parse(bytes: &[u8]) -> Self {
        let Ok(state) = serde_json::from_slice::<PipelineStateFile>(bytes) else {
            return Self::default();
        };
        Self {
            completed: state.stage == PipelineStage::Completed,
            creation_pending: state.creation.is_some_and(|creation| !creation.ready),
            inputs_reshoot_eligible: state.inputs.map(|inputs| inputs.reshoot_eligible),
        }
    }

    fn for_overview(bytes: &[u8]) -> Self {
        use sha2::{Digest, Sha256};
        use std::{
            collections::HashMap,
            sync::{LazyLock, Mutex},
        };

        // Timestamps and size alone miss same-size replacements. Match the
        // exact checkpoint contents, never a persisted summary or a PLY.
        if bytes.len() < 8192 {
            return Self::parse(bytes);
        }
        static PARSED: LazyLock<Mutex<HashMap<[u8; 32], CheckpointFacts>>> =
            LazyLock::new(|| Mutex::new(HashMap::new()));
        let key: [u8; 32] = Sha256::digest(bytes).into();
        let locked = || PARSED.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(facts) = locked().get(&key).copied() {
            return facts;
        }
        let facts = Self::parse(bytes);
        let mut entries = locked();
        if entries.len() >= 4096 {
            entries.clear();
        }
        entries.insert(key, facts);
        facts
    }
}

fn imported_source_matches(metadata: &ProjectMetadata) -> bool {
    let Some(imported) = &metadata.imported else {
        return true;
    };
    let Ok(file) = imported.source_model_path.metadata() else {
        return false;
    };
    if imported.canonical_model_path.is_some() {
        return true;
    }
    let modified_ms = file
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|value| value.as_millis() as u64);
    file.len() == imported.source_fingerprint.file_size
        && modified_ms == imported.source_fingerprint.modified_ms
}

fn completion_snapshot(
    root: &Path,
    metadata: &ProjectMetadata,
    state: CheckpointFacts,
) -> CompletionSnapshot {
    let path = project_model_path(root, metadata)
        .filter(|path| path.is_file())
        .filter(|_| match metadata.imported.as_ref() {
            Some(imported) if imported.canonical_model_path.is_none() => {
                imported_source_matches(metadata)
            }
            _ => true,
        });
    // A selected version supersedes the generation checkpoint too.
    let creation_ready = !state.creation_pending;
    let marked_complete = if metadata.steps.is_some() {
        metadata.adopted_model().is_some()
    } else {
        metadata.status == ProjectStatus::Completed || state.completed
    };
    let info = path.as_deref().filter(|_| creation_ready).and_then(|path| {
        inspect_gaussian_ply(path).ok().filter(|info| {
            metadata
                .adopted_model()
                .is_none_or(|model| model.matches_summary(path, info))
        })
    });
    CompletionSnapshot {
        creation_ready,
        inputs_reshoot_eligible: state.inputs_reshoot_eligible,
        path,
        info,
        marked_complete,
    }
}

pub fn project_model_path(root: &Path, metadata: &ProjectMetadata) -> Option<PathBuf> {
    if metadata.steps.is_some() {
        let model = metadata.adopted_model()?;
        steps::validate_owner(root, metadata).ok()?;
        let path = model.path(root).ok()?;
        return path.is_file().then_some(path);
    }
    if let Some(imported) = &metadata.imported {
        return imported
            .canonical_model_path
            .as_ref()
            .map(|path| root.join(path))
            .or_else(|| Some(imported.source_model_path.clone()));
    }
    let direct = root.join("final.ply");
    let legacy = root.join("output").join("final.ply");
    direct
        .is_file()
        .then_some(direct)
        .or_else(|| legacy.is_file().then_some(legacy))
}

pub(crate) async fn project_is_durably_completed(root: &Path, metadata: &ProjectMetadata) -> bool {
    use crate::pipeline::publication::{self, CommittedPublicationStatus};
    if metadata.steps.is_some() {
        let Some(model) = metadata.adopted_model() else {
            return false;
        };
        return steps::validate_owner(root, metadata).is_ok()
            && model
                .verify(root, &tokio_util::sync::CancellationToken::new())
                .await
                .unwrap_or(false);
    }
    let transaction = root.join("work").join(publication::TRANSACTION_FILE_NAME);
    match publication::load_transaction(root, &transaction).await {
        Ok(Some(transaction)) => {
            return matches!(
                publication::committed_transaction_status(root, transaction).await,
                Ok(CommittedPublicationStatus::Available(_))
            );
        }
        Ok(None) => {}
        Err(_) => return false,
    }
    let root = root.to_owned();
    let metadata = metadata.clone();
    tokio::task::spawn_blocking(move || {
        let state = read_durable_json_bytes_sync(root.join("state.json"))
            .map(|bytes| CheckpointFacts::parse(&bytes))
            .unwrap_or_default();
        let snapshot = completion_snapshot(&root, &metadata, state);
        snapshot.marked_complete && snapshot.info.is_some()
    })
    .await
    .unwrap_or(false)
}

// The ignored, single-process native generation test also runs blocking
// workers. Keep their catalog reads in the same empty private catalog.
#[cfg(all(test, windows))]
pub(crate) static INSV_TEST_APP_DATA: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

pub(crate) fn app_data_root() -> Result<PathBuf> {
    #[cfg(ooosplat_native_qa)]
    return Ok(crate::native_qa::data());
    #[cfg(all(test, windows))]
    if let Some(root) = INSV_TEST_APP_DATA.get() {
        return Ok(root.clone());
    }
    #[cfg(all(feature = "e2e", not(test)))]
    return crate::testing::data_root();
    #[cfg(all(not(ooosplat_native_qa), any(not(feature = "e2e"), test)))]
    dirs::data_local_dir()
        .map(|v| v.join("SplatStudio"))
        .ok_or_else(|| SplatError::Process("无法定位本机应用数据目录".into()))
}
fn settings_path() -> Result<PathBuf> {
    Ok(app_data_root()?.join("settings.json"))
}
pub(super) fn index_path() -> Result<PathBuf> {
    Ok(app_data_root()?.join("project-index.json"))
}
pub fn default_projects_root() -> Result<PathBuf> {
    #[cfg(ooosplat_native_qa)]
    return Ok(crate::native_qa::data().join("projects"));
    #[cfg(all(feature = "e2e", not(test)))]
    return crate::testing::data_root().map(|root| root.join("projects"));
    #[cfg(all(not(ooosplat_native_qa), any(not(feature = "e2e"), test)))]
    dirs::document_dir()
        .or_else(|| dirs::home_dir().map(|home| home.join("Documents")))
        .or_else(|| dirs::data_local_dir().map(|data| data.join("Documents")))
        .map(|v| v.join("SplatStudio").join("Projects"))
        .ok_or_else(|| SplatError::Process("无法定位 Documents 目录".into()))
}

pub async fn load_settings() -> Result<AppSettings> {
    let path = settings_path()?;
    steps::authorize_e2e(&path)?;
    if path.is_file() {
        if let Ok(bytes) = tokio::fs::read(&path).await {
            if let Ok(value) = serde_json::from_slice(&bytes) {
                return Ok(value);
            }
        }
    }
    Ok(AppSettings {
        mcp: Default::default(),
        schema_version: 2,
        projects_root: default_projects_root()?,
        planner_enabled: true,
        hardware: HardwareSettings::default(),
    })
}

async fn save_settings_unlocked(settings: &AppSettings) -> Result<()> {
    let path = settings_path()?;
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    atomic_write_json(&path, settings).await
}

/// 记住项目根目录。
pub async fn save_projects_root(root: PathBuf) -> Result<AppSettings> {
    steps::authorize_e2e(&root)?;
    crate::project::ProjectManager::validate_root(&root).await?;
    let _guard = SETTINGS_LOCK.lock().await;
    let mut settings = load_settings().await?;
    settings.projects_root = root;
    save_settings_unlocked(&settings).await?;
    Ok(settings)
}

pub async fn save_planner_enabled(enabled: bool) -> Result<AppSettings> {
    let _guard = SETTINGS_LOCK.lock().await;
    let mut settings = load_settings().await?;
    settings.schema_version = settings.schema_version.max(2);
    settings.planner_enabled = enabled;
    save_settings_unlocked(&settings).await?;
    Ok(settings)
}

pub async fn save_hardware_settings(hardware: HardwareSettings) -> Result<AppSettings> {
    let _guard = SETTINGS_LOCK.lock().await;
    let mut settings = load_settings().await?;
    settings.hardware = hardware;
    save_settings_unlocked(&settings).await?;
    Ok(settings)
}

pub async fn save_mcp_settings(mcp: crate::mcp::McpSettings) -> Result<AppSettings> {
    let _guard = SETTINGS_LOCK.lock().await;
    let mut settings = load_settings().await?;
    settings.mcp = mcp;
    save_settings_unlocked(&settings).await?;
    Ok(settings)
}

fn empty_index() -> ProjectIndex {
    ProjectIndex {
        schema_version: 1,
        projects: Vec::new(),
    }
}

async fn read_index_strict(path: &Path) -> Result<ProjectIndex> {
    steps::authorize_e2e(path)?;
    match read_durable_json_bytes(path).await {
        Ok(bytes) => {
            let index: ProjectIndex = serde_json::from_slice(&bytes)?;
            index.check_version()?;
            Ok(index)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(empty_index()),
        Err(e) => Err(e.into()),
    }
}

async fn load_index_from(path: &Path) -> Result<ProjectIndex> {
    Ok(read_index_strict(path)
        .await
        .unwrap_or_else(|_| empty_index()))
}

async fn load_index() -> Result<ProjectIndex> {
    let _guard = PROJECT_INDEX_LOCK.lock().await;
    load_index_from(&index_path()?).await
}

async fn save_index_to(path: &Path, index: &ProjectIndex) -> Result<()> {
    steps::authorize_e2e(path)?;
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    atomic_write_json(path, index).await
}

async fn register_project_at(index_path: &Path, id: Uuid, path: &Path) -> Result<()> {
    let _guard = PROJECT_INDEX_LOCK.lock().await;
    // Only discovery can repair a damaged registry, after preserving it.
    let mut index = read_index_strict(index_path).await?;
    index
        .projects
        .retain(|item| item.id != id && item.path != path);
    index.projects.push(IndexedProject {
        id,
        path: path.to_path_buf(),
    });
    save_index_to(index_path, &index).await
}

pub async fn register_project(id: Uuid, path: &Path) -> Result<()> {
    register_project_at(&index_path()?, id, path).await
}

/// Reserve the ID, directory and index entry together. Unlike registration
/// of a recovered pipeline task this must never rebind an existing ID.
pub(super) async fn register_new_step_project(
    index_path: &Path,
    metadata: &ProjectMetadata,
) -> Result<()> {
    let _guard = PROJECT_INDEX_LOCK.lock().await;
    let root = &metadata.project_path;
    steps::validate_owner(root, metadata)?;
    let mut index = read_index_strict(index_path).await?;
    if index
        .projects
        .iter()
        .any(|entry| entry.id == metadata.id || entry.path == *root)
    {
        return Err(SplatError::Process("项目 ID 或目录已登记".into()));
    }
    tokio::fs::create_dir(root).await?;
    let path = root.join("project.json");
    if let Err(error) = atomic_write_json(&path, metadata).await {
        let _ = tokio::fs::remove_dir(root).await;
        return Err(error);
    }
    index.projects.push(IndexedProject {
        id: metadata.id,
        path: root.clone(),
    });
    if let Err(error) = save_index_to(index_path, &index).await {
        let _ = tokio::fs::remove_file(path).await;
        let _ = tokio::fs::remove_dir(root).await;
        return Err(error);
    }
    Ok(())
}

/// The large copy happens without this lock. A deletion, rebind or edit in
/// the meantime must not be overwritten when the new version becomes visible.
pub(super) async fn commit_step_selection(
    index_path: &Path,
    metadata: &ProjectMetadata,
    previous: &[u8],
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<()> {
    let _guard = PROJECT_INDEX_LOCK.lock().await;
    let root = &metadata.project_path;
    steps::validate_owner(root, metadata)?;
    let index = read_index_strict(index_path).await?;
    let path = root.join("project.json");
    let selection = metadata
        .adopted_model()
        .ok_or_else(|| SplatError::Process("没有要采用的模型".into()))?;
    if index.registered(metadata.id)?.path != *root
        || read_durable_json_bytes(&path).await? != previous
        || !selection.ready_to_publish(root)?
    {
        return Err(SplatError::Process("项目已变更，请刷新后重新采用".into()));
    }
    if cancel.is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    super::manager::atomic_write_selection(&path, metadata, cancel).await
}

pub async fn validate_registered_final_ply(source: &Path) -> Result<PathBuf> {
    validate_registered_final_ply_from(&index_path()?, source).await
}

async fn validate_registered_final_ply_from(index_path: &Path, source: &Path) -> Result<PathBuf> {
    registered_export_source_from(index_path, source)
        .await
        .map(|(_, path)| path)
}

/// The compatibility copy command receives a path. Bind it to the catalog
/// owner in the same pass that validates it is the currently published model.
pub(crate) async fn registered_export_source(source: &Path) -> Result<(Uuid, PathBuf)> {
    registered_export_source_from(&index_path()?, source).await
}

async fn registered_export_source_from(
    index_path: &Path,
    source: &Path,
) -> Result<(Uuid, PathBuf)> {
    steps::authorize_e2e(source)?;
    let source = std::fs::canonicalize(source)?;
    if source.file_name().and_then(|value| value.to_str()) != Some("final.ply") {
        return Err(SplatError::InvalidPath(source));
    }
    let index = {
        let _guard = PROJECT_INDEX_LOCK.lock().await;
        read_index_strict(index_path).await?
    };
    for item in &index.projects {
        if steps::authorize_e2e(&item.path).is_err() {
            continue;
        }
        let root = match std::fs::canonicalize(&item.path) {
            Ok(path) => path,
            Err(_) => continue,
        };
        if !source.starts_with(&root) {
            continue;
        }
        index.registered(item.id)?;
        let Ok(metadata) = read_project_metadata_at(&item.path, item.id).await else {
            continue;
        };
        if project_model_path(&item.path, &metadata)
            .and_then(|path| path.canonicalize().ok())
            .is_some_and(|path| path == source)
            && project_is_durably_completed(&item.path, &metadata).await
        {
            return Ok((item.id, source));
        }
    }
    Err(SplatError::InvalidPath(source))
}

pub(crate) async fn load_registered_project_from(
    index_path: &Path,
    id: Uuid,
) -> Result<(PathBuf, ProjectMetadata)> {
    let _guard = PROJECT_INDEX_LOCK.lock().await;
    let index = read_index_strict(index_path).await?;
    let item = index.registered(id)?;
    let metadata = read_project_metadata_at(&item.path, id).await?;
    Ok((item.path.clone(), metadata))
}

/// Resolve a requested project before reading metadata, so continuation errors
/// can retain their project identity even when project.json cannot be read.
pub(crate) async fn registered_project_path(id: Uuid) -> Result<PathBuf> {
    registered_project_path_from(&index_path()?, id).await
}

pub(crate) async fn registered_project_path_from(index_path: &Path, id: Uuid) -> Result<PathBuf> {
    let _guard = PROJECT_INDEX_LOCK.lock().await;
    // Unlike background catalog scans, an explicit continuation must surface a
    // broken/unreadable index instead of treating it as an empty registry.
    let index = read_index_strict(index_path).await?;
    let item = index.registered(id)?;
    steps::authorize_e2e(&item.path)?;
    Ok(item.path.clone())
}

/// Identical metadata/ownership validation for already-bound tasks and catalog
/// continuations. Callers attach preparation diagnostics around this read.
pub(crate) async fn read_project_metadata_at(path: &Path, id: Uuid) -> Result<ProjectMetadata> {
    steps::authorize_e2e(&path.join("project.json"))?;
    let bytes = read_durable_json_bytes(path.join("project.json")).await?;
    let mut metadata: ProjectMetadata = serde_json::from_slice(&bytes)?;
    if !has_project_ownership(&metadata, path, id) {
        return Err(SplatError::Process(
            "项目身份校验失败，拒绝访问预览文件".into(),
        ));
    }
    metadata.apply_step_selection(path);
    Ok(metadata)
}

pub async fn load_registered_project(id: Uuid) -> Result<(PathBuf, ProjectMetadata)> {
    load_registered_project_from(&index_path()?, id).await
}

async fn load_registered_project_summary_from(
    index_path: &Path,
    id: Uuid,
) -> Result<(PathBuf, ProjectMetadata, ProjectSummary)> {
    let (project_root, metadata) = load_registered_project_from(index_path, id).await?;
    let summary = summarize_project_metadata(&project_root, metadata.clone()).await?;
    Ok((project_root, metadata, summary))
}

pub async fn load_registered_project_summary(
    id: Uuid,
) -> Result<(PathBuf, ProjectMetadata, ProjectSummary)> {
    load_registered_project_summary_from(&index_path()?, id).await
}

pub async fn registered_final_ply_for_project(
    id: Uuid,
) -> Result<(PathBuf, PathBuf, ProjectMetadata)> {
    registered_final_ply_from(&index_path()?, id).await
}

async fn registered_final_ply_from(
    index_path: &Path,
    id: Uuid,
) -> Result<(PathBuf, PathBuf, ProjectMetadata)> {
    let (root, metadata) = load_registered_project_from(index_path, id).await?;
    if metadata.adopted_model().is_some() {
        steps::validate_model_access(&root, metadata.editing)?;
    }
    if !project_is_durably_completed(&root, &metadata).await {
        return Err(SplatError::Process("只有已完成的项目可以预览".into()));
    }
    if metadata.imported.is_none()
        && metadata.adopted_model().is_none()
        && metadata.model != "final.ply"
    {
        return Err(SplatError::Process("项目模型路径无效".into()));
    }
    let path = project_model_path(&root, &metadata)
        .filter(|path| path.is_file())
        .ok_or_else(|| {
            if metadata.imported.is_some() {
                SplatError::Process("外部 Gaussian 源文件不可用，请重新定位后再试".into())
            } else {
                SplatError::Process("项目缺少 final.ply".into())
            }
        })?;
    if let Some(imported) = &metadata.imported {
        if imported.canonical_model_path.is_none() {
            let file = path.metadata()?;
            let modified_ms = file
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|value| value.as_millis() as u64);
            if file.len() != imported.source_fingerprint.file_size
                || modified_ms != imported.source_fingerprint.modified_ms
            {
                return Err(SplatError::Process(
                    "外部 Gaussian 文件已发生变化。为避免把旧编辑应用到不同的 Gaussian 顺序，请重新定位原文件或作为新项目导入。".into(),
                ));
            }
        }
    }
    Ok((root, std::fs::canonicalize(path)?, metadata))
}

pub fn geometry_publication(
    root: &Path,
) -> Result<Option<crate::reconstruction::splat_transform::geometry_culling::GeometryPublication>> {
    geometry_for_edits(root, None)
}

fn geometry_for_edits(
    root: &Path,
    editing: Option<crate::project::GaussianEditing>,
) -> Result<Option<crate::reconstruction::splat_transform::geometry_culling::GeometryPublication>> {
    // Geometry votes are indexed by the old publication's raw point order,
    // even when the adopted model happens to have the very same point count.
    match crate::project::manager::read_durable_json_bytes_sync(root.join("project.json")) {
        Ok(bytes) => {
            let metadata: ProjectMetadata = serde_json::from_slice(&bytes)?;
            if metadata.steps.is_some() {
                if editing.is_some_and(|state| state != metadata.editing) {
                    return Err(SplatError::Process(
                        "模型或编辑已更改，请重新加载后再导出".into(),
                    ));
                }
                return Ok(None);
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let path = root
        .join("work")
        .join(crate::pipeline::publication::TRANSACTION_FILE_NAME);
    let bytes = match crate::project::manager::read_durable_json_bytes_sync(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let transaction: crate::pipeline::publication::PublicationTransaction =
        serde_json::from_slice(&bytes)?;
    if let Some(geometry) = &transaction.identity.geometry {
        if transaction.version != crate::pipeline::publication::PUBLICATION_VERSION
            || geometry.filtered_sha256 != transaction.candidate_sha256
        {
            return Err(SplatError::Process(
                "Geometry publication identity mismatch".into(),
            ));
        }
    }
    if transaction.identity.geometry.is_some()
        && !matches!(
            transaction.phase,
            crate::pipeline::publication::PublicationPhase::Committed
                | crate::pipeline::publication::PublicationPhase::ProjectViewsReconciled
                | crate::pipeline::publication::PublicationPhase::Reconciled
        )
    {
        return Err(SplatError::Process(
            "Geometry result is not committed".into(),
        ));
    }
    Ok(transaction.identity.geometry)
}

/// Published final.ply remains immutable. Geometry models have a different,
/// explicitly verified editable index domain; all edit/export callers use it.
pub async fn registered_editable_ply_for_project(
    id: Uuid,
) -> Result<(PathBuf, PathBuf, ProjectMetadata)> {
    registered_editable_ply_from(&index_path()?, id).await
}

async fn registered_editable_ply_from(
    index_path: &Path,
    id: Uuid,
) -> Result<(PathBuf, PathBuf, ProjectMetadata)> {
    let (root, final_ply, metadata) = registered_final_ply_from(index_path, id).await?;
    let path = if let Some(geometry) = geometry_publication(&root)? {
        let root = root.clone();
        tokio::task::spawn_blocking(move || {
            geometry
                .verify(&root, &tokio_util::sync::CancellationToken::new())
                .map(|(raw, _)| raw)
        })
        .await
        .map_err(|e| SplatError::Process(e.to_string()))??
    } else {
        final_ply
    };
    Ok((root, path, metadata))
}

pub fn culling_threshold(root: &Path, requested: Option<u32>) -> Result<Option<u32>> {
    match geometry_publication(root)? {
        Some(g) => {
            let value = requested.unwrap_or(g.default_threshold);
            if !g.allows_edit_threshold(value) {
                return Err(SplatError::Process(
                    "Invalid geometry culling threshold".into(),
                ));
            }
            Ok(Some(value))
        }
        None if requested.is_some() => {
            Err(SplatError::Process("Missing geometry vote cache".into()))
        }
        None => Ok(None),
    }
}

pub fn effective_edit_mask(
    root: &Path,
    editing: crate::project::GaussianEditing,
) -> Result<Vec<u8>> {
    let geometry = geometry_for_edits(root, Some(editing))?;
    let mut mask = crate::reconstruction::edit_mask::read_mask(root, editing)?;
    if let Some(g) = geometry {
        let automatic = g.mask(
            root,
            editing.culling_threshold.unwrap_or(g.default_threshold),
            &tokio_util::sync::CancellationToken::new(),
        )?;
        if automatic.len() != mask.len() {
            return Err(SplatError::Process("Geometry edit index mismatch".into()));
        }
        for (a, b) in mask.iter_mut().zip(automatic) {
            *a |= b;
        }
    } else if editing.culling_threshold.is_some() {
        return Err(SplatError::Process(
            "Geometry edit index unavailable".into(),
        ));
    }
    Ok(mask)
}

#[cfg(test)]
async fn rebuild_index_at(index_path: &Path, roots: &[PathBuf]) -> Result<Vec<ProjectSummary>> {
    Ok(scan::rebuild_index_at(index_path, roots).await?.projects)
}

fn sort_summaries(summaries: &mut [ProjectSummary]) {
    summaries.sort_by_key(|project| {
        std::cmp::Reverse(project.completed_at.unwrap_or(project.created_at))
    });
}

/// CLI listing is observational. Do not discover unregistered directories,
/// create an index or prune offline projects as a side effect of a query.
pub(crate) async fn list_registered_projects() -> Result<Vec<ProjectSummary>> {
    list_registered_projects_from(&index_path()?).await
}

async fn list_registered_projects_from(index_path: &Path) -> Result<Vec<ProjectSummary>> {
    let index = {
        let _guard = PROJECT_INDEX_LOCK.lock().await;
        read_index_strict(index_path).await?
    };
    let mut summaries = Vec::new();
    let mut ids = HashSet::new();
    for entry in index.projects {
        let Ok(metadata) = read_project_metadata_at(&entry.path, entry.id).await else {
            continue;
        };
        if let Ok(summary) = summarize_project_metadata(&entry.path, metadata).await {
            if ids.insert(summary.id) {
                summaries.push(summary);
            }
        }
    }
    sort_summaries(&mut summaries);
    Ok(summaries)
}

fn project_roots(settings: &AppSettings) -> Result<Vec<PathBuf>> {
    let default_root = default_projects_root()?;
    let mut roots = vec![default_root.clone()];
    if settings.projects_root != default_root {
        roots.push(settings.projects_root.clone());
    }
    Ok(roots)
}

/// A read-only first page. Only get_overview may supply projects for recovery.
pub(crate) async fn startup_preview(selected: Option<Uuid>) -> Result<Vec<ProjectSummary>> {
    preview::startup_at(&index_path()?, selected, async {
        project_roots(&load_settings().await?)
    })
    .await
}

pub async fn get_overview() -> Result<ProjectOverview> {
    let settings = load_settings().await?;
    let view = scan::rebuild_index_at(&index_path()?, &project_roots(&settings)?).await?;
    Ok(ProjectOverview {
        projects_root: settings.projects_root,
        planner_enabled: settings.planner_enabled,
        projects: view.projects,
        pending_projects: view.pending_projects,
    })
}

#[cfg(test)]
async fn summarize_project(project: &Path) -> Result<ProjectSummary> {
    steps::authorize_e2e(&project.join("project.json"))?;
    let bytes = read_durable_json_bytes(project.join("project.json")).await?;
    let metadata: ProjectMetadata = serde_json::from_slice(&bytes)?;
    if !has_project_ownership(&metadata, project, metadata.id) {
        return Err(SplatError::Process("项目目录所有权校验失败".into()));
    }
    summarize_project_metadata(project, metadata).await
}

pub(crate) async fn summarize_project_metadata(
    project: &Path,
    metadata: ProjectMetadata,
) -> Result<ProjectSummary> {
    let project = project.to_owned();
    tokio::task::spawn_blocking(move || verified_summary(&project, metadata))
        .await
        .map_err(|error| SplatError::Process(error.to_string()))?
}

fn verified_summary(project: &Path, mut metadata: ProjectMetadata) -> Result<ProjectSummary> {
    metadata.apply_step_selection(project);
    // A genuine missing optional file otherwise costs 300 ms of Windows
    // replacement retries. Continue to read existing checkpoints durably.
    let state = if metadata.steps.is_none() {
        let state_path = project.join("state.json");
        steps::authorize_e2e(&state_path)?;
        match state_path.metadata() {
            Ok(meta) if meta.is_file() => {
                CheckpointFacts::for_overview(&read_durable_json_bytes_sync(state_path)?)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                CheckpointFacts::default()
            }
            Err(error) => return Err(error.into()),
            _ => return Err(SplatError::InvalidPath(state_path)),
        }
    } else {
        CheckpointFacts::default()
    };
    let completion = completion_snapshot(project, &metadata, state);
    if !completion.creation_ready {
        return Err(SplatError::Process("Project creation is not ready".into()));
    }
    let adopted_artifact_id = metadata.adopted_artifact_id();
    let final_ply = completion.path.filter(|_| completion.info.is_some());
    let imported_project = metadata.imported.is_some();
    let completion_inconsistent =
        completion.marked_complete && completion.info.is_none() && !imported_project;
    if completion.marked_complete && completion.info.is_some() {
        metadata.status = ProjectStatus::Completed;
    } else if completion_inconsistent {
        metadata.status = ProjectStatus::Interrupted;
    } else if imported_project {
        metadata.status = ProjectStatus::Completed;
    }
    let info = completion.info;
    let completed_at = metadata.completed_at.or_else(|| {
        final_ply
            .as_ref()
            .and_then(|p| p.metadata().ok()?.modified().ok())
            .map(DateTime::<Utc>::from)
    });
    let source_available = metadata
        .imported
        .as_ref()
        .map(|_| imported_source_matches(&metadata));
    let reshoot_eligible = if metadata.steps.is_some() {
        Some(false)
    } else {
        completion.inputs_reshoot_eligible.or_else(|| {
            metadata.imported.as_ref().map(|value| {
                value
                    .colmap
                    .as_ref()
                    .is_some_and(|colmap| colmap.reshoot_eligible)
            })
        })
    };
    let reshoot_reason = metadata
        .imported
        .as_ref()
        .and_then(|value| value.colmap.as_ref())
        .and_then(|colmap| colmap.reshoot_reason.clone());
    if completion_inconsistent {
        metadata.failure_message = Some(if adopted_artifact_id.is_some() {
            "已采用的模型不可用，请重新采用训练成果".into()
        } else {
            "完成记录与 final.ply 不一致，可以继续任务以修复结果".into()
        });
    }
    let mut summary = metadata_summary(project, metadata);
    summary.completed_at = completed_at;
    summary.final_ply = final_ply;
    summary.source_available = source_available;
    summary.reshoot_eligible = reshoot_eligible;
    summary.reshoot_reason = reshoot_reason;
    if let Some(info) = info {
        summary.file_size = Some(info.file_size);
        summary.splat_count = Some(info.splat_count);
    }
    Ok(summary)
}

/// No filesystem access or inference of model availability from metadata.
fn metadata_summary(project: &Path, metadata: ProjectMetadata) -> ProjectSummary {
    let standalone = metadata.is_steps_project();
    let imported_project = metadata.imported.is_some();
    let source_name = metadata
        .source_path
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or(if standalone { "" } else { "视频" })
        .to_string();
    let output = metadata.output.as_ref();
    ProjectSummary {
        id: metadata.id,
        workspace_task_id: metadata.workspace_task_id,
        adopted_artifact_id: metadata.adopted_artifact_id(),
        task_kind: if standalone {
            "steps"
        } else if imported_project {
            "import"
        } else if metadata.reshoot.is_some() {
            "reshoot"
        } else {
            "generation"
        },
        name: if metadata.name.is_empty() {
            project
                .file_name()
                .and_then(|v| v.to_str())
                .unwrap_or("项目")
                .into()
        } else {
            metadata.name
        },
        status: metadata.status,
        project_path: project.to_path_buf(),
        final_ply: None,
        file_size: output.map(|v| v.file_size),
        splat_count: output.map(|v| v.splat_count),
        created_at: metadata.created_at,
        completed_at: metadata.completed_at,
        duration_ms: metadata.duration_ms,
        quality: (!imported_project && !standalone).then_some(metadata.quality),
        source_name,
        model_format: metadata.imported.as_ref().map(|value| value.source_format),
        source_available: None,
        reshoot_eligible: None,
        reshoot_reason: None,
        // Imported projects did not run OOOSplat reconstruction. Their optional COLMAP data is
        // provenance for reshoot compatibility, not a registration result for this task.
        registered_ratio: if imported_project || standalone {
            None
        } else {
            output.map(|value| value.registered_ratio)
        },
        points_3d: output.filter(|_| !standalone).map(|v| v.points_3d),
        failure_message: metadata.failure_message,
    }
}

pub async fn delete_project(id: Uuid) -> Result<()> {
    let _guard = PROJECT_INDEX_LOCK.lock().await;
    let index_path = index_path()?;
    let mut index = read_index_strict(&index_path).await?;
    let item = index.registered(id)?;
    if index
        .projects
        .iter()
        .any(|other| other.id != id && other.path.starts_with(&item.path))
    {
        return Err(SplatError::Process(
            "项目目录与其他登记项冲突，拒绝删除".into(),
        ));
    }
    steps::authorize_e2e(&item.path.join("project.json"))?;
    let bytes = read_durable_json_bytes(item.path.join("project.json")).await?;
    let metadata: ProjectMetadata = serde_json::from_slice(&bytes)?;
    let targets = deletion_targets(item, &metadata)?;
    tokio::task::spawn_blocking(move || trash::delete_all(targets))
        .await
        .map_err(|e| SplatError::Process(e.to_string()))?
        .map_err(|e| SplatError::Process(format!("无法移入回收站：{e}")))?;
    index.projects.retain(|item| item.id != id);
    save_index_to(&index_path, &index).await
}

fn deletion_targets(item: &IndexedProject, metadata: &ProjectMetadata) -> Result<Vec<PathBuf>> {
    if metadata.id != item.id {
        return Err(SplatError::Process("项目身份校验失败，拒绝删除".into()));
    }
    if !has_project_ownership(metadata, &item.path, item.id) {
        return Err(SplatError::Process(
            "目录没有 OOOSplat 所有权标记，拒绝删除".into(),
        ));
    }
    let mut targets = vec![item.path.clone()];
    if metadata.app_id != PROJECT_APP_ID {
        let legacy_work = app_data_root()?.join("work").join(item.id.to_string());
        if legacy_work.exists() {
            targets.push(legacy_work);
        }
    }
    Ok(targets)
}

fn has_project_ownership(metadata: &ProjectMetadata, path: &Path, id: Uuid) -> bool {
    if metadata.steps.is_some() || steps::is_step_folder(path, id) {
        return metadata.id == id && steps::validate_owner(path, metadata).is_ok();
    }
    let id_string = id.to_string();
    metadata.id == id
        && (metadata.app_id == PROJECT_APP_ID
            || path.file_name().and_then(|value| value.to_str()) == Some(id_string.as_str()))
}

#[cfg(test)]
mod step_tests;

#[cfg(test)]
mod startup_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn targeted_continuation_index_reads_are_strict_but_background_scans_stay_tolerant() {
        let root = tempfile::tempdir().unwrap();
        let index = root.path().join("index.json");
        let id = Uuid::new_v4();
        assert!(matches!(
            registered_project_path_from(&index, id).await,
            Err(SplatError::ProjectNotFound)
        ));
        std::fs::write(&index, b"{").unwrap();
        assert!(load_index_from(&index).await.unwrap().projects.is_empty());
        assert!(matches!(
            registered_project_path_from(&index, id).await,
            Err(SplatError::Json(_))
        ));
        std::fs::remove_file(&index).unwrap();
        std::fs::create_dir(&index).unwrap();
        let error = registered_project_path_from(&index, id).await.unwrap_err();
        assert!(error.io_error().is_some());
        std::fs::remove_dir(&index).unwrap();
        let project = root.path().join("project");
        atomic_write_json(
            &index,
            &ProjectIndex {
                schema_version: 1,
                projects: vec![IndexedProject {
                    id,
                    path: project.clone(),
                }],
            },
        )
        .await
        .unwrap();
        assert_eq!(
            registered_project_path_from(&index, id).await.unwrap(),
            project
        );
    }

    #[tokio::test]
    async fn continuation_metadata_reader_preserves_json_io_and_ownership_checks() {
        let root = tempfile::tempdir().unwrap();
        let id = Uuid::new_v4();
        assert!(read_project_metadata_at(root.path(), id)
            .await
            .unwrap_err()
            .io_error()
            .is_some());
        let metadata_path = root.path().join("project.json");
        std::fs::write(&metadata_path, b"{").unwrap();
        assert!(matches!(
            read_project_metadata_at(root.path(), id).await,
            Err(SplatError::Json(_))
        ));
        let mut metadata = test_metadata(root.path(), ProjectStatus::Interrupted);
        atomic_write_json(&metadata_path, &metadata).await.unwrap();
        assert!(matches!(
            read_project_metadata_at(root.path(), id).await,
            Err(SplatError::Process(_))
        ));
        metadata.id = id;
        atomic_write_json(&metadata_path, &metadata).await.unwrap();
        assert_eq!(
            read_project_metadata_at(root.path(), id).await.unwrap().id,
            id
        );
    }

    fn test_metadata(root: &Path, status: ProjectStatus) -> ProjectMetadata {
        ProjectMetadata {
            schema_version: crate::project::metadata::schema_version(),
            app_id: PROJECT_APP_ID.into(),
            id: Uuid::new_v4(),
            workspace_task_id: None,
            name: "test".into(),
            created_at: Utc::now(),
            started_at: None,
            completed_at: None,
            duration_ms: None,
            status,
            source_path: root.join("source.mp4"),
            input_type: crate::project::ProjectInputType::Video,
            quality: crate::presets::Quality::Balanced,
            project_path: root.to_path_buf(),
            output_path: None,
            output: None,
            failure_message: None,
            model: "final.ply".into(),
            transform: Default::default(),
            editing: Default::default(),
            reshoot: None,
            imported: None,
            steps: None,
        }
    }

    pub(super) fn write_valid_ply(path: &Path) {
        std::fs::write(path, b"ply\nformat binary_little_endian 1.0\nelement vertex 1\nproperty float x\nproperty float y\nproperty float z\nproperty float f_dc_0\nproperty float opacity\nproperty float scale_0\nproperty float rot_0\nend_header\n").unwrap();
    }
    #[test]
    fn default_summary_shape_is_serializable() {
        let value = AppSettings {
            mcp: Default::default(),
            schema_version: 1,
            planner_enabled: true,
            hardware: HardwareSettings::default(),
            projects_root: PathBuf::from("C:/项目 Root"),
        };
        assert!(serde_json::to_string(&value)
            .unwrap()
            .contains("projectsRoot"));
        assert!(!serde_json::to_string(&value)
            .unwrap()
            .contains("colmapAcceleration"));
    }

    #[test]
    fn legacy_acceleration_setting_is_ignored() {
        let json = r#"{"schemaVersion":1,"projectsRoot":"C:/旧目录","colmapAcceleration":"gpu"}"#;
        let parsed: AppSettings = serde_json::from_str(json).unwrap();
        assert!(parsed.planner_enabled);
        assert_eq!(parsed.projects_root, PathBuf::from("C:/旧目录"));
        assert!(!serde_json::to_string(&parsed)
            .unwrap()
            .contains("colmapAcceleration"));
    }

    #[test]
    fn runtime_samples_fall_back_to_project_output_for_legacy_state() {
        let legacy_state = br#"{"stage":"completed"}"#;
        assert_eq!(
            runtime_sample_frame_count(Some(legacy_state), Some(533)),
            Some(533)
        );
        let current_state = br#"{"frames":{"extractedFrames":320}}"#;
        assert_eq!(
            runtime_sample_frame_count(Some(current_state), Some(533)),
            Some(320)
        );
        assert_eq!(runtime_sample_frame_count(None, Some(0)), None);
    }

    #[tokio::test]
    async fn completion_requires_a_marker_and_a_valid_final_ply() {
        let directory = tempfile::tempdir().unwrap();
        write_valid_ply(&directory.path().join("final.ply"));
        let mut metadata = test_metadata(directory.path(), ProjectStatus::Failed);
        assert!(!project_is_durably_completed(directory.path(), &metadata).await);

        let mut state =
            crate::project::PipelineStateFile::created(crate::presets::Quality::Balanced);
        state.stage = PipelineStage::Completed;
        std::fs::write(
            directory.path().join("state.json"),
            serde_json::to_vec(&state).unwrap(),
        )
        .unwrap();
        assert!(project_is_durably_completed(directory.path(), &metadata).await);
        std::fs::remove_file(directory.path().join("state.json")).unwrap();

        metadata.status = ProjectStatus::Completed;
        assert!(project_is_durably_completed(directory.path(), &metadata).await);

        std::fs::write(directory.path().join("final.ply"), b"broken").unwrap();
        assert!(!project_is_durably_completed(directory.path(), &metadata).await);
    }

    #[tokio::test]
    async fn inconsistent_completion_is_listed_as_interrupted() {
        let directory = tempfile::tempdir().unwrap();
        let metadata = test_metadata(directory.path(), ProjectStatus::Completed);
        std::fs::write(
            directory.path().join("project.json"),
            serde_json::to_vec(&metadata).unwrap(),
        )
        .unwrap();
        std::fs::write(directory.path().join("final.ply"), b"broken").unwrap();

        let summary = summarize_project(directory.path()).await.unwrap();
        assert_eq!(summary.status, ProjectStatus::Interrupted);
        assert!(summary.failure_message.unwrap().contains("final.ply"));
    }

    #[tokio::test]
    async fn imported_summary_does_not_report_a_synthetic_registration_ratio() {
        let directory = tempfile::tempdir().unwrap();
        let model_path = directory.path().join("external.ply");
        write_valid_ply(&model_path);
        let file = model_path.metadata().unwrap();
        let modified_ms = file
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|value| value.as_millis() as u64);
        let mut metadata = test_metadata(directory.path(), ProjectStatus::Completed);
        metadata.output = Some(crate::project::ProjectOutput {
            final_ply: model_path.clone(),
            file_size: file.len(),
            splat_count: 1,
            input_images: 0,
            registered_images: 0,
            registered_ratio: 0.0,
            points_3d: 0,
        });
        metadata.imported = Some(crate::project::ImportedProjectProvenance {
            source_model_path: model_path,
            source_format: crate::project::ImportedGaussianFormat::Ply,
            source_fingerprint: crate::project::ExternalFileFingerprint {
                sha256: "test".into(),
                file_size: file.len(),
                modified_ms,
            },
            canonical_model_path: None,
            colmap: None,
        });

        let summary = summarize_project_metadata(directory.path(), metadata)
            .await
            .unwrap();

        assert_eq!(summary.task_kind, "import");
        assert_eq!(summary.registered_ratio, None);
    }

    #[tokio::test]
    async fn concurrent_registration_rebuild_and_detail_read_preserve_the_index() {
        let directory = tempfile::tempdir().unwrap();
        let projects_root = directory.path().join("projects");
        let index_path = directory.path().join("project-index.json");
        std::fs::create_dir_all(&projects_root).unwrap();

        let mut projects = Vec::new();
        for number in 0..12 {
            let project = projects_root.join(format!("project-{number}"));
            std::fs::create_dir_all(&project).unwrap();
            let mut metadata = test_metadata(&project, ProjectStatus::Failed);
            metadata.id = Uuid::new_v4();
            metadata.name = format!("project-{number}");
            metadata.project_path = project.clone();
            std::fs::write(
                project.join("project.json"),
                serde_json::to_vec(&metadata).unwrap(),
            )
            .unwrap();
            projects.push((metadata.id, project));
        }

        register_project_at(&index_path, projects[0].0, &projects[0].1)
            .await
            .unwrap();
        let detail_index = index_path.clone();
        let detail_id = projects[0].0;
        let detail = tokio::spawn(async move {
            load_registered_project_summary_from(&detail_index, detail_id).await
        });
        let rebuild_index = index_path.clone();
        let rebuild_root = projects_root.clone();
        let rebuild =
            tokio::spawn(async move { rebuild_index_at(&rebuild_index, &[rebuild_root]).await });
        let registrations = projects
            .iter()
            .skip(1)
            .cloned()
            .map(|(id, project)| {
                let index_path = index_path.clone();
                tokio::spawn(async move { register_project_at(&index_path, id, &project).await })
            })
            .collect::<Vec<_>>();

        let (_, _, summary) = detail.await.unwrap().unwrap();
        assert_eq!(summary.id, detail_id);
        rebuild.await.unwrap().unwrap();
        for registration in registrations {
            registration.await.unwrap().unwrap();
        }

        let index = load_index_from(&index_path).await.unwrap();
        assert_eq!(index.projects.len(), projects.len());
        assert!(projects
            .iter()
            .all(|(id, _)| index.projects.iter().any(|project| project.id == *id)));
        let leftovers = std::fs::read_dir(directory.path())
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect::<Vec<_>>();
        assert!(leftovers.is_empty(), "leftover index files: {leftovers:?}");
    }

    #[tokio::test]
    async fn registered_project_summary_does_not_rebuild_the_global_index() {
        let directory = tempfile::tempdir().unwrap();
        let index_path = directory.path().join("project-index.json");
        let project = directory.path().join("target-project");
        std::fs::create_dir_all(&project).unwrap();
        let mut metadata = test_metadata(&project, ProjectStatus::Failed);
        metadata.project_path = project.clone();
        std::fs::write(
            project.join("project.json"),
            serde_json::to_vec(&metadata).unwrap(),
        )
        .unwrap();
        register_project_at(&index_path, metadata.id, &project)
            .await
            .unwrap();
        let missing_id = Uuid::new_v4();
        register_project_at(
            &index_path,
            missing_id,
            &directory.path().join("missing-project"),
        )
        .await
        .unwrap();

        let (_, _, summary) = load_registered_project_summary_from(&index_path, metadata.id)
            .await
            .unwrap();

        assert_eq!(summary.id, metadata.id);
        let index = load_index_from(&index_path).await.unwrap();
        assert_eq!(index.projects.len(), 2);
        assert!(index
            .projects
            .iter()
            .any(|project| project.id == missing_id));
    }

    #[test]
    fn deletion_ownership_rejects_unmarked_directories() {
        let id = Uuid::new_v4();
        let metadata = ProjectMetadata {
            schema_version: 2,
            app_id: "another.application".into(),
            id,
            workspace_task_id: None,
            name: "foreign".into(),
            created_at: Utc::now(),
            started_at: None,
            completed_at: None,
            duration_ms: None,
            status: ProjectStatus::Failed,
            source_path: PathBuf::new(),
            input_type: crate::project::ProjectInputType::Video,
            quality: crate::presets::Quality::Balanced,
            project_path: PathBuf::from("C:/arbitrary-folder"),
            output_path: None,
            output: None,
            failure_message: None,
            model: "final.ply".into(),
            transform: Default::default(),
            editing: Default::default(),
            reshoot: None,
            imported: None,
            steps: None,
        };
        assert!(!has_project_ownership(
            &metadata,
            Path::new("C:/arbitrary-folder"),
            id
        ));
        assert!(has_project_ownership(
            &metadata,
            &PathBuf::from(id.to_string()),
            id
        ));
    }
}
