//! Delegated reviews use temporary project artifacts and no engine process.
use super::*;
use crate::pipeline::{
    geometry_supervision as geo,
    material_masks::{PreparedMaskSet, PreparedMaskView},
    publication::{PublicationIdentity, TRANSACTION_FILE_NAME},
    reshoot::PanoramaFrameRecord,
    stage_control::review as gate,
};
use crate::video::panorama::fingerprint;
use serde_json::json;

fn delegated(step: CompletedStep) -> Fixture {
    let mut f = fixture(step);
    f.state
        .inputs
        .as_mut()
        .unwrap()
        .stage_control
        .get_or_insert_with(Default::default)
        .review = Some(Default::default());
    f
}

fn controller(approved: Option<&str>) -> PipelineRunner {
    runner(None, CancellationToken::new()).with_agent_review(true, approved.map(str::to_owned))
}

async fn execute(f: &mut Fixture, runner: PipelineRunner) -> Result<PipelineResult> {
    Box::pin(runner.execute_work_order(
        f.manager.clone(),
        f.paths.clone(),
        &mut f.metadata,
        f.state.clone(),
        None,
    ))
    .await
}

async fn boundary(f: &mut Fixture, runner: PipelineRunner, step: CompletedStep) -> Result<()> {
    Box::pin(runner.stage_boundary(&f.manager, &f.paths, &mut f.metadata, &mut f.state, step)).await
}

fn masks(paths: &ProjectPaths, inputs: &mut InputCheckpoint) {
    let GenerationInputs::Materials { items } = &mut inputs.request else {
        unreachable!()
    };
    items[0].masks = Some(Box::new(
        serde_json::from_value(json!({
            "foreground":{"kind":"ai","recipe":{"version":1,"automatic":true}}
        }))
        .unwrap(),
    ));
    let s = &mut inputs.sources[0];
    let mut receipt = PreparedMaskSet {
        binding: "test-mask-binding".into(),
        ..Default::default()
    };
    for name in &s.names {
        let view: PreparedMaskView = serde_json::from_value(json!({
            "dimensions":[64,48],"usablePixels":3072,"backgroundAlpha":false,"backgroundTransparent":false,
            "frameSha256":fingerprint(&paths.frames.join(name)).unwrap(),
            "sfmSha256":fingerprint(&paths.colmap_frames.join(name)).unwrap(),
        })).unwrap();
        receipt.views.insert(name.clone(), view);
    }
    inputs
        .mask_bindings
        .insert(s.id.clone(), receipt.binding.clone());
    s.mask_preparation = Some(Box::new(receipt));
}

#[tokio::test]
async fn ordinary_handoff_precedes_an_ai_gate_and_the_gate_is_consumed_once() {
    let mut f = delegated(CompletedStep::Masks);
    boundary(&mut f, controller(None), CompletedStep::Masks)
        .await
        .unwrap();
    assert!(!f.paths.state.exists());
    masks(&f.paths, f.state.inputs.as_mut().unwrap());
    artifacts::record_collection_artifacts(&f.paths, &mut f.state, None).unwrap();
    let handoff = CancellationToken::new();
    handoff.cancel();
    assert!(
        matches!(boundary(&mut f, runner(None, handoff).with_agent_review(true, None),
        CompletedStep::Masks).await, Err(SplatError::StageStopped(s)) if s == "masks")
    );
    assert_eq!(stage_control::review_waiting(&f.state), None);
    assert!(gate::check_invocation(&f.state, &controller(Some("masks")).stage_control).is_err());
    gate::consume_waiting(&mut f.state, &controller(None).stage_control).unwrap();
    let run = Uuid::new_v4();
    assert!(
        matches!(boundary(&mut f, controller(None).with_execution_run_id(Some(run)),
        CompletedStep::Masks).await, Err(SplatError::StageStopped(s)) if s == "masks")
    );
    let mut saved = f.manager.read_state(&f.paths.state).await.unwrap();
    assert_eq!(stage_control::review_waiting(&saved), Some("masks"));
    assert_eq!(
        stage_control::recovered_waiting(&saved, run),
        Some((PipelineStage::ExtractingFrames, "masks"))
    );
    assert!(gate::check_invocation(&saved, &controller(None).stage_control).is_err());
    gate::check_invocation(&saved, &controller(Some("masks")).stage_control).unwrap();
    assert!(gate::consume_waiting(&mut saved, &controller(None).stage_control).is_err());
    gate::consume_waiting(&mut saved, &controller(Some("masks")).stage_control).unwrap();
    assert!(!gate::needs_masks(&saved).unwrap());
    assert!(gate::check_invocation(&saved, &controller(Some("masks")).stage_control).is_err());
    assert!(!f.paths.colmap.join("database.db").exists());
}

#[tokio::test]
async fn a_damaged_mask_revision_never_falls_back_to_the_original_generation() {
    let mut f = delegated(CompletedStep::Masks);
    let run = Uuid::new_v4();
    masks(&f.paths, f.state.inputs.as_mut().unwrap());
    artifacts::record_collection_artifacts(&f.paths, &mut f.state, Some(run)).unwrap();
    assert!(
        matches!(boundary(&mut f, controller(None).with_execution_run_id(Some(run)),
        CompletedStep::Masks).await, Err(SplatError::StageStopped(name)) if name == "masks")
    );
    let mut paths = f.paths.clone();
    let mut snapshot = stage_control::review_mask_snapshot(&mut paths, &f.state).unwrap();
    let id = Uuid::new_v4();
    snapshot
        .inputs
        .as_mut()
        .unwrap()
        .stage_control
        .as_deref_mut()
        .unwrap()
        .mask_generation = Some(id);
    gate::bind_mask_paths(&mut paths, &snapshot).unwrap();
    assert_eq!(
        paths.foreground_masks(),
        gate::mask_root(&f.paths, id).join("foreground_masks")
    );
    fs::create_dir_all(&paths.masks).unwrap();
    for (from, to) in [
        (&f.paths.frames, &paths.frames),
        (&f.paths.colmap_frames, &paths.colmap_frames),
    ] {
        fs::create_dir_all(to).unwrap();
        for name in &snapshot.inputs.as_ref().unwrap().sources[0].names {
            fs::copy(from.join(name), to.join(name)).unwrap();
        }
    }
    artifacts::record_collection_artifacts(&paths, &mut snapshot, Some(run)).unwrap();
    let new_receipt = WaitingCheckpoint::from_state(&snapshot, CompletedStep::Masks).unwrap();
    snapshot
        .inputs
        .as_mut()
        .unwrap()
        .stage_control
        .as_deref_mut()
        .unwrap()
        .waiting = Some(new_receipt);
    stage_control::store_review_masks(&mut f.state, snapshot).unwrap();
    artifacts::normalize_collection(&paths, &mut f.state, None)
        .await
        .unwrap();
    assert_eq!(
        stage_control::recovered_waiting(&f.state, run),
        Some((PipelineStage::ExtractingFrames, "masks"))
    );
    gate::consume_waiting(&mut f.state, &controller(Some("masks")).stage_control).unwrap();
    let before = serde_json::to_value(&f.state).unwrap();
    fs::remove_file(paths.frames.join("normal.png")).unwrap();
    assert!(
        matches!(artifacts::normalize_collection(&paths, &mut f.state, None).await,
        Err(SplatError::Process(code)) if code == "ARTIFACT_INVALID")
    );
    assert_eq!(serde_json::to_value(&f.state).unwrap(), before);
    assert!(f.paths.frames.join("normal.png").is_file());
}

#[tokio::test]
async fn supplemental_masks_are_a_new_approval_and_keep_the_seed_reconstruction() {
    let mut f = delegated(CompletedStep::Reconstruction);
    let seed = f.state.inputs.as_mut().unwrap();
    seed.bridge_used = true;
    seed.sources[0].bridge_frames.push(PlannedFrame {
        source_frame_index: 13,
        timestamp_seconds: Some(0.5),
    });
    masks(&f.paths, seed);
    f.state.bridge_backfill.status = BridgeBackfillStatus::Running;
    artifacts::record_collection_artifacts(&f.paths, &mut f.state, None).unwrap();
    let old = f.state.artifact_manifests.clone();
    let mut updated = f.state.inputs.clone().unwrap();
    let generation = Uuid::new_v4();
    updated
        .stage_control
        .as_deref_mut()
        .unwrap()
        .mask_generation = Some(generation);
    let root = gate::mask_root(&f.paths, generation);
    let mut private = f.paths.clone();
    private.frames = root.join("frames");
    private.colmap_frames = root.join("colmap_frames");
    private.masks = root.join("masks");
    fs::create_dir_all(&private.masks).unwrap();
    let added = "frame_0000000013.png";
    for (from, to) in [
        (&f.paths.frames, &private.frames),
        (&f.paths.colmap_frames, &private.colmap_frames),
    ] {
        fs::create_dir_all(to).unwrap();
        for name in &updated.sources[0].names {
            fs::copy(from.join(name), to.join(name)).unwrap();
        }
        fs::copy(from.join("normal.png"), to.join(added)).unwrap();
    }
    updated.sources[0].names.push(added.into());
    masks(&private, &mut updated);
    gate::seal_supplemental(
        &f.paths,
        &mut f.state,
        &updated,
        None,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert!(gate::needs_masks(&f.state).unwrap());
    assert!(
        matches!(boundary(&mut f, controller(Some("masks")), CompletedStep::Masks).await,
        Err(SplatError::StageStopped(name)) if name == "masks")
    );
    let mut saved = f.manager.read_state(&f.paths.state).await.unwrap();
    let mut rebound = f.paths.clone();
    let snapshot = stage_control::review_mask_snapshot(&mut rebound, &saved).unwrap();
    assert_eq!(rebound.frames, private.frames);
    assert!(
        !snapshot.features_complete
            && !snapshot.matching_complete
            && !snapshot.reconstruction_complete
    );
    assert_eq!(snapshot.artifact_manifests.entries.len(), 1);
    assert_ne!(
        snapshot.artifact_manifests.entries["prepared"],
        old.entries["prepared"]
    );
    assert_eq!(saved.artifact_manifests, old);
    assert!(gate::approved_supplemental(saved.inputs.as_ref().unwrap()).is_err());
    gate::consume_waiting(&mut saved, &controller(Some("masks")).stage_control).unwrap();
    let active = gate::verify_supplemental(&f.paths, &saved, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(active.sources[0].names.last().unwrap(), added);
    fs::copy(
        private.frames.join("second.png"),
        private.frames.join(added),
    )
    .unwrap();
    assert!(
        gate::verify_supplemental(&f.paths, &saved, &CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(saved.artifact_manifests, old);
    assert!(!f.paths.frames.join(added).exists());
}

fn sampled_fixture() -> Fixture {
    let mut f = delegated(CompletedStep::Reconstruction);
    let db = rusqlite::Connection::open(f.paths.colmap.join("database.db")).unwrap();
    let inputs = f.state.inputs.as_mut().unwrap();
    let GenerationInputs::Materials { items } = &mut inputs.request else {
        unreachable!()
    };
    items[0].image_matching_strategy = ImageMatchingStrategy::Sequential;
    let s = &mut inputs.sources[0];
    for (id, name) in [(101, "missing1.png"), (102, "missing2.png")] {
        for directory in [&f.paths.frames, &f.paths.colmap_frames] {
            fs::copy(directory.join("unregistered.png"), directory.join(name)).unwrap();
        }
        db.execute(
            "INSERT INTO images VALUES (?1,?2,7)",
            rusqlite::params![id, name],
        )
        .unwrap();
        db.execute("INSERT INTO keypoints VALUES (?1,0,2,zeroblob(0))", [id])
            .unwrap();
        db.execute(
            "INSERT INTO descriptors VALUES (?1,0,128,zeroblob(0))",
            [id],
        )
        .unwrap();
        db.execute("INSERT INTO frames VALUES (?1,7)", [id])
            .unwrap();
        db.execute("INSERT INTO frame_data VALUES (?1,?1,7,0)", [id])
            .unwrap();
        s.names.push(name.into());
    }
    drop(db);
    inputs.source_adoption[0].planned_frames = 5;
    inputs.source_adoption[0].prepared_frames = 5;
    // The extractions arrived out of order. Image IDs are unrelated to time.
    s.panorama_records = s
        .names
        .iter()
        .zip([10u64, 50, 30, 40, 20])
        .map(|(name, index)| PanoramaFrameRecord {
            prepared_name: name.clone(),
            source_index: index,
            batch_id: "source".into(),
            source_name: name.clone(),
            source_sha256: String::new(),
            orientation: None,
            timestamp_seconds: None,
            pts: None,
        })
        .collect();
    artifacts::record_collection_artifacts(&f.paths, &mut f.state, None).unwrap();
    f
}

#[tokio::test]
async fn anomaly_uses_actual_model_and_original_frame_order_then_validates_before_resume() {
    let mut f = sampled_fixture();
    let requested =
        runner(Some("reconstruction"), CancellationToken::new()).with_agent_review(true, None);
    assert!(
        matches!(boundary(&mut f, requested, CompletedStep::Reconstruction).await,
        Err(SplatError::StageStopped(step)) if step == "reconstruction")
    );
    assert_eq!(stage_control::review_waiting(&f.state), None);
    gate::consume_waiting(&mut f.state, &controller(None).stage_control).unwrap();
    let run = Uuid::new_v4();
    let result = boundary(
        &mut f,
        controller(None).with_execution_run_id(Some(run)),
        CompletedStep::Reconstruction,
    )
    .await;
    assert!(matches!(result, Err(SplatError::StageStopped(s)) if s == "reconstruction"));
    let evidence = stage_control::reconstruction_evidence(&f.paths.project)
        .await
        .unwrap();
    assert_eq!(evidence["registeredImages"], 2);
    assert_eq!(evidence["inputImages"], 5);
    assert_eq!(evidence["points3D"], 1);
    assert_eq!(evidence["longestMissingRun"], 3);
    assert_eq!(evidence["unregisteredFrames"][0]["sourceIndex"], 20);
    assert_eq!(
        evidence["sources"][0]["missingRanges"][0]["lastSourceIndex"],
        40
    );
    for reason in [
        "consecutive_unregistered",
        "low_registration",
        "sparse_points",
        "degenerate_trajectory",
    ] {
        assert!(evidence["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!(reason)));
    }
    let saved = f.manager.read_state(&f.paths.state).await.unwrap();
    assert_eq!(
        stage_control::recovered_waiting(&saved, run),
        Some((PipelineStage::ValidatingReconstruction, "reconstruction"))
    );
    assert_eq!(
        saved
            .inputs
            .unwrap()
            .stage_control
            .unwrap()
            .waiting_sparse_points,
        Some(1)
    );
    fs::write(f.paths.colmap.join("authoritative/images.bin"), b"changed").unwrap();
    assert!(stage_control::reconstruction_evidence(&f.paths.project)
        .await
        .is_err());
}

#[tokio::test]
async fn matching_only_gps_uses_the_final_registrations_and_flags_a_trajectory_jump() {
    let mut f = sampled_fixture();
    let mut model = read_model(&f.paths.colmap.join("authoritative")).unwrap();
    model
        .images
        .iter_mut()
        .find(|i| i.pose.name == "second.png")
        .unwrap()
        .pose
        .tvec[0] = 100.;
    for (id, name, x) in [
        (99, "unregistered.png", 2.),
        (101, "missing1.png", 3.),
        (102, "missing2.png", 1.),
    ] {
        let mut image = model.images[0].clone();
        image.pose.id = id;
        image.pose.name = name.into();
        image.pose.tvec[0] = x;
        image.observations.clear();
        model.images.push(image);
    }
    let effective = f.paths.colmap.join("gps-v1/model");
    model.write(&effective).unwrap();
    f.state.gps = Some(crate::reconstruction::gps::Checkpoint {
        status: "matching".into(),
        output_identity: Some(super::super::gps_runner::model_identity(&effective).unwrap()),
        ..crate::reconstruction::gps::Checkpoint::pending()
    });
    let inputs = f.state.inputs.as_mut().unwrap();
    inputs.sources[0].adopted = 5;
    inputs.source_adoption[0].registered_frames = 5;
    let result = boundary(&mut f, controller(None), CompletedStep::Reconstruction).await;
    assert!(matches!(result, Err(SplatError::StageStopped(s)) if s == "reconstruction"));
    let evidence = stage_control::reconstruction_evidence(&f.paths.project)
        .await
        .unwrap();
    assert_eq!(evidence["registeredImages"], 5);
    assert_eq!(evidence["unregistered"], json!([]));
    assert_eq!(evidence["trajectory"][4]["sourceIndex"], 50);
    assert!(evidence["reasons"]
        .as_array()
        .unwrap()
        .contains(&json!("trajectory_jump")));
    fs::write(effective.join("points3D.bin"), b"changed").unwrap();
    assert!(stage_control::reconstruction_evidence(&f.paths.project)
        .await
        .is_err());
}

#[tokio::test]
async fn a_healthy_model_passes_but_new_high_errors_require_review() {
    let mut f = delegated(CompletedStep::Reconstruction);
    let path = f.paths.colmap.join("authoritative");
    let mut model = read_model(&path).unwrap();
    model.images[1].pose.tvec[0] = 1.;
    let mut third = model.images[0].clone();
    third.pose.id = 99;
    third.pose.tvec[0] = 2.;
    third.pose.name = "unregistered.png".into();
    third.observations.clear();
    model.images.push(third);
    for id in 101..181 {
        let mut point = model.points[0].clone();
        point.id = id;
        point.track.clear();
        model.points.push(point);
    }
    let inputs = f.state.inputs.as_mut().unwrap();
    inputs.sources[0].adopted = 3;
    inputs.source_adoption[0].registered_frames = 3;
    model.write(&path).unwrap();
    artifacts::record_collection_artifacts(&f.paths, &mut f.state, None).unwrap();
    boundary(&mut f, controller(None), CompletedStep::Reconstruction)
        .await
        .unwrap();
    assert!(stage_control::review_waiting(&f.state).is_none());
    assert!(!f.paths.state.exists());
    for point in &mut model.points {
        point.error = 5.;
    }
    model.write(&path).unwrap();
    artifacts::record_collection_artifacts(&f.paths, &mut f.state, None).unwrap();
    assert!(
        matches!(boundary(&mut f, controller(None), CompletedStep::Reconstruction).await,
        Err(SplatError::StageStopped(name)) if name == "reconstruction")
    );
    let evidence = stage_control::reconstruction_evidence(&f.paths.project)
        .await
        .unwrap();
    assert_eq!(evidence["reasons"], json!(["high_reprojection_error"]));
    assert_eq!(evidence["meanReprojectionError"], 5.);
    gate::consume_waiting(
        &mut f.state,
        &controller(Some("reconstruction")).stage_control,
    )
    .unwrap();
    boundary(
        &mut f,
        controller(Some("reconstruction")),
        CompletedStep::Reconstruction,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn delivery_cannot_be_bypassed_or_publish_a_same_size_substitute() {
    let mut f = delegated(CompletedStep::Training);
    let run = Uuid::new_v4();
    let result = execute(&mut f, controller(None).with_execution_run_id(Some(run))).await;
    assert!(matches!(result, Err(SplatError::StageStopped(name)) if name == "delivery"));
    f.state = f.manager.read_state(&f.paths.state).await.unwrap();
    assert_eq!(
        stage_control::recovered_waiting(&f.state, run),
        Some((PipelineStage::Exporting, "delivery"))
    );
    assert!(stage_control::recovered_waiting(&f.state, Uuid::new_v4()).is_none());
    let (candidate, hash) = stage_control::delivery_candidate(&f.paths.project)
        .await
        .unwrap();
    assert_eq!(hash, fingerprint(&candidate).unwrap());
    let bytes = fs::read(&candidate).unwrap();
    let transaction = f.paths.work.join(TRANSACTION_FILE_NAME);
    let destination = f.paths.project.join("final.ply");
    for blocked in [
        runner(None, CancellationToken::new()),
        controller(None),
        controller(Some("reconstruction")),
    ] {
        assert!(
            matches!(execute(&mut f, blocked).await, Err(SplatError::Process(s)) if s == "INVALID_STAGE")
        );
    }
    let mut changed = bytes.clone();
    *changed.last_mut().unwrap() ^= 1;
    let original = candidate.with_extension("backup");
    fs::rename(&candidate, &original).unwrap();
    fs::write(&candidate, &changed).unwrap();
    assert!(stage_control::delivery_candidate(&f.paths.project)
        .await
        .is_err());
    assert!(execute(&mut f, controller(Some("delivery"))).await.is_err());
    assert!(!destination.exists() && !transaction.exists());
    // The ordinary candidate manifest also binds modification time.
    fs::remove_file(&candidate).unwrap();
    fs::rename(&original, &candidate).unwrap();
    execute(&mut f, controller(Some("delivery"))).await.unwrap();
    assert_eq!(fs::read(&destination).unwrap(), bytes);
    let saved = f.manager.read_state(&f.paths.state).await.unwrap();
    assert_eq!(saved.stage, PipelineStage::Completed);
    assert!(stage_control::review_waiting(&saved).is_none());
    let committed = crate::pipeline::publication::load_transaction(&f.paths.project, &transaction)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(committed.output_sha256.as_ref(), Some(&hash));
    gate::verify_transaction(&saved, &committed).unwrap();
    assert!(gate::verify_transaction(&f.state, &committed).is_err());
    let mut replaced = committed;
    replaced.output_sha256 = Some("0".repeat(64));
    assert!(gate::verify_transaction(&saved, &replaced).is_err());
}

#[tokio::test]
async fn explicit_training_stop_still_precedes_delivery() {
    let mut f = delegated(CompletedStep::Training);
    let stopped = runner(Some("training"), CancellationToken::new()).with_agent_review(true, None);
    assert!(
        matches!(execute(&mut f, stopped).await, Err(SplatError::StageStopped(s)) if s == "training")
    );
    f.state = f.manager.read_state(&f.paths.state).await.unwrap();
    assert!(stage_control::review_waiting(&f.state).is_none());
    assert!(gate::delivery(&f.state).is_none());
    assert!(
        matches!(execute(&mut f, controller(None)).await, Err(SplatError::StageStopped(s)) if s == "delivery")
    );
    assert!(!f.paths.project.join("final.ply").exists());
    // Simulate a crash between writing the consumed approval and Prepared.
    f.state = f.manager.read_state(&f.paths.state).await.unwrap();
    let (_, digest) = stage_control::delivery_candidate(&f.paths.project)
        .await
        .unwrap();
    gate::consume_waiting(&mut f.state, &controller(Some("delivery")).stage_control).unwrap();
    f.manager
        .write_state(&f.paths.state, &f.state)
        .await
        .unwrap();
    f.state = f.manager.read_state(&f.paths.state).await.unwrap();
    assert!(
        matches!(execute(&mut f, runner(None, CancellationToken::new())).await,
        Err(SplatError::Process(s)) if s == "INVALID_STAGE")
    );
    let result = execute(&mut f, controller(None)).await.unwrap();
    assert_eq!(fingerprint(&result.final_ply).unwrap(), digest);
}

#[tokio::test]
async fn delivery_retry_requires_a_changed_recipe_and_reuses_the_verified_dataset() {
    use crate::pipeline::splat_budget::{apply_current_budget, calculate_current, BudgetInput};
    let mut f = delegated(CompletedStep::Training);
    let quality = f.state.preset;
    let memory = Some(8192);
    let plan = resolve_planner_resolution_plan(quality, memory, 64, 48, false);
    let mut template =
        crate::presets::resolve_brush_training_preset_for_plan(quality, memory, 64, 1, &plan);
    template.preset.max_resolution = 64;
    let budget = calculate_current(
        &BudgetInput {
            project: f.paths.project.clone(),
            authority: f.paths.colmap.join("authoritative"),
            dataset: f.paths.brush.join("dataset"),
            has_erp: false,
            quality,
            max_resolution: 64,
            proven_opaque: true,
            external_input: false,
            memory_mib: memory,
        },
        &CancellationToken::new(),
    )
    .unwrap();
    f.state.resolution_plan = Some(plan);
    let original = apply_current_budget(
        &mut f.state.brush_training,
        budget,
        template,
        memory,
        1,
        true,
        None,
    )
    .unwrap();
    artifacts::record_collection_artifacts(&f.paths, &mut f.state, None).unwrap();
    assert!(matches!(execute(&mut f, controller(None)).await,
        Err(SplatError::StageStopped(name)) if name == "delivery"));
    f.state = f.manager.read_state(&f.paths.state).await.unwrap();
    let (ply, sha) = stage_control::delivery_candidate(&f.paths.project)
        .await
        .unwrap();
    let previous = f.state.artifact_manifests.entries["trainingDataset"].clone();
    let steps = original.preset.total_steps as u32;
    let retry = |steps| {
        controller(Some("delivery")).with_stage_overrides(StageOverrides {
            training_steps: Some(steps),
            ..Default::default()
        })
    };
    assert!(matches!(execute(&mut f, retry(steps)).await,
        Err(SplatError::Process(code)) if code == "INVALID_STAGE"));
    assert_eq!(stage_control::review_waiting(&f.state), Some("delivery"));
    let changed = retry(steps + 1);
    gate::check_invocation(&f.state, &changed.stage_control).unwrap();
    changed
        .apply_waiting_overrides(&f.paths, &mut f.state)
        .await
        .unwrap();
    assert_eq!(stage_control::review_waiting(&f.state), None);
    assert_eq!(
        stage_control::waiting_step(&f.state),
        Some(CompletedStep::TrainingDataset)
    );
    stage_control::verify_waiting(&f.state).unwrap();
    assert!(gate::delivery(&f.state).is_none() && !f.state.brush_complete);
    assert_eq!(
        f.state.artifact_manifests.entries["trainingDataset"],
        previous
    );
    assert_eq!(
        f.state.brush_training.resolved.unwrap().preset.total_steps,
        steps as usize + 1
    );
    assert_ne!(
        stage_control::training_dir_name(&f.state, 0),
        "collection-training-0"
    );
    assert_eq!(fingerprint(&ply).unwrap(), sha);
    assert!(!f.paths.project.join("final.ply").exists());
}

#[tokio::test]
async fn approved_geometry_publishes_the_frozen_derivative_without_repeating_geometry() {
    use crate::reconstruction::splat_transform::geometry_culling::{
        GeometryPublication, RECORD_BYTES,
    };
    let mut f = delegated(CompletedStep::Training);
    let raw = f.paths.brush.join("collection-training-0/final.ply.tmp");
    let filtered = raw.with_file_name(format!("filtered-{}.ply", Uuid::new_v4()));
    let mut bytes = fs::read(&raw).unwrap();
    *bytes.last_mut().unwrap() = 1;
    fs::write(&filtered, &bytes).unwrap();
    let votes = raw.with_file_name("votes.bin");
    fs::write(&votes, [0u8; RECORD_BYTES]).unwrap();
    let project = f.paths.project.clone();
    let relative = |p: &Path| p.strip_prefix(&project).unwrap().to_owned();
    let output = f.state.validated_output.clone().unwrap();
    let mut geometry = geo::rgb_checkpoint(None, false);
    geometry.effective.post_cull = true;
    // There is intentionally no prepared geometry dataset. Trying to run
    // finish_geometry again would fail before the candidate could publish.
    f.state.brush_training.geometry = Some(geometry);
    let recipe = artifacts::candidate_recipe_identity(&f.state).unwrap();
    f.state.brush_training.geometry.as_mut().unwrap().raw = Some(geo::FrozenRaw {
        relative_path: relative(&raw),
        sha256: fingerprint(&raw).unwrap(),
        recipe_identity: recipe,
        output: output.clone(),
        connection_proof: None,
    });
    // Reproduce the durable raw write immediately before the Brush manifest
    // write. The training stop must still have a complete receipt on restart.
    f.state.artifact_manifests.entries.remove("brushCandidate");
    let stop = runner(Some("training"), CancellationToken::new()).with_agent_review(true, None);
    assert!(matches!(execute(&mut f, stop).await,
        Err(SplatError::StageStopped(name)) if name == "training"));
    f.state = f.manager.read_state(&f.paths.state).await.unwrap();
    stage_control::verify_waiting(&f.state).unwrap();
    gate::consume_waiting(&mut f.state, &controller(None).stage_control).unwrap();
    let identity = PublicationIdentity {
        attempt_id: "fixture".into(),
        geometry: Some(GeometryPublication {
            version: 1,
            raw_path: relative(&raw),
            raw_sha256: fingerprint(&raw).unwrap(),
            raw_count: output.splat_count,
            raw_size: output.file_size,
            votes_path: relative(&votes),
            votes_sha256: fingerprint(&votes).unwrap(),
            default_threshold: 2,
            maximum_threshold: 2,
            filtered_sha256: fingerprint(&filtered).unwrap(),
        }),
        ..Default::default()
    };
    gate::seal_delivery(
        &f.paths,
        &mut f.state,
        &filtered,
        output,
        identity,
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    let result = controller(None)
        .stop_at_checkpoint(
            &f.manager,
            &f.paths,
            &mut f.metadata,
            &mut f.state,
            CompletedStep::Training,
            Some(gate::Gate::Delivery),
        )
        .await;
    assert!(matches!(result, Err(SplatError::StageStopped(name)) if name == "delivery"));
    assert_eq!(
        stage_control::delivery_candidate(&f.paths.project)
            .await
            .unwrap()
            .0,
        filtered
    );
    f.state = f.manager.read_state(&f.paths.state).await.unwrap();
    let result = execute(&mut f, controller(Some("delivery"))).await.unwrap();
    assert_eq!(fs::read(result.final_ply).unwrap(), bytes);
    assert_ne!(fs::read(raw).unwrap(), bytes);
}
