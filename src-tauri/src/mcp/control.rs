//! Controller leases are distinct from MCP root grants and never persisted.
use super::*;
use crate::desktop::Authority;
use crate::pipeline::access::InvocationAccess;
use crate::pipeline::stage_control;
use crate::tasks::review::{Decision as ReviewDecision, ReviewPlan};

fn take<T: serde::de::DeserializeOwned>(args: &mut Value, key: &str) -> Result<Option<T>> {
    args.as_object_mut()
        .and_then(|v| v.remove(key))
        .map(parse)
        .transpose()
}

fn denied() -> ServiceError {
    ServiceError::new("PATH_NOT_AUTHORIZED", "素材路径不在设置中授权的目录内")
}

pub(super) fn authorize(roots: &[PathBuf], task: &crate::tasks::TaskRecord) -> Result<()> {
    let access = InvocationAccess::restricted(roots.to_vec());
    if let Some(input) = task
        .request_parameters
        .as_ref()
        .and_then(|p| p.get("inputs"))
        .filter(|v| !v.is_null())
    {
        let inputs = serde_json::from_value(input.clone()).map_err(|_| denied())?;
        access.authorize_inputs(&inputs).map_err(|_| denied())
    } else {
        // A legacy single-file project may only need to finish publication.
        // The parent must still be granted to this caller. A missing file
        // cannot be read through this fallback: the runner rechecks actual
        // sources, and existing links and all collection members stay strict.
        if task.project_id.is_some()
            && std::fs::symlink_metadata(&task.input_path)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            && task.input_path.file_name().is_some()
        {
            return access
                .authorize(task.input_path.parent().ok_or_else(denied)?)
                .map_err(|_| denied());
        }
        access.authorize(&task.input_path).map_err(|_| denied())
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    task_id: Uuid,
    run_id: Uuid,
    candidate_id: Uuid,
    expected_revision: u64,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Listing {
    task_id: Uuid,
    run_id: Uuid,
}

impl McpTools {
    async fn agent_review(
        &self,
        name: &str,
        mut args: Value,
        authority: &Authority,
    ) -> Result<Value> {
        let (Some(task_id), Some(run_id)) = (
            take::<Uuid>(&mut args, "task_id")?,
            take::<Uuid>(&mut args, "run_id")?,
        ) else {
            return Err(ServiceError::new(
                "INVALID_ARGUMENT",
                "Missing task_id or run_id",
            ));
        };
        let task = self.tasks.get(task_id).await?;
        self.tasks.control.check("mcp", authority)?;
        if task.run_id != Some(run_id) {
            return Err(ServiceError::new(
                "STALE_RUN_ID",
                "The task execution has changed",
            ));
        }
        authorize(&self.settings.input_roots, &task)?;
        // The shared review service owns the execution permit and validates
        // the checkpoint. Return its bounded CLI payload without renaming keys.
        let result = if name == "inspect_agent_review" {
            self.tasks.review_inspect(task_id, run_id, args).await?
        } else {
            let decision: ReviewDecision = parse(args)?;
            self.tasks
                .review_decide(
                    task_id,
                    run_id,
                    decision,
                    self.engines.clone(),
                    self.telemetry.clone(),
                )
                .await?
        };
        // A listener replacement or handover during inspection invalidates
        // the grant even if the request is still being polled.
        self.tasks.control.check("mcp", authority)?;
        Ok(result)
    }

    pub(super) async fn controlled(&self, name: &str, mut args: Value) -> Result<Value> {
        let control = &self.tasks.control;
        control.check_ready()?;
        let mut authority = Authority {
            revision: take(&mut args, "control_revision")?,
            session: take(&mut args, "agent_session")?,
            listener: self.tasks.listener(),
        };
        if authority
            .listener
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
        {
            return Err(denied());
        }
        let review_tool = matches!(name, "inspect_agent_review" | "decide_agent_review");
        let component_read = matches!(
            name,
            "list_engine_components" | "get_component_project_status"
        );
        let pinned_read = component_read && authority.revision.is_some();
        let review_request =
            review_tool || (name == "create_generation_task" && args.get("review").is_some());
        if review_request && authority.session.is_none() {
            return Err(ServiceError::new(
                "AGENT_REQUIRED",
                "A current delegated Agent session is required.",
            ));
        }
        let write = matches!(
            name,
            "start_task"
                | "start_component_project"
                | "resume_task"
                | "cancel_task"
                | "create_generation_task"
                | "start_model_export"
                | "cancel_model_export"
                | "confirm_model_export"
                | "adopt_candidate"
                | "reject_candidate"
                | "decide_agent_review"
        );
        if write || authority.session.is_some() || pinned_read {
            authority.revision = Some(control.check("mcp", &authority)?);
        }
        if name == "disconnect_agent" {
            control.disconnect("mcp", &authority)?;
            return Ok(control.snapshot(Vec::new()));
        }
        if matches!(name, "adopt_candidate" | "reject_candidate") {
            let d: Decision = parse(args)?;
            let adopt = name == "adopt_candidate";
            let permit =
                control.acquire("mcp", if adopt { "adopt" } else { "reject" }, &authority)?;
            let task = self.tasks.get(d.task_id).await?;
            authorize(&self.settings.input_roots, &task)?;
            let root = crate::desktop::candidate_project(&self.tasks, d.task_id, d.run_id).await?;
            return crate::desktop::decide(
                &task,
                &root,
                d.candidate_id,
                d.expected_revision,
                adopt,
                &permit,
            )
            .await;
        }
        if name == "inspect_candidate" {
            let req: Decision = parse(args)?;
            let task = self.tasks.get(req.task_id).await?;
            authorize(&self.settings.input_roots, &task)?;
            let path =
                crate::desktop::candidate_project(&self.tasks, req.task_id, req.run_id).await?;
            let info = stage_control::inspect_candidate(&path, req.candidate_id).await?;
            if info.revision != req.expected_revision {
                return Err(ServiceError::new(
                    "STALE_REVISION",
                    "重建候选已变更，请重新获取列表",
                ));
            }
            return value(info);
        }
        if name == "list_candidates" {
            let req: Listing = parse(args)?;
            let task = self.tasks.get(req.task_id).await?;
            authorize(&self.settings.input_roots, &task)?;
            let path =
                crate::desktop::candidate_project(&self.tasks, req.task_id, req.run_id).await?;
            return value(stage_control::list_candidates(&path).await?);
        }
        let mut caller = self.clone();
        caller.tasks = self.tasks.as_actor("mcp", authority.clone());
        if review_tool || name == "start_component_project" {
            caller.tasks = caller
                .tasks
                .with_invocation_access(InvocationAccess::restricted(
                    self.settings.input_roots.clone(),
                ));
            if name == "start_component_project" {
                // The shared composer acquires the desktop slot. Pass the same
                // authenticated revision, session and listener through admission.
                return crate::desktop::MCP_AUTHORITY
                    .scope(
                        authority.clone(),
                        Box::pin(component_projects::start(&caller, args, authority)),
                    )
                    .await;
            }
            return crate::desktop::MCP_AUTHORITY
                .scope(
                    authority.clone(),
                    Box::pin(caller.agent_review(name, args, &authority)),
                )
                .await;
        }
        if matches!(
            name,
            "start_task" | "resume_task" | "create_generation_task"
        ) {
            let stop: Option<String> = take(&mut args, "stop_after")?;
            caller.tasks = caller.tasks.with_steps(stop.clone(), Default::default())?;
            if name == "create_generation_task" {
                let plan: Option<ReviewPlan> = take(&mut args, "review")?;
                if plan.is_some()
                    && (args.get("source_project_id").is_some()
                        || args.get("reshoot_options").is_some())
                {
                    return Err(ServiceError::new(
                        "INVALID_ARGUMENT",
                        "Review is unavailable for reshoots",
                    ));
                }
                caller.tasks = caller.tasks.with_review(plan.clone())?;
                let key = args.get("client_request_id").and_then(Value::as_str);
                let mut previous = key.and_then(|key| caller.tasks.known_request(key));
                if previous.is_none() {
                    caller.tasks = caller
                        .tasks
                        .with_permit(control.acquire("mcp", "prepare", &authority)?);
                    // A cold registry or a just-finished create may expose a
                    // replay only after admission. Check it before either
                    // transport can return a matching material intent.
                    caller.tasks.initialize().await?;
                    previous = key.and_then(|key| caller.tasks.known_request(key));
                }
                if let Some(task) = previous {
                    // Replaying the task is read-only, even while it is running.
                    // The inner creation path still compares the complete material intent.
                    authorize(&self.settings.input_roots, &task)?;
                    if task.requested_stop != stop
                        || task.review.as_ref().map(|state| &state.plan) != plan.as_ref()
                        || task.delegation_revision != authority.session.and(authority.revision)
                        || task
                            .agent_created
                            .is_some_and(|agent| agent != authority.session.is_some())
                    {
                        return Err(ServiceError::new(
                            "REQUEST_ID_CONFLICT",
                            "请求编号与原任务不一致",
                        ));
                    }
                }
            } else {
                let task = args
                    .get("task_id")
                    .and_then(Value::as_str)
                    .and_then(|id| Uuid::parse_str(id).ok());
                control.require_available(task)?;
                if let Some(id) = task {
                    let info = self.tasks.get(id).await?;
                    // Reject an out-of-date run without opening any file or
                    // returning the replacement run's identity.
                    if args
                        .get(if name == "resume_task" {
                            "expected_run_id"
                        } else {
                            "retry_failed_run_id"
                        })
                        .and_then(Value::as_str)
                        .and_then(|v| Uuid::parse_str(v).ok())
                        .is_some_and(|run| Some(run) != info.run_id)
                    {
                        return Err(ServiceError::new(
                            "STALE_RUN_ID",
                            "The task execution has changed",
                        ));
                    }
                    authorize(&self.settings.input_roots, &info)?;
                }
            }
        }
        let result = crate::desktop::MCP_AUTHORITY
            .scope(
                authority.clone(),
                Box::pin(caller.dispatch_inner(name, args)),
            )
            .await?;
        if component_read
            && authority
                .listener
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
        {
            return Err(denied());
        }
        if review_request || pinned_read {
            control.check("mcp", &authority)?;
        }
        Ok(result)
    }
}
