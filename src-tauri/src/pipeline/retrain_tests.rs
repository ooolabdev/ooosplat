//! All registration, publication and artifact evidence is local to the fixture.
//! No desktop catalog, original media, installed engine or device is required.

use super::*;
use crate::{
    pipeline::{
        generation_policy::GenerationPolicy,
        inputs::{InputCheckpoint, InputSource, MaterialInput, SourceAdoption},
        publication::PublicationIdentity,
    },
    presets::{pipeline_optimization_config, resolve_brush_training_preset, Quality},
    project::{
        creation::{ProjectCreationIntent, ProjectCreationState},
        ProjectInputType, ProjectOutput,
    },
    reconstruction::direct_input,
    video::panorama::fingerprint,
};
use serde_json::json;

struct Fixture {
    _temp: TempDir,
    paths: ProjectPaths,
    state: PipelineStateFile,
    metadata: ProjectMetadata,
}

impl Fixture {
    async fn new(input_type: ProjectInputType) -> Self {
        let temp = crate::project::test_workspace();
        let paths = ProjectPaths::existing(Uuid::new_v4(), temp.path().join("project"));
        let root = paths.brush.join("dataset");
        let authority = paths.colmap.join("authoritative");
        let attempt = "collection-training-0";
        for dir in [
            &paths.frames,
            &paths.colmap_frames,
            &paths.masks,
            &paths.colmap,
            &paths.brush.join(attempt),
            &root.join("images"),
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        let (source, db) =
            direct_input::tests::legacy_shared_frames_fixture(&temp.path().join("sfm"));
        let names = ["normal.png", "second.png", "unregistered.png"].map(String::from);
        for name in &names {
            for dir in [&paths.frames, &paths.colmap_frames] {
                fs::copy(source.images.join(name), dir.join(name)).unwrap();
            }
        }
        let database = paths.colmap.join("database.db");
        fs::copy(db, &database).unwrap();
        rusqlite::Connection::open(&database).unwrap().execute_batch(
            "CREATE TABLE matches(pair_id INTEGER PRIMARY KEY,rows INTEGER,cols INTEGER,data BLOB);
             CREATE TABLE two_view_geometries(pair_id INTEGER PRIMARY KEY,rows INTEGER,cols INTEGER,data BLOB);"
        ).unwrap();
        let model = direct_input::read_model(&source.model).unwrap();
        model.write(&authority).unwrap();
        model.write(&root.join(MODEL)).unwrap();
        for name in &names[..2] {
            fs::copy(paths.frames.join(name), root.join("images").join(name)).unwrap();
        }
        let original = temp.path().join("missing-original");
        let item = MaterialInput {
            id: "source".into(),
            source: match input_type {
                ProjectInputType::Video => InputSource::Video {
                    path: original.with_extension("mp4"),
                },
                ProjectInputType::Images => InputSource::ImageFolder { path: original },
            },
            identity: Some("source-id".into()),
            projection: VideoProjection::Perspective,
            masks: None,
            image_matching_strategy: Default::default(),
            camera_relation: None,
            confirmed_small_images: true,
            confirmed_image_order: true,
            frame_removal_fps: None,
        };
        let mut inputs = InputCheckpoint::new(GenerationInputs::Materials { items: vec![item] });
        inputs.prepared = true;
        inputs.execution_plan = Some(ExecutionPlan::normal());
        inputs.sources.push(
            serde_json::from_value(json!({
                "id": "source", "identity": "source-id", "projection": "perspective",
                "names": names, "originals": [], "adopted": 2, "cameraIds": [7]
            }))
            .unwrap(),
        );
        if input_type == ProjectInputType::Video {
            inputs.sources[0].video = Some(
                serde_json::from_value(json!({
                    "duration": 1.0, "fps": 3.0, "totalFrames": 3, "width": 64,
                    "height": 48, "rotation": 0, "codec": "h264"
                }))
                .unwrap(),
            );
        }
        inputs.source_adoption.push(SourceAdoption {
            source_id: "source".into(),
            planned_frames: 3,
            prepared_frames: 3,
            registered_frames: 2,
            adopted: true,
            omitted_reason: None,
        });
        let task_id = Uuid::new_v4();
        let run_id = Uuid::new_v4();
        let mut state = PipelineStateFile::created_for(Quality::Balanced, input_type);
        state.creation = Some(ProjectCreationState {
            ready: true,
            intent: ProjectCreationIntent {
                project_id: paths.id,
                project_path: paths.project.clone(),
                task_id,
                intent_id: Uuid::new_v4(),
                creating_run_id: run_id,
                request_identity: "a".repeat(64),
                brush_execution_options: Some(Default::default()),
                ba_policy_version: None,
                camera_grouping_policy_version: None,
                ordinary_image_preparation_version: None,
            },
        });
        state.inputs = Some(inputs);
        state.configuration = Some((*pipeline_optimization_config()).clone());
        state.generation_policy = Some(GenerationPolicy::default().for_new_task());
        state.features_complete = true;
        state.matching_complete = true;
        state.reconstruction_complete = true;
        let recorder = ArtifactRecorder::default();
        let cancel = CancellationToken::new();
        recorder
            .record(&paths, &mut state, Some(run_id), &cancel)
            .await
            .unwrap();
        recorder
            .seal_registered_views(&paths, &mut state, names[..2].to_vec(), cancel.clone())
            .await
            .unwrap();
        let mut digest = Sha256::new();
        for name in BINARIES {
            digest.update(fingerprint(&authority.join(name)).unwrap());
        }
        let key = serde_json::to_string(&(
            "content-bound-dataset-v1",
            3,
            format!("{:x}", digest.finalize()),
            ArtifactRecorder::registered_pixel_proof(&state).unwrap(),
            &names,
            state.preset,
            video::panorama::CONVERSION_VERSION,
            true,
        ))
        .unwrap();
        fs::write(
            root.join(SIGNATURE),
            serde_json::to_vec(&json!([key, {
                "path": root, "has_erp": false, "derivation_version": 3,
                "reference": names[0], "max_edge": 64
            }]))
            .unwrap(),
        )
        .unwrap();
        state.inputs.as_mut().unwrap().reference_image = Some(names[0].clone());
        state.brush_training.dataset_identity = Some(key);
        // PrepareTraining seals its own checkpoint before the Brush candidate.
        // The recorder may only reuse that saved baseline after brush_complete.
        recorder
            .record(&paths, &mut state, Some(run_id), &cancel)
            .await
            .unwrap();
        state.brush_training.execution_options = Some(Default::default());
        state.brush_training.geometry = Some(geometry_supervision::rgb_checkpoint(
            state.configuration.as_ref().unwrap().geometry,
            true,
        ));
        state.brush_training.resolved = Some(resolve_brush_training_preset(
            state.preset,
            true,
            None,
            64,
            1,
        ));
        state.brush_training.initial_resolved = state.brush_training.resolved;
        let candidate = paths.brush.join(attempt).join("final.ply.tmp");
        let ply = b"ply\nformat binary_little_endian 1.0\nelement vertex 1\nproperty float x\nproperty float y\nproperty float z\nproperty float f_dc_0\nproperty float opacity\nproperty float scale_0\nproperty float rot_0\nend_header\n";
        let mut bytes = ply.to_vec();
        bytes.extend_from_slice(&[0; 28]);
        fs::write(&candidate, bytes).unwrap();
        state.brush_complete = true;
        recorder
            .record(&paths, &mut state, Some(run_id), &cancel)
            .await
            .unwrap();
        let transaction = paths.work.join(publication::TRANSACTION_FILE_NAME);
        let published = publication::publish_candidate(
            &paths.project,
            &transaction,
            &candidate,
            &paths.project.join("final.ply"),
            ProjectOutput {
                input_images: 3,
                registered_images: 2,
                registered_ratio: 2. / 3.,
                points_3d: 1,
                ..Default::default()
            },
            PublicationIdentity {
                attempt_id: attempt.into(),
                run_id: Some(run_id),
                configuration_identity: state
                    .generation_policy
                    .map(|p| format!("generation-policy-v{}", p.version)),
                ..Default::default()
            },
            &cancel,
        )
        .await
        .unwrap();
        publication::mark_project_views_reconciled(
            &paths.project,
            &transaction,
            published.transaction.transaction_id,
        )
        .await
        .unwrap();
        state.validated_output = Some(published.output.clone());
        state.stage = PipelineStage::Completed;
        let metadata = ProjectMetadata {
            id: paths.id,
            app_id: PROJECT_APP_ID.into(),
            project_path: paths.project.clone(),
            source_path: paths.source.clone(),
            workspace_task_id: Some(task_id),
            input_type,
            quality: state.preset,
            status: ProjectStatus::Completed,
            model: "final.ply".into(),
            completed_at: published.transaction.committed_at,
            output: Some(published.output),
            ..Default::default()
        };
        let fixture = Self {
            _temp: temp,
            paths,
            state,
            metadata,
        };
        fixture.persist();
        fixture
    }

    fn persist(&self) {
        fs::write(
            &self.paths.metadata,
            serde_json::to_vec(&self.metadata).unwrap(),
        )
        .unwrap();
        fs::write(&self.paths.state, serde_json::to_vec(&self.state).unwrap()).unwrap();
    }

    async fn read(&self) -> Result<Project> {
        Project::read(self.paths.clone(), CancellationToken::new()).await
    }
}

#[tokio::test]
async fn original_photo_and_video_receipts_stand_alone_and_survive_adoption() {
    let cancel = CancellationToken::new();
    for input_type in [ProjectInputType::Images, ProjectInputType::Video] {
        let mut f = Fixture::new(input_type).await;
        let original = f.paths.brush.join("dataset");
        fs::rename(&f.paths.frames, f.paths.work.join("unused-frames")).unwrap();
        fs::rename(&f.paths.colmap, f.paths.work.join("unused-colmap")).unwrap();
        let before = fs::read(&f.paths.state).unwrap();
        let p = f.read().await.unwrap();
        assert!(p.rgb_hint().unwrap());
        p.validate(None, &cancel).await.unwrap();
        let source = p.snapshot(&cancel).unwrap();
        assert!(source.instantgs);
        assert_eq!(source.registered, 2);
        assert_eq!(source.original_dataset, original);
        assert_eq!(source.dataset.parent(), Some(f.paths.work.as_path()));
        assert_eq!(
            source.identity,
            f.state.artifact_manifests.entries["trainingDataset"].artifact_identity
        );
        assert!(!source.dataset.join(SIGNATURE).exists());
        assert!(!source.dataset.join("images/unregistered.png").exists());
        assert!(original.join(SIGNATURE).is_file());
        let image = original.join("images/normal.png");
        let copied = source.dataset.join("images/normal.png");
        let expected = fs::read(&image).unwrap();
        assert_eq!(fs::read(&copied).unwrap(), expected);
        fs::write(&copied, b"private").unwrap();
        assert_eq!(fs::read(&image).unwrap(), expected);
        let version = Uuid::new_v4();
        let model = f.paths.project.join(format!("model-{version}/final.ply"));
        fs::create_dir(model.parent().unwrap()).unwrap();
        let mut bytes = fs::read(f.paths.project.join("final.ply")).unwrap();
        bytes.splice(4..4, b"comment adopted\n".iter().copied());
        fs::write(&model, bytes).unwrap();
        f.metadata.steps = Some(serde_json::from_value(json!({
            "standalone": false, "current": {
                "versionId": version, "artifactId": Uuid::new_v4(), "sha256": fingerprint(&model).unwrap(),
                "splatCount": 1, "fileSize": model.metadata().unwrap().len(), "completedAt": chrono::Utc::now()
            }
        })).unwrap());
        f.persist();
        let adopted = f.read().await.unwrap();
        adopted
            .validate(Some(&source.identity), &cancel)
            .await
            .unwrap();
        assert_eq!(adopted.dataset, original);
        assert_ne!(adopted.metadata.model, "final.ply");
        assert!(adopted.validate(Some("different"), &cancel).await.is_err());
        let temporary = source.dataset.clone();
        drop(source);
        assert!(!temporary.exists());
        assert_eq!(fs::read(&f.paths.state).unwrap(), before);
    }
}

#[tokio::test]
async fn changed_registered_bytes_fail_before_copy_during_copy_and_on_revalidation() {
    let f = Fixture::new(ProjectInputType::Images).await;
    let cancel = CancellationToken::new();
    let p = f.read().await.unwrap();
    p.validate(None, &cancel).await.unwrap();
    let count = || fs::read_dir(&f.paths.work).unwrap().count();
    let before = count();
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert_eq!(p.snapshot(&cancelled).unwrap_err().code, "CANCELLED");
    assert_eq!(
        p.validate(None, &cancelled).await.unwrap_err().code,
        "CANCELLED"
    );
    for relative in ["images/normal.png", "sparse/0/points3D.bin"] {
        let file = p.dataset.join(relative);
        let old = fs::read(&file).unwrap();
        let modified = file.metadata().unwrap().modified().unwrap();
        let replace = |bytes: &[u8]| {
            fs::write(&file, bytes).unwrap();
            File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(modified)
                .unwrap();
        };
        let mut changed = old.clone();
        *changed.last_mut().unwrap() ^= 1;
        replace(&changed);
        // The lightweight reader is intentionally not a content proof.
        let fresh = f.read().await.unwrap();
        assert!(fresh.validate(None, &cancel).await.is_err());
        assert!(fresh.validate(Some(p.identity()), &cancel).await.is_err());
        assert_eq!(p.snapshot(&cancel).unwrap_err().code, "INPUT_CHANGED");
        assert_eq!(count(), before);
        replace(&old);
    }
    f.read()
        .await
        .unwrap()
        .validate(Some(p.identity()), &cancel)
        .await
        .unwrap();
}

#[tokio::test]
async fn capability_explains_which_recipe_prevents_retraining() {
    let fixture = Fixture::new(ProjectInputType::Video).await;
    let mut masked = fixture.state.clone();
    masked.actual_transparency = Some(true);
    let mut panorama = fixture.state;
    panorama.video_projection = VideoProjection::Equirectangular;
    for (state, expected) in [(masked, "ALPHA_OR_MASK"), (panorama, "PANORAMA_OR_RIG")] {
        let err = check_recipe(&state).unwrap_err();
        assert_eq!(err.code, "UNSUPPORTED_INPUT");
        assert_eq!(err.details.unwrap()["restriction"], expected);
    }
}

#[tokio::test]
async fn incomplete_projects_changed_recipes_and_foreign_dependencies_are_rejected() {
    let mut f = Fixture::new(ProjectInputType::Video).await;
    let project = f.read().await.unwrap();
    let original = f.state.clone();
    let invalid: [fn(&mut PipelineStateFile); 10] = [
        |s| s.creation.as_mut().unwrap().ready = false,
        |s| s.creation.as_mut().unwrap().intent.project_id = Uuid::new_v4(),
        |s| s.stage = PipelineStage::TrainingSplats,
        |s| {
            s.brush_training
                .resolved
                .as_mut()
                .unwrap()
                .preset
                .total_steps += 1
        },
        |s| s.inputs.as_mut().unwrap().imported_reconstruction = true,
        |s| s.inputs.as_mut().unwrap().sources[0].projection = VideoProjection::Equirectangular,
        |s| {
            s.inputs.as_mut().unwrap().sources[0]
                .video
                .as_mut()
                .unwrap()
                .has_alpha = true
        },
        |s| {
            s.inputs
                .as_mut()
                .unwrap()
                .mask_bindings
                .insert("source".into(), "mask".into());
        },
        |s| {
            s.brush_training
                .geometry
                .as_mut()
                .unwrap()
                .effective
                .post_cull = true
        },
        |s| s.validated_output.as_mut().unwrap().registered_images = 99,
    ];
    for mutate in invalid {
        f.state = original.clone();
        mutate(&mut f.state);
        f.persist();
        assert!(f.read().await.is_err());
    }
    f.state = original;
    f.persist();
    for sidecar in [
        "init.ply",
        "masks",
        "foreground_masks",
        "depths",
        "geometry.json",
        "sparse/0/images.txt",
        "images/unregistered.png",
    ] {
        let path = project.dataset.join(sidecar);
        fs::write(&path, b"unexpected").unwrap();
        assert!(f.read().await.is_err());
        fs::remove_file(&path).unwrap();
    }
    let signature = project.dataset.join(SIGNATURE);
    let mut receipt: Value = serde_json::from_slice(&fs::read(&signature).unwrap()).unwrap();
    receipt[1]["path"] = json!(f.paths.frames);
    fs::write(signature, serde_json::to_vec(&receipt).unwrap()).unwrap();
    assert!(f.read().await.is_err());
}

#[tokio::test]
async fn only_a_completed_native_publication_can_authorize_the_original_dataset() {
    let mut f = Fixture::new(ProjectInputType::Images).await;
    let metadata = f.metadata.clone();
    f.metadata.status = ProjectStatus::Interrupted;
    f.persist();
    assert!(f.read().await.is_err());
    f.metadata = metadata.clone();
    f.metadata.steps = Some(serde_json::from_value(json!({"standalone": true})).unwrap());
    f.persist();
    assert!(f.read().await.is_err());
    f.metadata = metadata.clone();
    f.metadata.imported = Some(
        serde_json::from_value(json!({
            "sourceModelPath": f._temp.path().join("foreign.ply"), "sourceFormat": "ply",
            "sourceFingerprint": {"sha256": "0".repeat(64), "fileSize": 100}
        }))
        .unwrap(),
    );
    f.persist();
    assert!(f.read().await.is_err());
    f.metadata = metadata;
    f.persist();
    let tx = f.paths.work.join(publication::TRANSACTION_FILE_NAME);
    let original = fs::read(&tx).unwrap();
    let mut saved: PublicationTransaction = serde_json::from_slice(&original).unwrap();
    saved.phase = PublicationPhase::Prepared;
    fs::write(&tx, serde_json::to_vec(&saved).unwrap()).unwrap();
    assert!(f.read().await.is_err());
    fs::write(&tx, original).unwrap();
    let ply = f.paths.project.join("final.ply");
    let mut bytes = fs::read(&ply).unwrap();
    // Same header fields and file length, but no longer the committed payload.
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&ply, bytes).unwrap();
    let p = f.read().await.unwrap();
    assert!(p.validate(None, &CancellationToken::new()).await.is_err());
}

#[tokio::test]
async fn redirected_registered_views_cannot_inherit_project_ownership() {
    let f = Fixture::new(ProjectInputType::Images).await;
    let project = f.read().await.unwrap();
    let path = project.dataset.join("images/normal.png");
    let outside = f._temp.path().join("outside.png");
    fs::rename(&path, &outside).unwrap();
    #[cfg(windows)]
    if let Err(error) = std::os::windows::fs::symlink_file(&outside, &path) {
        assert!(
            error.raw_os_error() == Some(1314)
                || error.kind() == std::io::ErrorKind::PermissionDenied
        );
        return;
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &path).unwrap();
    assert!(f.read().await.is_err());
    assert!(project.snapshot(&CancellationToken::new()).is_err());
}

#[test]
fn desktop_accepts_opaque_grayscale_only_for_brush_and_rejects_opaque_alpha() {
    let temp = crate::project::test_workspace();
    let source = direct_input::tests::fixture(temp.path(), false);
    fs::create_dir(temp.path().join("sparse")).unwrap();
    fs::rename(source.model, temp.path().join(MODEL)).unwrap();
    let file = source.images.join("normal.png");
    let cancel = CancellationToken::new();
    image::GrayImage::new(64, 48).save(&file).unwrap();
    assert!(!steps::retrain_image_is_rgb(&file).unwrap());
    assert_eq!(
        steps::inspect_retrain_dataset(temp.path(), &cancel).unwrap(),
        (2, false)
    );
    image::RgbaImage::from_pixel(64, 48, image::Rgba([1, 2, 3, 255]))
        .save(&file)
        .unwrap();
    assert!(steps::retrain_image_is_rgb(&file).is_err());
    assert!(steps::inspect_retrain_dataset(temp.path(), &cancel).is_err());
}
