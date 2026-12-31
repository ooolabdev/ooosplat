//! Inspect every component before canonicalization. Neither a delivery path
//! nor a caller-provided project name is ever used to choose a workspace.
use super::*;
use crate::{pipeline::geometry_supervision::owned, project::catalog, video};
use std::{fs, path::Component};

fn denied() -> ServiceError {
    ServiceError::new("PATH_NOT_AUTHORIZED", "路径未获授权或包含重定向")
}

fn checked(path: &Path) -> Result<()> {
    if !path.is_absolute() || path.to_str().is_none() || path.components().any(|part| {
        matches!(part, Component::ParentDir)
            || cfg!(windows) && matches!(part, Component::Normal(name) if name.as_encoded_bytes().contains(&b':'))
    }) {
        return Err(denied());
    }
    let anchor = path.ancestors().last().ok_or_else(denied)?;
    if anchor != path {
        owned(anchor, path.strip_prefix(anchor).map_err(|_| denied())?).map_err(|_| denied())?;
    }
    Ok(())
}

pub(super) fn same_source(input: &Path, other: &Path) -> Result<bool> {
    checked(other)?;
    Ok(input.canonicalize()? == other.canonicalize()?)
}

#[derive(Clone, PartialEq, Eq)]
pub(in crate::desktop::cli) struct Source {
    pub(super) video: bool,
    identities: Vec<String>,
}

impl Source {
    // Per-file grants and image-set membership can involve thousands of
    // filesystem calls. Keep them off the desktop's async executor.
    #[cfg(test)]
    pub(super) async fn inspect(input: &Path, access: Option<&InvocationAccess>) -> Result<Self> {
        Self::inspect_all(input, &[], access).await
    }

    pub(in crate::desktop::cli) async fn inspect_all(
        input: &Path,
        additional: &[PathBuf],
        access: Option<&InvocationAccess>,
    ) -> Result<Self> {
        if additional.len() >= 4096 {
            return Err(invalid("单次最多提交 4096 份素材"));
        }
        let paths = std::iter::once(input.to_owned())
            .chain(additional.iter().cloned())
            .collect::<Vec<_>>();
        let access = access.cloned();
        crate::presets::spawn_pipeline_blocking(move || {
            let mut video = false;
            let mut identities = Vec::with_capacity(paths.len());
            for path in &paths {
                video |= authorize(path, access.as_ref())?;
                if paths.len() == 1 && !video && !path.is_dir() {
                    return Err(ServiceError::new(
                        "INSUFFICIENT_IMAGES",
                        "请选择至少两张照片",
                    ));
                }
                identities.push(video::panorama::source_identity(path)?);
            }
            Ok(Self { video, identities })
        })
        .await
        .map_err(|error| ServiceError::new("TASK_ERROR", error.to_string()))?
    }
}

pub(super) fn authorize(input: &Path, access: Option<&InvocationAccess>) -> Result<bool> {
    if !input.is_absolute() || input.file_name().is_none() {
        return Err(denied());
    }
    if let Some(access) = access {
        access.authorize(input).map_err(|_| denied())?;
    }
    checked(input)?;
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() {
        let data = crate::testing::data_root()?;
        crate::testing::validate_path(data.parent().ok_or_else(denied)?, input)?;
    }
    if video::is_video_file(input) {
        return if input.is_file() && !video::insv::is_insv(input) {
            Ok(true)
        } else {
            Err(admission::unsupported())
        };
    }
    if !input.is_dir() {
        return if input.is_file() && video::is_image_file(input) {
            Ok(false)
        } else {
            Err(admission::unsupported())
        };
    }
    // The artifact store fingerprints the entire source. Do not let an
    // unselected subdirectory or a mask become part of that capture.
    let mut entries = fs::read_dir(input)?.peekable();
    if entries.peek().is_none() {
        return Err(admission::unsupported());
    }
    for entry in entries {
        let entry = entry?;
        let path = owned(input, Path::new(&entry.file_name())).map_err(|_| denied())?;
        if let Some(access) = access {
            access.authorize(&path).map_err(|_| denied())?;
        }
        if !entry.file_type()?.is_file() || !video::is_image_file(&path) {
            return Err(admission::unsupported());
        }
    }
    Ok(false)
}

/// Existing projects stay anchored to their registered directory, even when
/// the desktop preference for *new* projects changes between runs.
pub(super) async fn registered(
    id: Uuid,
    input: &Path,
    expected: Option<Option<Uuid>>,
) -> Result<PathBuf> {
    let path = catalog::registered_project_path(id).await?;
    if path.file_name().is_none() {
        return Err(denied());
    }
    checked(&path.join("project.json"))?;
    let metadata = catalog::read_project_metadata_at(&path, id).await?;
    if metadata.imported.is_some()
        || metadata.reshoot.is_some()
        || metadata.project_path != path
        || metadata.app_id != crate::project::PROJECT_APP_ID
        || (!metadata.source_path.as_os_str().is_empty()
            && !same_source(input, &metadata.source_path)?)
        || path.canonicalize()?.starts_with(input.canonicalize()?)
    {
        return Err(projects::mismatch());
    }
    check_expected_model(expected, metadata.adopted_artifact_id())?;
    Ok(path)
}

pub(super) fn check_root(root: &Path, requested: Option<&Path>, input: &Path) -> Result<PathBuf> {
    checked(root)?;
    if let Some(requested) = requested {
        checked(requested)?;
        if requested != root
            && !(root.is_dir()
                && requested.is_dir()
                && root.canonicalize()? == requested.canonicalize()?)
        {
            return Err(ServiceError::new(
                "PROJECT_ROOT_CHANGED",
                "项目根目录已变更，请刷新后重试",
            ));
        }
    }
    // A fresh installation need not have created its default root yet.
    // Preflight against the closest existing ancestor without creating it.
    let parent = root.ancestors().find(|p| p.exists()).ok_or_else(denied)?;
    if !parent.is_dir() || parent.canonicalize()?.starts_with(input.canonicalize()?) {
        return Err(invalid("项目根目录不可位于素材目录内"));
    }
    Ok(parent.to_path_buf())
}

#[derive(Clone)]
pub(super) struct Project {
    pub(super) id: Uuid,
    root: PathBuf,
    directory: PathBuf,
    allocation_root: Option<PathBuf>,
}

// COLMAP's SQLite build still uses MAX_PATH on Windows, including the
// temporary journal. Keep the project id and receipt id intact in the
// registry, but use a compact, non-authoritative leaf. An existing leaf
// is never reused: reserve() exclusively creates the directory.
pub(super) fn run_directory(root: &Path, operation: Uuid) -> PathBuf {
    root.join(format!("run-{:016x}", operation.as_u128() as u64))
}

impl Project {
    pub(super) fn new(
        id: Uuid,
        root: PathBuf,
        operation: Uuid,
        allocation_root: Option<PathBuf>,
    ) -> Self {
        Self {
            id,
            directory: run_directory(&root, operation),
            root,
            allocation_root,
        }
    }

    pub(super) fn output(&self, stage: Stage) -> PathBuf {
        self.directory.join(stage.kind())
    }

    pub(super) async fn reserve(&self, service: &TaskService) -> Result<()> {
        // The host reloads settings when allocating a new project. If the
        // preference changed in that gap, record the failure on the first
        // operation before creating any workspace in the unexpected root.
        if self
            .allocation_root
            .as_ref()
            .is_some_and(|expected| self.root.parent() != Some(expected.as_path()))
        {
            return Err(ServiceError::new(
                "PROJECT_ROOT_CHANGED",
                "项目根目录已变更",
            ));
        }
        let store = &service.operations.artifacts;
        store
            .check_step_paths(Path::new(""), &self.directory, Some(self.id))
            .await?;
        store.check_destination(&self.directory)?;
        // One fresh parent for the chain, including any extraction sidecars.
        // The leaves must remain absent until Delivery publishes them.
        tokio::fs::create_dir(&self.directory).await?;
        self.check_directory()
    }

    fn check_directory(&self) -> Result<()> {
        checked(&self.directory)?;
        if !self.directory.is_dir()
            || self.directory.canonicalize()?.parent() != Some(self.root.canonicalize()?.as_path())
        {
            return Err(denied());
        }
        Ok(())
    }

    pub(super) async fn verify(&self, input: &Path, expected: Option<Option<Uuid>>) -> Result<()> {
        if registered(self.id, input, expected).await? != self.root {
            return Err(projects::mismatch());
        }
        self.check_directory()
    }
}
