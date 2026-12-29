use super::*;

pub(super) async fn state(project: &Path) -> Result<Box<crate::project::PipelineStateFile>> {
    let bytes = read_durable_json_bytes(project.join("state.json")).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub(super) fn terminate(
    task: &mut TaskRecord,
    stage: &str,
    action: &str,
    reason: &str,
    code: &str,
) {
    let Some(review) = task.review.as_deref_mut() else {
        return;
    };
    let Some(run_id) = task.run_id else {
        return;
    };
    review.history.push(Record {
        stage: stage.to_owned(),
        decision: action.to_owned(),
        reason: reason.to_owned(),
        at: Utc::now(),
        run_id,
    });
    review.wait(None, Utc::now());
    review.closed = true;
    task.error = Some(TaskError {
        code: code.into(),
        message: reason.into(),
        failed_stage: task.stage,
        engine: None,
        exit_code: None,
        classification: None,
        classification_is_heuristic: false,
        classification_version: None,
        termination: None,
        failure_id: None,
        log_sources: Vec::new(),
    });
    task.status = TaskStatus::Failed;
    task.substage = None;
    task.stage = Some(PipelineStage::Failed);
    task.result = None;
    if let Some(run) = task.runs.last_mut().filter(|run| run.run_id == run_id) {
        run.status = Some(TaskStatus::Failed);
        run.error = task.error.clone();
        run.ended_at = Some(Utc::now());
    }
}

impl TaskService {
    /// Caller holds the task gate. Do not notify consumers of a decision
    /// until it is durable. Failure restores the previous revision.
    pub(super) async fn save_review(&self, mut task: TaskRecord) -> Result<()> {
        let id = task.task_id;
        let before = {
            let mut records = self.records();
            let entry = records.tasks.get_mut(&id).ok_or_else(stale)?;
            if entry.revision != task.revision
                || entry.run_id != task.run_id
                || entry.status != TaskStatus::Waiting
            {
                return Err(stale());
            }
            task.revision += 1;
            task.updated_at = Utc::now();
            std::mem::replace(entry, task.clone())
        };
        if let Err(error) = self.persist().await {
            self.records().tasks.insert(id, before);
            return Err(error);
        }
        self.review_tickets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        self.operations.finish_task(&task).await;
        self.notify(id);
        Ok(())
    }

    pub(crate) fn with_review(mut self, plan: Option<ReviewPlan>) -> Result<Self> {
        if let Some(options) = plan.as_ref() {
            options.validate()?;
            self.review_auth()?;
        }
        self.review_plan = plan;
        Ok(self)
    }

    pub(in crate::tasks) fn review_auth(&self) -> Result<(&str, Uuid, u64)> {
        let source = self
            .actor
            .as_deref()
            .filter(|a| matches!(*a, "cli" | "mcp"))
            .ok_or_else(denied)?;
        let session = self.authority.session.ok_or_else(denied)?;
        let revision = self.control.check(source, &self.authority)?;
        Ok((source, session, revision))
    }

    pub(crate) async fn check_review_resume(
        &self,
        task: &TaskRecord,
        saved: &crate::project::PipelineStateFile,
        permit: &Permit,
    ) -> Result<()> {
        let step = stage_control::review_waiting(saved);
        let Some(review) = task.review.as_deref() else {
            if step.is_some() {
                return Err(required());
            }
            return Ok(());
        };
        review.ensure_open()?;
        if !permit.agent() {
            return Err(denied());
        }
        let Some(step) = step.or(review.pending.as_deref()) else {
            return if self.review_approval.is_some() {
                Err(stale())
            } else {
                Ok(())
            };
        };
        let approved = self.review_approval.as_ref().ok_or_else(required)?;
        if stage_control::review_waiting(saved) != Some(step)
            || step != approved.stage
            || task.run_id != Some(approved.record.run_id)
            || task.revision != approved.revision
        {
            return Err(stale());
        }
        if approved.record.decision == "retry"
            && PipelineRunner::checked_stage_changes(saved, self.overrides)?.is_none()
        {
            return Err(invalid());
        }
        let root = task.project_path.as_deref().ok_or_else(stale)?;
        let identity = evidence::identity(step, root).await?;
        if identity != approved.identity {
            return Err(stale());
        }
        Ok(())
    }

    pub(crate) fn check_review_admission(
        &self,
        task: &mut TaskRecord,
        permit: &Permit,
        next: Uuid,
    ) -> Result<()> {
        let Some(review) = task.review.as_deref_mut() else {
            return Ok(());
        };
        review.ensure_open()?;
        if !permit.agent() || self.review_auth()?.2 != permit.revision() {
            return Err(denied());
        }
        if let Some(approval) = &self.review_approval {
            if task.revision != approval.revision
                || task.run_id != Some(approval.record.run_id)
                || review.pending.as_deref() != Some(approval.stage.as_str())
            {
                return Err(stale());
            }
            review.begin_transition(approval.record.clone(), next)?;
        } else if review.pending.is_some() {
            return Err(required());
        }
        Ok(())
    }

    pub(crate) fn spawn_review_expiry(&self) {
        let service = self.clone();
        tauri::async_runtime::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(5));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                let expired = service
                    .records()
                    .tasks
                    .values()
                    .filter(|task| {
                        task.status == TaskStatus::Waiting
                            && task.review.as_deref().is_some_and(ReviewState::expired)
                    })
                    .map(|t| t.task_id)
                    .collect::<Vec<_>>();
                for id in expired {
                    let gate = service.gate.lock().await;
                    let task = service.records().tasks.get(&id).cloned();
                    let Some(mut task) = task.filter(|t| {
                        t.status == TaskStatus::Waiting
                            && t.review.as_deref().is_some_and(ReviewState::expired)
                    }) else {
                        continue;
                    };
                    if let Some(stage) = task.review.as_deref().and_then(|r| r.pending.clone()) {
                        terminate(
                            &mut task,
                            &stage,
                            "timeout",
                            "The review deadline elapsed.",
                            "REVIEW_TIMEOUT",
                        );
                        if let Err(e) = service.save_review(task).await {
                            tracing::warn!(code=%e.code,"Could not persist expired review");
                        }
                    }
                    drop(gate);
                }
            }
        });
    }
}
