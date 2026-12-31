use super::*;

#[test]
fn gui_retry_can_pin_the_model_that_was_current_when_the_dialog_opened() {
    let (_temp, root) = directory();
    let mut data = wire(&root);
    let previous = Uuid::new_v4();
    data["expectedArtifactId"] = json!(previous);
    assert!(EngineProject::mcp(data.clone()).is_err());
    data["projectId"] = json!(Uuid::new_v4());
    data["fromArtifact"] = json!(Uuid::new_v4());
    let req: EngineProject = serde_json::from_value(data.clone()).unwrap();
    req.validate().unwrap();
    assert_eq!(req.expected_artifact_id, Some(Some(previous)));
    data["expectedArtifactId"] = Value::Null;
    let empty: EngineProject = serde_json::from_value(data).unwrap();
    assert_eq!(empty.expected_artifact_id, Some(None));
    check_expected_model(empty.expected_artifact_id, None).unwrap();
    assert_eq!(
        check_expected_model(empty.expected_artifact_id, Some(previous))
            .unwrap_err()
            .code,
        "STALE_REVISION"
    );
    check_expected_model(req.expected_artifact_id, Some(previous)).unwrap();
    for actual in [None, Some(Uuid::new_v4())] {
        let error = check_expected_model(req.expected_artifact_id, actual).unwrap_err();
        assert_eq!(error.code, "STALE_REVISION");
        check_expected_model(None, actual).unwrap();
    }
}

async fn train_only(root: &Path) -> (Chain, Permit, Uuid) {
    let (mut chain, permit) = pending_stage(root, None, Stage::Train).await;
    let upstream = candidate_with_recipe(
        &chain,
        Uuid::new_v4(),
        "sfm",
        None,
        json!({"quality":"fast"}),
    )
    .await;
    chain.request = serde_json::from_value(json!({
        "input":chain.request.input, "name":"继续训练", "sfm":"colmap", "trainer":"brush",
        "quality":"high", "projectId":chain.project.id, "fromArtifact":upstream
    }))
    .unwrap();
    chain.request.validate().unwrap();
    let first = chain
        .request
        .first_stage(&chain.service, true)
        .await
        .unwrap();
    assert_eq!(first, Stage::Train);
    chain.admit(&permit, first).await.unwrap();
    (chain, permit, upstream)
}

#[tokio::test]
async fn reusing_a_reconstruction_validates_only_the_pending_trainer() {
    let (_temp, root) = directory();
    let (mut chain, _permit) = pending_stage(&root, None, Stage::Train).await;
    chain.request.project_id = Some(chain.project.id);
    chain.request.sfm_args = Some("--obsolete-option".into());
    for stage in ["sfm", "map"] {
        let id = candidate(&chain, Uuid::new_v4(), stage, None).await;
        let req = &mut chain.request;
        req.from_artifact = Some(id);
        req.trainer_args = Some("--iterations 751".into());
        req.validate().unwrap();
        let first = req.first_stage(&chain.service, true).await.unwrap();
        assert_eq!(first, Stage::Train);
        req.validate_stage_options(first).unwrap();
        req.trainer_args = Some("--iterations 750".into());
        let error = req.validate_stage_options(first).unwrap_err();
        assert_eq!(error.code, "INVALID_ARGUMENT");
        assert_eq!(error.details.unwrap()["field"], "trainerArgs");
    }
    assert!(chain.service.operations.views().await.is_empty());
}

#[tokio::test]
async fn brush_continues_implicit_or_explicit_colmap_but_rejects_other_recipes() {
    let (_temp, root) = directory();
    let (mut chain, _permit, _) = train_only(&root).await;
    for (recipe, allowed) in [
        (json!({"engine":"colmap"}), true),
        (json!({"engine":"flashsfm"}), false),
        (json!({"engine":"unknown"}), false),
        (json!({"engine":false}), false),
        (Value::Null, false),
    ] {
        let map = candidate_with_recipe(&chain, Uuid::new_v4(), "map", None, recipe).await;
        chain.request.from_artifact = Some(map);
        let stage = chain.request.first_stage(&chain.service, true).await;
        assert_eq!(stage.ok(), allowed.then_some(Stage::Train));
    }
}

#[tokio::test]
async fn failed_train_only_keeps_its_retry_target_after_restart() {
    let (_temp, root) = directory();
    let (chain, permit, upstream) = train_only(&root).await;
    let operation = permit.id();
    let row = chain.service.operations.get(operation).await.unwrap();
    assert_eq!(row["status"], "running");
    assert_eq!(row["fromArtifact"], json!(upstream));
    let error = ServiceError::new("EXECUTION_FAILED", "fixture");
    assert!(chain
        .advance(permit, Stage::Train, Err(error))
        .await
        .is_err());
    assert!(!chain.service.control.busy());
    let reopened = TaskService::at(root.join("desktop"));
    reopened.operations.load(&reopened).await.unwrap();
    let rows = reopened.operations.views().await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["operationId"], json!(operation));
    assert_eq!(row["projectId"], json!(chain.project.id));
    assert_eq!(row["fromArtifact"], json!(upstream));
    assert_eq!(row["status"], "failed");
    assert_eq!(row["manualGeneration"], true);
    assert_eq!(row["published"], false);
}

#[tokio::test]
async fn cancellation_or_handoff_reaches_the_store_before_the_model_switch() {
    for handoff in [false, true] {
        let (_temp, root) = directory();
        let (chain, permit, upstream) = train_only(&root).await;
        let service = &chain.service;
        let trained = candidate(&chain, permit.id(), "training", Some(upstream)).await;
        let outcome = publication::publish_with(
            service,
            &permit,
            chain.project.id,
            json!({"artifactId":trained}),
            async |store, artifact| {
                if handoff {
                    service.control.transfer(
                        true,
                        permit.revision(),
                        false,
                        Some(permit.id()),
                        None,
                    )?;
                } else {
                    service.control.cancel(permit.id(), permit.revision())?;
                }
                tokio::task::yield_now().await;
                // Exercise the very same cancellation token as decide_project,
                // without consulting a system project catalog.
                store.lookup(artifact.id).await?;
                panic!("publication did not receive the stop")
            },
        )
        .await;
        assert_eq!(outcome.as_ref().unwrap_err().code, "CANCELLED");
        assert!(chain.advance(permit, Stage::Train, outcome).await.is_err());
        assert!(!service.control.busy());
        let rows = service.operations.views().await;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["status"], "cancelled");
        assert_eq!(rows[0]["fromArtifact"], json!(upstream));
        assert_eq!(rows[0]["published"], false);
    }
}

#[tokio::test]
async fn ordinary_retraining_without_an_upstream_keeps_a_commit_that_won_the_handoff() {
    let (_temp, root) = directory();
    let (chain, permit) = pending_stage(&root, None, Stage::Train).await;
    let service = &chain.service;
    chain.record(&permit, Stage::Train, None).await.unwrap();
    let training = candidate(&chain, permit.id(), "training", None).await;
    let outcome = publication::publish_with(
        service,
        &permit,
        chain.project.id,
        json!({"artifactId":training}),
        async |_, artifact| {
            let committed = json!({"revision":artifact.revision + 1});
            service
                .control
                .transfer(true, permit.revision(), false, Some(permit.id()), None)?;
            tokio::task::yield_now().await;
            Ok(committed)
        },
    )
    .await;
    let receipt = service
        .operations
        .finish(permit.id(), outcome)
        .await
        .unwrap();
    assert_eq!(receipt["published"], true);
    assert_eq!(receipt["result"]["artifactId"], json!(training));
    assert_eq!(receipt["result"]["projectId"], json!(chain.project.id));
    assert!(receipt["result"].get("fromArtifact").is_none());
    assert_eq!(service.operations.views().await.len(), 1);
}

#[tokio::test]
async fn publication_rejects_other_projects_operations_and_stale_receipts() {
    let (_temp, root) = directory();
    let (chain, permit, upstream) = train_only(&root).await;
    let id = candidate(&chain, permit.id(), "training", Some(upstream)).await;
    let other = candidate(&chain, Uuid::new_v4(), "training", Some(upstream)).await;
    let project = chain.project.id;
    for (target, result, expected) in [
        (
            project,
            json!({"artifactId":Uuid::nil()}),
            "ARTIFACT_INVALID",
        ),
        (project, json!({"artifactId":other}), "PROJECT_MISMATCH"),
        (Uuid::new_v4(), json!({"artifactId":id}), "PROJECT_MISMATCH"),
        (
            project,
            json!({"artifactId":id,"projectId":Uuid::new_v4()}),
            "PROJECT_MISMATCH",
        ),
        (
            project,
            json!({"artifactId":id,"revision":0}),
            "ARTIFACT_REVISION_MISMATCH",
        ),
    ] {
        let error =
            publication::publish_with(&chain.service, &permit, target, result, async |_, _| {
                panic!("invalid training identity reached publication")
            })
            .await
            .unwrap_err();
        assert_eq!(error.code, expected);
    }
}

#[tokio::test]
async fn mcp_training_keeps_a_candidate_and_cannot_enter_manual_publication() {
    let (_temp, root) = directory();
    let access = InvocationAccess::restricted(vec![root.clone()]);
    let (chain, permit) = pending_stage(&root, Some(access), Stage::Train).await;
    let upstream = candidate(&chain, Uuid::new_v4(), "sfm", None).await;
    chain
        .record(&permit, Stage::Train, Some(upstream))
        .await
        .unwrap();
    let training = candidate(&chain, permit.id(), "training", Some(upstream)).await;
    let result = json!({"artifactId":training});
    let rejected = publication::publish_with(
        &chain.service,
        &permit,
        chain.project.id,
        result.clone(),
        async |_, _| panic!("remote training reached publication"),
    )
    .await
    .unwrap_err();
    assert_eq!(rejected.code, "CONTROL_NOT_GRANTED");
    chain
        .advance(permit, Stage::Train, Ok(result))
        .await
        .unwrap();
    let rows = chain.service.operations.views().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["source"], "mcp");
    assert_eq!(rows[0]["status"], "completed");
    assert_eq!(rows[0]["manualGeneration"], false);
    assert_eq!(rows[0]["published"], false);
    assert!(chain
        .service
        .operations
        .artifacts
        .selected(chain.project.id, "training")
        .await
        .unwrap()
        .is_none());
}
