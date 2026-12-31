use super::*;
use crate::pipeline::stage_control;
use crate::tasks::{TaskRecord, TaskStatus};

pub(in crate::desktop) async fn project(
    service: &TaskService,
    id: Uuid,
    run: Option<Uuid>,
) -> ServiceResult<(TaskRecord, PathBuf)> {
    let task = service.get(id).await?;
    if run.is_some() && task.run_id != run {
        return Err(ServiceError::new("STALE_RUN_ID", "任务执行批次已变更"));
    }
    if task.status != TaskStatus::Waiting
        || task.substage.as_deref() != Some("reconstruction")
        || task.project_deleted
    {
        return Err(ServiceError::new(
            "INVALID_STAGE",
            "需要停在相机重建后的任务",
        ));
    }
    let root = task
        .project_path
        .clone()
        .ok_or_else(|| invalid("Project not found"))?;
    if let Some(project) = task.project_id {
        let (registered, _) = crate::project::catalog::load_registered_project(project).await?;
        if registered.canonicalize()? != root.canonicalize()? {
            return Err(invalid("Project identity changed"));
        }
    } else {
        return Err(invalid("Project ID required"));
    }
    Ok((task, root))
}

pub(super) async fn command(
    app: &tauri::AppHandle,
    service: &TaskService,
    auth: &Authority,
    action: ArtifactAction,
) -> ServiceResult<Value> {
    let store = &service.operations.artifacts;
    match action {
        ArtifactAction::List {
            task_id: None,
            project_id,
        } => {
            if let Some(id) = project_id {
                projects::check(id).await?;
            }
            store.list(project_id).await
        }
        ArtifactAction::List {
            task_id: Some(task),
            ..
        } => {
            let (_, root) = project(service, task, None).await?;
            Ok(serde_json::to_value(
                stage_control::list_candidates(&root).await?,
            )?)
        }
        ArtifactAction::Inspect { id, task_id: None } => store.inspect(id).await,
        ArtifactAction::Inspect {
            id,
            task_id: Some(task),
        } => {
            let (_, root) = project(service, task, None).await?;
            let checked = stage_control::inspect_candidate(&root, id).await?;
            let mut details = serde_json::to_value(&checked)?;
            // Only a full inspection can distinguish an empty list from an
            // abbreviated catalog entry whose view names were never loaded.
            if checked.input_images == checked.registered_images {
                details["unregistered"] = json!([]);
            }
            Ok(details)
        }
        choice => {
            let adopt = matches!(choice, ArtifactAction::Adopt(_));
            let (ArtifactAction::Adopt(d) | ArtifactAction::Reject(d)) = choice else {
                return Err(invalid("Expected candidate decision"));
            };
            let permit =
                service
                    .control
                    .acquire("cli", if adopt { "adopt" } else { "reject" }, auth)?;
            if let Some(task) = d.task_id {
                let (task, root) = project(service, task, d.run_id).await?;
                return super::super::decide(&task, &root, d.id, d.revision, adopt, &permit).await;
            }
            let store = store.clone().with_cancel(permit.token());
            if let Some(project) = store.lookup(d.id).await?.project {
                return super::super::decide_step(
                    app,
                    &permit,
                    project.project_id,
                    d.id,
                    d.revision,
                    adopt,
                )
                .await;
            }
            Err(ServiceError::new(
                "PROJECT_REQUIRED",
                "Unbound legacy results are read-only",
            ))
        }
    }
}

pub(super) fn overrides(tweaks: Tweaks) -> ServiceResult<StageOverrides> {
    let changes = tweaks.resolve()?;
    if changes.training_steps.is_some()
        || changes.max_resolution.is_some()
        || changes.max_splats.is_some()
    {
        return Err(invalid("Use task resume for training overrides"));
    }
    Ok(changes)
}

pub(super) async fn correction(
    service: &TaskService,
    permit: Option<&Permit>,
    mask: Option<(Uuid, String)>,
    project: Option<Uuid>,
) -> ServiceResult<Option<stage_control::MaskCorrection>> {
    let Some((id, view)) = mask else {
        return Ok(None);
    };
    if view.trim().is_empty() || view.len() > 4096 || view.chars().any(char::is_control) {
        return Err(invalid("Expected a registered image name"));
    }
    let store = service
        .operations
        .artifacts
        .clone()
        .with_cancel(permit.map(Permit::token).unwrap_or_default());
    Ok(Some(
        store
            .mask_correction(id, view, project.ok_or_else(projects::mismatch)?)
            .await?,
    ))
}

pub(in crate::desktop) async fn create(
    service: &TaskService,
    permit: &Permit,
    engines: crate::engines::EnginePaths,
    id: Uuid,
    run: Uuid,
    overrides: StageOverrides,
    mask: Option<(Uuid, String)>,
) -> ServiceResult<Value> {
    let (task, root) = project(service, id, Some(run)).await?;
    let correction = correction(service, Some(permit), mask, task.project_id).await?;
    let runner = PipelineRunner::new(engines, |_| {})
        .with_gpu_selection(task.gpu_selection)
        .with_execution_run_id(Some(permit.id()))
        .with_stage_control(None, permit.handoff());
    let token = permit.token();
    let work = runner.create_reconstruction_candidate(&root, overrides, correction);
    tokio::pin!(work);
    let result = tokio::select! {
        result=&mut work=>result,
        _=token.cancelled()=>{runner.cancel();work.await}
    };
    match result {
        Ok(info) => Ok(serde_json::to_value(info)?),
        Err(SplatError::StageStopped(step)) => Err(ServiceError::new(
            "HANDOFF",
            format!("已在 {step} 阶段停止，保留原重建"),
        )),
        Err(e) => Err(e.into()),
    }
}
