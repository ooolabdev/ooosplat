//! Only synthetic inputs. No executable, model package or user library is needed.
use super::*;
use crate::{
    engines::EnginePaths,
    pipeline::material_masks::{self, MaskSource, MaterialMasks, ViewMask, ViewMasks},
    project::{FrameState, PipelineStateFile, ProjectMetadata},
    reconstruction::direct_input::{Observation, Point},
    video::{PlannedFrame, VideoInfo},
};
use image::{GrayImage, Luma, Rgb, RgbImage, Rgba, RgbaImage};

#[tokio::test]
async fn lens_selections_keep_source_indices_and_never_replace_a_sensor_with_the_preview() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = ProjectPaths::existing(uuid::Uuid::new_v4(), tmp.path().to_owned());
    let input = paths.project.join("clip.insv");
    recording(&input, true);
    let GenerationInputs::Materials { mut items } = request(&input) else {
        unreachable!()
    };
    let item = &mut items[0];
    let video: VideoInfo = serde_json::from_value(json!({
        "width":7680, "height":3840, "totalFrames":30, "duration":1.0,
        "fps":30.0, "codec":"hevc", "rotation":0
    }))
    .unwrap();
    let recipe: crate::pipeline::ai_mask::Recipe =
        serde_json::from_value(json!({"version":1,"positive":[[5000,5000]]})).unwrap();
    let target = (128, 64);
    item.masks = Some(Box::new(MaterialMasks {
        background: Some(MaskSource::Ai {
            recipe: Box::new(recipe.clone()),
        }),
        foreground: None,
    }));
    assert_eq!(masks::dimensions(item, &video, target, true), target);
    assert_eq!(masks::dimensions(item, &video, target, false), (7680, 3840));
    item.masks.as_mut().unwrap().foreground = Some(MaskSource::External {
        source: InputSource::Video {
            path: tmp.path().join("external.mp4"),
        },
        identity: None,
    });
    assert_eq!(masks::dimensions(item, &video, target, true), (7680, 3840));

    // Exercise the actual pair reader and attitude mapping with no inference
    // roles. Supply deterministic soft selections at the preview boundary.
    item.masks = Some(Box::default());
    let runner = PipelineRunner::new(EnginePaths::from_root(tmp.path().join("absent")), |_| {});
    let plan = [1, 9].map(|source_frame_index| PlannedFrame {
        source_frame_index,
        timestamp_seconds: Some(source_frame_index as f64 / 30.),
    });
    let cancel = CancellationToken::new();
    fs::create_dir_all(&paths.work).unwrap();
    let spool = &runner.rig_spool;
    spool.begin(&paths, &input, 64, plan.len()).unwrap();
    let write = spool.sink(&paths, &input, 64).unwrap();
    let pair = [31, 191].map(|v| RgbImage::from_pixel(64, 64, Rgb([v; 3])));
    write(1, [&pair[0], &pair[1]], &cancel).unwrap();
    assert!(spool.reader(&paths, &input, 64, &plan).unwrap().is_none());
    write(9, [&pair[1], &pair[0]], &cancel).unwrap();
    let read = spool.reader(&paths, &input, 64, &plan).unwrap().unwrap();
    assert_eq!(read(1).unwrap(), pair);
    assert_eq!(read(9).unwrap()[0], pair[1]);
    assert!(spool.reader(&paths, &input, 32, &plan).unwrap().is_none());
    let roles = || BTreeMap::from([1, 9].map(|index| (index, ViewMasks::default())));
    let mut rows = runner
        .lens_selections(&paths, item, &video, &plan, 64, roles())
        .await
        .unwrap();
    assert_eq!(rows.keys().copied().collect::<Vec<_>>(), [1, 9]);
    let duplicate = [plan[0].clone(), plan[0].clone()];
    assert!(runner
        .lens_selections(&paths, item, &video, &duplicate, 64, roles())
        .await
        .is_err());
    let dir = paths.work.join("insv-masks-v1");
    fs::create_dir_all(&dir).unwrap();
    let hashes = [39, 203].map(|v| {
        let file = dir.join("input.png");
        GrayImage::from_pixel(128, 64, Luma([v]))
            .save(&file)
            .unwrap();
        let key = panorama::fingerprint(&file).unwrap();
        fs::rename(file, dir.join(format!("{key}.png"))).unwrap();
        key
    });
    let mut row = rows.remove(&9).unwrap();
    row.masks.background = Some(hashes.clone());
    let roles = ViewMasks {
        background: Some(ViewMask::Ai(recipe.into(), 9)),
        foreground: None,
    };
    let mut preview = roles.clone();
    row.preview(&paths, &mut preview, (64, 32), &cancel)
        .unwrap();
    let Some(ViewMask::Generated(mask)) = &preview.background else {
        panic!("missing preview")
    };
    assert_eq!(mask.dimensions(), (64, 32));
    assert_eq!(
        [0, 32, 63].map(|x| mask.get_pixel(x, 16)[0]),
        [203, 39, 203]
    );
    assert!(row.preview(&paths, &mut preview, target, &cancel).is_err());
    for (key, v) in hashes.iter().zip([39, 203]) {
        assert_eq!(
            masks::read(&paths, key, 64, &cancel).unwrap(),
            GrayImage::from_pixel(128, 64, Luma([v]))
        );
    }
    assert!(masks::read(&paths, &hashes[0], 32, &cancel).is_err());
    let path = |i: usize| dir.join(format!("{}.png", hashes[i]));
    fs::copy(path(0), path(1)).unwrap();
    assert!(row
        .preview(&paths, &mut roles.clone(), target, &cancel)
        .is_err());
}

fn seed_fixture(paths: &ProjectPaths, separate: bool) -> PipelineStateFile {
    let mut c = checkpoint();
    let mut model = scene(1.);
    if separate {
        // A background selection produces a PNG with its own transparency.
        for image in &mut model.images {
            image.pose.name = image.pose.name.replace(".jpg", ".png");
        }
        for name in &mut c.sources[0].names {
            *name = name.replace(".jpg", ".png");
        }
    }
    let mut point = Point {
        id: 1,
        xyz: [1., 2., 3.],
        rgb: [29; 3],
        error: 0.,
        track: vec![],
    };
    for image in &mut model.images {
        point.track.push((image.pose.id, 0));
        image.observations.push(Observation {
            x: 64.,
            y: 32.,
            point: Some(1),
        });
    }
    model.points.push(point);
    model.write(&paths.colmap.join("authoritative")).unwrap();
    let db = rusqlite::Connection::open(paths.colmap.join("database.db")).unwrap();
    db.execute(
        "CREATE TABLE images(name TEXT PRIMARY KEY, camera_id INTEGER)",
        [],
    )
    .unwrap();
    let rig = c.insv_rig.as_mut().unwrap();
    let dir = root(paths, rig).unwrap();
    let mut manifest = project::Manifest {
        review: Default::default(),
        version: 1,
        recording: "recording".into(),
        pinhole: false,
        side: 64,
        files: BTreeMap::new(),
        frames: BTreeMap::new(),
        usable: BTreeMap::new(),
        attitudes: Default::default(),
    };
    for (name, index) in c.sources[0].names.clone().into_iter().zip([1, 9]) {
        c.sources[0].panorama_records.push(
            serde_json::from_value(json!({
                "preparedName":name,"sourceIndex":index,"batchId":"take","sourceName":"a.insv"
            }))
            .unwrap(),
        );
        manifest.frames.insert(name, index);
    }
    for (i, image) in model.images.iter().enumerate() {
        let name = &image.pose.name;
        db.execute(
            "INSERT INTO images VALUES (?1,?2)",
            rusqlite::params![name, image.pose.camera_id],
        )
        .unwrap();
        let count = 1000 + 127 * i as u64;
        manifest.usable.insert(name.clone(), count);
        for folder in ["images", "masks", "foreground_masks"] {
            if folder == "foreground_masks" && !separate {
                continue;
            }
            let key = if folder == "images" {
                format!("images/{name}")
            } else {
                format!("{folder}/{name}.png")
            };
            let path = dir.join(&key);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            if folder == "images" && separate {
                RgbaImage::from_fn(128, 64, |x, y| {
                    let opaque = u64::from(y * 128 + x) < count;
                    Rgba([i as u8 * 41, 0, 0, if opaque { 255 } else { 0 }])
                })
                .save(&path)
                .unwrap();
            } else if folder == "images" {
                RgbImage::from_pixel(128, 64, Rgb([i as u8 * 41; 3]))
                    .save(&path)
                    .unwrap();
            } else {
                let kept = if folder == "masks" {
                    count
                } else {
                    count + 512
                };
                let mut mask = GrayImage::new(128, 64);
                mask.as_mut()[..kept as usize].fill(255);
                mask.save(&path).unwrap();
            }
            manifest
                .files
                .insert(key, panorama::fingerprint(&path).unwrap());
        }
    }
    let receipt = dir.join("manifest.json");
    fs::write(&receipt, serde_json::to_vec(&manifest).unwrap()).unwrap();
    rig.manifest_sha256 = Some(panorama::fingerprint(&receipt).unwrap());
    let mut state = PipelineStateFile::created(crate::presets::Quality::Fast);
    state.inputs = Some(c);
    state.frames = Some(FrameState {
        extracted_frames: Some(2),
        ..Default::default()
    });
    state
}

#[test]
fn reshoot_seed_expands_only_in_memory_and_preserves_each_eye_and_mask_role() {
    for separate in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let paths = ProjectPaths::existing(uuid::Uuid::new_v4(), tmp.path().to_owned());
        let state = seed_fixture(&paths, separate);
        let make = |state| {
            reshoot_seed(
                paths.project.clone(),
                ProjectMetadata {
                    id: paths.id,
                    ..Default::default()
                },
                state,
            )
        };
        let source = make(state.clone()).unwrap();
        let original = &state.inputs.as_ref().unwrap().sources[0];
        assert_eq!(original.names.len(), 2);
        assert!(original.names.iter().all(|n| !n.contains('/')));
        assert_eq!(source.names, physical_names(&original.names));
        let copied = source.state.as_ref().unwrap();
        assert_eq!(copied.frames.as_ref().unwrap().extracted_frames, Some(2));
        let batch = &copied.inputs.as_ref().unwrap().sources[0];
        assert_eq!(batch.names, source.names);
        assert_eq!(batch.camera_ids, [7, 13]);
        assert_eq!(
            batch
                .panorama_records
                .iter()
                .map(|f| f.source_index)
                .collect::<Vec<_>>(),
            [1, 1, 9, 9]
        );
        let receipt = batch.mask_preparation.as_ref().unwrap();
        let cancel = CancellationToken::new();
        let validate = || {
            receipt.validate(
                &source.images,
                &source.colmap_images,
                &source.masks,
                &source.foreground_root(),
                &cancel,
            )
        };
        validate().unwrap();
        assert_eq!(
            material_masks::foreground_inventory(
                &source.foreground_root(),
                &source.images,
                &cancel
            )
            .unwrap(),
            receipt.foreground()
        );
        for (name, record) in source.names.iter().zip(&batch.panorama_records) {
            assert_eq!(name, &record.prepared_name);
            let view = &receipt.views[name];
            let valid = material_masks::read_strict_mask(
                &source.masks.join(format!("{name}.png")),
                (128, 64),
            )
            .unwrap();
            assert_eq!(
                view.usable_pixels,
                valid.as_raw().iter().filter(|v| **v > 0).count() as u64
            );
            assert_eq!(view.foreground_sha256 != view.feature_sha256, separate);
            assert_eq!(view.background_alpha, separate);
        }
        let mut bad = state.clone();
        bad.inputs.as_mut().unwrap().sources[0].panorama_records[0].source_index = 9;
        assert!(make(bad).is_err());
        let mut bad = state.clone();
        bad.frames.as_mut().unwrap().extracted_frames = Some(4);
        assert!(make(bad).is_err());
        let rig = state.inputs.as_ref().unwrap().insv_rig.as_ref().unwrap();
        let path = root(&paths, rig).unwrap().join("manifest.json");
        let original_bytes = fs::read(&path).unwrap();
        let mut incomplete = project::Manifest::open(&paths, rig).unwrap();
        incomplete.usable.remove(&source.names[1]).unwrap();
        fs::write(&path, serde_json::to_vec(&incomplete).unwrap()).unwrap();
        let mut bad = state.clone();
        bad.inputs
            .as_mut()
            .unwrap()
            .insv_rig
            .as_mut()
            .unwrap()
            .manifest_sha256 = Some(panorama::fingerprint(&path).unwrap());
        assert!(make(bad).is_err());
        fs::write(&path, original_bytes).unwrap();
        assert!(make(state.clone()).is_ok());
        let db = rusqlite::Connection::open(&source.database).unwrap();
        db.execute(
            "UPDATE images SET camera_id=7 WHERE name=?1",
            [&source.names[1]],
        )
        .unwrap();
        drop(db);
        assert!(make(state).is_err());
        fs::copy(
            source.masks.join(format!("{}.png", source.names[0])),
            source.masks.join(format!("{}.png", source.names[1])),
        )
        .unwrap();
        assert!(validate().is_err());
    }
}
