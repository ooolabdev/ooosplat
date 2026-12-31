use super::*;
use crate::desktop::artifacts::{Delivery, NewArtifact};
use std::{fs, future::Future, task::Poll};

#[tokio::test]
async fn independent_admission_requires_project_before_any_journal_or_launch() {
    let dir = tempfile::tempdir().unwrap();
    let service = TaskService::at(dir.path().to_owned());
    let store = &service.operations;
    let auth = Authority::default();
    for project in [None, Some(Uuid::nil())] {
        let Admission::New(lease, pending) = store
            .admit(&service, &auth, "extract", "same", "same".into())
            .await
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(
            store.running(pending, project).await.unwrap_err().code,
            "PROJECT_REQUIRED"
        );
        assert!(store.views().await.is_empty());
        assert!(!store.root.exists());
        drop(lease);
    }
}

#[tokio::test]
async fn rejected_generation_before_project_creation_only_keeps_its_replay_guard() {
    let dir = tempfile::tempdir().unwrap();
    let service = TaskService::at(dir.path().to_owned());
    let store = &service.operations;
    let auth = Authority::default();
    let Admission::New(lease, pending) = store
        .admit(&service, &auth, "generate", "replay", "plan".into())
        .await
        .unwrap()
    else {
        panic!()
    };
    store.running(pending, None).await.unwrap();
    assert!(store.views().await.is_empty());
    let failed = store
        .finish(
            lease.id(),
            Err(ServiceError::new("INVALID_ARGUMENT", "no project")),
        )
        .await
        .unwrap_err();
    drop(lease);
    assert!(store.views().await.is_empty());
    let replay = store
        .admit(&service, &auth, "generate", "replay", "plan".into())
        .await
        .err()
        .unwrap();
    assert_eq!(replay.code, failed.code);
    assert_eq!(replay.details, failed.details);
    assert!(store.views().await.is_empty());
}

#[tokio::test]
async fn standalone_training_reports_only_real_iterations_until_publication() {
    let dir = tempfile::tempdir().unwrap();
    let service = TaskService::at(dir.path().to_owned());
    let store = &service.operations;
    let Admission::New(lease, pending) = store
        .admit(
            &service,
            &Authority::default(),
            "training",
            "same",
            "same".into(),
        )
        .await
        .unwrap()
    else {
        panic!()
    };
    store.running(pending, Some(Uuid::new_v4())).await.unwrap();
    let observe = store.training_observer(&lease);
    let report = |line: &str| {
        observe(crate::process::ProcessUpdate::Line {
            stream: crate::process::ProcessStream::Stdout,
            line: line.into(),
        })
    };
    report("Training config: total_iters=100");
    assert!(store.views().await[0]["progress"].is_null());
    report("Training progress: iteration=68 total=100 lod=0");
    let view = &store.views().await[0];
    assert_eq!(view["progress"], 68.0);
    assert_eq!(view["current"], 68);
    report("Training progress: iteration=100 total=100 lod=0");
    assert_eq!(store.views().await[0]["progress"], 99.9);
    store
        .finish(lease.id(), Ok(json!({"actualParameters":{"steps":100}})))
        .await
        .unwrap();
    assert_eq!(store.views().await[0]["trainingSteps"], 100);
    report("Training progress: iteration=500 total=500 lod=1");
    assert_eq!(store.views().await[0]["progress"], 100.0);
    assert_eq!(store.views().await[0]["current"], 100);
}

#[tokio::test]
async fn a_late_cleanup_after_a_write_failure_restores_the_original_receipt() {
    let root = tempfile::tempdir().unwrap();
    let service = TaskService::at(root.path().to_owned());
    let store = &service.operations;
    let permit = service
        .control
        .acquire("gui", "export", &Authority::default())
        .unwrap();
    let id = permit.id();
    store
        .start_project(&permit, "gui", "export", Uuid::new_v4(), "PLY")
        .await
        .unwrap();
    // Simulate an unavailable journal without touching any real project.
    let held = root.path().join("held");
    fs::rename(&store.root, &held).unwrap();
    fs::write(&store.root, b"not a directory").unwrap();
    assert!(store.finish(id, Ok(json!({"fileSize":42}))).await.is_err());
    fs::remove_file(&store.root).unwrap();
    fs::rename(held, &store.root).unwrap();
    let receipt = store
        .finish(id, Err(ServiceError::new("CANCELLED", "late")))
        .await
        .unwrap();
    assert_eq!(receipt["result"]["fileSize"], 42);
    let restarted = TaskService::at(root.path().to_owned());
    restarted.operations.load(&restarted).await.unwrap();
    assert_eq!(restarted.operations.get(id).await.unwrap(), receipt);
}

#[tokio::test]
async fn manual_admission_cannot_wait_across_a_control_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let service = TaskService::at(dir.path().to_owned());
    let store = &service.operations;
    let held = store.rows.lock().await;
    let auth = Authority::default();
    let mut request =
        std::pin::pin!(store.admit(&service, &auth, "extract", "held", "same".into()));
    std::future::poll_fn(|cx| {
        assert!(request.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    let rev = service.control.check("cli", &auth).unwrap();
    service
        .control
        .transfer(true, rev, false, None, None)
        .unwrap();
    service
        .control
        .transfer(false, rev + 1, false, None, None)
        .unwrap();
    drop(held);
    assert!(matches!(request.await, Err(err) if err.code == "CONTROL_CHANGED"));
    assert!(store.views().await.is_empty());
}

#[tokio::test]
async fn only_manual_training_marks_the_verified_publication_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let service = TaskService::at(dir.path().to_owned());
    let store = &service.operations;
    for kind in ["sfm", "training"] {
        let lease = service
            .control
            .acquire("gui", kind, &Authority::default())
            .unwrap();
        let id = lease.id();
        store
            .start_project_from(&lease, "gui", kind, Uuid::new_v4(), kind, None)
            .await
            .unwrap();
        assert!(store.get(id).await.unwrap()["publicationStartedAt"].is_null());
        store.stage_delivery(id, &json!({})).await.unwrap();
        let staged = store.get(id).await.unwrap();
        assert_eq!(
            staged["publicationStartedAt"].is_string(),
            kind == "training"
        );
        assert_eq!(staged["published"], false);
        let receipt = store
            .finish(id, Ok(json!({"published":kind == "training"})))
            .await
            .unwrap();
        assert_eq!(
            receipt["publicationStartedAt"],
            staged["publicationStartedAt"]
        );
    }
}

#[tokio::test]
async fn interrupted_delivery_recovers_the_real_public_receipt_only_after_commit() {
    for mode in ["staged", "committed", "changed"] {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let service = TaskService::at(root.join("desktop"));
        let store = &service.operations;
        let auth = Authority::default();
        let Admission::New(lease, reservation) = store
            .admit(&service, &auth, "training", mode, "same".into())
            .await
            .unwrap()
        else {
            panic!("unexpected existing operation")
        };
        let id = lease.id();
        let project_id = Uuid::new_v4();
        store.running(reservation, Some(project_id)).await.unwrap();
        let input = root.join("input.png");
        fs::write(&input, "input").unwrap();
        let pending = store
            .artifacts
            .prepare(NewArtifact {
                operation_id: id,
                project: Some(crate::desktop::artifacts::ArtifactProject {
                    project_id,
                    task_id: None,
                    run_id: None,
                    input_path: input.clone(),
                }),
                stage: "training".into(),
                inputs: vec![input],
                dependencies: vec![],
                parameters: json!({"steps":500}),
                engine: json!({"version":"1.3"}),
            })
            .await
            .unwrap();
        let path = root.join("result");
        let delivery = Delivery::stage(path.clone()).unwrap();
        fs::create_dir(delivery.work()).unwrap();
        fs::write(delivery.work().join("final.ply"), b"example").unwrap();
        let mut result = json!({"output":path,"finalPly":path.join("final.ply"),"sha256":"abc","actualParameters":{"steps":500}});
        result["projectId"] = json!(project_id);
        store.stage_delivery(id, &result).await.unwrap();
        assert!(store.get(id).await.unwrap()["result"].is_null());
        if mode != "staged" {
            let published = store.artifacts.publish(pending, delivery).await.unwrap();
            result["revision"] = json!(published.revision);
            result["artifactId"] = json!(published.id);
            // A CLI delivery is finished at this point. The very same bytes in
            // a manual GUI run must also be current in project metadata. Read
            // the pending receipt from disk, without touching the user catalog.
            let bytes = fs::read(store.root.join(format!("{id}.json"))).unwrap();
            let mut gui: Record = serde_json::from_slice(&bytes).unwrap();
            gui.source = "gui".into();
            let upstream = Uuid::new_v4();
            gui.manual_generation = Some(ManualGeneration {
                from_artifact: Some(upstream),
            });
            assert!(store.committed_delivery(&gui, None).await.is_none());
            assert!(store
                .committed_delivery(&gui, Some(Uuid::new_v4()))
                .await
                .is_none());
            let (recovered, _) = store
                .committed_delivery(&gui, Some(published.id))
                .await
                .unwrap();
            assert_eq!(recovered["published"], true);
            assert_eq!(recovered["artifactId"], published.id.to_string());
            assert_eq!(recovered["fromArtifact"], upstream.to_string());
            assert_eq!(recovered["finalPly"], result["finalPly"]);
        }
        if mode == "changed" {
            fs::write(path.join("final.ply"), b"changed").unwrap();
        }
        drop(lease);
        let restarted = TaskService::at(root.join("desktop"));
        let restored = &restarted.operations;
        restored.load(&restarted).await.unwrap();
        let Admission::Existing(receipt) = restored
            .admit(&restarted, &auth, "training", mode, "same".into())
            .await
            .unwrap()
        else {
            panic!("must never execute twice")
        };
        if mode == "committed" {
            assert_eq!(receipt["status"], "completed");
            assert_eq!(receipt["result"], result);
        } else {
            assert_eq!(receipt["status"], "interrupted");
            assert!(receipt["result"].is_null());
        }
    }
}
