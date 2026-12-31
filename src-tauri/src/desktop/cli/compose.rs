//! Each standalone step owns one permit, receipt and immutable result. Manual
//! desktop training publishes under that same permit. Remote callers still
//! leave a candidate for review.
use super::{
    invalid, projects, steps, work, Authority, Cli, Commands, Permit, PolicyArgs, ProjectArgs,
};
use crate::{
    engines::EnginePaths,
    pipeline::access::InvocationAccess,
    presets::Quality,
    tasks::{Result, ServiceError, TaskService},
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tauri::Manager;
use uuid::Uuid;

mod admission;
pub(super) mod paths;
mod publication;
mod request;
#[cfg(test)]
mod tests;

pub(crate) use publication::publish_gui_training;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct EngineProject {
    input: PathBuf,
    #[serde(default)]
    additional_inputs: Vec<PathBuf>,
    #[serde(default)]
    frame_removal_fps: Vec<Option<f64>>,
    name: String,
    sfm: Sfm,
    trainer: Trainer,
    sfm_args: Option<String>,
    trainer_args: Option<String>,
    colmap_tuning: Option<ColmapTuning>,
    brush_tuning: Option<BrushTuning>,
    gpu: Option<String>,
    quality: Quality,
    sampling_quality: Option<Quality>,
    sfm_quality: Option<Quality>,
    matching: Option<steps::Matching>,
    #[serde(default)]
    accept_small_image_warning: bool,
    project_id: Option<Uuid>,
    from_artifact: Option<Uuid>,
    #[serde(default, deserialize_with = "model_at_open")]
    expected_artifact_id: Option<Option<Uuid>>,
    frame_sampling_fps: Option<f64>,
    projects_root: Option<PathBuf>,
}

// Desktop controls use typed, stage-local limits, never free-form stock engine flags.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ColmapTuning {
    max_features: Option<u32>,
    max_image_size: Option<u32>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct BrushTuning {
    pub(super) steps: Option<std::num::NonZeroU32>,
    pub(super) max_resolution: Option<u32>,
}

impl BrushTuning {
    pub(super) fn validate(self) -> Result<()> {
        if let Some(n) = self.steps {
            steps::checked_steps(n.get()).map_err(invalid)?;
        }
        if self
            .max_resolution
            .is_some_and(|n| !(1..=16_384).contains(&n))
        {
            return Err(invalid("Brush 训练分辨率须在 1 至 16384 之间"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
enum Sfm {
    Colmap,
    #[serde(rename = "flashsfm")]
    Flash,
    VggtMu,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Trainer {
    Brush,
    Instantgs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Extract,
    Sfm,
    Train,
}

fn manual_gui(permit: &Permit) -> bool {
    permit.source() == "gui" && !permit.agent()
}

// Omitted by legacy callers and new projects. An explicit JSON null pins
// the unversioned state just as strongly as a UUID pins an adopted model.
fn model_at_open<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Option<Uuid>>, D::Error> {
    Option::<Uuid>::deserialize(d).map(Some)
}

fn check_expected_model(expected: Option<Option<Uuid>>, current: Option<Uuid>) -> Result<()> {
    if expected.is_some_and(|value| value != current) {
        return Err(ServiceError::new(
            "STALE_REVISION",
            "项目模型已变更，请刷新后重试",
        ));
    }
    Ok(())
}

fn artifact_id(result: &Value) -> Result<Uuid> {
    result["artifactId"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .filter(|id| !id.is_nil())
        .ok_or_else(|| ServiceError::new("ARTIFACT_INVALID", "本步骤未返回有效的登记产物"))
}

#[derive(Clone)]
struct Caller {
    auth: Authority,
    access: Option<InvocationAccess>,
}

impl Caller {
    fn source(&self) -> &'static str {
        if self.access.is_some() {
            "mcp"
        } else {
            "gui"
        }
    }

    fn check(&self, service: &TaskService, permit: &Permit) -> Result<()> {
        if permit.token().is_cancelled() || permit.handoff().is_cancelled() {
            return Err(permit.admission_cancelled());
        }
        service.control.check(self.source(), &self.auth)?;
        Ok(())
    }
}

// Read-only custom-material preview. Does not reserve a slot or allocate a
// project. Admission repeats every check; the UI result grants no authority.
#[tauri::command]
pub(crate) async fn inspect_engine_materials(
    app: tauri::AppHandle,
    input: PathBuf,
    additional_inputs: Vec<PathBuf>,
    quality: Quality,
    frame_removal_fps: Vec<Option<f64>>,
) -> Result<Value> {
    let media = paths::Source::inspect_all(&input, &additional_inputs, None).await?;
    let paths: Vec<_> = std::iter::once(input.clone())
        .chain(additional_inputs.iter().cloned())
        .collect();
    let result = steps::materials::Batch::inspect(
        &paths,
        &crate::commands::paths_for_app(&app),
        &crate::process::ProcessManager::new(),
        quality,
        Default::default(),
        &frame_removal_fps,
    )
    .await?;
    if paths::Source::inspect_all(&input, &additional_inputs, None).await? != media {
        return Err(ServiceError::new("INPUT_CHANGED", "素材在检查期间发生变化"));
    }
    Ok(result.summary())
}

#[tauri::command]
pub(crate) async fn start_engine_project(
    app: tauri::AppHandle,
    service: tauri::State<'_, TaskService>,
    request: EngineProject,
    control_revision: u64,
) -> crate::tasks::Result<serde_json::Value> {
    let caller = Caller {
        auth: Authority::manual(Some(control_revision)),
        access: None,
    };
    Box::pin(start(app, service.inner().clone(), request, caller)).await
}

pub(crate) async fn start_mcp(
    app: tauri::AppHandle,
    service: TaskService,
    request: Value,
    auth: Authority,
    roots: Vec<PathBuf>,
) -> Result<Value> {
    let request = EngineProject::mcp(request)?;
    let caller = Caller {
        auth,
        access: Some(InvocationAccess::restricted(roots)),
    };
    Box::pin(start(app, service, request, caller)).await
}

struct Chain {
    service: TaskService,
    caller: Caller,
    request: EngineProject,
    project: paths::Project,
    media: paths::Source,
}

async fn start(
    app: tauri::AppHandle,
    service: TaskService,
    mut request: EngineProject,
    mut caller: Caller,
) -> Result<Value> {
    // Pin even an initially unversioned local MCP invocation across every await.
    let source = caller.source();
    caller.auth.revision = Some(service.control.check(source, &caller.auth)?);
    request.validate()?;
    service.control.require_available(None)?;
    request.restore_sources(&service).await?;
    let media = paths::Source::inspect_all(
        &request.input,
        &request.additional_inputs,
        caller.access.as_ref(),
    )
    .await?;
    let first = request.first_stage(&service, media.video).await?;
    let permit = service
        .control
        .acquire(source, first.kind(), &caller.auth)?;
    let engines = crate::commands::paths_for_app(&app);
    let project = {
        let imports = app.state::<crate::imports::ImportController>();
        let _guard = crate::mcp::generation_admission(Some(imports.inner())).await?;
        caller.check(&service, &permit)?;
        Box::pin(request.prepare(&service, &caller, &permit, &engines, first, media.video)).await?
    };
    let chain = Chain {
        service,
        caller,
        request,
        project,
        media,
    };
    // Own the operation before writing its first receipt. Losing the window
    // or connection during the journal write must not strand a running row.
    let (ready, receipt) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let admission = chain.admit(&permit, first).await;
        let accepted = admission.is_ok();
        let _ = ready.send(admission);
        if !accepted {
            return;
        }
        if let Err(error) = chain.run(app, engines, permit, first).await {
            tracing::warn!(code = %error.code, project_id = %chain.project.id, "Engine project stopped");
        }
    });
    receipt
        .await
        .map_err(|_| ServiceError::new("START_FAILED", "分步项目准入中断"))?
}

impl Chain {
    async fn admit(&self, permit: &Permit, first: Stage) -> Result<Value> {
        self.record(permit, first, self.request.from_artifact)
            .await?;
        let prepared = async {
            self.caller.check(&self.service, permit)?;
            self.project.reserve(&self.service).await?;
            self.caller.check(&self.service, permit)
        }
        .await;
        if let Err(error) = prepared {
            return self
                .service
                .operations
                .finish(permit.id(), Err(error))
                .await;
        }
        Ok(json!({"projectId":self.project.id,"operationId":permit.id()}))
    }

    async fn record(&self, permit: &Permit, stage: Stage, upstream: Option<Uuid>) -> Result<()> {
        let operations = &self.service.operations;
        let source = self.caller.source();
        let engine = self.request.engine(stage);
        if manual_gui(permit) {
            // Keep the exact retry target even if the engine never produces
            // a result, including a train-only continuation's first receipt.
            operations
                .start_project_from(
                    permit,
                    source,
                    stage.kind(),
                    self.project.id,
                    engine,
                    upstream,
                )
                .await
        } else {
            operations
                .start_project(permit, source, stage.kind(), self.project.id, engine)
                .await
        }
    }

    async fn run(
        &self,
        app: tauri::AppHandle,
        engines: EnginePaths,
        mut permit: Permit,
        mut stage: Stage,
    ) -> Result<()> {
        let mut upstream = self.request.from_artifact;
        loop {
            let cli = self.request.command(
                stage,
                self.project.id,
                self.project.output(stage),
                self.media.video,
                upstream,
            );
            let outcome = self
                .execute(app.clone(), engines.clone(), permit.clone(), cli)
                .await;
            let Some((next, lease, artifact)) = self.advance(permit, stage, outcome).await? else {
                return Ok(());
            };
            stage = next;
            permit = lease;
            upstream = Some(artifact);
        }
    }

    async fn execute(
        &self,
        app: tauri::AppHandle,
        engines: EnginePaths,
        permit: Permit,
        cli: Cli,
    ) -> Result<Value> {
        let caller = self.caller.clone();
        let service = self
            .service
            .as_actor(caller.source(), caller.auth.clone())
            .with_permit(permit.clone());
        let project = self.project.clone();
        let input = self.request.input.clone();
        let additional = self.request.additional_inputs.clone();
        let expected = self.request.expected_artifact_id;
        let media = self.media.clone();
        // Isolate engine failures (including panics) so the owner always
        // closes the operation before giving up its execution slot.
        tokio::spawn(async move {
            let imports = app.state::<crate::imports::ImportController>();
            let guard = crate::mcp::generation_admission(Some(imports.inner())).await?;
            caller.check(&service, &permit)?;
            if paths::Source::inspect_all(&input, &additional, caller.access.as_ref()).await?
                != media
            {
                return Err(ServiceError::new("INPUT_CHANGED", "素材在准入后发生变化"));
            }
            project.verify(&input, expected).await?;
            if projects::bind(&service, &cli, Some(&permit)).await? != Some(project.id) {
                return Err(projects::mismatch());
            }
            caller.check(&service, &permit)?;
            drop(guard);
            let publish = manual_gui(&permit) && matches!(&cli.command, Commands::Train(_));
            let result = Box::pin(work::execute(
                &app,
                &service,
                &permit,
                engines,
                cli,
                Some(project.id),
            ))
            .await?;
            if publish {
                caller.check(&service, &permit)?;
                project.verify(&input, expected).await?;
                publication::publish_expected(&app, &service, &permit, project.id, expected, result)
                    .await
            } else {
                Ok(result)
            }
        })
        .await
        .unwrap_or_else(|error| Err(ServiceError::new("EXECUTION_FAILED", error.to_string())))
    }

    async fn advance(
        &self,
        permit: Permit,
        stage: Stage,
        outcome: Result<Value>,
    ) -> Result<Option<(Stage, Permit, Uuid)>> {
        let outcome = outcome.and_then(|mut value| {
            artifact_id(&value)?;
            if value["engine"].is_null() {
                value["engine"] = json!(self.request.engine(stage));
            }
            Ok(value)
        });
        let receipt = self.service.operations.finish(permit.id(), outcome).await?;
        let Some(next) = stage.next() else {
            return Ok(None);
        };
        let artifact = artifact_id(&receipt["result"])?;
        // Read the cancellation flags *after* relinquishing the slot. A stop
        // accepted during the final journal write must also stop the chain.
        let cancelled = permit.token();
        let handed_off = permit.handoff();
        drop(permit);
        if cancelled.is_cancelled() || handed_off.is_cancelled() {
            return Ok(None);
        }
        let lease =
            self.service
                .control
                .acquire(self.caller.source(), next.kind(), &self.caller.auth)?;
        self.caller.check(&self.service, &lease)?;
        self.record(&lease, next, Some(artifact)).await?;
        Ok(Some((next, lease, artifact)))
    }
}
