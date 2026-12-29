//! Application-owned export jobs; encoding stays in the existing desktop Worker.
use super::*;
use crate::{
    commands::{
        export_operation::{ExportKind, ExportOperation, ExportOutcome},
        model_export::{self, ModelExportResult, ModelFormat, SavedDelivery, SessionControl},
        PreviewController,
    },
    desktop::Authority,
    project::{catalog, manager::atomic_write_json, GaussianTransform},
};
use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicU64, Ordering},
};
use tauri::Emitter;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    Ply,
    #[value(alias = "compressed_ply")]
    CompressedPly,
    Spz,
    Sog,
    // A PNG is internal to render, never an export format supplied by MCP/CLI.
    #[serde(skip_deserializing)]
    #[value(skip)]
    Png,
}
impl ExportFormat {
    pub(crate) fn internal(self) -> ModelFormat {
        match self {
            Self::Ply => ModelFormat::Ply,
            Self::CompressedPly => ModelFormat::CompressedPly,
            Self::Spz => ModelFormat::Spz,
            Self::Sog => ModelFormat::Sog,
            Self::Png => ModelFormat::Png,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Starting,
    Preparing,
    AwaitingConfirmation,
    Encoding,
    Validating,
    Publishing,
    Cancelling,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}
impl Phase {
    fn active(self) -> bool {
        !matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::Interrupted
        )
    }
    fn rank(self) -> u8 {
        match self {
            Self::Starting => 0,
            Self::Preparing => 1,
            Self::AwaitingConfirmation => 2,
            Self::Encoding => 3,
            Self::Validating => 4,
            Self::Publishing => 5,
            _ => 6,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Adjustment {
    pub center: [f64; 3],
    pub scale: f64,
}
impl Adjustment {
    fn valid(&self) -> bool {
        self.center.iter().all(|v| v.is_finite())
            && self.scale.is_finite()
            && self.scale > 0.
            && self.scale <= 1.
    }
}
#[derive(Clone)]
struct Live {
    stop: CancellationToken,
    control: SessionControl,
    finished: CancellationToken,
    handoff: CancellationToken,
    target: SavedDelivery,
    accept_adjustment: bool,
}
impl Live {
    fn new(token: &CancellationToken, target: SavedDelivery) -> Self {
        Self {
            stop: token.clone(),
            control: SessionControl::new(token),
            finished: CancellationToken::new(),
            handoff: CancellationToken::new(),
            target,
            accept_adjustment: false,
        }
    }
    fn can_confirm(&self) -> bool {
        !self.control.cancel.is_cancelled() && !self.handoff.is_cancelled()
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Job {
    export_id: Uuid,
    project_id: Uuid,
    format: ExportFormat,
    phase: Phase,
    progress: Option<f64>,
    confirmation_id: Option<u64>,
    adjustment: Option<Adjustment>,
    result: Option<Value>,
    error: Option<Value>,
    client_request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_revision: Option<u64>,
    executor_id: Uuid,
    session_id: Uuid,
    transform: GaussianTransform,
    edit_revision: u64,
    #[serde(skip)]
    live: Option<Live>,
}
impl Job {
    fn same_request(&self, request_id: &str, agent_revision: Option<u64>) -> bool {
        self.client_request_id == request_id && self.agent_revision == agent_revision
    }
    fn recoverable_agent_request(&self, request_id: &str, scope: Option<u64>) -> bool {
        self.client_request_id == request_id && scope.is_some() && self.agent_revision.is_some()
    }
    fn finish(&mut self) {
        if let Some(live) = self.live.take() {
            live.finished.cancel();
        }
    }
    fn check_confirmation(&self, id: u64) -> Result<()> {
        if self.phase != Phase::AwaitingConfirmation
            || self.confirmation_id != Some(id)
            || !self.live.as_ref().is_some_and(Live::can_confirm)
        {
            return Err(ServiceError::new(
                "STALE_CONFIRMATION",
                "No matching pending SPZ confirmation",
            ));
        }
        Ok(())
    }
    fn observe(&mut self, update: ExecutorUpdate) -> Result<bool> {
        if !self.phase.active()
            || matches!(self.phase, Phase::AwaitingConfirmation | Phase::Cancelling)
        {
            return Ok(false);
        }
        if matches!(
            update.phase,
            Phase::Completed
                | Phase::Cancelled
                | Phase::Interrupted
                | Phase::Cancelling
                | Phase::Starting
                | Phase::Failed
        ) {
            return Err(ServiceError::new(
                "INVALID_EXPORT_UPDATE",
                "Only the backend may finish or cancel exports",
            ));
        }
        if update.phase == Phase::AwaitingConfirmation
            && (self.format != ExportFormat::Spz
                || self.phase.rank() > Phase::Preparing.rank()
                || self.adjustment.is_some()
                || update.confirmation_id.is_none()
                || !update.adjustment.as_ref().is_some_and(Adjustment::valid))
        {
            return Err(ServiceError::new(
                "INVALID_EXPORT_UPDATE",
                "Invalid SPZ confirmation",
            ));
        }
        if update.phase.rank() < self.phase.rank() {
            return Ok(false);
        }
        let changed = self.phase != update.phase;
        self.phase = update.phase;
        self.progress = update
            .progress
            .filter(|p| p.is_finite() && (0.0..100.0).contains(p));
        if update.phase == Phase::AwaitingConfirmation {
            self.confirmation_id = update.confirmation_id;
            self.adjustment = update.adjustment;
            self.progress = None;
        }
        Ok(changed)
    }
    fn public(&self) -> Value {
        let description = |locale: &str| {
            [
                "export.spzAdjustReason",
                "export.spzAdjustAction",
                "export.spzAdjustImpact",
                "export.spzAdjustAdvice",
            ]
            .iter()
            .map(|key| {
                generation::text(key, 0)[locale]
                    .as_str()
                    .unwrap_or_default()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n\n")
        };
        let confirmation = if self.phase == Phase::AwaitingConfirmation {
            Some(
                json!({"confirmation_id":self.confirmation_id,"adjustment":self.adjustment,
            "title":generation::text("export.spzAdjustTitle",0),"description":{"zh-CN":description("zh-CN"),"en":description("en")},
            "confirm_label":generation::text("export.spzAdjustConfirm",0),"cancel_label":generation::text("common.cancel",0)}),
            )
        } else {
            None
        };
        json!({"export_id":self.export_id,"project_id":self.project_id,"format":self.format,"phase":self.phase,"progress":self.progress,
            "edit_revision":self.edit_revision,"confirmation":confirmation,"result":self.result,"error":self.error})
    }
    fn work(&self) -> Value {
        let mut work = json!({"exportId":self.export_id,"executorId":self.executor_id,"sessionId":self.session_id,
        "projectId":self.project_id,"format":self.format.internal(),"transform":self.transform,"editRevision":self.edit_revision});
        if let Some(view) = self.live.as_ref().and_then(|live| live.target.view()) {
            work["render"] = json!(view);
        }
        work
    }

    fn project_outcome(&self) -> ExportOutcome {
        match (self.phase, &self.result) {
            (Phase::Completed, Some(result)) => ExportOutcome::Completed(json!({
                "path":result["path"],
                "fileSize":result["file_size"],
                "splatCount":result["splat_count"],
                "editRevision":self.edit_revision,
            })),
            (Phase::Cancelled, _) => ExportOutcome::Cancelled,
            (Phase::Failed, _) => ExportOutcome::Failed,
            _ => ExportOutcome::Interrupted,
        }
    }

    fn desktop_result(self) -> Result<Value> {
        if let Some(error) = self.error {
            let mut failure = ServiceError::new(
                error["code"].as_str().unwrap_or("EXPORT_FAILED"),
                error["message"].as_str().unwrap_or("Desktop export failed"),
            );
            if let Some(adjustment) = self.adjustment {
                failure.details = Some(
                    json!({"coordinateAdjustment":adjustment, "editRevision":self.edit_revision}),
                );
            }
            return Err(failure);
        }
        match (self.phase, self.result) {
            (Phase::Completed, Some(result)) => Ok(result),
            (Phase::Cancelled, _) => {
                Err(ServiceError::new("CANCELLED", "Desktop export cancelled"))
            }
            _ => Err(ServiceError::new(
                "EXPORT_INTERRUPTED",
                "Desktop export interrupted",
            )),
        }
    }
}
#[derive(Default)]
struct Registry {
    loaded: bool,
    executor: Option<Uuid>,
    executor_epoch: u64,
    jobs: BTreeMap<Uuid, Job>,
    // CLI has its own operation record. Never put it in MCP discovery, request
    // replay, status, confirmation or cancellation, even if the UUID is known.
    desktop: Option<Job>,
    last_desktop: Option<(Uuid, Uuid)>,
}
impl Registry {
    fn lookup(&self, id: Uuid) -> Option<&Job> {
        self.desktop
            .as_ref()
            .filter(|j| j.export_id == id)
            .or_else(|| self.jobs.get(&id))
    }
    fn lookup_mut(&mut self, id: Uuid) -> Option<&mut Job> {
        if self.desktop.as_ref().is_some_and(|j| j.export_id == id) {
            self.desktop.as_mut()
        } else {
            self.jobs.get_mut(&id)
        }
    }
    fn by_session(&self, session: Uuid) -> Result<&Job> {
        self.desktop
            .iter()
            .chain(self.jobs.values())
            .find(|j| j.session_id == session)
            .ok_or_else(|| ServiceError::new("EXPORT_NOT_FOUND", "Export job not found"))
    }
}
#[derive(Clone)]
pub struct ExportController {
    inner: Arc<Mutex<Registry>>,
    path: PathBuf,
    page_epoch: Arc<AtomicU64>,
}
impl Default for ExportController {
    fn default() -> Self {
        Self::at(
            catalog::app_data_root()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join("mcp-exports.json"),
        )
    }
}
impl ExportController {
    fn at(path: PathBuf) -> Self {
        Self {
            inner: Default::default(),
            path,
            page_epoch: Default::default(),
        }
    }
    pub(crate) fn page_epoch(&self) -> u64 {
        self.page_epoch.load(Ordering::SeqCst)
    }
    fn executor(&self, r: &Registry) -> Result<Uuid> {
        r.executor
            .filter(|_| r.executor_epoch == self.page_epoch())
            .ok_or_else(|| {
                ServiceError::new(
                    "EXPORT_EXECUTOR_UNAVAILABLE",
                    "The desktop export executor is not ready",
                )
            })
    }
    pub(crate) async fn check_executor(&self) -> Result<()> {
        let r = self.inner.lock().await;
        self.executor(&r).map(|_| ())
    }
    pub(crate) async fn check_spz_encoding(&self, session: Uuid) -> Result<()> {
        let r = self.inner.lock().await;
        let job = r.by_session(session)?;
        let valid = job.live.as_ref().is_some_and(|live| {
            !live.control.cancel.is_cancelled()
                && (job.adjustment.is_none() || !live.handoff.is_cancelled())
        });
        if job.format != ExportFormat::Spz
            || !job.phase.active()
            || matches!(job.phase, Phase::AwaitingConfirmation | Phase::Cancelling)
            || !valid
        {
            return Err(ServiceError::new(
                "STALE_CONFIRMATION",
                "SPZ adjustment is not approved for this session",
            ));
        }
        Ok(())
    }
    pub(crate) fn page_loading(&self, app: tauri::AppHandle) {
        let epoch = self.page_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let controller = self.clone();
        tauri::async_runtime::spawn(async move {
            crate::pipeline::mask_preview::cancel_unloaded_masks(app.state(), epoch);
            crate::commands::cancel_unloaded_gui_exports(app.state(), epoch).await;
            crate::imports::cancel_unloaded_import(app.state(), epoch).await;
            model_export::cancel_unloaded_preview(app.state(), epoch).await;
            let r = controller.inner.lock().await;
            let old = if r.executor_epoch < epoch {
                r.executor
            } else {
                None
            };
            drop(r);
            if let Some(old) = old {
                let _ = controller.invalidate(&app, Some(old)).await;
            }
        });
    }
    async fn persist(&self, r: &Registry) -> Result<()> {
        atomic_write_json(&self.path, &r.jobs.values().collect::<Vec<_>>()).await?;
        Ok(())
    }
    async fn persist_job(&self, r: &Registry, id: Uuid) -> Result<()> {
        if r.jobs.contains_key(&id) {
            self.persist(r).await?;
        }
        Ok(())
    }
    async fn load(&self, r: &mut Registry) -> Result<()> {
        if r.loaded {
            return Ok(());
        }
        match tokio::fs::read(&self.path).await {
            Ok(bytes) => {
                let jobs: Vec<Job> = serde_json::from_slice(&bytes)?;
                r.jobs = jobs.into_iter().map(|j| (j.export_id, j)).collect();
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        for job in r.jobs.values_mut().filter(|j| j.phase.active()) {
            job.phase = Phase::Interrupted;
            job.confirmation_id = None;
            job.progress = None;
            #[cfg(not(test))]
            let project = catalog::load_registered_project(job.project_id).await;
            // Test registries own their index, including when it is missing or corrupt.
            #[cfg(test)]
            let project = catalog::load_registered_project_from(
                &self.path.with_file_name("project-index.json"),
                job.project_id,
            )
            .await;
            if let Ok((root, _)) = project {
                let temporary =
                    root.join(format!(".ooosplat-model-{}.encoded.tmp", job.session_id));
                let _ = tokio::fs::remove_file(temporary).await;
            }
        }
        self.persist(r).await?;
        r.loaded = true;
        Ok(())
    }
    async fn status(&self, id: Uuid) -> Result<Value> {
        let mut r = self.inner.lock().await;
        self.load(&mut r).await?;
        r.jobs
            .get(&id)
            .map(Job::public)
            .ok_or_else(|| ServiceError::new("EXPORT_NOT_FOUND", "Export job not found"))
    }
    pub(crate) async fn published(&self, session: Uuid, result: &ModelExportResult) -> Result<()> {
        let mut r = self.inner.lock().await;
        self.load(&mut r).await?;
        let old = r.by_session(session)?.clone();
        if !old.phase.active()
            || matches!(old.phase, Phase::AwaitingConfirmation | Phase::Cancelling)
        {
            return Err(ServiceError::new(
                "EXPORT_INTERRUPTED",
                "Export job is no longer active",
            ));
        }
        let mut result = serde_json::to_value(result)?;
        if r.jobs.contains_key(&old.export_id) {
            result = snake(result);
            result["format"] = serde_json::to_value(old.format)?;
        } else {
            result["projectId"] = json!(old.project_id);
            result["editRevision"] = json!(old.edit_revision);
            if let Some(view) = old.live.as_ref().and_then(|live| live.target.view()) {
                result["view"] = json!(view);
            }
        }
        if let Some(adjustment) = &old.adjustment {
            let key = if r.jobs.contains_key(&old.export_id) {
                "coordinate_adjustment"
            } else {
                "coordinateAdjustment"
            };
            result[key] = serde_json::to_value(adjustment)?;
        }
        let job = r.lookup_mut(old.export_id).unwrap();
        job.phase = Phase::Completed;
        job.progress = Some(100.);
        job.confirmation_id = None;
        job.result = Some(result);
        let id = old.export_id;
        if let Err(error) = self.persist_job(&r, id).await {
            *r.lookup_mut(id).unwrap() = old;
            return Err(error);
        }
        r.lookup_mut(id).unwrap().finish();
        Ok(())
    }
    async fn start(&self, app: &tauri::AppHandle, request: Start) -> Result<Value> {
        if request.client_request_id.is_empty() || request.client_request_id.len() > 256 {
            return Err(ServiceError::new(
                "INVALID_ARGUMENT",
                "client_request_id must contain 1–256 bytes",
            ));
        }
        let mut r = self.inner.clone().lock_owned().await;
        self.load(&mut r).await?;
        // The verified revision scopes agent requests. Never copy a transport
        // credential into a job or derive a persistent key from its value.
        let scope = crate::desktop::MCP_AUTHORITY
            .try_with(|authority| authority.revision.filter(|_| authority.session.is_some()))
            .ok()
            .flatten();
        if let Some(old) = r
            .jobs
            .values()
            .find(|j| j.same_request(&request.client_request_id, scope))
            .or_else(|| {
                r.jobs
                    .values()
                    .find(|j| j.recoverable_agent_request(&request.client_request_id, scope))
            })
        {
            return if old.project_id == request.project_id && old.format == request.format {
                Ok(old.public())
            } else {
                Err(ServiceError::new(
                    "IDEMPOTENCY_CONFLICT",
                    "Export request identifies different parameters",
                ))
            };
        }
        // Admission runs inside the transport's authenticated task-local scope.
        // After that, dropping an HTTP request cannot orphan a native session.
        let permit = crate::desktop::reserve_at(app, "mcp", "export", request.control_revision)?;
        let controller = self.clone();
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            // Replay above and the CLI's run_desktop never enter this path.
            let operation = ExportOperation::start(
                app.state::<TaskService>().operations.clone(),
                &permit,
                request.project_id,
                ExportKind::Model(request.format.internal()),
            )
            .await?;
            let token = permit.token();
            let mut live = Live::new(&token, SavedDelivery::Mcp);
            live.handoff = permit.handoff();
            let mut job = match controller.prepare(&app, &r, request, live.clone()).await {
                Ok(job) => job,
                Err(error) => {
                    drop(r);
                    operation
                        .finish(if error.code == "CANCELLED" {
                            ExportOutcome::Cancelled
                        } else {
                            ExportOutcome::Failed
                        })
                        .await;
                    return Err(error);
                }
            };
            job.agent_revision = permit.agent().then_some(permit.revision());
            let (id, session) = (job.export_id, job.session_id);
            let response = job.public();
            let work = job.work();
            r.jobs.insert(id, job);
            if let Err(error) = controller.persist(&r).await {
                r.jobs.remove(&id);
                drop(r);
                let _ =
                    model_export::cancel_gaussian_model_export(app.state(), session, None).await;
                operation.finish(ExportOutcome::Failed).await;
                return Err(error);
            }
            drop(r);
            let dispatched = app.emit("mcp-model-export-work", work).is_ok();
            let owner = controller.clone();
            tauri::async_runtime::spawn(async move {
                owner.wait(&app, id, live, token, dispatched).await;
                let outcome = owner
                    .inner
                    .lock()
                    .await
                    .jobs
                    .get(&id)
                    .map(Job::project_outcome)
                    .unwrap_or(ExportOutcome::Interrupted);
                operation.finish(outcome).await;
                drop(permit);
            });
            Ok(response)
        })
        .await
        .map_err(|e| ServiceError::new("EXPORT_FAILED", e.to_string()))?
    }

    async fn prepare(
        &self,
        app: &tauri::AppHandle,
        r: &Registry,
        request: Start,
        live: Live,
    ) -> Result<Job> {
        let executor = self.executor(r)?;
        if r.desktop.is_some() || r.jobs.values().any(|j| j.phase.active()) {
            return Err(ServiceError::new("TASK_BUSY", "Another export is active"));
        }
        if model_export::export_busy(app.state::<PreviewController>().inner()).await {
            return Err(ServiceError::new(
                "TASK_BUSY",
                "Another GUI or MCP export is active",
            ));
        }
        if app
            .state::<TaskService>()
            .all()
            .await?
            .iter()
            .any(|t| t.project_id == Some(request.project_id) && t.status.active())
        {
            return Err(ServiceError::new(
                "TASK_BUSY",
                "The target project is still running",
            ));
        }
        let (session, transform, revision) = model_export::begin_saved_export(
            app.state::<PreviewController>().inner(),
            request.project_id,
            request.format.internal(),
            live.target,
            live.control.clone(),
        )
        .await
        .map_err(|e| match e {
            crate::error::SplatError::Cancelled => {
                ServiceError::new("CANCELLED", "Export cancelled")
            }
            error => error.into(),
        })?;
        Ok(Job {
            export_id: Uuid::new_v4(),
            project_id: request.project_id,
            format: request.format,
            phase: Phase::Starting,
            progress: None,
            confirmation_id: None,
            adjustment: None,
            result: None,
            error: None,
            client_request_id: request.client_request_id,
            agent_revision: None,
            executor_id: executor,
            session_id: session,
            transform,
            edit_revision: revision,
            live: Some(live),
        })
    }

    /// The desktop operation already owns the global permit. No MCP tool can
    /// address this transient job, and it is never copied to mcp-exports.json.
    pub(crate) async fn run_desktop(
        &self,
        app: &tauri::AppHandle,
        token: CancellationToken,
        project_id: Uuid,
        format: ExportFormat,
        target: SavedDelivery,
        accept_adjustment: bool,
    ) -> Result<Value> {
        let mut r = self.inner.lock().await;
        let mut live = Live::new(&token, target);
        live.accept_adjustment = accept_adjustment;
        let request = Start {
            project_id,
            format,
            client_request_id: String::new(),
            control_revision: None,
        };
        let job = self.prepare(app, &r, request, live.clone()).await?;
        let id = job.export_id;
        let work = job.work();
        r.desktop = Some(job);
        drop(r);
        self.wait(
            app,
            id,
            live,
            token,
            app.emit("mcp-model-export-work", work).is_ok(),
        )
        .await;
        let mut r = self.inner.lock().await;
        if !r.desktop.as_ref().is_some_and(|j| j.export_id == id) {
            return Err(ServiceError::new(
                "EXPORT_INTERRUPTED",
                "Desktop export replaced",
            ));
        }
        let job = r.desktop.take().unwrap();
        r.last_desktop = Some((job.export_id, job.executor_id));
        job.desktop_result()
    }

    async fn wait(
        &self,
        app: &tauri::AppHandle,
        id: Uuid,
        live: Live,
        token: CancellationToken,
        dispatched: bool,
    ) {
        if !dispatched {
            let _ = self
                .fail(
                    app,
                    id,
                    "EXPORT_EXECUTOR_UNAVAILABLE",
                    "Could not dispatch the desktop export",
                )
                .await;
        }
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut checked = false;
        let mut handed_off = false;
        loop {
            tokio::select! {
                _ = live.finished.cancelled() => break,
                _ = token.cancelled() => {
                    let _ = self.cancel(app, id).await;
                    break;
                }
                _ = live.handoff.cancelled(), if !handed_off => {
                    handed_off = true;
                    let pending = self.inner.lock().await.lookup(id)
                        .is_some_and(|j| j.phase == Phase::AwaitingConfirmation);
                    if pending {
                        let _ = self.cancel(app, id).await;
                        break;
                    }
                }
                _ = tokio::time::sleep_until(deadline), if !checked => {
                    checked = true;
                    let unclaimed = self.inner.lock().await.lookup(id)
                        .is_some_and(|j| j.phase == Phase::Starting && !live.control.claimed());
                    if unclaimed {
                        live.control.cancel.cancel();
                        if live.control.claimed() {
                            let _ = self.cancel(app, id).await;
                        } else {
                            let _ = self.fail(app, id, "EXPORT_EXECUTOR_UNAVAILABLE", "Desktop executor did not acknowledge").await;
                        }
                    }
                }
            }
        }
        live.finished.cancelled().await;
        live.control.drained.cancelled().await;
    }
    async fn fail(
        &self,
        app: &tauri::AppHandle,
        id: Uuid,
        code: &str,
        message: &str,
    ) -> Result<()> {
        let mut r = self.inner.lock().await;
        let Some(job) = r.lookup_mut(id).filter(|j| j.phase.active()) else {
            return Ok(());
        };
        if job.phase == Phase::Cancelling
            || job
                .live
                .as_ref()
                .is_some_and(|live| live.stop.is_cancelled())
        {
            job.phase = Phase::Cancelled;
        } else {
            job.phase = Phase::Failed;
            job.error = Some(
                json!({"code":code,"message":crate::diagnostics::redact::sanitize(message,&[])}),
            );
        }
        job.progress = None;
        job.confirmation_id = None;
        let session = job.session_id;
        let control = json!({"exportId":id,"executorId":job.executor_id,"sessionId":session,"action":"cancel"});
        let saved = self.persist_job(&r, id).await;
        r.lookup_mut(id).unwrap().finish();
        drop(r);
        let _ = app.emit("mcp-model-export-control", control);
        model_export::retire_session(app.state(), session).await;
        saved
    }
    pub(crate) async fn invalidate(
        &self,
        app: &tauri::AppHandle,
        executor: Option<Uuid>,
    ) -> Result<()> {
        let mut r = self.inner.lock().await;
        self.load(&mut r).await?;
        if executor.is_some() && r.executor != executor {
            return Ok(());
        }
        r.executor = None;
        let Registry { desktop, jobs, .. } = &mut *r;
        let sessions: Vec<_> = desktop
            .iter_mut()
            .chain(jobs.values_mut())
            .filter(|j| j.phase.active())
            .map(|j| {
                if let Some(live) = &j.live {
                    live.control.cancel.cancel();
                }
                j.phase = Phase::Interrupted;
                j.confirmation_id = None;
                j.progress = None;
                j.finish();
                j.session_id
            })
            .collect();
        let saved = self.persist(&r).await;
        drop(r);
        for session in sessions {
            model_export::retire_session(app.state(), session).await;
        }
        saved
    }
    async fn confirm_mcp(
        &self,
        app: &tauri::AppHandle,
        request: Confirm,
        authority: Authority,
    ) -> Result<Value> {
        let mut r = self.inner.lock().await;
        self.load(&mut r).await?;
        let service = app.state::<TaskService>();
        service.control.check("mcp", &authority)?;
        let id = request.export_id;
        let job = r
            .jobs
            .get_mut(&id)
            .ok_or_else(|| ServiceError::new("EXPORT_NOT_FOUND", "Export job not found"))?;
        job.check_confirmation(request.confirmation_id)?;
        // Consume the decision under the registry lock, including rejection.
        job.confirmation_id = None;
        if !request.accepted {
            drop(r);
            return self.cancel(app, id).await;
        }
        let control = json!({
            "exportId":id, "executorId":job.executor_id, "sessionId":job.session_id,
            "action":"confirm", "confirmationId":request.confirmation_id
        });
        job.phase = Phase::Preparing;
        let response = job.public();
        if let Err(error) = self.persist(&r).await {
            drop(r);
            let _ = self
                .fail(
                    app,
                    id,
                    "EXPORT_STATE_FAILED",
                    "Could not persist SPZ confirmation",
                )
                .await;
            return Err(error);
        }
        let current = r.jobs[&id].live.as_ref().is_some_and(Live::can_confirm);
        drop(r);
        if let Err(error) = service.control.check("mcp", &authority) {
            // The decision is already consumed. Do not start encoding or
            // strand the worker if control changed during persistence.
            self.cancel(app, id).await?;
            return Err(error);
        }
        if !current {
            return self.cancel(app, id).await;
        }
        if app.emit("mcp-model-export-control", control).is_err() {
            self.fail(
                app,
                id,
                "EXPORT_EXECUTOR_UNAVAILABLE",
                "Could not deliver confirmation",
            )
            .await?;
            return self.status(id).await;
        }
        Ok(response)
    }
    async fn cancel_mcp(&self, app: &tauri::AppHandle, id: Uuid) -> Result<Value> {
        let authority = export_authority()?;
        self.status(id).await?;
        let controller = self.clone();
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            controller.cancel_inner(&app, id, Some(authority)).await
        })
        .await
        .map_err(|e| ServiceError::new("EXPORT_FAILED", e.to_string()))?
    }
    async fn cancel(&self, app: &tauri::AppHandle, id: Uuid) -> Result<Value> {
        self.cancel_inner(app, id, None).await
    }
    async fn cancel_inner(
        &self,
        app: &tauri::AppHandle,
        id: Uuid,
        authority: Option<Authority>,
    ) -> Result<Value> {
        let mut r = self.inner.lock().await;
        if let Some(auth) = authority {
            app.state::<TaskService>().control.check("mcp", &auth)?;
        }
        let job = r
            .lookup_mut(id)
            .ok_or_else(|| ServiceError::new("EXPORT_NOT_FOUND", "Export job not found"))?;
        if !job.phase.active() || job.phase == Phase::Cancelling {
            return Ok(job.public());
        }
        if job.phase == Phase::Publishing {
            return Err(ServiceError::new(
                "EXPORT_PUBLISHING",
                "Publication is already in progress",
            ));
        }
        let session = job.session_id;
        let executor = job.executor_id;
        let live = job
            .live
            .clone()
            .ok_or_else(|| ServiceError::new("EXPORT_INTERRUPTED", "No live export"))?;
        live.control.cancel.cancel();
        let unclaimed = !live.control.claimed();
        job.phase = Phase::Cancelling;
        job.progress = None;
        job.confirmation_id = None;
        let saved = self.persist_job(&r, id).await;
        drop(r);
        let sent = app.emit(
            "mcp-model-export-control",
            json!({"exportId":id,"executorId":executor,"sessionId":session,"action":"cancel"}),
        );
        // A claimed executor terminates its Worker before cancelling the native
        // reservation. Page invalidation also drains a vanished executor.
        if unclaimed || sent.is_err() {
            model_export::retire_session(app.state(), session).await;
        }
        live.control.drained.cancelled().await;
        let mut r = self.inner.lock().await;
        let job = r
            .lookup_mut(id)
            .ok_or_else(|| ServiceError::new("EXPORT_INTERRUPTED", "Export finished"))?;
        if !job.phase.active() {
            return Ok(job.public());
        }
        job.phase = Phase::Cancelled;
        let result = job.public();
        let finished = self.persist_job(&r, id).await;
        r.lookup_mut(id).unwrap().finish();
        finished?;
        saved?;
        Ok(result)
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    project_id: Uuid,
    format: ExportFormat,
    client_request_id: String,
    control_revision: Option<u64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExportRequest {
    export_id: Uuid,
    #[serde(rename = "control_revision")]
    _control_revision: Option<u64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirm {
    export_id: Uuid,
    confirmation_id: u64,
    accepted: bool,
    #[serde(rename = "control_revision")]
    _control_revision: Option<u64>,
}

pub(super) async fn availability(app: Option<&tauri::AppHandle>) -> Result<Value> {
    let Some(app) = app else {
        return Ok(
            json!({"executor_ready":false,"busy":false,"formats":["ply","compressed_ply","spz","sog"],"active_export":null}),
        );
    };
    let controller = app.state::<ExportController>();
    let mut r = controller.inner.lock().await;
    controller.load(&mut r).await?;
    let busy = model_export::export_busy(app.state::<PreviewController>().inner()).await;
    Ok(
        json!({"executor_ready":r.executor.is_some() && r.executor_epoch==controller.page_epoch.load(Ordering::SeqCst),"busy":busy,"formats":["ply","compressed_ply","spz","sog"],"active_export":r.jobs.values().find(|j|j.phase.active()).map(Job::public)}),
    )
}
pub(super) async fn dispatch(
    app: Option<&tauri::AppHandle>,
    name: &str,
    args: Value,
) -> Result<Value> {
    let app = app.ok_or_else(|| {
        ServiceError::new(
            "EXPORT_EXECUTOR_UNAVAILABLE",
            "Desktop application required",
        )
    })?;
    let controller = app.state::<ExportController>();
    match name {
        "start_model_export" => controller.start(app, parse(args)?).await,
        "get_model_export_status" => {
            controller
                .status(parse::<ExportRequest>(args)?.export_id)
                .await
        }
        "cancel_model_export" => {
            controller
                .cancel_mcp(app, parse::<ExportRequest>(args)?.export_id)
                .await
        }
        "confirm_model_export" => {
            let request: Confirm = parse(args)?;
            let authority = export_authority()?;
            // A disconnected caller must not strand an approved Worker between
            // saving the decision and delivering it. The job already owns a permit.
            let controller = controller.inner().clone();
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                controller.confirm_mcp(&app, request, authority).await
            })
            .await
            .map_err(|e| ServiceError::new("EXPORT_FAILED", e.to_string()))?
        }
        _ => Err(ServiceError::new("UNKNOWN_TOOL", "Unknown export tool")),
    }
}

// A spawned delivery task does not inherit the caller's task-local authority.
// Preserve the verified session and listener through the last registry wait.
fn export_authority() -> Result<Authority> {
    crate::desktop::MCP_AUTHORITY
        .try_with(Clone::clone)
        .map_err(|_| ServiceError::new("CONTROL_NOT_GRANTED", "缺少导出控制权限"))
}

#[tauri::command]
pub async fn mcp_export_executor_ready(app: tauri::AppHandle, executor_id: Uuid) -> Result<()> {
    let controller = app.state::<ExportController>();
    controller.invalidate(&app, None).await?;
    let mut r = controller.inner.lock().await;
    r.executor = Some(executor_id);
    r.executor_epoch = controller.page_epoch.load(Ordering::SeqCst);
    Ok(())
}
#[tauri::command]
pub async fn mcp_export_executor_stopped(app: tauri::AppHandle, executor_id: Uuid) -> Result<()> {
    app.state::<ExportController>()
        .invalidate(&app, Some(executor_id))
        .await
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ExecutorUpdate {
    export_id: Uuid,
    executor_id: Uuid,
    phase: Phase,
    progress: Option<f64>,
    confirmation_id: Option<u64>,
    adjustment: Option<Adjustment>,
    error: Option<String>,
    error_code: Option<String>,
}
#[tauri::command]
pub async fn update_mcp_model_export(app: tauri::AppHandle, update: ExecutorUpdate) -> Result<()> {
    let controller = app.state::<ExportController>();
    let mut r = controller.inner.lock().await;
    if r.executor != Some(update.executor_id) || r.executor_epoch != controller.page_epoch() {
        return Err(ServiceError::new(
            "STALE_EXECUTOR",
            "Export executor replaced",
        ));
    }
    let id = update.export_id;
    if r.last_desktop == Some((id, update.executor_id)) {
        return Ok(());
    }
    let job = r
        .lookup_mut(id)
        .filter(|j| j.executor_id == update.executor_id)
        .ok_or_else(|| ServiceError::new("EXPORT_NOT_FOUND", "Export job not found"))?;
    if !job.phase.active() {
        return Ok(());
    }
    if update.phase == Phase::Failed {
        drop(r);
        return controller
            .fail(
                &app,
                update.export_id,
                update.error_code.as_deref().unwrap_or("EXPORT_FAILED"),
                update.error.as_deref().unwrap_or("Export failed"),
            )
            .await;
    }
    let changed = job.observe(update)?;
    if !changed {
        return Ok(());
    }
    if job.phase == Phase::AwaitingConfirmation {
        let live = job
            .live
            .as_ref()
            .ok_or_else(|| ServiceError::new("EXPORT_INTERRUPTED", "No live export"))?;
        if !live.can_confirm() {
            drop(r);
            return controller.cancel(&app, id).await.map(|_| ());
        }
        if matches!(live.target, SavedDelivery::Cli) {
            if !live.accept_adjustment {
                job.error = Some(json!({
                    "code":"CONFIRMATION_REQUIRED",
                    "message":"SPZ coordinates require adjustment. Review the proposed adjustment before using --accept-spz-adjustment."
                }));
                drop(r);
                return controller.cancel(&app, id).await.map(|_| ());
            }
            let confirmation = job.confirmation_id.take().unwrap();
            let executor = job.executor_id;
            let session = job.session_id;
            job.phase = Phase::Preparing;
            drop(r);
            if app.emit("mcp-model-export-control", json!({
                "exportId":id, "executorId":executor, "sessionId":session, "action":"confirm", "confirmationId":confirmation
            })).is_err() {
                controller.fail(&app, id, "EXPORT_EXECUTOR_UNAVAILABLE", "Could not deliver confirmation").await?;
            }
            return Ok(());
        }
    }
    controller.persist_job(&r, id).await
}

#[cfg(test)]
mod tests {
    use super::*;
    fn job() -> Job {
        Job {
            export_id: Uuid::new_v4(),
            project_id: Uuid::new_v4(),
            format: ExportFormat::Spz,
            phase: Phase::Preparing,
            progress: None,
            confirmation_id: None,
            adjustment: None,
            result: None,
            error: None,
            client_request_id: "test".into(),
            agent_revision: None,
            executor_id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
            transform: GaussianTransform::default(),
            edit_revision: 7,
            live: Some(Live::new(&CancellationToken::new(), SavedDelivery::Mcp)),
        }
    }
    fn update(job: &Job, phase: Phase) -> ExecutorUpdate {
        ExecutorUpdate {
            export_id: job.export_id,
            executor_id: job.executor_id,
            phase,
            progress: Some(25.),
            confirmation_id: None,
            adjustment: None,
            error: None,
            error_code: None,
        }
    }

    #[test]
    fn replay_separates_manual_calls_and_verified_agent_revisions() {
        let mut j = job();
        let legacy = serde_json::to_value(&j).unwrap();
        assert!(legacy.get("agent_revision").is_none());
        assert!(serde_json::from_value::<Job>(legacy)
            .unwrap()
            .same_request("test", None));
        assert!(!j.same_request("test", Some(12)));
        j.agent_revision = Some(12);
        assert!(j.same_request("test", Some(12)));
        assert!(!j.same_request("test", None));
        assert!(!j.same_request("test", Some(13)));
        assert!(j.recoverable_agent_request("test", Some(13)));
        assert!(!j.recoverable_agent_request("test", None));
        assert!(!j.recoverable_agent_request("other", Some(13)));
        assert!(!j.same_request("another", Some(12)));
        assert!(j.public().get("agent_revision").is_none());
        assert!(j.work().get("agentRevision").is_none());
    }

    #[tokio::test]
    async fn published_mcp_export_has_one_project_receipt_without_changing_the_public_result() {
        let dir = tempfile::tempdir().unwrap();
        let controller = ExportController::at(dir.path().join("exports.json"));
        let service = TaskService::at(dir.path().to_owned());
        let control = &service.control;
        let rev = control.check("gui", &Authority::default()).unwrap();
        control.transfer(true, rev, false, None, None).unwrap();
        let connection = control.connect("mcp", rev + 1).unwrap();
        let authority = Authority {
            revision: Some(rev + 1),
            session: Some(serde_json::from_value(connection["session"].clone()).unwrap()),
            ..Default::default()
        };
        let permit = control.acquire("mcp", "export", &authority).unwrap();
        let mut job = job();
        job.format = ExportFormat::CompressedPly;
        job.phase = Phase::Publishing;
        let (id, session, project) = (job.export_id, job.session_id, job.project_id);
        let operation = ExportOperation::start(
            service.operations.clone(),
            &permit,
            project,
            ExportKind::Model(job.format.internal()),
        )
        .await
        .unwrap();
        {
            let mut registry = controller.inner.lock().await;
            registry.loaded = true;
            registry.jobs.insert(id, job);
        }
        let output = "exports/model.compressed.ply";
        let result = serde_json::from_value::<ModelExportResult>(json!({
            "path":output, "format":"compressedPly", "fileSize":306, "splatCount":2
        }))
        .unwrap();
        controller.published(session, &result).await.unwrap();
        let public = controller.status(id).await.unwrap();
        assert_eq!(public["result"]["format"], "compressed_ply");
        assert_eq!(public["result"]["file_size"], 306);
        assert!(public["result"].get("projectId").is_none());
        let outcome = controller.inner.lock().await.jobs[&id].project_outcome();
        operation.finish(outcome).await;
        let operation_id = permit.id();
        drop(permit);
        assert!(!control.busy());

        let restarted = TaskService::at(dir.path().to_owned());
        restarted.operations.load(&restarted).await.unwrap();
        let rows = restarted.operations.views().await;
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row["operationId"], json!(operation_id));
        assert_eq!(row["projectId"], json!(project));
        assert_eq!(row["source"], "mcp");
        assert_eq!(row["agentCreated"], true);
        assert_eq!(row["kind"], "export");
        assert_eq!(row["status"], "completed");
        assert_eq!(row["format"], "compressedPly");
        assert_eq!(row["output"], output);
        assert_eq!(row["fileSize"], 306);
        assert!(!row.to_string().contains(&session.to_string()));
        assert!(!row
            .to_string()
            .contains(connection["session"].as_str().unwrap()));
    }

    #[test]
    fn mcp_receipts_follow_the_backend_phase_even_when_the_worker_reports_a_different_code() {
        let mut job = job();
        job.error = Some(json!({"code":"CANCELLED","message":"private worker details"}));
        job.phase = Phase::Failed;
        assert!(matches!(job.project_outcome(), ExportOutcome::Failed));
        job.phase = Phase::Cancelled;
        assert!(matches!(job.project_outcome(), ExportOutcome::Cancelled));
        job.phase = Phase::Interrupted;
        assert!(matches!(job.project_outcome(), ExportOutcome::Interrupted));
    }

    #[tokio::test]
    async fn native_spz_start_requires_live_session_and_an_unrevoked_decision() {
        let dir = tempfile::tempdir().unwrap();
        let controller = ExportController::at(dir.path().join("exports.json"));
        let mut j = job();
        let id = j.export_id;
        let session = j.session_id;
        let live = j.live.as_ref().unwrap().clone();
        let mut pending = update(&j, Phase::AwaitingConfirmation);
        pending.confirmation_id = Some(2);
        pending.adjustment = Some(Adjustment {
            center: [1., 2., 3.],
            scale: 0.25,
        });
        j.observe(pending).unwrap();
        controller.inner.lock().await.jobs.insert(id, j);
        assert!(controller.check_spz_encoding(Uuid::new_v4()).await.is_err());
        assert!(controller.check_spz_encoding(session).await.is_err());
        {
            let mut registry = controller.inner.lock().await;
            let j = registry.jobs.get_mut(&id).unwrap();
            j.check_confirmation(2).unwrap();
            j.confirmation_id = None;
            j.phase = Phase::Preparing;
        }
        controller.check_spz_encoding(session).await.unwrap();
        live.handoff.cancel();
        assert!(controller.check_spz_encoding(session).await.is_err());
        controller
            .inner
            .lock()
            .await
            .jobs
            .get_mut(&id)
            .unwrap()
            .adjustment = None;
        controller.check_spz_encoding(session).await.unwrap();
        live.stop.cancel();
        assert!(controller.check_spz_encoding(session).await.is_err());
    }

    #[test]
    fn pending_consent_is_invalid_after_stop_or_global_takeover() {
        for stop in [false, true] {
            let mut j = job();
            let token = CancellationToken::new();
            let live = Live::new(&token, SavedDelivery::Mcp);
            j.live = Some(live.clone());
            let mut update = update(&j, Phase::AwaitingConfirmation);
            update.confirmation_id = Some(6);
            update.adjustment = Some(Adjustment {
                center: [4., 2., 0.],
                scale: 0.7,
            });
            j.observe(update).unwrap();
            assert!(j.check_confirmation(6).is_ok());
            if stop {
                token.cancel();
            } else {
                live.handoff.cancel();
            }
            assert_eq!(
                j.check_confirmation(6).unwrap_err().code,
                "STALE_CONFIRMATION"
            );
            assert!(!serde_json::to_value(&j)
                .unwrap()
                .as_object()
                .unwrap()
                .contains_key("live"));
            j.finish();
            assert!(live.finished.is_cancelled());
            assert!(!live.control.drained.is_cancelled());
        }
    }

    #[tokio::test]
    async fn a_desktop_render_cannot_be_queried_or_replayed_through_mcp() {
        let dir = tempfile::tempdir().unwrap();
        let controller = ExportController::at(dir.path().join("exports.json"));
        let mut desktop = job();
        desktop.format = ExportFormat::Png;
        let view = model_export::RenderView {
            eye: [3., 2., 5.],
            target: [0.; 3],
            up: [0., 1., 0.],
            fov: 42.,
            width: 160,
            height: 90,
        };
        let live = Live::new(&CancellationToken::new(), SavedDelivery::Render(view));
        desktop.live = Some(live.clone());
        let work = desktop.work();
        assert_eq!(work["format"], "png");
        assert_eq!(work["render"], json!(view));
        let (id, project, session) = (desktop.export_id, desktop.project_id, desktop.session_id);
        let mut r = controller.inner.lock().await;
        r.loaded = true;
        r.desktop = Some(desktop);
        assert_eq!(r.lookup(id).unwrap().session_id, session);
        controller.persist(&r).await.unwrap();
        drop(r);
        assert_eq!(
            controller.status(id).await.unwrap_err().code,
            "EXPORT_NOT_FOUND"
        );
        let result = serde_json::from_value::<ModelExportResult>(json!({
            "path": "exports/inspection.png", "format": "png", "fileSize": 100, "splatCount": 2
        }))
        .unwrap();
        controller.published(session, &result).await.unwrap();
        assert!(live.finished.is_cancelled());
        let published = controller
            .inner
            .lock()
            .await
            .desktop
            .take()
            .unwrap()
            .desktop_result()
            .unwrap();
        assert_eq!(published["format"], "png");
        assert_eq!(published["projectId"], json!(project));
        assert_eq!(published["editRevision"], 7);
        assert_eq!(published["view"], json!(view));
        let jobs: Vec<Job> =
            serde_json::from_slice(&std::fs::read(&controller.path).unwrap()).unwrap();
        assert!(jobs.is_empty());
    }

    #[test]
    fn cli_adjustment_rejection_is_structured_and_never_a_success_result() {
        let mut request = job();
        request.phase = Phase::Cancelled;
        request.adjustment = Some(Adjustment {
            center: [5000., 0., 0.],
            scale: 0.5,
        });
        request.error = Some(json!({"code":"CONFIRMATION_REQUIRED","message":"SPZ adjustment"}));
        let error = request.desktop_result().unwrap_err();
        assert_eq!(error.code, "CONFIRMATION_REQUIRED");
        assert_eq!(error.details.unwrap()["coordinateAdjustment"]["scale"], 0.5);
        let mut cancelled = job();
        cancelled.phase = Phase::Cancelled;
        assert_eq!(cancelled.desktop_result().unwrap_err().code, "CANCELLED");
    }

    #[test]
    fn mcp_cannot_supply_png_paths_or_automatic_spz_consent() {
        let mut request = json!({
            "project_id":Uuid::new_v4(), "client_request_id":"test", "format":"spz", "control_revision":13
        });
        assert_eq!(
            serde_json::from_value::<Start>(request.clone())
                .unwrap()
                .control_revision,
            Some(13)
        );
        for field in ["output", "command", "accept_spz_adjustment", "render"] {
            let mut injected = request.clone();
            injected[field] = json!(true);
            assert!(serde_json::from_value::<Start>(injected).is_err());
        }
        request["format"] = json!("png");
        assert!(serde_json::from_value::<Start>(request).is_err());
    }
    #[test]
    fn spz_consent_is_scoped_and_cannot_be_overwritten_by_late_progress() {
        let mut job = job();
        let mut request = update(&job, Phase::AwaitingConfirmation);
        request.confirmation_id = Some(9);
        request.adjustment = Some(Adjustment {
            center: [5000., 0., 0.],
            scale: 0.5,
        });
        assert!(job.observe(request).unwrap());
        assert!(job.check_confirmation(8).is_err());
        assert!(job.check_confirmation(9).is_ok());
        let late = update(&job, Phase::Encoding);
        assert!(!job.observe(late).unwrap());
        assert_eq!(job.phase, Phase::AwaitingConfirmation);
        assert!(job.progress.is_none());
        assert!(job.public()["confirmation"]["description"]["en"]
            .as_str()
            .unwrap()
            .contains("SPZ"));
        job.phase = Phase::Preparing;
        job.confirmation_id = None;
        assert!(job.check_confirmation(9).is_err());
        let encoding = update(&job, Phase::Encoding);
        assert!(job.observe(encoding).unwrap());
        let previous = update(&job, Phase::Preparing);
        assert!(!job.observe(previous).unwrap());
        assert_eq!(job.phase, Phase::Encoding);
        let complete = update(&job, Phase::Completed);
        assert_eq!(
            job.observe(complete).unwrap_err().code,
            "INVALID_EXPORT_UPDATE"
        );
        job.phase = Phase::Cancelled;
        let late = update(&job, Phase::Encoding);
        assert!(!job.observe(late).unwrap());
        assert_eq!(job.phase, Phase::Cancelled);
    }
    #[tokio::test]
    async fn restart_interrupts_active_jobs_and_never_reuses_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let controller = ExportController::at(dir.path().join("exports.json"));
        let index = dir.path().join("project-index.json");
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let mut pending = job();
        let mut request = update(&pending, Phase::AwaitingConfirmation);
        request.confirmation_id = Some(9);
        request.adjustment = Some(Adjustment {
            center: [5000., 0., 0.],
            scale: 0.5,
        });
        assert!(pending.observe(request).unwrap());
        pending.check_confirmation(9).unwrap();
        let id = pending.export_id;
        let metadata = crate::project::ProjectMetadata {
            app_id: crate::project::PROJECT_APP_ID.into(),
            id: pending.project_id,
            project_path: root.clone(),
            ..Default::default()
        };
        atomic_write_json(&root.join("project.json"), &metadata)
            .await
            .unwrap();
        let mut completed = job();
        completed.project_id = pending.project_id;
        completed.client_request_id = "previous".into();
        completed.phase = Phase::Completed;
        completed.result = Some(json!({"path":"project/exports/mcp-model.spz","splat_count":2}));
        let done = completed.export_id;
        let temporary =
            |job: &Job| root.join(format!(".ooosplat-model-{}.encoded.tmp", job.session_id));
        let owned = temporary(&pending);
        let unrelated = temporary(&completed);
        std::fs::write(&owned, b"partial").unwrap();
        std::fs::write(&unrelated, b"keep").unwrap();
        let mut r = Registry::default();
        r.jobs.insert(id, pending);
        r.jobs.insert(done, completed);
        // An unavailable index still interrupts the job, without guessing a cleanup path.
        for corrupt in [false, true] {
            if corrupt {
                std::fs::write(&index, b"{").unwrap();
            }
            controller.persist(&r).await.unwrap();
            let restored = ExportController::at(controller.path.clone());
            assert_eq!(restored.status(id).await.unwrap()["phase"], "interrupted");
            assert_eq!(std::fs::read(&owned).unwrap(), b"partial");
        }
        atomic_write_json(
            &index,
            &json!({"schemaVersion":1,"projects":[{"id":metadata.id,"path":root}]}),
        )
        .await
        .unwrap();
        controller.persist(&r).await.unwrap();
        let restored = ExportController::at(controller.path.clone());
        let value = restored.status(id).await.unwrap();
        assert_eq!(value["phase"], "interrupted");
        assert!(value["confirmation"].is_null());
        assert!(value["progress"].is_null());
        assert!(!owned.try_exists().unwrap());
        assert_eq!(std::fs::read(&unrelated).unwrap(), b"keep");
        let persisted: Vec<Job> =
            serde_json::from_slice(&std::fs::read(&controller.path).unwrap()).unwrap();
        let interrupted = persisted.iter().find(|job| job.export_id == id).unwrap();
        assert_eq!(interrupted.phase, Phase::Interrupted);
        assert!(interrupted.confirmation_id.is_none());
        assert_eq!(
            interrupted.check_confirmation(9).unwrap_err().code,
            "STALE_CONFIRMATION"
        );
        assert_eq!(
            restored.status(done).await.unwrap()["result"]["splat_count"],
            2
        );
        assert_eq!(
            restored.status(Uuid::new_v4()).await.unwrap_err().code,
            "EXPORT_NOT_FOUND"
        );
        assert!(!restored.inner.lock().await.executor.is_some());
    }
    #[test]
    fn public_metadata_excludes_tokens_and_rejects_invalid_adjustments() {
        let job = job();
        let output = job.public().to_string();
        for secret in [
            job.session_id.to_string(),
            job.executor_id.to_string(),
            job.client_request_id.clone(),
        ] {
            assert!(!output.contains(&format!("\"{secret}\"")));
        }
        for scale in [0., -1., 2., f64::NAN, f64::INFINITY] {
            assert!(!Adjustment {
                center: [0.; 3],
                scale
            }
            .valid());
        }
        assert!(!Adjustment {
            center: [f64::NAN, 0., 0.],
            scale: 1.
        }
        .valid());
    }
}
