//! External visual review is opt-in. Only the goal, bounded decisions and
//! deadlines travel with a task; transport credentials and grants never do.
mod evidence;
mod lifecycle;
#[cfg(test)]
mod tests;

use super::*;
use crate::desktop::Permit;
use crate::pipeline::stage_control::{self, StageOverrides};
use lifecycle::terminate;
use serde_json::json;

fn invalid() -> ServiceError {
    ServiceError::new("INVALID_ARGUMENT", "Invalid review parameters")
}
fn stale() -> ServiceError {
    ServiceError::new(
        "STALE_EVIDENCE",
        "Review evidence changed. Inspect the current run again.",
    )
}
fn required() -> ServiceError {
    ServiceError::new(
        "REVIEW_REQUIRED",
        "An authorized review decision is required.",
    )
}
fn closed() -> ServiceError {
    ServiceError::new(
        "REVIEW_CLOSED",
        "Review has ended. The project is retained without delivery.",
    )
}
fn denied() -> ServiceError {
    ServiceError::new(
        "AGENT_REQUIRED",
        "A current delegated Agent session is required.",
    )
}
fn default_retries() -> u8 {
    2
}
fn default_timeout() -> u32 {
    30
}
fn default_output() -> String {
    "ply".into()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ReviewPlan {
    pub goal: String,
    #[serde(default = "default_retries")]
    pub max_retries: u8,
    #[serde(default = "default_timeout")]
    pub timeout_minutes: u32,
    #[serde(default = "default_output")]
    pub output: String,
}
fn text_ok(text: &str) -> bool {
    !text.trim().is_empty() && text.chars().count() <= 1024 && !text.contains('\0')
}
impl ReviewPlan {
    pub(crate) fn validate(&self) -> Result<()> {
        if !text_ok(&self.goal)
            || self.max_retries > 5
            || !(1..=1440).contains(&self.timeout_minutes)
            || !matches!(
                self.output.as_str(),
                "ply" | "compressed-ply" | "sog" | "spz"
            )
        {
            return Err(invalid());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    stage: String,
    decision: String,
    reason: String,
    at: DateTime<Utc>,
    run_id: Uuid,
}

/// A resume can become durable in the task registry just before the runner
/// consumes its old gate. This links exactly those two runs, never a grant.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Transition {
    run: Uuid,
    checkpoint_run: Uuid,
    stage: String,
    deadline: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReviewState {
    pub plan: ReviewPlan,
    pending: Option<String>,
    deadline: Option<DateTime<Utc>>,
    closed: bool,
    history: Vec<Record>,
    /// Pending mask edits in this checkpoint. Remember what must be seen,
    /// never an assertion that a previous session has already seen it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    recheck_views: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transition: Option<Transition>,
}

impl ReviewState {
    pub(super) fn new(plan: ReviewPlan) -> Self {
        Self {
            plan,
            pending: None,
            deadline: None,
            closed: false,
            history: Vec::new(),
            recheck_views: Vec::new(),
            transition: None,
        }
    }
    pub(crate) fn checkpoint(&self) -> Value {
        json!({"pending":self.pending,"closed":self.closed || self.expired()})
    }
    pub(crate) fn summary(&self) -> Value {
        json!({"goal":self.plan.goal,"output":self.plan.output,"maxRetries":self.plan.max_retries,
            "timeoutMinutes":self.plan.timeout_minutes,"pending":self.pending,"deadline":self.deadline,
            "closed":self.closed,"history":self.history})
    }
    pub(super) fn wait(&mut self, stage: Option<&str>, now: DateTime<Utc>) {
        self.transition = None;
        self.recheck_views.clear();
        self.pending = stage.map(str::to_owned);
        self.deadline =
            stage.map(|_| now + chrono::Duration::minutes(i64::from(self.plan.timeout_minutes)));
    }
    fn checkpoint_run(&self, run: Uuid, stage: &str) -> Uuid {
        self.transition
            .as_ref()
            .filter(|t| t.run == run && t.stage == stage)
            .map_or(run, |t| t.checkpoint_run)
    }

    fn begin_transition(&mut self, record: Record, next: Uuid) -> Result<()> {
        let checkpoint_run = self.checkpoint_run(record.run_id, &record.stage);
        let deadline = self.deadline.take().ok_or_else(stale)?;
        self.transition = Some(Transition {
            run: next,
            checkpoint_run,
            stage: record.stage.clone(),
            deadline,
        });
        self.history.push(record);
        self.pending = None;
        Ok(())
    }
    fn expired(&self) -> bool {
        self.deadline.is_some_and(|end| end <= Utc::now())
    }
    fn ensure_open(&self) -> Result<()> {
        self.plan.validate()?;
        if self.closed || self.expired() {
            return Err(closed());
        }
        Ok(())
    }
    fn remaining(&self, stage: &str) -> usize {
        usize::from(self.plan.max_retries).saturating_sub(
            self.history
                .iter()
                .filter(|r| r.stage == stage && matches!(r.decision.as_str(), "correct" | "retry"))
                .count(),
        )
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Decision {
    pub evidence: String,
    pub decision: String,
    pub reason: String,
    #[serde(default)]
    pub visual: bool,
    #[serde(default)]
    pub patch: Option<Value>,
    #[serde(default)]
    pub overrides: StageOverrides,
}

#[derive(Clone)]
pub(super) struct Approval {
    pub(super) stage: String,
    revision: u64,
    identity: String,
    record: Record,
}

/// In memory only. A new session or desktop instance must re-inspect the run.
#[derive(Clone)]
pub(super) struct Ticket {
    directory: Arc<tempfile::TempDir>,
    run: Uuid,
    session: Uuid,
    control: u64,
    revision: u64,
    stage: String,
    identity: String,
    digest: String,
    files: Vec<(PathBuf, String)>,
    editable_views: Vec<(String, (u32, u32))>,
    remaining_views: Vec<String>,
}

pub(super) async fn pending_from_disk(
    root: &Path,
) -> Option<Box<crate::project::PipelineStateFile>> {
    let state = lifecycle::state(root).await.ok()?;
    stage_control::review_waiting(&state)?;
    Some(state)
}

pub(super) fn recover_wait(
    task: &mut TaskRecord,
    state: &crate::project::PipelineStateFile,
    run: Uuid,
) -> Option<(PipelineStage, &'static str)> {
    let pending = stage_control::review_waiting(state);
    if let Some(step) = stage_control::recovered_waiting(state, run) {
        if let Some(review) = task.review.as_deref_mut() {
            review.wait(pending, task.updated_at);
        } else if pending.is_some() {
            return None;
        }
        return Some(step);
    }
    // Never replay the old approval. Only reopen the *same* unconsumed
    // checkpoint, with the original deadline and a new evidence requirement.
    let stage = pending?;
    let review = task.review.as_deref_mut()?;
    let transition = review
        .transition
        .as_ref()
        .filter(|t| t.run == run && t.stage == stage)?;
    let step = stage_control::recovered_waiting(state, transition.checkpoint_run)?;
    review.pending = Some(stage.to_owned());
    review.deadline = Some(transition.deadline);
    Some(step)
}

pub(crate) fn actions(task: &TaskRecord) -> Vec<&'static str> {
    if task.project_deleted {
        return vec![];
    }
    if task.status.active() {
        return vec!["status", "cancel"];
    }
    if let Some(review) = task.review.as_deref() {
        if review.closed || review.expired() {
            return vec!["status"];
        }
        if let Some(stage) = &review.pending {
            let mut result = vec!["review.inspect", "review.reject", "review.approve"];
            if review.remaining(stage) > 0 {
                result.push(if stage == "masks" {
                    "review.correct"
                } else {
                    "review.retry"
                });
            }
            if stage == "reconstruction" {
                result.push("artifact.list");
            }
            return result;
        }
    }
    match task.status {
        TaskStatus::Waiting if task.substage.as_deref() == Some("reconstruction") => {
            vec!["resume", "artifact.list"]
        }
        status if status.can_continue() => vec!["resume"],
        TaskStatus::Completed => vec!["render", "export"],
        _ => vec!["status"],
    }
}

pub(crate) fn check_plain_resume(task: &TaskRecord) -> Result<()> {
    if let Some(review) = task.review.as_deref() {
        review.ensure_open()?;
        if review.pending.is_some() {
            return Err(required());
        }
    }
    Ok(())
}

pub(crate) fn check_candidate_decision(task: &TaskRecord, permit: &Permit) -> Result<()> {
    if let Some(review) = task.review.as_deref() {
        review.ensure_open()?;
        if !permit.agent() {
            return Err(denied());
        }
        if review
            .pending
            .as_deref()
            .is_some_and(|s| s != "reconstruction")
        {
            return Err(required());
        }
    }
    Ok(())
}

impl Decision {
    fn validate(&self, stage: &str) -> Result<()> {
        if !matches!(stage, "masks" | "reconstruction" | "delivery")
            || !text_ok(&self.reason)
            || self.evidence.len() != 64
            || !self.evidence.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid());
        }
        self.overrides.validate()?;
        if self.decision != "reject" && stage != "reconstruction" && !self.visual {
            return Err(ServiceError::new(
                "VISUAL_REVIEW_REQUIRED",
                "Inspect the original images and review views before deciding.",
            ));
        }
        let training = self.overrides.training_steps.is_some()
            || self.overrides.max_resolution.is_some()
            || self.overrides.max_splats.is_some();
        let reconstruction =
            self.overrides.max_features.is_some() || self.overrides.matching.is_some();
        let valid = match self.decision.as_str() {
            "approve" | "reject" => self.patch.is_none() && self.overrides.is_empty(),
            "correct" => {
                stage == "masks"
                    && self.patch.as_ref().is_some_and(Value::is_object)
                    && self.overrides.is_empty()
            }
            "retry" => {
                self.patch.is_none()
                    && match stage {
                        "delivery" => training && !reconstruction,
                        "reconstruction" => reconstruction && !training,
                        _ => false,
                    }
            }
            _ => false,
        };
        valid.then_some(()).ok_or_else(invalid)
    }
}

impl TaskService {
    pub(crate) async fn review_decide(
        &self,
        id: Uuid,
        run: Uuid,
        decision: Decision,
        engines: EnginePaths,
        telemetry: Option<TelemetryService>,
    ) -> Result<Value> {
        let service = self.clone();
        // The desktop, not the response stream, owns an accepted mutation.
        tokio::spawn(async move {
            service
                .decide_inner(id, run, decision, engines, telemetry)
                .await
        })
        .await
        .map_err(|_| ServiceError::new("REVIEW_FAILED", "The review could not be completed"))?
    }

    async fn decide_inner(
        &self,
        id: Uuid,
        run: Uuid,
        decision: Decision,
        engines: EnginePaths,
        telemetry: Option<TelemetryService>,
    ) -> Result<Value> {
        let (source, session, control) = self.review_auth()?;
        let permit = self.control.acquire(source, "review", &self.authority)?;
        let (mut task, project, stage) = evidence::waiting(self, id, run).await?;
        decision.validate(&stage)?;
        let ticket = self
            .review_tickets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .cloned()
            .ok_or_else(stale)?;
        if ticket.run != run
            || ticket.revision != task.revision
            || ticket.stage != stage
            || ticket.session != session
            || ticket.control != control
            || ticket.digest != decision.evidence
        {
            return Err(stale());
        }
        if stage == "masks"
            && decision.decision == "approve"
            && (ticket.editable_views.is_empty() || !ticket.remaining_views.is_empty())
        {
            return Err(ServiceError::new(
                "INSUFFICIENT_EVIDENCE",
                "Inspect pending masks and all views listed in remainingViews before approval",
            ));
        }
        if let Some(patch) = &decision.patch {
            let view = patch["view"].as_str().ok_or_else(invalid)?;
            let (_, size) = ticket
                .editable_views
                .iter()
                .find(|(observed, _)| observed == view)
                .ok_or_else(stale)?;
            crate::pipeline::runner::review_masks::validate_strokes(patch, *size)?;
        }
        ticket.verify().await?;
        if ticket.identity != evidence::identity(&stage, &project).await? {
            return Err(stale());
        }
        self.review_auth()?;
        self.authorized_start_inputs(&task)?;
        if permit.handoff().is_cancelled() || permit.token().is_cancelled() {
            return Err(stale());
        }
        let review = task.review.as_deref().ok_or_else(required)?;
        review.ensure_open()?;
        let retry = matches!(decision.decision.as_str(), "retry" | "correct");
        if decision.decision == "reject" || retry && review.remaining(&stage) == 0 {
            let _gate = self.gate.lock().await;
            self.review_auth()?;
            review.ensure_open()?;
            let exhausted = decision.decision != "reject";
            let code = if exhausted {
                "REVIEW_EXHAUSTED"
            } else {
                "REVIEW_REJECTED"
            };
            terminate(
                &mut task,
                &stage,
                if exhausted { "exhausted" } else { "reject" },
                &decision.reason,
                code,
            );
            self.save_review(task).await?;
            return Ok(json!({"taskId":id,"runId":run,"status":"failed","code":code}));
        }
        let record = Record {
            stage: stage.clone(),
            run_id: run,
            decision: decision.decision.clone(),
            reason: decision.reason,
            at: Utc::now(),
        };
        if retry && stage != "delivery" {
            // Debit the attempt before touching artifacts. An interrupted
            // correction cannot be retried with a replenished budget.
            {
                let _gate = self.gate.lock().await;
                self.review_auth()?;
                let review = task.review.as_deref_mut().ok_or_else(required)?;
                review.ensure_open()?;
                if let Some(patch) = &decision.patch {
                    let view = patch["view"].as_str().ok_or_else(invalid)?;
                    if !review.recheck_views.iter().any(|v| v == view) {
                        review.recheck_views.push(view.to_owned());
                    }
                }
                review.history.push(record);
                self.save_review(task).await?;
            }
            let change = if stage == "masks" {
                let token = permit.token();
                let handoff = permit.handoff();
                let patch = decision.patch.ok_or_else(invalid)?;
                let result = crate::pipeline::runner::review_masks::correct(
                    &project,
                    &ticket.identity,
                    patch,
                    token.clone(),
                );
                tokio::pin!(result);
                tokio::select! {
                    biased;
                    _=handoff.cancelled()=>{token.cancel();result.await?},
                    result=&mut result=>result?,
                }
            } else {
                crate::desktop::review_candidate(
                    self,
                    &permit,
                    engines,
                    id,
                    run,
                    decision.overrides,
                )
                .await?
            };
            return Ok(
                json!({"taskId":id,"runId":run,"stage":stage,"status":"waiting","result":change,"requiresInspection":true}),
            );
        }
        let mut caller = self
            .with_permit(permit)
            .with_steps(None, decision.overrides)?;
        caller.review_approval = Some(Approval {
            stage,
            revision: task.revision,
            identity: ticket.identity,
            record,
        });
        let receipt = caller
            .start_selected(id, Some(run), None, engines, telemetry)
            .await?;
        self.review_tickets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        Ok(
            json!({"taskId":receipt.task_id,"runId":receipt.run_id,"accepted":receipt.accepted,"status":receipt.status,"revision":receipt.revision}),
        )
    }
}
