//! Process-wide desktop host. The two console binaries are RPC clients only.
pub(crate) mod artifacts;
pub(crate) mod cli;
mod control;
pub(crate) mod delivery;
mod operations;
pub(crate) mod steps;
pub(crate) mod transport;

use crate::tasks::{Result, TaskService};
use serde_json::Value;
use tauri::{Emitter, Manager};
use uuid::Uuid;

pub(crate) use cli::discovery::capabilities;
pub use cli::run_cli;
pub(crate) use control::{Authority, Control, Permit};
pub(crate) use operations::Operations;

pub(crate) async fn review_candidate(
    service: &TaskService,
    permit: &Permit,
    engines: crate::engines::EnginePaths,
    id: Uuid,
    run: Uuid,
    overrides: crate::pipeline::stage_control::StageOverrides,
) -> Result<Value> {
    cli::candidates::create(service, permit, engines, id, run, overrides, None).await
}

tokio::task_local! {
    pub(crate) static MCP_AUTHORITY: Authority;
}

pub(crate) async fn decide(
    task: &crate::tasks::TaskRecord,
    project: &std::path::Path,
    id: Uuid,
    revision: u64,
    adopt: bool,
    permit: &Permit,
) -> Result<Value> {
    use crate::pipeline::stage_control::decide_candidate;
    crate::tasks::review::check_candidate_decision(task, permit)?;
    if permit.token().is_cancelled() {
        return Err(crate::error::SplatError::Cancelled.into());
    }
    let token = permit.token();
    let handoff = permit.handoff();
    let op = decide_candidate(project, id, revision, adopt, token.clone());
    tokio::pin!(op);
    let result = tokio::select! {
        biased;
        _=handoff.cancelled()=>{token.cancel();op.await}
        result=&mut op=>result,
    }?;
    Ok(serde_json::to_value(result)?)
}

pub(crate) fn reserve_at(
    app: &tauri::AppHandle,
    source: &str,
    kind: &str,
    revision: Option<u64>,
) -> Result<Permit> {
    let authority = if source == "mcp" {
        MCP_AUTHORITY.try_with(Clone::clone).ok()
    } else {
        None
    };
    app.state::<TaskService>().control.acquire(
        source,
        kind,
        &authority.unwrap_or_else(|| Authority::manual(revision)),
    )
}

async fn dispatch(app: tauri::AppHandle, request: Value) -> Result<Value> {
    let service = app.state::<TaskService>().inner().clone();
    service.control.check_ready()?;
    Box::pin(cli::dispatch(app, service, request)).await
}

#[tauri::command]
pub(crate) async fn desktop_snapshot(state: tauri::State<'_, TaskService>) -> Result<Value> {
    Ok(state.control.snapshot(state.operations.views().await))
}

#[tauri::command]
pub(crate) async fn project_step_results(
    state: tauri::State<'_, TaskService>,
    project_id: Uuid,
) -> Result<Value> {
    let (root, metadata) = crate::project::catalog::load_registered_project(project_id).await?;
    let history = crate::project::steps::preview_history_artifact_ids(&root, &metadata).await;
    // Only selected projects pay for this check. An unavailable training
    // dataset must not prevent a user from inspecting older results.
    let original = if metadata.is_steps_project() {
        None
    } else {
        crate::pipeline::retrain::available(project_id)
            .await
            .unwrap_or_default()
    };
    let list = state.operations.artifacts.list(Some(project_id)).await?;
    let results = list["artifacts"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| {
            serde_json::json!({"id":a["id"],"operationId":a["operationId"],"stage":a["stage"],
            "status":a["status"],"revision":a["revision"],"bytes":a["content"]["bytes"],
            "files":a["content"]["files"],"output":a["sourceOutput"],"dependencies":a["dependencies"]})
        })
        .collect::<Vec<_>>();
    Ok(
        serde_json::json!({"projectId":project_id,"activeModel":metadata.adopted_artifact_id(),"results":results,
            "previewHistoryArtifactIds":history,"canRetrainOriginal":original.is_some(),"originalInstantgs":original}),
    )
}

#[tauri::command]
pub(crate) async fn decide_project_step(
    app: tauri::AppHandle,
    project_id: Uuid,
    artifact_id: Uuid,
    revision: u64,
    adopt: bool,
    control_revision: u64,
) -> Result<Value> {
    let permit = reserve_at(
        &app,
        "gui",
        if adopt { "adopt" } else { "reject" },
        Some(control_revision),
    )?;
    decide_step(&app, &permit, project_id, artifact_id, revision, adopt).await
}

async fn decide_step(
    app: &tauri::AppHandle,
    permit: &Permit,
    project_id: Uuid,
    id: Uuid,
    revision: u64,
    adopt: bool,
) -> Result<Value> {
    let service = app.state::<TaskService>();
    let store = service
        .operations
        .artifacts
        .clone()
        .with_cancel(permit.token());
    let artifact = store.lookup(id).await?;
    if artifact.project.as_ref().map(|p| p.project_id) != Some(project_id) {
        return Err(crate::tasks::ServiceError::new(
            "PROJECT_MISMATCH",
            "产物不属于当前项目",
        ));
    }
    let training = matches!(artifact.stage.as_str(), "training" | "train");
    let preview = app.state::<crate::commands::PreviewController>();
    let _guard = if training && adopt {
        Some(preview.model_change_guard(project_id).await?)
    } else {
        None
    };
    crate::project::catalog::load_registered_project(project_id).await?;
    if permit.token().is_cancelled() || permit.handoff().is_cancelled() {
        return Err(permit.admission_cancelled());
    }
    let kind = match (training, adopt) {
        (true, true) => "adoptModel",
        (true, false) => "rejectModel",
        (_, true) => "adopt",
        (_, false) => "reject",
    };
    service
        .operations
        .start_project(permit, permit.source(), kind, project_id, &artifact.stage)
        .await?;
    let decision = store.decide_project(project_id, id, revision, adopt).await;
    let receipt = service.operations.finish(permit.id(), decision).await?;
    Ok(receipt["result"].clone())
}

pub(crate) async fn candidate_project(
    state: &TaskService,
    task_id: Uuid,
    run_id: Uuid,
) -> Result<std::path::PathBuf> {
    Ok(cli::candidates::project(state, task_id, Some(run_id))
        .await?
        .1)
}

#[tauri::command]
pub(crate) async fn list_reconstruction_candidates(
    state: tauri::State<'_, TaskService>,
    task_id: Uuid,
    run_id: Uuid,
) -> Result<Value> {
    let path = candidate_project(&state, task_id, run_id).await?;
    Ok(serde_json::to_value(
        crate::pipeline::stage_control::list_candidates(&path).await?,
    )?)
}

#[tauri::command]
pub(crate) async fn inspect_reconstruction_candidate(
    state: tauri::State<'_, TaskService>,
    task_id: Uuid,
    run_id: Uuid,
    candidate_id: Uuid,
    revision: u64,
) -> Result<Value> {
    let path = candidate_project(&state, task_id, run_id).await?;
    let candidate = crate::pipeline::stage_control::inspect_candidate(&path, candidate_id).await?;
    if candidate.revision != revision {
        return Err(crate::tasks::ServiceError::new(
            "STALE_REVISION",
            "重建候选已变更，请刷新后重试",
        ));
    }
    candidate_project(&state, task_id, run_id).await?;
    Ok(serde_json::to_value(candidate)?)
}

#[tauri::command]
pub(crate) async fn decide_reconstruction_candidate(
    state: tauri::State<'_, TaskService>,
    task_id: Uuid,
    run_id: Uuid,
    candidate_id: Uuid,
    revision: u64,
    adopt: bool,
    control_revision: Option<u64>,
) -> Result<Value> {
    let permit = state.control.acquire(
        "gui",
        if adopt { "adopt" } else { "reject" },
        &Authority::manual(control_revision),
    )?;
    let (task, path) = cli::candidates::project(&state, task_id, Some(run_id)).await?;
    decide(&task, &path, candidate_id, revision, adopt, &permit).await
}

#[tauri::command]
pub(crate) async fn set_desktop_control(
    state: tauri::State<'_, TaskService>,
    agent: bool,
    revision: u64,
    stop: bool,
    expected_active: Option<Uuid>,
    expected_run_id: Option<Uuid>,
) -> Result<Value> {
    let stop_task =
        state
            .control
            .transfer(agent, revision, stop, expected_active, expected_run_id)?;
    if let (true, Some(task), Some(run)) = (stop_task, expected_active, expected_run_id) {
        state.cancel(task, run).await?;
    }
    desktop_snapshot(state).await
}

#[tauri::command]
pub(crate) async fn cancel_desktop_operation(
    state: tauri::State<'_, TaskService>,
    operation_id: Uuid,
    revision: u64,
) -> Result<Value> {
    state.control.cancel(operation_id, revision)?;
    desktop_snapshot(state).await
}

#[tauri::command]
pub(crate) async fn stop_and_exit_desktop(
    app: tauri::AppHandle,
    state: tauri::State<'_, TaskService>,
    revision: u64,
    expected_active: Option<Uuid>,
    expected_run_id: Option<Uuid>,
) -> Result<()> {
    state
        .control
        .stop_and_exit(revision, expected_active, expected_run_id)?;
    if let (Some(task), Some(run)) = (expected_active, expected_run_id) {
        // The lease already signalled cancellation. Do not suppress cleanup on
        // an intervening terminal state or a registry write error.
        let _ = state.cancel(task, run).await;
        // Hold the test client only after the real exit latch has closed
        // admission. A run-cancellation barrier can be released by that run.
        #[cfg(feature = "e2e")]
        crate::testing::lifecycle::run(Some(run), "desktopExit", "entered").await?;
    }
    let control = state.control.clone();
    tauri::async_runtime::spawn(async move {
        while control.busy() {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        app.exit(0);
    });
    Ok(())
}

pub(crate) fn can_close(app: &tauri::AppHandle) -> bool {
    if app.state::<TaskService>().control.allow_exit() {
        return true;
    }
    let _ = app.emit("desktop-close-requested", ());
    false
}
