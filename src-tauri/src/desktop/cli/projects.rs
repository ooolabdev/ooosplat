//! Project selection is explicit. In particular, never infer a write target
//! from whichever project happens to be selected in the desktop window.
use super::*;
use crate::project::{catalog, steps as projects};

fn required() -> ServiceError {
    ServiceError::new(
        "PROJECT_REQUIRED",
        "Specify --project-id, --new-project or a project-owned --from-artifact",
    )
}
pub(super) fn mismatch() -> ServiceError {
    ServiceError::new(
        "PROJECT_MISMATCH",
        "The step and its input must belong to the same project",
    )
}

pub(super) async fn check(id: Uuid) -> ServiceResult<()> {
    match catalog::load_registered_project(id).await {
        Ok(_) => Ok(()),
        Err(err) => Err(project_error(id, err).await),
    }
}

async fn project_error(id: Uuid, err: SplatError) -> ServiceError {
    // NotFound for project.json can mean the entire volume is absent. Only
    // distinguish it after resolving this exact authorized registration.
    if err
        .io_error()
        .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
    {
        if let Ok(root) = catalog::registered_project_path(id).await {
            match tokio::fs::symlink_metadata(root).await {
                Ok(_) => {
                    return ServiceError::new("PROJECT_INVALID", "项目记录缺失，请检查项目目录。")
                }
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    return ServiceError::new("PROJECT_ACCESS_DENIED", "没有访问项目目录的权限。")
                }
                _ => (),
            }
        }
    }
    lookup_error(err)
}

pub(super) fn lookup_error(err: SplatError) -> ServiceError {
    if matches!(err, SplatError::ProjectNotFound) {
        return err.into();
    }
    if let SplatError::Process(message) = &err {
        if message.starts_with("PATH_NOT_AUTHORIZED") {
            return err.into();
        }
    }
    match err.io_error().map(std::io::Error::kind) {
        Some(std::io::ErrorKind::PermissionDenied) => ServiceError::new(
            "PROJECT_ACCESS_DENIED",
            "没有访问项目目录的权限，请检查目录授权。",
        ),
        Some(_) => ServiceError::new(
            "PROJECT_UNAVAILABLE",
            "项目目录暂时不可访问，请检查存储设备和目录。",
        ),
        None => ServiceError::new(
            "PROJECT_INVALID",
            "项目数据不完整或身份不匹配，请检查项目目录。",
        ),
    }
}

impl Cli {
    fn step(&self) -> Option<(&ProjectArgs, &Path, &Path)> {
        match &self.command {
            Commands::Extract {
                project,
                input,
                output,
                ..
            }
            | Commands::Mask {
                project,
                input,
                output,
                ..
            } => Some((project, input, output)),
            Commands::Sfm(a) => Some((&a.project, &a.input, &a.output)),
            Commands::Train(a) => Some((&a.project, &a.input, &a.output)),
            Commands::Geometry(a) => Some((&a.project, &a.input, &a.output)),
            _ => None,
        }
    }
}

/// Called only after idempotent admission, or without creating anything for
/// preflight. Dependencies are checked again against the immutable snapshot.
pub(super) async fn bind(
    service: &TaskService,
    cli: &Cli,
    permit: Option<&Permit>,
) -> ServiceResult<Option<Uuid>> {
    let Some((target, input, output)) = cli.step() else {
        let id = match &cli.command {
            Commands::Export(a) => a.project_id,
            Commands::Render(a) => a.project_id,
            Commands::Project(ProjectAction::Retrain(a)) => a.id,
            Commands::Task(TaskAction::Resume { id, run_id, .. }) => {
                // Pin the original project before checking overrides. A failed
                // request has no new run and must not be folded into the
                // previous successful checkpoint or another selected project.
                let task = service.get(*id).await?;
                if task.run_id != Some(*run_id) {
                    return Err(ServiceError::new("STALE_RUN_ID", "任务执行批次已变更"));
                }
                if task.project_deleted {
                    return Err(ServiceError::new("TASK_NOT_RESUMABLE", "项目已删除"));
                }
                // An interruption during creation may predate assignment of
                // a project. The real run binds the ID if creation completes.
                return Ok(task.project_id);
            }
            Commands::Artifact(ArtifactAction::Create {
                task_id, run_id, ..
            }) => {
                let (task, _) = candidates::project(service, *task_id, Some(*run_id)).await?;
                task.project_id.ok_or_else(required)?
            }
            _ => return Ok(None),
        };
        check(id).await?;
        return Ok(Some(id));
    };
    if target.project_id.is_none() && target.new_project.is_none() && cli.from_artifact.is_none() {
        return Err(required());
    }
    if cli.from_artifact.is_some() && !input.as_os_str().is_empty() {
        return Err(invalid("Choose either --input or --from-artifact"));
    }
    let store = &service.operations.artifacts;
    if cli.from_artifact.is_none() && input.as_os_str().is_empty() {
        return Err(invalid("--input or --from-artifact is required"));
    }
    let matched = match &cli.command {
        Commands::Extract {
            additional_inputs, ..
        } if !additional_inputs.is_empty() => {
            super::compose::paths::Source::inspect_all(input, additional_inputs, None).await?;
            store
                .check_raw_sources(input, additional_inputs, output, target.project_id)
                .await?;
            None
        }
        _ => {
            store
                .check_step_paths(input, output, target.project_id)
                .await?
        }
    };
    let upstream = cli.from_artifact.or(matched);
    if let Some(id) = upstream {
        let project = store
            .lookup(id)
            .await?
            .project
            .ok_or_else(mismatch)?
            .project_id;
        if target.new_project.is_some() || target.project_id.is_some_and(|p| p != project) {
            return Err(mismatch());
        }
        check(project).await?;
        return Ok(Some(project));
    }
    if let Some(id) = target.project_id {
        check(id).await?;
        return Ok(Some(id));
    }
    let name = target.new_project.as_deref().ok_or_else(required)?;
    projects::validate_name(name)?;
    if !matches!(
        cli.work_kind(),
        Some("extract" | "mask" | "features" | "sfm")
    ) {
        return Err(ServiceError::new(
            "MISSING_UPSTREAM",
            "Continue the project of a registered upstream result",
        ));
    }
    let Some(permit) = permit else {
        return Ok(None);
    };
    if permit.token().is_cancelled() || permit.handoff().is_cancelled() {
        return Err(permit.admission_cancelled());
    }
    let id = Uuid::new_v4();
    if let Commands::Extract {
        additional_inputs, ..
    } = &cli.command
    {
        projects::create_materials(id, name, input, additional_inputs).await?;
    } else {
        projects::create(id, name, input).await?;
    }
    service.control.catalog_changed();
    Ok(Some(id))
}

pub(super) async fn query(
    service: &TaskService,
    auth: &Authority,
    action: ProjectAction,
) -> ServiceResult<Value> {
    match action {
        ProjectAction::Create { name } => {
            projects::validate_name(&name)?;
            let permit = service.control.acquire("cli", "project", auth)?;
            let id = Uuid::new_v4();
            let metadata = projects::create(id, &name, Path::new("")).await?;
            service.control.catalog_changed();
            let path = catalog::registered_project_path(id).await?;
            drop(permit);
            Ok(json!({"projectId":id,"name":metadata.name,"projectPath":path}))
        }
        ProjectAction::List => {
            let projects = catalog::list_registered_projects()
                .await
                .map_err(lookup_error)?;
            let tasks = service.project_task_summary(state::project_task).await?;
            let active = service
                .operations
                .views()
                .await
                .into_iter()
                .find(|o| o["endedAt"].is_null());
            let mut rows = Vec::with_capacity(projects.len());
            for project in projects {
                let id = project.id;
                let mut row = serde_json::to_value(project)?;
                state::project(
                    &mut row,
                    tasks.get(&id),
                    active.as_ref().filter(|o| o["projectId"] == id.to_string()),
                );
                rows.push(row);
            }
            Ok(json!({"projects":rows}))
        }
        ProjectAction::Retrain(_) => Err(invalid("project retrain requires compute admission")),
        ProjectAction::Inspect { id } => {
            let (_, _, summary) = match catalog::load_registered_project_summary(id).await {
                Ok(found) => found,
                Err(err) => return Err(project_error(id, err).await),
            };
            let mut project = serde_json::to_value(summary)?;
            project["retraining"] = retrain::describe(id, &project).await;
            let records = service
                .operations
                .views()
                .await
                .into_iter()
                .filter(|o| o["projectId"] == id.to_string())
                .collect::<Vec<_>>();
            let tasks = service
                .all()
                .await?
                .into_iter()
                .filter(|t| t.project_id == Some(id) && !t.project_deleted)
                .map(task_view)
                .collect::<ServiceResult<Vec<_>>>()?;
            let artifacts = service.operations.artifacts.list(Some(id)).await?;
            state::project(
                &mut project,
                tasks.first(),
                records.iter().find(|o| o["endedAt"].is_null()),
            );
            if project["retraining"]["canRetrain"] == true && project["activeOperationId"].is_null()
            {
                if let Some(actions) = project["actions"].as_array_mut() {
                    actions.push(json!("retrain"));
                }
            }
            Ok(
                json!({"project":project,"operations":records,"tasks":tasks,"artifacts":artifacts["artifacts"]}),
            )
        }
    }
}
