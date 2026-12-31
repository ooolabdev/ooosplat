//! The training worker owns the permit until the model switch and its receipt
//! have both settled. A GUI action cannot publish another worker's result.
use super::*;
use crate::desktop::artifacts::{Artifact, ArtifactStatus, Artifacts};
use std::ops::AsyncFnOnce;

fn check_owner(service: &TaskService, permit: &Permit) -> Result<()> {
    if !manual_gui(permit) {
        return Err(ServiceError::new(
            "CONTROL_NOT_GRANTED",
            "只有桌面手动训练可以直接发布模型",
        ));
    }
    if permit.token().is_cancelled() || permit.handoff().is_cancelled() {
        return Err(permit.admission_cancelled());
    }
    service
        .control
        .check("gui", &Authority::manual(Some(permit.revision())))?;
    Ok(())
}

/// Call after registering this operation's training output and before finishing
/// its receipt. A successful return means the project metadata has committed.
pub(crate) async fn publish_gui_training(
    app: &tauri::AppHandle,
    service: &TaskService,
    permit: &Permit,
    project_id: Uuid,
    result: Value,
) -> Result<Value> {
    publish_expected(app, service, permit, project_id, None, result).await
}

pub(super) async fn publish_expected(
    app: &tauri::AppHandle,
    service: &TaskService,
    permit: &Permit,
    project_id: Uuid,
    expected: Option<Option<Uuid>>,
    result: Value,
) -> Result<Value> {
    publish_with(
        service,
        permit,
        project_id,
        result,
        async |store, artifact| {
            let preview = app.state::<crate::commands::PreviewController>();
            let _guard = preview.model_change_guard(project_id).await?;
            let current = crate::project::catalog::load_registered_project(project_id)
                .await?
                .1
                .adopted_artifact_id();
            check_expected_model(expected, current)?;
            check_owner(service, permit)?;
            store
                .decide_project(project_id, artifact.id, artifact.revision, true)
                .await
        },
    )
    .await
}

pub(super) async fn publish_with(
    service: &TaskService,
    permit: &Permit,
    project_id: Uuid,
    mut result: Value,
    commit: impl AsyncFnOnce(&Artifacts, &Artifact) -> Result<Value>,
) -> Result<Value> {
    check_owner(service, permit)?;
    let id = artifact_id(&result)?;
    let cancel = permit.token();
    let handoff = permit.handoff();
    let store = service
        .operations
        .artifacts
        .clone()
        .with_cancel(cancel.clone());
    let artifact = store.lookup(id).await?;
    if artifact.operation_id != permit.id()
        || artifact.project.as_ref().map(|p| p.project_id) != Some(project_id)
        || !matches!(artifact.stage.as_str(), "training" | "train")
        || artifact.status != ArtifactStatus::Candidate
        || result
            .get("projectId")
            .is_some_and(|p| p != &json!(project_id))
    {
        return Err(projects::mismatch());
    }
    if result
        .get("revision")
        .is_some_and(|value| value.as_u64() != Some(artifact.revision))
    {
        return Err(ServiceError::new(
            "ARTIFACT_REVISION_MISMATCH",
            "训练产物已变更，请刷新后重试",
        ));
    }
    check_owner(service, permit)?;
    // A handoff need not stop the engine. Forward it to the store during
    // publication, then join the same attempt even if the stop came too late.
    let decision = commit(&store, &artifact);
    tokio::pin!(decision);
    let selected = tokio::select! {
        biased;
        _ = handoff.cancelled() => {
            cancel.cancel();
            decision.await
        }
        result = &mut decision => result,
    }?;

    // No new checks or fallible I/O after the metadata commit. Keep the
    // delivery and effective engine parameters, never the private snapshot.
    result["projectId"] = json!(project_id);
    if let [upstream] = artifact.dependencies.as_slice() {
        result["fromArtifact"] = json!(upstream);
    }
    result["revision"] = selected["revision"].clone();
    result["published"] = json!(true);
    service.control.catalog_changed();
    Ok(result)
}
