//! Synthetic, local fixtures only. No Tauri runtime, global catalog or native engines.
use super::*;
use crate::desktop::artifacts::{ArtifactProject, NewArtifact};
use std::fs;
use tokio_util::sync::CancellationToken;

mod training;

fn wire(path: &Path) -> Value {
    json!({
        "input":path, "name":"分步试验", "sfm":"flashsfm", "trainer":"instantgs",
        "quality":"balanced", "gpu":"local-device",
        "sfmArgs":"--opt-pp", "trainerArgs":"--iterations 1000",
        "acceptSmallImageWarning":true,
    })
}

fn request(path: &Path) -> EngineProject {
    serde_json::from_value(wire(path)).unwrap()
}

fn directory() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    (temp, root)
}

#[test]
fn deep_project_preserves_room_for_the_colmap_sqlite_journal() {
    // A 171-character project path reproduced a feature_extractor failure
    // with the previous full-UUID engine directory.
    let root = PathBuf::from("x".repeat(171));
    let operation = Uuid::new_v4();
    let staged = paths::run_directory(&root, operation)
        .join(".ooo-XXXXXX")
        .join("output")
        .join(".sfm-db-XXXXXX")
        .join("database.db-journal");
    assert!(staged.to_string_lossy().encode_utf16().count() < 260);
    assert_ne!(
        paths::run_directory(&root, operation),
        paths::run_directory(&root, Uuid::from_u128(operation.as_u128() ^ 1))
    );
}

#[test]
fn request_rejects_ambiguous_projects_and_hidden_inputs() {
    let (_temp, root) = directory();
    let original = wire(&root);
    let parsed = EngineProject::mcp(original.clone()).unwrap();
    parsed.validate().unwrap();
    assert!(EngineProject::mcp(json!([])).is_err());
    for (key, value) in [
        ("input", json!("relative")),
        ("name", json!(" ")),
        ("name", json!("ok\nbad")),
        ("sfm", json!("vggt")),
        ("trainer", json!("InstantGS")),
        ("matching", json!("auto")),
        ("quality", json!("debug")),
        ("frameSamplingFps", json!(0.099)),
        ("gpu", json!(" \t")),
        ("projectId", json!(Uuid::new_v4())),
        ("fromArtifact", json!(Uuid::new_v4())),
        ("expectedArtifactId", json!(Uuid::new_v4())),
        ("projectsRoot", json!("relative")),
        ("output", json!(root)),
        ("inputManifest", json!(root)),
        ("masks", json!([])),
        ("sfm_args", json!("--opt-pp")),
        ("sfm_quality", json!("fast")),
        ("acceptSmallImageWarning", json!("true")),
    ] {
        let mut bad = original.clone();
        bad[key] = value;
        if let Ok(parsed) = serde_json::from_value::<EngineProject>(bad) {
            assert!(parsed.validate().is_err(), "allowed {key}");
        }
    }
    for key in [
        "projectsRoot",
        "projectId",
        "fromArtifact",
        "expectedArtifactId",
        "sfmQuality",
        "output",
    ] {
        let mut remote = original.clone();
        remote[key] = Value::Null;
        assert!(EngineProject::mcp(remote).is_err());
    }
    let mut req = request(&root);
    req.sfm = Sfm::Colmap;
    assert!(req.validate().is_err());
    req.sfm_args = None;
    req.validate().unwrap();
    req.trainer = Trainer::Brush;
    assert!(req.validate().is_err());
    req.trainer_args = None;
    req.validate().unwrap();
    req.sfm = Sfm::Flash;
    req.project_id = Some(Uuid::nil());
    req.from_artifact = Some(Uuid::new_v4());
    assert!(req.validate().is_err());
}

#[test]
fn desktop_colmap_and_brush_can_use_independent_presets_without_changing_mcp() {
    let (_temp, root) = directory();
    let mut data = json!({
        "input": root, "name": "测试", "sfm": "colmap", "trainer": "brush",
        "quality": "fast"
    });
    assert!(EngineProject::mcp(data.clone()).is_err());
    data["sfmQuality"] = json!("high");
    let req: EngineProject = serde_json::from_value(data.clone()).unwrap();
    req.validate().unwrap();
    let project = Uuid::new_v4();
    let command = |stage, upstream| req.command(stage, project, root.join("out"), true, upstream);
    let Commands::Extract { quality, .. } = command(Stage::Extract, None).command else {
        panic!()
    };
    assert_eq!(quality, Quality::Fast);
    for upstream in [None, Some(Uuid::new_v4())] {
        let Commands::Sfm(sfm) = command(Stage::Sfm, upstream).command else {
            panic!()
        };
        assert_eq!(sfm.quality, Some(Quality::High));
        assert_eq!(sfm.matching, Some(steps::Matching::Sequential));
        assert!(sfm.engine.is_none() && sfm.engine_args.is_none());
    }
    let Commands::Train(train) = command(Stage::Train, Some(Uuid::new_v4())).command else {
        panic!()
    };
    assert_eq!(train.quality, Some(Quality::Fast));
    assert!(train.engine.is_none() && train.engine_args.is_none());

    data["trainer"] = json!("instantgs");
    assert!(EngineProject::mcp(data.clone()).is_err());
    data["sfmQuality"] = Value::Null;
    assert!(EngineProject::mcp(data.clone()).is_err());
    data.as_object_mut().unwrap().remove("sfmQuality");
    EngineProject::mcp(data.clone())
        .unwrap()
        .validate()
        .unwrap();
    data["sfmQuality"] = json!("invalid");
    assert!(serde_json::from_value::<EngineProject>(data.clone()).is_err());
    data["sfmQuality"] = json!("balanced");
    for sfm in ["flashsfm", "vggt-mu"] {
        data["sfm"] = json!(sfm);
        let request: EngineProject = serde_json::from_value(data.clone()).unwrap();
        assert!(request.validate().is_err());
    }
}

#[test]
fn optional_reconstruction_never_ignores_an_explicit_matching_strategy() {
    let (_temp, root) = directory();
    let mut req = request(&root);
    req.matching = Some(steps::Matching::Exhaustive);
    assert!(req.validate().is_err());
    req.sfm = Sfm::VggtMu;
    req.sfm_args = None;
    req.validate().unwrap();
    req.matching = Some(steps::Matching::Sequential);
    assert!(req.validate().is_err());
    req.sfm = Sfm::Colmap;
    req.validate().unwrap();
}

#[test]
fn pending_recipes_are_checked_in_execution_order_for_photos_and_video() {
    let (_temp, root) = directory();
    let mut req = request(&root);
    req.trainer_args = Some("--iterations 750".into());
    for first in [Stage::Extract, Stage::Sfm] {
        req.sfm_args = Some("--max-features 512 --max-matches 516".into());
        let error = req.validate_stage_options(first).unwrap_err();
        assert_eq!(error.code, "INVALID_ARGUMENT");
        assert_eq!(
            error.details.unwrap(),
            json!({"field":"sfmArgs","engine":"flashsfm"})
        );
        assert!(error.message.contains("sfmArgs"));
        assert!(error.message.contains("--max-matches"));
        req.sfm_args = Some("--max-features 512 --max-matches 512".into());
        let error = req.validate_stage_options(first).unwrap_err();
        assert_eq!(error.code, "INVALID_ARGUMENT");
        assert_eq!(
            error.details.unwrap(),
            json!({"field":"trainerArgs","engine":"instantgs"})
        );
        assert!(error.message.contains("trainerArgs"));
        assert!(error.message.contains("--iterations 1000"));
    }
    req.sfm = Sfm::Colmap;
    req.sfm_args = None;
    req.trainer = Trainer::Brush;
    req.trainer_args = None;
    req.validate_stage_options(Stage::Extract).unwrap();
}

#[test]
fn desktop_tuning_stays_local_to_the_selected_builtin_stage() {
    let (_temp, root) = directory();
    let project = Uuid::new_v4();
    let mut data = json!({
        "input":root, "name":"图像", "sfm":"colmap", "trainer":"brush",
        "quality":"balanced", "sfmQuality":"high",
        "colmapTuning":{"maxFeatures":12345,"maxImageSize":2200},
        "brushTuning":{"steps":4321,"maxResolution":1800},
    });
    let req: EngineProject = serde_json::from_value(data.clone()).unwrap();
    req.validate().unwrap();
    let Commands::Sfm(sfm) = req
        .command(Stage::Sfm, project, root.clone(), false, None)
        .command
    else {
        panic!()
    };
    assert_eq!(
        (sfm.max_features, sfm.max_image_size),
        (Some(12345), Some(2200))
    );
    let Commands::Train(train) = req
        .command(Stage::Train, project, root.clone(), false, None)
        .command
    else {
        panic!()
    };
    assert_eq!(
        (train.steps.unwrap().get(), train.max_resolution),
        (4321, Some(1800))
    );
    for (key, value) in [
        ("sfm", json!("flashsfm")),
        ("trainer", json!("instantgs")),
        ("colmapTuning", json!({"maxFeatures":65537})),
        ("colmapTuning", json!({"maxImageSize":0})),
        ("brushTuning", json!({"maxResolution":16385})),
        ("brushTuning", json!({"steps":1000001})),
        ("brushTuning", json!({"maxFeatures":111})),
    ] {
        let mut invalid = data.clone();
        invalid[key] = value;
        assert!(
            !serde_json::from_value::<EngineProject>(invalid).is_ok_and(|r| r.validate().is_ok())
        );
    }
    for key in ["colmapTuning", "brushTuning"] {
        data = wire(&root);
        data[key] = Value::Null;
        assert!(EngineProject::mcp(data.clone()).is_err());
    }
}

#[test]
fn commands_pass_only_effective_settings_and_depend_on_ids() {
    let (_temp, root) = directory();
    let project = Uuid::new_v4();
    let artifact = Uuid::new_v4();
    let output = root.join("new");
    let mut req = request(&root.join("input.mp4"));
    req.frame_sampling_fps = Some(6.5);
    let extract = req.command(Stage::Extract, project, output.clone(), true, None);
    assert_eq!(extract.work_kind(), Some("extract"));
    let Commands::Extract { input, policy, .. } = extract.command else {
        panic!()
    };
    assert_eq!(input, req.input);
    assert_eq!(policy.policy().unwrap().frame_sampling_fps, Some(6.5));
    for engine in ["flashsfm", "vggt-mu", "colmap"] {
        let mut data = wire(&root);
        data["sfm"] = json!(engine);
        if engine == "colmap" {
            data["matching"] = json!("exhaustive");
        }
        data["sfmArgs"] = match engine {
            "colmap" => Value::Null,
            "vggt-mu" => json!("--image-size 256"),
            _ => json!("--opt-pp"),
        };
        let req: EngineProject = serde_json::from_value(data).unwrap();
        req.validate().unwrap();
        let cli = req.command(Stage::Sfm, project, output.clone(), false, Some(artifact));
        assert_eq!(cli.from_artifact, Some(artifact));
        assert_eq!(cli.work_kind(), Some("sfm"));
        let Commands::Sfm(args) = cli.command else {
            panic!()
        };
        assert_eq!(args.project.project_id, Some(project));
        assert!(args.input.as_os_str().is_empty());
        assert_eq!(args.output, output);
        assert_eq!(args.gpu, req.gpu);
        assert_eq!(args.engine_args, req.sfm_args);
        let default = engine == "colmap";
        assert_eq!(args.engine.as_deref(), (!default).then_some(engine));
        assert_eq!(args.quality, default.then_some(req.quality));
        assert_eq!(args.matching, if default { req.matching } else { None });
    }
    for trainer in [Trainer::Instantgs, Trainer::Brush] {
        req.trainer = trainer;
        if trainer == Trainer::Brush {
            req.trainer_args = None;
        }
        let cli = req.command(Stage::Train, project, output.clone(), true, Some(artifact));
        assert_eq!(cli.work_kind(), Some("training"));
        assert_eq!(cli.from_artifact, Some(artifact));
        let Commands::Train(args) = cli.command else {
            panic!()
        };
        let default = trainer == Trainer::Brush;
        assert_eq!(args.engine.as_deref(), (!default).then_some("instantgs"));
        assert_eq!(args.engine_args, req.trainer_args);
        assert_eq!(args.quality, default.then_some(req.quality));
        assert!(args.steps.is_none() && args.input.as_os_str().is_empty());
        assert_eq!(args.gpu, req.gpu);
    }
}

#[test]
fn video_preflight_rejects_unsupported_projections_alpha_and_impossible_frame_counts() {
    let mut req = request(Path::new("clip.mov"));
    let mut info = crate::video::VideoInfo {
        duration: 5.0,
        width: 640,
        height: 480,
        fps: 24.0,
        total_frames: 120,
        codec: "h264".into(),
        rotation: 0,
        pixel_format: "yuv420p".into(),
        has_alpha: false,
    };
    let plain = json!({"streams":[{}]});
    req.check_video(&info, &plain, Stage::Extract).unwrap();
    for bad in [
        json!({"insvModel":"camera"}),
        json!({"streams":[{"side_data_list":[{"side_data_type":"Spherical Mapping","projection":"equirectangular"}]}]}),
        json!({"streams":[{"side_data_list":[{"side_data_type":"Stereo 3D","type":"top and bottom"}]}]}),
    ] {
        assert!(req.check_video(&info, &bad, Stage::Extract).is_err());
    }
    info.has_alpha = true;
    assert!(req.check_video(&info, &plain, Stage::Train).is_err());
    info.has_alpha = false;
    info.width = 960;
    assert!(req.check_video(&info, &plain, Stage::Extract).is_err());
    info.width = 640;
    req.sfm = Sfm::VggtMu;
    assert!(req.check_video(&info, &plain, Stage::Extract).is_err());
    req.frame_sampling_fps = Some(6.0);
    req.check_video(&info, &plain, Stage::Extract).unwrap();
    req.sfm = Sfm::Flash;
    info.total_frames = 2;
    info.duration = 2.0 / info.fps;
    assert!(req.check_video(&info, &plain, Stage::Extract).is_err());
}

#[test]
fn input_grants_cover_every_member_and_never_authorize_redirects_or_sidecars() {
    let (_temp, root) = directory();
    let photos = root.join("photos");
    fs::create_dir(&photos).unwrap();
    fs::write(photos.join("a.jpg"), b"file").unwrap();
    let access = InvocationAccess::restricted(vec![photos.clone()]);
    assert!(!paths::authorize(&photos, Some(&access)).unwrap());
    let video = root.join("clip.mp4");
    fs::write(&video, b"file").unwrap();
    assert_eq!(
        paths::authorize(&video, Some(&access)).unwrap_err().code,
        "PATH_NOT_AUTHORIZED"
    );
    assert!(paths::authorize(&video, None).unwrap());
    let insv = root.join("clip.INSV");
    fs::write(&insv, b"file").unwrap();
    assert!(paths::authorize(&insv, None).is_err());
    let sidecar = photos.join("masks");
    fs::create_dir(&sidecar).unwrap();
    assert!(paths::authorize(&photos, Some(&access)).is_err());
    fs::remove_dir(&sidecar).unwrap();
    let redirected = photos.join("b.jpg");
    #[cfg(windows)]
    let link = std::os::windows::fs::symlink_file(&video, &redirected);
    #[cfg(unix)]
    let link = std::os::unix::fs::symlink(&video, &redirected);
    if link.is_ok() {
        assert!(paths::authorize(&photos, Some(&access)).is_err());
        assert!(paths::authorize(&photos, None).is_err());
    }
}

#[tokio::test]
async fn workspace_uses_verified_roots_and_refuses_collisions() {
    let (_temp, root) = directory();
    let service = TaskService::at(root.join("desktop"));
    let input = root.join("input");
    let projects = root.join("projects");
    fs::create_dir(&input).unwrap();
    assert_eq!(
        paths::check_root(&projects, Some(&projects), &input).unwrap(),
        root
    );
    assert!(!projects.exists());
    assert!(paths::check_root(&projects, Some(&root), &input).is_err());
    assert!(paths::check_root(&input.join("nested"), None, &input).is_err());
    let sep = std::path::MAIN_SEPARATOR;
    let traversal = PathBuf::from(format!("{}{sep}..{sep}outside", root.display()));
    assert!(paths::check_root(&traversal, None, &input).is_err());
    fs::create_dir(&projects).unwrap();
    let project = paths::Project::new(
        Uuid::new_v4(),
        projects.clone(),
        Uuid::new_v4(),
        Some(root.clone()),
    );
    project.reserve(&service).await.unwrap();
    let first = project.output(Stage::Sfm);
    let next = project.output(Stage::Train);
    assert!(!first.exists() && !next.exists());
    assert_ne!(first, next);
    assert_eq!(first.parent(), next.parent());
    assert!(first.starts_with(&projects));
    fs::write(&first, b"preserve").unwrap();
    assert!(project.reserve(&service).await.is_err());
    assert_eq!(fs::read(&first).unwrap(), b"preserve");
    let retry = paths::Project::new(project.id, projects, Uuid::new_v4(), None);
    retry.reserve(&service).await.unwrap();
    assert_ne!(first.parent(), retry.output(Stage::Sfm).parent());
}

async fn pending(root: &Path, access: Option<InvocationAccess>) -> (Chain, Permit) {
    pending_stage(root, access, Stage::Extract).await
}

async fn pending_stage(
    root: &Path,
    access: Option<InvocationAccess>,
    stage: Stage,
) -> (Chain, Permit) {
    let service = TaskService::at(root.join("desktop"));
    let revision = service.control.check("gui", &Authority::default()).unwrap();
    let caller = Caller {
        auth: Authority {
            revision: Some(revision),
            listener: access.as_ref().map(|_| CancellationToken::new()),
            session: None,
        },
        access,
    };
    let permit = service
        .control
        .acquire(caller.source(), stage.kind(), &caller.auth)
        .unwrap();
    let input = root.join("clip.mp4");
    fs::write(&input, b"source").unwrap();
    let media = paths::Source::inspect(&input, caller.access.as_ref())
        .await
        .unwrap();
    let chain = Chain {
        service,
        caller,
        request: request(&input),
        project: paths::Project::new(Uuid::new_v4(), root.to_owned(), permit.id(), None),
        media,
    };
    (chain, permit)
}

async fn admitted(root: &Path, access: Option<InvocationAccess>) -> (Chain, Permit) {
    let (chain, permit) = pending(root, access).await;
    let receipt = chain.admit(&permit, Stage::Extract).await.unwrap();
    assert_eq!(
        receipt,
        json!({"operationId":permit.id(),"projectId":chain.project.id})
    );
    assert_eq!(
        chain.service.operations.views().await[0]["status"],
        "running"
    );
    (chain, permit)
}

async fn candidate(chain: &Chain, operation_id: Uuid, stage: &str, upstream: Option<Uuid>) -> Uuid {
    candidate_with_recipe(
        chain,
        operation_id,
        stage,
        upstream,
        json!({"engine":"flashsfm"}),
    )
    .await
}

async fn candidate_with_recipe(
    chain: &Chain,
    operation_id: Uuid,
    stage: &str,
    upstream: Option<Uuid>,
    requested: Value,
) -> Uuid {
    let store = &chain.service.operations.artifacts;
    let input = chain.request.input.clone();
    let pending = store
        .prepare(NewArtifact {
            operation_id,
            project: Some(ArtifactProject {
                project_id: chain.project.id,
                task_id: None,
                run_id: None,
                input_path: input.clone(),
            }),
            stage: stage.into(),
            inputs: if upstream.is_some() {
                vec![]
            } else {
                vec![input.clone()]
            },
            dependencies: upstream.into_iter().collect(),
            parameters: json!({"requested":requested}),
            engine: json!({"version":"test"}),
        })
        .await
        .unwrap();
    let output = input.parent().unwrap().join(operation_id.to_string());
    fs::create_dir(&output).unwrap();
    fs::write(output.join("result.bin"), stage.as_bytes()).unwrap();
    store.register(pending, output).await.unwrap().id
}

#[tokio::test]
async fn each_step_has_its_own_receipt_and_continuations_keep_the_original_source() {
    let (_temp, root) = directory();
    let (chain, first) = admitted(&root, None).await;
    let service = &chain.service;
    let revision = first.revision();
    let first_id = first.id();
    let id = candidate(&chain, first.id(), "extract", None).await;
    let (stage, second, extracted) = chain
        .advance(
            first,
            Stage::Extract,
            Ok(json!({"artifactId":id,"frameCount":30,"samplingFps":6.0})),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!((stage, extracted), (Stage::Sfm, id));
    assert_ne!(first_id, second.id());
    assert_eq!(second.revision(), revision);
    let second_id = second.id();
    let id = candidate(&chain, second.id(), "sfm", Some(extracted)).await;
    let (stage, third, reconstructed) = chain
        .advance(
            second,
            stage,
            Ok(json!({"artifactId":id,"actualParameters":{"maxFeatures":8192,"optPp":true}})),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!((stage, reconstructed), (Stage::Train, id));
    assert_ne!(second_id, third.id());
    assert_eq!(third.revision(), revision);
    let trained = candidate(&chain, third.id(), "training", Some(reconstructed)).await;
    let operation = third.id();
    let outcome = publication::publish_with(
        service,
        &third,
        chain.project.id,
        json!({"artifactId":trained,"output":"delivery","actualParameters":{"iterations":1000}}),
        async |_, artifact| {
            assert!(service.control.busy());
            assert_eq!(artifact.id, trained);
            let row = service.operations.get(operation).await?;
            assert_eq!(row["status"], "running");
            assert_eq!(row["fromArtifact"], json!(reconstructed));
            // Simulate a stop arriving just after the metadata commit.
            service.control.cancel(operation, revision)?;
            Ok(json!({"revision":artifact.revision + 1,"output":"private"}))
        },
    )
    .await;
    assert!(chain
        .advance(third, stage, outcome)
        .await
        .unwrap()
        .is_none());
    assert!(!service.control.busy());
    let result = service.operations.get(operation).await.unwrap()["result"].clone();
    assert_eq!(result["fromArtifact"], json!(reconstructed));
    assert_eq!(result["projectId"], json!(chain.project.id));
    assert_eq!(result["revision"], 2);
    assert_eq!(result["output"], "delivery");
    let rows = service.operations.views().await;
    assert_eq!(rows.len(), 3);
    for row in &rows {
        assert_eq!(row["status"], "completed");
        assert_eq!(row["projectId"], json!(chain.project.id));
        assert!(row["taskId"].is_null() && row["runId"].is_null());
        assert_eq!(row["source"], "gui");
        assert_eq!(row["manualGeneration"], true);
        assert_eq!(row["published"], row["kind"] == "training");
        match row["kind"].as_str().unwrap() {
            "extract" => {
                assert!(row["fromArtifact"].is_null());
                assert_eq!(row["engine"], "ffmpeg");
                assert_eq!(row["frameCount"], 30);
                assert_eq!(row["samplingFps"], 6.0);
            }
            "sfm" => {
                assert_eq!(row["fromArtifact"], json!(extracted));
                assert_eq!(row["engine"], "flashsfm");
                assert_eq!(row["engineParameters"]["maxFeatures"], 8192);
                assert_eq!(row["engineParameters"]["optPp"], true);
            }
            "training" => {
                assert_eq!(row["fromArtifact"], json!(reconstructed));
                assert_eq!(row["engine"], "instantgs");
                assert_eq!(row["engineParameters"]["iterations"], 1000);
                assert_eq!(row["trainingSteps"], 1000);
            }
            _ => panic!("unexpected operation"),
        }
    }
    let artifacts = &service.operations.artifacts;
    let mut resume = request(&chain.request.input);
    resume.project_id = Some(chain.project.id);
    let map = candidate(&chain, Uuid::new_v4(), "map", Some(extracted)).await;
    for (id, expected) in [
        (extracted, Stage::Sfm),
        (reconstructed, Stage::Train),
        (map, Stage::Train),
    ] {
        resume.from_artifact = Some(id);
        assert_eq!(resume.first_stage(service, true).await.unwrap(), expected);
    }
    resume.from_artifact = Some(trained);
    assert_eq!(
        resume.first_stage(service, true).await.unwrap_err().code,
        "MISSING_UPSTREAM"
    );
    resume.from_artifact = Some(reconstructed);
    resume.trainer = Trainer::Brush;
    resume.trainer_args = None;
    assert_eq!(
        resume.first_stage(service, true).await.unwrap(),
        Stage::Train
    );
    resume.sfm = Sfm::VggtMu;
    assert!(resume.first_stage(service, true).await.is_err());
    resume.sfm = Sfm::Colmap;
    assert!(resume.first_stage(service, true).await.is_err());
    resume.sfm = Sfm::Flash;
    resume.project_id = Some(Uuid::new_v4());
    assert_eq!(
        resume.first_stage(service, true).await.unwrap_err().code,
        "PROJECT_MISMATCH"
    );
    resume.project_id = Some(chain.project.id);
    resume.input = root.join("unrelated.mp4");
    fs::write(&resume.input, b"source").unwrap();
    assert_eq!(
        resume.first_stage(service, true).await.unwrap_err().code,
        "PROJECT_MISMATCH"
    );
    assert!(artifacts.resolve(reconstructed).await.is_ok());
    fs::write(&chain.request.input, b"changed").unwrap();
    assert_eq!(
        artifacts.resolve(reconstructed).await.unwrap_err().code,
        "INPUT_CHANGED"
    );
}

#[tokio::test]
async fn late_stop_or_handover_preserves_the_committed_step_but_never_launches_a_successor() {
    for handover in [false, true] {
        let (_temp, root) = directory();
        let (chain, lease) = admitted(&root, None).await;
        let control = &chain.service.control;
        if handover {
            control
                .transfer(true, lease.revision(), false, Some(lease.id()), None)
                .unwrap();
        } else {
            control.cancel(lease.id(), lease.revision()).unwrap();
        }
        let done = Ok(json!({"artifactId":Uuid::new_v4()}));
        assert!(chain
            .advance(lease, Stage::Extract, done)
            .await
            .unwrap()
            .is_none());
        assert!(!control.busy());
        let rows = chain.service.operations.views().await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["status"], "completed");
    }
}

#[tokio::test]
async fn a_replaced_mcp_listener_invalidates_the_original_grant_between_stages() {
    let (_temp, root) = directory();
    let access = InvocationAccess::restricted(vec![root.clone()]);
    let (chain, lease) = admitted(&root, Some(access)).await;
    chain.caller.check(&chain.service, &lease).unwrap();
    chain.caller.auth.listener.as_ref().unwrap().cancel();
    assert!(chain.caller.check(&chain.service, &lease).is_err());
    let done = Ok(json!({"artifactId":Uuid::new_v4()}));
    let error = chain
        .advance(lease, Stage::Extract, done)
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, "CONTROL_NOT_GRANTED");
    assert!(!chain.service.control.busy());
    let rows = chain.service.operations.views().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["source"], "mcp");
}

#[tokio::test]
async fn failure_is_recorded_against_the_exact_stage_before_the_slot_is_released() {
    let (_temp, root) = directory();
    let (chain, lease) = admitted(&root, None).await;
    let id = lease.id();
    let failed = Err(ServiceError::new("EXECUTION_FAILED", "fixture"));
    let error = chain
        .advance(lease, Stage::Extract, failed)
        .await
        .err()
        .unwrap();
    assert_eq!(error.details.unwrap()["operationId"], json!(id));
    assert!(!chain.service.control.busy());
    let reopened = TaskService::at(root.join("desktop"));
    reopened.operations.load(&reopened).await.unwrap();
    let rows = reopened.operations.views().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "failed");
    assert_eq!(rows[0]["projectId"], json!(chain.project.id));
    assert_eq!(rows[0]["error"], "fixture");
}

#[tokio::test]
async fn first_admission_waits_for_the_private_directory_and_persists_a_failed_reservation() {
    let (_temp, root) = directory();
    let (chain, permit) = pending(&root, None).await;
    let path = chain.project.output(Stage::Sfm);
    fs::create_dir(path.parent().unwrap()).unwrap();
    fs::write(&path, b"original").unwrap();
    let failed = chain.admit(&permit, Stage::Extract).await.unwrap_err();
    assert_eq!(failed.code, "OUTPUT_EXISTS");
    assert_eq!(failed.details.unwrap()["operationId"], json!(permit.id()));
    assert_eq!(fs::read(&path).unwrap(), b"original");
    assert_eq!(
        chain.service.operations.views().await[0]["status"],
        "failed"
    );
}

#[tokio::test]
async fn changed_allocation_root_records_failure_without_creating_a_workspace() {
    let (_temp, root) = directory();
    let (mut chain, permit) = pending(&root, None).await;
    chain.project = paths::Project::new(
        chain.project.id,
        root.clone(),
        permit.id(),
        Some(root.join("expected")),
    );
    let error = chain.admit(&permit, Stage::Extract).await.unwrap_err();
    assert_eq!(error.code, "PROJECT_ROOT_CHANGED");
    assert_eq!(error.details.unwrap()["projectId"], json!(chain.project.id));
    assert!(!chain
        .project
        .output(Stage::Extract)
        .parent()
        .unwrap()
        .exists());
    let rows = chain.service.operations.views().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["operationId"], json!(permit.id()));
    assert_eq!(rows[0]["status"], "failed");
}

#[tokio::test]
async fn invalid_engine_receipts_cannot_advance_without_an_artifact() {
    let (_temp, root) = directory();
    let (chain, permit) = admitted(&root, None).await;
    let error = chain
        .advance(
            permit,
            Stage::Extract,
            Ok(json!({"artifactId":Uuid::nil()})),
        )
        .await
        .err()
        .unwrap();
    assert_eq!(error.code, "ARTIFACT_INVALID");
    let rows = chain.service.operations.views().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["status"], "failed");
    assert!(!chain.service.control.busy());
}

#[tokio::test]
async fn photo_preflight_pins_membership_and_checks_the_downstream_rgb_requirement() {
    let (_temp, root) = directory();
    let photos = root.join("photos");
    fs::create_dir(&photos).unwrap();
    let service = TaskService::at(root.join("desktop"));
    let lease = service
        .control
        .acquire("gui", "sfm", &Authority::default())
        .unwrap();
    let grant = InvocationAccess::restricted(vec![photos.clone()]);
    let req = request(&photos);
    assert_eq!(req.first_stage(&service, false).await.unwrap(), Stage::Sfm);
    assert_eq!(
        req.first_stage(&service, true).await.unwrap(),
        Stage::Extract
    );
    image::RgbImage::new(64, 48)
        .save(photos.join("a.png"))
        .unwrap();
    let before = paths::Source::inspect(&photos, Some(&grant)).await.unwrap();
    assert!(!before.video);
    admission::check_training_colors(&photos, &lease)
        .await
        .unwrap();
    image::RgbaImage::new(64, 48)
        .save(photos.join("b.png"))
        .unwrap();
    let after = paths::Source::inspect(&photos, Some(&grant)).await.unwrap();
    assert!(before != after);
    assert_eq!(
        admission::check_training_colors(&photos, &lease)
            .await
            .unwrap_err()
            .code,
        "UNSUPPORTED_INPUT"
    );
    let extracted = root.join("extracted");
    fs::create_dir_all(extracted.join("images")).unwrap();
    image::GrayImage::new(64, 48)
        .save(extracted.join("images/frame.png"))
        .unwrap();
    assert_eq!(
        admission::check_training_colors(&extracted, &lease)
            .await
            .unwrap_err()
            .code,
        "UNSUPPORTED_INPUT"
    );
    assert!(service.operations.views().await.is_empty());
}
