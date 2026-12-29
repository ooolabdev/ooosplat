//! Prepared video checkpoints have no dependency on a video decoder. INSV
//! additionally requires the exact image and validity raster from each eye.
use super::*;
use crate::{
    pipeline::{inputs::InsvRig, reshoot::PanoramaFrameRecord},
    video::{panorama, VideoInfo},
};
use std::collections::BTreeMap;

fn prepared_video(dual_lens: bool) -> Fixture {
    let mut f = fixture(CompletedStep::Masks);
    let input = f.paths.source.join(if dual_lens {
        "offline.insv"
    } else {
        "offline.mp4"
    });
    f.metadata.source_path = input.clone();
    f.metadata.input_type = ProjectInputType::Video;
    f.state.input_type = ProjectInputType::Video;
    let inputs = f.state.inputs.as_mut().unwrap();
    let GenerationInputs::Materials { items } = &mut inputs.request else {
        unreachable!()
    };
    items[0].source = InputSource::Video { path: input };
    let source = &mut inputs.sources[0];
    source.camera_ids.clear();
    source.video = Some(VideoInfo {
        duration: 1.,
        width: 64,
        height: 32,
        fps: 30.,
        total_frames: 30,
        codec: "fixture".into(),
        rotation: 0,
        pixel_format: "rgb24".into(),
        has_alpha: false,
    });
    source.working_dimensions = Some([64, 32]);
    let rig = dual_lens.then(|| InsvRig {
        version: 1,
        pinhole: true,
        rear_center_m: [0.0, 0.0, 0.025],
        generation: Uuid::new_v4(),
        manifest_sha256: None,
    });
    if dual_lens {
        source.projection = VideoProjection::Equirectangular;
        items[0].projection = source.projection;
    }
    let mut files = BTreeMap::new();
    let mut frames = BTreeMap::new();
    let root = rig
        .as_ref()
        .map(|rig| insv_rig::root(&f.paths, rig).unwrap());
    source.names.clear();
    for index in [0, 10, 20] {
        let name = format!("b001_{index:010}.png");
        source.names.push(name.clone());
        source.panorama_records.push(PanoramaFrameRecord {
            prepared_name: name.clone(),
            batch_id: source.id.clone(),
            source_name: name.clone(),
            source_sha256: String::new(),
            orientation: None,
            source_index: index,
            timestamp_seconds: Some(index as f64 / 30.),
            pts: Some(index as i64),
        });
        let image = image::RgbImage::from_pixel(64, 32, image::Rgb([index as u8, 35, 96]));
        for dir in [&f.paths.frames, &f.paths.colmap_frames] {
            image.save(dir.join(&name)).unwrap();
        }
        let Some(root) = &root else {
            continue;
        };
        for eye in ["front", "back"] {
            for (relative, raster) in [
                (
                    format!("images/{eye}/{name}"),
                    image::DynamicImage::ImageRgb8(image.clone()),
                ),
                (
                    format!("masks/{eye}/{name}.png"),
                    image::DynamicImage::ImageLuma8(image::GrayImage::from_pixel(
                        64,
                        32,
                        image::Luma([255]),
                    )),
                ),
            ] {
                let path = root.join(&relative);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                raster.save(&path).unwrap();
                files.insert(relative, panorama::fingerprint(&path).unwrap());
            }
        }
        frames.insert(name, index);
    }
    if let (Some(root), Some(mut rig)) = (root, rig) {
        let manifest = root.join("manifest.json");
        fs::write(
            &manifest,
            serde_json::to_vec(&serde_json::json!({
                "version":1, "recording":source.identity, "pinhole":true, "side":32,
                "files":files, "frames":frames
            }))
            .unwrap(),
        )
        .unwrap();
        rig.manifest_sha256 = Some(panorama::fingerprint(&manifest).unwrap());
        inputs.insv_rig = Some(rig);
    }
    artifacts::record_collection_artifacts(&f.paths, &mut f.state, None).unwrap();
    f
}

#[tokio::test]
async fn ordinary_and_dual_lens_video_resume_at_feature_extraction_without_decoding() {
    for dual_lens in [false, true] {
        let mut f = prepared_video(dual_lens);
        assert!(!f.metadata.source_path.exists());
        let controller = runner(Some("masks"), CancellationToken::new());
        let result = Box::pin(controller.run_inputs(
            &f.manager,
            &f.paths,
            &mut f.metadata,
            f.state,
            &acceleration(),
        ))
        .await;
        assert!(matches!(result, Err(SplatError::StageStopped(step)) if step == "masks"));
        let mut saved = f.manager.read_state(&f.paths.state).await.unwrap();
        let before = fs::read(&f.paths.state).unwrap();
        artifacts::normalize_collection(&f.paths, &mut saved, None)
            .await
            .unwrap();
        stage_control::verify_waiting(&saved).unwrap();
        assert_eq!(
            next_action(&saved, Readiness::default()),
            GenerationAction::ExtractFeatures
        );
        assert!(!f.paths.colmap.join("database.db").exists());
        if dual_lens {
            let inputs = saved.inputs.as_mut().unwrap();
            let rig = inputs.insv_rig.clone().unwrap();
            controller.render_rig(&f.paths, inputs).await.unwrap();
            assert_eq!(inputs.insv_rig.as_ref(), Some(&rig));
            let dir = insv_rig::root(&f.paths, &rig).unwrap();
            let mask = dir.join("masks/back/b001_0000000010.png.png");
            image::GrayImage::from_pixel(64, 32, image::Luma([0]))
                .save(mask)
                .unwrap();
            assert!(matches!(
                artifacts::normalize_collection(&f.paths, &mut saved, None).await,
                Err(SplatError::Process(code)) if code == "ARTIFACT_INVALID"
            ));
            assert_eq!(
                stage_control::waiting_step(&saved),
                Some(CompletedStep::Masks)
            );
            assert!(saved.inputs.as_ref().unwrap().prepared);
        }
        assert_eq!(fs::read(&f.paths.state).unwrap(), before);
        assert!(!f.metadata.source_path.exists());
    }
}
