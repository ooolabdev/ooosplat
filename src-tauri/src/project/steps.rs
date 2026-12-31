//! Independent work belongs to a registered project, without a synthetic
//! generation task. Only an explicit adoption publishes a training snapshot.
//! The selection, edit state and visible output switch in one project.json
//! replacement. The original publication and generation state stay untouched.
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    catalog, manager::read_durable_json_bytes, metadata::schema_version, GaussianEditing,
    ProjectInputType, ProjectManager, ProjectMetadata, ProjectStatus, PROJECT_APP_ID,
};
use crate::{
    error::{Result, SplatError},
    pipeline::{geometry_supervision, publication},
    reconstruction::{
        edit_mask::mask_path,
        ply::{inspect_gaussian_ply, PlyInfo},
        splat_transform::validate_training_ply,
    },
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSteps {
    standalone: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) additional_inputs: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    current: Option<AdoptedModel>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AdoptedModel {
    artifact_id: Uuid,
    version_id: Uuid,
    sha256: String,
    file_size: u64,
    splat_count: u64,
    #[serde(default)]
    modified_at: Option<DateTime<Utc>>,
    completed_at: DateTime<Utc>,
}

impl AdoptedModel {
    fn relative_path(&self) -> String {
        format!("model-{}/final.ply", self.version_id)
    }

    pub(super) fn path(&self, root: &Path) -> Result<PathBuf> {
        // Never use a deserialized output path to access the filesystem.
        geometry_supervision::owned(root, Path::new(&self.relative_path()))
    }

    /// Scanning the library must not re-hash every multi-GB result on each
    /// refresh. Recheck changed files here and always hash on actual access.
    pub(super) fn matches_summary(&self, path: &Path, info: &PlyInfo) -> bool {
        if info.file_size != self.file_size || info.splat_count != self.splat_count {
            return false;
        }
        let modified = path
            .metadata()
            .and_then(|file| file.modified())
            .ok()
            .map(DateTime::<Utc>::from);
        (modified.is_some() && modified == self.modified_at)
            || crate::video::panorama::fingerprint(path).is_ok_and(|digest| digest == self.sha256)
    }

    pub(super) fn ready_to_publish(&self, root: &Path) -> Result<bool> {
        let file = self.path(root)?.metadata()?;
        Ok(file.is_file()
            && file.len() == self.file_size
            && file.modified().ok().map(DateTime::<Utc>::from) == self.modified_at)
    }

    pub(super) async fn verify(&self, root: &Path, cancel: &CancellationToken) -> Result<bool> {
        let path = self.path(root)?;
        if !path.is_file()
            || !inspect_gaussian_ply(&path).is_ok_and(|info| {
                info.splat_count == self.splat_count && info.file_size == self.file_size
            })
        {
            return Ok(false);
        }
        Ok(geometry_supervision::hash(&path, cancel).await? == self.sha256)
    }
}

impl ProjectMetadata {
    pub fn is_steps_project(&self) -> bool {
        self.steps.as_ref().is_some_and(|steps| steps.standalone)
    }

    pub fn adopted_artifact_id(&self) -> Option<Uuid> {
        self.adopted_model().map(|model| model.artifact_id)
    }

    /// A damaged publication cannot be previewed. Resolve its registered
    /// directory without guessing a replacement PLY or following saved paths.
    pub(crate) fn output_directory(&self, root: &Path) -> Result<PathBuf> {
        if self.imported.is_some() {
            return Err(SplatError::Process("外部源文件没有生成目录".into()));
        }
        let relative = if let Some(model) = self.adopted_model() {
            format!("model-{}", model.version_id)
        } else if self.output_path.as_deref() == Some(&root.join("output/final.ply")) {
            "output".to_owned()
        } else {
            return Ok(root.to_owned());
        };
        let directory = geometry_supervision::owned(root, Path::new(&relative))?;
        Ok(if directory.is_dir() {
            directory
        } else {
            root.to_owned()
        })
    }

    pub(super) fn adopted_model(&self) -> Option<&AdoptedModel> {
        self.steps.as_ref()?.current.as_ref()
    }

    /// Startup reconciliation of the old generation transaction can restore
    /// its output fields. The selection still owns the current project view.
    pub(super) fn apply_step_selection(&mut self, root: &Path) {
        let Some(steps) = &self.steps else { return };
        self.failure_message = None;
        if let Some(model) = &steps.current {
            self.model = model.relative_path();
            let path = root.join(&self.model);
            self.status = ProjectStatus::Completed;
            self.completed_at = Some(model.completed_at);
            self.output_path = Some(path.clone());
            let output = self.output.get_or_insert_with(Default::default);
            output.final_ply = path;
            output.splat_count = model.splat_count;
            output.file_size = model.file_size;
        } else if steps.standalone {
            self.status = ProjectStatus::Interrupted;
            self.completed_at = None;
            self.model.clear();
            self.output_path = None;
            self.output = None;
        }
    }
}

pub(crate) fn validate_name(name: &str) -> Result<()> {
    if name.trim().is_empty()
        || name.trim().chars().count() > 128
        || name.chars().any(char::is_control)
    {
        return Err(SplatError::Process(
            "项目名称须为 1 至 128 个字符，且不能包含控制字符".into(),
        ));
    }
    Ok(())
}

pub(super) fn authorize_e2e(_path: &Path) -> Result<()> {
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() {
        let data = crate::testing::data_root()?;
        let root = data
            .parent()
            .ok_or_else(|| SplatError::InvalidPath(data.clone()))?;
        crate::testing::validate_path(root, _path)?;
    }
    Ok(())
}

/// Check before canonicalization so a symlink or Windows junction in the
/// registered project, settings root or snapshot cannot hide its destination.
fn check_path(path: &Path) -> Result<()> {
    authorize_e2e(path)?;
    if !path.is_absolute() || path.to_str().is_none() {
        return Err(SplatError::InvalidPath(path.to_owned()));
    }
    #[cfg(windows)]
    if path.components().any(|component| {
        matches!(component, std::path::Component::Normal(name) if name.as_encoded_bytes().contains(&b':'))
    }) {
        return Err(SplatError::InvalidPath(path.to_owned()));
    }
    let anchor = path.ancestors().last().expect("absolute path has a root");
    if path != anchor {
        geometry_supervision::owned(anchor, path.strip_prefix(anchor).expect("path ancestor"))?;
    }
    Ok(())
}

fn project_folder(id: Uuid) -> String {
    format!("steps-{id}")
}

pub(super) fn is_step_folder(root: &Path, id: Uuid) -> bool {
    root.file_name().and_then(|s| s.to_str()) == Some(project_folder(id).as_str())
}

pub(super) fn validate_owner(root: &Path, metadata: &ProjectMetadata) -> Result<()> {
    if metadata.app_id != PROJECT_APP_ID
        || metadata.project_path != root
        || metadata.id.is_nil()
        || metadata.imported.is_some()
        || root.file_name().is_none()
        || (metadata.is_steps_project() && !is_step_folder(root, metadata.id))
        || (metadata.is_steps_project() && metadata.source_path.starts_with(root))
        || (metadata.steps.is_some()
            && !metadata.is_steps_project()
            && metadata.adopted_model().is_none())
    {
        return Err(SplatError::Process("分步项目目录或所有权校验失败".into()));
    }
    check_path(&root.join("project.json"))
}

/// The viewer creates aliases and edit files under the project. A redirected
/// cache must not turn those writes into changes to an external source.
pub(super) fn validate_model_access(root: &Path, editing: GaussianEditing) -> Result<()> {
    geometry_supervision::owned(root, Path::new("work/preview"))?;
    geometry_supervision::owned(root, Path::new("edits"))?;
    if editing.revision != 0 {
        check_path(&mask_path(root, editing.revision))?;
    }
    Ok(())
}

pub async fn create(id: Uuid, name: &str, source: &Path) -> Result<ProjectMetadata> {
    create_materials(id, name, source, &[]).await
}

pub(crate) async fn create_materials(
    id: Uuid,
    name: &str,
    source: &Path,
    additional: &[PathBuf],
) -> Result<ProjectMetadata> {
    let root = catalog::load_settings().await?.projects_root;
    create_materials_at(&catalog::index_path()?, &root, id, name, source, additional).await
}

#[cfg(test)]
pub(super) async fn create_at(
    index: &Path,
    root: &Path,
    id: Uuid,
    name: &str,
    source: &Path,
) -> Result<ProjectMetadata> {
    create_materials_at(index, root, id, name, source, &[]).await
}

async fn create_materials_at(
    index: &Path,
    root: &Path,
    id: Uuid,
    name: &str,
    source: &Path,
    additional: &[PathBuf],
) -> Result<ProjectMetadata> {
    validate_name(name)?;
    check_path(root)?;
    check_path(index)?;
    if !source.as_os_str().is_empty() {
        authorize_e2e(source)?;
    }
    let project = root.join(project_folder(id));
    for other in additional {
        authorize_e2e(other)?;
        if !other.is_absolute() || other.starts_with(&project) || project.starts_with(other) {
            return Err(SplatError::InvalidPath(other.clone()));
        }
    }
    if id.is_nil() || source.starts_with(&project) {
        return Err(SplatError::InvalidPath(project));
    }
    ProjectManager::validate_root(root).await?;
    let metadata = ProjectMetadata {
        schema_version: schema_version(),
        app_id: PROJECT_APP_ID.into(),
        id,
        name: name.trim().into(),
        created_at: Utc::now(),
        project_path: project,
        source_path: source.to_owned(),
        input_type: if crate::video::is_video_file(source) {
            ProjectInputType::Video
        } else {
            ProjectInputType::Images
        },
        status: ProjectStatus::Interrupted,
        steps: Some(ProjectSteps {
            standalone: true,
            additional_inputs: additional.to_vec(),
            current: None,
        }),
        ..Default::default()
    };
    catalog::register_new_step_project(index, &metadata).await?;
    Ok(metadata)
}

fn check_cancel(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    Ok(())
}

fn open_regular_file(source: &Path) -> Result<File> {
    check_path(source)?;
    if !fs::symlink_metadata(source)?.is_file() {
        return Err(SplatError::InvalidPath(source.to_owned()));
    }
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let input = options.open(source)?;
    let before = input.metadata()?;
    if !before.is_file() {
        return Err(SplatError::InvalidPath(source.to_owned()));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if before.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
        {
            return Err(SplatError::InvalidPath(source.to_owned()));
        }
    }
    Ok(input)
}

fn copy_new(source: &Path, target: &Path, cancel: &CancellationToken) -> Result<()> {
    check_cancel(cancel)?;
    let mut input = open_regular_file(source)?;
    let before = input.metadata()?;
    check_path(target)?;
    let mut output = File::create_new(target)?;
    let mut buffer = vec![0; 1024 * 1024];
    let mut copied = 0;
    loop {
        check_cancel(cancel)?;
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        copied += read as u64;
        if copied > before.len() {
            return Err(SplatError::Process("复制过程中源文件发生变化".into()));
        }
        output.write_all(&buffer[..read])?;
    }
    check_path(source)?;
    let after = source.metadata()?;
    if copied != before.len() || copied != after.len() || before.modified()? != after.modified()? {
        return Err(SplatError::Process("复制过程中源文件发生变化".into()));
    }
    output.sync_all()?;
    Ok(())
}

const PREVIOUS_METADATA: &str = "previous-project.json";
const PREVIOUS_MASK: &str = "previous.mask";

fn history_unavailable() -> SplatError {
    SplatError::Process("此项目的历史模型不存在或未通过发布校验".into())
}

/// Only the current selection and its predecessor snapshots prove publication.
/// In particular, a model-* directory left by a failed adoption proves nothing.
struct PreviewHistory<'a> {
    owner: &'a ProjectMetadata,
    next_version: Option<Uuid>,
    versions: HashSet<Uuid>,
    artifacts: HashSet<Uuid>,
}

impl<'a> PreviewHistory<'a> {
    fn new(root: &Path, owner: &'a ProjectMetadata) -> Result<Self> {
        let current = owner.adopted_model().ok_or_else(history_unavailable)?;
        validate_owner(root, owner)?;
        if current.version_id.is_nil() || current.artifact_id.is_nil() {
            return Err(history_unavailable());
        }
        Ok(Self {
            owner,
            next_version: Some(current.version_id),
            versions: HashSet::from([current.version_id]),
            artifacts: HashSet::from([current.artifact_id]),
        })
    }

    async fn next(&mut self) -> Result<Option<ProjectMetadata>> {
        let root = &self.owner.project_path;
        while let Some(version) = self.next_version.take() {
            let path = root
                .join(format!("model-{version}"))
                .join(PREVIOUS_METADATA);
            let previous: ProjectMetadata = geometry_supervision::blocking(move || {
                let file = open_regular_file(&path)?;
                Ok(serde_json::from_reader(std::io::BufReader::new(file))?)
            })
            .await?;
            validate_owner(root, &previous)?;
            if previous.id != self.owner.id
                || previous.is_steps_project() != self.owner.is_steps_project()
            {
                return Err(history_unavailable());
            }
            if let Some(model) = previous.adopted_model() {
                if model.version_id.is_nil()
                    || model.artifact_id.is_nil()
                    || !self.versions.insert(model.version_id)
                {
                    return Err(history_unavailable());
                }
                self.next_version = Some(model.version_id);
                // Re-adopting an artifact creates a new version of the same
                // bytes. Offer it once and never shadow the current selection.
                if !self.artifacts.insert(model.artifact_id) {
                    continue;
                }
            } else if previous.steps.is_some()
                || previous.status != ProjectStatus::Completed
                || previous.model != "final.ply"
            {
                // A standalone project's initial snapshot has no publication.
                return Ok(None);
            }
            return Ok(Some(previous));
        }
        Ok(None)
    }
}

struct HistorySource {
    path: PathBuf,
    expected: Option<PlyInfo>,
    sha256: Option<String>,
}

pub(crate) struct HistoryPly {
    pub path: PathBuf,
    pub file: File,
    pub info: PlyInfo,
    pub modified: Option<std::time::SystemTime>,
}

impl HistorySource {
    async fn resolve(root: &Path, snapshot: &ProjectMetadata) -> Result<Self> {
        if let Some(model) = snapshot.adopted_model() {
            if model.sha256.len() != 64 || !model.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(history_unavailable());
            }
            return Ok(Self {
                path: model.path(root)?,
                expected: Some(PlyInfo {
                    file_size: model.file_size,
                    splat_count: model.splat_count,
                }),
                sha256: Some(model.sha256.clone()),
            });
        }

        // A stored path can corroborate the layout, never authorize a path.
        let direct = Path::new("final.ply");
        let legacy = Path::new("output/final.ply");
        let transaction_path = geometry_supervision::owned(
            root,
            &Path::new("work").join(publication::TRANSACTION_FILE_NAME),
        )?;
        let (relative, output, sha256) = if transaction_path.try_exists()? {
            let transaction = publication::load_transaction(root, &transaction_path)
                .await?
                .ok_or_else(history_unavailable)?;
            if !matches!(
                transaction.phase,
                publication::PublicationPhase::Committed
                    | publication::PublicationPhase::ProjectViewsReconciled
                    | publication::PublicationPhase::Reconciled
            ) || (transaction.destination_relative_path != direct
                && transaction.destination_relative_path != legacy)
            {
                return Err(history_unavailable());
            }
            let digest = transaction.output_sha256.ok_or_else(history_unavailable)?;
            (
                transaction.destination_relative_path,
                Some(transaction.output),
                Some(digest),
            )
        } else {
            // Some old generations have no transaction or stored filename.
            // If two files remain, do not guess which one was published.
            let recorded = [
                snapshot.output_path.as_deref(),
                snapshot.output.as_ref().map(|out| out.final_ply.as_path()),
            ];
            let mut selected = None;
            for layout in [direct, legacy] {
                let candidate = root.join(layout);
                if recorded.iter().flatten().any(|path| {
                    !path.as_os_str().is_empty() && *path != layout && *path != candidate.as_path()
                }) {
                    continue;
                }
                if geometry_supervision::owned(root, layout)?.is_file()
                    && selected.replace(layout).is_some()
                {
                    return Err(history_unavailable());
                }
            }
            (
                selected.ok_or_else(history_unavailable)?.to_owned(),
                snapshot.output.clone(),
                None,
            )
        };
        Ok(Self {
            path: geometry_supervision::owned(root, &relative)?,
            expected: output.map(|output| PlyInfo {
                file_size: output.file_size,
                splat_count: output.splat_count,
            }),
            sha256,
        })
    }

    fn available(&self) -> bool {
        self.path.metadata().is_ok_and(|file| {
            file.is_file()
                && file.len() > 0
                && self
                    .expected
                    .as_ref()
                    .is_none_or(|info| info.file_size == file.len() && info.splat_count > 0)
        })
    }

    /// Hash the same open file used by the IPC reader. Replacing a path after
    /// verification must not make a token refer to a different file.
    fn open(self) -> Result<HistoryPly> {
        use sha2::{Digest, Sha256};

        let mut file = open_regular_file(&self.path)?;
        let before = file.metadata()?;
        let modified = before.modified().ok();
        let info = inspect_gaussian_ply(&self.path)?;
        if info.file_size != before.len() || self.expected.is_some_and(|expected| expected != info)
        {
            return Err(history_unavailable());
        }
        if let Some(expected) = self.sha256 {
            let mut hash = Sha256::new();
            let mut input = std::io::BufReader::with_capacity(1024 * 1024, &mut file);
            if std::io::copy(&mut input, &mut hash)? != info.file_size
                || format!("{:x}", hash.finalize()) != expected
            {
                return Err(history_unavailable());
            }
        }
        let after = file.metadata()?;
        if after.len() != info.file_size || after.modified().ok() != modified {
            return Err(history_unavailable());
        }
        Ok(HistoryPly {
            path: self.path,
            file,
            info,
            modified,
        })
    }
}

/// Lazy step details only. Do not hash every large PLY on a library refresh.
pub(crate) async fn preview_history_artifact_ids(
    root: &Path,
    metadata: &ProjectMetadata,
) -> Vec<String> {
    let mut ids = Vec::new();
    let Ok(mut history) = PreviewHistory::new(root, metadata) else {
        return ids;
    };
    while let Ok(Some(snapshot)) = history.next().await {
        if HistorySource::resolve(root, &snapshot)
            .await
            .is_ok_and(|source| source.available())
        {
            ids.push(
                snapshot
                    .adopted_artifact_id()
                    .map_or_else(|| "original".to_owned(), |id| id.to_string()),
            );
        }
    }
    ids
}

pub(crate) async fn registered_history_ply(project_id: Uuid, selector: &str) -> Result<HistoryPly> {
    registered_history_ply_from(&catalog::index_path()?, project_id, selector).await
}

pub(super) async fn registered_history_ply_from(
    index: &Path,
    project_id: Uuid,
    selector: &str,
) -> Result<HistoryPly> {
    // During manual retraining the old model can still be the current
    // publication. Pin its identity instead of opening an editable session:
    // if the metadata switch wins the race, follow the same ID in history.
    let pinned = selector.strip_prefix("pinned:");
    let target = match pinned.unwrap_or(selector) {
        "original" => None,
        value => {
            let id = Uuid::parse_str(value).map_err(|_| history_unavailable())?;
            if id.is_nil() {
                return Err(history_unavailable());
            }
            Some(id)
        }
    };
    check_path(index)?;
    let root = catalog::registered_project_path_from(index, project_id).await?;
    check_path(&root.join("project.json"))?;
    let metadata = catalog::read_project_metadata_at(&root, project_id).await?;
    if pinned.is_some() && metadata.adopted_artifact_id() == target {
        validate_owner(&root, &metadata)?;
        if metadata.status != ProjectStatus::Completed
            || (metadata.is_steps_project() && target.is_none())
        {
            return Err(history_unavailable());
        }
        let source = HistorySource::resolve(&root, &metadata).await?;
        return geometry_supervision::blocking(move || source.open()).await;
    }
    let mut history = PreviewHistory::new(&root, &metadata)?;
    while let Some(snapshot) = history.next().await? {
        if snapshot.adopted_artifact_id() == target {
            let source = HistorySource::resolve(&root, &snapshot).await?;
            return geometry_supervision::blocking(move || source.open()).await;
        }
    }
    Err(history_unavailable())
}

/// The caller authenticates the artifact and holds the project mutation permit
/// until this returns, including through the final metadata replacement.
pub async fn adopt_model(
    project_id: Uuid,
    artifact_id: Uuid,
    verified_ply: &Path,
    expected_sha256: &str,
    cancel: &CancellationToken,
) -> Result<()> {
    adopt_at(
        &catalog::index_path()?,
        project_id,
        artifact_id,
        verified_ply,
        expected_sha256,
        cancel,
    )
    .await
}

pub(super) async fn adopt_at(
    index: &Path,
    project_id: Uuid,
    artifact_id: Uuid,
    verified_ply: &Path,
    expected_sha256: &str,
    cancel: &CancellationToken,
) -> Result<()> {
    check_cancel(cancel)?;
    if artifact_id.is_nil()
        || expected_sha256.len() != 64
        || !expected_sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        || verified_ply.file_name().and_then(|s| s.to_str()) != Some("final.ply")
    {
        return Err(SplatError::Process("无效的训练产物或 SHA-256".into()));
    }
    check_path(index)?;
    check_path(verified_ply)?;
    let root = catalog::registered_project_path_from(index, project_id).await?;
    let metadata_path = root.join("project.json");
    check_path(&metadata_path)?;
    let previous = read_durable_json_bytes(&metadata_path).await?;
    let mut metadata: ProjectMetadata = serde_json::from_slice(&previous)?;
    if metadata.id != project_id || metadata.imported.is_some() {
        return Err(SplatError::Process(
            "只能采用本项目拥有的训练成果，外部导入项目不支持此操作".into(),
        ));
    }
    validate_owner(&root, &metadata)?;
    metadata.apply_step_selection(&root);
    if !metadata.is_steps_project() && metadata.status != ProjectStatus::Completed {
        return Err(SplatError::Process("生成项目完成前不能切换模型".into()));
    }
    validate_model_access(&root, metadata.editing)?;

    let sha256 = expected_sha256.to_ascii_lowercase();
    if let Some(current) = metadata
        .adopted_model()
        .filter(|m| m.artifact_id == artifact_id)
    {
        if current.sha256 != sha256 {
            return Err(SplatError::Process("同一产物的 SHA-256 已发生变化".into()));
        }
        if current.verify(&root, cancel).await? {
            // A retried request must not clear edits made since adoption.
            if !verified_ply.is_file()
                || geometry_supervision::hash(verified_ply, cancel).await? != sha256
            {
                return Err(SplatError::Process("训练产物 SHA-256 校验失败".into()));
            }
            return check_cancel(cancel);
        }
    }

    // Match the catalog's original sorting key, including legacy projects
    // whose generation date was inferred from the published file's mtime.
    let completed_at = metadata.completed_at.or_else(|| {
        catalog::project_model_path(&root, &metadata)?
            .metadata()
            .ok()?
            .modified()
            .ok()
            .map(DateTime::<Utc>::from)
    });
    let version_id = Uuid::new_v4();
    let version = root.join(format!("model-{version_id}"));
    check_cancel(cancel)?;
    tokio::fs::create_dir(&version).await?;
    let result = async {
        let destination = version.clone();
        let source = verified_ply.to_owned();
        let token = cancel.clone();
        let mask = mask_path(&root, metadata.editing.revision);
        let save_mask = metadata.editing.revision != 0;
        let (previous, info, modified_at, digest) =
            crate::presets::spawn_pipeline_blocking(move || {
                check_path(&destination)?;
                let ply = destination.join("final.ply");
                copy_new(&source, &ply, &token)?;
                let (info, _, digest) = validate_training_ply(&ply, &token)?;
                let modified_at = ply.metadata()?.modified().ok().map(DateTime::<Utc>::from);
                // Edit cleanup may later prune every mask in root/edits. Keep
                // the prior model's complete recovery data outside that tree.
                if save_mask {
                    copy_new(&mask, &destination.join(PREVIOUS_MASK), &token)?;
                }
                let mut backup = File::create_new(destination.join(PREVIOUS_METADATA))?;
                backup.write_all(&previous)?;
                backup.sync_all()?;
                #[cfg(unix)]
                File::open(&destination)?.sync_all()?;
                Ok::<_, SplatError>((previous, info, modified_at, digest))
            })
            .await
            .map_err(|e| SplatError::Process(e.to_string()))??;
        if digest != sha256 {
            return Err(SplatError::Process("训练产物 SHA-256 校验失败".into()));
        }
        check_cancel(cancel)?;
        let standalone = metadata.is_steps_project();
        metadata.steps = Some(ProjectSteps {
            standalone,
            additional_inputs: metadata
                .steps
                .as_ref()
                .map(|s| s.additional_inputs.clone())
                .unwrap_or_default(),
            current: Some(AdoptedModel {
                artifact_id,
                version_id,
                sha256,
                file_size: info.file_size,
                splat_count: info.splat_count,
                modified_at,
                completed_at: completed_at.unwrap_or_else(|| {
                    if standalone {
                        Utc::now()
                    } else {
                        metadata.created_at
                    }
                }),
            }),
        });
        metadata.transform = Default::default();
        metadata.editing = GaussianEditing {
            source_splat_count: info.splat_count,
            ..Default::default()
        };
        metadata.apply_step_selection(&root);
        catalog::commit_step_selection(index, &metadata, &previous, cancel).await
    }
    .await;
    if result.is_err() && check_path(&version).is_ok() {
        // Never remove the project, a pre-existing version or a caller path.
        for file in ["final.ply", PREVIOUS_METADATA, PREVIOUS_MASK] {
            let _ = tokio::fs::remove_file(version.join(file)).await;
        }
        let _ = tokio::fs::remove_dir(version).await;
    }
    result
}
