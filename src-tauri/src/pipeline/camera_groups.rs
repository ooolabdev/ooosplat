//! Group actual working images by the camera policy saved with the task.
use super::{
    execution_plan::MatchPlan,
    inputs::{GenerationInputs, InputCheckpoint, SourceCheckpoint},
    reshoot::CameraRelation,
};
use crate::{
    error::{Result, SplatError},
    project::ProjectPaths,
    reconstruction::{colmap_model::read_cameras, direct_input::open_immutable_database},
    video::panorama::VideoProjection,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FeatureGroups {
    pub existing_camera_id: Option<u32>,
    pub groups: Vec<Vec<String>>,
}

/// Use the saved policy and actual working pixels; reuse a calibrated camera only if compatible.
pub(crate) fn collection_feature_groups(
    paths: &ProjectPaths,
    checkpoint: &InputCheckpoint,
    source: &SourceCheckpoint,
) -> Result<FeatureGroups> {
    if source.id == "__source" {
        return Ok(FeatureGroups {
            existing_camera_id: None,
            groups: vec![],
        });
    }
    let reshoot = checkpoint
        .execution_plan
        .as_ref()
        .is_some_and(|plan| plan.matching == MatchPlan::ReshootCrossSource);
    let relation = match &checkpoint.request {
        GenerationInputs::Materials { items } => items
            .iter()
            .find(|item| item.id == source.id)
            .and_then(|item| item.camera_relation),
        GenerationInputs::Colmap { .. } => None,
    };
    let mut existing_camera_id = None;
    if reshoot
        && source.projection == VideoProjection::Perspective
        && relation == Some(CameraRelation::Same)
    {
        let cameras = read_cameras(&paths.colmap.join("base-model"))?;
        let connection = open_immutable_database(&paths.colmap.join("base-database.db"))?;
        let count: u64 = connection
            .query_row("SELECT COUNT(*) FROM cameras", [], |row| row.get(0))
            .map_err(crate::reconstruction::direct_input::database_read_error)?;
        if count == 1
            && cameras.len() == 1
            && cameras[0].model_id != 17
            && source
                .video
                .as_ref()
                .is_none_or(|video| video.rotation.rem_euclid(360) == 0)
        {
            let mut compatible = true;
            if source.video.is_none() {
                for original in &source.originals {
                    compatible &=
                        crate::video::image_projection::inspect(original)?.orientation == 1;
                }
            }
            if compatible {
                for name in &source.names {
                    let path = crate::reconstruction::direct_input::image_path(
                        &paths.colmap_frames,
                        name,
                    )?;
                    let header = crate::video::image_projection::inspect(&path)?;
                    compatible &= (
                        u64::from(header.width),
                        u64::from(header.height),
                        header.orientation,
                    ) == (cameras[0].width, cameras[0].height, 1);
                }
            }
            if compatible {
                existing_camera_id = Some(cameras[0].id);
            }
        }
    }
    let groups = if source.video.is_some()
        || source.projection == VideoProjection::Equirectangular
        || existing_camera_id.is_some()
    {
        vec![source.names.clone()]
    } else if let Some(version) = checkpoint.camera_grouping_policy_version {
        shared_source_groups(paths, source, version)?
    } else {
        source.names.iter().map(|name| vec![name.clone()]).collect()
    };
    Ok(FeatureGroups {
        existing_camera_id,
        groups,
    })
}

fn shared_source_groups(
    paths: &ProjectPaths,
    source: &SourceCheckpoint,
    policy_version: u32,
) -> Result<Vec<Vec<String>>> {
    if !super::inputs::camera_grouping_policy_supported(policy_version) {
        return Err(SplatError::Process(format!(
            "Unsupported camera grouping policy version: {policy_version}"
        )));
    }
    let mut expected = None;
    let mut signature = None;
    let mut groups = std::collections::BTreeMap::<(u32, u32), Vec<String>>::new();
    for name in &source.names {
        let path = crate::reconstruction::direct_input::image_path(&paths.colmap_frames, name)?;
        let header = crate::video::image_projection::inspect(&path)?;
        // The shared reader exposes EXIF-oriented dimensions. Camera dimensions
        // describe the actual encoded work pixels, not an untrusted source or
        // analysis summary. Normally preparation has already removed rotation.
        let current = if (5..=8).contains(&header.orientation) {
            (header.height, header.width)
        } else {
            (header.width, header.height)
        };
        if let Some((width, height)) = expected {
            let current_signature = (current.0.min(current.1), current.0.max(current.1));
            if (policy_version == super::inputs::CAMERA_GROUPING_POLICY_SHARED_SOURCE
                && current != (width, height))
                || (policy_version == super::inputs::CAMERA_GROUPING_POLICY_VERSION
                    && signature != Some(current_signature))
            {
                return Err(SplatError::InvalidVideo(format!(
                    "图片序列分辨率不一致：{} 为 {}×{}，预期 {}×{}",
                    path.display(),
                    current.0,
                    current.1,
                    width,
                    height,
                )));
            }
        } else {
            expected = Some(current);
            signature = Some((current.0.min(current.1), current.0.max(current.1)));
        }
        groups.entry(current).or_default().push(name.clone());
    }
    if expected.is_none() {
        return Err(SplatError::InvalidVideo(
            "图片序列文件夹中没有 JPG、JPEG 或 PNG 图片".into(),
        ));
    }
    Ok(groups.into_values().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{pipeline::inputs::InputSource, project::PipelineStateFile};
    use crate::{
        pipeline::inputs::MaterialInput, presets::Quality, project::ImageMatchingStrategy,
    };
    use std::path::PathBuf;
    use uuid::Uuid;

    fn state(source: InputSource, projection: VideoProjection) -> PipelineStateFile {
        let mut checkpoint = InputCheckpoint::new(GenerationInputs::Materials {
            items: vec![MaterialInput {
                masks: None,
                id: "images".into(),
                source,
                projection,
                identity: None,
                image_matching_strategy: ImageMatchingStrategy::Exhaustive,
                camera_relation: None,
                confirmed_small_images: true,
                confirmed_image_order: false,
                frame_removal_fps: None,
            }],
        });
        checkpoint.prepared = true;
        checkpoint.sources.push(SourceCheckpoint {
            mask_preparation: None,
            feature_mask_names: None,
            id: "images".into(),
            identity: "source-identity".into(),
            ordinary_image_preparation_version: None,
            camera_ids: vec![],
            camera_assignment: None,
            projection,
            names: vec!["source_2.png".into(), "source_10.png".into()],
            originals: vec![],
            video: None,
            image_sequence: None,
            dimensions: vec![],
            working_dimensions: None,
            frames: None,
            panorama_records: vec![],
            adopted: 0,
            bridge_frames: vec![],
        });
        let mut state = PipelineStateFile::created(Quality::Balanced);
        state.inputs = Some(checkpoint);
        state.features_complete = true;
        state
    }

    #[test]
    fn image_camera_groups_are_identical_before_and_after_feature_completion() {
        let root = tempfile::tempdir().unwrap();
        let paths = ProjectPaths::existing(Uuid::new_v4(), root.path().into());
        let mut state = state(
            InputSource::ImageFolder {
                path: PathBuf::from("images"),
            },
            VideoProjection::Perspective,
        );
        let checkpoint = state.inputs.as_ref().unwrap();
        let groups = collection_feature_groups(&paths, checkpoint, &checkpoint.sources[0]).unwrap();
        assert_eq!(groups.existing_camera_id, None);
        assert_eq!(
            groups.groups,
            vec![vec!["source_2.png"], vec!["source_10.png"]]
        );
        state.features_complete = false;
        let checkpoint = state.inputs.as_ref().unwrap();
        assert_eq!(
            groups,
            collection_feature_groups(&paths, checkpoint, &checkpoint.sources[0]).unwrap()
        );
    }

    fn write_work_images(paths: &ProjectPaths, names: &[String], width: u32, height: u32) {
        std::fs::create_dir_all(&paths.colmap_frames).unwrap();
        for name in names {
            image::RgbImage::new(width, height)
                .save(paths.colmap_frames.join(name))
                .unwrap();
        }
    }

    #[test]
    fn saved_shared_policy_initializes_one_camera_for_the_whole_photo_source() {
        let root = tempfile::tempdir().unwrap();
        let paths = ProjectPaths::existing(Uuid::new_v4(), root.path().into());
        for source in [
            InputSource::ImageFolder {
                path: "images".into(),
            },
            InputSource::Images {
                paths: vec!["a.png".into(), "b.png".into()],
            },
        ] {
            let mut state = state(source, VideoProjection::Perspective);
            let checkpoint = state.inputs.as_mut().unwrap();
            checkpoint.camera_grouping_policy_version = Some(1);
            write_work_images(&paths, &checkpoint.sources[0].names, 4, 6);
            let grouped =
                collection_feature_groups(&paths, checkpoint, &checkpoint.sources[0]).unwrap();
            assert_eq!(grouped.existing_camera_id, None);
            assert_eq!(grouped.groups, vec![checkpoint.sources[0].names.clone()]);
            state.features_complete = false;
            let checkpoint = state.inputs.as_ref().unwrap();
            assert_eq!(
                grouped,
                collection_feature_groups(&paths, checkpoint, &checkpoint.sources[0]).unwrap()
            );
        }
    }

    #[test]
    fn orientation_grouping_policy_splits_landscape_and_portrait_within_one_source() {
        let root = tempfile::tempdir().unwrap();
        let paths = ProjectPaths::existing(Uuid::new_v4(), root.path().into());
        let mut state = state(
            InputSource::ImageFolder {
                path: "images".into(),
            },
            VideoProjection::Perspective,
        );
        let checkpoint = state.inputs.as_mut().unwrap();
        checkpoint.camera_grouping_policy_version =
            Some(super::super::inputs::CAMERA_GROUPING_POLICY_VERSION);
        let names = checkpoint.sources[0].names.clone();
        write_work_images(&paths, &names, 4, 6);
        image::RgbImage::new(6, 4)
            .save(paths.colmap_frames.join(&names[1]))
            .unwrap();

        let grouped =
            collection_feature_groups(&paths, checkpoint, &checkpoint.sources[0]).unwrap();
        assert_eq!(grouped.existing_camera_id, None);
        assert_eq!(
            grouped.groups,
            vec![vec![names[0].clone()], vec![names[1].clone()]]
        );
        assert_eq!(
            grouped.groups.iter().flatten().cloned().collect::<Vec<_>>(),
            names
        );
    }

    #[test]
    fn orientation_grouping_policy_rejects_different_pixel_specs_after_preparation() {
        let root = tempfile::tempdir().unwrap();
        let paths = ProjectPaths::existing(Uuid::new_v4(), root.path().into());
        let mut state = state(
            InputSource::Images {
                paths: vec!["one.png".into(), "two.png".into()],
            },
            VideoProjection::Perspective,
        );
        let checkpoint = state.inputs.as_mut().unwrap();
        checkpoint.camera_grouping_policy_version =
            Some(super::super::inputs::CAMERA_GROUPING_POLICY_VERSION);
        let names = checkpoint.sources[0].names.clone();
        write_work_images(&paths, &names, 4, 6);
        image::RgbImage::new(8, 6)
            .save(paths.colmap_frames.join(&names[1]))
            .unwrap();

        let error =
            collection_feature_groups(&paths, checkpoint, &checkpoint.sources[0]).unwrap_err();
        assert!(matches!(error, SplatError::InvalidVideo(_)));
        assert!(!paths.colmap.join("database.db").exists());
    }

    #[test]
    fn shared_photo_cameras_never_merge_different_sources_or_require_equal_source_sizes() {
        let root = tempfile::tempdir().unwrap();
        let paths = ProjectPaths::existing(Uuid::new_v4(), root.path().into());
        let mut state = state(
            InputSource::ImageFolder {
                path: "first".into(),
            },
            VideoProjection::Perspective,
        );
        let checkpoint = state.inputs.as_mut().unwrap();
        checkpoint.camera_grouping_policy_version = Some(1);
        let mut second = checkpoint.sources[0].clone();
        second.id = "second".into();
        second.identity = "another-source".into();
        second.names = vec!["second_2.png".into(), "second_10.png".into()];
        write_work_images(&paths, &checkpoint.sources[0].names, 4, 6);
        write_work_images(&paths, &second.names, 8, 6);
        checkpoint.sources.push(second);
        let groups = checkpoint
            .sources
            .iter()
            .map(|source| collection_feature_groups(&paths, checkpoint, source).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(groups[0].groups, vec![checkpoint.sources[0].names.clone()]);
        assert_eq!(groups[1].groups, vec![checkpoint.sources[1].names.clone()]);
        assert!(groups
            .iter()
            .all(|group| group.existing_camera_id.is_none()));
        assert!(!groups[0].groups[0]
            .iter()
            .any(|name| groups[1].groups[0].contains(name)));
    }

    #[test]
    fn shared_photo_policy_rejects_mixed_real_work_dimensions_not_just_stale_metadata() {
        let root = tempfile::tempdir().unwrap();
        let paths = ProjectPaths::existing(Uuid::new_v4(), root.path().into());
        let mut state = state(
            InputSource::ImageFolder {
                path: "images".into(),
            },
            VideoProjection::Perspective,
        );
        let checkpoint = state.inputs.as_mut().unwrap();
        checkpoint.camera_grouping_policy_version = Some(1);
        checkpoint.sources[0].working_dimensions = Some([4, 6]);
        checkpoint.sources[0].dimensions = vec![[4, 6], [4, 6]];
        write_work_images(&paths, &checkpoint.sources[0].names, 4, 6);
        image::RgbImage::new(5, 6)
            .save(paths.colmap_frames.join(&checkpoint.sources[0].names[1]))
            .unwrap();
        let error =
            collection_feature_groups(&paths, checkpoint, &checkpoint.sources[0]).unwrap_err();
        assert!(matches!(error, SplatError::InvalidVideo(_)));
        assert!(error.to_string().contains("图片序列分辨率不一致"));
        assert!(error.to_string().contains("5×6，预期 4×6"));
        assert!(!paths.colmap.join("database.db").exists());
        checkpoint.camera_grouping_policy_version = None;
        assert_eq!(
            collection_feature_groups(&paths, checkpoint, &checkpoint.sources[0])
                .unwrap()
                .groups
                .len(),
            2
        );
    }

    #[test]
    fn different_or_unsure_reshoot_settings_keep_new_sources_shared_but_not_the_old_camera() {
        let root = tempfile::tempdir().unwrap();
        let paths = ProjectPaths::existing(Uuid::new_v4(), root.path().into());
        for relation in [CameraRelation::Different, CameraRelation::Unsure] {
            let mut state = state(
                InputSource::ImageFolder {
                    path: "new-images".into(),
                },
                VideoProjection::Perspective,
            );
            let checkpoint = state.inputs.as_mut().unwrap();
            checkpoint.camera_grouping_policy_version = Some(1);
            let mut plan = super::super::execution_plan::ExecutionPlan::normal();
            plan.matching = MatchPlan::ReshootCrossSource;
            checkpoint.execution_plan = Some(plan);
            if let GenerationInputs::Materials { items } = &mut checkpoint.request {
                items[0].camera_relation = Some(relation);
            }
            write_work_images(&paths, &checkpoint.sources[0].names, 4, 6);
            let grouped =
                collection_feature_groups(&paths, checkpoint, &checkpoint.sources[0]).unwrap();
            assert_eq!(grouped.existing_camera_id, None);
            assert_eq!(grouped.groups, vec![checkpoint.sources[0].names.clone()]);
        }
    }

    #[test]
    fn saved_shared_policy_does_not_change_video_erp_or_old_source_grouping() {
        let root = tempfile::tempdir().unwrap();
        let paths = ProjectPaths::existing(Uuid::new_v4(), root.path().into());
        let mut state = state(
            InputSource::ImageFolder {
                path: "images".into(),
            },
            VideoProjection::Perspective,
        );
        let checkpoint = state.inputs.as_mut().unwrap();
        checkpoint.camera_grouping_policy_version = Some(1);
        checkpoint.sources[0].projection = VideoProjection::Equirectangular;
        let erp = collection_feature_groups(&paths, checkpoint, &checkpoint.sources[0]).unwrap();
        assert_eq!(erp.groups, vec![checkpoint.sources[0].names.clone()]);
        checkpoint.sources[0].projection = VideoProjection::Perspective;
        checkpoint.sources[0].video = Some(crate::video::VideoInfo {
            width: 4,
            height: 6,
            total_frames: 60,
            fps: 30.0,
            duration: 2.0,
            codec: "h264".into(),
            rotation: 0,
            pixel_format: "yuv420p".into(),
            has_alpha: false,
        });
        let video = collection_feature_groups(&paths, checkpoint, &checkpoint.sources[0]).unwrap();
        assert_eq!(video.groups, vec![checkpoint.sources[0].names.clone()]);
        checkpoint.sources[0].id = "__source".into();
        assert!(
            collection_feature_groups(&paths, checkpoint, &checkpoint.sources[0])
                .unwrap()
                .groups
                .is_empty()
        );
    }

    #[test]
    fn explicitly_reused_camera_checks_real_work_pixels() {
        let root = tempfile::tempdir().unwrap();
        let paths = ProjectPaths::existing(Uuid::new_v4(), root.path().into());
        std::fs::create_dir_all(paths.colmap.join("base-model")).unwrap();
        std::fs::create_dir_all(&paths.colmap_frames).unwrap();
        std::fs::write(
            paths.colmap.join("base-model/cameras.txt"),
            "1 SIMPLE_RADIAL 4 4 4 2 2 0\n",
        )
        .unwrap();
        let db = rusqlite::Connection::open(paths.colmap.join("base-database.db")).unwrap();
        db.execute_batch("CREATE TABLE cameras(camera_id INTEGER); INSERT INTO cameras VALUES(1);")
            .unwrap();
        drop(db);
        let mut state = state(
            InputSource::ImageFolder {
                path: "images".into(),
            },
            VideoProjection::Perspective,
        );
        let checkpoint = state.inputs.as_mut().unwrap();
        let mut plan = super::super::execution_plan::ExecutionPlan::normal();
        plan.matching = MatchPlan::ReshootCrossSource;
        checkpoint.execution_plan = Some(plan);
        if let GenerationInputs::Materials { items } = &mut checkpoint.request {
            items[0].camera_relation = Some(CameraRelation::Same);
        }
        for name in &checkpoint.sources[0].names {
            image::RgbaImage::from_pixel(4, 4, image::Rgba([1, 2, 3, 255]))
                .save(paths.colmap_frames.join(name))
                .unwrap();
        }
        let groups = collection_feature_groups(&paths, checkpoint, &checkpoint.sources[0]).unwrap();
        assert_eq!(groups.existing_camera_id, Some(1));
        assert_eq!(groups.groups, vec![checkpoint.sources[0].names.clone()]);
        let mut shared_checkpoint = checkpoint.clone();
        shared_checkpoint.camera_grouping_policy_version = Some(1);
        assert_eq!(
            groups,
            collection_feature_groups(&paths, &shared_checkpoint, &shared_checkpoint.sources[0])
                .unwrap(),
        );
        image::RgbaImage::from_pixel(5, 4, image::Rgba([1, 2, 3, 255]))
            .save(paths.colmap_frames.join("source_2.png"))
            .unwrap();
        let checkpoint = state.inputs.as_ref().unwrap();
        let groups = collection_feature_groups(&paths, checkpoint, &checkpoint.sources[0]).unwrap();
        assert_eq!(groups.existing_camera_id, None);
        assert_eq!(groups.groups.len(), 2);
        let mut shared_checkpoint = checkpoint.clone();
        shared_checkpoint.camera_grouping_policy_version = Some(1);
        assert!(collection_feature_groups(
            &paths,
            &shared_checkpoint,
            &shared_checkpoint.sources[0]
        )
        .is_err());
    }

    #[test]
    fn orientation_mixed_reshoot_does_not_force_the_old_camera_onto_incompatible_pixels() {
        let root = tempfile::tempdir().unwrap();
        let paths = ProjectPaths::existing(Uuid::new_v4(), root.path().into());
        std::fs::create_dir_all(paths.colmap.join("base-model")).unwrap();
        std::fs::create_dir_all(&paths.colmap_frames).unwrap();
        std::fs::write(
            paths.colmap.join("base-model/cameras.txt"),
            "1 SIMPLE_RADIAL 4 6 4 2 3 0\n",
        )
        .unwrap();
        let db = rusqlite::Connection::open(paths.colmap.join("base-database.db")).unwrap();
        db.execute_batch("CREATE TABLE cameras(camera_id INTEGER); INSERT INTO cameras VALUES(1);")
            .unwrap();
        drop(db);

        let mut state = state(
            InputSource::ImageFolder {
                path: "new-images".into(),
            },
            VideoProjection::Perspective,
        );
        let checkpoint = state.inputs.as_mut().unwrap();
        checkpoint.camera_grouping_policy_version =
            Some(super::super::inputs::CAMERA_GROUPING_POLICY_VERSION);
        let mut plan = super::super::execution_plan::ExecutionPlan::normal();
        plan.matching = MatchPlan::ReshootCrossSource;
        checkpoint.execution_plan = Some(plan);
        if let GenerationInputs::Materials { items } = &mut checkpoint.request {
            items[0].camera_relation = Some(CameraRelation::Same);
        }
        let names = checkpoint.sources[0].names.clone();
        image::RgbImage::new(4, 6)
            .save(paths.colmap_frames.join(&names[0]))
            .unwrap();
        image::RgbImage::new(6, 4)
            .save(paths.colmap_frames.join(&names[1]))
            .unwrap();

        let groups = collection_feature_groups(&paths, checkpoint, &checkpoint.sources[0]).unwrap();
        assert_eq!(groups.existing_camera_id, None);
        assert_eq!(groups.groups.len(), 2);
        assert_eq!(groups.groups.iter().map(Vec::len).sum::<usize>(), 2);
    }
}
