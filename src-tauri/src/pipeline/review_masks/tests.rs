//! Engine-free review fixtures. Generated masks are supplied as known pixels,
//! with the real combiners, derivative writers and manifests on disk.
use super::*;
use crate::{
    pipeline::{
        artifacts::record_collection_artifacts,
        inputs::InputSource,
        material_masks::{CustomViewMask, PreparedMaskSet, ViewMask, ViewMasks},
        stage_control::review::{Gate, ReviewState},
    },
    presets::Quality,
    project::{ProjectInputType, ProjectMetadata},
};
use image::{Rgb, Rgba};
use std::sync::Arc;

#[path = "panorama_tests.rs"]
mod panorama_tests;

fn drawing(view: &str, mode: &str, x: u32, y: u32, radius: u32) -> Value {
    json!({"view":view,"strokes":[{"mode":mode,"radius":radius,"points":[[x,y]]}]})
}

#[test]
fn stroke_order_custom_ceiling_and_precise_source_alpha() {
    let token = CancellationToken::new();
    let id = "f".repeat(64);
    let patch = Patch::parse(json!({"view":id,"strokes":[
        {"mode":"restore","radius":1,"points":[[0,1],[8,1]]},
        {"mode":"exclude","radius":1,"points":[[4,1]]}
    ]}))
    .unwrap();
    let paint = patch.draw((9, 4), &token).unwrap();
    let mut pixels = masks::MaskedPixels {
        training: DynamicImage::ImageRgba16(image::ImageBuffer::from_pixel(
            9,
            4,
            Rgba([123, 234, 345, 0]),
        )),
        foreground: None,
    };
    let cap = DynamicImage::ImageLuma16(image::ImageBuffer::from_fn(9, 4, |x, _| {
        Luma([if x == 0 { 0 } else { 12345 }])
    }));
    assert!(
        paint
            .apply(Role::Background, &mut pixels, Some(cap), true, &token)
            .unwrap()
            > 0
    );
    let rgba = pixels.training.as_rgba16().unwrap();
    assert_eq!(rgba[(0, 1)][3], 0);
    assert_eq!(rgba[(1, 1)].0, [123, 234, 345, 12345]);
    assert_eq!(rgba[(4, 1)][3], 0);
    assert_eq!(rgba[(8, 1)][3], 12345);
    assert_eq!(rgba[(8, 3)][3], 0);
    assert!(patch.draw((8, 4), &token).is_err());
    assert!(Patch::parse(drawing(&id, "restore", 2, 2, 0)).is_err());
    assert!(Patch::parse(drawing(&id, "invert", 2, 2, 1)).is_err());
    let mut injection = drawing(&id, "restore", 2, 2, 1);
    injection["path"] = json!("another-file");
    assert!(Patch::parse(injection).is_err());
    token.cancel();
    assert!(matches!(
        patch.draw((9, 4), &token),
        Err(SplatError::Cancelled)
    ));
}

#[test]
fn limits_are_rederived_from_custom_and_native_not_the_generated_mask() {
    let tmp = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let file = tmp.path().join("custom.png");
    GrayImage::from_fn(8, 4, |x, _| Luma([if x == 0 { 0 } else { 190 }]))
        .save(&file)
        .unwrap();
    let recipe = Arc::new(serde_json::from_value(json!({"version":1,"automatic":true})).unwrap());
    let roles = ViewMasks {
        background: Some(ViewMask::Combined(
            recipe,
            7,
            CustomViewMask::External(file),
        )),
        foreground: None,
    };
    let source = DynamicImage::ImageRgba8(image::RgbaImage::from_fn(8, 4, |x, _| {
        Rgba([5, 6, 7, if x == 1 { 80 } else { 255 }])
    }));
    let receipt = Freeze {
        work: tmp.path(),
        key: "source",
        frame: 7,
        roles: &roles,
        lens_native: None,
    }
    .capture(&source, None, &cancel)
    .unwrap();
    let cap = receipt
        .background
        .unwrap()
        .read(tmp.path(), (8, 4), &cancel)
        .unwrap()
        .unwrap()
        .into_luma8();
    assert_eq!([0, 1, 2].map(|x| cap[(x, 1)][0]), [0, 80, 190]);
}

#[derive(Clone, Copy)]
enum Source {
    Photos,
    Video,
    Sensors(bool),
}

struct Fixture {
    dir: tempfile::TempDir,
    paths: ProjectPaths,
    run: Uuid,
}

impl Fixture {
    fn state(&self) -> PipelineStateFile {
        serde_json::from_slice(&fs::read(&self.paths.state).unwrap()).unwrap()
    }

    async fn page(&self, options: Value) -> (tempfile::TempDir, Value) {
        let out = tempfile::tempdir_in(self.dir.path()).unwrap();
        let data = evidence(
            &self.paths.project,
            out.path(),
            options,
            CancellationToken::new(),
        )
        .await
        .unwrap();
        (out, data)
    }

    fn active(&self) -> (ProjectPaths, PipelineStateFile) {
        let mut paths = self.paths.clone();
        let state = self.state();
        assert_eq!(
            stage_control::recovered_waiting(&state, self.run),
            Some((CompletedStep::Masks.stage(), "masks"))
        );
        let snapshot = stage_control::review_mask_snapshot(&mut paths, &state).unwrap();
        (paths, snapshot)
    }
}

fn write_state(paths: &ProjectPaths, state: &PipelineStateFile) {
    stage_control::verify_waiting(state).unwrap();
    fs::write(&paths.state, serde_json::to_vec(state).unwrap()).unwrap();
}

fn name(index: u64) -> String {
    format!("b001_s0000_frame_{index:010}.png")
}

async fn fixture(kind: Source) -> Fixture {
    build_fixture(kind, false).await
}

async fn build_fixture(kind: Source, lens_limits: bool) -> Fixture {
    use crate::{
        engines::EnginePaths,
        pipeline::runner::PipelineRunner,
        video::{insv::Stitcher, insv_source},
    };
    let dir = tempfile::tempdir().unwrap();
    let paths = ProjectPaths::existing(Uuid::new_v4(), dir.path().join("project"));
    let custom = dir.path().join("custom");
    for path in [
        &paths.frames,
        &paths.colmap_frames,
        &paths.masks,
        &paths.colmap,
        &paths.logs,
        &custom,
    ] {
        fs::create_dir_all(path).unwrap();
    }
    let photo = matches!(kind, Source::Photos);
    let paired = matches!(kind, Source::Sensors(_));
    let frames: &[u64] = match kind {
        Source::Photos => &[0, 1, 2],
        Source::Video => &[17, 3, 9],
        Source::Sensors(_) => &[9],
    };
    let raw = |i| dir.path().join(format!("raw-{i}.png"));
    let limit = |x| match x {
        0..=3 => 0,
        4..=7 if lens_limits => 96,
        60..=63 if lens_limits => 0,
        _ => 255,
    };
    for &i in frames {
        RgbImage::from_pixel(128, 64, Rgb([17, i as u8, 205]))
            .save(raw(i))
            .unwrap();
        GrayImage::from_fn(128, 64, |x, _| Luma([limit(x)]))
            .save(custom.join(name(i)))
            .unwrap();
    }
    let source = match kind {
        Source::Photos => InputSource::Images {
            paths: frames.iter().map(|&i| raw(i)).collect(),
        },
        Source::Video => {
            let path = dir.path().join("fixture.mp4");
            fs::write(&path, b"offline").unwrap();
            InputSource::Video { path }
        }
        Source::Sensors(_) => {
            let [path, _] = Stitcher::review_test_recording(dir.path());
            InputSource::Video { path }
        }
    };
    let identity = source.identity().unwrap();
    let recipe = json!({"version":1,"automatic":true});
    let roles = if lens_limits {
        let combined = json!({"kind":"combined","recipe":recipe,
            "custom":{"kind":"external","source":{"kind":"imageFolder","path":custom}}});
        json!({"background":combined,"foreground":combined})
    } else if paired {
        json!({"background":{"kind":"ai","recipe":recipe},"foreground":{"kind":"ai","recipe":recipe}})
    } else {
        json!({"foreground":{"kind":"combined","recipe":recipe,
            "custom":{"kind":"external","source":{"kind":"imageFolder","path":custom}}}})
    };
    let projection = if paired {
        "equirectangular"
    } else {
        "perspective"
    };
    let item: MaterialInput = serde_json::from_value(json!({
        "id":"batch","identity":identity,"source":source,"masks":roles,"projection":projection,
    }))
    .unwrap();
    let source_hash = source_key(&item).unwrap();
    let input_type = if photo {
        ProjectInputType::Images
    } else {
        ProjectInputType::Video
    };
    let mut state = PipelineStateFile::created_for(Quality::Balanced, input_type);
    let mut inputs = InputCheckpoint::new(GenerationInputs::Materials { items: vec![item] });
    let token = CancellationToken::new();
    let recipe =
        Arc::new(serde_json::from_value::<crate::pipeline::ai_mask::Recipe>(recipe).unwrap());
    let mut set = PreparedMaskSet {
        binding: digest(b"binding"),
        ..Default::default()
    };
    let mut records = vec![];
    for &i in frames {
        let pending = if lens_limits {
            let role = ViewMask::Combined(
                recipe.clone(),
                i,
                CustomViewMask::External(custom.join(name(i))),
            );
            ViewMasks {
                background: Some(role.clone()),
                foreground: Some(role),
            }
        } else if paired {
            ViewMasks {
                background: Some(ViewMask::Ai(recipe.clone(), i)),
                foreground: Some(ViewMask::Ai(recipe.clone(), i)),
            }
        } else {
            ViewMasks {
                background: None,
                foreground: Some(ViewMask::Combined(
                    recipe.clone(),
                    i,
                    CustomViewMask::External(custom.join(name(i))),
                )),
            }
        };
        let mut roles = pending.clone();
        let lens = if paired {
            let renderer = insv_source::recording(source.path())
                .unwrap()
                .prepare(30, 30., 64)
                .unwrap();
            let white = || GrayImage::from_pixel(128, 64, Luma([255]));
            let front = GrayImage::from_fn(128, 64, |x, y| {
                Luma([if (53..76).contains(&x) && (22..43).contains(&y) {
                    0
                } else {
                    255
                }])
            });
            let back = GrayImage::from_fn(128, 64, |x, _| {
                Luma([if (10..118).contains(&x) { 255 } else { 0 }])
            });
            let mut background = [white(), back];
            let mut foreground = [front, white()];
            if lens_limits {
                for (bg, fg) in background.iter_mut().zip(&mut foreground) {
                    for (x, y, pixel) in bg.enumerate_pixels_mut() {
                        pixel[0] = pixel[0].min(limit(x));
                        if limit(x) < 128 {
                            fg[(x, y)] = Luma([0]);
                        }
                    }
                }
            }
            let selection = insv_rig::masks::Selection::test_pair(
                &paths,
                background,
                foreground,
                renderer.erp_to_rig(i as usize).unwrap()[2],
            );
            selection
                .preview(&paths, &mut roles, (128, 64), &token)
                .unwrap();
            Some(Box::new(selection.masks))
        } else {
            let cutoff = if i == 9 || i == 1 { 112 } else { 6 };
            let mask = GrayImage::from_fn(128, 64, |x, _| Luma([if x < cutoff { 0 } else { 255 }]));
            roles.foreground = Some(
                pending
                    .foreground
                    .as_ref()
                    .unwrap()
                    .with_generated(mask)
                    .unwrap(),
            );
            None
        };
        let mut view = masks::prepare_reviewable_view(
            &paths.work,
            &name(i),
            &raw(i),
            &roles,
            None,
            photo,
            &token,
            Path::new(""),
            &mut Default::default(),
            Some(Freeze {
                work: &paths.work,
                key: &source_hash,
                frame: i,
                roles: &pending,
                lens_native: paired.then_some((128, 64)),
            }),
        )
        .unwrap();
        view.lens_masks = lens;
        set.views.insert(name(i), view);
        records.push(
            json!({"preparedName":name(i),"sourceIndex":i,"sourceName":"fixture",
            "batchId":"batch","timestampSeconds":i as f64/30.,"pts":i}),
        );
    }
    let names = frames.iter().map(|&i| name(i)).collect::<Vec<_>>();
    let video = (!photo).then(|| {
        json!({"width":128,"height":64,"totalFrames":30,
        "duration":1.0,"fps":30.0,"codec":"hevc","rotation":0})
    });
    inputs
        .mask_bindings
        .insert("batch".into(), set.binding.clone());
    inputs.sources.push(
        serde_json::from_value(json!({
            "id":"batch","identity":identity,"originals":source.members().unwrap(),
            "projection":projection,"maskPreparation":set,"names":names,"video":video,
            "workingDimensions":[128,64],"panoramaRecords":records,"featureMaskNames":names,
        }))
        .unwrap(),
    );
    let run = Uuid::new_v4();
    let mut review = ReviewState::default();
    review.waiting = Some(Gate::Masks);
    let control = inputs.stage_control.get_or_insert_with(Default::default);
    control.waiting_run = Some(run);
    control.review = Some(Box::new(review));
    control.hash_prepared = true;
    inputs.prepared = true;
    if let Source::Sensors(pinhole) = kind {
        inputs.insv_rig = insv_rig::plan(&inputs.request, pinhole).unwrap();
        assert!(inputs.insv_rig.is_some());
        let runner = PipelineRunner::new(
            EnginePaths::from_root(dir.path().join("no-engines")),
            |_| {},
        );
        runner
            .rig_spool
            .begin(&paths, source.path(), 64, frames.len())
            .unwrap();
        let raw = [Rgb([210, 29, 3]), Rgb([2, 39, 209])].map(|p| RgbImage::from_pixel(64, 64, p));
        let sink = runner.rig_spool.sink(&paths, source.path(), 64).unwrap();
        for &i in frames {
            sink(i, raw.each_ref(), &token).unwrap();
        }
        drop(sink);
        Box::pin(runner.render_rig(&paths, &mut inputs))
            .await
            .unwrap();
    }
    state.stage = CompletedStep::Masks.stage();
    state.inputs = Some(inputs);
    record_collection_artifacts(&paths, &mut state, Some(run)).unwrap();
    let waiting = WaitingCheckpoint::from_state(&state, CompletedStep::Masks).unwrap();
    state
        .inputs
        .as_mut()
        .unwrap()
        .stage_control
        .as_mut()
        .unwrap()
        .waiting = Some(waiting);
    let metadata = ProjectMetadata {
        id: paths.id,
        app_id: crate::project::PROJECT_APP_ID.into(),
        project_path: paths.project.clone(),
        quality: state.preset,
        status: ProjectStatus::Interrupted,
        input_type: state.input_type,
        source_path: source.path().to_owned(),
        ..Default::default()
    };
    fs::write(&paths.metadata, serde_json::to_vec(&metadata).unwrap()).unwrap();
    write_state(&paths, &state);
    Fixture { dir, paths, run }
}

#[tokio::test]
async fn pages_rank_actual_masks_and_crop_lossless_hidden_rgb_by_original_frame() {
    let f = fixture(Source::Video).await;
    let bytes = fs::read(&f.paths.state).unwrap();
    let (_, page) = f.page(json!({"limit":1})).await;
    let view = &page["views"][0];
    assert_eq!(page["total"], 3);
    assert_eq!(page["nextOffset"], 1);
    assert_eq!(view["frame"], 9);
    assert_eq!(view["previousFrame"], 3);
    assert_eq!(view["nextFrame"], 17);
    assert_eq!(view["excludedRatio"], 0.875);
    assert!(view["anomalies"]
        .as_array()
        .unwrap()
        .contains(&json!("nearTotalExclusion")));
    let (_, next) = f.page(json!({"offset":1,"limit":2})).await;
    assert_eq!(next["identity"], page["identity"]);
    assert!(next["nextOffset"].is_null());
    assert_eq!(next["views"][0]["view"], view["previous"]);
    assert_eq!(next["views"][1]["view"], view["next"]);
    let (out, crop) = f
        .page(json!({"view":view["view"],"crop":{"x":109,"y":23,"width":8,"height":4}}))
        .await;
    assert_eq!(crop["identity"], page["identity"]);
    let get = |i: usize| {
        image::open(out.path().join(crop["images"][i]["file"].as_str().unwrap()))
            .unwrap()
            .into_rgb8()
    };
    let original = get(0);
    let overlay = get(1);
    assert_eq!(original.dimensions(), (8, 4));
    assert_eq!(original[(0, 0)].0, [17, 9, 205]);
    assert!(overlay[(0, 0)][0] > original[(0, 0)][0]);
    assert_eq!(overlay[(3, 0)], original[(3, 0)]);
    assert_eq!(identity(&f.paths.project).await.unwrap(), page["identity"]);
    assert_eq!(fs::read(&f.paths.state).unwrap(), bytes);
    for options in [
        json!({"limit":0}),
        json!({"limit":33}),
        json!({"offset":4}),
        json!({"crop":{"x":0,"y":0,"width":2,"height":2}}),
        json!({"view":view["view"],"crop":{"x":4294967295u32,"y":0,"width":2,"height":2}}),
        json!({"view":"../state.json"}),
        json!({"file":"/elsewhere"}),
    ] {
        let output = tempfile::tempdir().unwrap();
        assert!(evidence(
            &f.paths.project,
            output.path(),
            options,
            CancellationToken::new()
        )
        .await
        .is_err());
        assert!(fs::read_dir(output.path()).unwrap().next().is_none());
    }
}

#[tokio::test]
async fn delegated_photo_edit_rebinds_derivatives_and_histories_and_rejects_stale_write() {
    let f = fixture(Source::Photos).await;
    let token = CancellationToken::new();
    let before = fs::read(&f.paths.state).unwrap();
    let (_, page) = f.page(json!({})).await;
    let view = page["views"][0]["view"].as_str().unwrap();
    let expected = page["identity"].as_str().unwrap();
    let paint = drawing(view, "restore", 4, 32, 4);
    let result = correct(&f.paths.project, expected, paint.clone(), token.clone())
        .await
        .unwrap();
    assert_ne!(result["identity"], expected);
    assert_eq!(result["previousIdentity"], expected);
    assert_eq!(
        result["identity"],
        identity(&f.paths.project).await.unwrap()
    );
    let (active, saved) = f.active();
    assert_ne!(active.frames, f.paths.frames);
    assert_eq!(
        fs::read(active.frames.parent().unwrap().join("before.json")).unwrap(),
        before
    );
    let name1 = name(1);
    let mask = format!("{name1}.png");
    let old = image::open(f.paths.foreground_masks().join(&mask))
        .unwrap()
        .into_luma8();
    let new = image::open(active.foreground_masks().join(&mask))
        .unwrap()
        .into_luma8();
    assert_eq!(old[(4, 32)][0], 0);
    assert_eq!(new[(3, 32)][0], 0);
    assert_eq!(new[(4, 32)][0], 255);
    assert_eq!(new[(9, 32)][0], 0);
    assert_eq!(
        image::open(active.masks.join(&mask)).unwrap().into_luma8(),
        new
    );
    let sfm = image::open(active.colmap_frames.join(&name1))
        .unwrap()
        .into_rgb8();
    assert_eq!(sfm[(3, 32)].0, [0; 3]);
    assert_eq!(sfm[(4, 32)].0, [17, 1, 205]);
    assert_eq!(
        fs::read(active.frames.join(&name1)).unwrap(),
        fs::read(f.paths.frames.join(&name1)).unwrap()
    );
    let original: PipelineStateFile = serde_json::from_slice(&before).unwrap();
    for index in [0, 2] {
        assert_eq!(
            prepared(&saved.inputs.as_ref().unwrap().sources[0], &name(index)).unwrap(),
            prepared(&original.inputs.as_ref().unwrap().sources[0], &name(index)).unwrap()
        );
    }
    assert_eq!(
        saved.inputs.as_ref().unwrap().mask_bindings,
        original.inputs.as_ref().unwrap().mask_bindings
    );
    let current = fs::read(&f.paths.state).unwrap();
    assert!(
        matches!(correct(&f.paths.project,expected,paint.clone(),token.clone()).await,
        Err(SplatError::Process(code)) if code=="STALE_EVIDENCE")
    );
    let updated = result["identity"].as_str().unwrap();
    assert!(correct(&f.paths.project, updated, paint, token.clone())
        .await
        .is_err());
    assert_eq!(fs::read(&f.paths.state).unwrap(), current);
    let second = correct(
        &f.paths.project,
        updated,
        drawing(view, "exclude", 4, 32, 2),
        token,
    )
    .await
    .unwrap();
    assert_ne!(second["generation"], result["generation"]);
    let (latest, _) = f.active();
    assert_eq!(
        fs::read(latest.frames.parent().unwrap().join("before.json")).unwrap(),
        current
    );
    assert_eq!(
        image::open(active.foreground_masks().join(&mask))
            .unwrap()
            .into_luma8(),
        new
    );
    assert_eq!(
        image::open(latest.foreground_masks().join(&mask))
            .unwrap()
            .into_luma8()[(4, 32)][0],
        0
    );
}

#[tokio::test]
async fn cancel_after_validation_and_tamper_outside_page_keep_original_state() {
    let f = fixture(Source::Video).await;
    let cancel = CancellationToken::new();
    let before = fs::read(&f.paths.state).unwrap();
    let review = Review::open(&f.paths.project, &cancel).await.unwrap();
    let patch = drawing(&review.index.views[0].id, "restore", 43, 20, 4);
    let expected = review.index.identity.clone();
    let mut revision = review
        .revise(Patch::parse(patch.clone()).unwrap(), &cancel)
        .unwrap();
    revision.seal(&cancel).await.unwrap();
    cancel.cancel();
    assert!(matches!(
        revision.commit(&cancel),
        Err(SplatError::Cancelled)
    ));
    assert_eq!(fs::read(&f.paths.state).unwrap(), before);
    assert_eq!(
        fs::read_dir(f.paths.work.join("mask-revisions-v1"))
            .unwrap()
            .count(),
        0
    );
    let other = f.paths.foreground_masks().join(format!("{}.png", name(17)));
    let mut bytes = fs::read(&other).unwrap();
    let n = bytes.len();
    bytes[n - 1] ^= 1;
    fs::write(other, bytes).unwrap();
    assert!(identity(&f.paths.project).await.is_err());
    assert!(
        correct(&f.paths.project, &expected, patch, CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(fs::read(&f.paths.state).unwrap(), before);
}

#[tokio::test]
async fn dual_lens_brush_tracks_the_selected_eye_in_every_pinhole_and_fisheye_generation() {
    for pinhole in [true, false] {
        let f = fixture(Source::Sensors(pinhole)).await;
        let cancel = CancellationToken::new();
        let (out, page) = f.page(json!({})).await;
        let rows = page["views"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        let find = |eye: &str, role: &str| {
            rows.iter()
                .find(|v| v["lens"] == eye && v["role"] == role)
                .unwrap()
        };
        let back = find("back", "background");
        let front = find("front", "background");
        assert_eq!(back["frame"], 9);
        assert_eq!(back["paired"], front["view"]);
        assert_eq!(front["paired"], back["view"]);
        assert_eq!(front["excludedRatio"], 0.);
        assert!(back["observedPixels"].as_u64().unwrap() < 128 * 64);
        for (v, color) in [(back, [2, 39, 209]), (front, [210, 29, 3])] {
            let image = image::open(out.path().join(v["original"].as_str().unwrap()))
                .unwrap()
                .into_rgb8();
            assert_eq!(image[(64, 32)].0, color);
            let overlay = image::open(out.path().join(v["overlay"].as_str().unwrap()))
                .unwrap()
                .into_rgb8();
            assert_eq!(image[(0, 32)], overlay[(0, 32)]);
        }
        let before = f.state();
        let old = before.inputs.as_ref().unwrap();
        let old_root = insv_rig::root(&f.paths, old.insv_rig.as_ref().unwrap()).unwrap();
        let key = back["view"].as_str().unwrap();
        let expected = page["identity"].as_str().unwrap();
        assert!(correct(
            &f.paths.project,
            expected,
            drawing(key, "restore", 0, 32, 2),
            cancel.clone()
        )
        .await
        .is_err());
        let summary = correct(
            &f.paths.project,
            expected,
            drawing(key, "restore", 64, 32, 6),
            cancel.clone(),
        )
        .await
        .unwrap();
        let (_, updated) = f.active();
        let new = updated.inputs.as_ref().unwrap();
        let new_root = insv_rig::root(&f.paths, new.insv_rig.as_ref().unwrap()).unwrap();
        assert_ne!(old_root, new_root);
        let parent = name(9);
        let old_lenses = prepared(&old.sources[0], &parent)
            .unwrap()
            .lens_masks
            .as_ref()
            .unwrap();
        let new_lenses = prepared(&new.sources[0], &parent)
            .unwrap()
            .lens_masks
            .as_ref()
            .unwrap();
        assert_eq!(old_lenses.foreground, new_lenses.foreground);
        assert_eq!(
            old_lenses.background.as_ref().unwrap()[0],
            new_lenses.background.as_ref().unwrap()[0]
        );
        assert_ne!(
            old_lenses.background.as_ref().unwrap()[1],
            new_lenses.background.as_ref().unwrap()[1]
        );
        let manifest = |p: &Path| {
            serde_json::from_slice::<Value>(&fs::read(p.join("manifest.json")).unwrap()).unwrap()
        };
        let first = manifest(&old_root);
        let second = manifest(&new_root);
        for (file, hash) in first["files"].as_object().unwrap() {
            if file.contains("/front/")
                || file.starts_with("valid/")
                || file.starts_with("review_optical/")
            {
                assert_eq!(&second["files"][file], hash, "{file}");
            }
        }
        let train = format!("train/erp/back/0/{parent}");
        assert_ne!(first["files"][&train], second["files"][&train]);
        let training = image::open(new_root.join(&train)).unwrap().into_rgba8();
        assert_eq!(
            training[(training.width() / 2, training.height() / 2)].0,
            [2, 39, 209, 255]
        );
        let rgb = image::open(new_root.join(format!("images/back/{parent}")))
            .unwrap()
            .into_rgba8();
        assert_eq!(rgb[(64, 32)].0, [2, 39, 209, 255]);
        assert_eq!(rgb[(0, 32)][3], 0);
        insv_rig::verify_mask_handoff(&f.paths, new, &cancel).unwrap();
        assert_eq!(
            identity(&f.paths.project).await.unwrap(),
            summary["identity"]
        );
        let fg = find("front", "foreground");
        let result = correct(
            &f.paths.project,
            summary["identity"].as_str().unwrap(),
            drawing(fg["view"].as_str().unwrap(), "restore", 64, 32, 5),
            cancel.clone(),
        )
        .await
        .unwrap();
        let (_, third) = f.active();
        let third = third.inputs.as_ref().unwrap();
        let root = insv_rig::root(&f.paths, third.insv_rig.as_ref().unwrap()).unwrap();
        let fresh = manifest(&root);
        let valid = format!("valid/erp/front/0/{parent}");
        assert_ne!(fresh["files"][&valid], second["files"][&valid]);
        assert_eq!(fresh["files"][&train], second["files"][&train]);
        assert_eq!(
            identity(&f.paths.project).await.unwrap(),
            result["identity"]
        );
        let saved = fs::read(&f.paths.state).unwrap();
        // A different, unedited training view is part of the same proof.
        fs::write(root.join(train), b"unexpected").unwrap();
        assert!(identity(&f.paths.project).await.is_err());
        assert_eq!(fs::read(&f.paths.state).unwrap(), saved);
    }
}

#[tokio::test]
async fn supplemental_gate_sees_the_original_timeline_but_only_new_masks_are_editable() {
    use crate::{
        pipeline::stage_control::review, planner::BridgeBackfillStatus, video::PlannedFrame,
    };
    let f = fixture(Source::Video).await;
    let mut state = f.state();
    let inputs = state.inputs.as_mut().unwrap();
    inputs.bridge_used = true;
    inputs.sources[0].bridge_frames = vec![PlannedFrame {
        source_frame_index: 9,
        timestamp_seconds: Some(0.3),
    }];
    let mut extra = inputs.clone();
    let generation = Uuid::new_v4();
    extra.stage_control.as_mut().unwrap().mask_generation = Some(generation);
    let root = review::mask_root(&f.paths, generation);
    let source = &mut inputs.sources[0];
    let added = name(9);
    for folder in ["frames", "colmap_frames", "masks", "foreground_masks"] {
        let dir = root.join(folder);
        fs::create_dir_all(&dir).unwrap();
        for file in fs::read_dir(f.paths.work.join(folder)).unwrap() {
            let file = file.unwrap();
            let target = dir.join(file.file_name());
            if file.file_name().to_string_lossy().starts_with(&added) {
                fs::rename(file.path(), target).unwrap();
            } else {
                fs::copy(file.path(), target).unwrap();
            }
        }
    }
    source.names.retain(|n| n != &added);
    source.panorama_records.retain(|r| r.source_index != 9);
    source.feature_mask_names.as_mut().unwrap().remove(&added);
    source
        .mask_preparation
        .as_mut()
        .unwrap()
        .views
        .remove(&added);
    state.bridge_backfill.status = BridgeBackfillStatus::Running;
    record_collection_artifacts(&f.paths, &mut state, Some(f.run)).unwrap();
    // The source reconstruction remains the authority. Its identity is
    // all the supplemental envelope consumes; no COLMAP invocation here.
    state.reconstruction_complete = true;
    let seed = state.artifact_manifests.entries["prepared"].clone();
    state
        .artifact_manifests
        .entries
        .insert("reconstruction".into(), seed);
    let checkpoint = WaitingCheckpoint::from_state(&state, CompletedStep::Masks).unwrap();
    state
        .inputs
        .as_mut()
        .unwrap()
        .stage_control
        .as_mut()
        .unwrap()
        .waiting = Some(checkpoint);
    let token = CancellationToken::new();
    review::seal_supplemental(&f.paths, &mut state, &extra, Some(f.run), &token)
        .await
        .unwrap();
    write_state(&f.paths, &state);
    let (_, page) = f.page(json!({})).await;
    assert_eq!(page["supplemental"], true);
    assert_eq!(page["total"], 3);
    assert_eq!(page["editable"], 1);
    let new = &page["views"][0];
    assert_eq!(new["frame"], 9);
    assert_eq!(new["previousFrame"], 3);
    assert_eq!(new["nextFrame"], 17);
    assert_eq!(new["editable"], true);
    let expected = page["identity"].as_str().unwrap();
    assert!(correct(
        &f.paths.project,
        expected,
        drawing(new["previous"].as_str().unwrap(), "exclude", 64, 32, 3),
        token.clone()
    )
    .await
    .is_err());
    let change = correct(
        &f.paths.project,
        expected,
        drawing(new["view"].as_str().unwrap(), "restore", 64, 32, 3),
        token,
    )
    .await
    .unwrap();
    assert_eq!(
        change["identity"],
        identity(&f.paths.project).await.unwrap()
    );
    let current = f.state();
    assert_eq!(current.artifact_manifests, state.artifact_manifests);
    assert!(current.reconstruction_complete);
    assert_eq!(current.inputs.as_ref().unwrap().sources[0].names.len(), 2);
    assert!(!f.paths.frames.join(&added).exists());
    let (active, snapshot) = f.active();
    assert_ne!(active.frames, root.join("frames"));
    assert_eq!(snapshot.inputs.as_ref().unwrap().sources[0].names.len(), 3);
    assert_eq!(stage_control::review_waiting(&current), Some("masks"));
}
