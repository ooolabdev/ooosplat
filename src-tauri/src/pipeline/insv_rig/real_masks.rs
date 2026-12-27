//! Local, offline X6 acceptance. Run each case alone in an ordinary libtest.
use super::*;
use crate::{
    engines::EnginePaths,
    pipeline::material_masks::{self, MaskSource, ViewMask, ViewMasks},
    project::{catalog, PipelineStateFile, ProjectMetadata},
    video::{PlannedFrame, VideoInfo},
};
use serde_json::{json, Value};
use std::{env, fs};

fn path(key: &str) -> PathBuf {
    let p = PathBuf::from(env::var_os(key).unwrap_or_else(|| panic!("missing {key}")));
    assert!(p.is_absolute());
    p
}

#[tokio::test]
#[ignore = "X6 008 frame 589, private installed SAM+DINO and CPU worker overlay"]
async fn native_x6_008_rig_person_masks() -> Result<()> {
    assert!(env::args_os().any(|a| a == "--exact"));
    assert!(env::var_os("OOOSPLAT_BRUSH").is_none());
    let out = path("OOOSPLAT_INSV_OUTPUT");
    let app = out.join("app-data");
    assert!(app.join("mask-models").is_dir());
    catalog::INSV_TEST_APP_DATA.set(app.clone()).unwrap();
    assert_eq!(catalog::app_data_root()?, app);
    assert_eq!(
        panorama::fingerprint(&path("OOOSPLAT_INFERENCE_RESOURCES"))?,
        "feccf3a73d696ca46371c5d0270a7f97d290aeb8f95922f7c0107d8d7f60d829"
    );
    crate::mask_models::verify_installed(true).await.unwrap();
    let paths = ProjectPaths::existing(uuid::Uuid::new_v4(), out.join("project"));
    fs::create_dir(&paths.project)?;
    fs::create_dir(&paths.work)?;
    // No hardware plan or decoder. Both production consumers must hit the spool.
    let engines = EnginePaths::from_root(paths.project.join("absent"));
    let runner = PipelineRunner::new(engines, |_| {});
    assert!(runner.resolved_hardware().is_none());
    let cancel = CancellationToken::new();
    let input = path("OOOSPLAT_INSV_X6_008");
    let samples = path("OOOSPLAT_INSV_SAMPLES");
    let report = samples.join("report.json");
    assert_eq!(
        panorama::fingerprint(&report)?,
        "aefc9dd310bd3dce267b1b5a67acfa7905e2f7fb98ed4205eefff36f152f1a39"
    );
    let report: Value = serde_json::from_slice(&fs::read(report)?)?;
    let identity = panorama::source_identity(&input)?;
    assert_eq!(report["sourceIdentity"], identity);
    let sample = &report["frames"][1];
    assert_eq!(sample["sourceFrameIndex"], 589);
    assert_eq!(sample["expectedPts"], 589589);
    let cached = |file: &Value| {
        let p = samples.join("589").join(file["file"].as_str().unwrap());
        assert_eq!(file["sha256"], panorama::fingerprint(&p).unwrap());
        p
    };
    let files = [0usize, 1].map(|i| cached(&sample["lenses"][i]["decoded"]));
    let pair = files
        .each_ref()
        .map(|p| image::open(p).unwrap().into_rgb8());
    let frames = [PlannedFrame {
        source_frame_index: 589,
        timestamp_seconds: Some(589589. / 30000.),
    }];
    let spool = &runner.rig_spool;
    spool.begin(&paths, &input, 1024, 1)?;
    spool.sink(&paths, &input, 1024).unwrap()(589, pair.each_ref(), &cancel)?;
    let read = spool.reader(&paths, &input, 1024, &frames)?.unwrap();
    assert!(read(589)? == pair);

    let video: VideoInfo = serde_json::from_value(json!({
        "width":7680, "height":3840, "totalFrames":1435, "duration":1435.*1001./30000.,
        "fps":30000./1001., "codec":"hevc", "rotation":0
    }))?;
    let request: GenerationInputs = serde_json::from_value(json!({"mode":"materials","items":[{
        "id":"take", "identity":identity, "source":{"kind":"video","path":input},
        "projection":"equirectangular", "masks":{"foreground":{"kind":"ai",
            "recipe":{"version":1,"target":"person"}}}
    }]}))?;
    let GenerationInputs::Materials { items } = &request else {
        unreachable!()
    };
    let item = &items[0];
    let roles = item.masks.as_deref().unwrap();
    let Some(MaskSource::Ai { recipe }) = &roles.foreground else {
        unreachable!()
    };
    let mut preview = ViewMasks {
        background: None,
        foreground: Some(ViewMask::Ai(recipe.clone().into(), 589)),
    };
    let mut rows = runner
        .lens_selections(
            &paths,
            item,
            &video,
            &frames,
            1024,
            BTreeMap::from([(589, preview.clone())]),
        )
        .await?;
    let row = rows.remove(&589).unwrap();
    assert!(rows.is_empty() && row.masks.background.is_none());
    let keys = row.masks.foreground.as_ref().unwrap();
    let planes = keys
        .each_ref()
        .map(|k| masks::read(&paths, k, 1024, &cancel).unwrap());
    for (key, plane) in keys.iter().zip(&planes) {
        assert!(plane.as_raw().iter().all(|&v| matches!(v, 0 | 255)));
        let ignored = plane.as_raw().iter().filter(|&&v| v == 0).count();
        eprintln!("person {key} ignored={ignored}/{}", plane.as_raw().len());
    }
    assert_ne!(keys[0], keys[1], "no distinct per-eye mask evidence");
    assert!(planes[0] != planes[1]);

    row.preview(&paths, &mut preview, (2048, 1024), &cancel)?;
    let name = "b008_s0000_frame_0000000589.png";
    let erp = cached(&sample["erp"]);
    let mut view =
        material_masks::prepare_view(&paths.work, name, &erp, &preview, None, false, &cancel)?;
    assert!(view.usable_pixels > 0);
    // Check the saved editing raster against the original sample's measured pose.
    let sidecar = paths.foreground_masks().join(format!("{name}.png"));
    let saved = if let Some(hash) = &view.foreground_sha256 {
        assert_eq!(&panorama::fingerprint(&sidecar)?, hash);
        material_masks::read_strict_mask(&sidecar, (2048, 1024))?
    } else {
        assert!(!sidecar.try_exists()?);
        image::GrayImage::from_pixel(2048, 1024, image::Luma([255]))
    };
    let [u, v, w]: [f64; 3] = serde_json::from_value(sample["erpToRig"][2].clone())?;
    let step = std::f64::consts::PI / 1024.;
    for (x, y, p) in saved.enumerate_pixels() {
        let (sx, cx) = ((f64::from(x) - 1023.5) * step).sin_cos();
        let (sy, cy) = ((f64::from(y) - 511.5) * step).sin_cos();
        let eye = usize::from((u * sx + w * cx) * cy + v * sy < 0.);
        assert_eq!(*p, planes[eye][(x, y)], "ERP {x},{y}");
    }
    view.lens_masks = Some(Box::new(row.masks));
    // Bind this one-frame fixture to the decoded inputs. Never hash the video payload.
    let binding = material_masks::binding_identity(roles, &files, &cancel)?;
    let mut c = InputCheckpoint::new(request);
    c.insv_rig = plan(&c.request, true)?;
    c.sources.push(serde_json::from_value(json!({
        "id":"take", "identity":identity, "projection":"equirectangular", "video":video,
        "names":[name], "originals":[input], "workingDimensions":[2048,1024],
        "maskPreparation":{"binding":binding,"views":{(name):view}},
        "panoramaRecords":[{"preparedName":name,"batchId":"take","sourceName":input,
            "sourceIndex":589,"timestampSeconds":frames[0].timestamp_seconds,"pts":589589}]
    }))?);
    runner.render_rig(&paths, &mut c).await?;
    let rig = c.insv_rig.as_ref().unwrap();
    let dir = root(&paths, rig)?;
    let manifest = project::Manifest::open(&paths, rig)?;
    assert!(manifest.pinhole && manifest.frames[name] == 589);
    let renderer = insv_source::recording(&input)?.prepare(1435, video.fps, 1024)?;
    let mut swapped = 0;
    for (eye, raw) in pair.iter().enumerate() {
        for face in 0..5 {
            let dest = project::training_name(eye, face, name)?;
            let file = manifest.verify(&dir, &format!("valid/{dest}"), &cancel)?;
            // The rig stores even a fully valid face, unlike a Brush sidecar.
            let image::DynamicImage::ImageLuma8(actual) = image::open(file).unwrap() else {
                panic!("expected grayscale validity for {dest}");
            };
            assert!(actual.as_raw().iter().all(|&v| matches!(v, 0 | 255)));
            let render = |i: usize| {
                renderer
                    .rig_view(
                        589,
                        eye,
                        raw,
                        RigView::Pinhole(face),
                        512,
                        None,
                        Some(&planes[i]),
                        &cancel,
                    )
                    .unwrap()
            };
            let expected = render(eye);
            assert!(actual == expected.foreground.unwrap(), "{dest}");
            let rgb = manifest.verify(&dir, &format!("train/{dest}"), &cancel)?;
            assert!(
                image::open(rgb).unwrap().into_rgb8() == expected.rgb,
                "{dest}"
            );
            let wrong = render(1 - eye).foreground.unwrap();
            let diff = actual
                .pixels()
                .zip(wrong.pixels())
                .filter(|(a, b)| a != b)
                .count();
            let kept = actual.as_raw().iter().filter(|&&v| v == 255).count();
            eprintln!("{dest} kept={kept} wrong_eye_delta={diff}");
            assert!(kept > 0);
            swapped += diff;
        }
    }
    assert!(
        swapped > 0,
        "swapping eyes did not affect training validity"
    );
    Ok(())
}

#[test]
#[ignore = "Read-only verification of the archived X6 008 48-pair project"]
fn native_x6_008_verify_moge_rig_pixels() -> Result<()> {
    let dir = path("OOOSPLAT_INSV_RIG_PROJECT");
    let metadata: ProjectMetadata = serde_json::from_slice(&fs::read(dir.join("project.json"))?)?;
    let paths = ProjectPaths::existing(metadata.id, dir);
    let state: PipelineStateFile = serde_json::from_slice(&fs::read(&paths.state)?)?;
    let inputs = state.inputs.as_ref().unwrap();
    let rig = inputs.insv_rig.as_ref().unwrap();
    assert_eq!(
        rig.manifest_sha256.as_deref(),
        Some("ff991a483abcc0100cf945cf3012ebd791dc416f019221c3d8afcac686456c41")
    );
    let manifest = project::Manifest::open(&paths, rig)?;
    manifest.check_source(inputs.single_requested_source().unwrap())?;
    assert!(state.brush_complete && rig.pinhole);
    assert_eq!(manifest.frames.len(), 48);
    super::super::input_dataset::verify_moge_rig_pixels(&paths, inputs, &CancellationToken::new())?;
    eprintln!(
        "48 logical frames, verified base pixels, rig {:?}",
        rig.manifest_sha256
    );
    Ok(())
}
