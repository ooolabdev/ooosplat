use super::*;
use crate::{
    engines::EnginePaths,
    pipeline::{
        artifacts,
        runner::PipelineRunner,
        stage_control::review,
        work_order::{next_action, GenerationAction},
    },
    project::ProjectManager,
};

fn approve(state: &mut PipelineStateFile) {
    let approval = stage_control::StageControl {
        agent_review: true,
        approved_review: Some("masks".into()),
        ..Default::default()
    };
    review::consume_waiting(state, &approval).unwrap();
    assert!(!review::needs_masks(state).unwrap());
}

async fn fallback(f: &mut Fixture) {
    let (paths, mut state) = f.active();
    approve(&mut state);
    let old = state.artifact_manifests.entries["prepared"].clone();
    state.features_complete = true;
    state.matching_complete = true;
    let mut inputs = state.inputs.clone().unwrap();
    inputs.sources[0].camera_ids = vec![1, 2];
    fs::write(paths.colmap.join("database.db"), b"failed rig").unwrap();
    let first = Arc::new(std::sync::OnceLock::new());
    let saved = first.clone();
    let manager = ProjectManager::with_root(f.dir.path().into()).with_checkpoint_observer(
        Arc::new(move |state| {
            saved.get_or_init(|| {
                assert_eq!(
                    state.database_recovery_pending.as_deref(),
                    Some("recording_rig_no_model")
                );
                assert!(state.inputs.as_ref().unwrap().insv_rig.is_none());
                state.artifact_manifests.entries["prepared"].clone()
            });
        }),
    );
    f.run = Uuid::new_v4();
    let runner = PipelineRunner::new(EnginePaths::from_root("no-engines"), |_| {})
        .with_agent_review(true, Some("masks".into()))
        .with_execution_run_id(Some(f.run));
    Box::pin(runner.fallback_recording(&manager, &paths, &mut state, &mut inputs))
        .await
        .unwrap();
    assert!(!paths.colmap.join("database.db").exists());
    assert!(inputs.insv_rig.is_none());
    assert!(inputs.sources[0].camera_ids.is_empty());
    assert!(review::needs_masks(&state).unwrap());
    let manifest = &state.artifact_manifests.entries["prepared"];
    assert_eq!(first.get(), Some(manifest));
    assert_ne!(manifest.artifact_identity, old.artifact_identity);
    assert_eq!(manifest.files, old.files);
    let action = next_action(&state, Default::default());
    assert_eq!(action, GenerationAction::ExtractFeatures);
    let mut metadata = serde_json::from_slice(&fs::read(&paths.metadata).unwrap()).unwrap();
    let stop = Box::pin(runner.stage_boundary(
        &manager,
        &paths,
        &mut metadata,
        &mut state,
        action.previous_checkpoint().unwrap(),
    ))
    .await;
    assert!(matches!(stop, Err(SplatError::StageStopped(step)) if step == "masks"));
    assert_eq!(stage_control::review_waiting(&f.state()), Some("masks"));
}

#[tokio::test]
async fn panorama_fallback_reopens_corrected_composite_with_frozen_custom_limits() {
    let mut f = build_fixture(Source::Sensors(true), true).await;
    let token = CancellationToken::new();
    let (_, eyes) = f.page(json!({})).await;
    let front = eyes["views"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["lens"] == "front" && v["role"] == "foreground")
        .unwrap();
    let edit = correct(
        &f.paths.project,
        eyes["identity"].as_str().unwrap(),
        drawing(front["view"].as_str().unwrap(), "restore", 64, 32, 4),
        token.clone(),
    )
    .await
    .unwrap();
    let (paths, paired) = f.active();
    let file = name(9);
    let edited = prepared(&paired.inputs.as_ref().unwrap().sources[0], &file).unwrap();
    let expected = prepared_pixels(&paths, &file, edited, &token).unwrap();
    assert_ne!(paths.frames, f.paths.frames);
    assert_ne!(
        fs::read(paths.foreground_masks().join(format!("{file}.png"))).unwrap(),
        fs::read(f.paths.foreground_masks().join(format!("{file}.png"))).unwrap()
    );
    // The source custom file is no longer needed for review or restoration.
    fs::remove_file(f.dir.path().join("custom").join(&file)).unwrap();
    fallback(&mut f).await;
    let (active, state) = f.active();
    assert_eq!(active.frames, paths.frames);
    let view = prepared(&state.inputs.as_ref().unwrap().sources[0], &file).unwrap();
    assert!(view.lens_masks.is_none());
    assert_eq!(view.review, edited.review);
    let (out, page) = f.page(json!({})).await;
    assert_ne!(page["identity"], edit["identity"]);
    assert_eq!(page["total"], 2);
    let rows = page["views"].as_array().unwrap();
    let role = |name: &str| rows.iter().find(|v| v["role"] == name).unwrap();
    let bg = role("background");
    let fg = role("foreground");
    for row in rows {
        assert_eq!(row["lens"], "single");
        assert_eq!(row["frame"], 9);
        assert!(row["paired"].is_null());
        assert_eq!(row["observedPixels"], 128 * 64);
        assert_eq!(
            image::open(out.path().join(row["original"].as_str().unwrap()))
                .unwrap()
                .into_rgb8(),
            expected.training.to_rgb8()
        );
    }
    assert_eq!(
        bg["excludedPixels"],
        expected
            .training
            .to_rgba8()
            .pixels()
            .filter(|p| p[3] < 128)
            .count()
    );
    assert_eq!(
        fg["excludedPixels"],
        expected
            .foreground
            .unwrap()
            .pixels()
            .filter(|p| p[0] == 0)
            .count()
    );
    let restore = drawing(bg["view"].as_str().unwrap(), "restore", 5, 32, 5);
    assert!(
        matches!(correct(&f.paths.project, edit["identity"].as_str().unwrap(),
        restore.clone(), token.clone()).await, Err(SplatError::Process(code)) if code == "STALE_EVIDENCE")
    );
    let restored = correct(
        &f.paths.project,
        page["identity"].as_str().unwrap(),
        restore,
        token.clone(),
    )
    .await
    .unwrap();
    correct(
        &f.paths.project,
        restored["identity"].as_str().unwrap(),
        drawing(fg["view"].as_str().unwrap(), "restore", 61, 24, 5),
        token,
    )
    .await
    .unwrap();
    let (active, mut state) = f.active();
    let alpha = image::open(active.frames.join(&file)).unwrap().into_rgba8();
    assert_eq!([3, 5, 8].map(|x| alpha[(x, 32)][3]), [0, 96, 255]);
    let keep = image::open(active.foreground_masks().join(format!("{file}.png")))
        .unwrap()
        .into_luma8();
    assert_eq!([59, 61, 65].map(|x| keep[(x, 24)][0]), [255, 0, 255]);
    artifacts::normalize_collection(&active, &mut state, Some(f.run))
        .await
        .unwrap();
    assert!(review::needs_masks(&state).unwrap());
    approve(&mut state);
}

#[tokio::test]
async fn panorama_fallback_bridge_reviews_single_views_and_only_edits_additions() {
    use crate::{planner::BridgeBackfillStatus, video::PlannedFrame};

    let mut f = fixture(Source::Sensors(false)).await;
    fallback(&mut f).await;
    let (paths, mut state) = f.active();
    approve(&mut state);
    let inputs = state.inputs.as_mut().unwrap();
    let initial = name(9);
    let added = name(15);
    let old = prepared(&inputs.sources[0], &initial).unwrap().clone();
    assert!(old.lens_masks.is_none());
    inputs.bridge_used = true;
    inputs.sources[0].bridge_frames.push(PlannedFrame {
        source_frame_index: 15,
        timestamp_seconds: Some(0.5),
    });
    let mut extra = inputs.clone();
    let generation = Uuid::new_v4();
    extra.stage_control.as_mut().unwrap().mask_generation = Some(generation);
    let root = review::mask_root(&paths, generation);
    for from in [
        &paths.frames,
        &paths.colmap_frames,
        &paths.masks,
        &paths.foreground_masks(),
    ] {
        let to = root.join(from.file_name().unwrap());
        fs::create_dir_all(&to).unwrap();
        for file in fs::read_dir(from).unwrap() {
            let file = file.unwrap();
            fs::copy(file.path(), to.join(file.file_name())).unwrap();
        }
    }
    let GenerationInputs::Materials { items } = &inputs.request else {
        unreachable!()
    };
    let key = source_key(&items[0]).unwrap();
    let recipe: Arc<crate::pipeline::ai_mask::Recipe> =
        Arc::new(serde_json::from_value(json!({"version":1,"automatic":true})).unwrap());
    let pending = ViewMasks {
        background: Some(ViewMask::Ai(recipe.clone(), 15)),
        foreground: Some(ViewMask::Ai(recipe, 15)),
    };
    let token = CancellationToken::new();
    // No lens selections requested by Bridge. Use its ordinary single-image
    // combiner with known AI pixels instead of starting inference.
    let added_view = masks::prepare_reviewable_view(
        &root,
        &added,
        &f.dir.path().join("raw-9.png"),
        &ViewMasks {
            background: Some(ViewMask::Generated(GrayImage::from_pixel(
                128,
                64,
                Luma([255]),
            ))),
            foreground: Some(ViewMask::Generated(GrayImage::from_fn(128, 64, |x, _| {
                Luma([if x < 10 { 0 } else { 255 }])
            }))),
        },
        None,
        false,
        &token,
        Path::new(""),
        &mut Default::default(),
        Some(Freeze {
            work: &paths.work,
            key: &key,
            frame: 15,
            roles: &pending,
            lens_native: None,
        }),
    )
    .unwrap();
    let s = &mut extra.sources[0];
    s.names.push(added.clone());
    s.feature_mask_names.as_mut().unwrap().insert(added.clone());
    s.mask_preparation
        .as_mut()
        .unwrap()
        .views
        .insert(added.clone(), added_view);
    let mut record = s.panorama_records[0].clone();
    record.prepared_name = added;
    record.timestamp_seconds = Some(0.5);
    record.pts = Some(15);
    record.source_index = 15;
    s.panorama_records.push(record);
    state.bridge_backfill.status = BridgeBackfillStatus::Running;
    state.reconstruction_complete = true;
    let seed = state.artifact_manifests.entries["prepared"].clone();
    state
        .artifact_manifests
        .entries
        .insert("reconstruction".into(), seed);
    review::seal_supplemental(&paths, &mut state, &extra, Some(f.run), &token)
        .await
        .unwrap();
    assert!(review::needs_masks(&state).unwrap());
    let runner = PipelineRunner::new(EnginePaths::from_root("no-engines"), |_| {})
        .with_agent_review(true, Some("masks".into()))
        .with_execution_run_id(Some(f.run));
    let manager = ProjectManager::with_root(f.dir.path().into());
    let mut metadata = serde_json::from_slice(&fs::read(&paths.metadata).unwrap()).unwrap();
    let stop = Box::pin(runner.stage_boundary(
        &manager,
        &paths,
        &mut metadata,
        &mut state,
        CompletedStep::Masks,
    ))
    .await;
    assert!(matches!(stop, Err(SplatError::StageStopped(step)) if step == "masks"));
    let (_, page) = f.page(json!({})).await;
    assert_eq!(page["total"], 4);
    assert_eq!(page["editable"], 2);
    let views = page["views"].as_array().unwrap();
    for view in views {
        assert_eq!(view["lens"], "single");
        assert_eq!(view["editable"], view["frame"] == 15);
    }
    let fg = views
        .iter()
        .find(|v| v["frame"] == 15 && v["role"] == "foreground")
        .unwrap();
    let id = page["identity"].as_str().unwrap();
    assert!(correct(
        &paths.project,
        id,
        drawing(fg["previous"].as_str().unwrap(), "exclude", 32, 32, 2),
        token.clone()
    )
    .await
    .is_err());
    correct(
        &paths.project,
        id,
        drawing(fg["view"].as_str().unwrap(), "restore", 5, 32, 2),
        token.clone(),
    )
    .await
    .unwrap();
    let mut state = f.state();
    approve(&mut state);
    let verified = review::verify_supplemental(&paths, &state, &token)
        .await
        .unwrap();
    assert!(verified.insv_rig.is_none());
    assert_eq!(prepared(&verified.sources[0], &initial).unwrap(), &old);
    assert!(prepared(&verified.sources[0], &name(15))
        .unwrap()
        .lens_masks
        .is_none());
}

#[tokio::test]
async fn panorama_fallback_rejects_changed_preparation_or_limit_before_archiving() {
    let f = build_fixture(Source::Sensors(false), true).await;
    let (paths, mut state) = f.active();
    approve(&mut state);
    let mut inputs = state.inputs.clone().unwrap();
    let manager = ProjectManager::with_root(f.dir.path().into());
    let runner = PipelineRunner::new(EnginePaths::from_root("no-engines"), |_| {})
        .with_agent_review(true, Some("masks".into()));
    let database = paths.colmap.join("database.db");
    fs::write(&database, b"rig").unwrap();
    let before = fs::read(&paths.state).unwrap();
    let hash = prepared(&inputs.sources[0], &name(9))
        .unwrap()
        .review
        .as_ref()
        .unwrap()
        .plane(Role::Background)
        .unwrap()
        .limit
        .as_deref()
        .unwrap();
    let limit = paths
        .work
        .join("mask-review-limits-v1")
        .join(format!("{hash}.png"));
    let original = fs::read(&limit).unwrap();
    for file in [&limit, &paths.frames.join(name(9))] {
        fs::write(file, b"changed").unwrap();
        assert!(
            Box::pin(runner.fallback_recording(&manager, &paths, &mut state, &mut inputs))
                .await
                .is_err()
        );
        assert!(inputs.insv_rig.is_some());
        assert!(state.inputs.as_ref().unwrap().insv_rig.is_some());
        assert_eq!(fs::read(&database).unwrap(), b"rig");
        assert_eq!(fs::read(&paths.state).unwrap(), before);
        fs::write(&limit, &original).unwrap();
    }
}
