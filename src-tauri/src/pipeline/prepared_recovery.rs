//! Rebuild missing video pixels from the frozen *adopted* frame list.
//! This adapter never plans frames, spends Bridge budget or changes quality.

use super::*;
use crate::pipeline::inputs::{
    GenerationInputs, InputCheckpoint, InputSource, MaterialInput, SourceCheckpoint,
};
use crate::project::manager::atomic_replace_file;
use crate::video::panorama::VideoProjection;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

struct FrozenVideoPlan {
    selected: Vec<PlannedFrame>,
    /// Exact old project names, indexed by the source-frame index.
    names: BTreeMap<u64, String>,
    has_alpha: bool,
    timing: FrameTiming,
}

pub(super) fn invalid_plan() -> SplatError {
    SplatError::Process("Saved video preparation plan cannot be safely restored".into())
}

pub(super) fn recovery_error(error: SplatError) -> SplatError {
    if !matches!(error, SplatError::Cancelled) {
        let io = error.io_error();
        tracing::warn!(kind = ?io.map(|e| e.kind()), os_error = ?io.and_then(|e| e.raw_os_error()),
            "Frozen video preparation recovery failed");
    }
    error.with_io_diagnostic("video_operation=restore_frozen_frames")
}

enum FrozenIdentity<'a> {
    Material(&'a InputSource, &'a str),
    Panorama {
        sha256: &'a str,
        reshoot_identity: Option<&'a str>,
    },
}

impl FrozenIdentity<'_> {
    fn reshoot(&self) -> bool {
        matches!(
            self,
            Self::Panorama {
                reshoot_identity: Some(_),
                ..
            }
        )
    }

    async fn verify(&self, source: &Path, manager: &ProcessManager) -> Result<()> {
        let valid = match self {
            Self::Material(input, expected) => input.identity()? == *expected,
            Self::Panorama {
                sha256,
                reshoot_identity,
            } => {
                if let Some(expected) = reshoot_identity {
                    if crate::video::panorama::source_identity(source)? != *expected {
                        return Err(SplatError::Process("INPUT_CHANGED".into()));
                    }
                }
                let file = source.to_owned();
                let cancel = manager.child_token();
                let actual = crate::presets::spawn_pipeline_blocking(move || {
                    crate::video::panorama::fingerprint_cancellable(&file, &cancel)
                })
                .await
                .map_err(|e| SplatError::Process(e.to_string()))??;
                actual == *sha256
            }
        };
        if !valid {
            return Err(SplatError::Process("INPUT_CHANGED".into()));
        }
        Ok(())
    }
}

/// Called only when the prepared manifest was rejected. Validate before the
/// retry barrier can discard evidence or archive the remaining images.
pub(in crate::pipeline) fn retain_video_plans(
    checkpoint: &mut InputCheckpoint,
    downstream_complete: bool,
) -> Result<()> {
    let GenerationInputs::Materials { items } = &checkpoint.request else {
        return Ok(());
    };
    let required = checkpoint.prepared || checkpoint.bridge_used || downstream_complete;
    for item in items
        .iter()
        .filter(|item| matches!(item.source, InputSource::Video { .. }))
    {
        let recovered = checkpoint.recovery_sources.iter().find(|s| s.id == item.id);
        let Some(saved) = recovered.or_else(|| checkpoint.sources.iter().find(|s| s.id == item.id))
        else {
            if required {
                return Err(invalid_plan());
            }
            continue;
        };
        if checkpoint.mask_bindings.get(&item.id)
            != saved.mask_preparation.as_ref().map(|r| &r.binding)
        {
            return Err(SplatError::Process(
                crate::pipeline::material_masks::IDENTITY_ERROR.into(),
            ));
        }
        frozen_plan(item, saved)?;
        // On a second interruption, other clips may have been frozen for
        // the first time. Keep those too, without replacing the original map.
        if recovered.is_none() && !checkpoint.recovery_sources.is_empty() {
            checkpoint.recovery_sources.push(saved.clone());
        }
    }
    Ok(())
}

fn frozen_plan(item: &MaterialInput, saved: &SourceCheckpoint) -> Result<FrozenVideoPlan> {
    if !matches!(item.source, InputSource::Video { .. })
        || saved.id != item.id
        || saved.identity.is_empty()
        || item.identity.is_none()
        || saved.names.is_empty()
        || saved.projection == VideoProjection::Auto
        || (item.projection != VideoProjection::Auto && saved.projection != item.projection)
    {
        return Err(invalid_plan());
    }
    if item.identity.as_ref() != Some(&saved.identity) {
        return Err(SplatError::Process("INPUT_CHANGED".into()));
    }
    let video = saved.video.as_ref().ok_or_else(invalid_plan)?;
    let timing = masked_preparation::saved_video_timing(item, saved)?;
    let names = saved.names.iter().cloned().collect::<BTreeSet<_>>();
    if names.len() != saved.names.len() || saved.panorama_records.len() != names.len() {
        return Err(invalid_plan());
    }
    if saved
        .frames
        .as_ref()
        .and_then(|frames| frames.extracted_frames)
        .is_some_and(|count| count != names.len() as u64)
    {
        return Err(invalid_plan());
    }
    let mut selected = Vec::with_capacity(names.len());
    let mut mapping = BTreeMap::new();
    let mut seen_names = BTreeSet::new();
    let mut prefix = None;
    let mut timestamps = BTreeMap::new();
    let extension = if video.has_alpha || saved.mask_preparation.is_some() {
        "png"
    } else {
        "jpg"
    };
    for record in &saved.panorama_records {
        let name = &record.prepared_name;
        let suffix = format!("frame_{:010}.{extension}", record.source_index);
        let namespace = name.strip_suffix(&suffix).ok_or_else(invalid_plan)?;
        // Generated video names are flat and carry the decoder index. Never
        // invent a different prefix or map records to filenames by zip order.
        if !names.contains(name)
            || !seen_names.insert(name.clone())
            || name.contains(['/', '\\', ':', '\0', '\n', '\r'])
            || *prefix.get_or_insert(namespace) != namespace
            || record.batch_id != saved.id
            || record.source_index >= video.total_frames
            || record
                .orientation
                .is_some_and(|orientation| orientation != 1)
            || saved
                .frames
                .as_ref()
                .and_then(|frames| frames.bridge_source_frames)
                .is_some_and(|actual_count| record.source_index >= actual_count)
            || record.timestamp_seconds.is_some_and(|v| !v.is_finite())
            || (timing == FrameTiming::Synchronized
                && (record.timestamp_seconds.is_none()
                    || matches!(record.pts, None | Some(i64::MIN | i64::MAX))))
        {
            return Err(invalid_plan());
        }
        if mapping.insert(record.source_index, name.clone()).is_some() {
            return Err(invalid_plan());
        }
        if timing == FrameTiming::Synchronized {
            timestamps.insert(record.source_index, (record.timestamp_seconds, record.pts));
        }
        selected.push(PlannedFrame {
            source_frame_index: record.source_index,
            timestamp_seconds: record.timestamp_seconds,
        });
    }
    selected.sort_by_key(|frame| frame.source_frame_index);
    if timing == FrameTiming::Synchronized
        && selected.windows(2).any(|w| {
            let (a, p) = timestamps[&w[0].source_frame_index];
            let (b, q) = timestamps[&w[1].source_frame_index];
            a > b || p > q
        })
    {
        return Err(invalid_plan());
    }
    // A pending or rolled-back Bridge decision is not an adopted addition.
    // When both tables exist they must agree on every installed source ID.
    if let Some(frames) = saved
        .frames
        .as_ref()
        .filter(|frames| !frames.selected_frames.is_empty())
    {
        let mut expected = frames.selected_frames.clone();
        if expected.len() < selected.len() {
            expected.extend_from_slice(&saved.bridge_frames);
        }
        expected.sort_by_key(|frame| frame.source_frame_index);
        if expected != selected {
            return Err(invalid_plan());
        }
    }
    if let Some(receipt) = &saved.mask_preparation {
        if receipt.views.keys().ne(names.iter())
            || saved
                .feature_mask_names
                .as_ref()
                .is_none_or(|required| !required.is_subset(&names))
        {
            return Err(invalid_plan());
        }
    }
    Ok(FrozenVideoPlan {
        selected,
        names: mapping,
        has_alpha: video.has_alpha,
        timing,
    })
}

fn dimensions_from_models(
    paths: &ProjectPaths,
    saved: &SourceCheckpoint,
) -> Result<Option<[u32; 2]>> {
    if let Some([width, height]) = saved.working_dimensions {
        return if width > 0 && height > 0 {
            Ok(Some([width, height]))
        } else {
            Err(invalid_plan())
        };
    }
    let mut dimensions = BTreeSet::new();
    let database = paths.colmap.join("database.db");
    if database.is_file() {
        let db = crate::reconstruction::direct_input::open_immutable_database(&database)?;
        let mut cameras = BTreeSet::new();
        for name in &saved.names {
            let row: (u32, u64, u64) = db.query_row(
                "SELECT images.camera_id,cameras.width,cameras.height FROM images JOIN cameras USING(camera_id) WHERE images.name=?1",
                [name], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            ).map_err(crate::reconstruction::direct_input::database_read_error)?;
            cameras.insert(row.0);
            dimensions.insert([
                u32::try_from(row.1).map_err(|_| invalid_plan())?,
                u32::try_from(row.2).map_err(|_| invalid_plan())?,
            ]);
        }
        if !saved.camera_ids.is_empty() && cameras != saved.camera_ids.iter().copied().collect() {
            return Err(invalid_plan());
        }
    }
    for root in [
        paths.colmap.join("authoritative"),
        paths.colmap.join("base-model"),
    ] {
        if !root.join("cameras.bin").is_file() && !root.join("cameras.txt").is_file() {
            continue;
        }
        let model = crate::reconstruction::direct_input::read_model(&root)?;
        for image in model
            .images
            .iter()
            .filter(|image| saved.names.contains(&image.pose.name))
        {
            if !saved.camera_ids.is_empty() && !saved.camera_ids.contains(&image.pose.camera_id) {
                return Err(invalid_plan());
            }
            let camera = model
                .cameras
                .iter()
                .find(|camera| camera.id == image.pose.camera_id)
                .ok_or_else(invalid_plan)?;
            dimensions.insert([
                u32::try_from(camera.width).map_err(|_| invalid_plan())?,
                u32::try_from(camera.height).map_err(|_| invalid_plan())?,
            ]);
        }
    }
    if dimensions.len() > 1 || dimensions.iter().any(|dimensions| dimensions.contains(&0)) {
        return Err(invalid_plan());
    }
    Ok(dimensions.into_iter().next())
}

fn hash_file(path: &Path, cancel: &tokio_util::sync::CancellationToken) -> Result<String> {
    let mut input = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut bytes = vec![0u8; 256 * 1024];
    loop {
        if cancel.is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        let count = std::io::Read::read(&mut input, &mut bytes)?;
        if count == 0 {
            return Ok(format!("{:x}", hash.finalize()));
        }
        hash.update(&bytes[..count]);
    }
}

async fn install_owned_copy(
    source: &Path,
    target: &Path,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<()> {
    let parent = target.parent().ok_or_else(invalid_plan)?;
    tokio::fs::create_dir_all(parent).await?;
    // Never truncate a destination: it may still be linked to a source project.
    let pending = parent.join(format!(".frame-restore-{}", uuid::Uuid::new_v4()));
    super::reshoot_runner::copy_reshoot_file(source, &pending, cancel).await?;
    let source = source.to_path_buf();
    let copied = pending.clone();
    let token = cancel.clone();
    crate::presets::spawn_pipeline_blocking(move || {
        if hash_file(&source, &token)? != hash_file(&copied, &token)? {
            return Err(invalid_plan());
        }
        Ok::<_, SplatError>(())
    })
    .await
    .map_err(|error| SplatError::Process(error.to_string()))??;
    if cancel.is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    atomic_replace_file(&pending, target).await
}

async fn validate_owned_destinations(paths: &ProjectPaths) -> Result<()> {
    let project = tokio::fs::canonicalize(&paths.project).await?;
    for root in [
        &paths.work,
        &paths.frames,
        &paths.colmap_frames,
        &paths.masks,
        &paths.foreground_masks(),
    ] {
        tokio::fs::create_dir_all(root).await?;
        let info = tokio::fs::symlink_metadata(root).await?;
        if !info.is_dir()
            || info.file_type().is_symlink()
            || !tokio::fs::canonicalize(root).await?.starts_with(&project)
        {
            return Err(invalid_plan());
        }
    }
    Ok(())
}

async fn recovery_stage(paths: &ProjectPaths) -> Result<PathBuf> {
    validate_owned_destinations(paths).await?;
    let staging_parent = paths.work.join("prepared-recovery");
    tokio::fs::create_dir_all(&staging_parent).await?;
    let parent_info = tokio::fs::symlink_metadata(&staging_parent).await?;
    if !parent_info.is_dir()
        || parent_info.file_type().is_symlink()
        || !tokio::fs::canonicalize(&staging_parent)
            .await?
            .starts_with(tokio::fs::canonicalize(&paths.work).await?)
    {
        return Err(invalid_plan());
    }
    let staging = staging_parent.join(uuid::Uuid::new_v4().to_string());
    tokio::fs::create_dir_all(&staging).await?;
    Ok(staging)
}

/// Old single-input videos did not generally save a source identity. ERP
/// checkpoints bind the exact source bytes, dimensions and absolute timeline.
/// V2 reshoots additionally renamed frames densely, so only their explicit
/// batch records can bind those names back to the original decoder ordinals.
fn legacy_plan(paths: &ProjectPaths, state: &PipelineStateFile) -> Result<FrozenVideoPlan> {
    let config = state.panorama.as_ref().ok_or_else(invalid_plan)?;
    let video = state.video.as_ref().ok_or_else(invalid_plan)?;
    let frames = state.frames.as_ref().ok_or_else(invalid_plan)?;
    if config.image_sources.is_some()
        || config.source_sha256.is_empty()
        || config.sfm_width == 0
        || config.sfm_height == 0
        || frames.colmap_input_version != Some(COLMAP_INPUT_VERSION)
    {
        return Err(invalid_plan());
    }
    let extension = if video.has_alpha { "png" } else { "jpg" };
    let mut names = BTreeMap::new();
    let mut selected = Vec::new();
    if let Some(reshoot) = &state.reshoot {
        let recipe = reshoot.recipe.as_ref().ok_or_else(invalid_plan)?;
        if recipe.options.projection != VideoProjection::Equirectangular
            || recipe.batch_id.is_empty()
            || recipe.batch_id.contains(['/', '\\', ':', '\0'])
            || recipe.new_names.len() as u64 != reshoot.reshoot_frame_count
            || reshoot.colmap_input_version != Some(COLMAP_INPUT_VERSION)
        {
            return Err(invalid_plan());
        }
        let records = recipe
            .panorama_frames
            .iter()
            .filter(|r| r.batch_id == recipe.batch_id)
            .collect::<Vec<_>>();
        if records.len() != recipe.new_names.len() {
            return Err(invalid_plan());
        }
        for (position, (record, name)) in records.into_iter().zip(&recipe.new_names).enumerate() {
            if record.prepared_name != *name
                || record.source_sha256 != config.source_sha256
                || *name != format!("reshoot_{}_{position:010}.{extension}", recipe.batch_id)
                || matches!(record.pts, None | Some(i64::MIN | i64::MAX))
                || recipe.source_names.contains(name)
            {
                return Err(invalid_plan());
            }
            selected.push(PlannedFrame {
                source_frame_index: record.source_index,
                timestamp_seconds: record.timestamp_seconds,
            });
            names.insert(record.source_index, name.clone());
        }
    } else {
        if frames.extracted_frames != Some(frames.selected_frames.len() as u64)
            || frames.has_alpha != video.has_alpha
            || frames.mask_count.is_some_and(|count| {
                count
                    != if video.has_alpha {
                        frames.selected_frames.len() as u64
                    } else {
                        0
                    }
            })
        {
            return Err(invalid_plan());
        }
        let times =
            crate::video::panorama::read_frame_index(&paths.work, FrameTiming::Synchronized)?;
        for frame in &frames.selected_frames {
            crate::video::panorama::selected_pts(&times, frame, FrameTiming::Synchronized)?;
            names.insert(
                frame.source_frame_index,
                format!("frame_{:010}.{extension}", frame.source_frame_index),
            );
        }
        selected.clone_from(&frames.selected_frames);
    }
    if selected.is_empty()
        || names.len() != selected.len()
        || selected.iter().any(|frame| {
            frame.source_frame_index >= video.total_frames
                || !frame.timestamp_seconds.is_some_and(f64::is_finite)
        })
        || selected.windows(2).any(|w| {
            w[0].source_frame_index >= w[1].source_frame_index
                || w[0].timestamp_seconds > w[1].timestamp_seconds
        })
    {
        return Err(invalid_plan());
    }
    Ok(FrozenVideoPlan {
        names,
        selected,
        has_alpha: video.has_alpha,
        timing: FrameTiming::Synchronized,
    })
}

impl PipelineRunner {
    pub(super) async fn restore_legacy_video(
        &self,
        paths: &ProjectPaths,
        source: &Path,
        state: &PipelineStateFile,
    ) -> Result<()> {
        let plan = legacy_plan(paths, state)?;
        let config = state.panorama.as_ref().ok_or_else(invalid_plan)?;
        let identity = FrozenIdentity::Panorama {
            sha256: &config.source_sha256,
            reshoot_identity: state
                .reshoot
                .as_ref()
                .map(|r| {
                    r.recipe
                        .as_ref()
                        .and_then(|recipe| recipe.stored_input_identity.as_deref())
                        .filter(|s| !s.is_empty())
                        .ok_or_else(invalid_plan)
                })
                .transpose()?,
        };
        self.authorize_external_path(source)?;
        let staging = recovery_stage(paths).await?;
        self.events
            .stage(PipelineStage::ExtractingFrames, 0., "FFmpeg 开始提取画面");
        Box::pin(self.restore_exact_video(
            paths,
            source,
            &plan,
            [config.sfm_width, config.sfm_height],
            identity,
            &staging,
        ))
        .await?;
        let _ = tokio::fs::remove_dir_all(&staging).await;
        Ok(())
    }

    async fn restore_exact_video(
        &self,
        paths: &ProjectPaths,
        source: &Path,
        plan: &FrozenVideoPlan,
        dimensions: [u32; 2],
        identity: FrozenIdentity<'_>,
        staging: &Path,
    ) -> Result<()> {
        identity.verify(source, &self.process_manager).await?;
        let extracted = crate::engines::ffmpeg::extract_selected_frames_with_completeness(
            &self.engines.ffmpeg,
            source,
            &staging.join("frames"),
            &staging.join("colmap_frames"),
            &staging.join("masks"),
            &plan.selected,
            plan.has_alpha,
            Some((dimensions[0], dimensions[1])),
            Some(paths.logs.join("ffmpeg-prepared-recovery.log")),
            &self.process_manager,
            Some(self.process_observer(
                PipelineStage::ExtractingFrames,
                PipelineEngine::Ffmpeg,
                Some(plan.selected.len() as u64),
                ObserverMode::Ffmpeg,
            )),
            plan.timing,
            false,
            self.insv_gpu_target(source).await,
        )
        .await?;
        if extracted.frame_count != plan.names.len() as u64
            || [extracted.width, extracted.height] != dimensions
            || extracted.has_alpha != plan.has_alpha
            || (plan.has_alpha && extracted.mask_count != extracted.frame_count)
            || extracted
                .source_indices
                .as_ref()
                .is_none_or(|indices| indices.iter().copied().ne(plan.names.keys().copied()))
        {
            return Err(invalid_plan());
        }
        // Identity is checked before publishing a single recovered image too.
        identity.verify(source, &self.process_manager).await?;
        let extension = if plan.has_alpha { "png" } else { "jpg" };
        let cancel = self.process_manager.child_token();
        if identity.reshoot() && !plan.has_alpha {
            super::reshoot_runner::ensure_masks(
                &staging.join("colmap_frames"),
                &staging.join("masks"),
                &cancel,
                None,
            )?;
        }
        for frame in &plan.selected {
            let name = plan
                .names
                .get(&frame.source_frame_index)
                .ok_or_else(invalid_plan)?;
            let local = format!("frame_{:010}.{extension}", frame.source_frame_index);
            for (source, target) in [
                (staging.join("frames").join(&local), paths.frames.join(name)),
                (
                    staging.join("colmap_frames").join(&local),
                    paths.colmap_frames.join(name),
                ),
            ] {
                install_owned_copy(&source, &target, &cancel).await?;
            }
            if plan.has_alpha || identity.reshoot() {
                install_owned_copy(
                    &staging.join("masks").join(format!("{local}.png")),
                    &paths.masks.join(format!("{name}.png")),
                    &cancel,
                )
                .await?;
            }
        }
        if matches!(identity, FrozenIdentity::Material(..)) {
            identity.verify(source, &self.process_manager).await?;
        }
        Ok(())
    }

    /// Restores base and already-adopted Bridge frames together. The returned
    /// checkpoint retains the old plan, names and consumed budget verbatim.
    pub(super) async fn restore_frozen_video_source(
        &self,
        paths: &ProjectPaths,
        item: &MaterialInput,
        saved: &SourceCheckpoint,
    ) -> Result<SourceCheckpoint> {
        let plan = frozen_plan(item, saved)?;
        self.authorize_external_path(item.source.path())?;
        let owned_paths = paths.clone();
        let owned_saved = saved.clone();
        let dimensions = crate::presets::spawn_pipeline_blocking(move || {
            dimensions_from_models(&owned_paths, &owned_saved)
        })
        .await
        .map_err(|error| SplatError::Process(error.to_string()))??
        .ok_or_else(invalid_plan)?;
        let staging = recovery_stage(paths).await?;
        self.events.source(Some(&item.id));
        self.events.panorama_phase.store(
            u64::from(saved.projection == VideoProjection::Equirectangular),
            Ordering::Relaxed,
        );
        self.events
            .stage(PipelineStage::ExtractingFrames, 0., "FFmpeg 开始提取画面");
        if let Some(receipt) = &saved.mask_preparation {
            if item.source.identity()? != saved.identity {
                return Err(SplatError::Process("INPUT_CHANGED".into()));
            }
            let rebuilt = Box::pin(self.prepare_masked_video_frozen(
                paths,
                item,
                saved.video.as_ref().ok_or_else(invalid_plan)?,
                &plan.selected,
                &staging,
                (dimensions[0], dimensions[1]),
                &receipt.binding,
                plan.timing,
                receipt.views.values().any(|v| v.lens_masks.is_some()),
            ))
            .await?;
            let cancel = self.process_manager.child_token();
            let local_names = plan
                .selected
                .iter()
                .map(|frame| format!("frame_{:010}.png", frame.source_frame_index))
                .collect::<Vec<_>>();
            let required = super::super::feature_input::complete_material_masks(
                &staging.join("frames"),
                &staging.join("colmap_frames"),
                &staging.join("masks"),
                &[local_names],
                &cancel,
                &mut super::super::feature_input::WhiteTemplates::new(),
            )?;
            if rebuilt.views.len() != receipt.views.len() {
                return Err(invalid_plan());
            }
            for frame in &plan.selected {
                let name = plan
                    .names
                    .get(&frame.source_frame_index)
                    .ok_or_else(invalid_plan)?;
                let local = format!("frame_{:010}.png", frame.source_frame_index);
                if rebuilt.views.get(&local) != receipt.views.get(name)
                    || required.contains(&local)
                        != saved
                            .feature_mask_names
                            .as_ref()
                            .is_some_and(|names| names.contains(name))
                {
                    return Err(SplatError::Process(
                        crate::pipeline::material_masks::IDENTITY_ERROR.into(),
                    ));
                }
            }
            if item.source.identity()? != saved.identity {
                return Err(SplatError::Process("INPUT_CHANGED".into()));
            }
            for frame in &plan.selected {
                let name = &plan.names[&frame.source_frame_index];
                let local = format!("frame_{:010}.png", frame.source_frame_index);
                for (source, dest) in [
                    (staging.join("frames").join(&local), paths.frames.join(name)),
                    (
                        staging.join("colmap_frames").join(&local),
                        paths.colmap_frames.join(name),
                    ),
                ] {
                    install_owned_copy(&source, &dest, &cancel).await?;
                }
                for (root, dest) in [
                    (staging.join("masks"), paths.masks.clone()),
                    (staging.join("foreground_masks"), paths.foreground_masks()),
                ] {
                    let from = root.join(format!("{local}.png"));
                    if from.try_exists()? {
                        install_owned_copy(&from, &dest.join(format!("{name}.png")), &cancel)
                            .await?;
                    }
                }
            }
            receipt.validate(
                &paths.frames,
                &paths.colmap_frames,
                &paths.masks,
                &paths.foreground_masks(),
                &cancel,
            )?;
            let mut restored = saved.clone();
            restored.working_dimensions = Some(dimensions);
            restored.adopted = 0;
            restored.camera_ids.clear();
            restored.camera_assignment = None;
            let _ = tokio::fs::remove_dir_all(&staging).await;
            return Ok(restored);
        }
        Box::pin(self.restore_exact_video(
            paths,
            item.source.path(),
            &plan,
            dimensions,
            FrozenIdentity::Material(&item.source, &saved.identity),
            &staging,
        ))
        .await?;
        let mut restored = saved.clone();
        restored.working_dimensions = Some(dimensions);
        restored.adopted = 0;
        // Registration belongs to the invalidated DB; it will be established
        // again by the shared feature/reconstruction operation, not this copy.
        restored.camera_ids.clear();
        restored.camera_assignment = None;
        // Only this freshly allocated UUID directory is owned by this call.
        // Failed attempts are retained for diagnosis; successful copies need
        // not keep a second full set of video images on disk.
        let _ = tokio::fs::remove_dir_all(&staging).await;
        Ok(restored)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::{inputs::InputSource, reshoot::PanoramaFrameRecord};

    fn fixture() -> (MaterialInput, SourceCheckpoint) {
        let item = MaterialInput {
            masks: None,
            id: "video".into(),
            source: InputSource::Video {
                path: PathBuf::from("video.mov"),
            },
            identity: Some("identity".into()),
            projection: VideoProjection::Perspective,
            image_matching_strategy: Default::default(),
            camera_relation: None,
            confirmed_small_images: true,
            confirmed_image_order: true,
            frame_removal_fps: None,
        };
        let names = [
            "prefix_frame_0000000002.jpg",
            "prefix_frame_0000000007.jpg",
            "prefix_frame_0000000004.jpg",
        ]
        .map(str::to_owned)
        .to_vec();
        let records = [2u64, 7, 4]
            .into_iter()
            .zip(&names)
            .map(|(index, name)| PanoramaFrameRecord {
                prepared_name: name.clone(),
                batch_id: "video".into(),
                source_name: "video.mov".into(),
                source_sha256: String::new(),
                orientation: Some(1),
                source_index: index,
                timestamp_seconds: Some(index as f64 / 30.),
                pts: Some(index as i64),
            })
            .collect();
        let saved = SourceCheckpoint {
            mask_preparation: None,
            feature_mask_names: None,
            id: "video".into(),
            identity: "identity".into(),
            ordinary_image_preparation_version: None,
            camera_ids: vec![7],
            camera_assignment: None,
            projection: VideoProjection::Perspective,
            names,
            originals: vec![],
            video: Some(VideoInfo {
                duration: 1.,
                width: 1920,
                height: 1080,
                fps: 30.,
                total_frames: 30,
                codec: "h264".into(),
                rotation: 0,
                pixel_format: "yuv420p".into(),
                has_alpha: false,
            }),
            image_sequence: None,
            dimensions: vec![[1920, 1080]],
            working_dimensions: Some([960, 540]),
            frames: Some(FrameState {
                extracted_frames: Some(3),
                initial_extracted_frames: 2,
                rescue_max_frames: 3,
                ..Default::default()
            }),
            panorama_records: records,
            adopted: 1,
            bridge_frames: vec![PlannedFrame {
                source_frame_index: 4,
                timestamp_seconds: Some(4. / 30.),
            }],
        };
        (item, saved)
    }

    #[test]
    fn invalidated_or_interrupted_collections_keep_only_frozen_video_plans() {
        let (item, saved) = fixture();
        let mut checkpoint =
            InputCheckpoint::new(GenerationInputs::Materials { items: vec![item] });
        retain_video_plans(&mut checkpoint, false).unwrap();
        checkpoint.prepared = true;
        assert!(retain_video_plans(&mut checkpoint, false).is_err());
        checkpoint.sources.push(saved.clone());
        checkpoint.sources[0].panorama_records.clear();
        assert!(retain_video_plans(&mut checkpoint, false).is_err());
        checkpoint.sources[0] = saved.clone();
        let mut older = saved;
        older.id = "previous".into();
        checkpoint.recovery_sources.push(older);
        retain_video_plans(&mut checkpoint, false).unwrap();
        assert_eq!(checkpoint.recovery_sources.len(), 2);
        checkpoint.sources[0].panorama_records.clear();
        retain_video_plans(&mut checkpoint, false).unwrap();
        assert_eq!(checkpoint.recovery_sources[1].panorama_records.len(), 3);
    }

    #[test]
    fn restores_adopted_bridge_indices_and_exact_names_without_new_selection() {
        let (item, saved) = fixture();
        let before = serde_json::to_value(&saved).unwrap();
        let plan = frozen_plan(&item, &saved).unwrap();
        assert_eq!(
            plan.selected
                .iter()
                .map(|frame| frame.source_frame_index)
                .collect::<Vec<_>>(),
            [2, 4, 7]
        );
        assert_eq!(plan.names[&4], "prefix_frame_0000000004.jpg");
        assert_eq!(serde_json::to_value(&saved).unwrap(), before);
    }

    #[test]
    fn unknown_times_do_not_replan_a_frozen_ordinary_or_embedded_alpha_source() {
        use crate::pipeline::material_masks::{MaskSource, MaterialMasks};
        let (mut item, mut saved) = fixture();
        for record in &mut saved.panorama_records {
            record.timestamp_seconds = None;
            record.pts = None;
        }
        let initial = vec![
            PlannedFrame {
                source_frame_index: 2,
                timestamp_seconds: None,
            },
            PlannedFrame {
                source_frame_index: 7,
                timestamp_seconds: None,
            },
        ];
        saved.frames.as_mut().unwrap().selected_frames = initial;
        saved.bridge_frames[0].timestamp_seconds = None;
        let plan = frozen_plan(&item, &saved).unwrap();
        assert_eq!(plan.timing, FrameTiming::ByIndex);
        assert_eq!(plan.selected[1], saved.bridge_frames[0]);
        let mut changed = saved.clone();
        changed.bridge_frames[0].source_frame_index = 5;
        assert!(frozen_plan(&item, &changed).is_err());
        let mut pending = saved.clone();
        pending.names.pop();
        pending.panorama_records.pop();
        pending.frames.as_mut().unwrap().extracted_frames = Some(2);
        assert_eq!(frozen_plan(&item, &pending).unwrap().selected.len(), 2);
        saved.video.as_mut().unwrap().has_alpha = true;
        for (record, name) in saved.panorama_records.iter_mut().zip(&mut saved.names) {
            *name = name.replace(".jpg", ".png");
            record.prepared_name = name.clone();
        }
        item.masks = Some(Box::new(MaterialMasks {
            background: Some(MaskSource::SourceAlpha),
            foreground: None,
        }));
        assert!(frozen_plan(&item, &saved).unwrap().has_alpha);
        let roles = item.masks.as_mut().unwrap();
        roles.foreground = roles.background.take();
        assert_eq!(
            masked_preparation::video_timing(&item, false),
            FrameTiming::ByIndex
        );
        assert!(
            frozen_plan(&item, &saved).is_err(),
            "explicit role needs its frozen receipt"
        );
        for background in [true, false] {
            let mask = MaskSource::External {
                source: InputSource::Video {
                    path: "mask.mov".into(),
                },
                identity: None,
            };
            let roles = item.masks.as_mut().unwrap();
            roles.background = background.then_some(mask.clone());
            roles.foreground = (!background).then_some(mask);
            assert_eq!(
                masked_preparation::video_timing(&item, false),
                FrameTiming::Synchronized
            );
            assert!(frozen_plan(&item, &saved).is_err());
        }
    }

    #[tokio::test]
    async fn changed_identity_or_missing_legacy_evidence_cannot_replace_saved_frames() {
        let root = tempfile::tempdir().unwrap();
        let paths = ProjectPaths::existing(uuid::Uuid::new_v4(), root.path().to_owned());
        let source = root.path().join("clip.mov");
        std::fs::write(&source, b"before").unwrap();
        let (mut item, mut saved) = fixture();
        item.source = InputSource::Video {
            path: source.clone(),
        };
        saved.identity = item.source.identity().unwrap();
        item.identity = Some(saved.identity.clone());
        let runner = PipelineRunner::new(
            EnginePaths::from_root(root.path().join("no-engines")),
            |_| {},
        );
        std::fs::write(&source, b"replacement").unwrap();
        let error = runner
            .restore_frozen_video_source(&paths, &item, &saved)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("INPUT_CHANGED"));
        assert!(!paths.frames.join(&saved.names[0]).exists());
        let mut state = PipelineStateFile::created(Quality::Balanced);
        state.video = saved.video;
        state.frames = saved.frames;
        state.features_complete = true;
        state.reconstruction_complete = true;
        state.bridge_backfill.status = BridgeBackfillStatus::Completed;
        let before = serde_json::to_value(&state).unwrap();
        let error = normalize_checkpoints(&runner, &paths, &source, &mut state)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("cannot be safely restored"));
        assert_eq!(serde_json::to_value(&state).unwrap(), before);
    }

    #[tokio::test]
    async fn legacy_panorama_requires_the_frozen_dimensions_hash_and_exact_time_mapping() {
        let root = tempfile::tempdir().unwrap();
        let paths = ProjectPaths::existing(uuid::Uuid::new_v4(), root.path().to_owned());
        std::fs::create_dir_all(&paths.work).unwrap();
        let source = root.path().join("clip.mov");
        std::fs::write(&source, b"before").unwrap();
        let (_, saved) = fixture();
        let mut state = PipelineStateFile::created(Quality::Balanced);
        state.video = saved.video;
        state.frames = Some(FrameState {
            colmap_input_version: Some(COLMAP_INPUT_VERSION),
            extracted_frames: Some(1),
            selected_frames: vec![PlannedFrame {
                source_frame_index: 7,
                timestamp_seconds: Some(5.25),
            }],
            ..Default::default()
        });
        state.panorama = Some(
            crate::video::panorama::PanoramaCheckpoint::new(
                &source,
                Quality::Fast,
                state.video.as_ref().unwrap(),
            )
            .unwrap(),
        );
        let index = paths.work.join("panorama-frame-times.json");
        std::fs::write(
            &index,
            r#"[{"sourceFrameIndex":7,"timestampSeconds":5.25,"pts":525}]"#,
        )
        .unwrap();
        let plan = legacy_plan(&paths, &state).unwrap();
        assert_eq!(plan.names[&7], "frame_0000000007.jpg");
        std::fs::write(&source, b"changed").unwrap();
        let runner = PipelineRunner::new(
            EnginePaths::from_root(root.path().join("no-engines")),
            |_| {},
        );
        assert!(runner
            .restore_legacy_video(&paths, &source, &state)
            .await
            .unwrap_err()
            .to_string()
            .contains("INPUT_CHANGED"));
        std::fs::write(
            &index,
            r#"[{"sourceFrameIndex":7,"timestampSeconds":5.26,"pts":526}]"#,
        )
        .unwrap();
        assert!(legacy_plan(&paths, &state).is_err());
    }

    #[test]
    fn incomplete_conflicting_or_unsafe_frozen_mappings_are_rejected() {
        let (item, saved) = fixture();
        let mut damaged = saved.clone();
        damaged.panorama_records.pop();
        assert!(frozen_plan(&item, &damaged).is_err());
        let mut damaged = saved.clone();
        damaged.panorama_records[0].source_index = 7;
        assert!(frozen_plan(&item, &damaged).is_err());
        let mut damaged = saved.clone();
        damaged.panorama_records[0].timestamp_seconds = Some(f64::NAN);
        assert!(frozen_plan(&item, &damaged).is_err());
        let mut damaged = saved.clone();
        damaged.names[0] = "../prefix_frame_0000000002.jpg".into();
        damaged.panorama_records[0].prepared_name = damaged.names[0].clone();
        assert!(frozen_plan(&item, &damaged).is_err());
    }

    #[test]
    fn erp_requires_saved_real_pts_and_original_dimensions_are_not_work_dimensions() {
        let (mut item, mut saved) = fixture();
        saved.projection = VideoProjection::Equirectangular;
        item.projection = VideoProjection::Equirectangular;
        saved.panorama_records[0].pts = None;
        assert!(frozen_plan(&item, &saved).is_err());
        let root = tempfile::tempdir().unwrap();
        let paths = ProjectPaths::existing(uuid::Uuid::new_v4(), root.path().to_path_buf());
        assert_eq!(
            dimensions_from_models(&paths, &saved).unwrap(),
            Some([960, 540])
        );
        saved.working_dimensions = None;
        assert_eq!(dimensions_from_models(&paths, &saved).unwrap(), None);
    }

    #[tokio::test]
    async fn replacing_a_working_hard_link_does_not_rewrite_its_source() {
        let root = tempfile::tempdir().unwrap();
        let original = root.path().join("original.png");
        let target = root.path().join("working.png");
        let staged = root.path().join("recovered.png");
        tokio::fs::write(&original, b"original pixels")
            .await
            .unwrap();
        tokio::fs::hard_link(&original, &target).await.unwrap();
        tokio::fs::write(&staged, b"recovered pixels")
            .await
            .unwrap();
        install_owned_copy(
            &staged,
            &target,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(
            tokio::fs::read(&original).await.unwrap(),
            b"original pixels"
        );
        assert_eq!(tokio::fs::read(&target).await.unwrap(), b"recovered pixels");
        assert_eq!(tokio::fs::read(&staged).await.unwrap(), b"recovered pixels");
    }
}
