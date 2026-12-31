//! Ordered multi-input execution inside the existing Runner/lifecycle/locks.
use super::*;
use crate::pipeline::{inputs::*, reshoot::PanoramaFrameRecord};
use crate::reconstruction::direct_input::read_model;
use crate::video::panorama::VideoProjection;
#[path = "inputs_bridge.rs"]
mod bridge;
#[path = "sfm_expansion.rs"]
mod expansion;
#[cfg(test)]
#[path = "gps_resume_validation.rs"]
mod gps_resume_validation;
#[cfg(test)]
#[path = "sfm_native_replay.rs"]
mod sfm_native_replay;
#[cfg(test)]
#[path = "inputs_runner_tests.rs"]
mod tests;

async fn copy_frozen_reshoot_mask(
    paths: &ProjectPaths,
    source: &Path,
    target: &Path,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<()> {
    let unsafe_target = || {
        SplatError::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Unsafe reshoot mask destination",
        ))
    };
    if cancel.is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    let foreground_root = paths.foreground_masks();
    let target_root = if target.starts_with(&foreground_root) {
        &foreground_root
    } else {
        &paths.masks
    };
    let relative = target
        .strip_prefix(target_root)
        .map_err(|_| unsafe_target())?;
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err(unsafe_target());
    }
    let parent = target.parent().ok_or_else(unsafe_target)?;
    let mut directory = paths.project.clone();
    for part in parent
        .strip_prefix(&paths.project)
        .map_err(|_| unsafe_target())?
        .components()
    {
        if !matches!(part, std::path::Component::Normal(_)) {
            return Err(unsafe_target());
        }
        directory.push(part);
        match tokio::fs::symlink_metadata(&directory).await {
            Ok(metadata) if !metadata.is_dir() => return Err(unsafe_target()),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                tokio::fs::create_dir(&directory).await?;
            }
            Err(error) => return Err(error.into()),
        }
        crate::pipeline::artifacts::validate_recovery_path(&paths.project, &directory)?;
    }
    match tokio::fs::symlink_metadata(target).await {
        Ok(metadata) => {
            if !metadata.is_file() {
                return Err(unsafe_target());
            }
            crate::pipeline::artifacts::validate_recovery_path(&paths.project, target)?;
            if cancel.is_cancelled() {
                return Err(SplatError::Cancelled);
            }
            // Detach the owned entry, including old read-only masks and hard
            // links, without changing the source file's bytes or attributes.
            tokio::fs::remove_file(target).await?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    if cancel.is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    // Copy bytes rather than permissions from the immutable snapshot. A
    // cancelled partial copy remains untrusted under the existing checkpoint.
    super::reshoot_runner::copy_reshoot_file(source, target, cancel).await
}

/// Match the 0.7.1 per-projection feature limits. ERP preparation has its own
/// width budget; applying the ordinary-photo limit a second time would discard
/// spherical detail before matching. Native-resolution High ERP inputs keep the
/// historical 4096-pixel feature cap, independently of training resolution.
pub(super) fn collection_feature_limits(
    quality: Quality,
    panorama_width: Option<u32>,
) -> (u32, u32) {
    let preset = quality.preset();
    let max_size = panorama_width.map_or(preset.planned_sfm_max_image_size, |width| {
        width.min(match quality {
            Quality::Fast => 2048,
            Quality::Balanced => 3072,
            Quality::High => 4096,
        })
    });
    (max_size, preset.planned_sfm_max_features)
}

fn bind_collection_training_recipe(
    state: &mut PipelineStateFile,
    dataset_identity: String,
    rebuilt_work: bool,
) -> Result<()> {
    if super::moge_fallback::protects_base(state) {
        if state.brush_training.dataset_identity.as_ref() != Some(&dataset_identity) {
            return Err(SplatError::Process(
                "Saved MoGe base identity cannot be rebound".into(),
            ));
        }
        return Ok(());
    }
    if state.brush_training.resolved.is_none() {
        if state
            .generation_policy
            .and_then(|p| p.geometry_assistance_enabled)
            == Some(true)
        {
            state.brush_training.dataset_identity = Some(dataset_identity);
        }
        return Ok(());
    }
    if state.brush_training.dataset_identity.as_ref() != Some(&dataset_identity)
        && (!state.retry_cache_pending.is_empty()
            || (!rebuilt_work
                && !crate::pipeline::artifacts::validated_training_dataset_rebuild(state)))
    {
        return Err(SplatError::Process(
            "Saved training recipe is incompatible with the regenerated training dataset".into(),
        ));
    }
    // Rebinding affects provenance only: actual parameters, initialization
    // validation and consumed rescue allowances remain exactly as saved.
    state.brush_training.dataset_identity = Some(dataset_identity);
    Ok(())
}

async fn bind_training_input(state: &mut PipelineStateFile, base: &Path) -> Result<()> {
    let id = read_training_dataset_identity(base).await?;
    if super::moge_fallback::protects_base(state)
        && state.brush_training.dataset_identity.as_ref() != Some(&id)
    {
        return Err(SplatError::Process(
            "Saved MoGe base identity cannot be rebound".into(),
        ));
    }
    if state
        .brush_training
        .dataset_identity
        .as_ref()
        .is_some_and(|saved| saved != &id)
    {
        return Err(SplatError::Process(
            "Saved training recipe is incompatible with the regenerated training dataset".into(),
        ));
    }
    state.brush_training.dataset_identity = Some(id);
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FrozenReshootSourceBatch {
    id: String,
    identity: String,
    names: Vec<String>,
    projection: VideoProjection,
    #[serde(default)]
    camera_ids: Vec<u32>,
    #[serde(default)]
    panorama_records: Vec<PanoramaFrameRecord>,
    #[serde(default)]
    video: bool,
    /// Source channel presence, not the pixel format of derived training
    /// views. Optional so historical snapshot identities remain valid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    alpha_channel: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ordinary_image_preparation_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mask_preparation: Option<Box<crate::pipeline::material_masks::PreparedMaskSet>>,
    /// A legacy global Masked interpretation belongs only to that source's
    /// historical images, not to all of the child's new material.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    legacy_masked_alpha: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FrozenReshootSourceContext {
    source_identity: String,
    names: Vec<String>,
    panorama_records: Vec<PanoramaFrameRecord>,
    /// Original prepared-source boundaries are diagnostic/provenance data.
    /// Execution currently exposes the immutable source model as one fixed
    /// seed, but freezing these batches prevents continuous reshoots from
    /// losing camera/projection/source ownership information.
    #[serde(default)]
    source_batches: Vec<FrozenReshootSourceBatch>,
    #[serde(default = "default_true")]
    reshoot_eligible: bool,
    generation_policy: Option<crate::pipeline::generation_policy::GenerationPolicy>,
    configuration: Option<crate::presets::PipelineOptimizationConfig>,
    gps: Option<crate::reconstruction::gps::Checkpoint>,
    transform: crate::project::GaussianTransform,
}

fn default_true() -> bool {
    true
}

fn validate_batch_preparation(batch: &FrozenReshootSourceBatch) -> Result<()> {
    if batch
        .ordinary_image_preparation_version
        .is_some_and(|version| {
            !supported_photo_preparation(version)
                || batch.video
                || batch.projection != VideoProjection::Perspective
        })
    {
        return Err(SplatError::Process(
            "Unsupported source image preparation policy".into(),
        ));
    }
    Ok(())
}

fn frozen_source_batches(
    project: &Path,
    state: &PipelineStateFile,
    source: &SourceCheckpoint,
) -> Result<Vec<FrozenReshootSourceBatch>> {
    let saved_alpha_mode = state.brush_training.alpha_mode(
        state
            .reshoot
            .as_ref()
            .and_then(|value| value.recipe.as_ref())
            .is_some(),
    )?;
    let legacy_masked_alpha = saved_alpha_mode == Some("masked");
    let fallback = || FrozenReshootSourceBatch {
        id: source.id.clone(),
        identity: source.identity.clone(),
        names: source.names.clone(),
        projection: source.projection,
        camera_ids: source.camera_ids.clone(),
        panorama_records: source.panorama_records.clone(),
        video: source.video.is_some(),
        alpha_channel: source_alpha_channel(source),
        ordinary_image_preparation_version: source.ordinary_image_preparation_version,
        mask_preparation: source.mask_preparation.clone(),
        legacy_masked_alpha,
    };
    if source.id != "__source" {
        let batch = fallback();
        validate_batch_preparation(&batch)?;
        return Ok(vec![batch]);
    }
    // The current task's policy never describes its inherited seed. A saved
    // source snapshot, not a filename prefix or the newest global version,
    // owns the historical per-batch preparation semantics.
    if source.ordinary_image_preparation_version.is_some() {
        return Err(SplatError::Process(
            "Invalid inherited image preparation policy".into(),
        ));
    }
    let Some(identity) = state
        .reshoot
        .as_ref()
        .and_then(|value| value.snapshot_v3_identity.as_deref())
    else {
        let snapshot_recorded = state
            .reshoot
            .as_ref()
            .is_some_and(|value| value.snapshot_v3_ready);
        let manifest_exists =
            match std::fs::symlink_metadata(project.join("work/reshoot-snapshot-v3/snapshot.json"))
            {
                Ok(_) => true,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                Err(error) => return Err(error.into()),
            };
        if snapshot_recorded || manifest_exists {
            return Err(SplatError::Process(
                "Reshoot snapshot source mapping is inconsistent".into(),
            ));
        }
        return Ok(vec![fallback()]);
    };
    let root = project.join("work/reshoot-snapshot-v3");
    let manifest =
        crate::pipeline::reshoot_snapshot::load_bound_snapshot_metadata(&root, identity)?;
    let asset = manifest
        .assets
        .iter()
        .find(|asset| asset.relative_path == "source/context.json")
        .ok_or_else(|| {
            SplatError::Process("Reshoot snapshot source mapping is inconsistent".into())
        })?;
    let context_path = root.join("source/context.json");
    let metadata = std::fs::symlink_metadata(&context_path)?;
    if !metadata.file_type().is_file()
        || metadata.len() != asset.file_size
        || crate::video::panorama::fingerprint(&context_path)? != asset.sha256
    {
        return Err(SplatError::Process(
            "Reshoot snapshot source mapping is inconsistent".into(),
        ));
    }
    let context: FrozenReshootSourceContext =
        serde_json::from_slice(&std::fs::read(context_path)?)?;
    let expected = source
        .names
        .iter()
        .collect::<std::collections::BTreeSet<_>>();
    if expected.len() != source.names.len()
        || context
            .names
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            != expected
        || context.names.len() != source.names.len()
    {
        return Err(SplatError::Process(
            "Reshoot snapshot source mapping is inconsistent".into(),
        ));
    }
    if context.source_batches.is_empty() {
        // Old contexts did not record policies. They retain old copy/binary
        // semantics rather than inheriting the current task's new default.
        return Ok(vec![fallback()]);
    }
    let mut mapped = std::collections::BTreeSet::new();
    for batch in &context.source_batches {
        validate_batch_preparation(batch)?;
        if batch.names.is_empty() || batch.names.iter().any(|name| !mapped.insert(name)) {
            return Err(SplatError::Process(
                "Reshoot snapshot source mapping is inconsistent".into(),
            ));
        }
    }
    if mapped != expected {
        return Err(SplatError::Process(
            "Reshoot snapshot source mapping is inconsistent".into(),
        ));
    }
    let mut batches = context.source_batches;
    if let Some(mode) = saved_alpha_mode {
        for batch in &mut batches {
            if batch.mask_preparation.is_some() && mode == "masked" {
                return Err(SplatError::Process(
                    crate::pipeline::material_masks::IDENTITY_ERROR.into(),
                ));
            }
            batch.legacy_masked_alpha = mode == "masked";
        }
    }
    Ok(batches)
}

fn source_alpha_channel(source: &SourceCheckpoint) -> Option<bool> {
    if let Some(receipt) = &source.mask_preparation {
        // The inherited aggregate may contain legacy, independently masked
        // batches as well. Only a complete explicit batch proves a negative.
        return (receipt.effective() || source.id != "__source").then_some(receipt.effective());
    }
    if source_requires_feature_masks(source) {
        Some(true)
    } else if source
        .video
        .as_ref()
        .is_some_and(|info| !info.pixel_format.is_empty())
        || source.image_sequence.is_some()
    {
        Some(false)
    } else {
        None
    }
}

fn legacy_source_alpha_channel(state: &PipelineStateFile) -> Option<bool> {
    if state.video.as_ref().is_some_and(|info| info.has_alpha)
        || state
            .image_sequence
            .as_ref()
            .is_some_and(|info| info.has_alpha)
        || state.frames.as_ref().is_some_and(|frames| frames.has_alpha)
        || state
            .brush_training
            .geometry
            .as_ref()
            .is_some_and(|g| g.alpha_channel_restricted == Some(true))
    {
        Some(true)
    } else if state
        .video
        .as_ref()
        .is_some_and(|info| !info.pixel_format.is_empty())
        || state.image_sequence.is_some()
    {
        Some(false)
    } else {
        None
    }
}

/// A frozen receipt separates a foreground occluder from a transparent
/// target. Keep the original alpha fact in reshoot snapshots: old projects
/// used the presence of *either* kind of mask for this decision.
fn geometry_restriction(source: &SourceCheckpoint, mask_aware: bool) -> Option<bool> {
    if mask_aware {
        if let Some(receipt) = &source.mask_preparation {
            let background = receipt.removes_background();
            return (background || source.id != "__source").then_some(background);
        }
    }
    source_alpha_channel(source)
}

/// Display/inspection evidence only. Do not read source images or infer a
/// negative from an absent historical Alpha field. Generation still performs
/// the authoritative frozen-batch check before choosing its geometry recipe.
pub(crate) fn recorded_collection_alpha_channel(state: &PipelineStateFile) -> Option<bool> {
    let saved = state
        .brush_training
        .geometry
        .as_ref()
        .and_then(|geometry| geometry.alpha_channel_restricted);
    if saved == Some(true) {
        return Some(true);
    }
    if let Some(inputs) = &state.inputs {
        if inputs
            .sources
            .iter()
            .any(|source| geometry_restriction(source, inputs.mask_aware_geometry) == Some(true))
        {
            return Some(true);
        }
        if inputs.prepared
            && !inputs.sources.is_empty()
            && inputs.sources.iter().all(|source| {
                source.id != "__source"
                    && geometry_restriction(source, inputs.mask_aware_geometry) == Some(false)
                    && (source.mask_preparation.is_some()
                        || source.ordinary_image_preparation_version
                            == Some(crate::pipeline::inputs::ORDINARY_IMAGE_PREPARATION_VERSION))
            })
        {
            return Some(false);
        }
    }
    legacy_source_alpha_channel(state)
        .filter(|alpha| *alpha)
        .or(saved)
}

/// A reshoot is a new task, not a resume. A complete set of typed receipts
/// can disambiguate a previous "alpha" decision that included foreground.
pub(crate) fn reshoot_geometry_restriction(state: &PipelineStateFile) -> Option<bool> {
    if let Some(inputs) = &state.inputs {
        if inputs.prepared
            && !inputs.sources.is_empty()
            && inputs.sources.iter().all(|source| {
                source.mask_preparation.as_ref().is_some_and(|m| {
                    !source.names.is_empty()
                        && source.names.iter().all(|name| m.views.contains_key(name))
                })
            })
        {
            return Some(inputs.sources.iter().any(|source| {
                source
                    .mask_preparation
                    .as_ref()
                    .is_some_and(|m| m.removes_background())
            }));
        }
    }
    recorded_collection_alpha_channel(state)
}

/// Only trusted frozen ancestry can establish the old per-view Masked mode.
/// Never impose that mode globally on newly supplied background/foreground.
pub(super) fn inherited_masked_names(
    project: &Path,
    state: &PipelineStateFile,
) -> Result<std::collections::BTreeSet<String>> {
    let mut names = std::collections::BTreeSet::new();
    if state
        .brush_training
        .alpha_mode(
            state
                .reshoot
                .as_ref()
                .and_then(|s| s.recipe.as_ref())
                .is_some(),
        )?
        .is_some()
    {
        // Existing global-mode runs retain their saved launch behavior.
        return Ok(names);
    }
    if let Some(inputs) = &state.inputs {
        for source in inputs
            .sources
            .iter()
            .filter(|source| source.id == "__source")
        {
            for batch in frozen_source_batches(project, state, source)? {
                if batch.legacy_masked_alpha {
                    if batch.mask_preparation.is_some() {
                        return Err(SplatError::Process(
                            crate::pipeline::material_masks::IDENTITY_ERROR.into(),
                        ));
                    }
                    names.extend(batch.names);
                }
            }
        }
    }
    Ok(names)
}

fn batch_alpha_channel(
    batch: &FrozenReshootSourceBatch,
    frames: &Path,
    masks: &Path,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<bool> {
    if let Some(alpha) = batch.alpha_channel {
        return Ok(alpha);
    }
    // Historical snapshots may lack the original channel metadata. Only
    // inspect the frozen source frames and their own masks, never the RGBA
    // cube faces or undistorted training derivatives.
    for name in &batch.names {
        crate::reconstruction::geometry::cancelled(cancel)?;
        let image = crate::reconstruction::direct_input::image_path(frames, name)?;
        if crate::video::image_projection::inspect(&image)?.alpha {
            return Ok(true);
        }
        let mask_name = format!("{name}.png");
        match std::fs::symlink_metadata(masks.join(&mask_name)) {
            Ok(_) => {
                crate::reconstruction::direct_input::image_path(masks, &mask_name)?;
                return Ok(true);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(false)
}

pub(super) fn collection_has_alpha_channel(
    paths: &ProjectPaths,
    state: &PipelineStateFile,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<bool> {
    let inputs = state.inputs.as_ref().ok_or_else(|| {
        SplatError::Process("Missing source metadata for geometry assistance".into())
    })?;
    for source in &inputs.sources {
        crate::reconstruction::geometry::cancelled(cancel)?;
        if geometry_restriction(source, inputs.mask_aware_geometry) == Some(true) {
            return Ok(true);
        }
        for batch in frozen_source_batches(&paths.project, state, source)? {
            if inputs.mask_aware_geometry {
                if let Some(receipt) = &batch.mask_preparation {
                    if receipt.removes_background() {
                        return Ok(true);
                    }
                    continue;
                }
            }
            if batch_alpha_channel(&batch, &paths.frames, &paths.masks, cancel)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(super) fn source_preparation_policies(
    project: &Path,
    state: &PipelineStateFile,
) -> Result<std::collections::BTreeMap<String, Option<u32>>> {
    let mut policies = std::collections::BTreeMap::new();
    if let Some(inputs) = &state.inputs {
        if inputs.ordinary_image_preparation_version != state.ordinary_image_preparation_version
            || inputs
                .ordinary_image_preparation_version
                .is_some_and(|version| !supported_photo_preparation(version))
        {
            return Err(SplatError::Process(
                "Unsupported source image preparation policy".into(),
            ));
        }
        for source in &inputs.sources {
            if source.id != "__source"
                && source.ordinary_image_preparation_version.is_some()
                && source.ordinary_image_preparation_version
                    != inputs.ordinary_image_preparation_version
            {
                return Err(SplatError::Process(
                    "Unsupported source image preparation policy".into(),
                ));
            }
            for batch in frozen_source_batches(project, state, source)? {
                for name in batch.names {
                    crate::reconstruction::direct_input::image_path(
                        &project.join("work/frames"),
                        &name,
                    )?;
                    if policies
                        .insert(name, batch.ordinary_image_preparation_version)
                        .is_some()
                    {
                        return Err(SplatError::Process(
                            "Prepared image names are unsafe or duplicated".into(),
                        ));
                    }
                }
            }
        }
    } else {
        if state
            .ordinary_image_preparation_version
            .is_some_and(|version| !supported_photo_preparation(version))
        {
            return Err(SplatError::Process(
                "Unsupported source image preparation policy".into(),
            ));
        }
        let policy = (state.input_type == ProjectInputType::Images
            && state.panorama.is_none()
            && state.video_projection == VideoProjection::Perspective)
            .then_some(state.ordinary_image_preparation_version)
            .flatten();
        for path in crate::video::list_images(&project.join("work/frames"))? {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| SplatError::InvalidPath(path.clone()))?;
            policies.insert(name.to_owned(), policy);
        }
    }
    Ok(policies)
}

pub(super) struct FrozenReshootSource {
    manifest: crate::pipeline::reshoot_snapshot::ReshootSnapshotV3,
    context: FrozenReshootSourceContext,
    frames: PathBuf,
    colmap_frames: PathBuf,
    masks: PathBuf,
    foreground_masks: PathBuf,
    database: PathBuf,
    model: PathBuf,
}

impl PipelineRunner {
    pub(super) async fn ensure_reshoot_snapshot_v3(
        &self,
        paths: &ProjectPaths,
        metadata: &mut ProjectMetadata,
        state: &mut PipelineStateFile,
    ) -> Result<FrozenReshootSource> {
        self.events.source(Some("__source"));
        let _source_check =
            self.application_activity(PipelineStage::ExtractingFrames, "正在检查可复用结果", None);
        use crate::pipeline::reshoot_snapshot::{
            verify_snapshot_observed, ReshootSnapshotBuilder, SnapshotAssetInput,
            SnapshotAssetRole, RESHOOT_SNAPSHOT_MANIFEST,
        };

        let provenance = metadata
            .reshoot
            .as_ref()
            .ok_or_else(|| SplatError::Process("Missing reshoot provenance".into()))?;
        let snapshot_root = paths.work.join("reshoot-snapshot-v3");
        let manifest_path = snapshot_root.join(RESHOOT_SNAPSHOT_MANIFEST);
        let manifest = if manifest_path.is_file() {
            let root = snapshot_root.clone();
            let activity = self.application_activity(
                PipelineStage::ExtractingFrames,
                "正在检查可复用结果",
                None,
            );
            let cancellation = self.process_manager.child_token();
            let snapshot = crate::presets::spawn_pipeline_blocking(move || {
                let result = verify_snapshot_observed(
                    &root,
                    &cancellation,
                    Some(&|current, total| activity.update(current, total)),
                );
                if result.is_ok() {
                    activity.finish();
                }
                result
            })
            .await
            .map_err(|error| SplatError::Process(error.to_string()))??;
            if snapshot.source_project_id != Some(provenance.source_project_id)
                || state
                    .reshoot
                    .as_ref()
                    .and_then(|value| value.snapshot_v3_identity.as_ref())
                    .is_some_and(|identity| identity != &snapshot.content_identity)
            {
                return Err(SplatError::Process(
                    "Reshoot source snapshot identity changed".into(),
                ));
            }
            snapshot
        } else {
            self.authorize_reshoot_source(provenance.source_project_id)
                .await?;
            let source = Box::pin(super::reshoot_runner::source_assets(
                provenance.source_project_id,
            ))
            .await?;
            let source_identity = super::reshoot_runner::source_identity(&source)?;
            let expected = state
                .reshoot
                .as_ref()
                .and_then(|value| value.recipe.as_ref())
                .map(|recipe| recipe.options.source_identity.as_str())
                .ok_or_else(|| SplatError::Process("Missing reshoot recipe".into()))?;
            if source_identity != expected {
                return Err(SplatError::Process("INPUT_CHANGED".into()));
            }

            let mut names = source.names.clone();
            let mut seen = HashSet::new();
            names.retain(|name| seen.insert(name.clone()));
            if names.is_empty() {
                return Err(SplatError::Process(
                    "Reshoot source contains no prepared images".into(),
                ));
            }
            let panorama_records = source
                .state
                .as_ref()
                .and_then(|state| state.inputs.as_ref())
                .map(|inputs| {
                    inputs
                        .sources
                        .iter()
                        .flat_map(|source| source.panorama_records.clone())
                        .collect::<Vec<_>>()
                })
                .filter(|records| !records.is_empty())
                .or_else(|| {
                    source
                        .state
                        .as_ref()
                        .and_then(|state| state.reshoot.as_ref())
                        .and_then(|value| value.recipe.as_ref())
                        .map(|recipe| recipe.panorama_frames.clone())
                })
                .unwrap_or_default();
            let source_model_has_erp = read_model(&source.model)?
                .cameras
                .iter()
                .any(|camera| camera.model_id == 17);
            let source_reshoot_eligible = source
                .state
                .as_ref()
                .and_then(|state| state.inputs.as_ref())
                .is_none_or(|inputs| inputs.reshoot_eligible);
            let mut source_batches = Vec::new();
            if let Some(source_state) = &source.state {
                if let Some(inputs) = &source_state.inputs {
                    for batch in &inputs.sources {
                        source_batches.extend(frozen_source_batches(
                            &source.root,
                            source_state,
                            batch,
                        )?);
                    }
                }
            }
            if source_batches.is_empty() {
                source_batches.push(FrozenReshootSourceBatch {
                    id: "__source".into(),
                    identity: source_identity.clone(),
                    names: names.clone(),
                    projection: if source_model_has_erp {
                        VideoProjection::Equirectangular
                    } else {
                        VideoProjection::Perspective
                    },
                    camera_ids: Vec::new(),
                    panorama_records: panorama_records.clone(),
                    video: source.metadata.input_type == ProjectInputType::Video,
                    alpha_channel: source.state.as_ref().and_then(legacy_source_alpha_channel),
                    ordinary_image_preparation_version: source
                        .state
                        .as_ref()
                        .and_then(|state| state.ordinary_image_preparation_version)
                        .filter(|_| {
                            source.metadata.input_type == ProjectInputType::Images
                                && !source_model_has_erp
                        }),
                    mask_preparation: None,
                    legacy_masked_alpha: source
                        .state
                        .as_ref()
                        .map(|state| {
                            state.brush_training.alpha_mode(
                                state
                                    .reshoot
                                    .as_ref()
                                    .and_then(|value| value.recipe.as_ref())
                                    .is_some(),
                            )
                        })
                        .transpose()?
                        .flatten()
                        == Some("masked"),
                });
            }
            let foreground = source.foreground_root();
            let mut expected_foreground = std::collections::BTreeMap::new();
            for batch in &source_batches {
                if let Some(receipt) = &batch.mask_preparation {
                    receipt.validate(
                        &source.images,
                        &source.colmap_images,
                        &source.masks,
                        &foreground,
                        &self.process_manager.child_token(),
                    )?;
                    for (name, digest) in receipt.foreground() {
                        if expected_foreground.insert(name, digest).is_some() {
                            return Err(SplatError::Process(
                                crate::pipeline::material_masks::PAIRING_ERROR.into(),
                            ));
                        }
                    }
                }
            }
            if crate::pipeline::material_masks::foreground_inventory(
                &foreground,
                &source.images,
                &self.process_manager.child_token(),
            )? != expected_foreground
            {
                return Err(SplatError::Process(
                    crate::pipeline::material_masks::IDENTITY_ERROR.into(),
                ));
            }
            let frames = source.images.clone();
            let masks = source.masks.clone();
            let cancel = self.process_manager.child_token();
            source_batches = crate::pipeline::geometry_supervision::blocking(move || {
                for batch in &mut source_batches {
                    validate_batch_preparation(batch)?;
                    batch.alpha_channel =
                        Some(batch_alpha_channel(batch, &frames, &masks, &cancel)?);
                }
                Ok(source_batches)
            })
            .await?;
            let context = FrozenReshootSourceContext {
                source_identity: source_identity.clone(),
                names: names.clone(),
                panorama_records,
                source_batches,
                reshoot_eligible: source_reshoot_eligible,
                generation_policy: source
                    .state
                    .as_ref()
                    .and_then(|state| state.generation_policy),
                configuration: source
                    .state
                    .as_ref()
                    .and_then(|state| state.configuration.clone()),
                gps: source.state.as_ref().and_then(|state| state.gps.clone()),
                transform: source.metadata.transform,
            };
            let context_source = paths.work.join(format!(
                ".reshoot-snapshot-context-{}.json",
                uuid::Uuid::new_v4()
            ));
            crate::project::manager::atomic_write_json(&context_source, &context).await?;

            let coordinate_frame_id = source
                .state
                .as_ref()
                .and_then(|state| state.gps.as_ref())
                .and_then(|gps| gps.output_identity.clone())
                .unwrap_or_else(|| source_identity.clone());
            let mut builder = ReshootSnapshotBuilder::new(&snapshot_root)
                .source_project_id(provenance.source_project_id)
                .coordinate_frame_id(coordinate_frame_id)
                .model(&source.model)
                .database(&source.database)
                .asset(SnapshotAssetInput {
                    role: SnapshotAssetRole::Other,
                    source: context_source.clone(),
                    relative_path: PathBuf::from("source/context.json"),
                });
            let mut effective_seed = None;
            if let Some(ply) = catalog::project_model_path(&source.root, &source.metadata)
                .filter(|_| source.metadata.imported.is_none())
                .filter(|path| inspect_gaussian_ply(path).is_ok())
            {
                let warm = state
                    .reshoot
                    .as_ref()
                    .and_then(|r| r.recipe.as_ref())
                    .is_some_and(|r| {
                        r.actual.training == crate::pipeline::reshoot::TrainingMode::Warm
                    });
                if let Some(geometry) =
                    catalog::geometry_publication(&source.root)?.filter(|_| warm)
                {
                    let root = source.root.clone();
                    let editing = source.metadata.editing;
                    let transform = source.metadata.transform;
                    let destination = paths.work.join(format!(
                        ".reshoot-geometry-init-{}.ply",
                        uuid::Uuid::new_v4()
                    ));
                    let target = destination.clone();
                    let token = self.process_manager.child_token();
                    crate::presets::spawn_pipeline_blocking(move||{
                        let (raw,_)=geometry.verify(&root,&token)?;let editing=editing.validate(geometry.raw_count)?;
                        let mask=catalog::effective_edit_mask(&root,editing)?;
                        crate::reconstruction::splat_transform::geometry_culling::filter_saved_edits(&raw,&target,transform,editing.crop,mask,&token)
                    }).await.map_err(|e|SplatError::Process(e.to_string()))??;
                    if super::reshoot_runner::source_identity(&source)? != source_identity {
                        return Err(SplatError::Process("INPUT_CHANGED".into()));
                    }
                    builder = builder.source_ply(destination.clone());
                    effective_seed = Some(destination);
                } else {
                    builder = builder.source_ply(ply);
                }
            }
            for name in &names {
                let frame = crate::reconstruction::direct_input::image_path(&source.images, name)?;
                let colmap_frame =
                    crate::reconstruction::direct_input::image_path(&source.colmap_images, name)?;
                builder = builder
                    .asset(SnapshotAssetInput {
                        role: SnapshotAssetRole::Image,
                        source: frame,
                        relative_path: PathBuf::from("frames").join(name),
                    })
                    .asset(SnapshotAssetInput {
                        role: SnapshotAssetRole::Other,
                        source: colmap_frame,
                        relative_path: PathBuf::from("colmap_frames").join(name),
                    });
                let mask = source.masks.join(format!("{name}.png"));
                if mask.is_file() {
                    builder = builder.mask(mask, format!("{name}.png"));
                }
                if expected_foreground.contains_key(name) {
                    builder = builder.asset(SnapshotAssetInput {
                        role: SnapshotAssetRole::Mask,
                        source: foreground.join(format!("{name}.png")),
                        relative_path: PathBuf::from("foreground_masks")
                            .join(format!("{name}.png")),
                    });
                }
            }
            let gps_manifest = source.root.join("work/gps/manifest.json");
            if gps_manifest.is_file() {
                builder = builder.asset(SnapshotAssetInput {
                    role: SnapshotAssetRole::Gps,
                    source: gps_manifest,
                    relative_path: PathBuf::from("gps/manifest.json"),
                });
            }
            let activity = self.application_activity(
                PipelineStage::ExtractingFrames,
                "正在准备原项目文件",
                None,
            );
            let result = builder
                .build_observed(
                    &self.process_manager.child_token(),
                    Some(&|current, total| activity.update(current, total)),
                )
                .await;
            if result.is_ok() {
                activity.finish();
            }
            let _ = tokio::fs::remove_file(context_source).await;
            if let Some(seed) = effective_seed {
                let _ = tokio::fs::remove_file(seed).await;
            }
            result?
        };

        let context: FrozenReshootSourceContext = serde_json::from_slice(
            &tokio::fs::read(snapshot_root.join("source/context.json")).await?,
        )?;
        let mut expected_foreground = std::collections::BTreeMap::new();
        for batch in &context.source_batches {
            if let Some(receipt) = &batch.mask_preparation {
                receipt.validate(
                    &snapshot_root.join("frames"),
                    &snapshot_root.join("colmap_frames"),
                    &snapshot_root.join("masks"),
                    &snapshot_root.join("foreground_masks"),
                    &self.process_manager.child_token(),
                )?;
                for (name, digest) in receipt.foreground() {
                    if expected_foreground.insert(name, digest).is_some() {
                        return Err(SplatError::Process(
                            crate::pipeline::material_masks::PAIRING_ERROR.into(),
                        ));
                    }
                }
            }
        }
        if crate::pipeline::material_masks::foreground_inventory(
            &snapshot_root.join("foreground_masks"),
            &snapshot_root.join("frames"),
            &self.process_manager.child_token(),
        )? != expected_foreground
        {
            return Err(SplatError::Process(
                crate::pipeline::material_masks::IDENTITY_ERROR.into(),
            ));
        }
        if !context.reshoot_eligible {
            return Err(SplatError::Process(
                "Reshoot snapshot is not eligible for reusable reconstruction".into(),
            ));
        }
        if !context.source_batches.is_empty() {
            let mapped = context
                .source_batches
                .iter()
                .flat_map(|batch| batch.names.iter().cloned())
                .collect::<HashSet<_>>();
            let expected = context.names.iter().cloned().collect::<HashSet<_>>();
            if mapped != expected {
                return Err(SplatError::Process(
                    "Reshoot snapshot source mapping is inconsistent".into(),
                ));
            }
        }
        if state
            .reshoot
            .as_ref()
            .and_then(|value| value.recipe.as_ref())
            .is_some_and(|recipe| recipe.options.source_identity != context.source_identity)
        {
            return Err(SplatError::Process(
                "Reshoot snapshot does not match the saved source identity".into(),
            ));
        }
        if let Some(reshoot) = state.reshoot.as_mut() {
            reshoot.snapshot_v3_identity = Some(manifest.content_identity.clone());
            reshoot.snapshot_v3_ready = true;
            if let Some(recipe) = reshoot.recipe.as_mut() {
                let hash = manifest.source_ply.as_ref().map(|ply| &ply.sha256);
                if recipe
                    .init_sha256
                    .as_ref()
                    .is_some_and(|saved| Some(saved) != hash)
                    || recipe
                        .init_georeference
                        .as_ref()
                        .is_some_and(|saved| saved != &manifest.coordinate_frame_id)
                    || (recipe.actual.training == crate::pipeline::reshoot::TrainingMode::Warm
                        && (state.brush_training.resolved.is_some()
                            || state
                                .inputs
                                .as_ref()
                                .is_some_and(|inputs| inputs.execution_plan.is_some()))
                        && (hash.is_none()
                            || recipe.init_sha256.is_none()
                            || recipe.init_georeference.is_none()))
                {
                    return Err(SplatError::Process(
                        "Warm reshoot initialization no longer matches its immutable snapshot"
                            .into(),
                    ));
                }
                recipe.init_georeference = Some(manifest.coordinate_frame_id.clone());
                recipe.init_sha256 = manifest.source_ply.as_ref().map(|ply| ply.sha256.clone());
                if manifest.source_ply.is_none()
                    && recipe.actual.training == crate::pipeline::reshoot::TrainingMode::Warm
                {
                    recipe.initial.training = crate::pipeline::reshoot::TrainingMode::Cold;
                    recipe.actual.training = crate::pipeline::reshoot::TrainingMode::Cold;
                }
            }
        }
        let source_ply = manifest
            .source_ply
            .as_ref()
            .map(|ply| snapshot_root.join(&ply.relative_path));
        if let (Some(provenance), Some(source_ply)) = (metadata.reshoot.as_mut(), &source_ply) {
            provenance.source_final_ply = source_ply.clone();
        }
        Ok(FrozenReshootSource {
            frames: snapshot_root.join("frames"),
            colmap_frames: snapshot_root.join("colmap_frames"),
            masks: snapshot_root.join("masks"),
            foreground_masks: snapshot_root.join("foreground_masks"),
            database: snapshot_root.join("colmap/database.db"),
            model: snapshot_root.join("colmap/sparse"),
            manifest,
            context,
        })
    }

    #[cfg(test)]
    pub(super) async fn prepare_inputs_retry(
        &self,
        manager: &ProjectManager,
        paths: &ProjectPaths,
        state: &mut PipelineStateFile,
        _policy: Option<crate::pipeline::generation_policy::GenerationPolicy>,
    ) -> Result<()> {
        self.prepare_continuation(manager, paths, state).await
    }
    pub(super) async fn generate_inputs(
        &self,
        manager: ProjectManager,
        mut inputs: GenerationInputs,
        quality: Quality,
        source_id: Option<uuid::Uuid>,
    ) -> Result<PipelineResult> {
        self.authorize_external_inputs(&inputs)?;
        inputs = inputs.canonicalized()?;
        if self.stage_control.agent_review
            && matches!(&inputs, GenerationInputs::Colmap { input }
                if input.masks.as_deref().is_some_and(|m| m.uses_ai()))
        {
            return Err(SplatError::Process("UNSUPPORTED_INPUT".into()));
        }
        if source_id.is_some() && matches!(&inputs, GenerationInputs::Colmap { .. }) {
            return Err(SplatError::Process(
                "补拍暂不支持导入 COLMAP 重建结果，请添加视频或图片。".into(),
            ));
        }
        let manager = manager.with_creation_intent(self.creation_intent.clone());
        #[cfg(feature = "e2e")]
        crate::testing::lifecycle::run(self.execution_run_id, "analysis", "entered").await?;
        crate::pipeline::inputs::validate_for_camera_policy(
            &self.engines,
            &inputs,
            quality,
            self.policy().unwrap_or_default(),
            self.camera_grouping_policy_version(),
            source_id.is_some(),
        )
        .await?;
        inputs.authorized_paths()?;
        #[cfg(feature = "e2e")]
        crate::testing::lifecycle::run(self.execution_run_id, "analysis", "written").await?;
        match &mut inputs {
            GenerationInputs::Materials { items } => {
                for item in items {
                    let a = inspect_material(
                        &self.engines,
                        item,
                        quality,
                        self.policy().unwrap_or_default(),
                    )
                    .await?;
                    if item.identity.as_ref().is_some_and(|i| i != &a.identity) {
                        return Err(SplatError::Process("INPUT_CHANGED".into()));
                    }
                    item.projection = projection(item, &a)?;
                    if source_id.is_some()
                        && item.projection == VideoProjection::Perspective
                        && item.camera_relation.is_none()
                    {
                        return Err(SplatError::Process("CONFIRMATION_REQUIRED".into()));
                    }
                    item.identity = Some(a.identity);
                }
            }
            GenerationInputs::Colmap { input } => {
                let a = crate::reconstruction::direct_input::inspect(input)?;
                input.identity = Some(a.identity);
            }
        }
        self.stage_control.overrides.check_request(
            &inputs,
            self.policy().unwrap_or_default(),
            source_id.is_some(),
        )?;
        let acceleration = self.verify_pipeline_engines().await?;
        self.events.acceleration(acceleration.clone());
        let (paths, mut metadata) = manager.create_collection(quality, inputs).await?;
        metadata.workspace_task_id = self.workspace_task_id;
        let mut state = manager.read_state(&paths.state).await?;
        self.save_hardware_plan(&mut state)?;
        state.generation_policy = Some(self.policy().unwrap_or_default());
        state.planner_enabled = true;
        state.camera_grouping_policy_version = self.camera_grouping_policy_version();
        state.ordinary_image_preparation_version = self.ordinary_image_preparation_version();
        if let Some(checkpoint) = state.inputs.as_mut() {
            let hash_prepared = (self.stage_control.stop_after.is_some()
                || self.stage_control.agent_review)
                && source_id.is_none()
                && stage_control::candidates::photo_request(&checkpoint.request);
            if hash_prepared
                || self.stage_control.agent_review
                || !self.stage_control.overrides.is_empty()
            {
                let control = checkpoint
                    .stage_control
                    .get_or_insert_with(Default::default);
                control.hash_prepared = hash_prepared;
                control.overrides = self.stage_control.overrides;
                if self.stage_control.agent_review {
                    control.review = Some(Default::default());
                }
            }
            checkpoint.mask_aware_geometry = true;
            if source_id.is_none() {
                // Brush 1.3 sorts by camera Z, not ray distance. Near the
                // 90-degree rim a farther splat can occlude a nearer one
                // even with correct fisheye projection. Keep both optical
                // centres and use forward-facing views on both routes.
                checkpoint.insv_rig = insv_rig::plan(&checkpoint.request, true)?;
            }
            checkpoint.camera_grouping_policy_version = state.camera_grouping_policy_version;
            checkpoint.ordinary_image_preparation_version =
                state.ordinary_image_preparation_version;
        }
        if let Some(InputCheckpoint {
            request: GenerationInputs::Materials { items },
            ..
        }) = &state.inputs
        {
            if items.len() == 1 {
                let a = inspect_material(
                    &self.engines,
                    &items[0],
                    quality,
                    state.generation_policy.unwrap(),
                )
                .await?;
                state.video = a.video;
                state.image_sequence = a.image_sequence;
            }
        }
        if let Some(id) = source_id {
            use crate::pipeline::reshoot::*;
            self.authorize_reshoot_source(id).await?;
            let source = Box::pin(super::reshoot_runner::source_assets(id)).await?;
            let mut options = self
                .reshoot_options
                .clone()
                .ok_or_else(|| SplatError::Process("CONFIRMATION_REQUIRED".into()))?;
            if super::reshoot_runner::source_identity(&source)? != options.source_identity {
                return Err(SplatError::Process("INPUT_CHANGED".into()));
            }
            options.allow_fallback = state.generation_policy.unwrap().auto_retry_enabled;
            let plan =
                ReshootPlan::resolve(options.condition, true, source.metadata.imported.is_none());
            metadata.name = reshoot_project_name(&source.metadata.name);
            metadata.transform = source.metadata.transform;
            metadata.reshoot = Some(ReshootProvenance {
                source_project_id: id,
                source_project_path: source.root.clone(),
                source_final_ply: catalog::project_model_path(&source.root, &source.metadata)
                    .unwrap_or_else(|| source.root.join("final.ply")),
                reshoot_source_path: metadata.source_path.clone(),
                camera_id: 0,
                camera_model: String::new(),
                width: 0,
                height: 0,
                has_alpha: false,
                mask_count: 0,
                source_image_count: source.names.len() as u64,
                reshoot_frame_count: 0,
                registered_reshoot_count: 0,
            });
            state.reshoot = Some(ReshootState {
                recipe: Some(ReshootRecipe {
                    version: RECIPE_VERSION,
                    normal_parameters_version: Some(1),
                    camera_assignment: None,
                    options,
                    initial: plan,
                    actual: plan,
                    batch_id: paths.id.simple().to_string(),
                    reconstruction_fallbacks: 0,
                    training_fallbacks: 0,
                    expanded_matching: false,
                    source_names: vec![],
                    new_names: vec![],
                    warm_parameters: None,
                    init_sha256: None,
                    init_georeference: None,
                    stored_input_identity: None,
                    panorama_frames: vec![],
                }),
                ..Default::default()
            });
        }
        manager.write_metadata(&paths.metadata, &metadata).await?;
        state.configuration = Some((*crate::presets::pipeline_optimization_config()).clone());
        manager.write_state(&paths.state, &state).await?;
        Box::pin(self.execute_project(manager, paths, &mut metadata, state, &acceleration)).await
    }

    pub(super) async fn run_inputs(
        &self,
        manager: &ProjectManager,
        paths: &ProjectPaths,
        metadata: &mut ProjectMetadata,
        state: PipelineStateFile,
        acceleration: &crate::engines::ColmapAccelerationStatus,
    ) -> Result<PipelineResult> {
        Box::pin(self.run_inputs_with_reconstruction(
            manager,
            paths,
            metadata,
            state,
            acceleration,
            None,
            None,
            false,
        ))
        .await
    }

    /// Compatibility adapters may supply a reconstruction that has already
    /// been reconciled in this invocation. Everything after it still uses the
    /// same scheduler, training and publication path.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_inputs_after_reconstruction(
        &self,
        manager: &ProjectManager,
        paths: &ProjectPaths,
        metadata: &mut ProjectMetadata,
        state: PipelineStateFile,
        acceleration: &crate::engines::ColmapAccelerationStatus,
        model: PathBuf,
        report: ReconstructionReport,
        warning: Option<String>,
    ) -> Result<PipelineResult> {
        Box::pin(self.run_inputs_with_reconstruction(
            manager,
            paths,
            metadata,
            state,
            acceleration,
            Some((model, report, warning)),
            None,
            false,
        ))
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_inputs_with_reconstruction(
        &self,
        manager: &ProjectManager,
        paths: &ProjectPaths,
        metadata: &mut ProjectMetadata,
        mut state: PipelineStateFile,
        acceleration: &crate::engines::ColmapAccelerationStatus,
        mut reconstruction: Option<(PathBuf, ReconstructionReport, Option<String>)>,
        mut training_dataset: Option<super::input_dataset::Dataset>,
        reconstruction_only: bool,
    ) -> Result<PipelineResult> {
        let mut checkpoint = state
            .inputs
            .clone()
            .ok_or_else(|| SplatError::Process("Missing input checkpoint".into()))?;
        let policy = state.generation_policy.ok_or_else(|| {
            SplatError::Process("Missing saved generation policy for the shared work order".into())
        })?;
        let authority = paths.colmap.join("authoritative");
        let mut frozen_source = if metadata.reshoot.is_some() {
            Some(Box::pin(self.ensure_reshoot_snapshot_v3(paths, metadata, &mut state)).await?)
        } else {
            None
        };
        if checkpoint.execution_plan.is_none() {
            if let Some(frozen) = frozen_source.as_ref() {
                let recipe = state
                    .reshoot
                    .as_mut()
                    .and_then(|value| value.recipe.as_mut())
                    .ok_or_else(|| SplatError::Process("Missing reshoot recipe".into()))?;
                checkpoint.execution_plan =
                    Some(crate::pipeline::execution_plan::ExecutionPlan::reshoot(
                        recipe,
                        crate::pipeline::execution_plan::SnapshotModel {
                            relative_path: PathBuf::from("reshoot-snapshot-v3/colmap/sparse"),
                            sha256: frozen.manifest.content_identity.clone(),
                            coordinate_frame_id: frozen.manifest.coordinate_frame_id.clone(),
                            has_erp: frozen.manifest.has_erp,
                            fixed_images: frozen
                                .manifest
                                .registered_images
                                .iter()
                                .map(|image| image.id)
                                .collect(),
                            fixed_cameras: frozen
                                .manifest
                                .cameras
                                .iter()
                                .map(|camera| camera.id)
                                .collect(),
                        },
                    ));
                state.inputs = Some(checkpoint.clone());
                manager.write_state(&paths.state, &state).await?;
                manager.write_metadata(&paths.metadata, metadata).await?;
            } else {
                checkpoint.execution_plan =
                    Some(crate::pipeline::execution_plan::ExecutionPlan::normal());
            }
        }
        use crate::pipeline::work_order::{next_action, GenerationAction, Readiness};
        let mut rebuilt_work = false;
        let preserve_moge_base = super::moge_fallback::protects_base(&state);
        // The final model is immutable across prepare/train in this call.
        // New invocations and new reconstructions always validate afresh.
        let mut connection_validated = false;
        // A reviewed Bridge adopts a private, complete mask generation.
        // Keep that path choice local to this work order.
        let mut active_paths = paths.clone();
        'work_order: loop {
            let paths = &active_paths;
            if self.process_manager.child_token().is_cancelled() {
                return Err(SplatError::Cancelled);
            }
            let mut names = checkpoint
                .sources
                .iter()
                .flat_map(|s| s.names.clone())
                .collect::<Vec<_>>();
            let completed_candidate = state
                .brush_complete
                .then(|| collection_candidate(paths, &state))
                .flatten();
            let ready = Readiness {
                reconstruction: reconstruction.is_some(),
                training_dataset: training_dataset.is_some(),
                candidate: completed_candidate.is_some(),
            };
            self.events.source(None);
            let erp = checkpoint
                .sources
                .iter()
                .any(|source| source.projection == VideoProjection::Equirectangular)
                || checkpoint
                    .execution_plan
                    .as_ref()
                    .is_some_and(|plan| plan.source_has_erp);
            self.events
                .panorama_phase
                .store(u64::from(erp), Ordering::Relaxed);
            self.events.panorama_images.store(
                checkpoint
                    .sources
                    .iter()
                    .all(|source| source.video.is_none()),
                Ordering::Relaxed,
            );
            let action = next_action(&state, ready);
            if reconstruction_only {
                match action {
                    GenerationAction::PrepareTraining => {
                        // Reconciliation already saved the final model and its
                        // adoption evidence in this candidate's private state.
                        return Err(SplatError::StageStopped(
                            CompletedStep::Reconstruction.name().into(),
                        ));
                    }
                    GenerationAction::ExtractFeatures
                    | GenerationAction::MatchImages
                    | GenerationAction::Reconstruct
                    | GenerationAction::ReconcileReconstruction => {}
                    _ => return Err(stage_control::invalid_artifact()),
                }
            }
            // All predecessors here have passed artifact validation and an
            // atomic state write, or were just verified during continuation.
            if let Some(step) = action.previous_checkpoint() {
                if self.stage_control.reached(step)
                    && matches!(
                        step,
                        CompletedStep::Reconstruction | CompletedStep::TrainingDataset
                    )
                    && state.reshoot.is_none()
                {
                    if let (Some(inputs), Some((_, report, _))) =
                        (state.inputs.as_mut(), reconstruction.as_ref())
                    {
                        inputs
                            .stage_control
                            .get_or_insert_with(Default::default)
                            .waiting_sparse_points = Some(report.points_3d);
                    }
                }
                self.stage_boundary(manager, paths, metadata, &mut state, step)
                    .await?;
                // The scheduler keeps a working input clone across actions.
                // Retain the decision for this exact reconciled model.
                if self.stage_control.agent_review {
                    checkpoint.stage_control.clone_from(
                        &state
                            .inputs
                            .as_ref()
                            .ok_or_else(stage_control::invalid_artifact)?
                            .stage_control,
                    );
                }
            }
            #[cfg(windows)]
            if metadata.reshoot.is_none()
                && !ready.reconstruction
                && matches!(
                    action,
                    GenerationAction::ExtractFeatures
                        | GenerationAction::MatchImages
                        | GenerationAction::Reconstruct
                )
            {
                let geometry = state.brush_training.geometry.as_ref().map_or(
                    policy.geometry_assistance_enabled == Some(true),
                    |checkpoint| checkpoint.active(),
                );
                Box::pin(self.preflight_new_undistortion_paths(
                    paths,
                    &checkpoint.sources,
                    geometry,
                ))
                .await?;
            }
            match action {
                // Input preparation has its own large set of per-material
                // futures. Drop its poll frame before entering Bridge or BA.
                GenerationAction::PrepareInputs => Box::pin(async {
                    connection_validated = false;
                    rebuilt_work = true;
                    self.authorize_external_inputs(&checkpoint.request)?;
                    checkpoint.request.check_identities()?;
                    self.events
                        .stage(PipelineStage::ExtractingFrames, 0., "正在准备训练图片");
                    let request = checkpoint.request.clone();
                    match &request {
                        GenerationInputs::Colmap { input } => {
                            let info = crate::reconstruction::direct_input::inspect(input)?;
                            let model = read_model(&input.model)?;
                            for image in &model.images {
                                let source = crate::reconstruction::direct_input::image_path(
                                    &input.images,
                                    &image.pose.name,
                                )?;
                                let target = paths.frames.join(&image.pose.name);
                                tokio::fs::create_dir_all(target.parent().unwrap()).await?;
                                tokio::fs::copy(&source, &target).await?;
                                let rgb = paths.colmap_frames.join(&image.pose.name);
                                tokio::fs::create_dir_all(rgb.parent().unwrap()).await?;
                                tokio::fs::copy(source, rgb).await?;
                            }
                            model.write(&authority)?;
                            checkpoint.imported_reconstruction = true;
                            checkpoint.reshoot_eligible = info.reshoot_eligible;
                            if info.reshoot_eligible {
                                if let Some(db) = &input.database {
                                    tokio::fs::copy(db, paths.colmap.join("database.db")).await?;
                                }
                            }
                            let mut names = model
                                .images
                                .iter()
                                .map(|i| i.pose.name.clone())
                                .collect::<Vec<_>>();
                            names.sort();
                            let records = names
                                .iter()
                                .enumerate()
                                .map(|(i, name)| PanoramaFrameRecord {
                                    prepared_name: name.clone(),
                                    batch_id: "imported".into(),
                                    source_name: name.clone(),
                                    source_sha256: String::new(),
                                    orientation: Some(1),
                                    source_index: i as u64,
                                    timestamp_seconds: None,
                                    pts: None,
                                })
                                .collect();
                            checkpoint.sources = vec![SourceCheckpoint {
                                mask_preparation: None,
                                feature_mask_names: None,
                                id: "imported".into(),
                                identity: info.identity.clone(),
                                ordinary_image_preparation_version: None,
                                camera_ids: model
                                    .images
                                    .iter()
                                    .map(|i| i.pose.camera_id)
                                    .collect::<std::collections::BTreeSet<_>>()
                                    .into_iter()
                                    .collect(),
                                camera_assignment: None,
                                names,
                                originals: vec![],
                                projection: model_projection(&model),
                                video: None,
                                image_sequence: None,
                                dimensions: vec![],
                                working_dimensions: None,
                                frames: None,
                                panorama_records: records,
                                adopted: info.image_count,
                                bridge_frames: vec![],
                            }];
                            checkpoint.execution_plan =
                                Some(crate::pipeline::execution_plan::ExecutionPlan::imported(
                                    crate::pipeline::execution_plan::SnapshotModel {
                                        relative_path: PathBuf::from("colmap/authoritative"),
                                        sha256: info.identity.clone(),
                                        coordinate_frame_id: info.identity.clone(),
                                        has_erp: model
                                            .cameras
                                            .iter()
                                            .any(|camera| camera.model_id == 17),
                                        fixed_images: model
                                            .images
                                            .iter()
                                            .map(|image| image.pose.id)
                                            .collect(),
                                        fixed_cameras: model
                                            .cameras
                                            .iter()
                                            .map(|camera| camera.id)
                                            .collect(),
                                    },
                                ));
                            state.reconstruction_complete = true;
                            // Intentionally not marked as executed: UI receives an explicit skip descriptor.
                            self.events.stage(
                                PipelineStage::TrainingSplats,
                                0.,
                                "使用导入的重建结果，跳过特征提取、图像匹配和相机重建。",
                            );
                        }
                        GenerationInputs::Materials { items } => {
                            if metadata.reshoot.is_some()
                                && !checkpoint
                                    .sources
                                    .iter()
                                    .any(|source| source.id == "__source")
                            {
                                let frozen = match frozen_source.take() {
                                    Some(frozen) => frozen,
                                    None => {
                                        Box::pin(self.ensure_reshoot_snapshot_v3(
                                            paths, metadata, &mut state,
                                        ))
                                        .await?
                                    }
                                };
                                let source_identity = frozen.context.source_identity.clone();
                                let original = read_model(&frozen.model)?;
                                let base = paths.colmap.join("base-model");
                                original.write(&base)?;
                                super::reshoot_runner::copy_reshoot_file(
                                    &frozen.database,
                                    &paths.colmap.join("base-database.db"),
                                    &self.process_manager.child_token(),
                                )
                                .await?;
                                let old_names = frozen.context.names.clone();
                                let progress = super::reshoot_runner::ReshootProgress::new(
                                    &self.events,
                                    PipelineStage::ExtractingFrames,
                                    &self.process_manager.child_token(),
                                    "正在准备原项目文件",
                                    Some(old_names.len() as u64),
                                );
                                for (i, name) in old_names.iter().enumerate() {
                                    for (from, to) in [
                                        (&frozen.frames, &paths.frames),
                                        (&frozen.colmap_frames, &paths.colmap_frames),
                                    ] {
                                        let target = to.join(name);
                                        tokio::fs::create_dir_all(target.parent().unwrap()).await?;
                                        super::reshoot_runner::copy_reshoot_file(
                                            &from.join(name),
                                            &target,
                                            &self.process_manager.child_token(),
                                        )
                                        .await?;
                                    }
                                    let mask = frozen.masks.join(format!("{name}.png"));
                                    if mask.is_file() {
                                        let target = paths.masks.join(format!("{name}.png"));
                                        copy_frozen_reshoot_mask(
                                            paths,
                                            &mask,
                                            &target,
                                            &self.process_manager.child_token(),
                                        )
                                        .await?;
                                    }
                                    let foreground =
                                        frozen.foreground_masks.join(format!("{name}.png"));
                                    if foreground.try_exists()? {
                                        copy_frozen_reshoot_mask(
                                            paths,
                                            &foreground,
                                            &paths.foreground_masks().join(format!("{name}.png")),
                                            &self.process_manager.child_token(),
                                        )
                                        .await?;
                                    }
                                    progress.update((i + 1) as u64, old_names.len() as u64);
                                }
                                drop(progress);
                                let mut records = frozen.context.panorama_records.clone();
                                if records.is_empty() {
                                    for (index, name) in old_names.iter().enumerate() {
                                        let source_index = Path::new(name)
                                            .file_stem()
                                            .and_then(|s| s.to_str())
                                            .and_then(|s| s.strip_prefix("frame_"))
                                            .and_then(|s| s.parse::<u64>().ok())
                                            .unwrap_or(index as u64);
                                        records.push(PanoramaFrameRecord {
                                            prepared_name: name.clone(),
                                            batch_id: "__source".into(),
                                            source_name: name.clone(),
                                            source_sha256: String::new(),
                                            orientation: Some(1),
                                            source_index,
                                            timestamp_seconds: None,
                                            pts: None,
                                        });
                                    }
                                }
                                let mut inherited_masks =
                                    crate::pipeline::material_masks::PreparedMaskSet {
                                        binding: frozen.manifest.content_identity.clone(),
                                        views: std::collections::BTreeMap::new(),
                                    };
                                for batch in &frozen.context.source_batches {
                                    if let Some(receipt) = &batch.mask_preparation {
                                        for (name, view) in &receipt.views {
                                            if inherited_masks
                                                .views
                                                .insert(name.clone(), view.clone())
                                                .is_some()
                                            {
                                                return Err(SplatError::Process(
                                                    crate::pipeline::material_masks::PAIRING_ERROR
                                                        .into(),
                                                ));
                                            }
                                        }
                                    }
                                }
                                checkpoint.sources.push(SourceCheckpoint {
                                    mask_preparation: (!inherited_masks.views.is_empty())
                                        .then(|| Box::new(inherited_masks)),
                                    feature_mask_names: None,
                                    id: "__source".into(),
                                    identity: source_identity.clone(),
                                    ordinary_image_preparation_version: None,
                                    camera_ids: original.cameras.iter().map(|c| c.id).collect(),
                                    camera_assignment: None,
                                    projection: model_projection(&original),
                                    names: old_names.clone(),
                                    originals: vec![],
                                    video: None,
                                    image_sequence: None,
                                    dimensions: vec![],
                                    working_dimensions: None,
                                    frames: None,
                                    panorama_records: records,
                                    adopted: 0,
                                    bridge_frames: vec![],
                                });
                                if let Some(r) =
                                    state.reshoot.as_mut().and_then(|r| r.recipe.as_mut())
                                {
                                    r.source_names = old_names;
                                    let seed_model =
                                        crate::pipeline::execution_plan::SnapshotModel {
                                            relative_path: PathBuf::from(
                                                "reshoot-snapshot-v3/colmap/sparse",
                                            ),
                                            sha256: frozen.manifest.content_identity.clone(),
                                            coordinate_frame_id: frozen
                                                .manifest
                                                .coordinate_frame_id
                                                .clone(),
                                            has_erp: frozen.manifest.has_erp,
                                            fixed_images: frozen
                                                .manifest
                                                .registered_images
                                                .iter()
                                                .map(|image| image.id)
                                                .collect(),
                                            fixed_cameras: frozen
                                                .manifest
                                                .cameras
                                                .iter()
                                                .map(|camera| camera.id)
                                                .collect(),
                                        };
                                    checkpoint.execution_plan = Some(
                                        crate::pipeline::execution_plan::ExecutionPlan::reshoot(
                                            r, seed_model,
                                        ),
                                    );
                                }
                            }
                            let mut white_templates =
                                crate::pipeline::feature_input::WhiteTemplates::new();
                            for (index, item) in items.iter().enumerate() {
                                self.events.source(Some(&item.id));
                                // Check the AI recipe before accepting saved pixels, not just when rebuilding.
                                if let Some(binding) = checkpoint
                                    .mask_bindings
                                    .get(&item.id)
                                    .filter(|_| item.masks.as_deref().is_some_and(|m| m.uses_ai()))
                                {
                                    let actual = super::masked_preparation::freeze_binding(
                                        item,
                                        self.process_manager.child_token(),
                                    )
                                    .await?;
                                    if binding != &actual {
                                        return Err(SplatError::Process(
                                            crate::pipeline::material_masks::IDENTITY_ERROR.into(),
                                        ));
                                    }
                                }
                                if let Some(saved) = checkpoint.sources.iter().find(|s| {
                                    s.id == item.id
                                        && item.identity.as_deref() == Some(&s.identity)
                                        && !s.names.is_empty()
                                        && s.video.is_some()
                                            == matches!(item.source, InputSource::Video { .. })
                                        && s.names.iter().all(|n| {
                                            paths.frames.join(n).is_file()
                                                && paths.colmap_frames.join(n).is_file()
                                                && (s.mask_preparation.is_some()
                                                    || !s
                                                        .video
                                                        .as_ref()
                                                        .is_some_and(|v| v.has_alpha)
                                                    || paths
                                                        .masks
                                                        .join(format!("{n}.png"))
                                                        .is_file())
                                        })
                                }) {
                                    if saved.video.is_some() {
                                        super::masked_preparation::saved_video_timing(item, saved)?;
                                    }
                                    if crate::pipeline::feature_input::saved_masks_match(
                                        &paths.masks,
                                        saved,
                                        &self.process_manager.child_token(),
                                    )? && match &saved.mask_preparation {
                                        None => !checkpoint.mask_bindings.contains_key(&item.id),
                                        Some(receipt) => {
                                            let token = self.process_manager.child_token();
                                            checkpoint.mask_bindings.get(&item.id)
                                                == Some(&receipt.binding)
                                                && crate::pipeline::artifacts::usable_validation(
                                                    receipt
                                                        .validate(
                                                            &paths.frames,
                                                            &paths.colmap_frames,
                                                            &paths.masks,
                                                            &paths.foreground_masks(),
                                                            &token,
                                                        )
                                                        .map(Some),
                                                    &token,
                                                )?
                                                .is_some()
                                        }
                                    } {
                                        continue;
                                    }
                                }
                                if self.process_manager.child_token().is_cancelled() {
                                    return Err(SplatError::Cancelled);
                                }
                                if let Some(saved) = checkpoint
                                    .recovery_sources
                                    .iter()
                                    .chain(&checkpoint.sources)
                                    .find(|source| {
                                        source.id == item.id
                                            && matches!(item.source, InputSource::Video { .. })
                                    })
                                    .cloned()
                                {
                                    if checkpoint.mask_bindings.get(&item.id)
                                        != saved
                                            .mask_preparation
                                            .as_ref()
                                            .map(|receipt| &receipt.binding)
                                    {
                                        return Err(SplatError::Process(
                                            crate::pipeline::material_masks::IDENTITY_ERROR.into(),
                                        ));
                                    }
                                    let source = Box::pin(
                                        self.restore_frozen_video_source(paths, item, &saved),
                                    )
                                    .await
                                    .map_err(prepared_recovery::recovery_error)?;
                                    checkpoint.sources.retain(|source| source.id != item.id);
                                    checkpoint.sources.push(source);
                                    state.inputs = Some(checkpoint.clone());
                                    manager.write_state(&paths.state, &state).await?;
                                    continue;
                                }
                                let a =
                                    inspect_material(&self.engines, item, metadata.quality, policy)
                                        .await?;
                                if item.identity.as_ref() != Some(&a.identity) {
                                    return Err(SplatError::Process("INPUT_CHANGED".into()));
                                }
                                let resolved = projection(item, &a)?;
                                let mask_binding = if super::masked_preparation::explicit_masks(
                                    item, &a,
                                )
                                .is_some()
                                {
                                    let binding = super::masked_preparation::freeze_binding(
                                        item,
                                        self.process_manager.child_token(),
                                    )
                                    .await?;
                                    if checkpoint
                                        .mask_bindings
                                        .get(&item.id)
                                        .is_some_and(|saved| saved != &binding)
                                    {
                                        return Err(SplatError::Process(
                                            crate::pipeline::material_masks::IDENTITY_ERROR.into(),
                                        ));
                                    }
                                    checkpoint
                                        .mask_bindings
                                        .insert(item.id.clone(), binding.clone());
                                    // Freeze actual source and mask bytes before any derived
                                    // image can be written or partially recovered.
                                    state.inputs = Some(checkpoint.clone());
                                    manager.write_state(&paths.state, &state).await?;
                                    Some(binding)
                                } else {
                                    if checkpoint.mask_bindings.contains_key(&item.id) {
                                        return Err(SplatError::Process(
                                            crate::pipeline::material_masks::IDENTITY_ERROR.into(),
                                        ));
                                    }
                                    None
                                };
                                self.observe_collection_source(
                                    &mut checkpoint,
                                    item,
                                    &a,
                                    metadata.quality,
                                    policy,
                                );
                                state.inputs = Some(checkpoint.clone());
                                if let Err(error) = manager.write_state(&paths.state, &state).await
                                {
                                    tracing::warn!(%error, "Could not save source telemetry observation");
                                }
                                let prefix = format!("b{}_s{index:04}_", paths.id.simple());
                                let batch = paths.work.join(format!("inputs/{index:04}"));
                                if batch.exists() {
                                    tokio::fs::rename(
                                        &batch,
                                        batch.with_extension(format!(
                                            "partial-{}",
                                            uuid::Uuid::new_v4()
                                        )),
                                    )
                                    .await?;
                                }
                                tokio::fs::create_dir_all(&batch).await?;
                                let mut source = SourceCheckpoint {
                                    mask_preparation: None,
                                    feature_mask_names: None,
                                    id: item.id.clone(),
                                    identity: a.identity.clone(),
                                    ordinary_image_preparation_version: None,
                                    camera_ids: vec![],
                                    camera_assignment: None,
                                    projection: resolved,
                                    names: vec![],
                                    originals: item.source.members()?,
                                    video: a.video.clone(),
                                    image_sequence: a.image_sequence.clone(),
                                    dimensions: a.dimensions.clone(),
                                    working_dimensions: None,
                                    frames: None,
                                    panorama_records: vec![],
                                    adopted: 0,
                                    bridge_frames: vec![],
                                };
                                if let Some(video) = a.video.clone() {
                                    let erp = resolved == VideoProjection::Equirectangular;
                                    let (w, h) = oriented_video_dimensions(&video);
                                    let target = if erp {
                                        let cap = match metadata.quality {
                                            Quality::Fast => 2048,
                                            Quality::Balanced => 3072,
                                            Quality::High => w,
                                        };
                                        let width = w.min(cap);
                                        (width, width / 2)
                                    } else {
                                        let r = policy.resolution(
                                            metadata.quality,
                                            acceleration.usable_gpu_total_memory_mb(),
                                            w,
                                            h,
                                            true,
                                        );
                                        (r.working_width, r.working_height)
                                    };
                                    if checkpoint.insv_rig.is_some() {
                                        self.rig_spool.begin(
                                            paths,
                                            item.source.path(),
                                            target.1,
                                            a.plan.as_ref().map_or(usize::MAX, |p| {
                                                p.estimated_frames as usize
                                            }),
                                        )?;
                                    }
                                    let (prepared, mut mask_receipt) =
                                        if let Some(binding) = mask_binding.as_deref() {
                                            let (prepared, receipt) =
                                                Box::pin(self.prepare_masked_video_initial(
                                                    paths,
                                                    item,
                                                    video,
                                                    metadata.quality,
                                                    &batch,
                                                    target,
                                                    erp,
                                                    binding,
                                                    checkpoint.insv_rig.is_some(),
                                                ))
                                                .await?;
                                            (prepared, Some(receipt))
                                        } else {
                                            (
                                                Box::pin(self.prepare_frames_mode(
                                                    item.source.path(),
                                                    metadata.quality,
                                                    &batch.join("frames"),
                                                    &batch.join("colmap_frames"),
                                                    &batch.join("masks"),
                                                    Some(&paths.logs),
                                                    true,
                                                    Some(video),
                                                    Some(target),
                                                    erp,
                                                    item.frame_removal_fps,
                                                    None,
                                                    Some(paths),
                                                ))
                                                .await?,
                                                None,
                                            )
                                        };
                                    if let Some(frame) = prepared.video.as_ref().and_then(|video| {
                                        PlannerFramePlanMetrics::video(
                                            video,
                                            &prepared.plan,
                                            metadata.quality,
                                            Some(policy),
                                            item.frame_removal_fps,
                                        )
                                    }) {
                                        self.observe_collection_frame(
                                            &mut checkpoint,
                                            item,
                                            &a.identity,
                                            frame,
                                        );
                                    }
                                    source.video = prepared.video.clone();
                                    source.working_dimensions =
                                        Some([prepared.working_width, prepared.working_height]);
                                    let mut frames = FrameState::from(&prepared.plan);
                                    frames.extracted_frames = Some(prepared.extracted_frames);
                                    frames.initial_extracted_frames = prepared.extracted_frames;
                                    frames.has_alpha = prepared.has_alpha;
                                    frames.mask_count = Some(prepared.mask_count);
                                    frames.image_format = Some(prepared.image_format.clone());
                                    if item.frame_removal_fps.is_some()
                                        || policy.frame_sampling_fps.is_some()
                                        || policy.frame_sampling_ratio.is_some()
                                    {
                                        let total = prepared.video.as_ref().unwrap().total_frames;
                                        frames.rescue_max_frames = prepared
                                            .extracted_frames
                                            .saturating_add((prepared.extracted_frames / 5).min(
                                                total.saturating_sub(prepared.extracted_frames),
                                            ));
                                    }
                                    let timing = super::masked_preparation::video_timing(item, erp);
                                    let times =
                                        crate::video::panorama::read_frame_index(&batch, timing)?;
                                    let files = crate::video::list_images(&batch.join("frames"))?;
                                    let selected_by_index = prepared
                                        .plan
                                        .selected_frames
                                        .iter()
                                        .map(|frame| (frame.source_frame_index, frame))
                                        .collect::<HashMap<_, _>>();
                                    if files.len() != selected_by_index.len() {
                                        return Err(SplatError::Process(
                                            "Missing source frame mapping".into(),
                                        ));
                                    }
                                    let mut renamed_mask_views = std::collections::BTreeMap::new();
                                    for path in &files {
                                        let local = path.file_name().unwrap().to_string_lossy();
                                        let name = format!("{prefix}{local}");
                                        let index = path
                                            .file_stem()
                                            .and_then(|name| name.to_str())
                                            .and_then(|name| name.strip_prefix("frame_"))
                                            .and_then(|index| index.parse::<u64>().ok())
                                            .ok_or_else(|| {
                                                SplatError::Process(
                                                    "Missing source frame mapping".into(),
                                                )
                                            })?;
                                        let planned =
                                            selected_by_index.get(&index).ok_or_else(|| {
                                                SplatError::Process(
                                                    "Missing source frame mapping".into(),
                                                )
                                            })?;
                                        if let Some(receipt) = mask_receipt.as_mut() {
                                            let view = receipt.views.remove(local.as_ref()).ok_or_else(|| SplatError::Process(crate::pipeline::material_masks::PAIRING_ERROR.into()))?;
                                            super::masked_preparation::move_prepared_file(
                                                &paths.project,
                                                path,
                                                &paths.frames.join(&name),
                                            )
                                            .await?;
                                            super::masked_preparation::move_prepared_file(
                                                &paths.project,
                                                &batch.join("colmap_frames").join(local.as_ref()),
                                                &paths.colmap_frames.join(&name),
                                            )
                                            .await?;
                                            super::masked_preparation::move_optional_prepared_file(
                                                &paths.project,
                                                &batch.join("masks").join(format!("{local}.png")),
                                                &paths.masks.join(format!("{name}.png")),
                                            )
                                            .await?;
                                            super::masked_preparation::move_optional_prepared_file(
                                                &paths.project,
                                                &batch
                                                    .join("foreground_masks")
                                                    .join(format!("{local}.png")),
                                                &paths
                                                    .foreground_masks()
                                                    .join(format!("{name}.png")),
                                            )
                                            .await?;
                                            renamed_mask_views.insert(name.clone(), view);
                                        } else {
                                            tokio::fs::copy(path, paths.frames.join(&name)).await?;
                                            tokio::fs::copy(
                                                batch.join("colmap_frames").join(local.as_ref()),
                                                paths.colmap_frames.join(&name),
                                            )
                                            .await?;
                                            let mask =
                                                batch.join("masks").join(format!("{local}.png"));
                                            if mask.is_file() {
                                                tokio::fs::copy(
                                                    mask,
                                                    paths.masks.join(format!("{name}.png")),
                                                )
                                                .await?;
                                            }
                                        }
                                        source.panorama_records.push(PanoramaFrameRecord {
                                            prepared_name: name.clone(),
                                            batch_id: item.id.clone(),
                                            source_name: item
                                                .source
                                                .path()
                                                .to_string_lossy()
                                                .into(),
                                            source_sha256: String::new(),
                                            orientation: Some(1),
                                            source_index: planned.source_frame_index,
                                            timestamp_seconds: planned.timestamp_seconds,
                                            pts: crate::video::panorama::selected_pts(
                                                &times, planned, timing,
                                            )?,
                                        });
                                        source.names.push(name);
                                    }
                                    if let Some(mut receipt) = mask_receipt {
                                        if !receipt.views.is_empty() {
                                            return Err(SplatError::Process(
                                                crate::pipeline::material_masks::PAIRING_ERROR
                                                    .into(),
                                            ));
                                        }
                                        receipt.views = renamed_mask_views;
                                        source.mask_preparation = Some(Box::new(receipt));
                                    }
                                    source.frames = Some(frames);
                                } else {
                                    let files = item.source.members()?;
                                    let out = paths.frames.clone();
                                    let rgb = paths.colmap_frames.clone();
                                    let masks = paths.masks.clone();
                                    let cancel = self.process_manager.child_token();
                                    let erp = resolved == VideoProjection::Equirectangular;
                                    let quality = metadata.quality;
                                    let preparation_version =
                                        checkpoint.ordinary_image_preparation_version;
                                    #[cfg(feature = "e2e")]
                                    let e2e_source_id = item.id.clone();
                                    self.events
                                        .panorama_phase
                                        .store(u64::from(erp), Ordering::Relaxed);
                                    self.events.panorama_images.store(true, Ordering::Relaxed);
                                    let progress = self.application_activity(
                                        PipelineStage::ExtractingFrames,
                                        if metadata.reshoot.is_some() {
                                            "正在准备补拍画面"
                                        } else {
                                            "正在准备训练图片"
                                        },
                                        Some(files.len() as u64),
                                    );
                                    let (names, receipt) = if let Some(binding) =
                                        mask_binding.clone()
                                    {
                                        let item = item.clone();
                                        let work = paths.work.clone();
                                        let brush = self.engines.brush.clone();
                                        let batch = Box::pin(crate::pipeline::ai_mask::Batch::new(
                                            paths,
                                            &item,
                                            &self.engines,
                                            self.resolved_hardware(),
                                            None,
                                        ))
                                        .await?;
                                        let agent_review = self.stage_control.agent_review;
                                        let (names, receipt) =
                                            crate::presets::spawn_pipeline_blocking(move || {
                                                super::masked_preparation::prepare_stills(
                                                    &brush,
                                                    batch,
                                                    &item,
                                                    &prefix,
                                                    &work,
                                                    erp,
                                                    quality,
                                                    &binding,
                                                    &cancel,
                                                    &progress,
                                                    agent_review,
                                                )
                                            })
                                            .await
                                            .map_err(|e| SplatError::Process(e.to_string()))??;
                                        (names, Some(Box::new(receipt)))
                                    } else {
                                        let names =
                                            crate::presets::spawn_pipeline_blocking(move || {
                                                prepare_images_with_preparation(
                                                    &files,
                                                    &prefix,
                                                    &out,
                                                    &rgb,
                                                    &masks,
                                                    erp,
                                                    quality,
                                                    &cancel,
                                                    Some(&progress),
                                                    preparation_version,
                                                    #[cfg(feature = "e2e")]
                                                    Some(&e2e_source_id),
                                                )
                                            })
                                            .await
                                            .map_err(|e| SplatError::Process(e.to_string()))??;
                                        (names, None)
                                    };
                                    for (i, name) in names.iter().enumerate() {
                                        source.panorama_records.push(PanoramaFrameRecord {
                                            prepared_name: name.clone(),
                                            batch_id: item.id.clone(),
                                            source_name: source.originals[i]
                                                .to_string_lossy()
                                                .into(),
                                            source_sha256: String::new(),
                                            orientation: Some(
                                                crate::video::image_projection::inspect(
                                                    &source.originals[i],
                                                )?
                                                .orientation,
                                            ),
                                            source_index: i as u64,
                                            timestamp_seconds: None,
                                            pts: None,
                                        });
                                    }
                                    source.names = names;
                                    source.mask_preparation = receipt;
                                    source.ordinary_image_preparation_version = (!erp
                                        && source.mask_preparation.is_none())
                                    .then_some(preparation_version)
                                    .flatten();
                                    if preparation_version == Some(2)
                                        && source.mask_preparation.is_none()
                                    {
                                        let grouped =
                                            crate::pipeline::camera_groups::collection_feature_groups(
                                                paths,
                                                &checkpoint,
                                                &source,
                                            )?;
                                        let dirs = (
                                            paths.frames.clone(),
                                            paths.colmap_frames.clone(),
                                            paths.masks.clone(),
                                        );
                                        let cancel = self.process_manager.child_token();
                                        let mut templates = std::mem::take(&mut white_templates);
                                        let (required,templates)=
                                            crate::presets::spawn_pipeline_blocking(move || {
                                                let required=crate::pipeline::feature_input::complete_photo_masks(
                                                    &dirs.0,
                                                    &dirs.1,
                                                    &dirs.2,
                                                    &grouped.groups,
                                                    &cancel,
                                                    &mut templates,
                                                )?;
                                                Ok::<_,SplatError>((required,templates))
                                            })
                                            .await
                                            .map_err(|e| SplatError::Process(e.to_string()))??;
                                        white_templates = templates;
                                        source.feature_mask_names = Some(required);
                                    }
                                }
                                if source.mask_preparation.is_some() {
                                    let grouped =
                                        crate::pipeline::camera_groups::collection_feature_groups(
                                            paths,
                                            &checkpoint,
                                            &source,
                                        )?;
                                    let dirs = (
                                        paths.frames.clone(),
                                        paths.colmap_frames.clone(),
                                        paths.masks.clone(),
                                    );
                                    let cancel = self.process_manager.child_token();
                                    let mut templates = std::mem::take(&mut white_templates);
                                    let (required, templates) = crate::presets::spawn_pipeline_blocking(move || {
                                        let required = crate::pipeline::feature_input::complete_material_masks(&dirs.0, &dirs.1, &dirs.2, &grouped.groups, &cancel, &mut templates)?;
                                        Ok::<_, SplatError>((required, templates))
                                    }).await.map_err(|e| SplatError::Process(e.to_string()))??;
                                    white_templates = templates;
                                    source.feature_mask_names = Some(required);
                                }
                                if item.source.identity()? != a.identity {
                                    return Err(SplatError::Process("INPUT_CHANGED".into()));
                                }
                                if matches!(&item.source, InputSource::Video { path } if crate::video::insv::is_insv(path))
                                {
                                    checkpoint.insv_stereo.remove(&source.identity);
                                    if let Some(hash) = super::insv_scale::stereo_receipt(
                                        &paths.project,
                                        &batch.join("insv-stereo.json"),
                                    ) {
                                        checkpoint
                                            .insv_stereo
                                            .insert(source.identity.clone(), hash);
                                    }
                                }
                                checkpoint.sources.retain(|saved| saved.id != source.id);
                                checkpoint.sources.push(source);
                                state.inputs = Some(checkpoint.clone());
                                let n = checkpoint
                                    .sources
                                    .iter()
                                    .map(|s| s.names.len() as u64)
                                    .sum();
                                state.frames = Some(FrameState {
                                    extracted_frames: Some(n),
                                    colmap_input_version: Some(COLMAP_INPUT_VERSION),
                                    ..Default::default()
                                });
                                manager.write_state(&paths.state, &state).await?;
                            }
                            checkpoint.reshoot_eligible = true;
                        }
                    }
                    checkpoint.request.check_identities()?;
                    if !checkpoint.mask_bindings.is_empty() {
                        let usable = checkpoint
                            .sources
                            .iter()
                            .filter(|source| source.id != "__source")
                            .map(|source| {
                                source.mask_preparation.as_ref().map_or(
                                    source.names.len(),
                                    |receipt| {
                                        receipt
                                            .views
                                            .values()
                                            .filter(|view| view.usable_pixels > 0)
                                            .count()
                                    },
                                )
                            })
                            .sum::<usize>();
                        if usable < if metadata.reshoot.is_some() { 1 } else { 2 } {
                            return Err(SplatError::Process(
                                crate::pipeline::material_masks::INSUFFICIENT_ERROR.into(),
                            ));
                        }
                    }
                    checkpoint.prepared = true;
                    if let Some(r) = state.reshoot.as_mut().and_then(|r| r.recipe.as_mut()) {
                        r.new_names = checkpoint
                            .sources
                            .iter()
                            .filter(|s| s.id != "__source")
                            .flat_map(|s| s.names.clone())
                            .collect();
                        r.panorama_frames = checkpoint
                            .sources
                            .iter()
                            .flat_map(|s| s.panorama_records.clone())
                            .collect();
                    }
                    let n = checkpoint
                        .sources
                        .iter()
                        .map(|s| s.names.len() as u64)
                        .sum();
                    if let Some(reshoot) = state.reshoot.as_mut() {
                        reshoot.source_snapshot_complete = true;
                        reshoot.supplemental_frames_complete = true;
                        reshoot.source_image_count = checkpoint
                            .sources
                            .iter()
                            .filter(|s| s.id == "__source")
                            .map(|s| s.names.len() as u64)
                            .sum();
                        reshoot.reshoot_frame_count = n - reshoot.source_image_count;
                        reshoot.colmap_input_version = Some(COLMAP_INPUT_VERSION);
                        if let Some(provenance) = metadata.reshoot.as_mut() {
                            provenance.source_image_count = reshoot.source_image_count;
                            provenance.reshoot_frame_count = reshoot.reshoot_frame_count;
                        }
                    }
                    state.frames = Some(FrameState {
                        extracted_frames: Some(n),
                        initial_extracted_frames: n,
                        colmap_input_version: Some(COLMAP_INPUT_VERSION),
                        ..Default::default()
                    });
                    checkpoint.recovery_sources.clear();
                    state.inputs = Some(checkpoint.clone());
                    self.record_collection_artifacts(paths, &mut state).await?;
                    manager.write_state(&paths.state, &state).await?;
                    if checkpoint.imported_reconstruction {
                        self.stage_boundary(
                            manager,
                            paths,
                            metadata,
                            &mut state,
                            CompletedStep::Masks,
                        )
                        .await?;
                    }
                    Ok::<(), SplatError>(())
                }).await?,
                GenerationAction::ExtractFeatures => {
                    // A lens' blind sector is always ignored, even when the
                    // user has not supplied a foreground mask.
                    if checkpoint.insv_rig.is_some()
                        || checkpoint.sources.iter().any(|source| {
                            source
                                .mask_preparation
                                .as_ref()
                                .is_some_and(|receipt| !receipt.foreground().is_empty())
                        })
                    {
                        brush::require_foreground_cli(&self.engines.brush, &self.process_manager)
                            .await?;
                    }
                    Box::pin(self.collection_features(
                        manager,
                        paths,
                        &mut state,
                        &mut checkpoint,
                        acceleration,
                    ))
                    .await?;
                }
                GenerationAction::MatchImages => {
                    let (_, output) = self
                        .colmap_call(
                            ColmapStep::Matching,
                            self.collection_matches(
                                paths,
                                &checkpoint,
                                metadata.quality,
                                acceleration,
                                checkpoint.expanded_matching,
                                None,
                            ),
                        )
                        .await?;
                    state.matching_complete = true;
                    self.record_checked_artifacts(
                        paths,
                        &mut state,
                        Some((ColmapStep::MatchingDatabase, output)),
                    )
                    .await?;
                    manager.write_state(&paths.state, &state).await?;
                }
                GenerationAction::Reconstruct => {
                    connection_validated = false;
                    rebuilt_work = true;
                    if !state.reconstruction_complete {
                        loop {
                            let base = paths.colmap.join("base-model");
                            let incremental = execution_plan_is_incremental(&checkpoint);
                            let mapped = self
                                .colmap_call(
                                    ColmapStep::MapperInitialization,
                                    self.collection_mapper(
                                        paths,
                                        &checkpoint,
                                        &state,
                                        incremental.then_some(base.as_path()),
                                        acceleration,
                                    ),
                                )
                                .await;
                            let (transparent, mut output) = match mapped {
                                Ok(output) => output,
                                Err(error)
                                    if checkpoint.insv_rig.is_some()
                                        && colmap::is_recoverable_mapper_geometry_failure(
                                            &error,
                                        ) =>
                                {
                                    Box::pin(self.fallback_recording(
                                        manager,
                                        paths,
                                        &mut state,
                                        &mut checkpoint,
                                    ))
                                    .await?;
                                    continue 'work_order;
                                }
                                Err(error) => return Err(error),
                            };
                            state.actual_transparency = Some(transparent);
                            let selection = colmap::select_with_summary(
                                &sparse_attempt(paths, &state),
                                names.len() as u64
                                    * if checkpoint.insv_rig.is_some() { 2 } else { 1 },
                            );
                            if checkpoint.insv_rig.is_some()
                                && matches!(&selection,Ok(s) if s.model.is_none())
                            {
                                Box::pin(self.fallback_recording(
                                    manager,
                                    paths,
                                    &mut state,
                                    &mut checkpoint,
                                ))
                                .await?;
                                continue 'work_order;
                            }
                            let (selected, _) = self.require_colmap_model(
                                &mut output,
                                selection,
                                NO_COLLECTION_MODEL,
                            )?;
                            let mismatch =
                                incremental && !collection_coordinates_match(&base, &selected)?;
                            if mismatch {
                                if apply_execution_plan_fallback(
                                    &mut state,
                                    crate::pipeline::reshoot::AlgorithmFailure::CoordinateMismatch,
                                ) {
                                    checkpoint.execution_plan = state
                                        .inputs
                                        .as_ref()
                                        .and_then(|inputs| inputs.execution_plan.clone());
                                    prepare_collection_reconstruction_retry(
                                        &mut state,
                                        &mut checkpoint,
                                    );
                                    self.record_collection_artifacts(paths, &mut state).await?;
                                    manager.write_state(&paths.state, &state).await?;
                                    self.mark_automatic_retry();
                                    self.events.send(
                                        PipelineStage::Reconstructing,
                                        Some(PipelineEngine::System),
                                        EventKind::Log,
                                        EventLevel::Warning,
                                        None,
                                        true,
                                        "当前方案未能完成，正在自动改用更耗时的方案。",
                                        None,
                                        None,
                                        None,
                                    );
                                    continue;
                                }
                                let error =
                                    SplatError::Process("补拍画面未能注册到同一场景".into());
                                self.reject_colmap(ColmapStep::ModelAdoption, output, &error);
                                return Err(error);
                            }
                            // The first model is a bridge seed. Cross-source expansion
                            // and reshoot fallback are evaluated only after the single
                            // bounded Bridge round.
                            let selected_model = read_model(&selected);
                            if let (Some(_), Ok(model)) = (&checkpoint.insv_rig, &selected_model) {
                                if insv_rig::incomplete_pairs(model, &checkpoint)? {
                                    Box::pin(self.fallback_recording(
                                        manager,
                                        paths,
                                        &mut state,
                                        &mut checkpoint,
                                    ))
                                    .await?;
                                    continue 'work_order;
                                }
                            }
                            selected_model
                                .and_then(|model| {
                                    insv_rig::validate_model(&model, &checkpoint)?;
                                    model.write(&authority)
                                })
                                .inspect_err(|error| {
                                    self.reject_colmap(
                                        ColmapStep::ModelAdoption,
                                        std::mem::take(&mut output),
                                        error,
                                    );
                                })?;
                            state.reconstruction_complete = true;
                            self.record_checked_artifacts(
                                paths,
                                &mut state,
                                Some((ColmapStep::ModelAdoption, output)),
                            )
                            .await?;
                            manager.write_state(&paths.state, &state).await?;
                            break;
                        }
                    }
                }
                GenerationAction::ReconcileReconstruction => {
                    let bridge_enabled = checkpoint
                        .execution_plan
                        .as_ref()
                        .is_none_or(|plan| plan.bridge.enabled && plan.bridge.max_joint_rounds > 0);
                    let alternative = stage_control::has_reconstruction_choice(&state);
                    if bridge_enabled && !checkpoint.imported_reconstruction && !alternative {
                        Box::pin(self.collection_bridge(
                            manager,
                            paths,
                            &mut state,
                            &mut checkpoint,
                            metadata,
                            acceleration,
                        ))
                        .await?;
                        stage_control::review::bind_mask_paths(&mut active_paths, &state)?;
                        names = checkpoint
                            .sources
                            .iter()
                            .flat_map(|s| s.names.clone())
                            .collect();
                    }
                    let paths = &active_paths;
                    if !checkpoint.imported_reconstruction
                        && checkpoint.insv_rig.is_none()
                        && !alternative
                    {
                        Box::pin(self.collection_reconcile_after_bridge(
                            manager,
                            paths,
                            &mut state,
                            &mut checkpoint,
                            metadata.quality,
                            acceleration,
                        ))
                        .await?;
                    }
                    let effective_model = if alternative {
                        // Alternatives are scoped to ordinary stills with no
                        // GPS adjustment. Never probe external originals or
                        // re-expand the matching graph selected by the user.
                        if !stage_control::candidates::ordinary_photos(&checkpoint)
                            || state.gps.as_ref().is_some_and(|g| g.status != "absent")
                        {
                            return Err(stage_control::invalid_artifact());
                        }
                        authority.clone()
                    } else {
                        self.collection_gps(
                            manager,
                            paths,
                            metadata,
                            &mut state,
                            &mut checkpoint,
                            &authority,
                        )
                        .await?
                    };
                    let mut effective_model = effective_model;
                    if effective_model == authority
                        && state.reshoot.is_none()
                        && matches!(&checkpoint.request, GenerationInputs::Materials {items}
                            if items.iter().any(|item| matches!(&item.source, InputSource::Video {path}
                                if crate::video::insv::is_insv(path))))
                    {
                        let scaled = Box::pin(super::insv_scale::effective_model(
                            paths,
                            &mut checkpoint,
                            &effective_model,
                            self.process_manager.child_token(),
                        ))
                        .await;
                        let applied = match scaled {
                            Ok(Some(model)) => {
                                effective_model = model;
                                true
                            }
                            Err(SplatError::Cancelled) => return Err(SplatError::Cancelled),
                            Err(error) if checkpoint.insv_scale.is_some() => return Err(error),
                            Err(error) => {
                                tracing::warn!(%error, "Could not estimate INSV scale");
                                false
                            }
                            Ok(None) => false,
                        };
                        self.events.send(
                            PipelineStage::ValidatingReconstruction,
                            Some(PipelineEngine::System),
                            EventKind::Log,
                            EventLevel::Info,
                            None,
                            true,
                            if applied {
                                "已根据双镜头标定信息恢复现实世界尺度。"
                            } else {
                                "未获得可靠的尺度信息，已保留相对尺度。"
                            },
                            None,
                            None,
                            None,
                        );
                    }
                    let model = read_model(&effective_model)?;
                    insv_rig::validate_model(&model, &checkpoint)?;
                    let logical = insv_rig::logical_names(&model, checkpoint.insv_rig.is_some())?;
                    let registered = logical.iter().map(String::as_str).collect::<HashSet<_>>();
                    for source in &mut checkpoint.sources {
                        source.adopted = source
                            .names
                            .iter()
                            .filter(|n| registered.contains(n.as_str()))
                            .count() as u64;
                    }
                    checkpoint.source_adoption = checkpoint
                        .sources
                        .iter()
                        .filter(|source| source.id != "__source")
                        .map(|source| {
                            let planned_frames = source
                                .frames
                                .as_ref()
                                .map(|frames| {
                                    frames.initial_extracted_frames.max(frames.estimated_frames)
                                })
                                .or_else(|| {
                                    source
                                        .image_sequence
                                        .as_ref()
                                        .map(|images| images.image_count)
                                })
                                .unwrap_or(source.names.len() as u64);
                            crate::pipeline::inputs::SourceAdoption {
                                source_id: source.id.clone(),
                                planned_frames,
                                prepared_frames: source.names.len() as u64,
                                registered_frames: source.adopted,
                                adopted: source.adopted > 0,
                                omitted_reason: (source.adopted == 0)
                                    .then(|| "not_connected_to_selected_model".into()),
                            }
                        })
                        .collect();
                    if let Some(reshoot) = state.reshoot.as_mut() {
                        reshoot.registered_reshoot_count = checkpoint
                            .sources
                            .iter()
                            .filter(|s| s.id != "__source")
                            .map(|s| s.adopted)
                            .sum();
                        reshoot.incremental_matching_complete = true;
                        reshoot.incremental_reconstruction_complete = true;
                        if let Some(provenance) = metadata.reshoot.as_mut() {
                            provenance.registered_reshoot_count = reshoot.registered_reshoot_count;
                        }
                    }
                    checkpoint.unused = checkpoint
                        .source_adoption
                        .iter()
                        .filter(|source| !source.adopted)
                        .map(|source| source.source_id.clone())
                        .collect();
                    let warning = crate::pipeline::inputs::source_adoption_warning(&checkpoint);
                    if let Some(warning) = &warning {
                        self.events.send(
                            PipelineStage::ValidatingReconstruction,
                            Some(PipelineEngine::System),
                            EventKind::Log,
                            EventLevel::Warning,
                            None,
                            true,
                            warning,
                            None,
                            None,
                            None,
                        );
                    }
                    let report = insv_rig::report(
                        &effective_model,
                        names.len() as u64,
                        checkpoint.insv_rig.is_some(),
                    )?;
                    // Initial reconstruction and Bridge observations were frozen
                    // before Bridge/GPS changed the model. Never overwrite them
                    // with the final adopted reconstruction.
                    self.restore_collection_metrics(&checkpoint, metadata.quality, Some(policy));
                    // Adoption is already known even if undistortion, face preparation or
                    // training fails/cancels later. Do not defer it until a successful dataset.
                    state.inputs = Some(checkpoint.clone());
                    state.stage = PipelineStage::ValidatingReconstruction;
                    self.artifact_recorder
                        .seal_registered_views(
                            paths,
                            &mut state,
                            logical,
                            self.process_manager.child_token(),
                        )
                        .await?;
                    manager.write_state(&paths.state, &state).await?;
                    manager.write_metadata(&paths.metadata, metadata).await?;
                    // This is the final effective model after the normal
                    // Bridge/candidate/GPS steps, not an intermediate mapper
                    // submodel. Save it before rejecting disconnected work so
                    // continuation repeats this guard without rerunning SfM.
                    self.record_reshoot_connection_model(
                        manager,
                        paths,
                        &mut state,
                        &effective_model,
                    )
                    .await?;
                    connection_validated = true;
                    reconstruction = Some((effective_model, report, warning));
                }
                GenerationAction::PrepareTraining => {
                    let (effective_model, _, _) =
                        reconstruction.as_ref().expect("validated reconstruction");
                    if !connection_validated {
                        self.record_reshoot_connection_model(
                            manager,
                            paths,
                            &mut state,
                            effective_model,
                        )
                        .await?;
                        connection_validated = true;
                    }
                    self.events.training_substage("trainingPreparation");
                    self.events
                        .stage(PipelineStage::TrainingSplats, 0., "正在准备训练图片");
                    let records = checkpoint
                        .sources
                        .iter()
                        .flat_map(|s| s.panorama_records.clone())
                        .collect::<Vec<_>>();
                    let first_moge_binding =
                        super::moge_fallback::awaiting_first_probe_binding(&state);
                    let dataset = self
                        .prepare_input_dataset(
                            paths,
                            effective_model,
                            metadata.quality,
                            &records,
                            &names,
                            None,
                            if preserve_moge_base {
                                super::input_dataset::DatasetReuse::Frozen
                            } else if first_moge_binding {
                                super::input_dataset::DatasetReuse::FirstMogeBinding
                            } else {
                                super::input_dataset::DatasetReuse::Normal
                            },
                            super::input_dataset::UndistortionScope::Base,
                        )
                        .await?;
                    let dataset_identity = read_training_dataset_identity(&dataset.path).await?;
                    if !first_moge_binding {
                        bind_collection_training_recipe(
                            &mut state,
                            dataset_identity.clone(),
                            rebuilt_work,
                        )?;
                    }
                    checkpoint.reference_image = Some(dataset.reference.clone());
                    state.inputs = Some(checkpoint.clone());
                    state.stage = PipelineStage::TrainingSplats;
                    self.events.training_substage("trainingCheckpoint");
                    self.events.send(
                        PipelineStage::TrainingSplats,
                        Some(PipelineEngine::System),
                        EventKind::Stage,
                        EventLevel::Info,
                        None,
                        true,
                        "正在保存生成检查点",
                        None,
                        None,
                        None,
                    );
                    self.record_collection_artifacts(paths, &mut state).await?;
                    if first_moge_binding {
                        // The old probe did not freeze a training recipe. Seal
                        // newly validated/rebuilt derived files before binding
                        // their key; both are saved in the same checkpoint.
                        bind_collection_training_recipe(
                            &mut state,
                            dataset_identity,
                            rebuilt_work,
                        )?;
                    }
                    manager
                        .write_state_for_training(&paths.state, &state)
                        .await?;
                    training_dataset = Some(dataset);
                }
                GenerationAction::Train => {
                    let (model, report, _) =
                        reconstruction.as_ref().expect("validated reconstruction");
                    if !connection_validated {
                        self.record_reshoot_connection_model(manager, paths, &mut state, model)
                            .await?;
                        connection_validated = true;
                    }
                    let base_dataset = training_dataset
                        .as_ref()
                        .expect("validated training dataset");
                    let geometry_dataset = if state.brush_complete {
                        None
                    } else {
                        let records = checkpoint
                            .sources
                            .iter()
                            .flat_map(|s| s.panorama_records.clone())
                            .collect::<Vec<_>>();
                        Box::pin(self.select_geometry_training_dataset(
                            manager,
                            paths,
                            &mut state,
                            base_dataset,
                            model,
                            metadata.quality,
                            &records,
                            &names,
                        ))
                        .await
                        .map_err(|e| e.in_geometry_operation(crate::error::GEOMETRY_PREPARATION))?
                    };
                    let dataset = geometry_dataset.as_ref().unwrap_or(base_dataset);
                    let registered_resolution = policy.uses_registered_training_resolution();
                    let launch_memory = brush::BrushGpuLaunchPolicy::from_hardware_plan(
                        acceleration,
                        self.resolved_hardware().as_ref(),
                    )
                    .known_training_memory_mb(acceleration);
                    let memory = if policy.uses_joint_splat_budget() {
                        launch_memory
                    } else {
                        acceleration.usable_gpu_total_memory_mb()
                    };
                    let base_edge = if registered_resolution {
                        base_dataset.registered_dimensions.max_edge()?
                    } else {
                        base_dataset.max_edge
                    };
                    let resolution = state.resolution_plan.unwrap_or_else(|| {
                        policy.resolution(metadata.quality, memory, base_edge, base_edge, false)
                    });
                    let planned_max_resolution = policy.collection_training_max_resolution(
                        metadata.quality,
                        &resolution,
                        dataset.registered_dimensions,
                    )?;
                    let planned_max_resolution = planned_max_resolution.min(
                        stage_control::overrides(&state)
                            .max_resolution
                            .unwrap_or(u32::MAX),
                    );
                    let saved_max_resolution = state
                        .brush_training
                        .resolved
                        .map_or(planned_max_resolution, |r| r.preset.max_resolution);
                    if registered_resolution
                        && !state.brush_complete
                        && state.brush_training.resolved.is_some_and(|recipe| {
                            recipe.preset.max_resolution != planned_max_resolution
                        })
                    {
                        return Err(SplatError::Process(
                            "Saved training resolution differs from the validated training views"
                                .into(),
                        ));
                    }
                    // Old snapshots preserve both their actual load limit and
                    // their original geometry/initialization preparation order.
                    // New work freezes the complete recipe before inference.
                    if !registered_resolution {
                        if let Some(derived) = geometry_dataset.as_ref() {
                            let counts = if super::moge_fallback::frozen_training(&state) {
                                let sparse = report.points_3d;
                                Some((
                                    sparse,
                                    Self::saved_moge_initial_count(
                                        paths,
                                        &state,
                                        sparse,
                                        &self.process_manager.child_token(),
                                    )
                                    .await?,
                                ))
                            } else {
                                None
                            };
                            if let Some(failure) = Box::pin(self.prepare_geometry_training(
                                manager,
                                paths,
                                &mut state,
                                base_dataset,
                                derived,
                                model,
                                saved_max_resolution,
                                false,
                            ))
                            .await
                            .map_err(|e| {
                                e.in_geometry_operation(crate::error::GEOMETRY_PREPARATION)
                            })? {
                                // This transition owns a complete replacement checkpoint.
                                // Do not embed its large future in the collection/reshoot
                                // work order even when the fallback is never taken.
                                Box::pin(self.disable_moge(
                                    manager,
                                    paths,
                                    &mut state,
                                    base_dataset,
                                    counts.map(|(p, i)| (derived, p, i)),
                                    failure,
                                ))
                                .await?;
                                continue 'work_order;
                            }
                        }
                    }
                    let mut geometry_pending = registered_resolution && geometry_dataset.is_some();
                    let mut previous_training_failure: Option<SplatError> = None;
                    loop {
                        let mut initial = report.points_3d;
                        let mut initialization = crate::pipeline::brush_initialization::InitializationContract::SparsePoints;
                        // Initialization isolation must never precede the durable
                        // recipe/fallback state that tells a resumed run what to do.
                        if !state.brush_complete {
                            bind_training_input(&mut state, &base_dataset.path).await?;
                            manager
                                .write_state_for_training(&paths.state, &state)
                                .await?;
                        }
                        if !state.brush_complete {
                            if let Some(inputs) = state.inputs.as_mut() {
                                inputs.init_sh_degree = None;
                            }
                        }
                        let warm_seed = (!state.brush_complete)
                            .then(|| {
                                state
                                    .inputs
                                    .as_ref()
                                    .and_then(|inputs| inputs.execution_plan.as_ref())
                                    .and_then(|plan| plan.gaussian_seed())
                                    .map(|(path, hash, frame)| {
                                        (path.clone(), hash.to_owned(), frame.to_owned())
                                    })
                            })
                            .flatten();
                        if let Some((relative_model, expected_sha256, expected_coordinate_frame)) =
                            &warm_seed
                        {
                            let recipe = state
                                .reshoot
                                .as_ref()
                                .and_then(|reshoot| reshoot.recipe.as_ref())
                                .ok_or_else(|| {
                                    SplatError::Process("Missing reshoot recipe".into())
                                })?;
                            self.events.training_substage("trainingPreparation");
                            self.events.stage(
                                PipelineStage::TrainingSplats,
                                0.,
                                "正在准备原模型训练副本",
                            );
                            let _progress = super::reshoot_runner::ReshootProgress::new(
                                &self.events,
                                PipelineStage::TrainingSplats,
                                &self.process_manager.child_token(),
                                "正在准备原模型训练副本",
                                None,
                            );
                            let model = paths.work.join(relative_model);
                            super::training_initialization::owned_path(&paths.project, &model)?;
                            let (info, sh, hash) = super::reshoot_runner::validate_ply(
                                &model,
                                &self.process_manager.child_token(),
                            )
                            .await?;
                            if hash != *expected_sha256
                                || recipe.init_sha256.as_deref() != Some(expected_sha256.as_str())
                                || recipe.init_georeference.as_deref()
                                    != Some(expected_coordinate_frame.as_str())
                            {
                                return Err(SplatError::Process(
                        "Warm reshoot initialization no longer matches its immutable snapshot"
                            .into(),
                    ));
                            }
                            let staged_init = super::training_initialization::staging_path(paths)?;
                            let init = staged_init.path().to_owned();
                            let transform = state
                                .gps
                                .as_ref()
                                .filter(|g| g.status == "complete")
                                .and_then(|g| g.transform);
                            if let Some(transform) = transform {
                                let model = model.clone();
                                let output = init.clone();
                                let cancel = self.process_manager.child_token();
                                crate::presets::spawn_pipeline_blocking(move || {
                        crate::reconstruction::splat_transform::export_transformed_ply_to(
                            &model,
                            &output,
                            transform.engine_transform(),
                            Default::default(),
                            |_, _| {},
                            || {
                                if cancel.is_cancelled() {
                                    Err(SplatError::Cancelled)
                                } else {
                                    Ok(())
                                }
                            },
                        )
                    })
                    .await
                    .map_err(|e| SplatError::Process(e.to_string()))?
                    .map_err(|error| error.with_io_diagnostic(
                        "training_preparation_operation=transform_initialization\npath_role=training_initialization\nio_substep=read_transform_and_write"
                    ))?;
                            } else {
                                super::reshoot_runner::copy_reshoot_file(
                                    &model,
                                    &init,
                                    &self.process_manager.child_token(),
                                )
                                .await.map_err(|error| error.with_io_diagnostic(
                                    "training_preparation_operation=copy_initialization\npath_role=training_initialization\nio_substep=copy"
                                ))?;
                            }
                            let (copy, copy_sh, copy_hash) = super::reshoot_runner::validate_ply(
                                &init,
                                &self.process_manager.child_token(),
                            )
                            .await?;
                            if copy.splat_count != info.splat_count
                                || sh != copy_sh
                                || (transform.is_none() && hash != copy_hash)
                            {
                                return Err(SplatError::Process(
                                    "Initialization snapshot changed".into(),
                                ));
                            }
                            initialization = super::training_initialization::install_staged(
                                paths,
                                &state,
                                &dataset.path,
                                &init,
                                super::training_initialization::identity(&copy, copy_sh, copy_hash),
                                expected_coordinate_frame.clone(),
                                &self.process_manager.child_token(),
                            )
                            .await?;
                            initial = info.splat_count;
                            if let Some(inputs) = state.inputs.as_mut() {
                                inputs.init_sh_degree = Some(sh);
                            }
                        }
                        if warm_seed.is_none() && !state.brush_complete {
                            super::training_initialization::prepare_saved(
                                paths,
                                &state,
                                &dataset.path,
                                &initialization,
                                &self.process_manager.child_token(),
                            )
                            .await?;
                        }
                        self.events.training_substage("trainingValidation");
                        self.events.send(
                            PipelineStage::TrainingSplats,
                            Some(PipelineEngine::System),
                            EventKind::Stage,
                            EventLevel::Info,
                            None,
                            true,
                            "正在校验训练图片和相机数据",
                            None,
                            None,
                            None,
                        );
                        let saved_resolved = state.brush_training.resolved;
                        let had_saved_budget = state.brush_training.fine_splat_budget.is_some();
                        let max_resolution = saved_resolved
                            .map_or(planned_max_resolution, |r| r.preset.max_resolution);
                        let resolved = if let Some(saved) = saved_resolved {
                            if saved.panorama.is_some() != dataset.has_erp {
                                return Err(SplatError::Process(
                                    "Saved training recipe is incompatible with the regenerated training dataset".into()
                                ));
                            }
                            crate::pipeline::splat_budget::verify_frozen_launch(
                                &state,
                                saved,
                                launch_memory,
                                initial,
                                Some(report.points_3d),
                            )?;
                            saved
                        } else if !policy.uses_joint_splat_budget() {
                            let budget_dataset = if registered_resolution {
                                dataset
                            } else {
                                base_dataset
                            };
                            self.prepare_fine_splat_budget(
                                &mut state,
                                metadata.quality,
                                &budget_dataset.path.join("sparse/0"),
                                &budget_dataset.path.join("images"),
                                dataset.has_erp,
                                if registered_resolution {
                                    max_resolution
                                } else {
                                    resolution.working_long_edge()
                                },
                            )
                            .await?;
                            if dataset.has_erp {
                                policy.panorama_training(
                                    metadata.quality,
                                    memory,
                                    max_resolution,
                                    report.points_3d,
                                    initial,
                                )?
                            } else {
                                policy.training_with_max_resolution(
                                    metadata.quality,
                                    memory,
                                    &resolution,
                                    report.points_3d,
                                    initial,
                                    state.brush_training.fine_splat_budget.as_ref(),
                                    max_resolution,
                                )?
                            }
                        } else {
                            let template = if dataset.has_erp {
                                crate::presets::resolve_panorama_training_preset(
                                    metadata.quality,
                                    true,
                                    memory,
                                    max_resolution,
                                    0,
                                )?
                            } else {
                                let mut recipe =
                                    crate::presets::resolve_brush_training_preset_for_plan(
                                        metadata.quality,
                                        memory,
                                        resolution.working_long_edge(),
                                        initial,
                                        &resolution,
                                    );
                                recipe.preset.max_resolution = max_resolution;
                                recipe
                            };
                            Box::pin(self.prepare_current_splat_budget(
                                paths,
                                &mut state,
                                metadata.quality,
                                model,
                                &dataset.path,
                                dataset.has_erp,
                                template,
                                report.points_3d,
                                initial,
                                acceleration,
                            ))
                            .await?
                        };
                        if resolved
                            .preset
                            .max_splats
                            .is_some_and(|limit| u64::from(limit) < initial)
                        {
                            return Err(SplatError::Process("Saved Splat budget cannot contain the validated initialization without discarding points".into()));
                        }
                        state
                            .brush_training
                            .initial_resolved
                            .get_or_insert(resolved);
                        state.brush_training.resolved = Some(resolved);
                        bind_training_input(&mut state, &base_dataset.path).await?;
                        if saved_resolved.is_none() {
                            state.resolution_plan = Some(resolution);
                        }
                        if registered_resolution && !state.brush_complete {
                            self.events.send(
                                PipelineStage::TrainingSplats,
                                Some(PipelineEngine::System),
                                EventKind::Log,
                                EventLevel::Info,
                                None,
                                false,
                                format!("[TrainingResolution] quality={} workingMax={} sfmMax={} plannedOrdinaryMax={} ordinaryViewMax={:?} erpFaceMax={:?} brushMax={}",
                                    metadata.quality, base_edge, resolution.sfm_max_image_size,
                                    resolution.brush_initial_max_resolution,
                                    dataset.registered_dimensions.ordinary_max_edge,
                                    dataset.registered_dimensions.erp_max_edge,
                                    resolved.preset.max_resolution),
                                None, None, None,
                            );
                        }
                        self.prepare_brush_observation(&state);
                        self.events.training_substage("trainingCheckpoint");
                        self.events.send(
                            PipelineStage::TrainingSplats,
                            Some(PipelineEngine::System),
                            EventKind::Stage,
                            EventLevel::Info,
                            None,
                            true,
                            "正在保存生成检查点",
                            None,
                            None,
                            None,
                        );
                        manager
                            .write_state_for_training(&paths.state, &state)
                            .await?;
                        if geometry_pending {
                            if let Some(failure) = Box::pin(self.prepare_geometry_training(
                                manager,
                                paths,
                                &mut state,
                                base_dataset,
                                dataset,
                                model,
                                resolved.preset.max_resolution,
                                had_saved_budget,
                            ))
                            .await
                            .map_err(|e| {
                                e.in_geometry_operation(crate::error::GEOMETRY_PREPARATION)
                            })? {
                                Box::pin(self.disable_moge(
                                    manager,
                                    paths,
                                    &mut state,
                                    base_dataset,
                                    Some((dataset, report.points_3d, initial)),
                                    failure,
                                ))
                                .await?;
                                continue 'work_order;
                            }
                            geometry_pending = false;
                        }
                        let mut attempt = paths.clone();
                        let training_attempt = state
                            .reshoot
                            .as_ref()
                            .and_then(|r| r.recipe.as_ref())
                            .map_or(0, |r| r.training_fallbacks);
                        attempt.brush = paths
                            .brush
                            .join(stage_control::training_dir_name(&state, training_attempt));
                        let runtime_samples = catalog::runtime_samples().await;
                        let estimate_plan = FramePlan {
                            estimated_frames: report.input_images,
                            ..Default::default()
                        };
                        let estimate = if let [source] = checkpoint.sources.as_slice() {
                            if let Some(video) = &source.video {
                                crate::pipeline::estimate::estimate_calibrated_brush_stage_ms(
                                    video,
                                    &estimate_plan,
                                    metadata.quality,
                                    &runtime_samples,
                                    Some(&resolved),
                                    state.resolution_policy_version,
                                    dataset.max_edge,
                                )
                            } else {
                                crate::pipeline::estimate::estimate_calibrated_brush_stage_ms_for_images(
                        report.input_images, dataset.max_edge, &estimate_plan, metadata.quality,
                        &runtime_samples, Some(&resolved), state.resolution_policy_version, dataset.max_edge,
                    )
                            }
                        } else {
                            crate::pipeline::estimate::estimate_calibrated_brush_stage_ms_for_images(
                                report.input_images,
                                dataset.max_edge,
                                &estimate_plan,
                                metadata.quality,
                                &runtime_samples,
                                Some(&resolved),
                                state.resolution_policy_version,
                                dataset.max_edge,
                            )
                        };
                        if self.stage_control.handoff.is_cancelled() && !state.brush_complete {
                            let step = if state
                                .brush_training
                                .geometry
                                .as_ref()
                                .is_some_and(|g| g.prepared.is_some())
                            {
                                CompletedStep::Geometry
                            } else {
                                CompletedStep::TrainingDataset
                            };
                            self.stage_boundary(manager, paths, metadata, &mut state, step)
                                .await?;
                        }
                        let outcome = if state.brush_complete {
                            Ok(reusable_brush_candidate(&attempt.brush).ok_or_else(|| {
                                SplatError::Process("Missing completed Brush output".into())
                            })?)
                        } else {
                            self.events.stage(
                                PipelineStage::TrainingSplats,
                                1.,
                                "训练图片准备完成，即将启动训练",
                            );
                            self.events.training_substage("training");
                            self.train_brush_with_oom_retry(
                                manager,
                                &attempt,
                                &mut state,
                                metadata.quality,
                                acceleration,
                                &dataset.path,
                                &initialization,
                                initial,
                                resolved,
                                estimate,
                            )
                            .await
                        };
                        let (validation, invalid) = match outcome {
                            Ok(path) => {
                                super::reshoot_runner::validate_training_candidate(
                                    path,
                                    self.process_manager.child_token(),
                                )
                                .await
                            }
                            Err(error) => {
                                let invalid =
                                    crate::pipeline::reshoot::explicit_numeric_divergence(&error);
                                (Err(error), invalid)
                            }
                        };
                        match validation {
                            Ok(path) => {
                                state.brush_complete = true;
                                let ply = inspect_gaussian_ply(&path).map_err(|error| error.with_io_diagnostic(
                                    "training_preparation_operation=validate_brush_output\npath_role=brush_candidate\nio_substep=read_and_validate"
                                ))?;
                                let output = ProjectOutput {
                                    final_ply: paths.project.join("final.ply"),
                                    file_size: ply.file_size,
                                    splat_count: ply.splat_count,
                                    input_images: report.input_images,
                                    registered_images: report.registered_images,
                                    registered_ratio: report.registered_ratio,
                                    points_3d: report.points_3d,
                                };
                                Box::pin(self.freeze_geometry_raw(
                                    manager, paths, &mut state, &path, &output,
                                ))
                                .await
                                .map_err(|e| {
                                    e.in_geometry_operation(crate::error::GEOMETRY_PUBLICATION)
                                })?;
                                state.validated_output = Some(output);
                                self.record_collection_artifacts(paths, &mut state).await?;
                                manager
                                    .write_state_for_training(&paths.state, &state)
                                    .await?;
                                break;
                            }
                            Err(error) => {
                                let fallback = invalid
                        && apply_execution_plan_fallback(
                            &mut state,
                            crate::pipeline::reshoot::AlgorithmFailure::InvalidWarmResult,
                        );
                                if !fallback {
                                    return Err(
                                        if let Some(previous) = previous_training_failure {
                                            error.with_previous_attempt(previous)
                                        } else {
                                            error
                                        },
                                    );
                                }
                                previous_training_failure = Some(error);
                                state.brush_complete = false;
                                crate::pipeline::splat_budget::switch_to_sparse_initialization(
                                    &mut state,
                                    report.points_3d,
                                    launch_memory,
                                )?;
                                if let Some(inputs) = &mut state.inputs {
                                    inputs.init_sh_degree = None;
                                }
                                // The dataset is unchanged by a Warm -> Cold
                                // switch; retain its identity for safe isolation.
                                state.validated_output = None;
                                if let Err(save_error) =
                                    manager.write_state_for_training(&paths.state, &state).await
                                {
                                    // The failed durable barrier stops the Cold
                                    // attempt; keep its original training cause
                                    // as context, including typed PLY failures.
                                    let previous = previous_training_failure
                                        .as_ref()
                                        .map(ToString::to_string)
                                        .unwrap_or_default();
                                    return Err(SplatError::Diagnostic {
                                        source: Box::new(save_error),
                                        detail: format!(
                                            "previous_attempt_context_only=true\n{}",
                                            crate::diagnostics::redact::sanitize(
                                                &previous.chars().take(2_048).collect::<String>(),
                                                &[],
                                            )
                                        ),
                                    });
                                }
                                self.mark_automatic_retry();
                                self.events.stage(
                                    PipelineStage::TrainingSplats,
                                    0.,
                                    "当前方案未能完成，正在自动改用更耗时的方案。",
                                );
                            }
                        }
                    }
                    // The validated output is persisted in the same training
                    // checkpoint above, including an immutable raw receipt for
                    // geometry tasks. Publication does not need Brush again.
                    debug_assert!(state.validated_output.is_some());
                }
                GenerationAction::Publish => {
                    let candidate = completed_candidate.expect("validated completed candidate");
                    let output = match state.validated_output.clone() {
                        Some(output) => output,
                        None => {
                            let model =
                                if state.gps.as_ref().is_some_and(|g| g.status == "complete") {
                                    paths.colmap.join("gps-v1/model")
                                } else {
                                    authority.clone()
                                };
                            let report = insv_rig::report(
                                &model,
                                names.len() as u64,
                                checkpoint.insv_rig.is_some(),
                            )?;
                            let ply = inspect_gaussian_ply(&candidate)?;
                            ProjectOutput {
                                final_ply: paths.project.join("final.ply"),
                                file_size: ply.file_size,
                                splat_count: ply.splat_count,
                                input_images: report.input_images,
                                registered_images: report.registered_images,
                                registered_ratio: report.registered_ratio,
                                points_3d: report.points_3d,
                            }
                        }
                    };
                    let warning = crate::pipeline::inputs::source_adoption_warning(&checkpoint);
                    let training_attempt = state
                        .reshoot
                        .as_ref()
                        .and_then(|r| r.recipe.as_ref())
                        .map_or(0, |r| r.training_fallbacks);
                    let attempt = stage_control::training_dir_name(&state, training_attempt);
                    return self
                        .publish_work_order(
                            manager, paths, metadata, &mut state, &candidate, output, attempt,
                            warning,
                        )
                        .await;
                }
            }
        }
    }

    async fn collection_gps(
        &self,
        manager: &ProjectManager,
        paths: &ProjectPaths,
        metadata: &ProjectMetadata,
        state: &mut PipelineStateFile,
        c: &mut InputCheckpoint,
        visual: &Path,
    ) -> Result<PathBuf> {
        use crate::reconstruction::gps;
        if c.imported_reconstruction || c.insv_rig.is_some() {
            return Ok(visual.into());
        }
        // Recovering the same run's disposable SQLite cache does not grant a
        // previously abandoned GPS attempt or require reopening source images.
        if state.gps.as_ref().is_some_and(|checkpoint| {
            checkpoint.database_recovery_visual_only && checkpoint.status == "fallback"
        }) {
            if self.process_manager.child_token().is_cancelled() {
                return Err(SplatError::Cancelled);
            }
            self.gps_log(gps::FALLBACK_MESSAGE, true);
            return Ok(visual.into());
        }
        let local = paths.work.join("gps/manifest.json");
        let mut origin = None;
        let records = if state.gps.as_ref().is_some_and(|g| g.status != "pending")
            && local.is_file()
        {
            let manifest: gps::Manifest = serde_json::from_slice(&tokio::fs::read(local).await?)?;
            if state.gps.as_ref().is_some_and(|g| g.reference_valid) && metadata.reshoot.is_some() {
                origin = manifest.origin;
            }
            manifest.records
        } else {
            let mut candidates = vec![];
            let mut records = vec![];
            if metadata.reshoot.is_some() {
                let snapshot = paths.work.join("reshoot-snapshot-v3");
                let old = snapshot.join("gps/manifest.json");
                let saved = tokio::fs::read(snapshot.join("source/context.json"))
                    .await
                    .ok()
                    .and_then(|bytes| {
                        serde_json::from_slice::<FrozenReshootSourceContext>(&bytes).ok()
                    });
                if let (Some(saved), Ok(bytes)) = (saved, tokio::fs::read(old).await) {
                    if let Ok(manifest) = serde_json::from_slice::<gps::Manifest>(&bytes) {
                        if saved.gps.as_ref().is_some_and(|g| {
                            g.fingerprint == gps::fingerprint(&manifest.records).unwrap_or_default()
                                && g.manifest_identity.as_ref()
                                    == gps::manifest_identity(&manifest).ok().as_ref()
                        }) {
                            if saved.gps.as_ref().is_some_and(|g| g.reference_valid) {
                                origin = manifest.origin;
                            }
                            records = manifest.records;
                        }
                    }
                }
                if records.is_empty() {
                    if let Some(source) = c.sources.iter().find(|s| s.id == "__source") {
                        candidates.extend(
                            source
                                .names
                                .iter()
                                .map(|n| (n.clone(), paths.frames.join(n))),
                        );
                    }
                }
            }
            for source in &c.sources {
                if source.video.is_none() && source.id != "__source" {
                    for original in &source.originals {
                        self.authorize_external_path(original)?;
                    }
                    candidates.extend(
                        source
                            .names
                            .iter()
                            .cloned()
                            .zip(source.originals.iter().cloned()),
                    );
                }
            }
            let cancel = self.process_manager.child_token();
            records.extend(
                crate::presets::spawn_pipeline_blocking(move || gps::collect(&candidates, &cancel))
                    .await
                    .map_err(|e| SplatError::Process(e.to_string()))??,
            );
            records
        };
        let record_names = records
            .iter()
            .map(|record| record.name.clone())
            .collect::<HashSet<_>>();
        state.gps.get_or_insert_with(gps::Checkpoint::pending);
        // Only an Incremental execution plan is allowed to anchor GPS BA to
        // the frozen source. A Full fallback deliberately releases old poses
        // and intrinsics, even though the task still has reshoot provenance.
        let base = collection_gps_base_model(paths, c);
        let fixed = paths.colmap.join("gps-fixed-cameras.txt");
        if let Some(base) = &base {
            tokio::fs::write(
                &fixed,
                crate::reconstruction::colmap_model::read_cameras(base)?
                    .iter()
                    .map(|c| c.id.to_string())
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
            .await?;
        }
        let result = self
            .apply_gps(
                manager,
                paths,
                state,
                records,
                origin,
                visual,
                base.as_deref(),
                base.as_ref().map(|_| fixed.as_path()),
            )
            .await?
            .unwrap_or_else(|| visual.into());
        let registered = crate::reconstruction::colmap_model::read_registered_images(&result)?
            .into_iter()
            .map(|image| image.name)
            .collect::<HashSet<_>>();
        c.gps_assistance = crate::pipeline::inputs::GpsAssistance::participating(
            c,
            &record_names,
            &registered,
            state.gps.as_ref().map(|g| g.status.as_str()),
        );
        state.inputs = Some(c.clone());
        manager.write_state(&paths.state, state).await?;
        Ok(result)
    }
    /// The compatibility route is a one-way change before any reconstruction
    /// or training recipe is adopted. Normal database recovery supplies its
    /// durable barrier; never reuse the two-camera database for a panorama.
    pub(super) async fn fallback_recording(
        &self,
        manager: &ProjectManager,
        paths: &ProjectPaths,
        state: &mut PipelineStateFile,
        c: &mut InputCheckpoint,
    ) -> Result<()> {
        if self.process_manager.child_token().is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        if c.insv_rig.is_none()
            || state.reconstruction_complete
            || state.reshoot.is_some()
            || state.brush_training.dataset_identity.is_some()
            || c.bridge_used
        {
            return Err(SplatError::Process(NO_COLLECTION_MODEL.into()));
        }
        // The recovery barrier persists the prepared manifest before moving
        // the database. It must already describe the panorama at that point.
        *state = *Box::pin(review_masks::panorama_fallback(
            paths,
            state,
            c,
            self.execution_run_id,
            &self.process_manager.child_token(),
        ))
        .await?;
        self.begin_database_rebuild(manager, paths, state, "recording_rig_no_model")
            .await?;
        *c = state
            .inputs
            .clone()
            .ok_or_else(|| SplatError::Process("INPUT_CHANGED".into()))?;
        self.mark_automatic_retry();
        colmap::append_explanation(&paths.logs.join("colmap.log"),
            "[OOOSplat] INSV rig did not produce a usable model; retrying once with the panorama inputs.\n").await;
        Ok(())
    }

    async fn collection_features(
        &self,
        manager: &ProjectManager,
        paths: &ProjectPaths,
        state: &mut PipelineStateFile,
        c: &mut InputCheckpoint,
        accel: &crate::engines::ColmapAccelerationStatus,
    ) -> Result<()> {
        if state.features_complete {
            return Ok(());
        }
        self.events
            .stage(PipelineStage::ExtractingFeatures, 0., "正在提取画面信息");
        let db = paths.colmap.join("database.db");
        if tokio::fs::try_exists(&db).await? {
            // Never rename only the main file while a same-name WAL/journal
            // survives. Persist a whole-cache barrier, including interrupted
            // partial feature extraction, before creating a new database.
            state.inputs = Some(c.clone());
            self.begin_database_rebuild(manager, paths, state, "incomplete_feature_database")
                .await?;
            *c = state.inputs.clone().ok_or_else(|| {
                SplatError::Process("Missing prepared inputs after database archive".into())
            })?;
        }
        if execution_plan_is_reshoot(c) {
            tokio::fs::copy(paths.colmap.join("base-database.db"), &db).await?;
            super::reshoot_runner::sync_refined_cameras(&db, &paths.colmap.join("base-model"))?;
        }
        if c.insv_rig.is_some() {
            let (_, output) = self
                .colmap_call(
                    ColmapStep::FeatureExtraction,
                    Box::pin(self.extract_rig_features(paths, c, state.preset, accel)),
                )
                .await?;
            state.inputs = Some(c.clone());
            state.features_complete = true;
            self.record_checked_artifacts(
                paths,
                state,
                Some((ColmapStep::FeatureDatabase, output)),
            )
            .await?;
            return manager.write_state(&paths.state, state).await;
        }
        let quality = state.preset;
        let configured_features = stage_control::overrides(state).max_features;
        let reshoot_plan = execution_plan_is_reshoot(c);
        let groupings = c
            .sources
            .iter()
            .map(|source| {
                if source.id == "__source" {
                    Ok(None)
                } else {
                    crate::pipeline::camera_groups::collection_feature_groups(paths, c, source)
                        .map(Some)
                }
            })
            .collect::<Result<Vec<_>>>()?;
        let mut display_groups = Vec::new();
        for (source, grouping) in c.sources.iter().zip(&groupings) {
            if source.id == "__source" {
                continue;
            }
            let Some(grouping) = grouping else {
                continue;
            };
            for (group_index, group) in grouping.groups.iter().enumerate() {
                display_groups.push((
                    format!("collection:{}:{group_index}", source.id),
                    group.len() as u64,
                ));
            }
        }
        // A shared database produced by several groups cannot identify the
        // writer of a bad row. In that case keep only the validation step.
        let single_group = display_groups.len() == 1;
        let mut output = ColmapOutput::default();
        let feature_progress = FeatureProgressScope::new(display_groups);
        for (si, (s, grouping)) in c.sources.iter_mut().zip(groupings).enumerate() {
            if s.id == "__source" {
                continue;
            }
            let Some(grouping) = grouping else {
                continue;
            };
            self.events.source(Some(&s.id));
            let reused = grouping.existing_camera_id;
            let groups = grouping.groups;
            s.camera_assignment = Some(crate::pipeline::reshoot::CameraAssignment {
                version: 1,
                reused_camera_id: reused,
            });
            if reshoot_plan {
                self.events.send(PipelineStage::ExtractingFeatures,Some(PipelineEngine::System),EventKind::Log,EventLevel::Info,None,true,if reused.is_some(){"补拍相机设置：沿用原设置"}else if matches!(&c.request,GenerationInputs::Materials{items} if items.iter().any(|i|i.id==s.id&&i.camera_relation==Some(crate::pipeline::reshoot::CameraRelation::Same))){"补拍相机设置：条件不兼容，独立处理"}else{"补拍相机设置：独立处理"},None,None,None);
            }
            for (gi, group) in groups.iter().enumerate() {
                let list = paths.colmap.join(format!("source-{si}-group-{gi}.txt"));
                write_image_list(&list, group).await?;
                let dims = if s.projection == VideoProjection::Equirectangular {
                    let h = crate::video::image_projection::inspect(
                        &paths.colmap_frames.join(&group[0]),
                    )?;
                    Some((h.width, h.height))
                } else {
                    None
                };
                let (max_size, max_features) =
                    collection_feature_limits(quality, dims.map(|(width, _)| width));
                let frozen_masks = s
                    .feature_mask_names
                    .as_ref()
                    .map(|names| {
                        let count = group.iter().filter(|name| names.contains(*name)).count();
                        if count != 0 && count != group.len() {
                            return Err(SplatError::Process(
                                "Inconsistent feature group mask checkpoint".into(),
                            ));
                        }
                        Ok(count != 0)
                    })
                    .transpose()?;
                let masks = feature_masks_for_group(
                    paths,
                    group,
                    frozen_masks.unwrap_or_else(|| source_requires_feature_masks(s)),
                    self.process_manager.child_token(),
                )
                .await?;
                if frozen_masks.is_some_and(|expected| expected != masks.is_some()) {
                    return Err(SplatError::Process(
                        "Prepared feature masks have changed".into(),
                    ));
                }
                let extraction = colmap::extract_reshoot_group(
                    &self.engines.colmap,
                    &db,
                    colmap::ReshootFeatureOptions {
                        images: &paths.colmap_frames,
                        list: &list,
                        masks: masks.as_deref(),
                        panorama_dimensions: dims,
                        existing_camera_id: reused,
                        camera_params: None,
                        max_size,
                        max_features: configured_features.unwrap_or(max_features),
                    },
                    paths.logs.join("colmap.log"),
                    &self.process_manager,
                    Some(self.feature_process_observer(
                        PipelineStage::ExtractingFeatures,
                        &feature_progress,
                        format!("collection:{}:{gi}", s.id),
                    )),
                    accel.gpu_index(),
                );
                // The extractor first verifies only this group's rows. That
                // check has a unique producer even in a shared database.
                let (_, group_output) = self
                    .colmap_call(ColmapStep::FeatureExtraction, extraction)
                    .await?;
                if single_group {
                    output = group_output;
                }
                self.complete_feature_group(
                    PipelineStage::ExtractingFeatures,
                    &feature_progress,
                    format!("collection:{}:{gi}", s.id),
                );
            }
        }
        let cameras = (|| -> Result<()> {
            let db_error = |error| {
                crate::reconstruction::direct_input::database_read_error_or(error, |error| {
                    SplatError::Process(error.to_string())
                })
                .with_io_diagnostic(
                    "artifact_validation_operation=read_feature_cameras\npath_role=colmap_database",
                )
            };
            let connection = rusqlite::Connection::open_with_flags(
                &db,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .map_err(db_error)?;
            for source in &mut c.sources {
                let mut cameras = std::collections::BTreeSet::new();
                for name in &source.names {
                    let camera: u32 = connection
                        .query_row(
                            "SELECT camera_id FROM images WHERE name=?1",
                            [name],
                            |row| row.get(0),
                        )
                        .map_err(db_error)?;
                    cameras.insert(camera);
                }
                source.camera_ids = cameras.into_iter().collect();
            }
            // Finish our own reader before taking exclusive change evidence for
            // the database. The recorder must distinguish an external writer from
            // a connection retained across this await.
            drop(connection);
            Ok(())
        })();
        cameras.inspect_err(|error| {
            self.reject_colmap(
                ColmapStep::FeatureDatabase,
                std::mem::take(&mut output),
                error,
            )
        })?;
        state.inputs = Some(c.clone());
        state.features_complete = true;
        self.record_checked_artifacts(paths, state, Some((ColmapStep::FeatureDatabase, output)))
            .await?;
        manager.write_state(&paths.state, state).await?;
        self.complete_feature_progress(PipelineStage::ExtractingFeatures, &feature_progress);
        Ok(())
    }
    /// A native matcher is safe only when its database represents one input.
    /// Running it over a collection would invent temporal neighbors between
    /// video batches or replace the deliberately bounded cross-source search.
    fn collection_native_matcher(
        c: &InputCheckpoint,
    ) -> Option<crate::project::ImageMatchingStrategy> {
        let GenerationInputs::Materials { items } = &c.request else {
            return None;
        };
        let ([item], [source]) = (items.as_slice(), c.sources.as_slice()) else {
            return None;
        };
        if source.id == "__source" || source.id != item.id {
            return None;
        }
        Some(if source.video.is_some() {
            crate::project::ImageMatchingStrategy::Sequential
        } else {
            c.stage_control
                .as_deref()
                .and_then(|control| control.overrides.matching)
                .unwrap_or(item.image_matching_strategy)
        })
    }

    fn collection_source_matching_names(
        database: &Path,
        source: &SourceCheckpoint,
    ) -> Result<Vec<String>> {
        let connection = rusqlite::Connection::open_with_flags(
            database,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(|error| SplatError::Process(error.to_string()))?;
        let expected = source
            .names
            .iter()
            .collect::<std::collections::HashSet<_>>();
        if expected.len() != source.names.len() {
            return Err(SplatError::Process("Duplicate source image name".into()));
        }
        let mut statement = connection
            .prepare("SELECT name FROM images ORDER BY image_id")
            .map_err(|error| SplatError::Process(error.to_string()))?;
        let names = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| SplatError::Process(error.to_string()))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| SplatError::Process(error.to_string()))?
            .into_iter()
            .filter(|name| expected.contains(name))
            .collect::<Vec<_>>();
        if names.len() != source.names.len() {
            return Err(SplatError::Process(
                "Source matching image names do not match the feature database".into(),
            ));
        }
        Ok(names)
    }

    fn write_collection_source_pairs(
        writer: &mut impl std::io::Write,
        image_id_order: &[String],
        sequential: bool,
    ) -> Result<()> {
        if sequential {
            // SequentialPairGenerator orders by filename and, by default,
            // uses quadratic overlap: 1, 2, 4, ..., 512 for overlap=10.
            let mut ordered = image_id_order.iter().collect::<Vec<_>>();
            ordered.sort();
            for (index, name) in ordered.iter().enumerate() {
                for exponent in 0..10 {
                    let Some(other) = ordered.get(index + (1usize << exponent)) else {
                        break;
                    };
                    writeln!(writer, "{name} {other}")?;
                }
            }
        } else {
            // ExhaustivePairGenerator's native 50-image blocks intentionally
            // reverse some pairs. Preserve both its block traversal and pair
            // orientation instead of a different row-major upper triangle.
            const BLOCK: usize = 50;
            for start1 in (0..image_id_order.len()).step_by(BLOCK) {
                for start2 in (0..image_id_order.len()).step_by(BLOCK) {
                    let end1 = image_id_order.len().min(start1 + BLOCK);
                    let end2 = image_id_order.len().min(start2 + BLOCK);
                    for index1 in start1..end1 {
                        for index2 in start2..end2 {
                            let local1 = index1 % BLOCK;
                            let local2 = index2 % BLOCK;
                            if (index1 > index2 && local1 <= local2)
                                || (index1 < index2 && local1 < local2)
                            {
                                writeln!(
                                    writer,
                                    "{} {}",
                                    image_id_order[index1], image_id_order[index2]
                                )?;
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    async fn collection_matches(
        &self,
        paths: &ProjectPaths,
        c: &InputCheckpoint,
        quality: Quality,
        accel: &crate::engines::ColmapAccelerationStatus,
        expanded: bool,
        delta: Option<(Vec<expansion::Pair>, expansion::Graph)>,
    ) -> Result<expansion::Change> {
        self.events.source(None);
        use std::io::Write;
        self.events
            .stage(PipelineStage::Matching, 0., "正在匹配图像");
        let db = paths.colmap.join("database.db");
        if let Some((pairs, before)) = delta {
            let list = paths
                .colmap
                .join(format!("expanded-input-pairs-{}.txt", uuid::Uuid::new_v4()));
            let submitted = pairs.len();
            let target = list.clone();
            let cancel = self.process_manager.child_token();
            tokio::task::spawn_blocking(move || -> Result<()> {
                colmap::sfm_identity::check(&cancel)?;
                let mut writer = std::io::BufWriter::new(std::fs::File::create_new(&target)?);
                for (a, b) in pairs {
                    colmap::sfm_identity::check(&cancel)?;
                    writeln!(writer, "{a} {b}")?;
                }
                writer.flush()?;
                Ok(())
            })
            .await
            .map_err(|e| SplatError::Process(e.to_string()))??;
            colmap::match_pairs(
                &self.engines.colmap,
                &db,
                &list,
                paths.logs.join("colmap.log"),
                &self.process_manager,
                Some(self.process_observer(
                    PipelineStage::Matching,
                    PipelineEngine::Colmap,
                    None,
                    ObserverMode::Matching,
                )),
                accel.gpu_index(),
            )
            .await?;
            let after = expansion::graph(db, self.process_manager.child_token()).await?;
            let change = before.delta(&after);
            if let expansion::Change::Verified(ids) = &change {
                colmap::append_explanation(&paths.logs.join("colmap.log"),&format!("[OOOSplat] expansion submitted {submitted} previously untried pairs; {} verified pairs changed\n",ids.len())).await;
                tracing::info!(
                    submitted,
                    changed_verified_pairs = ids.len(),
                    "SfM expanded matching"
                );
            }
            return Ok(change);
        }
        if let Some(strategy) = Self::collection_native_matcher(c) {
            // Preserve the 0.7.1 native block order, sequential overlap and
            // periodic vocabulary queries instead of routing a single input
            // through matches_importer with a different candidate sequence.
            let observer = Some(self.process_observer(
                PipelineStage::Matching,
                PipelineEngine::Colmap,
                None,
                ObserverMode::Matching,
            ));
            match strategy {
                crate::project::ImageMatchingStrategy::Sequential => {
                    colmap::match_sequence(
                        &self.engines.colmap,
                        &db,
                        paths.logs.join("colmap.log"),
                        &self.process_manager,
                        observer,
                        accel.gpu_index(),
                        quality.loop_detection_enabled(true),
                        c.insv_rig.is_some(),
                    )
                    .await
                }
                crate::project::ImageMatchingStrategy::Exhaustive => {
                    colmap::match_exhaustive(
                        &self.engines.colmap,
                        &db,
                        paths.logs.join("colmap.log"),
                        &self.process_manager,
                        observer,
                        accel.gpu_index(),
                    )
                    .await
                }
            }?;
            return Ok(expansion::Change::Unknown);
        }
        let path = paths.colmap.join("input-pairs.txt");
        let mut pairs = std::io::BufWriter::new(std::fs::File::create(&path)?);
        let items = match &c.request {
            GenerationInputs::Materials { items } => items,
            _ => return Ok(expansion::Change::Unknown),
        };
        for (i, a) in c.sources.iter().enumerate() {
            if a.id == "__source" {
                continue;
            }
            let sequential = a.video.is_some()
                || items
                    .iter()
                    .find(|item| item.id == a.id)
                    .is_some_and(|item| {
                        c.stage_control
                            .as_deref()
                            .and_then(|control| control.overrides.matching)
                            .unwrap_or(item.image_matching_strategy)
                            == crate::project::ImageMatchingStrategy::Sequential
                    });
            let ordered_names = Self::collection_source_matching_names(&db, a)?;
            Self::write_collection_source_pairs(&mut pairs, &ordered_names, sequential)?;
            for b in c.sources.iter().take(i) {
                if Self::cross_pairs_exhaustive(a.names.len(), b.names.len()) {
                    for x in &a.names {
                        for y in &b.names {
                            writeln!(pairs, "{x} {y}")?;
                        }
                    }
                } else {
                    let matches = colmap::retrieve_reshoot_pairs(
                        &self.engines.colmap,
                        &db,
                        &b.names,
                        &a.names,
                        if expanded { 60 } else { 30 },
                        paths.logs.join("colmap.log"),
                        &self.process_manager,
                        Some(self.process_observer(
                            PipelineStage::Matching,
                            PipelineEngine::Colmap,
                            None,
                            ObserverMode::Matching,
                        )),
                    )
                    .await?;
                    for (x, y) in matches {
                        writeln!(pairs, "{x} {y}")?;
                    }
                }
            }
            if a.names.len() > 1 && sequential && quality.loop_detection_enabled(true) {
                let matches = colmap::retrieve_source_loop_pairs(
                    &self.engines.colmap,
                    &db,
                    &a.names,
                    paths.logs.join("colmap.log"),
                    &self.process_manager,
                    Some(self.process_observer(
                        PipelineStage::Matching,
                        PipelineEngine::Colmap,
                        None,
                        ObserverMode::Matching,
                    )),
                )
                .await?;
                for (first, second) in matches {
                    writeln!(pairs, "{first} {second}")?;
                }
            }
        }
        pairs.flush()?;
        drop(pairs);
        colmap::match_pairs(
            &self.engines.colmap,
            &db,
            &path,
            paths.logs.join("colmap.log"),
            &self.process_manager,
            Some(self.process_observer(
                PipelineStage::Matching,
                PipelineEngine::Colmap,
                None,
                ObserverMode::Matching,
            )),
            accel.gpu_index(),
        )
        .await?;
        // A valid single-source model already contains that source; it can
        // never enter disconnected-source expansion. Don't fingerprint a
        // large singleton (e.g. an ERP set) solely for this experiment.
        if cfg!(feature = "sfm-match-delta") && !expanded && c.sources.len() > 1 {
            expansion::record(
                &db,
                &self.engines.colmap,
                c,
                quality,
                accel.gpu_index(),
                self.process_manager.child_token(),
            )
            .await?;
        }
        Ok(expansion::Change::Unknown)
    }

    async fn plan_collection_expansion(
        &self,
        paths: &ProjectPaths,
        c: &InputCheckpoint,
        quality: Quality,
        accel: &crate::engines::ColmapAccelerationStatus,
    ) -> Result<expansion::Plan> {
        if !cfg!(feature = "sfm-match-delta") || Self::collection_native_matcher(c).is_some() {
            return Ok(expansion::Plan::Legacy);
        }
        let db = paths.colmap.join("database.db");
        let Some(before) = expansion::verified(
            &db,
            &self.engines.colmap,
            c,
            quality,
            accel.gpu_index(),
            self.process_manager.child_token(),
        )
        .await?
        else {
            return Ok(expansion::Plan::Legacy);
        };
        let mut candidates = Vec::new();
        for (i, a) in c.sources.iter().enumerate() {
            if a.id == "__source" {
                continue;
            }
            for b in c.sources.iter().take(i) {
                if !Self::cross_pairs_exhaustive(a.names.len(), b.names.len()) {
                    candidates.extend(
                        colmap::retrieve_reshoot_pairs(
                            &self.engines.colmap,
                            &db,
                            &b.names,
                            &a.names,
                            60,
                            paths.logs.join("colmap.log"),
                            &self.process_manager,
                            Some(self.process_observer(
                                PipelineStage::Matching,
                                PipelineEngine::Colmap,
                                None,
                                ObserverMode::Matching,
                            )),
                        )
                        .await?,
                    );
                }
            }
        }
        if candidates.is_empty() {
            return Ok(expansion::Plan::Covered);
        }
        let first = db.with_file_name("input-pairs.txt");
        let cancel = self.process_manager.child_token();
        let novel = tokio::task::spawn_blocking(move || {
            let remaining = expansion::unattempted(&first, candidates, &cancel)?;
            expansion::without_stored(&db, remaining, &cancel)
        })
        .await
        .map_err(|e| SplatError::Process(e.to_string()))??;
        Ok(if novel.is_empty() {
            expansion::Plan::Covered
        } else {
            expansion::Plan::Match(novel, before)
        })
    }

    fn cross_pairs_exhaustive(a: usize, b: usize) -> bool {
        a.saturating_mul(b) <= 20_000
    }
    async fn collection_reconcile_after_bridge(
        &self,
        manager: &ProjectManager,
        paths: &ProjectPaths,
        state: &mut PipelineStateFile,
        checkpoint: &mut InputCheckpoint,
        quality: Quality,
        acceleration: &crate::engines::ColmapAccelerationStatus,
    ) -> Result<()> {
        let authority = paths.colmap.join("authoritative");
        let base = paths.colmap.join("base-model");
        let input_count = checkpoint
            .sources
            .iter()
            .map(|source| source.names.len() as u64)
            .sum();
        let mut rerun_mapper = false;
        loop {
            if std::mem::take(&mut rerun_mapper) {
                let incremental = execution_plan_is_incremental(checkpoint);
                let (transparent, mut output) = self
                    .colmap_call(
                        ColmapStep::MapperInitialization,
                        self.collection_mapper(
                            paths,
                            checkpoint,
                            state,
                            incremental.then_some(base.as_path()),
                            acceleration,
                        ),
                    )
                    .await?;
                state.actual_transparency = Some(transparent);
                let (selected, _) = self.require_colmap_model(
                    &mut output,
                    colmap::select_with_summary(&sparse_attempt(paths, state), input_count),
                    NO_COLLECTION_MODEL,
                )?;
                if incremental && !collection_coordinates_match(&base, &selected)? {
                    let fallback = apply_execution_plan_fallback(
                        state,
                        crate::pipeline::reshoot::AlgorithmFailure::CoordinateMismatch,
                    );
                    if fallback {
                        checkpoint.execution_plan = state
                            .inputs
                            .as_ref()
                            .and_then(|inputs| inputs.execution_plan.clone());
                        prepare_collection_reconstruction_retry(state, checkpoint);
                        self.record_collection_artifacts(paths, state).await?;
                        manager.write_state(&paths.state, state).await?;
                        self.mark_automatic_retry();
                        rerun_mapper = true;
                        continue;
                    }
                    let error = SplatError::Process(
                        "Reshoot reconstruction changed the frozen source coordinate frame".into(),
                    );
                    self.reject_colmap(ColmapStep::ModelAdoption, output, &error);
                    return Err(error);
                }
                read_model(&selected)
                    .and_then(|model| model.write(&authority))
                    .inspect_err(|error| {
                        self.reject_colmap(
                            ColmapStep::ModelAdoption,
                            std::mem::take(&mut output),
                            error,
                        );
                    })?;
                state.reconstruction_complete = true;
                state.inputs = Some(checkpoint.clone());
                self.record_checked_artifacts(
                    paths,
                    state,
                    Some((ColmapStep::ModelAdoption, output)),
                )
                .await?;
                manager.write_state(&paths.state, state).await?;
            }

            let registered = read_registered_images(&authority)?;
            let registered = registered
                .iter()
                .map(|image| image.name.as_str())
                .collect::<HashSet<_>>();
            let missing_sources = checkpoint
                .sources
                .iter()
                .filter(|source| source.id != "__source" && !source.names.is_empty())
                .filter(|source| {
                    !source
                        .names
                        .iter()
                        .any(|name| registered.contains(name.as_str()))
                })
                .count();
            let new_source_count = checkpoint
                .sources
                .iter()
                .filter(|source| source.id != "__source" && !source.names.is_empty())
                .count();

            // The normal 30-candidate pass and video Bridge have both run. One
            // bounded 60-candidate expansion is now allowed for disconnected
            // sources without inventing another coordinate system.
            if missing_sources > 0 && !checkpoint.expanded_matching {
                let plan = if cfg!(feature = "sfm-match-delta")
                    && crate::pipeline::artifacts::unchanged_model_for_expansion(
                        paths,
                        state,
                        self.process_manager.child_token(),
                    )
                    .await?
                {
                    self.plan_collection_expansion(paths, checkpoint, quality, acceleration)
                        .await?
                } else {
                    expansion::Plan::Legacy
                };
                let delta = match plan {
                    expansion::Plan::Covered if state.reconstruction_complete => {
                        // No DB write, no invalidation. The existing model still has to
                        // satisfy the normal per-source and reshoot adoption checks.
                        colmap::sfm_identity::check(&self.process_manager.child_token())?;
                        checkpoint.expanded_matching = true;
                        state.inputs = Some(checkpoint.clone());
                        manager.write_state(&paths.state, state).await?;
                        colmap::append_explanation(&paths.logs.join("colmap.log"),"[OOOSplat] expansion already covered by completed matching; retained the validated Mapper result\n").await;
                        tracing::info!("SfM expansion covered by completed matcher; keeping authoritative model");
                        self.process_manager.observe_fact(
                            crate::pipeline::run_observation::Fact::Expansion(
                                crate::pipeline::run_observation::Expansion::AlreadyCovered,
                            ),
                        );
                        continue;
                    }
                    expansion::Plan::Match(pairs, graph) => Some((pairs, graph)),
                    _ => None,
                };
                let previous = (
                    state.reconstruction_complete,
                    state.brush_complete,
                    state.validated_output.clone(),
                    state.gps.clone(),
                );
                let saved_model = state
                    .artifact_manifests
                    .entries
                    .get("reconstruction")
                    .cloned();
                // Make the mapper result non-reusable before mutating the
                // match database. If matching is interrupted, resume may run
                // the mapper once against the partial (still valid) database,
                // then this idempotent expansion is attempted again. The
                // completion flag is persisted only after COLMAP succeeds.
                state.matching_complete = false;
                state.reconstruction_complete = false;
                state.brush_complete = false;
                state.validated_output = None;
                state.gps = None;
                state.stage = PipelineStage::Matching;
                checkpoint.insv_scale = None;
                state.inputs = Some(checkpoint.clone());
                self.record_collection_artifacts(paths, state).await?;
                manager.write_state(&paths.state, state).await?;
                let (change, output) = self
                    .colmap_call(
                        ColmapStep::Matching,
                        self.collection_matches(
                            paths,
                            checkpoint,
                            quality,
                            acceleration,
                            true,
                            delta,
                        ),
                    )
                    .await?;
                rerun_mapper = change.needs_mapper() || !previous.0;
                if !rerun_mapper {
                    rerun_mapper = match saved_model {
                        Some(saved) => {
                            !crate::pipeline::artifacts::matches_expansion_model(
                                paths,
                                saved,
                                self.process_manager.child_token(),
                            )
                            .await?
                        }
                        None => true,
                    };
                }
                if !rerun_mapper {
                    (
                        state.reconstruction_complete,
                        state.brush_complete,
                        state.validated_output,
                        state.gps,
                    ) = previous;
                }
                checkpoint.expanded_matching = true;
                state.matching_complete = true;
                state.stage = PipelineStage::Reconstructing;
                state.inputs = Some(checkpoint.clone());
                self.record_checked_artifacts(
                    paths,
                    state,
                    Some((ColmapStep::MatchingDatabase, output)),
                )
                .await?;
                manager.write_state(&paths.state, state).await?;
                use crate::pipeline::run_observation::{Expansion, Fact};
                let decision = if !rerun_mapper {
                    Expansion::NoChangedGeometry
                } else if !previous.0 {
                    Expansion::UnverifiedModel
                } else {
                    match change {
                        expansion::Change::Verified(ref pairs) if !pairs.is_empty() => {
                            Expansion::ChangedGeometry
                        }
                        expansion::Change::Unknown => Expansion::UnverifiedMatches,
                        _ => Expansion::UnverifiedModel,
                    }
                };
                self.process_manager.observe_fact(Fact::Expansion(decision));
                continue;
            }

            let require_new = checkpoint
                .execution_plan
                .as_ref()
                .map_or(state.reshoot.is_some(), |plan| {
                    plan.success.require_any_new_source
                });
            let allow_partial = checkpoint
                .execution_plan
                .as_ref()
                .is_none_or(|plan| plan.success.allow_partial_new_sources);
            if require_new && new_source_count > 0 && missing_sources == new_source_count {
                let fallback = apply_execution_plan_fallback(
                    state,
                    crate::pipeline::reshoot::AlgorithmFailure::NoNewRegistrations,
                );
                if fallback {
                    checkpoint.execution_plan = state
                        .inputs
                        .as_ref()
                        .and_then(|inputs| inputs.execution_plan.clone());
                    prepare_collection_reconstruction_retry(state, checkpoint);
                    self.record_collection_artifacts(paths, state).await?;
                    manager.write_state(&paths.state, state).await?;
                    self.mark_automatic_retry();
                    rerun_mapper = true;
                    continue;
                }
                return Err(SplatError::Process(
                    "补拍画面没有成功加入原项目。请确保新旧素材有足够重叠。".into(),
                ));
            }
            if missing_sources > 0 && !allow_partial {
                return Err(SplatError::Process(
                    "补拍画面没有成功加入原项目。请确保新旧素材有足够重叠。".into(),
                ));
            }
            return Ok(());
        }
    }

    async fn collection_mapper(
        &self,
        paths: &ProjectPaths,
        c: &InputCheckpoint,
        state: &PipelineStateFile,
        input: Option<&Path>,
        accel: &crate::engines::ColmapAccelerationStatus,
    ) -> Result<bool> {
        self.events.source(None);
        let names = c
            .sources
            .iter()
            .flat_map(|s| s.names.clone())
            .collect::<Vec<_>>();
        let list = paths.colmap.join("mapper-images.txt");
        write_image_list(&list, &names).await?;
        let transparent =
            has_transparency(&paths.frames, &names, &self.process_manager.child_token())?;
        let output = sparse_attempt(paths, state);
        if output.exists() {
            tokio::fs::rename(
                &output,
                output.with_extension(format!("previous-{}", uuid::Uuid::new_v4())),
            )
            .await?;
        }
        self.events
            .stage(PipelineStage::Reconstructing, 0., "正在还原拍摄场景");
        let erp = c
            .sources
            .iter()
            .any(|s| s.projection == VideoProjection::Equirectangular)
            || c.execution_plan
                .as_ref()
                .is_some_and(|plan| plan.source_has_erp);
        // This describes the entire reconstruction, including a frozen ERP
        // source, not whichever newly prepared source last set UI context.
        let mapper_observer_mode = ObserverMode::mapper_for_projection(erp);
        if let Some(rig) = &c.insv_rig {
            let dir = insv_rig::root(paths, rig)?;
            Box::pin(colmap::map_recording_rig(
                &self.engines.colmap,
                &paths.colmap.join("database.db"),
                &dir.join("images"),
                &output,
                colmap::MapperBaPolicy {
                    policy_version: state.ba_policy_version,
                    automatic_optimization: true,
                    gpu_index: accel.gpu_index(),
                    panorama: true,
                    ..Default::default()
                },
                paths.logs.join("colmap.log"),
                &self.process_manager,
                Some(self.process_observer(
                    PipelineStage::Reconstructing,
                    PipelineEngine::Colmap,
                    Some(names.len() as u64),
                    mapper_observer_mode,
                )),
            ))
            .await?;
            return Ok(false);
        }
        if !erp && !execution_plan_is_reshoot(c) {
            let scope = if state.reshoot.is_some() || c.sources.iter().any(|s| s.id == "__source") {
                colmap::MapperScope::Other
            } else {
                colmap::MapperScope::OrdinaryVisual
            };
            return colmap::map_visual(
                &self.engines.colmap,
                &paths.colmap.join("database.db"),
                &paths.colmap_frames,
                input,
                &output,
                transparent,
                colmap::MapperBaPolicy::for_mapper(
                    state.ba_policy_version,
                    true,
                    accel.gpu_index(),
                ),
                scope,
                paths.logs.join("colmap.log"),
                &self.process_manager,
                Some(self.process_observer(
                    PipelineStage::Reconstructing,
                    PipelineEngine::Colmap,
                    Some(names.len() as u64),
                    mapper_observer_mode,
                )),
            )
            .await
            .map(|_| transparent);
        }
        let fixed = paths.colmap.join("fixed-cameras.txt");
        if let Some(base) = input {
            tokio::fs::write(
                &fixed,
                crate::reconstruction::colmap_model::read_cameras(base)?
                    .iter()
                    .map(|c| c.id.to_string())
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
            .await?;
        }
        colmap::map_reshoot(
            &self.engines.colmap,
            &paths.colmap.join("database.db"),
            colmap::ReshootMapperOptions {
                images: &paths.colmap_frames,
                input,
                output: &sparse_attempt(paths, state),
                image_list: &list,
                fixed_cameras: input.map(|_| fixed.as_path()),
                panorama: erp,
                allow_two_view_tracks: transparent,
            },
            colmap::MapperBaPolicy {
                policy_version: state.ba_policy_version,
                automatic_optimization: true,
                gpu_index: accel.gpu_index(),
                panorama: erp,
                ..Default::default()
            },
            paths.logs.join("colmap.log"),
            &self.process_manager,
            Some(self.process_observer(
                PipelineStage::Reconstructing,
                PipelineEngine::Colmap,
                Some(names.len() as u64),
                mapper_observer_mode,
            )),
        )
        .await
        .map(|_| transparent)
    }
}

fn sparse_attempt(paths: &ProjectPaths, state: &PipelineStateFile) -> PathBuf {
    paths.colmap.join(format!(
        "sparse-attempt-{}",
        state
            .inputs
            .as_ref()
            .and_then(|inputs| inputs.execution_plan.as_ref())
            .map(|plan| plan.fallback.reconstruction_fallbacks_used)
            .or_else(|| {
                state
                    .reshoot
                    .as_ref()
                    .and_then(|reshoot| reshoot.recipe.as_ref())
                    .map(|recipe| recipe.reconstruction_fallbacks)
            })
            .unwrap_or(0)
    ))
}
fn model_projection(model: &crate::reconstruction::direct_input::Model) -> VideoProjection {
    let erp = model
        .images
        .iter()
        .filter(|i| {
            model
                .cameras
                .iter()
                .any(|c| c.id == i.pose.camera_id && c.model_id == 17)
        })
        .count();
    if erp == model.images.len() {
        VideoProjection::Equirectangular
    } else if erp == 0 {
        VideoProjection::Perspective
    } else {
        VideoProjection::Auto
    }
}

fn collection_candidate(paths: &ProjectPaths, state: &PipelineStateFile) -> Option<PathBuf> {
    let attempt = state
        .reshoot
        .as_ref()
        .and_then(|value| value.recipe.as_ref())
        .map_or(0, |recipe| recipe.training_fallbacks);
    reusable_brush_candidate(
        &paths
            .brush
            .join(stage_control::training_dir_name(state, attempt)),
    )
}

fn execution_plan_is_incremental(checkpoint: &InputCheckpoint) -> bool {
    checkpoint.execution_plan.as_ref().is_some_and(|plan| {
        matches!(
            plan.reconstruction,
            crate::pipeline::execution_plan::ReconstructionPlan::Incremental { .. }
        )
    })
}

fn collection_gps_base_model(
    paths: &ProjectPaths,
    checkpoint: &InputCheckpoint,
) -> Option<PathBuf> {
    execution_plan_is_incremental(checkpoint).then(|| paths.colmap.join("base-model"))
}

pub(super) fn execution_plan_is_reshoot(checkpoint: &InputCheckpoint) -> bool {
    checkpoint.execution_plan.as_ref().is_some_and(|plan| {
        plan.matching == crate::pipeline::execution_plan::MatchPlan::ReshootCrossSource
    })
}

/// Apply a user-authorized algorithm fallback and immediately rebuild the
/// execution plan. Runtime code reads the rebuilt plan; the recipe remains the
/// durable answer/counter record used to derive it.
fn apply_execution_plan_fallback(
    state: &mut PipelineStateFile,
    failure: crate::pipeline::reshoot::AlgorithmFailure,
) -> bool {
    let allowed = state
        .inputs
        .as_ref()
        .and_then(|inputs| inputs.execution_plan.as_ref())
        .is_some_and(|plan| plan.fallback.allow_algorithm_fallback);
    if !allowed
        || state
            .generation_policy
            .is_some_and(|policy| !policy.auto_retry_enabled)
    {
        return false;
    }
    let Some(mut next_recipe) = state
        .reshoot
        .as_ref()
        .and_then(|reshoot| reshoot.recipe.clone())
    else {
        return false;
    };
    if !next_recipe.fallback(failure) {
        return false;
    }
    let Some(seed) = state
        .inputs
        .as_ref()
        .and_then(|inputs| inputs.execution_plan.as_ref())
        .and_then(|plan| plan.source_model.clone())
    else {
        return false;
    };
    let next_plan = crate::pipeline::execution_plan::ExecutionPlan::reshoot(&next_recipe, seed);
    if let Some(recipe) = state
        .reshoot
        .as_mut()
        .and_then(|reshoot| reshoot.recipe.as_mut())
    {
        *recipe = next_recipe;
    }
    if let Some(inputs) = state.inputs.as_mut() {
        inputs.execution_plan = Some(next_plan);
    }
    true
}

/// Persists an automatic reconstruction fallback as a pending operation, not
/// as a completed reconstruction. This is deliberately shared by coordinate
/// mismatch and zero-new-registration fallbacks so a crash after saving the
/// changed plan cannot skip the mapper on resume.
fn prepare_collection_reconstruction_retry(
    state: &mut PipelineStateFile,
    checkpoint: &mut InputCheckpoint,
) {
    state.reconstruction_complete = false;
    state.brush_complete = false;
    state.validated_output = None;
    state.gps = None;
    state.stage = PipelineStage::Reconstructing;
    checkpoint.insv_scale = None;
    checkpoint.reference_image = None;
    checkpoint.source_adoption.clear();
    checkpoint.unused.clear();
    state.inputs = Some(checkpoint.clone());
}

fn collection_coordinates_match(base: &Path, updated: &Path) -> Result<bool> {
    let old = read_model(base)?;
    let new = read_model(updated)?;
    for camera in old.cameras {
        if !new.cameras.contains(&camera) {
            return Ok(false);
        }
    }
    for image in old.images {
        let pose = image.pose;
        let Some(other) = new
            .images
            .iter()
            .map(|i| &i.pose)
            .find(|p| p.id == pose.id && p.camera_id == pose.camera_id && p.name == pose.name)
        else {
            return Ok(false);
        };
        let dot = pose
            .qvec
            .iter()
            .zip(other.qvec)
            .map(|(a, b)| a * b)
            .sum::<f64>();
        if (1. - dot.abs()).abs() > 1e-10
            || pose
                .tvec
                .iter()
                .zip(other.tvec)
                .any(|(a, b)| (a - b).abs() > 1e-8 * (1. + a.abs()))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

const NO_COLLECTION_MODEL: &str = "稀疏重建没有可用的注册图像或三维点";

#[cfg(test)]
fn best_model(root: &Path, count: u64) -> Result<(PathBuf, ReconstructionReport)> {
    colmap::select_reconstruction_model(root, count)?
        .ok_or_else(|| SplatError::Process(NO_COLLECTION_MODEL.into()))
}
fn source_requires_feature_masks(source: &SourceCheckpoint) -> bool {
    // Old frame checkpoints can default an absent Alpha field to false. A
    // saved true source channel must not silently lose its prepared masks.
    if let Some(receipt) = &source.mask_preparation {
        return receipt
            .views
            .values()
            .any(|view| view.feature_sha256.is_some());
    }
    source
        .frames
        .as_ref()
        .is_some_and(|frames| frames.has_alpha)
        || source.video.as_ref().is_some_and(|video| video.has_alpha)
        || source
            .image_sequence
            .as_ref()
            .is_some_and(|images| images.has_alpha)
}

async fn feature_masks_for_group(
    paths: &ProjectPaths,
    names: &[String],
    required: bool,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<Option<PathBuf>> {
    let images = paths.colmap_frames.clone();
    let masks = paths.masks.clone();
    let selected = masks.clone();
    let names = names.to_vec();
    let enabled = crate::presets::spawn_pipeline_blocking(move || {
        crate::pipeline::feature_input::use_masks(&images, &masks, &names, required, &cancel)
    })
    .await
    .map_err(|error| SplatError::Process(error.to_string()))??;
    Ok(enabled.then_some(selected))
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
fn prepare_images(
    files: &[PathBuf],
    prefix: &str,
    frames: &Path,
    rgb: &Path,
    masks: &Path,
    erp: bool,
    quality: Quality,
    cancel: &tokio_util::sync::CancellationToken,
    progress: Option<&super::reshoot_runner::ReshootProgress>,
) -> Result<Vec<String>> {
    prepare_images_with_preparation(
        files,
        prefix,
        frames,
        rgb,
        masks,
        erp,
        quality,
        cancel,
        progress,
        None,
        #[cfg(feature = "e2e")]
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn prepare_images_with_preparation(
    files: &[PathBuf],
    prefix: &str,
    frames: &Path,
    rgb: &Path,
    masks: &Path,
    erp: bool,
    quality: Quality,
    cancel: &tokio_util::sync::CancellationToken,
    progress: Option<&super::reshoot_runner::ReshootProgress>,
    preparation_version: Option<u32>,
    #[cfg(feature = "e2e")] source_id: Option<&str>,
) -> Result<Vec<String>> {
    use image::ImageDecoder;
    #[cfg(feature = "e2e")]
    let e2e_partial = |written: usize| -> Result<()> {
        if let Some(scope) = crate::testing::lifecycle::scope(frames, source_id) {
            for (operation, directory) in [("images", frames), ("masks", masks)] {
                crate::testing::lifecycle::boundary(
                    &scope,
                    operation,
                    "partial",
                    serde_json::json!({"written":written,"total":files.len(),"path":directory}),
                )?;
            }
        }
        Ok(())
    };
    let mut names = vec![];
    for (i, path) in files.iter().enumerate() {
        if cancel.is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        if !erp {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("png");
            let name = super::reshoot_runner::normalize_image_with_preparation(
                path,
                frames,
                rgb,
                masks,
                &format!("{prefix}{i:010}.{ext}"),
                cancel,
                preparation_version,
            )?;
            let mask = masks.join(format!("{name}.png"));
            if preparation_version != Some(2) && !mask.is_file() {
                let h = crate::video::image_projection::inspect(&frames.join(&name))?;
                image::GrayImage::from_pixel(h.width, h.height, image::Luma([255]))
                    .save(mask)
                    .map_err(|e| SplatError::Process(e.to_string()))?;
            }
            names.push(name);
            #[cfg(feature = "e2e")]
            e2e_partial(i + 1)?;
            if let Some(progress) = progress {
                progress.update((i + 1) as u64, files.len() as u64);
            }
            continue;
        }
        let header = crate::video::image_projection::inspect(path)?;
        if u64::from(header.width) * u64::from(header.height) * 4
            > crate::video::panorama::MAX_DECODE_BYTES
        {
            return Err(SplatError::Process(
                "Image exceeds the 512 MiB decode limit".into(),
            ));
        }
        let mut reader = image::ImageReader::open(path)?.with_guessed_format()?;
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(crate::video::panorama::MAX_DECODE_BYTES);
        reader.limits(limits);
        let mut decoder = reader
            .into_decoder()
            .map_err(|e| SplatError::Process(e.to_string()))?;
        let orientation = decoder
            .orientation()
            .map_err(|e| SplatError::Process(e.to_string()))?;
        let mut decoded = image::DynamicImage::from_decoder(decoder)
            .map_err(|e| SplatError::Process(e.to_string()))?;
        decoded.apply_orientation(orientation);
        if erp {
            let cap = match quality {
                Quality::Fast => 2048,
                Quality::Balanced => 3072,
                Quality::High => decoded.width(),
            };
            if decoded.width() != decoded.height() * 2 {
                return Err(SplatError::Process("不支持此图片集的全景格式。请使用同尺寸、已拼接、单目、完整 360°×180° 的 2:1 ERP 图片。".into()));
            }
            if decoded.width() > cap {
                decoded = decoded.resize_exact(cap, cap / 2, image::imageops::FilterType::Lanczos3);
            }
        }
        let name = format!("{prefix}{i:010}.png");
        decoded
            .save(frames.join(&name))
            .map_err(|e| SplatError::Process(e.to_string()))?;
        decoded
            .to_rgb8()
            .save(rgb.join(&name))
            .map_err(|e| SplatError::Process(e.to_string()))?;
        let target_mask = masks.join(format!("{name}.png"));
        // Detach an interrupted attempt's destination before writing (it could
        // share a generated opaque placeholder with another working image).
        match std::fs::remove_file(&target_mask) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
        if header.alpha || preparation_version != Some(2) {
            let alpha = decoded.to_rgba8();
            let mask = image::GrayImage::from_fn(alpha.width(), alpha.height(), |x, y| {
                image::Luma([alpha.get_pixel(x, y)[3]])
            });
            mask.save(target_mask)
                .map_err(|e| SplatError::Process(e.to_string()))?;
        }
        names.push(name);
        #[cfg(feature = "e2e")]
        e2e_partial(i + 1)?;
        if let Some(progress) = progress {
            progress.update((i + 1) as u64, files.len() as u64);
        }
    }
    Ok(names)
}
fn has_transparency(
    frames: &Path,
    names: &[String],
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<bool> {
    for name in names {
        if cancel.is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        let path = frames.join(name);
        if crate::video::image_projection::inspect(&path)?.alpha {
            let mut r = image::ImageReader::open(path)?.with_guessed_format()?;
            let mut l = image::Limits::default();
            l.max_alloc = Some(crate::video::panorama::MAX_DECODE_BYTES);
            r.limits(l);
            let image = r.decode().map_err(|e| SplatError::Process(e.to_string()))?;
            if crate::video::image_sequence::has_native_transparency(&image) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}
