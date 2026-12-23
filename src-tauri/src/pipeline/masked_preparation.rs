//! Only explicit changes to source-alpha semantics take this preparation
//! path. The legacy RGB/Alpha/FFmpeg paths are intentionally untouched.
use super::*;
use crate::pipeline::inputs::{InputSource, MaterialInput};
use crate::pipeline::material_masks::{
    self as masks, MaskSource, MaterialMasks, PreparedMaskSet, ViewMask, ViewMasks,
};
use crate::video::panorama::FrameTime;
use std::collections::BTreeMap;
use tokio_util::sync::CancellationToken;

fn pairing() -> SplatError {
    SplatError::Process(masks::PAIRING_ERROR.into())
}
fn timeline() -> SplatError {
    SplatError::Process(masks::TIMELINE_ERROR.into())
}
fn changed() -> SplatError {
    SplatError::Process(masks::IDENTITY_ERROR.into())
}

pub(super) fn video_timing(item: &MaterialInput, panorama: bool) -> FrameTiming {
    let external_video = item.masks.as_deref().is_some_and(|roles| {
        [&roles.background, &roles.foreground]
            .into_iter()
            .any(|role| {
                matches!(
                    role,
                    Some(MaskSource::External {
                        source: InputSource::Video { .. },
                        ..
                    })
                )
            })
    });
    if panorama || external_video {
        FrameTiming::Synchronized
    } else {
        FrameTiming::ByIndex
    }
}

pub(super) fn saved_video_timing(
    item: &MaterialInput,
    source: &crate::pipeline::inputs::SourceCheckpoint,
) -> Result<FrameTiming> {
    let video = source.video.as_ref().ok_or_else(pairing)?;
    let explicit = item
        .masks
        .as_deref()
        .is_some_and(|roles| !roles.is_legacy_equivalent(video.has_alpha));
    if explicit != source.mask_preparation.is_some() {
        return Err(pairing());
    }
    Ok(video_timing(
        item,
        source.projection == crate::video::panorama::VideoProjection::Equirectangular,
    ))
}

pub(super) fn explicit_masks<'a>(
    item: &'a MaterialInput,
    analysis: &crate::pipeline::inputs::MaterialAnalysis,
) -> Option<&'a MaterialMasks> {
    let source_has_alpha = analysis.video.as_ref().is_some_and(|v| v.has_alpha)
        || analysis
            .image_sequence
            .as_ref()
            .is_some_and(|v| v.has_alpha);
    item.masks
        .as_deref()
        .filter(|masks| !masks.is_legacy_equivalent(source_has_alpha))
}

pub(super) async fn freeze_binding(
    item: &MaterialInput,
    cancel: CancellationToken,
) -> Result<String> {
    let item = item.clone();
    crate::presets::spawn_pipeline_blocking(move || {
        masks::binding_identity(
            item.masks.as_deref().ok_or_else(pairing)?,
            &item.source.members()?,
            &cancel,
        )
    })
    .await
    .map_err(|error| SplatError::Process(error.to_string()))?
}

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_stills(
    item: &MaterialInput,
    prefix: &str,
    root: &Path,
    erp: bool,
    quality: Quality,
    binding: &str,
    cancel: &CancellationToken,
    progress: &super::reshoot_runner::ReshootProgress,
) -> Result<(Vec<String>, PreparedMaskSet)> {
    let selected = item.masks.as_deref().ok_or_else(pairing)?;
    let views = masks::image_views(&item.source)?;
    let roles = selected.pair_images(&views, false)?;
    let mut receipt = PreparedMaskSet {
        binding: binding.to_owned(),
        views: BTreeMap::new(),
    };
    let mut names = Vec::with_capacity(views.len());
    for (index, (view, roles)) in views.iter().zip(roles).enumerate() {
        if cancel.is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        let target = if erp {
            if view.dimensions.0 != view.dimensions.1.saturating_mul(2) {
                return Err(pairing());
            }
            let cap = match quality {
                Quality::Fast => 2048,
                Quality::Balanced => 3072,
                Quality::High => view.dimensions.0,
            };
            let width = view.dimensions.0.min(cap);
            Some((width, width / 2))
        } else {
            None
        };
        // A lossless extension is mandatory: JPEG re-encoding can spread
        // an ignored color into adjacent valid pixels before training.
        let name = format!("{prefix}{index:010}.png");
        let prepared = masks::prepare_view(root, &name, &view.path, &roles, target, !erp, cancel)?;
        receipt.views.insert(name.clone(), prepared);
        names.push(name);
        progress.update((index + 1) as u64, views.len() as u64);
    }
    if masks::binding_identity(selected, &item.source.members()?, cancel)? != binding {
        return Err(changed());
    }
    if !receipt.views.values().any(|view| view.usable_pixels > 0) {
        return Err(SplatError::Process(masks::INSUFFICIENT_ERROR.into()));
    }
    Ok((names, receipt))
}

/// A new UUID staging directory contains only disposable raw decoded images.
/// Transformed files and the PTS evidence are installed elsewhere first.
async fn raw_stage(project: &Path, output: &Path) -> Result<PathBuf> {
    let stage = output.join(format!("mask-raw-{}", uuid::Uuid::new_v4()));
    owned_path(project, &stage)?;
    tokio::fs::create_dir_all(output).await?;
    tokio::fs::create_dir(&stage).await?;
    Ok(stage)
}

async fn finish_raw_stage(project: &Path, stage: &Path) {
    if owned_path(project, stage).is_ok() {
        // Only the fresh directory created above. Cleanup never replaces the
        // real extraction/validation error or writes to external masks.
        if let Err(error) = tokio::fs::remove_dir_all(stage).await {
            tracing::warn!(%error, "Could not clean mask raw staging");
        }
    }
}

fn frame_name(index: u64) -> String {
    format!("frame_{index:010}.png")
}

fn aligned_video_frames(
    selected: &[PlannedFrame],
    actual: &[FrameTime],
    source_count: u64,
) -> Result<Vec<PlannedFrame>> {
    if actual.len() as u64 != source_count {
        return Err(timeline());
    }
    selected
        .iter()
        .map(|frame| {
            let actual = actual
                .get(frame.source_frame_index as usize)
                .ok_or_else(timeline)?;
            if actual.source_frame_index != frame.source_frame_index
                || actual.pts.is_none()
                || !actual
                    .timestamp_seconds
                    .zip(frame.timestamp_seconds)
                    .is_some_and(|(a, b)| (a - b).abs() <= 0.0000011)
            {
                return Err(timeline());
            }
            Ok(PlannedFrame {
                source_frame_index: actual.source_frame_index,
                timestamp_seconds: actual.timestamp_seconds,
            })
        })
        .collect()
}

impl PipelineRunner {
    async fn video_role(
        &self,
        role: Option<&MaskSource>,
        video: &VideoInfo,
        selected: &[PlannedFrame],
        raw: &Path,
        logs: &Path,
    ) -> Result<Vec<Option<ViewMask>>> {
        let dimensions = crate::video::scaled_video_dimensions(video, u32::MAX);
        match role {
            None => Ok(vec![None; selected.len()]),
            Some(MaskSource::SourceAlpha) if video.has_alpha => {
                Ok(vec![Some(ViewMask::SourceAlpha); selected.len()])
            }
            Some(MaskSource::SourceAlpha) => Err(pairing()),
            Some(MaskSource::External {
                source: InputSource::Video { path },
                ..
            }) => {
                self.authorize_external_path(path)?;
                let mask_video = crate::engines::ffprobe::probe_video(
                    &self.engines.ffprobe,
                    path,
                    None,
                    &self.process_manager,
                )
                .await?;
                masks::check_video_metadata(video, &mask_video)?;
                let times = crate::video::panorama::read_actual_frame_times(
                    &self.engines.ffprobe,
                    path,
                    &mask_video,
                    &self.process_manager,
                    FrameTiming::Synchronized,
                )
                .await?;
                let selected = aligned_video_frames(selected, &times, video.total_frames)?;
                let output = raw.join("frames");
                let extracted = crate::engines::ffmpeg::extract_lossless_selected_frames(
                    &self.engines.ffmpeg,
                    path,
                    &output,
                    &selected,
                    dimensions,
                    Some(logs.join("ffmpeg-mask.log")),
                    &self.process_manager,
                    None,
                    FrameTiming::Synchronized,
                    false,
                    None,
                )
                .await?;
                if extracted.frame_count != selected.len() as u64 {
                    return Err(timeline());
                }
                Ok(selected
                    .iter()
                    .map(|frame| {
                        Some(ViewMask::External(
                            output.join(frame_name(frame.source_frame_index)),
                        ))
                    })
                    .collect())
            }
            Some(MaskSource::External { source, .. }) => {
                let source = source.clone();
                let sequence = crate::presets::spawn_pipeline_blocking(move || {
                    masks::video_sequence(&source, dimensions)
                })
                .await
                .map_err(|error| SplatError::Process(error.to_string()))??;
                selected
                    .iter()
                    .map(|frame| {
                        Ok(Some(ViewMask::External(
                            sequence
                                .get(&frame.source_frame_index)
                                .ok_or_else(timeline)?
                                .clone(),
                        )))
                    })
                    .collect()
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn compose_video_selection(
        &self,
        item: &MaterialInput,
        video: &VideoInfo,
        selected: &[PlannedFrame],
        raw: &Path,
        output: &Path,
        target: (u32, u32),
        binding: &str,
        logs: &Path,
    ) -> Result<PreparedMaskSet> {
        let roles = item.masks.as_deref().ok_or_else(pairing)?;
        let background = Box::pin(self.video_role(
            roles.background.as_ref(),
            video,
            selected,
            &raw.join("background"),
            logs,
        ))
        .await?;
        let foreground = Box::pin(self.video_role(
            roles.foreground.as_ref(),
            video,
            selected,
            &raw.join("foreground"),
            logs,
        ))
        .await?;
        let files = selected
            .iter()
            .zip(background.into_iter().zip(foreground))
            .map(|(frame, (background, foreground))| {
                let name = frame_name(frame.source_frame_index);
                (
                    raw.join("source/frames").join(&name),
                    name,
                    ViewMasks {
                        background,
                        foreground,
                    },
                )
            })
            .collect::<Vec<_>>();
        let binding = binding.to_owned();
        let out = output.to_owned();
        let cancel = self.process_manager.child_token();
        let progress = self.application_activity(
            PipelineStage::ExtractingFrames,
            "正在准备训练图片",
            Some(files.len() as u64),
        );
        let item = item.clone();
        crate::presets::spawn_pipeline_blocking(move || {
            let mut receipt = PreparedMaskSet {
                binding: binding.clone(),
                views: BTreeMap::new(),
            };
            for (index, (file, name, roles)) in files.iter().enumerate() {
                let view =
                    masks::prepare_view(&out, name, file, roles, Some(target), false, &cancel)?;
                receipt.views.insert(name.clone(), view);
                progress.update((index + 1) as u64, files.len() as u64);
            }
            if masks::binding_identity(
                item.masks.as_deref().ok_or_else(pairing)?,
                &item.source.members()?,
                &cancel,
            )? != binding
            {
                return Err(changed());
            }
            Ok(receipt)
        })
        .await
        .map_err(|error| SplatError::Process(error.to_string()))?
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn prepare_masked_video_initial(
        &self,
        paths: &ProjectPaths,
        item: &MaterialInput,
        video: VideoInfo,
        quality: Quality,
        output: &Path,
        target: (u32, u32),
        erp: bool,
        binding: &str,
    ) -> Result<(PreparedFrames, PreparedMaskSet)> {
        let raw = raw_stage(&paths.project, output).await?;
        let dimensions = crate::video::scaled_video_dimensions(&video, u32::MAX);
        let source = raw.join("source");
        tokio::fs::create_dir_all(&source).await?;
        let result = async {
            let mut prepared = Box::pin(self.prepare_frames_mode(
                item.source.path(),
                quality,
                &source.join("frames"),
                &source.join("unused-colmap"),
                &source.join("unused-masks"),
                Some(&paths.logs),
                true,
                Some(video),
                Some(dimensions),
                erp,
                item.frame_removal_fps,
                Some(video_timing(item, erp)),
                Some(paths),
            ))
            .await?;
            // The actual source selection and its PTS, not the original
            // estimate, are the sole plan used for both mask roles.
            tokio::fs::copy(
                source.join("panorama-frame-times.json"),
                output.join("panorama-frame-times.json"),
            )
            .await?;
            tokio::fs::copy(
                source.join("frame-extraction-map.json"),
                output.join("frame-extraction-map.json"),
            )
            .await?;
            if crate::video::insv::is_insv(item.source.path()) {
                let _ = tokio::fs::copy(
                    source.join("insv-stereo.json"),
                    output.join("insv-stereo.json"),
                )
                .await;
            }
            let receipt = Box::pin(self.compose_video_selection(
                item,
                prepared.video.as_ref().ok_or_else(timeline)?,
                &prepared.plan.selected_frames,
                &raw,
                output,
                target,
                binding,
                &paths.logs,
            ))
            .await?;
            if !receipt.views.values().any(|view| view.usable_pixels > 0) {
                return Err(SplatError::Process(masks::INSUFFICIENT_ERROR.into()));
            }
            prepared.working_width = target.0;
            prepared.working_height = target.1;
            prepared.has_alpha = receipt.views.values().any(|view| view.background_alpha);
            prepared.mask_count = receipt
                .views
                .values()
                .filter(|view| view.feature_sha256.is_some())
                .count() as u64;
            Ok((prepared, receipt))
        }
        .await;
        finish_raw_stage(&paths.project, &raw).await;
        result
    }

    /// Bridge and recovery use this exact frozen selection. Never apply the
    /// initial-source 10% tolerance or spend a new Bridge budget.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn prepare_masked_video_frozen(
        &self,
        paths: &ProjectPaths,
        item: &MaterialInput,
        video: &VideoInfo,
        selected: &[PlannedFrame],
        output: &Path,
        target: (u32, u32),
        binding: &str,
        timing: FrameTiming,
    ) -> Result<PreparedMaskSet> {
        self.authorize_external_inputs(&crate::pipeline::inputs::GenerationInputs::Materials {
            items: vec![item.clone()],
        })?;
        if freeze_binding(item, self.process_manager.child_token()).await? != binding {
            return Err(changed());
        }
        let raw = raw_stage(&paths.project, output).await?;
        let result = async {
            let source = raw.join("source/frames");
            let dimensions = crate::video::scaled_video_dimensions(video, u32::MAX);
            let extracted = crate::engines::ffmpeg::extract_lossless_selected_frames(
                &self.engines.ffmpeg,
                item.source.path(),
                &source,
                selected,
                dimensions,
                Some(paths.logs.join("ffmpeg-mask.log")),
                &self.process_manager,
                None,
                timing,
                false,
                self.insv_gpu_target(item.source.path()).await,
            )
            .await?;
            if extracted.frame_count != selected.len() as u64 {
                return Err(timeline());
            }
            Box::pin(self.compose_video_selection(
                item,
                video,
                selected,
                &raw,
                output,
                target,
                binding,
                &paths.logs,
            ))
            .await
        }
        .await;
        finish_raw_stage(&paths.project, &raw).await;
        result
    }
}

/// Install a derived file from a fresh batch without overwriting the inode
/// of a hard link from an earlier interrupted attempt. Batch and work roots
/// are on the same project volume.
pub(super) async fn move_prepared_file(
    project: &Path,
    source: &Path,
    destination: &Path,
) -> Result<()> {
    owned_path(project, source)?;
    owned_path(project, destination)?;
    tokio::fs::create_dir_all(destination.parent().ok_or_else(pairing)?).await?;
    match tokio::fs::remove_file(destination).await {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    tokio::fs::rename(source, destination).await?;
    Ok(())
}

pub(super) async fn move_optional_prepared_file(
    project: &Path,
    source: &Path,
    destination: &Path,
) -> Result<()> {
    if source.try_exists()? {
        move_prepared_file(project, source, destination).await
    } else {
        owned_path(project, destination)?;
        match tokio::fs::remove_file(destination).await {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn video_roles_require_the_same_actual_index_and_timestamp() {
        let selected = [PlannedFrame {
            source_frame_index: 1,
            timestamp_seconds: Some(0.12),
        }];
        let mut times = vec![
            FrameTime {
                source_frame_index: 0,
                pts: Some(0),
                timestamp_seconds: Some(0.0),
            },
            FrameTime {
                source_frame_index: 1,
                pts: Some(120),
                timestamp_seconds: Some(0.12),
            },
        ];
        assert_eq!(
            aligned_video_frames(&selected, &times, 2).unwrap(),
            selected
        );
        times[1].timestamp_seconds = Some(0.121);
        assert!(aligned_video_frames(&selected, &times, 2).is_err());
        times[1].timestamp_seconds = None;
        assert!(aligned_video_frames(&selected, &times, 2).is_err());
        assert!(aligned_video_frames(&selected, &times, 3).is_err());
    }
}
