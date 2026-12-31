//! Engine-free contract tests for control decisions, durable checkpoints and
//! actual selected COLMAP files. Every project and database is temporary.
use super::*;
use crate::pipeline::{
    artifacts::{self, ArtifactRecorder},
    execution_plan::ExecutionPlan,
    inputs::{
        GenerationInputs, InputCheckpoint, InputSource, MaterialInput, SourceAdoption,
        SourceCheckpoint,
    },
    stage_control::{self, candidates::Workspace},
    work_order::{next_action, GenerationAction, Readiness},
};
use crate::project::ImageMatchingStrategy;
use crate::reconstruction::direct_input::read_model;
use crate::video::panorama::VideoProjection;
use std::fs;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[path = "stage_correction_tests.rs"]
mod corrections;
#[path = "stage_review_tests.rs"]
mod review;
#[path = "stage_video_tests.rs"]
mod video;

fn runner(stop: Option<&str>, token: CancellationToken) -> PipelineRunner {
    PipelineRunner::new(EnginePaths::from_root("no-engines"), |event| {
        assert_ne!(event.stage, PipelineStage::Failed);
        assert_ne!(event.stage, PipelineStage::Cancelled);
    })
    .with_stage_control(stop.map(str::to_owned), token)
}

fn acceleration() -> crate::engines::ColmapAccelerationStatus {
    crate::engines::ColmapAccelerationStatus {
        backend: crate::engines::ColmapBackend::Cpu,
        detection_state: crate::engines::GpuDetectionState::Unavailable,
        reason_code: crate::engines::AccelerationReasonCode::NoNvidiaGpu,
        reason: "Fixture".into(),
        device: None,
        requirements: crate::engines::AccelerationRequirements {
            minimum_driver_version: "0".into(),
            minimum_compute_capability: "0".into(),
        },
        detected_nvidia_device_count: 0,
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    manager: ProjectManager,
    paths: ProjectPaths,
    metadata: ProjectMetadata,
    state: PipelineStateFile,
}

fn fixture(step: CompletedStep) -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let paths = ProjectPaths::existing(Uuid::new_v4(), temp.path().join("project"));
    for dir in [
        &paths.frames,
        &paths.colmap_frames,
        &paths.masks,
        &paths.colmap,
        &paths.brush,
        &paths.logs,
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    let (source, database) =
        crate::reconstruction::direct_input::tests::legacy_shared_frames_fixture(
            &temp.path().join("source"),
        );
    let names = ["normal.png", "second.png", "unregistered.png"]
        .map(String::from)
        .to_vec();
    for name in &names {
        for dest in [&paths.frames, &paths.colmap_frames] {
            fs::copy(source.images.join(name), dest.join(name)).unwrap();
        }
    }
    if step >= CompletedStep::Features {
        let db = paths.colmap.join("database.db");
        fs::copy(database, &db).unwrap();
        rusqlite::Connection::open(&db).unwrap().execute_batch(
            "CREATE TABLE matches(pair_id INTEGER PRIMARY KEY,rows INTEGER,cols INTEGER,data BLOB);
             CREATE TABLE two_view_geometries(pair_id INTEGER PRIMARY KEY,rows INTEGER,cols INTEGER,data BLOB);"
        ).unwrap();
    }
    let mut inputs = InputCheckpoint::new(GenerationInputs::Materials {
        items: vec![MaterialInput {
            id: "source".into(),
            source: InputSource::ImageFolder {
                path: source.images.clone(),
            },
            masks: None,
            identity: Some("frozen-source".into()),
            projection: VideoProjection::Perspective,
            image_matching_strategy: ImageMatchingStrategy::Exhaustive,
            camera_relation: None,
            confirmed_small_images: true,
            confirmed_image_order: true,
            frame_removal_fps: None,
        }],
    });
    inputs.prepared = true;
    inputs.execution_plan = Some(ExecutionPlan::normal());
    inputs.sources.push(SourceCheckpoint {
        id: "source".into(),
        identity: "frozen-source".into(),
        names,
        projection: VideoProjection::Perspective,
        video: None,
        image_sequence: None,
        mask_preparation: None,
        feature_mask_names: None,
        ordinary_image_preparation_version: None,
        camera_ids: vec![7],
        camera_assignment: None,
        originals: vec![],
        dimensions: vec![],
        working_dimensions: None,
        frames: None,
        panorama_records: vec![],
        adopted: 0,
        bridge_frames: vec![],
    });
    if step >= CompletedStep::Reconstruction {
        read_model(&source.model)
            .unwrap()
            .write(&paths.colmap.join("authoritative"))
            .unwrap();
        inputs.sources[0].adopted = 2;
        inputs.source_adoption.push(SourceAdoption {
            source_id: "source".into(),
            planned_frames: 3,
            prepared_frames: 3,
            registered_frames: 2,
            adopted: true,
            omitted_reason: None,
        });
    }
    let mut state = PipelineStateFile::created_for(Quality::Balanced, ProjectInputType::Images);
    state.configuration = Some((*crate::presets::pipeline_optimization_config()).clone());
    state.generation_policy = Some(Default::default());
    state.features_complete = step >= CompletedStep::Features;
    state.matching_complete = step >= CompletedStep::Matching;
    state.reconstruction_complete = step >= CompletedStep::Reconstruction;
    state.inputs = Some(inputs);
    if step == CompletedStep::Training {
        let root = paths.brush.join("dataset");
        fs::create_dir_all(root.join("images")).unwrap();
        for name in ["normal.png", "second.png"] {
            fs::copy(paths.frames.join(name), root.join("images").join(name)).unwrap();
        }
        read_model(&source.model)
            .unwrap()
            .write(&root.join("sparse/0"))
            .unwrap();
        fs::write(root.join("inputs-dataset.json"), serde_json::to_vec(&serde_json::json!([
            "frozen-dataset", {"path": root, "has_erp": false, "max_edge": 64, "reference": "normal.png"}
        ])).unwrap()).unwrap();
        state.inputs.as_mut().unwrap().reference_image = Some("normal.png".into());
        state.brush_training.dataset_identity = Some("frozen-dataset".into());
        let candidate = paths.brush.join("collection-training-0/final.ply.tmp");
        fs::create_dir_all(candidate.parent().unwrap()).unwrap();
        let mut ply = String::from("ply\nformat binary_little_endian 1.0\nelement vertex 1\n");
        for name in [
            "x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2", "opacity", "scale_0", "scale_1",
            "scale_2", "rot_0", "rot_1", "rot_2", "rot_3",
        ] {
            ply.push_str(&format!("property float {name}\n"));
        }
        ply.push_str("end_header\n");
        let mut bytes = ply.into_bytes();
        bytes.extend_from_slice(&[0; 14 * 4]);
        fs::write(&candidate, bytes).unwrap();
        let info = inspect_gaussian_ply(&candidate).unwrap();
        state.brush_complete = true;
        state.validated_output = Some(ProjectOutput {
            final_ply: paths.project.join("final.ply"),
            file_size: info.file_size,
            splat_count: info.splat_count,
            input_images: 3,
            registered_images: 2,
            registered_ratio: 2.0 / 3.0,
            points_3d: 1,
        });
    }
    artifacts::record_collection_artifacts(&paths, &mut state, None).unwrap();
    let metadata = ProjectMetadata {
        id: paths.id,
        app_id: crate::project::PROJECT_APP_ID.into(),
        quality: state.preset,
        project_path: paths.project.clone(),
        source_path: source.images,
        input_type: ProjectInputType::Images,
        started_at: Some(Utc::now()),
        duration_ms: Some(4321),
        ..Default::default()
    };
    let manager = ProjectManager::for_diagnostics(temp.path().to_owned());
    Fixture {
        _temp: temp,
        manager,
        paths,
        metadata,
        state,
    }
}

async fn seal(paths: &ProjectPaths, state: &mut PipelineStateFile) {
    ArtifactRecorder::default()
        .seal_registered_views(
            paths,
            state,
            vec!["normal.png".into(), "second.png".into()],
            CancellationToken::new(),
        )
        .await
        .unwrap();
}

async fn stop(f: &mut Fixture, step: CompletedStep) {
    let runner = runner(Some(step.name()), CancellationToken::new());
    let error = runner
        .stage_boundary(&f.manager, &f.paths, &mut f.metadata, &mut f.state, step)
        .await
        .unwrap_err();
    runner.emit_terminal(&error);
    assert!(matches!(error, SplatError::StageStopped(name) if name == step.name()));
}

#[test]
fn only_validated_predecessors_may_be_handed_off() {
    use CompletedStep::*;
    let token = CancellationToken::new();
    let controlled = runner(Some("reconstruction"), token.clone());
    assert!(!controlled.stage_control.reached(Matching));
    assert_eq!(
        GenerationAction::ReconcileReconstruction.previous_checkpoint(),
        None
    );
    assert_eq!(
        GenerationAction::PrepareTraining.previous_checkpoint(),
        Some(Reconstruction)
    );
    assert!(controlled.stage_control.reached(Reconstruction));
    token.cancel();
    assert!(controlled.stage_control.reached(Features));
    assert!(!controlled.process_manager.child_token().is_cancelled());
    let automatic = runner(None, CancellationToken::new());
    for step in [
        Masks,
        Features,
        Matching,
        Reconstruction,
        TrainingDataset,
        Geometry,
        Training,
    ] {
        assert!(!automatic.stage_control.reached(step));
    }
    assert!(runner(Some("publish"), CancellationToken::new())
        .stage_control
        .validate()
        .is_err());
}

#[tokio::test]
async fn scheduler_stops_before_the_next_engine_and_persists_a_resumable_checkpoint() {
    use CompletedStep::*;
    for (completed, next) in [
        (Masks, GenerationAction::ExtractFeatures),
        (Features, GenerationAction::MatchImages),
        (Matching, GenerationAction::Reconstruct),
    ] {
        let mut f = fixture(completed);
        let token = CancellationToken::new();
        if completed != Masks {
            token.cancel();
        }
        let runner = runner((completed == Masks).then_some("masks"), token);
        let result = Box::pin(runner.run_inputs(
            &f.manager,
            &f.paths,
            &mut f.metadata,
            f.state,
            &acceleration(),
        ))
        .await;
        assert!(matches!(result, Err(SplatError::StageStopped(name)) if name == completed.name()));
        let mut saved = f.manager.read_state(&f.paths.state).await.unwrap();
        let metadata = catalog::read_project_metadata_at(&f.paths.project, f.paths.id)
            .await
            .unwrap();
        assert_eq!(metadata.status, ProjectStatus::Interrupted);
        assert!(metadata.completed_at.is_none() && metadata.failure_message.is_none());
        assert!(metadata.duration_ms.unwrap() >= 4321);
        assert_eq!(saved.stage, completed.stage());
        artifacts::normalize_collection(&f.paths, &mut saved, None)
            .await
            .unwrap();
        stage_control::verify_waiting(&saved).unwrap();
        assert_eq!(next_action(&saved, Readiness::default()), next);
        assert!(!f.paths.project.join("final.ply").exists());
    }
}

#[tokio::test]
async fn immediate_cancellation_and_failed_writes_cannot_claim_a_stop() {
    let mut f = fixture(CompletedStep::Masks);
    let handoff = CancellationToken::new();
    handoff.cancel();
    let immediate = runner(None, handoff);
    immediate.cancel();
    let error = immediate
        .stage_boundary(
            &f.manager,
            &f.paths,
            &mut f.metadata,
            &mut f.state,
            CompletedStep::Masks,
        )
        .await
        .unwrap_err();
    assert!(matches!(error, SplatError::Cancelled));
    assert!(!f.paths.state.exists());
    f.paths.state = f.paths.frames.clone();
    let controlled = runner(Some("masks"), CancellationToken::new());
    let error = controlled
        .stage_boundary(
            &f.manager,
            &f.paths,
            &mut f.metadata,
            &mut f.state,
            CompletedStep::Masks,
        )
        .await
        .unwrap_err();
    assert!(error.io_error().is_some());
    assert!(!f.paths.metadata.exists());
}

#[tokio::test]
async fn reviewed_training_publishes_once_without_an_engine_and_corruption_never_retrains() {
    for damaged in [false, true] {
        let mut f = fixture(CompletedStep::Training);
        let stop_runner = runner(Some("training"), CancellationToken::new());
        let result = Box::pin(stop_runner.execute_work_order(
            f.manager.clone(),
            f.paths.clone(),
            &mut f.metadata,
            f.state,
            None,
        ))
        .await;
        assert!(matches!(result, Err(SplatError::StageStopped(s)) if s == "training"));
        assert!(!f.paths.project.join("final.ply").exists());
        let saved = f.manager.read_state(&f.paths.state).await.unwrap();
        assert_eq!(
            stage_control::waiting_step(&saved),
            Some(CompletedStep::Training)
        );
        let candidate = f.paths.brush.join("collection-training-0/final.ply.tmp");
        if damaged {
            fs::write(&candidate, b"broken").unwrap();
        }
        let resumed = runner(None, CancellationToken::new());
        let result = Box::pin(resumed.execute_work_order(
            f.manager.clone(),
            f.paths.clone(),
            &mut f.metadata,
            saved,
            None,
        ))
        .await;
        if damaged {
            assert!(matches!(result, Err(SplatError::Process(code)) if code == "ARTIFACT_INVALID"));
            assert!(!f.paths.project.join("final.ply").exists());
        } else {
            assert_eq!(
                fs::read(result.unwrap().final_ply).unwrap(),
                fs::read(candidate).unwrap()
            );
            let complete = f.manager.read_state(&f.paths.state).await.unwrap();
            assert_eq!(complete.stage, PipelineStage::Completed);
            assert_eq!(stage_control::waiting_step(&complete), None);
        }
    }
}

#[tokio::test]
async fn changing_only_steps_keeps_the_measured_budget_dataset_and_previous_ply() {
    use crate::pipeline::splat_budget::{apply_current_budget, calculate_current, BudgetInput};
    let mut f = fixture(CompletedStep::Training);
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
    stop(&mut f, CompletedStep::Training).await;
    let old = f.paths.brush.join("collection-training-0/final.ply.tmp");
    let ply = fs::read(&old).unwrap();
    let prior = f.state.clone();
    let training_steps = original.preset.total_steps as u32 + 1;
    let resumed = runner(None, CancellationToken::new()).with_stage_overrides(StageOverrides {
        training_steps: Some(training_steps),
        ..Default::default()
    });
    resumed
        .apply_waiting_overrides(&f.paths, &mut f.state)
        .await
        .unwrap();
    assert_eq!(
        stage_control::waiting_step(&f.state),
        Some(CompletedStep::TrainingDataset)
    );
    assert!(!f.state.brush_complete && f.state.validated_output.is_none());
    assert_eq!(
        prior.brush_training.fine_splat_budget,
        f.state.brush_training.fine_splat_budget
    );
    let mut expected = original;
    expected.preset.total_steps = training_steps as usize;
    assert_eq!(f.state.brush_training.resolved, Some(expected));
    assert_eq!(f.state.brush_training.initial_resolved, Some(expected));
    validate_work_order_recipe(&f.state, quality).unwrap();
    for key in [
        "prepared",
        "features",
        "matching",
        "reconstruction",
        "trainingDataset",
    ] {
        assert_eq!(
            prior.artifact_manifests.entries[key],
            f.state.artifact_manifests.entries[key]
        );
    }
    assert!(!f
        .state
        .artifact_manifests
        .entries
        .contains_key("brushCandidate"));
    assert_ne!(
        stage_control::training_dir_name(&f.state, 0),
        "collection-training-0"
    );
    assert!(work_order_candidate(&f.paths, &f.state).is_none());
    assert_eq!(fs::read(old).unwrap(), ply);
    let untouched = f.manager.read_state(&f.paths.state).await.unwrap();
    assert_eq!(
        artifacts::candidate_recipe_identity(&prior).unwrap(),
        artifacts::candidate_recipe_identity(&untouched).unwrap()
    );
    assert!(artifacts::recover_collection_candidate(
        &f.paths,
        &untouched,
        &CancellationToken::new(),
    )
    .await
    .unwrap()
    .is_some());
}

#[tokio::test]
async fn damaged_prepared_pixels_cannot_turn_a_waiting_task_into_an_implicit_rebuild() {
    let mut f = fixture(CompletedStep::Masks);
    stop(&mut f, CompletedStep::Masks).await;
    let mut saved = f.manager.read_state(&f.paths.state).await.unwrap();
    let original = fs::read(&f.paths.state).unwrap();
    let image = f.paths.frames.join("normal.png");
    for damaged in [
        b"broken image".to_vec(),
        fs::read(f.paths.frames.join("second.png")).unwrap(),
    ] {
        fs::write(&image, damaged).unwrap();
        let result = artifacts::normalize_collection(&f.paths, &mut saved, None).await;
        assert!(matches!(result, Err(SplatError::Process(code)) if code == "ARTIFACT_INVALID"));
        // No downgrade escapes the verification copy, even in memory.
        assert!(saved.inputs.as_ref().unwrap().prepared);
        stage_control::verify_waiting(&saved).unwrap();
        assert_eq!(fs::read(&f.paths.state).unwrap(), original);
    }
}

#[test]
fn overrides_are_typed_and_the_recipe_ignores_transient_control_state() {
    let patch: StageOverrides = serde_json::from_value(serde_json::json!({
        "trainingSteps": 500, "maxResolution": 960, "maxSplats": 200_000,
        "maxFeatures": 8_192, "matching": "sequential"
    }))
    .unwrap();
    patch.validate().unwrap();
    assert_eq!(patch.matching, Some(ImageMatchingStrategy::Sequential));
    for invalid in [
        serde_json::json!({"trainingSteps": 0}),
        serde_json::json!({"maxResolution": 16_385}),
        serde_json::json!({"maxSplats": 100_000_001}),
        serde_json::json!({"maxFeatures": 65_537}),
        serde_json::json!({"matching": "arbitrary"}),
        serde_json::json!({"path": "outside"}),
        serde_json::json!({"flags": ["--raw"]}),
    ] {
        assert!(
            !serde_json::from_value::<StageOverrides>(invalid).is_ok_and(|v| v.validate().is_ok())
        );
    }

    let mut f = fixture(CompletedStep::Masks);
    let original = artifacts::candidate_recipe_identity(&f.state).unwrap();
    let receipt = WaitingCheckpoint::from_state(&f.state, CompletedStep::Masks).unwrap();
    let inputs = f.state.inputs.as_mut().unwrap();
    assert!(serde_json::to_value(&*inputs)
        .unwrap()
        .get("stageControl")
        .is_none());
    inputs
        .stage_control
        .get_or_insert_with(Default::default)
        .waiting = Some(receipt);
    assert_eq!(
        artifacts::candidate_recipe_identity(&f.state).unwrap(),
        original
    );
    f.state
        .inputs
        .as_mut()
        .unwrap()
        .stage_control
        .as_deref_mut()
        .unwrap()
        .overrides = patch;
    let configured = artifacts::candidate_recipe_identity(&f.state).unwrap();
    assert_ne!(configured, original);
    stage_control::clear_waiting(&mut f.state);
    assert_eq!(
        artifacts::candidate_recipe_identity(&f.state).unwrap(),
        configured
    );
}

#[tokio::test]
async fn waiting_reconstruction_stops_before_any_training_work() {
    let mut f = fixture(CompletedStep::Reconstruction);
    seal(&f.paths, &mut f.state).await;
    let model = f.paths.colmap.join("authoritative");
    let report = ReconstructionValidator::validate_with_input_images(3, &model).unwrap();
    let runner = runner(Some("reconstruction"), CancellationToken::new());
    let result = Box::pin(runner.run_inputs_after_reconstruction(
        &f.manager,
        &f.paths,
        &mut f.metadata,
        f.state,
        &acceleration(),
        model,
        report,
        None,
    ))
    .await;
    assert!(matches!(result, Err(SplatError::StageStopped(name)) if name == "reconstruction"));
    let saved = f.manager.read_state(&f.paths.state).await.unwrap();
    assert_eq!(
        stage_control::waiting_step(&saved),
        Some(CompletedStep::Reconstruction)
    );
    assert!(saved.brush_training.resolved.is_none() && !saved.brush_complete);
    assert_eq!(fs::read_dir(&f.paths.brush).unwrap().count(), 0);
    let original = stage_control::list_candidates(&f.paths.project)
        .await
        .unwrap();
    assert_eq!(original.active, f.paths.id);
    assert_eq!(original.revision, 0);
    assert_eq!(original.candidates[0].registered_images, 2);
}

/// The second reconstruction has a different world frame. Looking at the
/// selected UUID alone would not detect the trainer still reading A.
async fn with_alternative() -> (Fixture, ProjectPaths, Uuid) {
    with_alternative_for(None).await
}

async fn with_alternative_for(foreground: Option<bool>) -> (Fixture, ProjectPaths, Uuid) {
    let mut f = fixture(CompletedStep::Reconstruction);
    seal(&f.paths, &mut f.state).await;
    stop(&mut f, CompletedStep::Reconstruction).await;
    let correction = foreground.map(|role| corrections::correction(&f.paths, role));
    append_fixture_candidate(f, correction).await
}

async fn append_fixture_candidate(
    f: Fixture,
    correction: Option<stage_control::MaskCorrection>,
) -> (Fixture, ProjectPaths, Uuid) {
    let cancel = CancellationToken::new();
    let workspace = Workspace::open(&f.paths.project).await.unwrap();
    workspace.require_waiting().unwrap();
    let original = workspace.verified_active(&cancel).await.unwrap();
    let id = Uuid::new_v4();
    let mut state = f.state.clone();
    let control = state
        .inputs
        .as_mut()
        .unwrap()
        .stage_control
        .as_deref_mut()
        .unwrap();
    control.selected = Some(id);
    control.waiting = None;
    control.overrides.matching = Some(ImageMatchingStrategy::Sequential);
    let mut alternative = f.paths.clone();
    alternative.colmap = stage_control::colmap_dir(&alternative.project, state.inputs.as_ref());
    fs::create_dir(&alternative.colmap).unwrap();
    if let Some(correction) = correction {
        let correction =
            stage_control::correction::validate(&f.paths, &f.state, &original, correction, &cancel)
                .unwrap();
        stage_control::correction::prepare(
            &f.paths,
            &mut alternative,
            &mut state,
            &original,
            correction,
            &cancel,
        )
        .unwrap();
        state.actual_transparency =
            stage_control::correction_binding(&state).map(|b| !b.foreground);
    }
    fs::copy(
        f.paths.colmap.join("database.db"),
        alternative.colmap.join("database.db"),
    )
    .unwrap();
    let mut model = read_model(&f.paths.colmap.join("authoritative")).unwrap();
    if let Some(binding) = stage_control::correction_binding(&state) {
        rusqlite::Connection::open(alternative.colmap.join("database.db"))
            .unwrap()
            .execute(
                "UPDATE images SET name=?1 WHERE name=?2",
                [&binding.prepared_view, &binding.view],
            )
            .unwrap();
        for image in &mut model.images {
            if image.pose.name == binding.view {
                image.pose.name.clone_from(&binding.prepared_view);
            }
        }
    }
    for image in &mut model.images {
        image.pose.tvec[0] = -2.;
    }
    model.points[0].xyz[0] += 2.;
    model
        .write(&alternative.colmap.join("authoritative"))
        .unwrap();
    artifacts::record_collection_artifacts(&alternative, &mut state, None).unwrap();
    seal(&alternative, &mut state).await;
    let receipt = WaitingCheckpoint::from_state(&state, CompletedStep::Reconstruction).unwrap();
    state
        .inputs
        .as_mut()
        .unwrap()
        .stage_control
        .as_deref_mut()
        .unwrap()
        .waiting = Some(receipt);
    let info = workspace
        .append(original, &state, id, &cancel)
        .await
        .unwrap();
    assert_eq!((info.status.as_str(), info.revision), ("candidate", 1));
    (f, alternative, id)
}

#[tokio::test]
async fn adopting_b_changes_the_actual_training_inputs_without_starting_or_rebuilding() {
    let (f, alternative, id) = with_alternative().await;
    let project = &f.paths.project;
    let before = stage_control::list_candidates(project).await.unwrap();
    assert_eq!(before.active, f.paths.id);
    assert_eq!(before.candidates.len(), 2);
    assert!(before.candidates.iter().all(|c| c.registered.is_empty()));
    let b = stage_control::inspect_candidate(project, id).await.unwrap();
    assert_eq!(b.features_identity, before.candidates[0].features_identity);
    assert_ne!(b.artifact_identity, before.candidates[0].artifact_identity);
    assert_eq!(b.unregistered, ["unregistered.png"]);
    assert_eq!(
        (b.registered_images, b.input_images, b.points_3d),
        (2, 3, 1)
    );
    assert!(b.registered.iter().all(|view| view.center == [2., 0., 0.]));
    assert_eq!(
        b.overrides.matching,
        Some(ImageMatchingStrategy::Sequential)
    );
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(matches!(
        stage_control::decide_candidate(project, id, 1, true, cancelled).await,
        Err(SplatError::Cancelled)
    ));
    let cancel = CancellationToken::new();
    let adopted = stage_control::decide_candidate(project, id, 1, true, cancel.clone())
        .await
        .unwrap();
    assert_eq!((adopted.status.as_str(), adopted.revision), ("active", 2));
    assert!(matches!(
        stage_control::decide_candidate(project, f.paths.id, 1, true, cancel.clone()).await,
        Err(SplatError::Process(code)) if code == "STALE_REVISION"
    ));
    assert!(
        stage_control::decide_candidate(project, id, 2, false, cancel.clone())
            .await
            .is_err()
    );
    let mut reopened = Workspace::open(project).await.unwrap();
    reopened.require_waiting().unwrap();
    assert_eq!(reopened.paths.colmap, alternative.colmap);
    let authoritative =
        insv_scale::recorded_model(project, reopened.state.inputs.as_ref().unwrap()).unwrap();
    assert_eq!(authoritative, alternative.colmap.join("authoritative"));
    let source = reshoot_reconstruction(
        project,
        &f.paths.frames,
        &reopened.metadata,
        &reopened.state,
    )
    .await
    .unwrap();
    assert_eq!(source.model, authoritative);
    assert_eq!(source.report.registered_images, 2);
    let configured = runner(None, CancellationToken::new()).with_stage_overrides(StageOverrides {
        training_steps: Some(2_000),
        ..Default::default()
    });
    configured
        .apply_waiting_overrides(&reopened.paths, &mut reopened.state)
        .await
        .unwrap();
    let effective = stage_control::overrides(&reopened.state);
    assert_eq!(effective.training_steps, Some(2_000));
    assert_eq!(effective.matching, Some(ImageMatchingStrategy::Sequential));
    assert_eq!(
        reopened.state.artifact_manifests.entries["reconstruction"].artifact_identity,
        b.artifact_identity
    );
    let resume = ArtifactRecorder::default()
        .resume_training(&reopened.paths, &reopened.state, None, cancel)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resume.model, authoritative);
    assert_eq!(read_model(&resume.model).unwrap().points[0].xyz[0], 2.);
    assert_eq!(
        read_model(&f.paths.colmap.join("authoritative"))
            .unwrap()
            .points[0]
            .xyz[0],
        0.
    );
    assert!(resume.dataset.is_none());
    assert_eq!(
        next_action(
            &reopened.state,
            Readiness {
                reconstruction: true,
                ..Default::default()
            }
        ),
        GenerationAction::PrepareTraining
    );
    assert_eq!(fs::read_dir(&f.paths.brush).unwrap().count(), 0);
    let late = runner(None, CancellationToken::new()).with_stage_overrides(StageOverrides {
        matching: Some(ImageMatchingStrategy::Exhaustive),
        ..Default::default()
    });
    assert!(
        matches!(late.apply_waiting_overrides(&reopened.paths, &mut reopened.state).await,
        Err(SplatError::LockedStage { stage: "reconstruction", conflicts, allowed, can_derive: true })
            if conflicts == ["--matching"] && allowed.contains(&"--steps"))
    );
}

#[tokio::test]
async fn corrupt_candidate_does_not_move_the_pointer_and_rejection_preserves_files() {
    let (f, alternative, id) = with_alternative().await;
    let project = &f.paths.project;
    let before = fs::read(&f.paths.state).unwrap();
    let model = alternative.colmap.join("authoritative/cameras.bin");
    fs::write(&model, b"broken camera").unwrap();
    assert!(stage_control::inspect_candidate(project, id).await.is_err());
    assert!(
        stage_control::decide_candidate(project, id, 1, true, CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(fs::read(&f.paths.state).unwrap(), before);
    let rejected = stage_control::decide_candidate(project, id, 1, false, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(rejected.status, "rejected");
    assert_eq!(
        stage_control::list_candidates(project)
            .await
            .unwrap()
            .active,
        f.paths.id
    );
    assert!(
        stage_control::decide_candidate(project, id, 2, true, CancellationToken::new())
            .await
            .is_err()
    );
    assert!(model.exists());
    assert!(stage_control::inspect_candidate(project, f.paths.id)
        .await
        .is_ok());
}

#[tokio::test]
async fn competing_decisions_can_commit_a_revision_only_once() {
    let (f, _, id) = with_alternative().await;
    let project = &f.paths.project;
    let (adopt, reject) = tokio::join!(
        stage_control::decide_candidate(project, id, 1, true, CancellationToken::new()),
        stage_control::decide_candidate(project, id, 1, false, CancellationToken::new()),
    );
    assert_ne!(adopt.is_ok(), reject.is_ok());
    let list = stage_control::list_candidates(project).await.unwrap();
    assert_eq!(list.revision, 2);
    assert_eq!(list.active, if adopt.is_ok() { id } else { f.paths.id });
}

#[test]
fn changing_the_matcher_only_clears_pairs_in_a_verified_private_database() {
    let f = fixture(CompletedStep::Matching);
    let source = f.paths.colmap.join("database.db");
    let target = f.paths.work.join("copied.db");
    let cancel = CancellationToken::new();
    rusqlite::Connection::open(&source)
        .unwrap()
        .execute_batch(
            "INSERT INTO matches VALUES(10737418277,1,2,X'0000000000000000');
         INSERT INTO two_view_geometries SELECT * FROM matches;",
        )
        .unwrap();
    let digest = colmap::sfm_identity::file_hash(&source, &cancel).unwrap();
    reconstruction_candidates::copy_features(&source, &target, &digest, false, &cancel).unwrap();
    assert_eq!(
        colmap::sfm_identity::file_hash(&source, &cancel).unwrap(),
        digest
    );
    let copy = rusqlite::Connection::open(&target).unwrap();
    let counts = copy
        .query_row(
            "SELECT (SELECT count(*) FROM keypoints),(SELECT count(*) FROM descriptors),
                (SELECT count(*) FROM matches),(SELECT count(*) FROM two_view_geometries)",
            [],
            |row| Ok([row.get::<_, i64>(0)?, row.get(1)?, row.get(2)?, row.get(3)?]),
        )
        .unwrap();
    assert_eq!(counts, [3, 3, 0, 0]);
    assert!(
        reconstruction_candidates::copy_features(&source, &source, &digest, false, &cancel)
            .is_err()
    );
    assert!(reconstruction_candidates::copy_features(
        &source,
        &f.paths.work.join("wrong.db"),
        "wrong",
        false,
        &cancel,
    )
    .is_err());
    assert_eq!(
        colmap::sfm_identity::file_hash(&source, &cancel).unwrap(),
        digest
    );
}
