//! Application-owned task registry. Transports never own a generation future.
mod activity;
#[cfg(test)]
pub(crate) mod cli_guard;
pub mod logs;
mod notifications;
pub(crate) mod review;
mod step_history;
#[cfg(test)]
mod tests;

pub use notifications::TaskView;
pub use step_history::RunStep;

use crate::{
    engines::{gpu_selection::GpuSelection, EnginePaths},
    pipeline::{
        effectiveness::PlannerEffectivenessTracker,
        retry_preparation::{
            PreparationContext, PreparationDiagnosticContext, RetryPreparationOperation,
        },
        runner::{PipelineResult, PipelineRunner, ReshootInputType, RunnerUpdate},
        PipelineEvent, PipelineStage,
    },
    presets::{PipelineOptimizationConfig, Quality},
    project::{
        catalog,
        manager::{atomic_write_json, read_durable_json_bytes},
        ProjectMetadata, ProjectStatus,
    },
    telemetry::{PipelineTelemetrySession, TelemetryInputType, TelemetryRunKind, TelemetryService},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex as SyncMutex},
};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Created,
    Starting,
    Running,
    Cancelling,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
    Waiting,
}
impl TaskStatus {
    pub fn project_status(self) -> ProjectStatus {
        match self {
            Self::Completed => ProjectStatus::Completed,
            Self::Failed => ProjectStatus::Failed,
            Self::Cancelled => ProjectStatus::Cancelled,
            Self::Interrupted | Self::Waiting | Self::Created => ProjectStatus::Interrupted,
            _ => ProjectStatus::Running,
        }
    }
    pub fn active(self) -> bool {
        matches!(self, Self::Starting | Self::Running | Self::Cancelling)
    }

    pub fn can_continue(self) -> bool {
        matches!(
            self,
            Self::Failed | Self::Cancelled | Self::Interrupted | Self::Waiting
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskError {
    pub code: String,
    pub message: String,
    pub failed_stage: Option<PipelineStage>,
    pub engine: Option<crate::pipeline::PipelineEngine>,
    pub exit_code: Option<i32>,
    pub classification: Option<String>,
    #[serde(default)]
    pub classification_is_heuristic: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classification_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub termination: Option<crate::process::ProcessTermination>,
    pub failure_id: Option<Uuid>,
    #[serde(default)]
    pub log_sources: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRun {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Captured at admission. A continuation can have a different operator
    /// from the creator of the work order, even over the same transport.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_created: Option<bool>,
    /// Observed lifecycle stages in first-seen order. The bounded log tail
    /// can evict earlier stages long before a run finishes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stages: Vec<PipelineStage>,
    /// Ordered starts in this run's activity journal, including repeat visits.
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    pub step_history: VecDeque<RunStep>,
    /// Only effective training changes introduced by this run. Kept local
    /// so a later manual continuation cannot reattribute an inherited limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) training_changes: Option<Box<crate::pipeline::stage_control::StageOverrides>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<TaskStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_revision: Option<u64>,
    /// Persist the receipt key together with Starting, before the caller can
    /// observe acceptance. No client credentials are part of the registry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) operation_id: Option<Uuid>,
    pub run_id: Uuid,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continued_from_status: Option<TaskStatus>,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub logs: BTreeMap<String, logs::RegisteredLog>,
    #[serde(default)]
    pub error: Option<TaskError>,
    #[serde(default)]
    pub last_engine: Option<crate::pipeline::PipelineEngine>,
    #[serde(default)]
    pub last_exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub brush_executions: Vec<crate::pipeline::brush_execution::BrushExecutionSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_brush_execution: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_observations: Option<Box<crate::pipeline::run_observation::RunObservations>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_hardware: Option<crate::engines::gpu_selection::ResolvedHardwarePlan>,
}

impl TaskRun {
    fn observe_brush(&mut self, event: &PipelineEvent, configuration: Option<&Value>) {
        if event.kind == crate::pipeline::EventKind::Stage
            && !matches!(
                event.stage,
                PipelineStage::TrainingSplats | PipelineStage::Exporting
            )
        {
            self.current_brush_execution = None;
        }
        if event.engine != Some(crate::pipeline::PipelineEngine::Brush) {
            return;
        }
        let Some(runtime) = event.runtime.as_ref().filter(|v| v.process_id != 0) else {
            return;
        };
        if let Some(last) = self.brush_executions.last_mut() {
            if last.process_id == runtime.process_id
                && last.operation.as_ref().map(|v| v.id) == event.operation.as_ref().map(|v| v.id)
            {
                last.update(runtime);
                return;
            }
        }
        // Only the initial snapshot can create an execution. Delayed samples may not.
        if runtime.phase != "starting" {
            return;
        }
        let mut execution = crate::pipeline::brush_execution::BrushExecutionSnapshot::new(
            runtime,
            event.operation.clone(),
        );
        execution.configuration = configuration
            .and_then(|v| v.pointer("/brush_training/resolved"))
            .and_then(|v| Deserialize::deserialize(v).ok());
        self.brush_executions.push(execution);
        self.current_brush_execution = Some(self.brush_executions.len() - 1);
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) review: Option<Box<review::ReviewState>>,
    #[serde(default)]
    pub agent_created: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_after: Option<String>,
    /// Creation idempotency must survive consuming the requested stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) requested_stop: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) delegation_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ordinary_image_preparation_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera_grouping_policy_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ba_policy_version: Option<u32>,
    /// None on tasks created before common Alpha execution semantics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brush_execution_options: Option<crate::project::metadata::BrushExecutionOptions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creation_intent: Option<crate::project::creation::ProjectCreationIntent>,
    pub schema_version: u32,
    pub task_id: Uuid,
    pub run_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub project_path: Option<PathBuf>,
    pub input_path: PathBuf,
    #[serde(default)]
    pub input_type: crate::project::ProjectInputType,
    #[serde(default)]
    pub project_deleted: bool,
    pub quality: Quality,
    pub source: Option<String>,
    #[serde(default)]
    pub configuration_inferred: bool,
    pub task_kind: String,
    pub source_project_id: Option<Uuid>,
    pub planner_enabled: bool,
    #[serde(default)]
    pub generation_policy: Option<crate::pipeline::generation_policy::GenerationPolicy>,
    #[serde(default)]
    pub automatically_retried: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_selection: Option<crate::engines::gpu_selection::GpuSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_hardware: Option<crate::engines::gpu_selection::ResolvedHardwarePlan>,
    pub projects_root: PathBuf,
    pub configuration: PipelineOptimizationConfig,
    pub actual_configuration: Option<Value>,
    pub status: TaskStatus,
    pub stage: Option<PipelineStage>,
    #[serde(default)]
    pub substage: Option<String>,
    #[serde(default)]
    pub operation: Option<crate::pipeline::event::PipelineOperation>,
    pub revision: u64,
    pub sequence: u64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub elapsed_ms: u64,
    #[serde(default)]
    pub elapsed_offset_ms: u64,
    #[serde(default)]
    pub runtime: Option<crate::pipeline::runtime::RuntimeSnapshot>,
    pub progress: Option<f32>,
    pub estimated_progress: Option<f32>,
    pub current: Option<u64>,
    pub total: Option<u64>,
    pub unit: Option<String>,
    pub eta_seconds: Option<f64>,
    pub error: Option<TaskError>,
    pub result: Option<Value>,
    pub runs: Vec<TaskRun>,
    pub client_request_id: Option<String>,
    pub request_parameters: Option<Value>,
    #[serde(default)]
    pub recent_events: Vec<PipelineEvent>,
}
impl TaskRecord {
    /// Only the contiguous checkpoint segments belong to this attempt.
    /// The project clock also includes past failed or cancelled attempts;
    /// subtracting wall-clock start from finish would include review idle time.
    fn waiting_execution_ms(&self) -> u64 {
        if self.status != TaskStatus::Waiting
            || self.runs.last().map(|run| run.run_id) != self.run_id
        {
            return 0;
        }
        let mut total = 0u64;
        for run in self.runs.iter().rev() {
            let Some(end) = run.ended_at else { break };
            total = total.saturating_add((end - run.started_at).num_milliseconds().max(0) as u64);
            if run.continued_from_status != Some(TaskStatus::Waiting) {
                break;
            }
        }
        total.min(self.elapsed_ms)
    }

    /// A saved path may have been deleted, reused or explicitly switched to
    /// an independent model since this generation was recorded. Only its
    /// original pipeline may still be repaired from a publication transaction.
    async fn generation_metadata(&self) -> Result<Option<ProjectMetadata>> {
        let Some((root, id)) = self.project_path.as_deref().zip(self.project_id) else {
            return Ok(None);
        };
        if self.project_deleted {
            return Ok(None);
        }
        let metadata = match catalog::read_project_metadata_at(root, id).await {
            Ok(metadata) => metadata,
            Err(crate::error::SplatError::Io(error))
                if error.kind() == std::io::ErrorKind::NotFound =>
            {
                return Ok(None);
            }
            Err(crate::error::SplatError::Process(_)) => {
                // An unowned directory is not a recovery target.
                return Ok(None);
            }
            Err(crate::error::SplatError::Json(error)) => return Err(error.into()),
            Err(error) => return Err(error.into()),
        };
        Ok((!independent_model(&metadata)
            && metadata
                .workspace_task_id
                .is_none_or(|id| id == self.task_id))
        .then_some(metadata))
    }

    /// Older records kept the error only on the task. A later catalog
    /// warning describes availability of a model, not a failed execution.
    fn current_run_error(&self, run: &TaskRun) -> Option<&TaskError> {
        self.error.as_ref().filter(|error| {
            self.run_id == Some(run.run_id)
                && run.status.is_none_or(|status| status == self.status)
                && error.code != "ARTIFACT_UNAVAILABLE"
        })
    }

    fn saved_gpu(&self) -> Option<GpuSelection> {
        self.gpu_selection
            .clone()
            .or_else(|| self.resolved_hardware.as_ref().map(|h| h.selection.clone()))
            .or_else(|| {
                self.request_parameters
                    .as_ref()
                    .filter(|_| self.project_id.is_none())
                    .and_then(|p| p.get("gpuSelection"))
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
            })
    }
}
#[derive(Debug, Clone, Serialize)]
pub struct TaskUpdate {
    pub task: TaskView,
    pub events: Vec<PipelineEvent>,
    pub dropped_event_count: u64,
}
#[derive(Debug, Clone, Serialize)]
pub struct StartReceipt {
    pub accepted: bool,
    pub task_id: Uuid,
    pub run_id: Option<Uuid>,
    pub status: TaskStatus,
    pub revision: u64,
}
impl StartReceipt {
    fn existing(t: &TaskRecord) -> Self {
        Self {
            accepted: false,
            task_id: t.task_id,
            run_id: t.run_id,
            status: t.status,
            revision: t.revision,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceError {
    pub code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<crate::error::InputAdmissionReason>,
    pub message: String,
    pub task_id: Option<Uuid>,
    pub run_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}
impl ServiceError {
    pub(crate) fn small_image_details(images: u64, vggt_candidate: bool) -> Value {
        serde_json::json!({
            "reason":"smallImages", "imageCount": images, "recommendedCount": 30,
            "canContinueAfterConfirmation": true, "confirmationFlag":"--accept-small-image-warning",
            "vggtMu": {"suggested":vggt_candidate,"requiresCompatibilityCheck":true,
                "requirements":"2–32 ordinary 8-bit RGB photos of equal dimensions; check component inspect vggt-mu"}
        })
    }

    fn path_not_authorized() -> Self {
        Self::new("PATH_NOT_AUTHORIZED", "素材路径不在设置中授权的目录内")
    }

    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            reason: None,
            message: message.into(),
            task_id: None,
            run_id: None,
            details: None,
        }
    }

    fn task_busy(active: &TaskRecord) -> Self {
        Self {
            code: "TASK_BUSY".into(),
            reason: None,
            message: "已有任务正在运行".into(),
            task_id: Some(active.task_id),
            run_id: active.run_id,
            details: None,
        }
    }
}
impl std::fmt::Display for ServiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for ServiceError {}
impl From<crate::error::SplatError> for ServiceError {
    fn from(e: crate::error::SplatError) -> Self {
        use crate::error::SplatError;
        if let SplatError::ProjectNotFound = &e {
            let mut error = Self::new(
                "PROJECT_NOT_FOUND",
                "未找到这个项目，请用 project list 刷新项目列表。",
            );
            error.details = Some(serde_json::json!({"nextAction": "project list"}));
            return error;
        }
        if let SplatError::SmallImageSet {
            images,
            vggt_candidate,
        } = &e
        {
            let alternative = if *vggt_candidate {
                "也可先检查 VGGT-μ 对照片和显卡的要求。"
            } else {
                ""
            };
            let mut error = Self::new("CONFIRMATION_REQUIRED", format!(
                "当前有 {images} 张图片，少于建议的 30 张，相机重建可能失败。建议补充图片。{alternative}仅在用户确认风险后添加 --accept-small-image-warning。"));
            error.details = Some(Self::small_image_details(*images, *vggt_candidate));
            return error;
        }
        if let SplatError::LockedStage {
            stage,
            conflicts,
            allowed,
            can_derive,
        } = &e
        {
            let next = if *can_derive {
                "artifact create"
            } else {
                "task status"
            };
            let mut error = Self::new("INVALID_STAGE", format!(
                "相机处理步骤已完成，不能在续跑中修改 {}。请移除冲突参数，使用 {next} 查看下一步。", conflicts.join(", ")));
            error.details = Some(serde_json::json!({
                "stage": stage, "conflicts":conflicts, "allowed":allowed, "nextAction":next,
                "requiresExplicitAdoption":can_derive
            }));
            return error;
        }
        if matches!(e, crate::error::SplatError::Cancelled) {
            return Self::new("CANCELLED", e.to_string());
        }
        if matches!(&e, crate::error::SplatError::GeometryUnavailable { .. }) {
            return Self::new("GEOMETRY_UNAVAILABLE", e.to_string());
        }
        if let crate::error::SplatError::InputAdmission(reason) = &e {
            let mut error = Self::new(reason.code(), e.to_string());
            error.reason = Some(*reason);
            return error;
        }
        if let crate::error::SplatError::Process(message) = &e {
            if message == "ARTIFACT_INVALID: foregroundMaskMissing" {
                let mut error = Self::new(
                    "ARTIFACT_INVALID",
                    "当前版本的前景遮罩文件缺失，无法继续训练。请选择可用的重建版本。",
                );
                error.details = Some(
                    serde_json::json!({"reason":"foregroundMaskMissing","nextAction":"artifact list --task-id"}),
                );
                return error;
            }
            if message.starts_with("PATH_NOT_AUTHORIZED: ") {
                return Self::path_not_authorized();
            }
            for code in [
                "INPUT_CHANGED",
                "CONFIRMATION_REQUIRED",
                "STALE_REVISION",
                "STALE_EVIDENCE",
                "INSUFFICIENT_EVIDENCE",
                "INVALID_STAGE",
                "INVALID_ARGUMENT",
                "ARTIFACT_NOT_FOUND",
                "ARTIFACT_INVALID",
                "MASK_MODELS_UNAVAILABLE",
                "UNSUPPORTED_INPUT",
                "GPU_SELECTION_UNAVAILABLE",
            ] {
                if message.starts_with(code) {
                    return Self::new(code, message.clone());
                }
            }
        }
        Self::new("TASK_ERROR", e.to_string())
    }
}
impl From<std::io::Error> for ServiceError {
    fn from(e: std::io::Error) -> Self {
        Self::new("IO_ERROR", e.to_string())
    }
}
impl From<serde_json::Error> for ServiceError {
    fn from(e: serde_json::Error) -> Self {
        Self::new("INVALID_DATA", e.to_string())
    }
}
pub type Result<T> = std::result::Result<T, ServiceError>;

pub(crate) fn generation_parameters(parameters: Option<Value>) -> Result<Value> {
    normalize_generation_parameters(parameters, true)
}

fn normalize_generation_parameters(
    parameters: Option<Value>,
    new_geometry_default: bool,
) -> Result<Value> {
    let mut parameters = parameters.unwrap_or_else(|| serde_json::json!({}));
    if !parameters.is_object() {
        return Err(ServiceError::new(
            "INVALID_ARGUMENT",
            "Invalid generation parameters",
        ));
    }
    let policy: crate::pipeline::generation_policy::GenerationPolicy = parameters
        .get("generationPolicy")
        .filter(|v| !v.is_null())
        .cloned()
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_else(|| crate::pipeline::generation_policy::GenerationPolicy {
            auto_retry_enabled: parameters
                .pointer("/reshootOptions/allowFallback")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            ..Default::default()
        });
    policy.validate()?;
    // This function admits new tasks. Every continuation retains its saved
    // policy and must not be silently migrated to today's defaults.
    let mut policy = crate::pipeline::generation_policy::GenerationPolicy {
        version: crate::pipeline::generation_policy::VERSION,
        ..policy
    };
    if new_geometry_default {
        policy = policy.for_new_task();
    }
    parameters["generationPolicy"] = serde_json::to_value(policy)?;
    if parameters.get("reshootOptions").is_some_and(Value::is_null) {
        parameters.as_object_mut().unwrap().remove("reshootOptions");
    }
    if let Some(options) = parameters
        .get_mut("reshootOptions")
        .and_then(Value::as_object_mut)
    {
        options.insert(
            "allowFallback".into(),
            Value::Bool(policy.auto_retry_enabled),
        );
    }
    Ok(parameters)
}

fn sync_saved_generation_policy(
    parameters: &mut Option<Value>,
    policy: Option<crate::pipeline::generation_policy::GenerationPolicy>,
) -> Result<()> {
    if parameters.is_none() && policy.is_none() {
        return Ok(());
    }
    let value = parameters.get_or_insert_with(|| serde_json::json!({}));
    let object = value
        .as_object_mut()
        .ok_or_else(|| ServiceError::new("INVALID_DATA", "Invalid saved generation parameters"))?;
    if let Some(policy) = policy {
        object.insert("generationPolicy".into(), serde_json::to_value(policy)?);
    } else {
        object.remove("generationPolicy");
    }
    Ok(())
}

pub(crate) fn camera_grouping_request_intent(parameters: &Option<Value>) -> Option<Value> {
    parameters.clone().map(|mut value| {
        if let Some(object) = value.as_object_mut() {
            // Internal execution policy is not a caller's generation choice.
            object.remove("cameraGroupingPolicyVersion");
            object.remove("ordinaryImagePreparationVersion");
        }
        value
    })
}

fn sync_saved_camera_grouping_policy(
    parameters: &mut Option<Value>,
    version: Option<u32>,
) -> Result<()> {
    if parameters.is_none() && version.is_none() {
        return Ok(());
    }
    let object = parameters
        .get_or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(|| ServiceError::new("INVALID_DATA", "Invalid saved generation parameters"))?;
    if let Some(version) = version {
        object.insert("cameraGroupingPolicyVersion".into(), Value::from(version));
    } else {
        object.remove("cameraGroupingPolicyVersion");
    }
    Ok(())
}

fn sync_saved_ordinary_image_preparation(
    parameters: &mut Option<Value>,
    version: Option<u32>,
) -> Result<()> {
    if parameters.is_none() && version.is_none() {
        return Ok(());
    }
    let object = parameters
        .get_or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(|| ServiceError::new("INVALID_DATA", "Invalid saved generation parameters"))?;
    if let Some(version) = version {
        object.insert(
            "ordinaryImagePreparationVersion".into(),
            Value::from(version),
        );
    } else {
        object.remove("ordinaryImagePreparationVersion");
    }
    Ok(())
}

#[derive(Default, Serialize, Deserialize)]
struct Registry {
    #[serde(default)]
    tasks: BTreeMap<Uuid, TaskRecord>,
    #[serde(skip)]
    loaded: bool,
}
#[cfg(test)]
pub(crate) type TestExecutor = Arc<
    dyn Fn(
            TaskRecord,
            Arc<PipelineRunner>,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = crate::error::Result<PipelineResult>> + Send>,
        > + Send
        + Sync,
>;
type Emit = Arc<dyn Fn(TaskUpdate) + Send + Sync>;

enum TaskPublicationReconcile {
    None,
    Reconciled(Uuid),
    ArtifactUnavailable(crate::pipeline::publication::CommittedArtifactIssue),
}

fn independent_model(metadata: &ProjectMetadata) -> bool {
    metadata.is_steps_project() || metadata.adopted_artifact_id().is_some()
}

fn ensure_generation_continuation(metadata: &ProjectMetadata) -> Result<()> {
    if independent_model(metadata) {
        return Err(ServiceError::new(
            "TASK_NOT_RESUMABLE",
            "分步项目或已切换模型的项目不能继续原生成任务",
        ));
    }
    Ok(())
}

#[derive(Clone)]
pub struct TaskService {
    pub(crate) control: crate::desktop::Control,
    pub(crate) operations: crate::desktop::Operations,
    permit: Option<crate::desktop::Permit>,
    actor: Option<String>,
    authority: crate::desktop::Authority,
    stop_after: Option<String>,
    overrides: crate::pipeline::stage_control::StageOverrides,
    review_plan: Option<review::ReviewPlan>,
    review_approval: Option<review::Approval>,
    review_tickets: Arc<SyncMutex<BTreeMap<Uuid, review::Ticket>>>,
    invocation_access: Option<crate::pipeline::access::InvocationAccess>,
    registry: Arc<SyncMutex<Registry>>,
    gate: Arc<Mutex<()>>,
    // The GUI's pending generation can be cancelled before a run ID exists.
    // No MCP, CLI or checkpoint service clone inherits a GUI submission.
    gui_epoch: Arc<SyncMutex<CancellationToken>>,
    gui_submission: Option<CancellationToken>,
    root: PathBuf,
    run_lock_path: PathBuf,
    run_lock: Arc<SyncMutex<Option<(Uuid, std::fs::File)>>>,
    pub(crate) active: Arc<Mutex<Option<Arc<PipelineRunner>>>>,
    pub(crate) diagnostics: Arc<crate::diagnostics::DiagnosticService>,
    emitter: Arc<SyncMutex<Option<Emit>>>,
    notifications: Arc<SyncMutex<notifications::PendingNotifications>>,
    activity_journals: Arc<SyncMutex<BTreeMap<(Uuid, Uuid), activity::Journal>>>,
    #[cfg(test)]
    pub(crate) executor: Arc<SyncMutex<Option<TestExecutor>>>,
    #[cfg(test)]
    continuation_index_path: Option<PathBuf>,
}
impl Default for TaskService {
    fn default() -> Self {
        Self::at(catalog::app_data_root().unwrap_or_else(|_| PathBuf::from(".")))
    }
}
impl TaskService {
    pub fn desktop_execution_lock() -> crate::error::Result<PathBuf> {
        Ok(catalog::app_data_root()?.join("generation.lock"))
    }
    pub fn at(root: PathBuf) -> Self {
        Self {
            control: Default::default(),
            operations: crate::desktop::Operations::new(root.clone()),
            permit: None,
            actor: None,
            authority: Default::default(),
            stop_after: None,
            overrides: Default::default(),
            review_plan: None,
            review_approval: None,
            review_tickets: Default::default(),
            invocation_access: None,
            run_lock_path: root.join("generation.lock"),
            run_lock: Arc::new(SyncMutex::new(None)),
            registry: Arc::new(SyncMutex::new(Registry::default())),
            gate: Arc::new(Mutex::new(())),
            gui_epoch: Arc::default(),
            gui_submission: None,
            root,
            active: Arc::new(Mutex::new(None)),
            diagnostics: Arc::new(Default::default()),
            emitter: Arc::new(SyncMutex::new(None)),
            notifications: Arc::new(SyncMutex::new(Default::default())),
            activity_journals: Arc::new(SyncMutex::new(Default::default())),
            #[cfg(test)]
            executor: Arc::new(SyncMutex::new(None)),
            #[cfg(test)]
            continuation_index_path: None,
        }
    }
    pub(crate) fn as_actor(&self, source: &str, authority: crate::desktop::Authority) -> Self {
        Self {
            actor: Some(source.to_owned()),
            authority,
            ..self.clone()
        }
    }

    pub(crate) fn listener(&self) -> Option<CancellationToken> {
        self.authority.listener.clone()
    }

    pub(crate) fn with_permit(&self, permit: crate::desktop::Permit) -> Self {
        Self {
            actor: Some(permit.source().to_owned()),
            permit: Some(permit),
            ..self.clone()
        }
    }

    pub(crate) fn with_steps(
        mut self,
        stop_after: Option<String>,
        overrides: crate::pipeline::stage_control::StageOverrides,
    ) -> Result<Self> {
        if stop_after
            .as_deref()
            .is_some_and(|s| !matches!(s, "masks" | "reconstruction" | "training"))
        {
            return Err(ServiceError::new("INVALID_STAGE", "Unknown stop point"));
        }
        overrides.validate()?;
        self.stop_after = stop_after;
        self.overrides = overrides;
        Ok(self)
    }

    pub(crate) fn gui_submission(&self) -> Self {
        let mut request = self.clone();
        request.gui_submission = Some(
            self.gui_epoch
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .child_token(),
        );
        request
    }

    pub(crate) fn cancel_gui_submission(&self) {
        let previous =
            std::mem::take(&mut *self.gui_epoch.lock().unwrap_or_else(|e| e.into_inner()));
        previous.cancel();
    }

    fn admission_token(&self) -> Option<CancellationToken> {
        self.permit
            .as_ref()
            .map(crate::desktop::Permit::token)
            .or_else(|| self.gui_submission.clone())
    }

    fn check_gui_submission(&self) -> Result<()> {
        if let Some(permit) = self.permit.as_ref().filter(|p| p.token().is_cancelled()) {
            return Err(permit.admission_cancelled());
        }
        if self
            .gui_submission
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
        {
            return Err(ServiceError::new(
                "cancelled",
                crate::error::SplatError::Cancelled.to_string(),
            ));
        }
        Ok(())
    }

    /// Only the legacy-registry fixtures still exercise separate record directories.
    #[cfg(test)]
    pub(crate) fn with_run_lock(mut self, path: PathBuf) -> Self {
        self.run_lock_path = path;
        self
    }
    /// A clone shares task ownership, but receives the current invocation's
    /// permissions. Never persist or infer this grant from `TaskRecord.source`.
    pub fn with_invocation_access(
        mut self,
        access: crate::pipeline::access::InvocationAccess,
    ) -> Self {
        self.invocation_access = Some(access);
        self
    }
    pub fn execution_settled(&self, run: Option<Uuid>) -> bool {
        !self
            .run_lock
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .is_some_and(|(active, _)| Some(*active) == run)
    }
    pub fn attach(&self, app: tauri::AppHandle) {
        use tauri::Emitter;
        self.control.attach(app.clone());
        *self.emitter.lock().unwrap_or_else(|p| p.into_inner()) = Some(Arc::new(move |update| {
            let _ = app.emit("task-update", &update);
        }));
    }
    fn records(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(|p| p.into_inner())
    }
    fn emitter(&self) -> Option<Emit> {
        self.emitter
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn activity_journal(&self, task: Uuid, run: Uuid) -> activity::Journal {
        self.activity_journals
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .entry((task, run))
            .or_insert_with(activity::Journal::new)
            .clone()
    }

    fn register_activity_log(&self, task: Uuid, run: Uuid, log: logs::RegisteredLog) {
        if let Some(record) = self
            .records()
            .tasks
            .get_mut(&task)
            .filter(|task| !task.project_deleted)
            .and_then(|task| task.runs.iter_mut().find(|record| record.run_id == run))
        {
            logs::insert_registered(&mut record.logs, log);
        }
    }

    fn bind_activity_journal(&self, task: Uuid, run: Uuid, project: PathBuf) {
        let header = {
            let registry = self.records();
            let Some(record) = registry
                .tasks
                .get(&task)
                .filter(|task| !task.project_deleted)
            else {
                return;
            };
            let Some(execution) = record.runs.iter().find(|entry| entry.run_id == run) else {
                return;
            };
            activity::RunHeader {
                activity_version: 1,
                task_id: task,
                run_id: run,
                project_id: record.project_id,
                started_at: execution.started_at,
            }
        };
        let service = self.clone();
        self.activity_journal(task, run).bind(
            project,
            header,
            Arc::new(move |log| {
                service.register_activity_log(task, run, log);
            }),
        );
    }

    fn refresh_activity_logs(&self) {
        let snapshots: Vec<_> = self
            .activity_journals
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .filter_map(|(&(task, run), journal)| journal.snapshot().map(|log| (task, run, log)))
            .collect();
        for (task, run, log) in snapshots {
            self.register_activity_log(task, run, log);
        }
    }

    /// Lifecycle callers hold `gate` through persistence and notification.
    /// The notification mutex serializes emission with synchronous runner events.
    fn notify(&self, id: Uuid) {
        let Some(emit) = self.emitter() else {
            return;
        };
        let mut pending = self.notifications.lock().unwrap_or_else(|p| p.into_inner());
        self.emit_pending(&mut pending, id, &emit, true);
    }

    fn emit_pending(
        &self,
        pending: &mut notifications::PendingNotifications,
        id: Uuid,
        emit: &Emit,
        immediate: bool,
    ) {
        let queued = pending.tasks.remove(&id);
        if queued.is_none() && !immediate {
            return;
        }
        let task = {
            let registry = self.records();
            let Some(task) = registry.tasks.get(&id) else {
                return;
            };
            // Only lifecycle code may announce a non-active status, after persistence.
            if !immediate && !task.status.active() {
                return;
            }
            TaskView::from(task)
        };
        let queued = queued.filter(|queued| queued.run_id == task.run_id);
        let dropped_event_count = queued
            .as_ref()
            .map_or(0, |queued| queued.dropped_event_count);
        let events = queued
            .map(|queued| queued.into_events())
            .unwrap_or_default()
            .into_iter()
            .filter(|event| {
                event.task_id == Some(id)
                    && event.run_id == task.run_id
                    && event.revision <= task.revision
            })
            .collect();
        emit(TaskUpdate {
            task,
            events,
            dropped_event_count,
        });
    }

    fn flush_notifications(&self) {
        // Do not wait for a start/cancel/finish checkpoint, or announce its state early.
        let Ok(_gate) = self.gate.try_lock() else {
            return;
        };
        let Some(emit) = self.emitter() else {
            return;
        };
        let mut pending = self.notifications.lock().unwrap_or_else(|p| p.into_inner());
        let ids: Vec<_> = pending.tasks.keys().copied().collect();
        for id in ids {
            self.emit_pending(&mut pending, id, &emit, false);
        }
    }

    pub fn spawn_notification_pump(&self) -> tauri::async_runtime::JoinHandle<()> {
        let service = self.clone();
        tauri::async_runtime::spawn(async move {
            // Construct the timer inside Tauri's runtime, never in the setup hook.
            let mut timer = tokio::time::interval_at(
                tokio::time::Instant::now() + notifications::NOTIFICATION_INTERVAL,
                notifications::NOTIFICATION_INTERVAL,
            );
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                timer.tick().await;
                service.flush_notifications();
            }
        })
    }
    async fn persist(&self) -> Result<()> {
        let snapshot = serde_json::to_value(&*self.records())?;
        self.persist_registry_snapshot(snapshot).await
    }

    // Match the JSON Value exposed by the task service in both normal writes
    // and startup reconciliation. Serializing the typed registry directly
    // uses a different decimal representation for f32 recipe fields.
    async fn persist_registry_snapshot(&self, snapshot: Value) -> Result<()> {
        tokio::fs::create_dir_all(&self.root).await?;
        atomic_write_json(&self.root.join("tasks.json"), &snapshot).await?;
        Ok(())
    }

    async fn reconcile_task_publication(task: &mut TaskRecord) -> Result<TaskPublicationReconcile> {
        let Some(project_root) = task.project_path.as_ref().filter(|_| !task.project_deleted)
        else {
            return Ok(TaskPublicationReconcile::None);
        };
        let transaction_path = project_root
            .join("work")
            .join(crate::pipeline::publication::TRANSACTION_FILE_NAME);
        // Check ownership before parsing or verifying an old transaction.
        // Even a damaged generation output is unrelated to an adopted model.
        if matches!(tokio::fs::try_exists(&transaction_path).await, Ok(false))
            || task.generation_metadata().await?.is_none()
        {
            return Ok(TaskPublicationReconcile::None);
        }
        let status = crate::pipeline::publication::committed_publication_status(
            project_root,
            &transaction_path,
        )
        .await;
        // Hashing a model can take a long time. Re-read under the same lock
        // as adoption and deletion before changing any of the three views.
        let _updates = catalog::lock_project_updates().await;
        let Some(mut metadata) = task.generation_metadata().await? else {
            return Ok(TaskPublicationReconcile::None);
        };
        let publication = match status? {
            crate::pipeline::publication::CommittedPublicationStatus::None => {
                return Ok(TaskPublicationReconcile::None);
            }
            crate::pipeline::publication::CommittedPublicationStatus::Available(publication) => {
                publication
            }
            crate::pipeline::publication::CommittedPublicationStatus::ArtifactUnavailable(
                issue,
            ) => return Ok(TaskPublicationReconcile::ArtifactUnavailable(issue)),
        };
        if publication.transaction.phase
            == crate::pipeline::publication::PublicationPhase::Reconciled
            && task.status == TaskStatus::Completed
            && task
                .result
                .as_ref()
                .and_then(|value| {
                    serde_json::from_value::<crate::pipeline::runner::PipelineResult>(value.clone())
                        .ok()
                })
                .is_some_and(|result| {
                    result.final_ply == publication.output.final_ply
                        && result.splat_count == publication.output.splat_count
                        && result.file_size == publication.output.file_size
                })
        {
            // The publication coordinator has already proved all three local
            // views durable and the task contains the full public result.
            // Avoid rewriting it and incrementing the revision on every app
            // startup.
            return Ok(TaskPublicationReconcile::None);
        }
        let metadata_path = project_root.join("project.json");
        let state_path = project_root.join("state.json");
        let mut state: crate::project::PipelineStateFile =
            match read_durable_json_bytes(&state_path).await {
                Ok(bytes) => serde_json::from_slice(&bytes)?,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    crate::project::PipelineStateFile::created_for(
                        metadata.quality,
                        metadata.input_type,
                    )
                }
                Err(error) => return Err(error.into()),
            };
        let completed_at = publication
            .transaction
            .committed_at
            .unwrap_or_else(Utc::now);
        metadata.status = ProjectStatus::Completed;
        metadata.project_path = project_root.clone();
        metadata.output_path = Some(publication.output.final_ply.clone());
        metadata.output = Some(publication.output.clone());
        metadata.completed_at = Some(completed_at);
        metadata.failure_message = None;
        metadata.duration_ms = Some(metadata.duration_ms.unwrap_or(0).max(task.elapsed_ms));
        state.brush_complete = true;
        state.stage = PipelineStage::Completed;
        atomic_write_json(&metadata_path, &metadata).await?;
        atomic_write_json(&state_path, &state).await?;
        crate::pipeline::publication::mark_project_views_reconciled(
            project_root,
            &transaction_path,
            publication.transaction.transaction_id,
        )
        .await?;

        let result = crate::pipeline::runner::pipeline_result_from_publication(
            project_root,
            &metadata,
            &state,
            &publication,
        );
        task.status = TaskStatus::Completed;
        task.stage = Some(PipelineStage::Completed);
        task.result = Some(serde_json::to_value(result)?);
        task.error = None;
        task.progress = Some(100.0);
        task.estimated_progress = Some(100.0);
        task.eta_seconds = None;
        task.updated_at = completed_at;
        if let Some(run) = task
            .runs
            .last_mut()
            .filter(|r| Some(r.run_id) == task.run_id)
        {
            run.ended_at.get_or_insert(completed_at);
            if run.status.is_none() {
                run.status = Some(TaskStatus::Completed);
                run.error = None;
            }
        }
        task.revision += 1;
        Ok(TaskPublicationReconcile::Reconciled(
            publication.transaction.transaction_id,
        ))
    }

    /// Persisting the registry leaves a window for a model switch or deletion.
    /// The final transaction marker is a project write too.
    async fn finalize_task_publication(task: &TaskRecord, transaction_id: Uuid) -> Result<()> {
        let Some(root) = task.project_path.as_deref() else {
            return Ok(());
        };
        let _updates = catalog::lock_project_updates().await;
        if task.generation_metadata().await?.is_some() {
            let path = root
                .join("work")
                .join(crate::pipeline::publication::TRANSACTION_FILE_NAME);
            crate::pipeline::publication::mark_reconciled(root, &path, transaction_id).await?;
        }
        Ok(())
    }

    async fn recover_interrupted(task: &mut TaskRecord) -> Result<()> {
        // A process exit stops the in-flight execution even if the project
        // now belongs to an independent model. In that case only the registry
        // changes. Its current model says nothing about this execution.
        task.status = TaskStatus::Interrupted;
        task.revision += 1;
        task.updated_at = Utc::now();
        task.eta_seconds = None;
        let Some(project) = task.project_path.clone() else {
            return Ok(());
        };
        let Ok(Some(metadata)) = task.generation_metadata().await else {
            return Ok(());
        };
        let completed = catalog::project_is_durably_completed(&project, &metadata).await;
        let _updates = catalog::lock_project_updates().await;
        let Ok(Some(mut metadata)) = task.generation_metadata().await else {
            return Ok(());
        };
        if completed {
            task.status = TaskStatus::Completed;
            if let Some(output) = &metadata.output {
                task.result = Some(serde_json::to_value(output)?);
            }
            return Ok(());
        }
        metadata.status = ProjectStatus::Interrupted;
        if let Some(run) = task.run_id {
            if let Some((stage, step)) = read_durable_json_bytes(project.join("state.json"))
                .await
                .ok()
                .and_then(|bytes| {
                    serde_json::from_slice::<Box<crate::project::PipelineStateFile>>(&bytes).ok()
                })
                .and_then(|state| review::recover_wait(task, &state, run))
            {
                task.status = TaskStatus::Waiting;
                task.stage = Some(stage);
                task.substage = Some(step.to_owned());
                task.stop_after = None;
                task.error = None;
                if let Some(last) = task.runs.last_mut().filter(|r| r.run_id == run) {
                    last.status = Some(TaskStatus::Waiting);
                    last.ended_at = Some(task.updated_at);
                }
            }
        }
        metadata.duration_ms = Some(task.elapsed_ms.max(metadata.duration_ms.unwrap_or(0)));
        atomic_write_json(&project.join("project.json"), &metadata).await?;
        Ok(())
    }

    async fn load_locked(&self) -> Result<()> {
        if self.records().loaded {
            return Ok(());
        }
        let path = self.root.join("tasks.json");
        let (mut registry, mut changed) = match read_durable_json_bytes(&path).await {
            Ok(bytes) => (
                tokio::task::spawn_blocking(move || serde_json::from_slice::<Registry>(&bytes))
                    .await
                    .map_err(|error| ServiceError::new("INVALID_DATA", error.to_string()))??,
                false,
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Registry::default(), true),
            Err(e) => return Err(e.into()),
        };
        let mut reconciled_publications = Vec::new();
        for (task_id, task) in &mut registry.tasks {
            match Self::reconcile_task_publication(task).await? {
                TaskPublicationReconcile::Reconciled(transaction_id) => {
                    changed = true;
                    reconciled_publications.push((*task_id, transaction_id));
                    continue;
                }
                TaskPublicationReconcile::None => {}
                TaskPublicationReconcile::ArtifactUnavailable(issue) => {
                    // A missing or changed committed model belongs to this task.
                    // Transaction, permission and state I/O errors still return
                    // through the ordinary error chain instead of being hidden.
                    tracing::warn!(task=%task.task_id, reason=%issue, "Committed publication artifact is unavailable");
                    changed = true;
                    task.status = TaskStatus::Interrupted;
                    task.result = None;
                    task.revision += 1;
                    task.updated_at = Utc::now();
                    task.error = Some(artifact_unavailable(task, None));
                    continue;
                }
            }
            if task.status.active() {
                changed = true;
                Self::recover_interrupted(task).await?;
                if let Some(run) = task
                    .runs
                    .last_mut()
                    .filter(|r| Some(r.run_id) == task.run_id)
                {
                    run.status.get_or_insert(task.status);
                }
            }
        }
        // Do not rewrite/fsync a large, already-durable registry on every
        // application launch. Recovery still persists before exposing the new
        // records or marking publication reconciliation complete.
        if changed {
            self.persist_registry_snapshot(serde_json::to_value(&registry)?)
                .await?;
        }
        for (task_id, transaction_id) in reconciled_publications {
            if let Err(error) =
                Self::finalize_task_publication(&registry.tasks[&task_id], transaction_id).await
            {
                // Project and task views are already durable. Leaving the
                // transaction at ProjectViewsReconciled makes the final mark
                // retryable on the next startup without reverting completion.
                tracing::warn!(%error, "Could not finalize publication task view");
            }
        }
        registry.loaded = true;
        *self.records() = registry;
        Ok(())
    }
    pub async fn initialize(&self) -> Result<()> {
        let _gate = self.gate.lock().await;
        self.load_locked().await
    }
    pub async fn get(&self, id: Uuid) -> Result<TaskRecord> {
        self.initialize().await?;
        self.refresh_activity_logs();
        self.records()
            .tasks
            .get(&id)
            .cloned()
            .ok_or_else(|| ServiceError::new("TASK_NOT_FOUND", "任务不存在"))
    }

    /// Only attach transient progress to its own still active run. The
    /// operation writer owns the terminal receipt. No gate or disk read here:
    /// a CLI must still see cancelling while the executor drains.
    pub(crate) fn update_live_receipt(&self, id: Uuid, run: Uuid, value: &mut Value) {
        let records = self.records();
        if let Some(t) = records
            .tasks
            .get(&id)
            .filter(|t| t.run_id == Some(run) && t.status.active())
        {
            value["stage"] = serde_json::json!(t.stage);
            value["substage"] = serde_json::json!(t.substage);
            value["progress"] = serde_json::json!(t.estimated_progress.or(t.progress));
            value["current"] = serde_json::json!(t.current);
            value["total"] = serde_json::json!(t.total);
            value["unit"] = serde_json::json!(t.unit);
            if t.status == TaskStatus::Cancelling {
                value["status"] = serde_json::json!("cancelling");
            }
        }
    }

    /// The host has loaded the registry before admitting requests. A replay
    /// check must not queue behind a running task's cancellation gate.
    pub(crate) fn known_request(&self, key: &str) -> Option<TaskRecord> {
        self.records()
            .tasks
            .values()
            .find(|row| row.client_request_id.as_deref() == Some(key))
            .cloned()
    }
    /// Desktop-only lookup of locally captured visual evidence for a failed run.
    /// The caller cannot supply an arbitrary project path or read an active run.
    pub(crate) async fn mapper_connection_hint(
        &self,
        task_id: Uuid,
        run_id: Uuid,
    ) -> Option<crate::pipeline::mapper_connection::MapperConnectionHint> {
        let task = self.get(task_id).await.ok()?;
        if task.project_deleted
            || task.status != TaskStatus::Failed
            || task.run_id != Some(run_id)
            || !task.runs.iter().any(|run| {
                run.run_id == run_id
                    && run.ended_at.is_some()
                    && run.error.as_ref().is_some_and(|error| {
                        error.classification.as_deref() == Some("mapper_source")
                    })
            })
        {
            return None;
        }
        let project = task.project_path?;
        let registered = crate::project::catalog::registered_project_path(task.project_id?)
            .await
            .ok()?;
        if project != registered {
            return None;
        }
        crate::pipeline::mapper_connection::read_terminal_hint(&project, task_id, run_id).await
    }
    pub async fn all(&self) -> Result<Vec<TaskRecord>> {
        self.initialize().await?;
        self.refresh_activity_logs();
        let mut tasks: Vec<_> = self.records().tasks.values().cloned().collect();
        tasks.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.task_id.cmp(&a.task_id))
        });
        Ok(tasks)
    }

    /// Desktop list polling needs only UI fields, not every saved recipe or
    /// every historical log event. The full record remains available via get.
    pub(crate) async fn desktop_views(&self) -> Result<Vec<TaskView>> {
        self.initialize().await?;
        self.refresh_activity_logs();
        let mut tasks: Vec<_> = self
            .records()
            .tasks
            .values()
            .map(TaskView::snapshot)
            .collect();
        tasks.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.task_id.cmp(&a.task_id))
        });
        Ok(tasks)
    }

    /// Match the newest task for each project without cloning the registry's
    /// full histories just to overlay a status on its catalog row.
    pub(crate) async fn project_statuses(&self) -> Result<BTreeMap<Uuid, TaskStatus>> {
        self.project_task_summary(|task| task.status).await
    }

    pub(crate) async fn project_task_summary<T>(
        &self,
        project: impl Fn(&TaskRecord) -> T,
    ) -> Result<BTreeMap<Uuid, T>> {
        self.initialize().await?;
        let records = self.records();
        let mut tasks: Vec<_> = records
            .tasks
            .values()
            .filter(|task| task.project_id.is_some() && !task.project_deleted)
            .collect();
        tasks.sort_by_key(|task| std::cmp::Reverse((task.created_at, task.task_id)));
        let mut statuses = BTreeMap::new();
        for task in tasks {
            if let Some(id) = task.project_id {
                statuses.entry(id).or_insert_with(|| project(task));
            }
        }
        Ok(statuses)
    }

    /// Read the real registry without entering the lifecycle gate. Test-only
    /// publication barriers may deliberately hold that gate after persistence.
    #[cfg(feature = "e2e")]
    pub fn e2e_records(&self) -> Vec<TaskRecord> {
        self.records().tasks.values().cloned().collect()
    }

    // A request may propose a first binding, but only Starting can commit it.
    // Never change the frozen parameters covered by a creation intent.
    async fn start_gpu(
        engines: &EnginePaths,
        bound: Option<&GpuSelection>,
        requested: Option<&GpuSelection>,
        first_mcp_choice: bool,
    ) -> Result<Option<GpuSelection>> {
        if let Some(original) = bound {
            if let Some(selection) = requested {
                if !crate::engines::gpu_selection::equivalent(engines, original, selection).await? {
                    return Err(ServiceError::new(
                        "GPU_SELECTION_CHANGED",
                        "The task already has a different GPU binding",
                    ));
                }
            }
            return Ok(Some(original.clone()));
        }
        if let Some(selection) = requested {
            let inventory = crate::engines::gpu_selection::inventory(engines, true).await?;
            return inventory
                .find(selection)
                .map(|device| Some(device.selection()))
                .ok_or_else(|| {
                    ServiceError::new(
                        "GPU_SELECTION_UNAVAILABLE",
                        "The selected GPU is unavailable",
                    )
                });
        }
        if first_mcp_choice {
            return crate::mcp::first_task_gpu(engines).await.map(Some);
        }
        Ok(None)
    }

    /// A duplicate GUI request may read the already bound run, never launch
    /// work. In particular, do not enter start_inner if it ends while waiting.
    pub(crate) async fn active_start_receipt(
        &self,
        busy: ServiceError,
        expected: Option<Uuid>,
        engines: &EnginePaths,
        gpu: Option<&GpuSelection>,
    ) -> Result<StartReceipt> {
        let (Some(task), Some(run)) = (busy.task_id, busy.run_id) else {
            return Err(busy);
        };
        if expected.is_some_and(|id| id != run) {
            return Err(ServiceError::new(
                "STALE_RUN_ID",
                "The task execution has changed",
            ));
        }
        let gate = self.gate.lock().await;
        let receipt = {
            let records = self.records();
            let Some(record) = records
                .tasks
                .get(&task)
                .filter(|t| t.run_id == Some(run) && t.status.active())
            else {
                return Err(busy);
            };
            StartReceipt::existing(record)
        };
        self.existing_start(gate, receipt, engines, gpu).await
    }

    async fn existing_start(
        &self,
        gate: tokio::sync::MutexGuard<'_, ()>,
        receipt: StartReceipt,
        engines: &EnginePaths,
        requested: Option<&GpuSelection>,
    ) -> Result<StartReceipt> {
        if let Some(selection) = requested {
            let bound = self
                .records()
                .tasks
                .get(&receipt.task_id)
                .and_then(TaskRecord::saved_gpu)
                .ok_or_else(|| {
                    ServiceError::new(
                        "GPU_SELECTION_CHANGED",
                        "Cannot confirm the existing GPU binding",
                    )
                })?;
            // This is a read-only receipt. A possible device alias lookup
            // must not hold up cancellation of the active run.
            drop(gate);
            Self::start_gpu(engines, Some(&bound), Some(selection), false).await?;
        }
        Ok(receipt)
    }

    pub async fn running(&self) -> Result<Option<TaskRecord>> {
        self.initialize().await?;
        self.refresh_activity_logs();
        Ok(self
            .records()
            .tasks
            .values()
            .filter(|task| task.status.active())
            .max_by_key(|task| (task.created_at, task.task_id))
            .cloned())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create(
        &self,
        id: Option<Uuid>,
        input: PathBuf,
        quality: Quality,
        projects_root: PathBuf,
        planner_enabled: bool,
        source: &str,
        key: Option<String>,
        parameters: Option<Value>,
    ) -> Result<TaskRecord> {
        self.create_with_engines(
            id,
            input,
            quality,
            projects_root,
            planner_enabled,
            source,
            key,
            parameters,
            crate::pipeline::runner::default_engine_paths(None),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_with_engines(
        &self,
        id: Option<Uuid>,
        input: PathBuf,
        quality: Quality,
        projects_root: PathBuf,
        planner_enabled: bool,
        source: &str,
        key: Option<String>,
        parameters: Option<Value>,
        engines: EnginePaths,
    ) -> Result<TaskRecord> {
        let service = self.clone();
        let source = source.to_owned();
        tokio::spawn(async move {
            service
                .create_inner(
                    id,
                    input,
                    quality,
                    projects_root,
                    planner_enabled,
                    &source,
                    key,
                    parameters,
                    engines,
                )
                .await
        })
        .await
        .map_err(|error| ServiceError::new("CREATE_FAILED", error.to_string()))?
    }

    fn authorized_start_inputs(
        &self,
        task: &TaskRecord,
    ) -> Result<Option<crate::pipeline::inputs::GenerationInputs>> {
        let inputs = task
            .request_parameters
            .as_ref()
            .and_then(|p| p.get("inputs"))
            .cloned()
            .map(serde_json::from_value)
            .transpose()?;
        if let Some(access) = &self.invocation_access {
            if let Some(inputs) = &inputs {
                access.authorize_inputs(inputs)?;
            } else {
                access.authorize(&task.input_path)?;
                if task.input_path.is_dir() {
                    access.authorize_image_directory(&task.input_path)?;
                }
            }
        }
        Ok(inputs)
    }

    async fn admission_normals_only(
        engines: &EnginePaths,
        inputs: Option<&crate::pipeline::inputs::GenerationInputs>,
        quality: Quality,
        policy: crate::pipeline::generation_policy::GenerationPolicy,
        source_root: Option<&Path>,
    ) -> Result<bool> {
        use crate::pipeline::inputs::{inspect_material, GenerationInputs};
        if let Some(GenerationInputs::Materials { items }) = inputs {
            for item in items {
                let analysis = inspect_material(engines, item, quality, policy).await?;
                if analysis.geometry_restriction_hint() == Some(true) {
                    return Ok(true);
                }
            }
        }
        if let Some(root) = source_root {
            // Only a positive Alpha fact from the checked source can reduce
            // admission. A historical task path is not a source registration.
            if let Ok(bytes) = read_durable_json_bytes(root.join("state.json")).await {
                if let Ok(state) =
                    serde_json::from_slice::<Box<crate::project::PipelineStateFile>>(&bytes)
                {
                    return Ok(
                        crate::pipeline::runner::reshoot_geometry_restriction(&state) == Some(true),
                    );
                }
            }
        }
        Ok(false)
    }

    // The registry is never held across optional model validation or native
    // qualification. Callers revalidate their snapshot under the returned guard
    // before observing even an error from the unlocked operation.
    async fn outside_gate<'a, T>(
        &'a self,
        guard: tokio::sync::MutexGuard<'a, ()>,
        work: impl std::future::Future<Output = T>,
    ) -> (tokio::sync::MutexGuard<'a, ()>, T) {
        drop(guard);
        let result = work.await;
        (self.gate.lock().await, result)
    }

    fn existing_creation(
        &self,
        id: Option<Uuid>,
        key: Option<&str>,
        parameters: &Option<Value>,
        geometry_explicit: bool,
    ) -> Result<Option<TaskRecord>> {
        if let Some(key) = key {
            if key.is_empty() || key.len() > 256 {
                return Err(ServiceError::new(
                    "INVALID_ARGUMENT",
                    "client_request_id 必须为 1–256 字节",
                ));
            }
            if let Some(old) = self
                .records()
                .tasks
                .values()
                .find(|t| t.client_request_id.as_deref() == Some(key))
                .cloned()
            {
                let saved = camera_grouping_request_intent(&old.request_parameters);
                return if old.review.as_deref().map(|review| &review.plan)
                    == self.review_plan.as_ref()
                    && (&saved == parameters
                        || saved.as_ref().zip(parameters.as_ref()).is_some_and(
                            |(saved, current)| {
                                crate::pipeline::generation_policy::matches_creation_intent(
                                    saved,
                                    current,
                                    "generationPolicy",
                                    geometry_explicit,
                                )
                            },
                        ))
                {
                    Ok(Some(old))
                } else {
                    Err(ServiceError::new(
                        "IDEMPOTENCY_CONFLICT",
                        "相同 client_request_id 已用于不同参数",
                    ))
                };
            }
        }
        if let Some(id) = id {
            if let Some(t) = self.records().tasks.get(&id).cloned() {
                if t.review.as_deref().map(|review| &review.plan) != self.review_plan.as_ref() {
                    return Err(ServiceError::new(
                        "IDEMPOTENCY_CONFLICT",
                        "Review plan changed",
                    ));
                }
                return Ok(Some(t));
            }
        }
        Ok(None)
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_inner(
        &self,
        id: Option<Uuid>,
        input: PathBuf,
        quality: Quality,
        projects_root: PathBuf,
        planner_enabled: bool,
        source: &str,
        key: Option<String>,
        parameters: Option<Value>,
        engines: EnginePaths,
    ) -> Result<TaskRecord> {
        let geometry_choice = parameters
            .as_ref()
            .and_then(|p| p.pointer("/generationPolicy/geometryAssistanceEnabled"));
        let geometry_explicit = geometry_choice.is_some();
        // Deprecated single-path IPC callers without a choice still use the
        // historical runner. All current material requests freeze the mode.
        let new_geometry_default = geometry_choice.is_some_and(Value::is_boolean)
            || parameters
                .as_ref()
                .is_some_and(|p| p.get("inputs").is_some());
        let mut parameters = normalize_generation_parameters(parameters, new_geometry_default)?;
        if self.review_plan.is_some()
            && (parameters
                .get("source_project_id")
                .is_some_and(|id| !id.is_null())
                || parameters
                    .get("reshootOptions")
                    .is_some_and(|v| !v.is_null()))
        {
            return Err(ServiceError::new(
                "UNSUPPORTED_INPUT",
                "Review requires a new materials project",
            ));
        }
        if let Some(value) = parameters.get_mut("inputs") {
            let inputs =
                serde_json::from_value::<crate::pipeline::inputs::GenerationInputs>(value.clone())?
                    .canonicalized()?;
            *value = serde_json::to_value(inputs)?;
        }
        let mut parameters = Some(parameters);
        // A client cannot select an internal camera policy. Only a brand-new
        // admitted task receives the current version after idempotency checks.
        sync_saved_camera_grouping_policy(&mut parameters, None)?;
        sync_saved_ordinary_image_preparation(&mut parameters, None)?;
        let _legacy_planner_enabled = planner_enabled;
        let planner_enabled = true;
        let gate = self.gate.lock().await;
        self.load_locked().await?;
        self.check_gui_submission()?;
        if let Some(existing) =
            self.existing_creation(id, key.as_deref(), &parameters, geometry_explicit)?
        {
            return Ok(existing);
        }
        // The MCP fast path for a known request is read-only. A record seen
        // before fsync may have been rolled back while we waited for the
        // registry gate; it cannot turn a replay into an unreserved create.
        if self.actor.as_deref() == Some("mcp") && self.permit.is_none() {
            return Err(ServiceError::new("TASK_BUSY", "原请求未保存，请重新提交"));
        }
        sync_saved_camera_grouping_policy(
            &mut parameters,
            Some(crate::pipeline::inputs::CAMERA_GROUPING_POLICY_VERSION),
        )?;
        sync_saved_ordinary_image_preparation(
            &mut parameters,
            Some(crate::pipeline::inputs::ORDINARY_IMAGE_PREPARATION_VERSION),
        )?;
        if let Some(value) = parameters.as_ref().and_then(|p| p.get("inputs")) {
            let inputs =
                serde_json::from_value::<crate::pipeline::inputs::GenerationInputs>(value.clone())?;
            crate::pipeline::input_admission::ensure_new_inputs_supported(&inputs)?;
        } else if crate::pipeline::input_admission::path_contains_colmap_input(&input)? {
            crate::pipeline::input_admission::ensure_colmap_import_enabled()?;
        }
        let input = std::fs::canonicalize(input)
            .map_err(|_| ServiceError::new("INVALID_PATH", "本地输入不存在或不可访问"))?;
        let inputs = parameters
            .as_ref()
            .and_then(|p| p.get("inputs"))
            .cloned()
            .map(serde_json::from_value::<crate::pipeline::inputs::GenerationInputs>)
            .transpose()?;
        if let Some(inputs) = &inputs {
            inputs.check_identities()?;
        }
        if self.review_plan.is_some()
            && !matches!(
                &inputs,
                Some(crate::pipeline::inputs::GenerationInputs::Materials { .. })
            )
        {
            return Err(ServiceError::new(
                "UNSUPPORTED_INPUT",
                "Review requires material inputs",
            ));
        }
        let camera_policy = Some(crate::pipeline::inputs::CAMERA_GROUPING_POLICY_VERSION);
        if let Some(crate::pipeline::inputs::GenerationInputs::Materials { items }) = &inputs {
            let mut masks = items.iter().filter_map(|item| item.masks.as_deref());
            if masks.clone().any(|m| m.uses_ai()) {
                crate::mask_models::verify_installed(masks.any(|m| m.needs_detector()))
                    .await
                    .map_err(|_| {
                        ServiceError::new(
                            "MASK_MODELS_UNAVAILABLE",
                            crate::pipeline::ai_mask::MISSING,
                        )
                    })?;
            }
        }
        let policy = parameters
            .as_ref()
            .and_then(|value| value.get("generationPolicy"))
            .cloned()
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default();
        // Count admission must know the actual task role, not a small-image
        // consent flag. Keep the existing atomic reshoot identity admission.
        let requested_source = parameters
            .as_ref()
            .and_then(|p| p.get("source_project_id"))
            .filter(|v| !v.is_null())
            .cloned()
            .map(serde_json::from_value::<Uuid>)
            .transpose()?;
        // Legacy GUI requests set the role separately via mark_reshoot.
        // Reject an ineligible parent before creating either kind of task.
        let source_root = match requested_source {
            Some(source) => Some(self.reshoot_source_root(source).await?),
            None => None,
        };
        let source_project_id = requested_source.filter(|_| {
            parameters
                .as_ref()
                .is_some_and(|p| p.get("reshootOptions").is_some())
        });
        if let Some(inputs) = &inputs {
            crate::pipeline::inputs::validate_camera_grouping_inputs(
                inputs,
                quality,
                policy,
                camera_policy,
                source_project_id.is_some(),
            )
            .await?;
        } else if input.is_dir() || crate::video::image_sequence::is_image_file(&input) {
            // Legacy single-directory new requests still enter the current
            // shared-source policy. This only inspects cached image headers,
            // not video metadata or generation engines.
            let inputs = crate::pipeline::inputs::GenerationInputs::Materials {
                items: vec![crate::pipeline::inputs::MaterialInput {
                    masks: None,
                    id: "input".into(),
                    source: crate::pipeline::inputs::InputSource::from_supported_path(
                        input.clone(),
                    ),
                    identity: None,
                    projection: Default::default(),
                    image_matching_strategy: Default::default(),
                    camera_relation: None,
                    confirmed_small_images: false,
                    confirmed_image_order: false,
                    frame_removal_fps: None,
                }],
            };
            crate::pipeline::inputs::validate_camera_grouping_inputs(
                &inputs,
                quality,
                policy,
                camera_policy,
                source_project_id.is_some(),
            )
            .await?;
        }
        if inputs.is_none() && !input.is_dir() && !crate::video::is_video_file(&input) {
            return Err(ServiceError::new(
                "INVALID_INPUT",
                "仅支持 MP4/MOV 或图片目录",
            ));
        }
        if !projects_root.is_absolute() {
            return Err(ServiceError::new(
                "INVALID_PATH",
                "项目根目录必须为绝对路径",
            ));
        }
        if inputs.is_none() && policy.geometry_assistance_enabled == Some(true) {
            return Err(ServiceError::new(
                "INVALID_ARGUMENT",
                "Geometry assistance requires a material work order",
            ));
        }
        let configuration = (*crate::presets::pipeline_optimization_config()).clone();
        configuration.ensure_executable()?;
        let requested_gpu = parameters
            .as_ref()
            .and_then(|p| p.get("gpuSelection"))
            .filter(|v| !v.is_null())
            .cloned()
            .map(serde_json::from_value)
            .transpose()?;
        let (_gate, geometry_admission) = if policy.geometry_assistance_enabled == Some(true) {
            let (gate, admission) = self
                .outside_gate(
                    gate,
                    Box::pin(async {
                        let normals_only = Self::admission_normals_only(
                            &engines,
                            inputs.as_ref(),
                            quality,
                            policy,
                            source_root.as_deref(),
                        )
                        .await?;
                        Ok::<_, ServiceError>(
                            crate::pipeline::geometry_supervision::require_admission(
                                Some(policy),
                                configuration.geometry,
                                &engines,
                                requested_gpu.as_ref(),
                                normals_only,
                                &self.run_lock_path,
                                self.admission_token().as_ref(),
                            )
                            .await?,
                        )
                    }),
                )
                .await;
            self.check_gui_submission()?;
            let intent = camera_grouping_request_intent(&parameters);
            if let Some(existing) =
                self.existing_creation(id, key.as_deref(), &intent, geometry_explicit)?
            {
                return Ok(existing);
            }
            if let Some(inputs) = &inputs {
                inputs.check_identities()?;
            }
            (gate, admission?)
        } else {
            (gate, None)
        };
        // Input hashing and device admission can outlive the delegation under
        // which this request arrived. Check again while holding the create gate.
        if self.review_plan.is_some() {
            self.review_auth()?;
        }
        let now = Utc::now();
        let task = TaskRecord {
            review: self.review_plan.clone().map(review::ReviewState::new).map(Box::new),
            agent_created: Some(self.permit.as_ref().is_some_and(|p|p.agent()) || self.authority.session.is_some()),
            stop_after: self.stop_after.clone(),
            requested_stop: self.stop_after.clone(),
            delegation_revision: self.authority.session.and(self.authority.revision),
            ordinary_image_preparation_version:
                Some(crate::pipeline::inputs::ORDINARY_IMAGE_PREPARATION_VERSION),
            camera_grouping_policy_version:
                Some(crate::pipeline::inputs::CAMERA_GROUPING_POLICY_VERSION),
            ba_policy_version: Some(crate::pipeline::ba_policy::VERSION),
            brush_execution_options: Some(Default::default()),
            creation_intent: None,
            schema_version: 1,
            task_id: id.unwrap_or_else(Uuid::new_v4),
            run_id: None,
            project_id: None,
            project_path: None,
            input_type: if inputs.as_ref().is_some_and(|i|!matches!(i,crate::pipeline::inputs::GenerationInputs::Materials{items} if items.len()==1&&matches!(items[0].source,crate::pipeline::inputs::InputSource::Video{..}))) || input.is_dir() {
                crate::project::ProjectInputType::Images
            } else {
                crate::project::ProjectInputType::Video
            },
            project_deleted: false,
            input_path: input,
            quality,
            source: Some(source.into()),
            configuration_inferred: false,
            task_kind: if source_project_id.is_some() {
                "reshoot"
            } else {
                "generation"
            }
            .into(),
            source_project_id,
            planner_enabled,
            projects_root,
            configuration,
            generation_policy: parameters
                .as_ref()
                .and_then(|p| p.get("generationPolicy"))
                .cloned()
                .map(serde_json::from_value)
                .transpose()?,
            automatically_retried: false,
            gpu_selection: requested_gpu.or_else(|| geometry_admission.map(|route| route.selection)),
            resolved_hardware: None,
            actual_configuration: None,
            status: TaskStatus::Created,
            stage: None,
            substage: None,
            operation: None,
            revision: 1,
            sequence: 0,
            created_at: now,
            updated_at: now,
            elapsed_ms: 0,
            elapsed_offset_ms: 0,
            runtime: None,
            progress: None,
            estimated_progress: None,
            current: None,
            total: None,
            unit: None,
            eta_seconds: None,
            error: None,
            result: None,
            runs: Vec::new(),
            client_request_id: key,
            request_parameters: parameters,
            recent_events: Vec::new(),
        };
        self.records().tasks.insert(task.task_id, task.clone());
        if let Err(e) = self.persist().await {
            self.records().tasks.remove(&task.task_id);
            return Err(e);
        }
        self.notify(task.task_id);
        Ok(task)
    }

    async fn imported_project_result(
        root: &Path,
        metadata: &crate::project::ProjectMetadata,
        checkpoint: &crate::project::PipelineStateFile,
        status: TaskStatus,
    ) -> Result<(TaskStatus, Option<Value>)> {
        use crate::pipeline::publication::{self, CommittedPublicationStatus};
        let path = root.join("work").join(publication::TRANSACTION_FILE_NAME);
        if let Some(transaction) = publication::load_transaction(root, &path).await? {
            return Ok(
                match publication::committed_transaction_status(root, transaction).await? {
                    CommittedPublicationStatus::Available(publication) => {
                        let result = crate::pipeline::runner::pipeline_result_from_publication(
                            root,
                            metadata,
                            checkpoint,
                            &publication,
                        );
                        (TaskStatus::Completed, Some(serde_json::to_value(result)?))
                    }
                    CommittedPublicationStatus::ArtifactUnavailable(_)
                        if status == TaskStatus::Completed =>
                    {
                        (TaskStatus::Interrupted, None)
                    }
                    CommittedPublicationStatus::ArtifactUnavailable(_) => (status, None),
                    CommittedPublicationStatus::None if status == TaskStatus::Completed => {
                        (TaskStatus::Interrupted, None)
                    }
                    CommittedPublicationStatus::None => (status, None),
                },
            );
        }
        // Older projects have no transaction. Preserve their established
        // output shape and adoption warning after the catalog's PLY check.
        if status != TaskStatus::Completed {
            return Ok((status, None));
        }
        let mut result = metadata
            .output
            .as_ref()
            .map(serde_json::to_value)
            .transpose()?;
        if let (Some(inputs), Some(result)) = (&checkpoint.inputs, &mut result) {
            if let Some(warning) = crate::pipeline::inputs::source_adoption_warning(inputs) {
                result["warning"] = Value::String(warning);
            }
        }
        Ok((status, result))
    }

    pub async fn import_projects(&self) -> Result<()> {
        self.initialize().await?;
        let overview = catalog::get_overview().await?;
        self.import_project_summaries(overview.projects).await
    }

    async fn import_project_summaries(&self, projects: Vec<catalog::ProjectSummary>) -> Result<()> {
        // Common case: most (or all) summaries already have a task. Take a
        // consistent snapshot once; recheck the misses under the write gate.
        let known = {
            let _gate = self.gate.lock().await;
            self.records()
                .tasks
                .values()
                .filter_map(|task| task.project_id)
                .collect::<std::collections::HashSet<_>>()
        };
        for summary in projects {
            if summary.task_kind == "steps"
                || summary.adopted_artifact_id.is_some()
                || known.contains(&summary.id)
            {
                continue;
            }
            let _gate = self.gate.lock().await;
            if self
                .records()
                .tasks
                .values()
                .any(|t| t.project_id == Some(summary.id))
            {
                continue;
            }
            let (path, metadata) = match self.registered_project(summary.id).await {
                Ok(v) => v,
                Err(e)
                    if e.io_error()
                        .is_some_and(|io| io.kind() != std::io::ErrorKind::NotFound) =>
                {
                    return Err(e.into())
                }
                Err(_) => continue,
            };
            if independent_model(&metadata) {
                continue;
            }
            let checkpoint: crate::project::PipelineStateFile =
                match read_durable_json_bytes(path.join("state.json")).await {
                    Ok(bytes) => match serde_json::from_slice(&bytes) {
                        Ok(s) => s,
                        Err(_) => continue,
                    },
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e.into()),
                };
            let status = match summary.status {
                ProjectStatus::Completed => TaskStatus::Completed,
                ProjectStatus::Failed => TaskStatus::Failed,
                ProjectStatus::Cancelled => TaskStatus::Cancelled,
                _ => TaskStatus::Interrupted,
            };
            let (status, result) =
                Self::imported_project_result(&path, &metadata, &checkpoint, status).await?;
            let mut registered = BTreeMap::new();
            if let Ok(mut entries) = tokio::fs::read_dir(path.join("logs")).await {
                while let Some(entry) = entries.next_entry().await? {
                    let file = entry.path();
                    if registered.len() >= 32 {
                        break;
                    }
                    if file.extension().is_some_and(|s| s == "log") {
                        if let Ok(mut log) = logs::register(&path.join("logs"), &file, 0) {
                            log.end = std::fs::metadata(&file).ok().map(|m| m.len());
                            registered.insert(log.source.clone(), log);
                        }
                    }
                }
            }
            // A switch can finish while checking the historical model and
            // scanning logs. Revalidate before importing or changing metadata.
            let updates = catalog::lock_project_updates().await;
            let mut metadata = match catalog::read_project_metadata_at(&path, summary.id).await {
                Ok(current)
                    if !independent_model(&current)
                        && current.workspace_task_id == metadata.workspace_task_id =>
                {
                    current
                }
                Ok(_) => continue,
                Err(error)
                    if error
                        .io_error()
                        .is_some_and(|io| io.kind() != std::io::ErrorKind::NotFound) =>
                {
                    return Err(error.into())
                }
                Err(_) => continue,
            };
            let id = metadata.workspace_task_id.unwrap_or_else(Uuid::new_v4);
            if self.records().tasks.get(&id).is_some_and(|task| {
                task.status.active()
                    || task.project_deleted
                    || task.project_id.is_some_and(|id| id != metadata.id)
            }) {
                continue;
            }
            if status == TaskStatus::Interrupted && metadata.status == ProjectStatus::Running {
                metadata.status = ProjectStatus::Interrupted;
                atomic_write_json(&path.join("project.json"), &metadata).await?;
            }
            let run_id = Uuid::new_v4();
            let task = TaskRecord {
                review: None,
                agent_created: None,
                stop_after: None,
                requested_stop: None,
                delegation_revision: None,
                ordinary_image_preparation_version: checkpoint.ordinary_image_preparation_version,
                camera_grouping_policy_version: checkpoint.camera_grouping_policy_version,
                ba_policy_version: checkpoint.ba_policy_version,
                brush_execution_options: checkpoint.brush_training.execution_options,
                creation_intent: checkpoint.creation.as_ref().map(|c| c.intent.clone()),
                schema_version: 1,
                task_id: id,
                run_id: Some(run_id),
                project_id: Some(metadata.id),
                project_path: Some(path.clone()),
                input_type: metadata.input_type,
                project_deleted: false,
                input_path: metadata.source_path.clone(),
                quality: metadata.quality,
                source: metadata.workspace_task_id.map(|_| "gui".into()),
                configuration_inferred: checkpoint.configuration.is_none(),
                task_kind: if metadata.reshoot.is_some() {
                    "reshoot"
                } else {
                    "generation"
                }
                .into(),
                source_project_id: metadata.reshoot.as_ref().map(|r| r.source_project_id),
                planner_enabled: checkpoint.planner_enabled,
                generation_policy: checkpoint.generation_policy,
                automatically_retried: checkpoint.automatically_retried(),
                gpu_selection: checkpoint.gpu_selection.clone(),
                resolved_hardware: checkpoint.resolved_hardware.clone(),
                projects_root: path.parent().unwrap_or(&path).into(),
                configuration: checkpoint
                    .configuration
                    .clone()
                    .unwrap_or_else(|| (*crate::presets::pipeline_optimization_config()).clone()),
                actual_configuration: Some(actual_snapshot(serde_json::to_value(&checkpoint)?)),
                status,
                stage: Some(if status == TaskStatus::Completed {
                    PipelineStage::Completed
                } else {
                    checkpoint.stage
                }),
                substage: None,
                operation: None,
                revision: 1,
                sequence: 0,
                created_at: metadata.created_at,
                updated_at: metadata.completed_at.unwrap_or(metadata.created_at),
                elapsed_ms: metadata.duration_ms.unwrap_or(0),
                elapsed_offset_ms: 0,
                runtime: None,
                progress: None,
                estimated_progress: None,
                current: None,
                total: None,
                unit: None,
                eta_seconds: None,
                error: metadata
                    .failure_message
                    .as_ref()
                    .filter(|_| status != TaskStatus::Completed)
                    .map(|message| TaskError {
                        code: "pipeline_failed".into(),
                        message: message.clone(),
                        failed_stage: None,
                        engine: None,
                        exit_code: None,
                        classification: None,
                        classification_is_heuristic: false,
                        classification_version: None,
                        termination: None,
                        failure_id: None,
                        log_sources: registered.keys().cloned().collect(),
                    }),
                result,
                runs: vec![TaskRun {
                    source: None,
                    agent_created: None,
                    stages: Vec::new(),
                    step_history: Default::default(),
                    training_changes: None,
                    status: None,
                    control_revision: None,
                    operation_id: None,
                    run_id,
                    kind: "legacy".into(),
                    continued_from_status: None,
                    started_at: metadata.started_at.unwrap_or(metadata.created_at),
                    ended_at: metadata.completed_at,
                    logs: registered,
                    last_engine: None,
                    last_exit_code: None,
                    error: None,
                    brush_executions: Vec::new(),
                    current_brush_execution: None,
                    run_observations: None,
                    resolved_hardware: checkpoint.resolved_hardware.clone(),
                }],
                client_request_id: None,
                request_parameters: None,
                recent_events: vec![],
            };
            let task = {
                let mut registry = self.records();
                if let Some(existing) = registry.tasks.get_mut(&id) {
                    existing.project_id = task.project_id;
                    existing.project_path = task.project_path;
                    existing.status = task.status;
                    existing.stage = task.stage;
                    existing.actual_configuration = task.actual_configuration;
                    existing.camera_grouping_policy_version = task.camera_grouping_policy_version;
                    existing.ordinary_image_preparation_version =
                        task.ordinary_image_preparation_version;
                    existing.generation_policy = task.generation_policy;
                    // A continuation retains controlled retries already spent
                    // on this work order, even across process/run boundaries.
                    existing.automatically_retried |= task.automatically_retried;
                    existing.result = task.result;
                    existing.error = task.error;
                    existing.revision += 1;
                    if let Some(run) = existing.runs.last_mut() {
                        for (source, log) in task.runs[0].logs.clone() {
                            run.logs.entry(source).or_insert(log);
                        }
                    }
                    existing.clone()
                } else {
                    registry.tasks.insert(id, task.clone());
                    task
                }
            };
            drop(updates);
            self.persist().await?;
            self.notify(task.task_id);
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) async fn capture_failure(
        &self,
        error: crate::commands::PipelineCommandError,
        paths: &[PathBuf],
    ) -> crate::commands::PipelineCommandError {
        self.capture_failure_with_executions(error, paths, &[], None, Default::default(), None)
            .await
    }

    async fn capture_failure_with_executions(
        &self,
        mut error: crate::commands::PipelineCommandError,
        paths: &[PathBuf],
        executions: &[crate::pipeline::brush_execution::BrushExecutionSnapshot],
        current: Option<usize>,
        evidence: crate::diagnostics::logs::FailureEvidence,
        observations: Option<&crate::pipeline::run_observation::RunObservations>,
    ) -> crate::commands::PipelineCommandError {
        if error.code != "cancelled" {
            let project = error
                .project_id
                .as_ref()
                .and_then(|id| Uuid::parse_str(id).ok());
            error.failure_id = Some(Box::new(
                self.diagnostics
                    .capture_with_execution_log(
                        error.failed_stage,
                        error.engine,
                        error.failure_kind,
                        &error.message,
                        project,
                        paths,
                        executions,
                        current,
                        evidence,
                        error.terminal_save_context.as_deref(),
                        observations,
                    )
                    .await,
            ));
        }
        error
    }

    pub(crate) async fn capture_preparation_failure(
        &self,
        mut error: crate::commands::PipelineCommandError,
        context: &PreparationDiagnosticContext,
        paths: &[PathBuf],
    ) -> crate::commands::PipelineCommandError {
        if error.code != "cancelled" {
            error.failed_stage = None;
            error.engine = Some(crate::pipeline::PipelineEngine::System);
            error.project_id = context.project_id.map(|id| id.to_string().into_boxed_str());
            error.failure_id = Some(Box::new(
                self.diagnostics
                    .capture_preparation(
                        &error.message,
                        context,
                        paths,
                        error.terminal_save_context.as_deref(),
                    )
                    .await,
            ));
            let mut private_paths = paths.to_vec();
            private_paths.extend(context.project_root.iter().cloned());
            let mut message = context.redacted_message(
                error
                    .terminal_save_context
                    .as_ref()
                    .map_or(error.message.as_ref(), |terminal| {
                        terminal.original_message()
                    }),
                &crate::diagnostics::redact::private_values(&private_paths),
            );
            if let Some(terminal) = &error.terminal_save_context {
                message.push('\n');
                message.push_str(terminal.safe_details());
            }
            error.message = message.into_boxed_str();
        }
        error
    }

    async fn preparation_service_error(
        &self,
        error: crate::error::SplatError,
        context: &PreparationDiagnosticContext,
        task_id: Option<Uuid>,
        run_id: Option<Uuid>,
        paths: &[PathBuf],
    ) -> ServiceError {
        // Preserve the typed primary error until classification and diagnostic
        // capture finish. JSON is not turned into a synthetic I/O failure.
        let code = if error.io_error().is_some() {
            "IO_ERROR"
        } else if matches!(&error, crate::error::SplatError::Json(_)) {
            "INVALID_DATA"
        } else {
            "TASK_ERROR"
        };
        let command = self
            .capture_preparation_failure(
                crate::commands::PipelineCommandError::from(error),
                context,
                paths,
            )
            .await;
        let mut safe_command = serde_json::to_value(&command).unwrap_or_else(|_| {
            serde_json::json!({"code":command.code,"message":&command.message,
                "failureId":&command.failure_id})
        });
        if let Some(object) = safe_command.as_object_mut() {
            object.remove("projectPath");
            object.remove("logsDirectory");
        }
        ServiceError {
            code: code.into(),
            reason: None,
            message: command.message.into_string(),
            task_id,
            run_id,
            details: Some(serde_json::json!({
                "pipelineError":safe_command,"preparation":context.safe_details(),
            })),
        }
    }

    async fn registered_project_path(&self, project: Uuid) -> crate::error::Result<PathBuf> {
        #[cfg(test)]
        if let Some(index) = &self.continuation_index_path {
            return catalog::registered_project_path_from(index, project).await;
        }
        catalog::registered_project_path(project).await
    }

    async fn registered_project(
        &self,
        project: Uuid,
    ) -> crate::error::Result<(PathBuf, ProjectMetadata)> {
        #[cfg(test)]
        if let Some(index) = &self.continuation_index_path {
            return catalog::load_registered_project_from(index, project).await;
        }
        catalog::load_registered_project(project).await
    }

    async fn reshoot_source_root(&self, source: Uuid) -> Result<PathBuf> {
        let (root, metadata) = self.registered_project(source).await?;
        if independent_model(&metadata) {
            return Err(ServiceError::new(
                "UNSUPPORTED_INPUT",
                "独立训练版本不能复用原项目相机进行补拍",
            ));
        }
        Ok(root)
    }

    async fn preflight_catalog_continuation(
        &self,
        project: Uuid,
        expected_run: Option<Uuid>,
    ) -> Result<()> {
        let context = PreparationContext::new(Some(project), None);
        let root = context
            .step(
                RetryPreparationOperation::ReadRetryProject,
                "project_index",
                None,
                self.registered_project_path(project),
            )
            .await;
        let root = match root {
            Ok(root) => root,
            Err(crate::error::SplatError::ProjectNotFound) => {
                return Err(ServiceError::new("TASK_NOT_FOUND", "项目任务不存在"));
            }
            Err(error) => {
                return Err(self
                    .preparation_service_error(error, &context.snapshot(), None, expected_run, &[])
                    .await);
            }
        };
        let context = context.with_project_root(root.clone());
        let metadata = context
            .step(
                RetryPreparationOperation::ReadRetryProject,
                "project_metadata",
                None,
                catalog::read_project_metadata_at(&root, project),
            )
            .await;
        let metadata = match metadata {
            Ok(metadata) => metadata,
            Err(error) => {
                return Err(self
                    .preparation_service_error(
                        error,
                        &context.snapshot(),
                        None,
                        expected_run,
                        std::slice::from_ref(&root),
                    )
                    .await);
            }
        };
        ensure_generation_continuation(&metadata)?;
        if let Err(error) = context
            .step(
                RetryPreparationOperation::ReadRetryState,
                "project_state",
                None,
                async {
                    let bytes = read_durable_json_bytes(root.join("state.json")).await?;
                    serde_json::from_slice::<Box<crate::project::PipelineStateFile>>(&bytes)
                        .map_err(crate::error::SplatError::from)
                },
            )
            .await
        {
            return Err(self
                .preparation_service_error(
                    error,
                    &context.snapshot(),
                    metadata.workspace_task_id,
                    expected_run,
                    std::slice::from_ref(&root),
                )
                .await);
        }
        Ok(())
    }

    /// Admission runs on the application's executor even if its caller disappears.
    pub async fn start(
        &self,
        id: Uuid,
        engines: EnginePaths,
        telemetry: Option<TelemetryService>,
    ) -> Result<StartReceipt> {
        self.start_selected(id, None, None, engines, telemetry)
            .await
    }

    pub(crate) async fn start_selected(
        &self,
        id: Uuid,
        expected_run: Option<Uuid>,
        requested_gpu: Option<GpuSelection>,
        engines: EnginePaths,
        telemetry: Option<TelemetryService>,
    ) -> Result<StartReceipt> {
        let service = self.clone();
        tokio::spawn(async move {
            service
                .start_inner(
                    id,
                    engines,
                    telemetry,
                    expected_run.is_some(),
                    expected_run,
                    requested_gpu,
                )
                .await
        })
        .await
        .map_err(|e| ServiceError::new("START_FAILED", e.to_string()))?
    }
    pub async fn retry_failed(
        &self,
        id: Uuid,
        failed_run: Uuid,
        engines: EnginePaths,
        telemetry: Option<TelemetryService>,
    ) -> Result<StartReceipt> {
        // Compatibility name only: failure, cancellation and interruption all
        // continue the saved work order without resetting recipes or allowances.
        self.continue_identified(id, failed_run, engines, telemetry)
            .await
    }

    fn check_start_snapshot(
        &self,
        before: &TaskRecord,
        continuing: bool,
        expected_run: Option<Uuid>,
    ) -> Result<Option<StartReceipt>> {
        let records = self.records();
        let task = records
            .tasks
            .get(&before.task_id)
            .ok_or_else(|| ServiceError::new("TASK_NOT_FOUND", "任务不存在"))?;
        if let Some(expected) = expected_run {
            if task.run_id != Some(expected) {
                return Err(ServiceError::new(
                    "STALE_RUN_ID",
                    "The task execution has changed",
                ));
            }
        }
        if continuing && (task.project_deleted || !task.status.can_continue()) {
            return Err(ServiceError::new(
                "TASK_NOT_RESUMABLE",
                "Only failed, cancelled, or interrupted tasks may be continued",
            ));
        }
        if task.status.active() || (!continuing && task.status != TaskStatus::Created) {
            return Ok(Some(StartReceipt::existing(task)));
        }
        // An execution conflict is not evidence that this stopped task's files
        // are unreadable. Reject it before touching project preparation data.
        if let Some(active) = records.tasks.values().find(|t| t.status.active()) {
            return Err(ServiceError::task_busy(active));
        }
        // Another caller can bind a GPU without starting a run. Never commit
        // an admission against a changed task, even if its run ID is still null.
        if task.revision != before.revision
            || task.run_id != before.run_id
            || task.created_at != before.created_at
            || task.status != before.status
            || task.gpu_selection != before.gpu_selection
            || task.resolved_hardware != before.resolved_hardware
            || task.creation_intent != before.creation_intent
            || task.project_id != before.project_id
            || task.source_project_id != before.source_project_id
            || task.task_kind != before.task_kind
            || task.request_parameters != before.request_parameters
        {
            return Err(ServiceError::new(
                "STALE_RUN_ID",
                "The task execution has changed",
            ));
        }
        Ok(None)
    }

    async fn start_inner(
        &self,
        id: Uuid,
        engines: EnginePaths,
        telemetry: Option<TelemetryService>,
        continuing: bool,
        expected_run: Option<Uuid>,
        requested_gpu: Option<GpuSelection>,
    ) -> Result<StartReceipt> {
        let gate = self.gate.lock().await;
        self.load_locked().await?;
        self.check_gui_submission()?;
        let mut task = self
            .records()
            .tasks
            .get(&id)
            .cloned()
            .ok_or_else(|| ServiceError::new("TASK_NOT_FOUND", "任务不存在"))?;
        // Do not carry a second full work order inline across every await.
        let original_task = Box::new(task.clone());
        if let Some(receipt) =
            self.check_start_snapshot(&original_task, continuing, expected_run)?
        {
            return self
                .existing_start(gate, receipt, &engines, requested_gpu.as_ref())
                .await;
        }
        task.configuration.ensure_executable()?;
        let permit = match &self.permit {
            Some(p) => p.clone(),
            None => self.control.acquire(
                self.actor
                    .as_deref()
                    .or(task.source.as_deref())
                    .unwrap_or("gui"),
                "generate",
                &self.authority,
            )?,
        };
        task.gpu_selection = original_task.saved_gpu();
        let mut first_mcp_choice = self.invocation_access.is_some() && task.project_id.is_none();
        let mut continuation_state: Option<Box<crate::project::PipelineStateFile>> = None;
        // Admission of a saved, unstarted request must observe any adoption
        // since creation. An already-bound reshoot can own a frozen snapshot.
        let source_root = match task.source_project_id.filter(|_| task.project_id.is_none()) {
            Some(source) => Some(self.reshoot_source_root(source).await?),
            None => None,
        };
        if let Some(project_id) = task.project_id.filter(|_| continuing) {
            // The project state is authoritative for all continuations. Read
            // failures must not silently fall back to a stale task/default recipe.
            let root = task.project_path.as_ref().ok_or_else(|| {
                ServiceError::new("INVALID_DATA", "The saved project location is missing")
            })?;
            let preparation = PreparationContext::new(Some(project_id), Some(root.clone()));
            let metadata = preparation
                .step(
                    RetryPreparationOperation::ReadRetryProject,
                    "project_metadata",
                    None,
                    catalog::read_project_metadata_at(root, project_id),
                )
                .await;
            match metadata {
                Ok(metadata) => ensure_generation_continuation(&metadata)?,
                Err(error) => {
                    return Err(self
                        .preparation_service_error(
                            error,
                            &preparation.snapshot(),
                            Some(task.task_id),
                            task.run_id,
                            std::slice::from_ref(&task.input_path),
                        )
                        .await);
                }
            }
            let saved = preparation
                .step(
                    RetryPreparationOperation::ReadRetryState,
                    "project_state",
                    None,
                    async {
                        let bytes = read_durable_json_bytes(root.join("state.json")).await?;
                        Ok(serde_json::from_slice::<
                            Box<crate::project::PipelineStateFile>,
                        >(&bytes)?)
                    },
                )
                .await;
            let saved = match saved {
                Ok(saved) => saved,
                Err(error) => {
                    return Err(self
                        .preparation_service_error(
                            error,
                            &preparation.snapshot(),
                            Some(task.task_id),
                            task.run_id,
                            std::slice::from_ref(&task.input_path),
                        )
                        .await);
                }
            };
            if let Some(configuration) = saved.configuration.as_ref() {
                configuration.ensure_executable()?;
                task.configuration = configuration.clone();
            }
            self.check_review_resume(&task, &saved, &permit).await?;
            if !self.overrides.is_empty() {
                PipelineRunner::checked_stage_changes(&saved, self.overrides)?;
            }
            Box::pin(crate::pipeline::stage_control::verify_resume_selection(
                root,
                &saved,
                &permit.token(),
            ))
            .await?;
            task.quality = saved.preset;
            task.camera_grouping_policy_version = saved.camera_grouping_policy_version;
            task.ordinary_image_preparation_version = saved.ordinary_image_preparation_version;
            sync_saved_ordinary_image_preparation(
                &mut task.request_parameters,
                saved.ordinary_image_preparation_version,
            )?;
            sync_saved_camera_grouping_policy(
                &mut task.request_parameters,
                saved.camera_grouping_policy_version,
            )?;
            task.ba_policy_version = saved.ba_policy_version;
            task.planner_enabled = saved.planner_enabled;
            // A validated first selection can predate its first durable
            // project checkpoint. A bound project remains authoritative.
            task.gpu_selection = saved
                .gpu_selection
                .clone()
                .or_else(|| {
                    saved
                        .resolved_hardware
                        .as_ref()
                        .map(|h| h.selection.clone())
                })
                .or(task.gpu_selection);
            task.resolved_hardware = saved.resolved_hardware.clone();
            // An old unbound MCP task still needs the same first-choice
            // confirmation as a new one. Defer if publication may finish
            // without engines. The runner enforces selection on any rebuild.
            first_mcp_choice = cfg!(windows)
                && self.invocation_access.is_some()
                && task.gpu_selection.is_none()
                && !saved.brush_complete
                && saved.validated_output.is_none()
                && !root
                    .join("work")
                    .join(crate::pipeline::publication::TRANSACTION_FILE_NAME)
                    .try_exists()?;
            task.generation_policy = saved.generation_policy;
            sync_saved_generation_policy(&mut task.request_parameters, saved.generation_policy)?;
            task.automatically_retried |= saved.automatically_retried();
            task.actual_configuration = Some(actual_snapshot(serde_json::to_value(&saved)?));
            continuation_state = Some(saved);
        }
        let needs_admission = !continuing || task.project_id.is_none();
        let needs_geometry = needs_admission
            && task
                .generation_policy
                .is_some_and(|p| p.geometry_assistance_enabled == Some(true));
        let (_gate, geometry_admission) = if needs_geometry
            || requested_gpu.is_some()
            || (first_mcp_choice && task.gpu_selection.is_none())
        {
            let (gate, admission) = self
                .outside_gate(
                    gate,
                    Box::pin(async {
                        // Alpha inspection reads real inputs. Check the entire
                        // collection before inspecting even its first member.
                        let inputs = if needs_geometry {
                            self.authorized_start_inputs(&task)?
                        } else {
                            None
                        };
                        task.gpu_selection = Self::start_gpu(
                            &engines,
                            task.gpu_selection.as_ref(),
                            requested_gpu.as_ref(),
                            first_mcp_choice,
                        )
                        .await?;
                        if !needs_geometry {
                            return Ok(None);
                        }
                        let policy = task.generation_policy.unwrap_or_default();
                        let normals_only = Self::admission_normals_only(
                            &engines,
                            inputs.as_ref(),
                            task.quality,
                            policy,
                            source_root.as_deref(),
                        )
                        .await?;
                        Ok::<_, ServiceError>(
                            crate::pipeline::geometry_supervision::require_admission(
                                task.generation_policy,
                                task.configuration.geometry,
                                &engines,
                                task.gpu_selection.as_ref(),
                                normals_only,
                                &self.run_lock_path,
                                self.admission_token().as_ref(),
                            )
                            .await?,
                        )
                    }),
                )
                .await;
            self.check_gui_submission()?;
            if let Some(receipt) =
                self.check_start_snapshot(&original_task, continuing, expected_run)?
            {
                return self
                    .existing_start(gate, receipt, &engines, requested_gpu.as_ref())
                    .await;
            }
            (gate, admission?)
        } else {
            (gate, None)
        };
        if needs_admission {
            if let Some(route) = geometry_admission.as_ref() {
                task.gpu_selection = Some(route.selection.clone());
            }
            // Recheck after any unlocked device or capability wait. Existing
            // projects still authorize originals only if recovery needs them.
            if let Some(inputs) = self.authorized_start_inputs(&task)? {
                let policy = task.generation_policy.unwrap_or_default();
                crate::pipeline::inputs::validate_for_camera_policy(
                    &engines,
                    &inputs,
                    task.quality,
                    policy,
                    task.camera_grouping_policy_version,
                    task.source_project_id.is_some(),
                )
                .await?;
            }
            if task.source.as_deref() == Some("mcp") {
                if let (Some(source), Some(expected)) = (
                    task.source_project_id,
                    task.request_parameters
                        .as_ref()
                        .and_then(|p| p.pointer("/reshootOptions/sourceIdentity"))
                        .and_then(Value::as_str),
                ) {
                    let current = PipelineRunner::new(engines.clone(), |_| {})
                        .with_invocation_access(self.invocation_access.clone())
                        .inspect_reshoot_source_v2(source)
                        .await
                        .map_err(|e| ServiceError::new("INPUT_CHANGED", e.to_string()))?;
                    if current.source_identity != expected {
                        return Err(ServiceError::new(
                            "INPUT_CHANGED",
                            "Reshoot source changed; inspect and confirm again",
                        ));
                    }
                }
            }
            if let Some(expected) = task
                .request_parameters
                .as_ref()
                .and_then(|value| value.get("videoSourceIdentity"))
                .and_then(Value::as_str)
            {
                if let Some(access) = &self.invocation_access {
                    access.authorize(&task.input_path)?;
                }
                let actual = crate::video::panorama::source_identity(&task.input_path)
                    .map_err(|e| ServiceError::new("INPUT_CHANGED", e.to_string()))?;
                if actual != expected {
                    return Err(ServiceError::new(
                        "INPUT_CHANGED",
                        "素材文件已发生变化，请重新分析后再生成",
                    ));
                }
            }
        }
        if !continuing && task.generation_policy.is_none() {
            task.planner_enabled = true;
            task.configuration = (*crate::presets::pipeline_optimization_config()).clone();
            task.request_parameters = Some(normalize_generation_parameters(
                task.request_parameters.take(),
                false,
            )?);
        }
        let run_id = Uuid::new_v4();
        if let Some(parent) = self.run_lock_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let preview_guard =
            crate::pipeline::geometry_supervision::capability::quiesce_preview().await;
        self.check_gui_submission()?;
        let run_lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&self.run_lock_path)?;
        run_lock.try_lock().map_err(|error| {
            ServiceError::new(
                "TASK_BUSY",
                format!("Generation execution is locked: {error}"),
            )
        })?;
        drop(preview_guard);
        if task.project_id.is_none() {
            let reserved = crate::project::creation::ProjectCreationIntent::reserve(&task, run_id)?;
            if let Some(previous) = &task.creation_intent {
                if previous.request_identity != reserved.request_identity
                    || previous.task_id != task.task_id
                {
                    return Err(ServiceError::new(
                        "INVALID_DATA",
                        "Project creation intent does not match the saved request",
                    ));
                }
            } else {
                task.creation_intent = Some(reserved);
            }
        }
        // Observers must not keep an execution lease alive after terminal persistence.
        let service = Self {
            permit: None,
            ..self.clone()
        };
        let lifecycle = service.clone();
        let ready_service = service.clone();
        // Observe the authoritative saved request on continuation. Statistics
        // must not reopen originals or re-run material inspection.
        let telemetry_inputs = continuation_state
            .as_ref()
            .and_then(|saved| saved.inputs.as_ref())
            .map(|checkpoint| checkpoint.request.clone())
            .or_else(|| {
                task.request_parameters
                    .as_ref()
                    .and_then(|parameters| parameters.get("inputs"))
                    .and_then(|value| serde_json::from_value(value.clone()).ok())
            });
        let effectiveness = if telemetry_inputs.is_some() {
            PlannerEffectivenessTracker::for_collection()
        } else {
            PlannerEffectivenessTracker::default()
        };
        let started_input_type = if let Some(inputs) = telemetry_inputs.as_ref() {
            crate::telemetry::material_input_type(inputs)
        } else if task.input_type == crate::project::ProjectInputType::Images {
            Some(TelemetryInputType::Images)
        } else {
            Some(TelemetryInputType::Video)
        };
        let report_source_duration = telemetry_inputs.as_ref().is_none_or(|inputs| {
            matches!(inputs, crate::pipeline::inputs::GenerationInputs::Materials { items }
                if items.len() == 1 && matches!(items[0].source, crate::pipeline::inputs::InputSource::Video { .. }))
        });
        let session = telemetry.map(|telemetry| {
            Arc::new(PipelineTelemetrySession::new_with_planner_evaluation(
                telemetry,
                task.quality,
                started_input_type,
                if continuing {
                    TelemetryRunKind::Resume
                } else {
                    TelemetryRunKind::New
                },
                task.planner_enabled,
                effectiveness.clone(),
            ))
        });
        let observe = session.clone();
        let reshoot_options = task
            .request_parameters
            .as_ref()
            .and_then(|v| v.get("reshootOptions"))
            .map(|v| serde_json::from_value::<crate::pipeline::reshoot::ReshootOptions>(v.clone()))
            .transpose()
            .map_err(|_| ServiceError::new("INVALID_ARGUMENT", "Invalid saved reshoot options"))?;
        let policy = task.generation_policy.or(task
            .request_parameters
            .as_ref()
            .and_then(|p| p.get("generationPolicy"))
            .cloned()
            .map(serde_json::from_value::<crate::pipeline::generation_policy::GenerationPolicy>)
            .transpose()?);
        let runner = Arc::new(
            PipelineRunner::new_with_planner(engines, task.planner_enabled, move |event| {
                if let Some(s) = &observe {
                    s.observe(&event);
                }
                service.on_event(id, run_id, event);
            })
            .with_effectiveness_tracker(effectiveness)
            .with_stage_control(
                self.stop_after.clone().or_else(|| task.stop_after.clone()),
                permit.handoff(),
            )
            .with_stage_overrides(self.overrides)
            .with_agent_review(
                task.review.is_some(),
                self.review_approval.as_ref().map(|a| a.stage.clone()),
            )
            .with_invocation_access(self.invocation_access.clone())
            .with_camera_grouping_policy_version(task.camera_grouping_policy_version)
            .with_ordinary_image_preparation_version(task.ordinary_image_preparation_version)
            .with_geometry_admission(geometry_admission)
            .with_gpu_selection(task.gpu_selection.clone())
            .with_generation_policy(if !continuing || task.project_id.is_none() {
                policy
            } else {
                None
            })
            .with_video_projection(
                task.request_parameters
                    .as_ref()
                    .and_then(|v| v.get("videoProjection"))
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default(),
            )
            .with_workspace_task_id(Some(id))
            .with_creation_intent(task.creation_intent.clone())
            .with_project_ready_observer(move |metadata| {
                let service = ready_service.clone();
                Box::pin(async move {
                    service
                        .bind_created_project(id, run_id, metadata)
                        .await
                        .map_err(|e| crate::error::SplatError::Process(e.to_string()))
                })
            })
            .with_execution_run_id(Some(run_id))
            .with_inputs(
                task.request_parameters
                    .as_ref()
                    .and_then(|v| v.get("inputs"))
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose()?,
            )
            .with_reshoot_options(reshoot_options)
            .with_image_matching_strategy(
                task.request_parameters
                    .as_ref()
                    .and_then(|v| v.get("imageMatchingStrategy"))
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default(),
            )
            .with_input_boundary(
                (task.source.as_deref() == Some("mcp")).then(|| task.input_path.clone()),
            )
            .with_lifecycle_observer(move |update| lifecycle.on_runner_update(id, run_id, update)),
        );
        self.check_review_admission(&mut task, &permit, run_id)?;
        permit.bind(id, run_id)?;
        let starting = {
            let mut registry = self.records();
            let t = registry.tasks.get_mut(&id).expect("task");
            t.review = task.review.clone();
            t.quality = task.quality;
            t.camera_grouping_policy_version = task.camera_grouping_policy_version;
            t.ordinary_image_preparation_version = task.ordinary_image_preparation_version;
            t.ba_policy_version = task.ba_policy_version;
            t.creation_intent = task.creation_intent.clone();
            t.planner_enabled = task.planner_enabled;
            t.configuration = task.configuration.clone();
            t.request_parameters = task.request_parameters.clone();
            t.generation_policy = policy;
            t.actual_configuration = task.actual_configuration.clone();
            t.gpu_selection = task.gpu_selection.clone();
            if !continuing {
                t.automatically_retried = false;
            } else {
                t.automatically_retried = task.automatically_retried;
            }
            if let Some(previous) = t.runs.last().filter(|r| Some(r.run_id) == t.run_id) {
                let error = t.current_run_error(previous).cloned();
                let previous = t.runs.last_mut().expect("current run");
                previous.status.get_or_insert(t.status);
                if previous.error.is_none() {
                    previous.error = error;
                }
            }
            t.run_id = Some(run_id);
            t.status = TaskStatus::Starting;
            t.elapsed_offset_ms = t.elapsed_ms;
            t.progress = None;
            t.current = None;
            t.total = None;
            t.unit = None;
            t.eta_seconds = None;
            t.runtime = None;
            t.error = None;
            t.stage = None;
            t.substage = None;
            t.operation = None;
            t.estimated_progress = None;
            t.sequence = 0;
            t.recent_events.clear();
            t.revision += 1;
            t.updated_at = Utc::now();
            t.runs.push(TaskRun {
                source: Some(permit.source().to_owned()),
                agent_created: Some(permit.agent()),
                stages: Vec::new(),
                step_history: Default::default(),
                training_changes: None,
                control_revision: Some(permit.revision()),
                operation_id: (permit.source() == "cli").then(|| permit.id()),
                status: None,
                run_id,
                kind: if continuing {
                    "continue"
                } else {
                    &task.task_kind
                }
                .into(),
                continued_from_status: continuing.then_some(task.status),
                started_at: Utc::now(),
                ended_at: None,
                logs: Default::default(),
                last_engine: None,
                last_exit_code: None,
                error: None,
                brush_executions: Vec::new(),
                current_brush_execution: None,
                run_observations: policy.and_then(|p| p.geometry_assistance_enabled).map(|v| {
                    Box::new(crate::pipeline::run_observation::RunObservations {
                        geometry_requested: Some(v),
                        ..Default::default()
                    })
                }),
                resolved_hardware: None,
            });
            t.clone()
        };
        if let Err(e) = self.persist().await {
            self.records().tasks.insert(id, *original_task);
            *self.active.lock().await = None;
            return Err(e);
        }
        *self.active.lock().await = Some(runner.clone());
        *self.run_lock.lock().unwrap_or_else(|p| p.into_inner()) = Some((run_id, run_lock));
        self.notify(id);
        let service = self.clone();
        #[cfg(feature = "e2e")]
        crate::testing::lifecycle::bind_task(&starting)?;
        tokio::spawn(async move {
            let _cleanup = ExecutionCleanup {
                service: service.clone(),
                task: id,
                run: run_id,
                runner: runner.clone(),
            };
            if let Some(s) = &session {
                s.enter_execution(task.status == TaskStatus::Waiting);
            }
            let execute_runner = runner.clone();
            let execution = task.clone();
            #[cfg(test)]
            let test_executor = service.executor.lock().unwrap().clone();
            let execute =
                crate::presets::with_pipeline_config(task.configuration.clone(), async move {
                    #[cfg(feature = "e2e")]
                    crate::testing::lifecycle::run(Some(run_id), "creationIntent", "checkpoint")
                        .await?;
                    #[cfg(test)]
                    if let Some(executor) = test_executor {
                        return executor(execution, execute_runner).await;
                    }
                    if let Some(project) = execution.project_id {
                        Box::pin(execute_runner.resume(project)).await
                    } else if let Some(source) = execution.source_project_id {
                        Box::pin(execute_runner.generate_incremental_reshoot(
                            source,
                            &execution.input_path,
                            if execution.input_path.is_dir() {
                                ReshootInputType::Images
                            } else {
                                ReshootInputType::Video
                            },
                            &execution.projects_root,
                            execution.quality,
                        ))
                        .await
                    } else {
                        Box::pin(execute_runner.generate(
                            &execution.input_path,
                            execution.quality,
                            &execution.projects_root,
                        ))
                        .await
                    }
                });
            #[cfg(feature = "e2e")]
            let execute = crate::testing::lifecycle::with_run(run_id, execute);
            let worker = tokio::spawn(Box::pin(execute));
            let mut worker = worker;
            let cancel = permit.token();
            let joined = tokio::select! {
                result=&mut worker => result,
                _=cancel.cancelled()=>{
                    #[cfg(feature="e2e")]
                    crate::testing::lifecycle::cancel(run_id);
                    runner.cancel();
                    worker.await
                }
            };
            let result = joined.unwrap_or_else(|e| {
                runner.cancel();
                Err(crate::error::SplatError::Process(format!(
                    "任务执行异常：{e}"
                )))
            });
            if let Some(s) = &session {
                s.end_execution();
                let registry = service.records();
                if let Some(run) = registry
                    .tasks
                    .get(&id)
                    .filter(|task| task.run_id == Some(run_id))
                    .and_then(|task| task.runs.last())
                    .filter(|run| run.run_id == run_id)
                {
                    s.observe_run_geometry(run.run_observations.as_deref());
                }
            }
            // A durable review checkpoint can restore Waiting even when the
            // worker returned an error. Only the resolved status is terminal.
            let status = service.finish(id, run_id, runner, &result).await;
            if let Some(s) = session {
                match (status, &result) {
                    (Some(TaskStatus::Completed), Ok(r)) => s.generation_completed(
                        task.waiting_execution_ms().saturating_add(s.elapsed_ms()),
                        r.input_images,
                        report_source_duration
                            .then_some(r.source_duration_seconds)
                            .flatten(),
                    ),
                    (Some(TaskStatus::Failed), Err(e)) => s.generation_failed(e),
                    _ => {}
                }
            }
            drop(permit);
        });
        let mut receipt = StartReceipt::existing(&starting);
        receipt.accepted = true;
        Ok(receipt)
    }
    async fn bind_created_project(
        &self,
        id: Uuid,
        run: Uuid,
        metadata: crate::project::ProjectMetadata,
    ) -> Result<()> {
        let project = metadata.project_path.clone();
        let _gate = self.gate.lock().await;
        {
            let mut records = self.records();
            let task = records
                .tasks
                .get_mut(&id)
                .ok_or_else(|| ServiceError::new("TASK_NOT_FOUND", "Task not found"))?;
            if task.run_id != Some(run) || !task.status.active() {
                return Err(ServiceError::new(
                    "STALE_RUN_ID",
                    "The task execution has changed",
                ));
            }
            if task.project_deleted
                || independent_model(&metadata)
                || metadata.workspace_task_id != Some(id)
                || task.creation_intent.as_ref().is_some_and(|intent| {
                    intent.project_id != metadata.id || intent.project_path != metadata.project_path
                })
            {
                return Err(ServiceError::new(
                    "INVALID_DATA",
                    "Project creation binding mismatch",
                ));
            }
            task.project_id = Some(metadata.id);
            task.project_path = Some(metadata.project_path);
            task.revision += 1;
        }
        self.persist().await?;
        self.bind_activity_journal(id, run, project);
        self.notify(id);
        Ok(())
    }

    fn on_event(&self, id: Uuid, run: Uuid, mut event: PipelineEvent) {
        // A single lock orders record updates, queued events, and emitted snapshots.
        // In particular, an old run cannot enqueue after a new run's notification.
        let mut pending = self.notifications.lock().unwrap_or_else(|p| p.into_inner());
        let (immediate, project) = {
            let mut registry = self.records();
            let Some(t) = registry.tasks.get_mut(&id) else {
                return;
            };
            if t.project_deleted || t.run_id != Some(run) || !t.status.active() {
                return;
            }
            if event.task_id.is_some_and(|owner| owner != id)
                || event.run_id.is_some_and(|owner| owner != run)
                || (event.sequence > 0 && event.sequence <= t.sequence)
            {
                return;
            }
            // The supervisor, after durable result/error capture, owns terminal transitions.
            if matches!(
                event.stage,
                PipelineStage::Completed | PipelineStage::Failed | PipelineStage::Cancelled
            ) {
                return;
            }
            let starting = t.status == TaskStatus::Starting;
            let lifecycle = event.kind == crate::pipeline::EventKind::Stage;
            if event
                .operation
                .as_ref()
                .zip(t.operation.as_ref())
                .is_some_and(|(incoming, current)| {
                    incoming.id < current.id
                        || (incoming.id == current.id && incoming.source_id != current.source_id)
                })
                || (!lifecycle
                    && event
                        .operation
                        .as_ref()
                        .zip(t.operation.as_ref())
                        .is_some_and(|(incoming, current)| incoming.id != current.id))
            {
                return;
            }
            let stage_changed = lifecycle
                && (t.stage != Some(event.stage)
                    || t.substage != event.substage
                    || event.operation.as_ref().map(|op| op.id)
                        != t.operation.as_ref().map(|op| op.id));
            if starting {
                t.status = TaskStatus::Running;
            }
            if stage_changed {
                t.progress = None;
                t.current = None;
                t.total = None;
                t.unit = None;
                t.eta_seconds = None;
                t.runtime = None;
            }
            let parameters = if lifecycle {
                t.step_parameters(&event)
            } else {
                None
            };
            if let Some(execution) = t.runs.last_mut().filter(|r| r.run_id == run) {
                // A standalone 100% endpoint can be a reused checkpoint on
                // resume. Match the telemetry observer's criterion for work.
                // Save only with the normal task checkpoints and terminal write.
                if lifecycle
                    && !event
                        .stage_progress
                        .is_some_and(|progress| progress >= 99.999)
                {
                    if !execution.stages.contains(&event.stage) {
                        execution.stages.push(event.stage);
                    }
                    execution.observe_step(&event, parameters);
                }
                execution.observe_brush(&event, t.actual_configuration.as_ref());
            }
            t.revision += 1;
            t.sequence = t.sequence.max(event.sequence);
            if lifecycle {
                t.stage = Some(event.stage);
                t.substage = event.substage.clone();
                t.operation = event.operation.clone();
            }
            t.updated_at = event.timestamp;
            t.elapsed_ms = t.elapsed_offset_ms.saturating_add(event.elapsed_ms);
            let progress_event = matches!(
                event.kind,
                crate::pipeline::EventKind::Stage | crate::pipeline::EventKind::Progress
            ) && t.stage == Some(event.stage);
            if progress_event {
                let same_measurement = !stage_changed
                    && event.substage == t.substage
                    && event
                        .operation
                        .as_ref()
                        .zip(t.operation.as_ref())
                        .is_some_and(|(incoming, current)| {
                            incoming.id == current.id && incoming.source_id == current.source_id
                        })
                    && event
                        .unit
                        .as_ref()
                        .is_none_or(|unit| t.unit.as_ref() == Some(unit))
                    && event.current.is_none_or(|value| t.current == Some(value))
                    && event.total.is_none_or(|value| t.total == Some(value));
                // Missing fields within the same operation are not a reset.
                // A lifecycle boundary already cleared the previous operation
                // above; an explicit counter-unit change is also a boundary.
                if same_measurement {
                    t.current = event.current.or(t.current);
                    t.total = event.total.or(t.total);
                    t.unit = event.unit.clone().or(t.unit.clone());
                } else {
                    t.current = event.current;
                    t.total = event.total;
                    t.unit = event.unit.clone();
                }
                if let Some(progress) = event
                    .stage_progress
                    .filter(|value| !event.indeterminate && value.is_finite())
                {
                    let percent = progress.clamp(0.0, 100.0);
                    t.progress = Some(percent);
                    if let Some(step) = t
                        .runs
                        .last_mut()
                        .filter(|r| r.run_id == run)
                        .and_then(|r| r.step_history.back_mut())
                        .filter(|s| s.includes_progress(&event))
                    {
                        step.stage_progress = Some(percent);
                    }
                } else if !same_measurement {
                    t.progress = None;
                }
                // Logs, heartbeats and resource samples cannot advance the
                // overall percentage, even if they carry a stale mapped value.
                if event.progress.is_finite()
                    && (stage_changed
                        || (!event.indeterminate
                            && event.stage_progress.is_some_and(f32::is_finite)))
                {
                    t.estimated_progress = Some(
                        t.estimated_progress
                            .unwrap_or(0.0)
                            .max(event.progress.clamp(0.0, 99.9)),
                    );
                }
            }
            if let Some(runtime) = event
                .runtime
                .as_ref()
                .filter(|_| t.stage == Some(event.stage))
            {
                t.runtime = Some(runtime.clone());
                t.eta_seconds = runtime
                    .training
                    .as_ref()
                    .and_then(|training| training.remaining_seconds);
            }
            event.task_id = Some(id);
            event.run_id = Some(run);
            event.revision = t.revision;
            if event.kind != crate::pipeline::EventKind::Runtime
                && event.kind != crate::pipeline::EventKind::Heartbeat
            {
                t.recent_events.push(event.clone());
                if t.recent_events.len() > 500 {
                    t.recent_events.remove(0);
                }
            }
            (
                starting || stage_changed || event.kind == crate::pipeline::EventKind::Capability,
                t.project_path.clone(),
            )
        };
        let journal = self.activity_journal(id, run);
        journal.push(&event);
        if let Some(project) = project {
            self.bind_activity_journal(id, run, project);
        }
        pending.task(id, Some(run)).push(event);
        if immediate {
            // Runner callbacks are synchronous. A lifecycle operation in progress
            // will flush this batch itself after its checkpoint becomes durable.
            if let Ok(_gate) = self.gate.try_lock() {
                if let Some(emit) = self.emitter() {
                    self.emit_pending(&mut pending, id, &emit, false);
                }
            }
        }
    }
    fn on_runner_update(&self, id: Uuid, run: Uuid, update: RunnerUpdate) {
        let mut pending = self.notifications.lock().unwrap_or_else(|p| p.into_inner());
        let immediate = matches!(&update, RunnerUpdate::Project(_));
        {
            let mut registry = self.records();
            let Some(t) = registry.tasks.get_mut(&id) else {
                return;
            };
            if t.project_deleted || t.run_id != Some(run) || !t.status.active() {
                return;
            }
            match update {
                RunnerUpdate::Observation(fact) => {
                    if let Some(current) = t.runs.last_mut().filter(|r| r.run_id == run) {
                        current
                            .run_observations
                            .get_or_insert_with(Default::default)
                            .apply(fact);
                    }
                }
                RunnerUpdate::BrushPreparation => {
                    if let Some(execution) = t.runs.last_mut() {
                        execution.current_brush_execution = None;
                    }
                }
                RunnerUpdate::AutomaticRetry => {
                    t.automatically_retried = true;
                }
                RunnerUpdate::Configuration(configuration) => {
                    t.generation_policy = configuration
                        .get("generation_policy")
                        .filter(|p| !p.is_null())
                        .cloned()
                        .and_then(|v| serde_json::from_value(v).ok());
                    t.observe_configuration(configuration);
                }
                RunnerUpdate::Project(metadata) => {
                    if independent_model(&metadata) {
                        return;
                    }
                    t.project_id = Some(metadata.id);
                    t.project_path = Some(metadata.project_path);
                }
                RunnerUpdate::LogOpened { path, offset } => {
                    if let Some(root) = &t.project_path {
                        if let Ok(log) = logs::register(&root.join("logs"), &path, offset) {
                            let logs = &mut t.runs.last_mut().expect("run").logs;
                            logs::insert_registered(logs, log);
                        }
                    }
                }
                RunnerUpdate::ProcessExited { engine, exit_code } => {
                    if let Some(r) = t.runs.last_mut() {
                        r.last_engine = Some(engine);
                        r.last_exit_code = exit_code;
                        if engine == crate::pipeline::PipelineEngine::Brush {
                            if let Some(execution) = r
                                .brush_executions
                                .iter_mut()
                                .rev()
                                .find(|v| v.ended_at.is_none())
                            {
                                execution.finish(exit_code);
                            }
                        }
                    }
                }
            }
            t.revision += 1;
        }
        pending.task(id, Some(run));
        if immediate {
            if let Ok(_gate) = self.gate.try_lock() {
                if let Some(emit) = self.emitter() {
                    self.emit_pending(&mut pending, id, &emit, false);
                }
            }
        }
    }
    async fn finish(
        &self,
        id: Uuid,
        run: Uuid,
        runner: Arc<PipelineRunner>,
        result: &crate::error::Result<PipelineResult>,
    ) -> Option<TaskStatus> {
        let journal = self
            .activity_journals
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&(id, run));
        if let Some(journal) = journal {
            if let Some(log) = journal.close().await {
                self.register_activity_log(id, run, log);
            }
        }
        let _gate = self.gate.lock().await;
        let context = runner.failure_context();
        let resolved_hardware = runner.resolved_hardware();
        let (executions, current_execution, observations) = {
            let mut registry = self.records();
            let task = registry
                .tasks
                .get_mut(&id)
                .filter(|t| t.run_id == Some(run))?;
            // Cancellation and launch failures do not necessarily emit ProcessExited.
            // Freeze the local evidence before preparing a diagnostic or terminal record.
            task.runs
                .last_mut()
                .map(|v| {
                    for execution in &mut v.brush_executions {
                        execution.finish(None);
                    }
                    (
                        v.brush_executions.clone(),
                        v.current_brush_execution,
                        v.run_observations.clone(),
                    )
                })
                .unwrap_or_default()
        };
        let (input, project_deleted) = self
            .records()
            .tasks
            .get(&id)
            .map(|t| (t.input_path.clone(), t.project_deleted))
            .unwrap_or_default();
        let error = match result {
            Ok(_) | Err(crate::error::SplatError::StageStopped(_)) => None,
            Err(e) => {
                if let Some(project) = context.project_path.as_ref().filter(|_| !project_deleted) {
                    crate::pipeline::mapper_connection::store_terminal_hint(e, project, id, run)
                        .await;
                }
                let error = crate::commands::PipelineCommandError::from_runner(e, &runner);
                let preparation = runner.preparation_diagnostic_context().filter(|context| {
                    error.failed_stage.is_none()
                        && context.safe_details().get("operation").is_some()
                });
                Some(if let Some(preparation) = preparation {
                    self.capture_preparation_failure(error, &preparation, &[input])
                        .await
                } else {
                    let evidence = runner.failure_evidence(e, error.engine);
                    self.capture_failure_with_executions(
                        error,
                        &[input],
                        &executions,
                        current_execution.filter(|_| !e.is_geometry_execution()),
                        evidence,
                        observations.as_deref(),
                    )
                    .await
                })
            }
        };
        let failure_id = error
            .as_ref()
            .and_then(|e| e.failure_id.as_deref())
            .copied();
        let actual = None::<Value>;
        let review_wait = if result.is_err() && !project_deleted {
            let info = self
                .records()
                .tasks
                .get(&id)
                .filter(|t| t.review.is_some())
                .and_then(|t| {
                    context
                        .project_path
                        .clone()
                        .or_else(|| t.project_path.clone())
                });
            if let Some(project) = info {
                review::pending_from_disk(&project).await
            } else {
                None
            }
        } else {
            None
        };
        let task = {
            let mut registry = self.records();
            let t = registry
                .tasks
                .get_mut(&id)
                .filter(|t| t.run_id == Some(run))?;
            t.status = match result {
                Ok(_) => TaskStatus::Completed,
                Err(crate::error::SplatError::StageStopped(_)) => TaskStatus::Waiting,
                Err(crate::error::SplatError::Cancelled) => TaskStatus::Cancelled,
                Err(_) => TaskStatus::Failed,
            };
            // A stop or failure can race either side of the durable wait:
            // before an approval is consumed, or after a new wait is saved.
            // Reopen only the verified checkpoint belonging to this run (or
            // its recorded transition), retaining any previous deadline.
            let stopped_status = t.status;
            let restored = review_wait
                .as_deref()
                .and_then(|saved| review::recover_wait(t, saved, run));
            if let Some((stage, step)) = restored {
                t.status = TaskStatus::Waiting;
                t.stage = Some(stage);
                t.substage = Some(step.to_owned());
                t.stop_after = None;
            } else if let Err(crate::error::SplatError::StageStopped(step)) = result {
                if let Some(review) = &mut t.review {
                    review.wait(
                        review_wait
                            .as_deref()
                            .and_then(crate::pipeline::stage_control::review_waiting),
                        Utc::now(),
                    );
                }
                t.substage = Some(step.clone());
                t.stop_after = None;
            } else {
                t.stage = Some(match t.status {
                    TaskStatus::Completed => PipelineStage::Completed,
                    TaskStatus::Cancelled => PipelineStage::Cancelled,
                    _ => PipelineStage::Failed,
                });
            }
            if let Some(r) = t.runs.last_mut() {
                r.status = Some(stopped_status);
                r.ended_at = Some(Utc::now());
                r.resolved_hardware = resolved_hardware.clone();
                for log in r.logs.values_mut() {
                    log.end = std::fs::metadata(&log.path).ok().map(|m| m.len());
                }
            }
            if !t.project_deleted {
                t.project_id = context.project_id.or(t.project_id);
                t.project_path = context.project_path.or(t.project_path.clone());
            }
            t.resolved_hardware = resolved_hardware;
            if let Some(actual) = actual {
                t.observe_configuration(actual_snapshot(actual));
                if let Some(actual) = &t.actual_configuration {
                    t.generation_policy = actual
                        .get("generation_policy")
                        .filter(|p| !p.is_null())
                        .cloned()
                        .and_then(|v| serde_json::from_value(v).ok());
                    t.automatically_retried = actual
                        .get("automatically_retried")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                }
            }
            t.result = result
                .as_ref()
                .ok()
                .filter(|_| !t.project_deleted)
                .and_then(|r| serde_json::to_value(r).ok());
            if let Some(e) = error {
                t.error = Some(TaskError {
                    code: e.code.into(),
                    message: e.message.into_string(),
                    failed_stage: e.failed_stage,
                    engine: e.engine,
                    exit_code: e.termination.as_ref().and_then(|status| status.exit_code),
                    classification: e.failure_kind.map(str::to_owned),
                    classification_is_heuristic: e.classification_is_heuristic,
                    classification_version: e.classification_version,
                    termination: e.termination.map(|status| *status),
                    failure_id,
                    log_sources: t
                        .runs
                        .last()
                        .map(|r| r.logs.keys().cloned().collect())
                        .unwrap_or_default(),
                });
            }
            if let Some(run) = t.runs.last_mut() {
                run.error = t.error.clone();
            }
            if restored.is_some() {
                t.error = None;
            }
            t.updated_at = Utc::now();
            t.elapsed_ms = runner
                .elapsed_ms()
                .saturating_add(runner.elapsed_offset_ms().max(t.elapsed_offset_ms));
            t.eta_seconds = None;
            if t.status == TaskStatus::Completed {
                t.estimated_progress = Some(100.0);
                t.progress = Some(100.0);
            }
            t.revision += 1;
            t.clone()
        };
        let terminal_persisted = match self.persist().await {
            Ok(()) => true,
            Err(e) => {
                tracing::error!(code=%e.code,"Could not persist task terminal state");
                false
            }
        };
        if terminal_persisted && task.status == TaskStatus::Completed {
            if let Some(project_root) = task.project_path.as_ref() {
                #[cfg(feature = "e2e")]
                crate::testing::lifecycle::at(
                    project_root,
                    None,
                    "taskView",
                    "checkpoint",
                    serde_json::json!({"taskId":id,"runId":run}),
                )
                .await
                .expect("E2E task-view barrier");
                let transaction_path = project_root
                    .join("work")
                    .join(crate::pipeline::publication::TRANSACTION_FILE_NAME);
                match crate::pipeline::publication::committed_publication(
                    project_root,
                    &transaction_path,
                )
                .await
                {
                    Ok(Some(publication)) => {
                        if let Err(error) = Self::finalize_task_publication(
                            &task,
                            publication.transaction.transaction_id,
                        )
                        .await
                        {
                            tracing::warn!(%error, "Could not finalize publication task view");
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(%error, "Could not verify committed publication after task persistence");
                    }
                }
            }
        }
        self.operations.finish_task(&task).await;
        *self.active.lock().await = None;
        let mut lock = self.run_lock.lock().unwrap_or_else(|p| p.into_inner());
        if lock.as_ref().is_some_and(|(id, _)| *id == run) {
            lock.take();
        }
        drop(lock);
        self.notify(task.task_id);
        Some(task.status)
    }
    pub async fn cancel(&self, id: Uuid, run: Uuid) -> Result<TaskRecord> {
        let service = self.clone();
        tokio::spawn(async move {
            let _gate = service.gate.lock().await;
            service.load_locked().await?;
            if let Some(actor) = &service.actor {
                if actor == "gui" {
                    // Users retain the emergency stop in Agent mode.
                    service.control.check_gui_stop(service.authority.revision)?;
                } else {
                    service.control.check(actor, &service.authority)?;
                }
            }
            let old = service
                .records()
                .tasks
                .get(&id)
                .cloned()
                .ok_or_else(|| ServiceError::new("TASK_NOT_FOUND", "任务不存在"))?;
            if old.run_id != Some(run) {
                return Err(ServiceError::new("STALE_RUN_ID", "取消请求不属于当前执行"));
            }
            if !old.status.active() {
                return Ok(old);
            }
            let task = {
                let mut registry = service.records();
                let t = registry.tasks.get_mut(&id).expect("task");
                t.status = TaskStatus::Cancelling;
                t.revision += 1;
                t.updated_at = Utc::now();
                t.clone()
            };
            if let Err(e) = service.persist().await {
                service.records().tasks.insert(id, old);
                return Err(e);
            }
            service.notify(id);
            #[cfg(feature = "e2e")]
            crate::testing::lifecycle::run(Some(run), "cancelling", "entered").await?;
            #[cfg(feature = "e2e")]
            crate::testing::lifecycle::cancel(run);
            if let Some(runner) = service.active.lock().await.as_ref() {
                runner.cancel();
            }
            Ok(task)
        })
        .await
        .map_err(|e| ServiceError::new("CANCEL_FAILED", e.to_string()))?
    }
    pub async fn resume(
        &self,
        project: Uuid,
        engines: EnginePaths,
        telemetry: Option<TelemetryService>,
    ) -> Result<StartReceipt> {
        self.resume_project_selected(project, None, None, engines, telemetry)
            .await
    }

    pub async fn resume_project_identified(
        &self,
        project: Uuid,
        expected_run: Uuid,
        engines: EnginePaths,
        telemetry: Option<TelemetryService>,
    ) -> Result<StartReceipt> {
        self.resume_project_selected(project, Some(expected_run), None, engines, telemetry)
            .await
    }

    pub(crate) async fn resume_project_selected(
        &self,
        project: Uuid,
        expected_run: Option<Uuid>,
        requested_gpu: Option<GpuSelection>,
        engines: EnginePaths,
        telemetry: Option<TelemetryService>,
    ) -> Result<StartReceipt> {
        // Resolve the project once. The run and GPU must belong to that same
        // record, including projects imported from the legacy catalog.
        let tasks = self.all().await?;
        let mut task = tasks
            .iter()
            .find(|t| t.project_id == Some(project))
            .cloned();
        if task.is_none() {
            if let Some(active) = tasks.iter().find(|task| task.status.active()) {
                return Err(ServiceError::task_busy(active));
            }
            self.preflight_catalog_continuation(project, expected_run)
                .await?;
            self.import_projects().await?;
            task = self
                .all()
                .await?
                .into_iter()
                .find(|t| t.project_id == Some(project));
        }
        let task = task.ok_or_else(|| ServiceError::new("TASK_NOT_FOUND", "项目任务不存在"))?;
        let run = expected_run.or(task.run_id).ok_or_else(|| {
            ServiceError::new(
                "INVALID_DATA",
                "The saved task execution identity is missing",
            )
        })?;
        self.start_selected(task.task_id, Some(run), requested_gpu, engines, telemetry)
            .await
    }

    pub async fn resume_identified(
        &self,
        id: Uuid,
        expected_run: Uuid,
        engines: EnginePaths,
        telemetry: Option<TelemetryService>,
    ) -> Result<StartReceipt> {
        self.continue_identified(id, expected_run, engines, telemetry)
            .await
    }

    /// Every stopped task continues from the same persisted work order. A new
    /// run isolates process evidence, not recipe versions or retry allowances.
    pub async fn continue_identified(
        &self,
        id: Uuid,
        expected_run: Uuid,
        engines: EnginePaths,
        telemetry: Option<TelemetryService>,
    ) -> Result<StartReceipt> {
        self.start_selected(id, Some(expected_run), None, engines, telemetry)
            .await
    }

    pub async fn mark_reshoot(&self, id: Uuid, source: Uuid) -> Result<()> {
        let _gate = self.gate.lock().await;
        self.load_locked().await?;
        self.reshoot_source_root(source).await?;
        {
            let mut r = self.records();
            let t = r
                .tasks
                .get_mut(&id)
                .ok_or_else(|| ServiceError::new("TASK_NOT_FOUND", "任务不存在"))?;
            if t.task_kind == "reshoot" && t.source_project_id == Some(source) {
                return Ok(());
            }
            if t.project_deleted || t.project_id.is_some() || t.status != TaskStatus::Created {
                return Err(ServiceError::new(
                    "INVALID_ARGUMENT",
                    "已执行的任务不能更换补拍来源",
                ));
            }
            t.task_kind = "reshoot".into();
            t.source_project_id = Some(source);
        }
        self.persist().await
    }
    pub async fn wait(&self, id: Uuid) -> Result<TaskRecord> {
        loop {
            let task = self.get(id).await?;
            if !task.status.active() {
                return Ok(task);
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
    pub async fn reconcile_projects(
        &self,
        projects: &[crate::project::catalog::ProjectSummary],
    ) -> Result<()> {
        let _gate = self.gate.lock().await;
        self.load_locked().await?;
        let mut changes = Vec::new();
        // Build a lookup only for projects needing repair. Preserve registry
        // order if a legacy project has more than one historical binding.
        let interrupted = projects.iter().filter(|project| {
            project.status == ProjectStatus::Interrupted
                && project.task_kind != "steps"
                && project.adopted_artifact_id.is_none()
        });
        let mut candidates: BTreeMap<_, Vec<Uuid>> = interrupted
            .clone()
            .map(|project| (project.id, Vec::new()))
            .collect();
        if candidates.is_empty() {
            return Ok(());
        }
        for task in self.records().tasks.values() {
            if let Some(ids) = task.project_id.and_then(|id| candidates.get_mut(&id)) {
                ids.push(task.task_id);
            }
        }
        for project in interrupted {
            let Some(ids) = candidates.get(&project.id) else {
                continue;
            };
            let candidate = {
                let registry = self.records();
                ids.iter().copied().find(|id| {
                    registry.tasks.get(id).is_some_and(|task| {
                        task.project_id == Some(project.id)
                            && task.project_path.as_ref() == Some(&project.project_path)
                            && project.workspace_task_id.is_none_or(|owner| owner == *id)
                            && task.status == TaskStatus::Completed
                            && !task.project_deleted
                    })
                })
            };
            let Some(id) = candidate else { continue };
            // The overview is a snapshot taken before acquiring the task
            // gate. An intervening adoption invalidates its warning.
            let _updates = catalog::lock_project_updates().await;
            let Ok(metadata) =
                catalog::read_project_metadata_at(&project.project_path, project.id).await
            else {
                continue;
            };
            if independent_model(&metadata)
                || metadata.workspace_task_id.is_some_and(|owner| owner != id)
            {
                continue;
            }
            let mut registry = self.records();
            let Some(task) = registry.tasks.get_mut(&id) else {
                continue;
            };
            task.status = TaskStatus::Interrupted;
            task.result = None;
            task.revision += 1;
            task.updated_at = Utc::now();
            task.error = Some(artifact_unavailable(task, project.failure_message.clone()));
            changes.push(id);
        }
        if !changes.is_empty() {
            self.persist().await?;
            for id in changes {
                self.notify(id);
            }
        }
        Ok(())
    }
    pub async fn mark_project_deleted(&self, project: Uuid) -> Result<()> {
        let _gate = self.gate.lock().await;
        self.load_locked().await?;
        // Every historical binding must stop pointing at the deleted path.
        // Preserve each execution's status, attribution, errors and timings.
        let mut changes = Vec::new();
        {
            let mut registry = self.records();
            for task in registry
                .tasks
                .values_mut()
                .filter(|task| task.project_id == Some(project) && !task.project_deleted)
            {
                task.project_deleted = true;
                task.project_path = None;
                task.result = None;
                task.revision += 1;
                task.updated_at = Utc::now();
                changes.push(task.task_id);
            }
        }
        if !changes.is_empty() {
            self.persist().await?;
            for id in changes {
                self.notify(id);
            }
        }
        Ok(())
    }
    pub fn spawn_checkpoint_writer(&self) -> tauri::async_runtime::JoinHandle<()> {
        let service = self.clone();
        // Tauri's synchronous setup hook runs on the UI thread, outside a
        // current Tokio runtime. Spawn on the application-owned runtime.
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                let _gate = service.gate.lock().await;
                if service.records().tasks.values().any(|t| t.status.active()) {
                    let _ = service.persist().await;
                }
            }
        })
    }
}

fn artifact_unavailable(task: &TaskRecord, message: Option<String>) -> TaskError {
    TaskError {
        code: "ARTIFACT_UNAVAILABLE".into(),
        message: message
            .unwrap_or_else(|| "项目产物当前不可访问，可以使用现有恢复入口检查并修复".into()),
        failed_stage: None,
        engine: None,
        exit_code: None,
        classification: None,
        classification_is_heuristic: false,
        classification_version: None,
        termination: None,
        failure_id: None,
        log_sources: task
            .runs
            .last()
            .map(|run| run.logs.keys().cloned().collect())
            .unwrap_or_default(),
    }
}

pub fn authorize_input(path: &Path, roots: &[PathBuf]) -> Result<PathBuf> {
    let path = std::fs::canonicalize(path)
        .map_err(|_| ServiceError::new("INVALID_PATH", "输入不存在或不可访问"))?;
    if !roots
        .iter()
        .filter_map(|r| {
            std::fs::canonicalize(r)
                .ok()
                .filter(|resolved| resolved == r)
        })
        .any(|r| path.starts_with(r))
    {
        return Err(ServiceError::path_not_authorized());
    }
    Ok(path)
}

fn actual_snapshot(state: Value) -> Value {
    let frames = state.get("frames");
    let retried = state.get("generationPolicy").is_some_and(Value::is_object)
        && (state
            .pointer("/brushTraining/oomRetryStarted")
            .and_then(Value::as_bool)
            == Some(true)
            || [
                "/reshoot/recipe/reconstructionFallbacks",
                "/reshoot/recipe/trainingFallbacks",
            ]
            .iter()
            .any(|p| {
                state
                    .pointer(p)
                    .and_then(Value::as_u64)
                    .is_some_and(|n| n > 0)
            }));
    let mut result = serde_json::json!({"quality":state.get("preset"),"planner_enabled":state.get("plannerEnabled"),"resolution_policy_version":state.get("resolutionPolicyVersion"),"resolution_plan":state.get("resolutionPlan"),"brush_training":state.get("brushTraining"),"frame_plan":{"sampling_fps":frames.and_then(|f|f.get("samplingFps")),"estimated_frames":frames.and_then(|f|f.get("estimatedFrames")),"extracted_frames":frames.and_then(|f|f.get("extractedFrames")),"mask_count":frames.and_then(|f|f.get("maskCount"))}});
    result["generation_policy"] = state
        .get("generationPolicy")
        .cloned()
        .unwrap_or(Value::Null);
    result["automatically_retried"] = Value::Bool(retried);
    result["reshoot_recipe"] = state
        .pointer("/reshoot/recipe")
        .cloned()
        .unwrap_or(Value::Null);
    extend_actual_summary(&mut result, &state);
    result
}

fn extend_actual_summary(result: &mut Value, state: &Value) {
    result["inputs"] = state.get("inputs").cloned().unwrap_or(Value::Null);
    if let Some(inputs) = result.get_mut("inputs").and_then(Value::as_object_mut) {
        // Recovery instructions and temporary patch audit records are local
        // implementation details, not bounded GUI/MCP status summaries.
        inputs.remove("recoverySources");
        inputs.remove("temporaryPngFocalRecords");
        inputs.remove("temporaryPngFocalPendingRecords");
    }
    if let Some(sources) = result
        .pointer_mut("/inputs/sources")
        .and_then(Value::as_array_mut)
    {
        for source in sources {
            source["bridgeFrameCount"] =
                serde_json::json!(source["bridgeFrames"].as_array().map(Vec::len));
            if let Some(source) = source.as_object_mut() {
                source.remove("originals");
                source.remove("panoramaRecords");
                source.remove("bridgeFrames");
            }
            if let Some(frames) = source.get_mut("frames").and_then(Value::as_object_mut) {
                frames.remove("selectedFrames");
                frames.remove("candidateFrames");
            }
        }
    }
    let panorama = state.get("panorama").is_some_and(Value::is_object);
    result["input_projection"] =
        if let Some(sources) = state.pointer("/inputs/sources").and_then(Value::as_array) {
            let adopted = sources
                .iter()
                .filter(|s| s["adopted"].as_u64().unwrap_or(0) > 0)
                .collect::<Vec<_>>();
            let projections = adopted
                .iter()
                .filter_map(|s| s["projection"].as_str())
                .collect::<std::collections::BTreeSet<_>>();
            if !adopted.is_empty()
                && projections.len() == 1
                && projections
                    .iter()
                    .all(|p| matches!(*p, "perspective" | "equirectangular"))
            {
                serde_json::json!(projections.first())
            } else {
                Value::Null
            }
        } else if panorama {
            Value::String("equirectangular".into())
        } else {
            state
                .get("videoProjection")
                .filter(|v| matches!(v.as_str(), Some("perspective" | "equirectangular")))
                .cloned()
                .unwrap_or(Value::Null)
        };
    result["image_matching_strategy"] =
        if state.get("inputType").and_then(Value::as_str) == Some("video") {
            Value::String("sequential".into())
        } else {
            state
                .get("imageMatchingStrategy")
                .cloned()
                .unwrap_or_else(|| Value::String("exhaustive".into()))
        };
    result["gps"] = serde_json::json!({"status":state.pointer("/gps/status"),"reference_valid":state.pointer("/gps/referenceValid")});
    result["backfill"] = serde_json::json!({"status":state.pointer("/bridgeBackfill/status"),"initial_frames":state.pointer("/frames/initialExtractedFrames"),"actual_frames":state.pointer("/frames/extractedFrames"),"total_frame_budget":state.pointer("/frames/rescueMaxFrames")});
}

struct ExecutionCleanup {
    service: TaskService,
    task: Uuid,
    run: Uuid,
    runner: Arc<PipelineRunner>,
}
impl Drop for ExecutionCleanup {
    fn drop(&mut self) {
        self.runner.cancel();
        let service = self.service.clone();
        let runner = self.runner.clone();
        let task = self.task;
        let run = self.run;
        // Destructors can also run outside an entered Tokio runtime.
        tauri::async_runtime::spawn(async move {
            if service
                .get(task)
                .await
                .is_ok_and(|t| t.run_id == Some(run) && t.status.active())
            {
                service
                    .finish(
                        task,
                        run,
                        runner,
                        &Err(crate::error::SplatError::Process(
                            "执行监督器异常结束".into(),
                        )),
                    )
                    .await;
            }
        });
    }
}

pub(crate) fn checkpoint_snapshot(state: &crate::project::PipelineStateFile) -> Value {
    let mut result = serde_json::json!({"quality":state.preset,"planner_enabled":state.planner_enabled,"resolution_policy_version":state.resolution_policy_version,"resolution_plan":state.resolution_plan,"brush_training":state.brush_training,"reshoot_recipe":state.reshoot.as_ref().and_then(|r|r.recipe.as_ref()),"frame_plan":{"sampling_fps":state.frames.as_ref().map(|f|f.sampling_fps),"estimated_frames":state.frames.as_ref().map(|f|f.estimated_frames),"extracted_frames":state.frames.as_ref().and_then(|f|f.extracted_frames),"mask_count":state.frames.as_ref().and_then(|f|f.mask_count)}});
    // Configuration updates replace the task policy, including legacy absence.
    result["generation_policy"] = serde_json::json!(state.generation_policy);
    if let Ok(value) = serde_json::to_value(state) {
        extend_actual_summary(&mut result, &value);
    }
    result
}
