pub mod catalog;
pub mod creation;
pub mod manager;
pub mod metadata;
pub mod steps;

/// Model a real project root, not a system temp alias (e.g. /var on macOS).
/// Resolve only the fixture's parent. Links created inside it must still fail
/// the same ownership and traversal checks as production inputs.
#[cfg(test)]
pub(crate) fn test_workspace() -> tempfile::TempDir {
    let root = std::env::temp_dir().canonicalize().unwrap();
    tempfile::tempdir_in(root).unwrap()
}

pub use manager::{ProjectImportObserver, ProjectImportProgress, ProjectManager, ProjectPaths};
pub use metadata::{
    ExternalFileFingerprint, FrameState, GaussianCrop, GaussianEditing, GaussianTransform,
    ImageMatchingStrategy, ImportedColmapProvenance, ImportedGaussianFormat,
    ImportedProjectProvenance, PipelineStateFile, ProjectInputType, ProjectMetadata, ProjectOutput,
    ProjectStatus, ReshootProvenance, ReshootState, COLMAP_INPUT_VERSION, PROJECT_APP_ID,
};
