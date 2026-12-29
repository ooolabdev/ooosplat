//! No engine or external user data. Simulate COLMAP's second model, then
//! exercise the same persistent receipts, adoption and dataset preparation.
use super::*;
use crate::pipeline::stage_control::{self, MaskCorrection};
use image::{DynamicImage, GrayImage, ImageFormat, Luma};
use sha2::{Digest, Sha256};
use std::io::Cursor;

fn png(image: DynamicImage) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png).unwrap();
    out.into_inner()
}

fn update_receipt(correction: &mut MaskCorrection, foreground: bool) {
    correction.receipt_json = serde_json::to_vec(&serde_json::json!({
        "version": 1, "identity": "frozen-source", "frame": 0,
        "width": 64, "height": 48, "foreground": foreground,
        "originalSha256": format!("{:x}", Sha256::digest(&correction.original_png)),
        "maskSha256": format!("{:x}", Sha256::digest(&correction.mask_png))
    }))
    .unwrap();
}

pub(super) fn correction(paths: &ProjectPaths, foreground: bool) -> MaskCorrection {
    let source = image::open(paths.frames.join("normal.png"))
        .unwrap()
        .into_rgba8();
    let mask = GrayImage::from_fn(64, 48, |x, _| Luma([if x < 12 { 0 } else { 255 }]));
    let mut correction = MaskCorrection {
        artifact_id: Uuid::new_v4(),
        view: "normal.png".into(),
        receipt_json: vec![],
        original_png: png(DynamicImage::ImageRgba8(source)),
        mask_png: png(DynamicImage::ImageLuma8(mask)),
    };
    update_receipt(&mut correction, foreground);
    correction
}

#[tokio::test]
async fn correction_preflight_is_read_only_and_checks_name_pixels_receipt_and_effect() {
    let mut f = fixture(CompletedStep::Reconstruction);
    seal(&f.paths, &mut f.state).await;
    stop(&mut f, CompletedStep::Reconstruction).await;
    let project = &f.paths.project;
    let saved = fs::read(&f.paths.state).unwrap();
    let old_count = fs::read_dir(&f.paths.work).unwrap().count();
    let valid = correction(&f.paths, false);
    stage_control::verify_correction(project, &valid)
        .await
        .unwrap();
    for name in [
        "../normal.png",
        "normal.png:other",
        "unregistered.png",
        "Normal.png",
        "second.png",
    ] {
        let mut invalid = valid.clone();
        invalid.view = name.into();
        assert!(
            stage_control::verify_correction(project, &invalid)
                .await
                .is_err(),
            "{name}"
        );
    }
    let mut wrong = valid.clone();
    wrong.mask_png.push(0);
    assert!(stage_control::verify_correction(project, &wrong)
        .await
        .is_err());
    let mut wrong = valid.clone();
    wrong.artifact_id = Uuid::nil();
    assert!(stage_control::verify_correction(project, &wrong)
        .await
        .is_err());
    let mut wrong = valid.clone();
    let mut pixels = image::load_from_memory(&wrong.original_png)
        .unwrap()
        .into_rgba8();
    pixels.get_pixel_mut(0, 0)[1] += 1;
    wrong.original_png = png(DynamicImage::ImageRgba8(pixels));
    update_receipt(&mut wrong, false);
    assert!(stage_control::verify_correction(project, &wrong)
        .await
        .is_err());
    for (width, value) in [(64, 0), (64, 255), (63, 128)] {
        let mut invalid = valid.clone();
        invalid.mask_png = png(DynamicImage::ImageLuma8(GrayImage::from_pixel(
            width,
            48,
            Luma([value]),
        )));
        update_receipt(&mut invalid, false);
        assert!(stage_control::verify_correction(project, &invalid)
            .await
            .is_err());
    }
    assert_eq!(fs::read(&f.paths.state).unwrap(), saved);
    assert_eq!(fs::read_dir(&f.paths.work).unwrap().count(), old_count);
}

#[tokio::test]
async fn jpeg_uses_original_decoded_pixels_and_a_lossless_private_name() {
    let mut f = fixture(CompletedStep::Reconstruction);
    let jpg = f.paths.frames.join("normal.jpg");
    let pixels = image::RgbImage::from_fn(64, 48, |x, y| {
        image::Rgb([(x * 3) as u8, (y * 5) as u8, ((x ^ y) * 4) as u8])
    });
    pixels.save(&jpg).unwrap();
    let original_bytes = fs::read(&jpg).unwrap();
    fs::copy(&jpg, f.paths.colmap_frames.join("normal.jpg")).unwrap();
    let inputs = f.state.inputs.as_mut().unwrap();
    inputs.sources[0].names[0] = "normal.jpg".into();
    inputs
        .stage_control
        .get_or_insert_with(Default::default)
        .hash_prepared = true;
    rusqlite::Connection::open(f.paths.colmap.join("database.db"))
        .unwrap()
        .execute(
            "UPDATE images SET name='normal.jpg' WHERE name='normal.png'",
            [],
        )
        .unwrap();
    let authority = f.paths.colmap.join("authoritative");
    let mut model = read_model(&authority).unwrap();
    model
        .images
        .iter_mut()
        .find(|i| i.pose.name == "normal.png")
        .unwrap()
        .pose
        .name = "normal.jpg".into();
    model.write(&authority).unwrap();
    artifacts::record_collection_artifacts(&f.paths, &mut f.state, None).unwrap();
    ArtifactRecorder::default()
        .seal_registered_views(
            &f.paths,
            &mut f.state,
            vec!["normal.jpg".into(), "second.png".into()],
            CancellationToken::new(),
        )
        .await
        .unwrap();
    stop(&mut f, CompletedStep::Reconstruction).await;
    let decoded = crate::video::image_projection::decode_mask_aligned_image(&jpg).unwrap();
    let mut valid = correction(&f.paths, false);
    valid.view = "normal.jpg".into();
    valid.original_png = png(DynamicImage::ImageRgba8(decoded.to_rgba8()));
    update_receipt(&mut valid, false);
    stage_control::verify_correction(&f.paths.project, &valid)
        .await
        .unwrap();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 60)
        .encode_image(&decoded.to_rgb8())
        .unwrap();
    let recompressed = image::load_from_memory(&jpeg).unwrap().into_rgba8();
    assert_ne!(recompressed, decoded.to_rgba8());
    let mut wrong = valid.clone();
    wrong.original_png = png(DynamicImage::ImageRgba8(recompressed));
    update_receipt(&mut wrong, false);
    assert!(stage_control::verify_correction(&f.paths.project, &wrong)
        .await
        .is_err());
    let (f, b, id) = append_fixture_candidate(f, Some(valid)).await;
    let project = &f.paths.project;
    let token = CancellationToken::new();
    stage_control::decide_candidate(project, id, 1, true, token.clone())
        .await
        .unwrap();
    let chosen = Workspace::open(project).await.unwrap();
    assert_eq!(
        chosen.state.inputs.as_ref().unwrap().sources[0].names[0],
        "normal.png"
    );
    assert!(b.frames.join("normal.png").is_file());
    assert!(!b.frames.join("normal.jpg").exists());
    assert_eq!(
        image::open(b.frames.join("normal.png"))
            .unwrap()
            .into_rgba8()
            .get_pixel(20, 8),
        decoded.to_rgba8().get_pixel(20, 8)
    );
    stage_control::decide_candidate(project, f.paths.id, 2, true, token)
        .await
        .unwrap();
    let restored = Workspace::open(project).await.unwrap();
    assert_eq!(
        restored.state.inputs.as_ref().unwrap().sources[0].names[0],
        "normal.jpg"
    );
    assert_eq!(fs::read(jpg).unwrap(), original_bytes);
}

#[tokio::test]
async fn adopting_corrected_view_uses_its_actual_pixels_and_switching_back_restores_a() {
    for foreground in [false, true] {
        let (f, b, id) = with_alternative_for(Some(foreground)).await;
        let project = &f.paths.project;
        let cancel = CancellationToken::new();
        let original_frame = fs::read(f.paths.frames.join("normal.png")).unwrap();
        let original_db = fs::read(f.paths.colmap.join("database.db")).unwrap();
        let before = stage_control::list_candidates(project).await.unwrap();
        assert_eq!(before.active, f.paths.id);
        assert!(before.candidates[0].correction.is_none());
        assert_ne!(
            before.candidates[0].prepared_identity,
            before.candidates[1].prepared_identity
        );
        let info = stage_control::inspect_candidate(project, id).await.unwrap();
        let binding = info.correction.unwrap();
        assert_eq!(binding.generation, id);
        assert_eq!(binding.base_id, f.paths.id);
        assert_eq!(binding.foreground, foreground);
        assert_eq!(binding.view, "normal.png");
        assert_eq!(binding.prepared_view, "normal.png");
        assert_eq!(
            binding.base_prepared_identity,
            before.candidates[0].prepared_identity
        );
        assert_eq!(
            fs::read(b.frames.join("second.png")).unwrap(),
            fs::read(f.paths.frames.join("second.png")).unwrap()
        );
        assert_ne!(b.frames, f.paths.frames);
        assert_eq!(
            Workspace::open(project).await.unwrap().paths.frames,
            f.paths.frames
        );
        stage_control::decide_candidate(project, id, 1, true, cancel.clone())
            .await
            .unwrap();
        let reopened = Workspace::open(project).await.unwrap();
        assert_eq!(reopened.paths.frames, b.frames);
        assert_eq!(reopened.paths.colmap_frames, b.colmap_frames);
        assert_eq!(reopened.paths.masks, b.masks);
        assert_eq!(reopened.paths.foreground_masks(), b.foreground_masks());
        assert!(!reopened.state.inputs.as_ref().unwrap().reshoot_eligible);
        let resume = ArtifactRecorder::default()
            .resume_training(&reopened.paths, &reopened.state, None, cancel.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(resume.model, b.colmap.join("authoritative"));
        let order = &reopened.state.inputs.as_ref().unwrap().sources[0].names;
        let worker = runner(None, CancellationToken::new());
        let dataset = Box::pin(worker.input_dataset_with_native_runtime(
            &reopened.paths,
            &resume.model,
            reopened.state.preset,
            &[],
            order,
            true,
        ))
        .await
        .unwrap();
        let trained = image::open(dataset.path.join("images/normal.png"))
            .unwrap()
            .into_rgba8();
        assert_eq!(trained.get_pixel(20, 8)[3], 255);
        assert_eq!(trained.get_pixel(4, 8)[3], if foreground { 255 } else { 0 });
        let masks = crate::pipeline::training_masks::verified_manifest(&dataset.path, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(masks.foreground.contains_key("normal.png"), foreground);
        if foreground {
            let mask = image::open(dataset.path.join("foreground_masks/normal.png.png"))
                .unwrap()
                .into_luma8();
            assert_eq!(mask.get_pixel(4, 8)[0], 0);
            assert_eq!(mask.get_pixel(20, 8)[0], 255);
        }
        let back = stage_control::decide_candidate(project, f.paths.id, 2, true, cancel.clone())
            .await
            .unwrap();
        assert_eq!(back.revision, 3);
        let a = Workspace::open(project).await.unwrap();
        assert_eq!(a.paths.frames, f.paths.frames);
        assert_eq!(a.paths.colmap, f.paths.colmap);
        assert!(a.state.inputs.as_ref().unwrap().mask_bindings.is_empty());
        assert_eq!(
            a.verified_active(&cancel).await.unwrap().prepared_identity,
            before.candidates[0].prepared_identity
        );
        assert_eq!(
            fs::read(f.paths.frames.join("normal.png")).unwrap(),
            original_frame
        );
        assert_eq!(
            fs::read(f.paths.colmap.join("database.db")).unwrap(),
            original_db
        );
        assert!(stage_control::inspect_candidate(project, id).await.is_ok());
    }
}

#[tokio::test]
async fn a_damaged_active_preparation_does_not_prevent_switching_back() {
    let (f, b, id) = with_alternative_for(Some(false)).await;
    let project = &f.paths.project;
    let token = CancellationToken::new();
    stage_control::decide_candidate(project, id, 1, true, token.clone())
        .await
        .unwrap();
    fs::rename(&b.frames, b.colmap.join("detached-frames")).unwrap();
    assert!(stage_control::inspect_candidate(project, id).await.is_err());
    let restored = stage_control::decide_candidate(project, f.paths.id, 2, true, token.clone())
        .await
        .unwrap();
    assert_eq!((restored.id, restored.revision), (f.paths.id, 3));
    let live = Workspace::open(project).await.unwrap();
    assert_eq!(live.paths.frames, f.paths.frames);
    assert_eq!(live.verified_active(&token).await.unwrap().id, f.paths.id);
}

#[tokio::test]
async fn a_replaced_foreground_cannot_bypass_the_fast_training_resume_path() {
    let (f, b, id) = with_alternative_for(Some(true)).await;
    let token = CancellationToken::new();
    stage_control::decide_candidate(&f.paths.project, id, 1, true, token.clone())
        .await
        .unwrap();
    let active = Workspace::open(&f.paths.project).await.unwrap();
    let before = fs::read(&f.paths.state).unwrap();
    GrayImage::from_pixel(64, 48, Luma([255]))
        .save(b.foreground_masks().join("normal.png.png"))
        .unwrap();
    let result = ArtifactRecorder::default()
        .resume_training(&active.paths, &active.state, None, token)
        .await;
    assert!(matches!(result, Err(SplatError::Process(code)) if code == "ARTIFACT_INVALID"));
    assert_eq!(fs::read(&f.paths.state).unwrap(), before);
}

#[tokio::test]
async fn tampering_with_correction_evidence_or_prepared_files_blocks_adoption_without_a_revision() {
    let (f, b, id) = with_alternative_for(Some(true)).await;
    let project = &f.paths.project;
    let saved = fs::read(&f.paths.state).unwrap();
    for path in [
        b.colmap.join("prepared/correction/receipt.json"),
        b.colmap.join("prepared/correction/mask.png"),
        b.colmap.join("prepared/correction/original.png"),
    ] {
        let original = fs::read(&path).unwrap();
        fs::write(&path, b"tampered").unwrap();
        assert!(stage_control::inspect_candidate(project, id).await.is_err());
        assert!(
            stage_control::decide_candidate(project, id, 1, true, CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(fs::read(&f.paths.state).unwrap(), saved);
        fs::write(&path, original).unwrap();
    }
    assert!(stage_control::inspect_candidate(project, id).await.is_ok());
    let sidecar = b.foreground_masks().join("normal.png.png");
    GrayImage::from_pixel(64, 48, Luma([255]))
        .save(sidecar)
        .unwrap();
    assert!(
        stage_control::decide_candidate(project, id, 1, true, CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(fs::read(&f.paths.state).unwrap(), saved);
    assert_eq!(
        stage_control::list_candidates(project)
            .await
            .unwrap()
            .active,
        f.paths.id
    );
}
