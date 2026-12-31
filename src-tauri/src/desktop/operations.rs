//! Independent commands share the same desktop lease as generation. The
//! durable receipt precedes launch; a lost caller never owns the worker.
use super::{artifacts::Artifacts, Authority, Permit};
use crate::{
    project::manager::{atomic_write_json, read_durable_json_bytes},
    tasks::{Result, ServiceError, TaskRecord, TaskService},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};
use tokio::sync::Mutex;
use uuid::Uuid;

#[cfg(test)]
mod tests;

#[derive(Clone)]
pub(crate) struct Operations {
    root: PathBuf,
    rows: Arc<Mutex<BTreeMap<Uuid, Record>>>,
    pub artifacts: Artifacts,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    operation_id: Uuid,
    source: String,
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    summary: Option<String>,
    status: String,
    // Live Brush iterations are advisory. Only a committed output means 100%.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    progress: Option<(u64, u64)>,
    started_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
    request_id: String,
    fingerprint: String,
    scope: String,
    revision: u64,
    task_id: Option<Uuid>,
    run_id: Option<Uuid>,
    project_id: Option<Uuid>,
    // Pin the reason to this run. Looking at the task's latest run on replay
    // could turn an earlier manual pause into a review, or vice versa.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    review_checkpoint: Option<Value>,
    // Only the GUI generation chain publishes immediately. Distinguish it
    // from old GUI candidates and from deliberate agent/CLI experiments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manual_generation: Option<ManualGeneration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    publication_started_at: Option<DateTime<Utc>>,
    result: Option<Value>,
    // Never returned to callers: this is uncommitted until both the artifact
    // index and the public delivery have been independently verified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_result: Option<Value>,
    failure: Option<ServiceError>,
    #[serde(skip)]
    needs_flush: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManualGeneration {
    from_artifact: Option<Uuid>,
}

impl Record {
    fn view(&self) -> Value {
        let result = self.result.as_ref().unwrap_or(&Value::Null);
        let hardware = result
            .pointer("/device/hardware")
            .filter(|plan| {
                plan["deviceName"].is_string() && plan["selection"]["localDeviceId"].is_string()
            })
            .map(|plan| {
                json!({
                    "deviceName":plan["deviceName"],"colmapBackend":plan["colmapBackend"],
                    "brushTotalMemoryMb":plan["brushTotalMemoryMb"],
                    "selection":{
                        "localDeviceId":plan["selection"]["localDeviceId"],
                        "deviceKind":plan["selection"]["deviceKind"],
                        "selectionConfidence":plan["selection"]["selectionConfidence"]
                    }
                })
            });
        // A decision returns an artifact. Its 'output' is a private snapshot,
        // not a user delivery. Use the original delivery and the same training
        // parameters as the version being selected, never the current project.
        let decision = matches!(
            self.kind.as_str(),
            "adopt" | "reject" | "adoptModel" | "rejectModel"
        );
        let output = if decision {
            result.get("sourceOutput")
        } else {
            result.get("path").or_else(|| result.get("output"))
        };
        let training_steps = match self.kind.as_str() {
            "training" => result
                .pointer("/actualParameters/steps")
                .or_else(|| result.pointer("/actualParameters/iterations")),
            "adoptModel" | "rejectModel" => result.pointer("/parameters/actual/steps"),
            _ => None,
        }
        .and_then(Value::as_u64);
        let mut parameters = crate::components::display_parameters(result);
        let retraining = self.source == "cli"
            && self.kind == "training"
            && matches!(self.summary.as_deref(), Some("brush" | "instantgs"));
        if (self.manual_generation.is_some() || retraining) && parameters.is_null() {
            let keys: &[&str] = match (self.kind.as_str(), self.summary.as_deref()) {
                ("sfm", Some("colmap")) => &["maxFeatures", "maxImageSize"],
                ("training", Some("brush")) => &["maxResolution", "maxSplats"],
                _ => &[],
            };
            for &key in keys {
                if let Some(value) = result["actualParameters"][key].as_u64() {
                    parameters[key] = json!(value);
                }
            }
            if self.kind == "training" && self.summary.as_deref() == Some("brush") {
                if let Some(limit) = result["requestedMaxResolution"].as_u64() {
                    parameters["requestedMaxResolution"] = json!(limit);
                }
            }
        }
        json!({
            "operationId":self.operation_id,"source":self.source,"kind":self.kind,
            "summary":self.summary.as_ref().unwrap_or(&self.kind),
            "agentCreated": self.scope.starts_with("agent:"),
            "manualGeneration":self.manual_generation.is_some(),
            "retraining":retraining,
            "fromArtifact":self.manual_generation.as_ref().and_then(|generation| generation.from_artifact),
            "published":self.manual_generation.is_some() && result["published"]==true,
            "publicationStartedAt":self.publication_started_at,
            "engine":result.get("engine"),
            "resolvedHardware":hardware,
            "engineParameters":parameters,
            "sfmQuality":result["actualParameters"]["quality"].as_str()
                .filter(|q| self.kind=="sfm" && matches!(*q, "fast" | "balanced" | "high")),
            "matching":result["actualParameters"]["matching"].as_str()
                .filter(|m| self.kind=="sfm" && matches!(*m,"sequential"|"exhaustive")),
            "trainingQuality":result["actualParameters"]["quality"].as_str()
                .filter(|q| self.kind == "training" && matches!(*q, "fast" | "balanced" | "high")),
            "registeredImages":result["registeredImages"].as_u64(),
            "output":output,"trainingSteps":training_steps,
            "frameCount":result.get("frameCount"),"samplingFps":result.get("samplingFps"),
            "imageFormat":result.get("imageFormat"),"splatCount":result.get("splatCount"),
            "format":result.get("format"),"artifactId":result.get("artifactId"),
            "revision":result.get("revision"),"fileSize":result.get("fileSize"),
            "status":self.status,"startedAt":self.started_at,"endedAt":self.ended_at,
            "taskId":self.task_id,"runId":self.run_id,"projectId":self.project_id,
            "progress":if self.status=="completed"{Some(100.0)}else{self.progress.map(|(done,total)| (100.0*done as f64/total as f64).min(99.9))},
            "current":self.progress.map(|p|p.0),"total":self.progress.map(|p|p.1),
            "error":self.failure.as_ref().map(|e|&e.message),
            "errorCode":self.failure.as_ref().map(|e|&e.code)
        })
    }

    pub fn receipt(&self) -> Result<Value> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        let mut value = self.view();
        if let Some(checkpoint) = &self.review_checkpoint {
            value["review"] = checkpoint.clone();
        }
        value["result"] = self.result.clone().unwrap_or(Value::Null);
        value["requestId"] = json!(self.request_id);
        Ok(value)
    }
}

pub(super) enum Admission {
    Existing(Value),
    New(Permit, PendingOperation),
}

/// Only requests that pass project binding are executions. A missing or
/// mismatched project drops this reservation along with the desktop lease.
pub(super) struct PendingOperation(Box<Record>);

impl PendingOperation {
    /// Only project retraining pins a CLI training engine before work starts.
    /// Standalone training retains its existing, empty summary.
    pub(super) fn retraining(&mut self, engine: &str) {
        self.0.summary = Some(engine.to_owned());
    }
}

impl Operations {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root: root.join("desktop-operations-v1"),
            rows: Default::default(),
            artifacts: Artifacts::new(root.join("desktop-artifacts-v1")),
        }
    }

    async fn save(&self, r: &Record) -> Result<()> {
        let file = self.root.join(format!("{}.json", r.operation_id));
        let mut result = atomic_write_json(&file, r).await;
        // A released worker cannot replay its side effects to obtain another
        // receipt. Retry the same terminal bytes on transient file contention.
        if r.ended_at.is_some() {
            for delay in [25, 100] {
                if result.is_ok() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
                result = atomic_write_json(&file, r).await;
            }
        }
        result.map_err(Into::into)
    }

    pub async fn load(&self, service: &TaskService) -> Result<()> {
        let mut rows = self.rows.lock().await;
        if !self.root.try_exists()? {
            return Ok(());
        }
        // The registry has already reconciled publication and artifact loss.
        // Take one snapshot rather than reopening the task gate per receipt.
        let tasks: BTreeMap<_, _> = service
            .all()
            .await?
            .into_iter()
            .map(|t| (t.task_id, t))
            .collect();
        let mut dir = tokio::fs::read_dir(&self.root).await?;
        while let Some(entry) = dir.next_entry().await? {
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "json")
                || !entry.file_type().await?.is_file()
            {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(|n| n.to_str())
                .and_then(|n| Uuid::parse_str(n).ok())
            else {
                continue;
            };
            let mut r: Record = serde_json::from_slice(&read_durable_json_bytes(path).await?)?;
            if id != r.operation_id {
                return Err(ServiceError::new(
                    "INVALID_DATA",
                    "Operation identity mismatch",
                ));
            }
            let bound = r
                .task_id
                .and_then(|task| tasks.get(&task))
                .filter(|t| t.run_id == r.run_id);
            if let Some(task) = bound.filter(|t| {
                r.status == "completed"
                    && t.error
                        .as_ref()
                        .is_some_and(|e| e.code == "ARTIFACT_UNAVAILABLE")
            }) {
                r.update_task(task);
                self.save(&r).await?;
            } else if r.ended_at.is_none() {
                let task = if r.task_id.is_some() {
                    bound
                } else if matches!(r.kind.as_str(), "generate" | "resume") {
                    // A crash can separate the task registry commit from the
                    // CLI receipt. Recover only by the durable operation key.
                    tasks.values().find(|t| {
                        t.runs.last().is_some_and(|run| {
                            run.operation_id == Some(id) && t.run_id == Some(run.run_id)
                        })
                    })
                } else {
                    None
                };
                if let Some(t) = task {
                    r.update_task(t)
                } else if let Some((result, at)) = self.recover_delivery(&r).await {
                    r.status = "completed".into();
                    r.result = Some(result);
                    r.ended_at = Some(at);
                } else {
                    r.status = "interrupted".into();
                    r.ended_at = Some(Utc::now());
                }
                r.pending_result = None;
                self.save(&r).await?;
            }
            rows.insert(id, r);
        }
        Ok(())
    }

    async fn recover_delivery(&self, r: &Record) -> Option<(Value, DateTime<Utc>)> {
        let current = if r.manual_generation.is_some() && r.kind == "training" {
            let (_, metadata) = crate::project::catalog::load_registered_project(r.project_id?)
                .await
                .ok()?;
            metadata.adopted_artifact_id()
        } else {
            None
        };
        self.committed_delivery(r, current).await
    }

    async fn committed_delivery(
        &self,
        r: &Record,
        current: Option<Uuid>,
    ) -> Option<(Value, DateTime<Utc>)> {
        let artifact = self.artifacts.registered(r.operation_id).await.ok()??;
        if artifact.project.as_ref().map(|p| p.project_id) != r.project_id {
            return None;
        }
        let mut result = r
            .pending_result
            .clone()
            .unwrap_or_else(|| json!({"output":artifact.source_output,"recovered":true}));
        if r.manual_generation.is_some() && r.kind == "training" {
            // The metadata switch is the commit point, not the existence of a
            // PLY. On a crash between registration and publication do not
            // select a version or report an unpublished model as successful.
            if current != Some(artifact.id) {
                return None;
            }
            result["published"] = json!(true);
            if let Some(from) = r.manual_generation.as_ref().and_then(|m| m.from_artifact) {
                result["fromArtifact"] = json!(from);
            }
        }
        let output = PathBuf::from(result.get("output")?.as_str()?);
        if self.artifacts.find_output(&output).await.ok()?? != artifact.id {
            return None;
        }
        result["artifactId"] = json!(artifact.id);
        if let Some(project) = r.project_id {
            result["projectId"] = json!(project);
        }
        result["revision"] = json!(artifact.revision);
        Some((result, artifact.created_at))
    }

    pub(super) async fn stage_delivery(&self, id: Uuid, result: &Value) -> Result<()> {
        let mut rows = self.rows.lock().await;
        let record = rows.get_mut(&id).expect("admitted operation");
        // The trainer has finished and its output has been verified. Delivering
        // the artifact and switching the project model are one publication step.
        if record.manual_generation.is_some() && record.kind == "training" {
            record.publication_started_at.get_or_insert_with(Utc::now);
        }
        record.pending_result = Some(result.clone());
        self.save(record).await
    }

    pub async fn views(&self) -> Vec<Value> {
        let rows = self.rows.lock().await;
        let mut ordered = rows
            .values()
            // Before a generation has a project or a run its receipt is
            // only a replay guard, not a standalone project operation.
            .filter(|r| {
                r.task_id.is_none()
                    && (r.project_id.is_some() || !matches!(r.kind.as_str(), "generate" | "resume"))
            })
            .collect::<Vec<_>>();
        ordered.sort_by_key(|r| std::cmp::Reverse(r.started_at));
        ordered.into_iter().map(Record::view).collect()
    }

    pub(super) async fn get(&self, id: Uuid) -> Result<Value> {
        let rows = self.rows.lock().await;
        rows.get(&id)
            .ok_or_else(|| ServiceError::new("OPERATION_NOT_FOUND", "执行记录不存在"))?
            .receipt()
    }

    pub(super) async fn admit(
        &self,
        service: &TaskService,
        auth: &Authority,
        kind: &str,
        request_id: &str,
        fingerprint: String,
    ) -> Result<Admission> {
        if request_id.trim().is_empty()
            || request_id.len() > 200
            || request_id.contains(char::is_control)
        {
            return Err(ServiceError::new("INVALID_ARGUMENT", "Invalid request ID"));
        }
        // Even an unversioned local write belongs to the owner at arrival.
        // Recheck that same version after any pending registry flush.
        let pinned = Authority {
            revision: Some(service.control.check("cli", auth)?),
            ..auth.clone()
        };
        let auth = &pinned;
        let rows = self.rows.lock().await;
        service.control.check("cli", auth)?;
        let scope = auth.session.map_or_else(
            || "local".to_owned(),
            |_| format!("agent:{}", auth.revision.unwrap_or_default()),
        );
        // Authentication above always requires the current session. The
        // old revision is provenance, not permission to run the same job
        // twice when a response was lost across a restart.
        if let Some(r) = rows
            .values()
            .filter(|r| {
                r.source == "cli"
                    && r.request_id == request_id
                    && (r.scope == scope
                        || (auth.session.is_some() && r.scope.starts_with("agent:")))
            })
            .max_by_key(|r| (r.scope == scope, r.started_at))
        {
            if r.fingerprint != fingerprint {
                return Err(ServiceError::new(
                    "REQUEST_ID_CONFLICT",
                    "请求编号已用于不同参数",
                ));
            }
            return Ok(Admission::Existing(r.receipt()?));
        }
        let permit = service.control.acquire("cli", kind, auth)?;
        let r = Record {
            operation_id: permit.id(),
            source: "cli".into(),
            kind: kind.into(),
            summary: None,
            status: "preparing".into(),
            progress: None,
            started_at: Utc::now(),
            ended_at: None,
            request_id: request_id.into(),
            fingerprint,
            scope,
            revision: permit.revision(),
            pending_result: None,
            task_id: None,
            run_id: None,
            review_checkpoint: None,
            project_id: None,
            manual_generation: None,
            publication_started_at: None,
            result: None,
            failure: None,
            needs_flush: false,
        };
        Ok(Admission::New(permit, PendingOperation(Box::new(r))))
    }

    /// Start a non-CLI operation while its owner holds the shared desktop permit.
    pub(crate) async fn start_project(
        &self,
        permit: &Permit,
        source: &str,
        kind: &str,
        project_id: Uuid,
        summary: &str,
    ) -> Result<()> {
        self.insert_project(permit, source, kind, project_id, summary, None)
            .await
    }

    pub(crate) async fn start_project_from(
        &self,
        permit: &Permit,
        source: &str,
        kind: &str,
        project_id: Uuid,
        summary: &str,
        from_artifact: Option<Uuid>,
    ) -> Result<()> {
        let manual =
            (source == "gui" && !permit.agent()).then_some(ManualGeneration { from_artifact });
        self.insert_project(permit, source, kind, project_id, summary, manual)
            .await
    }

    async fn insert_project(
        &self,
        permit: &Permit,
        source: &str,
        kind: &str,
        project_id: Uuid,
        summary: &str,
        manual_generation: Option<ManualGeneration>,
    ) -> Result<()> {
        if project_id.is_nil() || source != permit.source() {
            return Err(ServiceError::new(
                "PROJECT_MISMATCH",
                "Invalid operation owner",
            ));
        }
        let mut rows = self.rows.lock().await;
        if rows.contains_key(&permit.id()) {
            return Err(ServiceError::new(
                "REQUEST_ID_CONFLICT",
                "Operation already started",
            ));
        }
        let r = Record {
            operation_id: permit.id(),
            source: source.into(),
            kind: kind.into(),
            summary: Some(summary.into()),
            status: "running".into(),
            progress: None,
            started_at: Utc::now(),
            ended_at: None,
            request_id: permit.id().to_string(),
            fingerprint: String::new(),
            scope: if permit.agent() {
                format!("agent:{}", permit.revision())
            } else {
                "local".into()
            },
            revision: permit.revision(),
            task_id: None,
            run_id: None,
            review_checkpoint: None,
            project_id: Some(project_id),
            manual_generation,
            publication_started_at: None,
            result: None,
            pending_result: None,
            failure: None,
            needs_flush: false,
        };
        tokio::fs::create_dir_all(&self.root).await?;
        self.save(&r).await?;
        rows.insert(permit.id(), r);
        drop(rows);
        permit.notify();
        Ok(())
    }

    pub(super) async fn running(
        &self,
        pending: PendingOperation,
        project: Option<Uuid>,
    ) -> Result<Value> {
        let mut record = *pending.0;
        if project.is_none_or(|id| id.is_nil())
            && !matches!(record.kind.as_str(), "generate" | "resume")
        {
            return Err(ServiceError::new(
                "PROJECT_REQUIRED",
                "An operation must belong to a project",
            ));
        }
        record.project_id = project;
        record.status = "running".into();
        let receipt = record.receipt()?;
        tokio::fs::create_dir_all(&self.root).await?;
        self.save(&record).await?;
        self.rows.lock().await.insert(record.operation_id, record);
        Ok(receipt)
    }

    /// A log callback must not wait on disk I/O or hold the registry across
    /// notifications. Reuse the same iteration parser as full generation.
    pub(super) fn training_observer(&self, permit: &Permit) -> crate::process::ProcessObserver {
        use crate::{pipeline::runtime::RuntimeTracker, process::ProcessUpdate};
        use std::time::{Duration, Instant};
        let rows = self.rows.clone();
        let owner = permit.clone();
        let tracker = std::sync::Mutex::new((RuntimeTracker::new(), None::<Instant>));
        Arc::new(move |update| {
            let ProcessUpdate::Line { line, .. } = update else {
                return;
            };
            let progress = crate::components::adapter_progress(&line);
            if progress.is_none() && !line.contains("Training progress:") {
                return;
            }
            let mut state = tracker
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let now = Instant::now();
            let Some((done, total)) = progress.or_else(|| state.0.line(&line, now, true)) else {
                return;
            };
            if done != total
                && state
                    .1
                    .is_some_and(|last| now.duration_since(last) < Duration::from_millis(300))
            {
                return;
            }
            let Ok(mut rows) = rows.try_lock() else {
                return;
            };
            let Some(row) = rows.get_mut(&owner.id()) else {
                return;
            };
            if row.ended_at.is_some() || row.kind != "training" {
                return;
            }
            row.progress = Some((done, total));
            state.1 = Some(now);
            drop(rows);
            drop(state);
            owner.notify();
        })
    }

    pub(super) async fn bind_task(&self, id: Uuid, task: &TaskRecord) -> Result<Value> {
        let mut rows = self.rows.lock().await;
        let r = rows.get_mut(&id).expect("admitted generation");
        // A very short run can already have written a terminal receipt.
        if r.ended_at.is_none() {
            r.update_task(task);
            self.save(r).await?;
        }
        r.receipt()
    }

    pub async fn finish_task(&self, task: &TaskRecord) {
        let mut rows = self.rows.lock().await;
        let current = task
            .runs
            .last()
            .filter(|run| Some(run.run_id) == task.run_id)
            .and_then(|run| run.operation_id);
        if let Some(r) = rows.values_mut().find(|r| {
            Some(r.operation_id) == current
                || (r.task_id == Some(task.task_id) && r.run_id == task.run_id)
        }) {
            r.update_task(task);
            let saved = self.save(r).await;
            r.needs_flush = saved.is_err();
            if let Err(e) = saved {
                tracing::error!(code=%e.code,"Could not save final operation receipt")
            }
        }
    }

    pub(crate) async fn finish(&self, id: Uuid, outcome: Result<Value>) -> Result<Value> {
        let mut rows = self.rows.lock().await;
        let record = rows.get_mut(&id).expect("admitted operation");
        if record.ended_at.is_some() {
            // Re-flush the original result, never overwrite it with a late
            // cancellation. This also heals a previous failed final write.
            if record.needs_flush {
                self.save(record).await?;
                record.needs_flush = false;
            }
            return record.receipt();
        }
        record.ended_at = Some(Utc::now());
        record.pending_result = None;
        match outcome {
            Ok(mut value) => {
                record.status = "completed".into();
                record.project_id = record.project_id.or_else(|| {
                    value
                        .get("projectId")
                        .and_then(|v| v.as_str())
                        .and_then(|v| Uuid::parse_str(v).ok())
                });
                if let Some(project) = record.project_id {
                    if value.is_object() {
                        value["projectId"] = json!(project);
                    }
                }
                record.result = Some(value)
            }
            Err(mut error) => {
                record.status = if error.code == "EXPORT_INTERRUPTED" {
                    "interrupted"
                } else if error.code.eq_ignore_ascii_case("cancelled") || error.code == "HANDOFF" {
                    "cancelled"
                } else {
                    "failed"
                }
                .into();
                if let Some(details) = error
                    .details
                    .get_or_insert_with(|| json!({}))
                    .as_object_mut()
                {
                    details.insert("operationId".into(), json!(id));
                    if let Some(project) = record.project_id {
                        details.insert("projectId".into(), json!(project));
                    }
                }
                record.failure = Some(error);
            }
        }
        record.needs_flush = true;
        self.save(record).await?;
        record.needs_flush = false;
        record.receipt()
    }
}

impl Record {
    fn update_task(&mut self, t: &TaskRecord) {
        self.task_id = Some(t.task_id);
        self.run_id = t.run_id;
        self.project_id = t.project_id;
        self.review_checkpoint = if t.status == crate::tasks::TaskStatus::Waiting {
            t.review.as_deref().map(|review| review.checkpoint())
        } else {
            None
        };
        self.status = if t.status.active() {
            "running".into()
        } else {
            serde_json::to_value(t.status)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_else(|| "interrupted".into())
        };
        self.ended_at = (!t.status.active()).then_some(t.updated_at);
        self.result = t.result.clone();
        self.failure = t.error.as_ref().map(|error| {
            let mut e = ServiceError::new(&error.code, &error.message);
            e.task_id = self.task_id;
            e.run_id = self.run_id;
            e
        });
    }
}
