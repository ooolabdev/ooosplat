//! Reuse the verified training set of a completed pipeline project. Step
//! projects already carry an upstream artifact and go through compose.
use super::{compose, invalid, steps, work, Authority, Permit, ProjectArgs};
use crate::{
    pipeline::retrain,
    presets::Quality,
    tasks::{Result, ServiceError, TaskService},
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use tauri::Manager;
use uuid::Uuid;

mod command;
pub(super) use command::{describe, Args};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RetrainRequest {
    project_id: Uuid,
    expected_artifact_id: Option<Uuid>,
    trainer: String,
    trainer_args: Option<String>,
    brush_tuning: Option<compose::BrushTuning>,
    quality: Quality,
    gpu: Option<String>,
}

impl RetrainRequest {
    fn validate(&self) -> Result<()> {
        match self.trainer.as_str() {
            "brush" if self.trainer_args.is_none() => {
                if let Some(tuning) = self.brush_tuning {
                    tuning.validate()?;
                }
            }
            "instantgs" if self.brush_tuning.is_none() => (),
            _ => return Err(invalid("不支持的训练器或训练参数")),
        }
        if self.gpu.as_ref().is_some_and(|gpu| gpu.trim().is_empty()) {
            return Err(invalid("请选择有效的显卡"));
        }
        Ok(())
    }

    async fn root(&self) -> Result<PathBuf> {
        let (root, metadata) =
            crate::project::catalog::load_registered_project(self.project_id).await?;
        if metadata.is_steps_project()
            || metadata.adopted_artifact_id() != self.expected_artifact_id
        {
            return Err(ServiceError::new(
                "STALE_REVISION",
                "项目模型已变更，请刷新后重试",
            ));
        }
        Ok(root)
    }
}

#[tauri::command]
pub(crate) async fn start_project_retraining(
    app: tauri::AppHandle,
    service: tauri::State<'_, TaskService>,
    request: RetrainRequest,
    control_revision: u64,
) -> crate::tasks::Result<serde_json::Value> {
    request.validate()?;
    let service = service.inner().clone();
    let auth = Authority::manual(Some(control_revision));
    let permit = service.control.acquire("gui", "training", &auth)?;
    let project_id = request.project_id;
    {
        let imports = app.state::<crate::imports::ImportController>();
        let _guard = crate::mcp::generation_admission(Some(imports.inner())).await?;
        request.root().await?;
        let instantgs = retrain::available(project_id)
            .await?
            .ok_or_else(|| ServiceError::new("ARTIFACT_UNAVAILABLE", "找不到可复用的训练数据"))?;
        if !instantgs && request.trainer == "instantgs" {
            return Err(invalid("此训练集不支持 InstantGS"));
        }
        service.control.check("gui", &auth)?;
        check(&permit)?;
    }
    let (accepted, receipt) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let id = permit.id();
        if let Err(error) = service
            .operations
            .start_project_from(
                &permit,
                "gui",
                "training",
                project_id,
                &request.trainer,
                None,
            )
            .await
        {
            let _ = accepted.send(Err(error));
            return;
        }
        let _ = accepted.send(Ok(json!({"projectId":project_id, "operationId":id})));
        let worker = service.clone();
        let lease = permit.clone();
        let outcome =
            tokio::spawn(async move { Box::pin(run(&app, &worker, &lease, request)).await })
                .await
                .unwrap_or_else(|_| Err(ServiceError::new("TRAINING_FAILED", "训练进程中断")));
        if let Err(error) = service.operations.finish(id, outcome).await {
            tracing::warn!(code = %error.code, %project_id, "Retraining stopped");
        }
    });
    receipt
        .await
        .map_err(|_| ServiceError::new("START_FAILED", "训练启动中断"))?
}

fn check(permit: &Permit) -> Result<()> {
    if permit.token().is_cancelled() || permit.handoff().is_cancelled() {
        return Err(permit.admission_cancelled());
    }
    Ok(())
}

async fn run(
    app: &tauri::AppHandle,
    service: &TaskService,
    permit: &Permit,
    request: RetrainRequest,
) -> Result<Value> {
    check(permit)?;
    let project_id = request.project_id;
    let source = retrain::source(project_id, permit.token()).await?;
    check(permit)?;
    let instant = request.trainer == "instantgs";
    if instant && !source.instantgs {
        return Err(invalid("此训练集不支持 InstantGS"));
    }
    let root = request.root().await?;
    let args = steps::TrainArgs {
        project: ProjectArgs {
            project_id: Some(project_id),
            new_project: None,
        },
        engine: instant.then(|| "instantgs".into()),
        engine_args: request.trainer_args.clone(),
        input: source.dataset.clone(),
        output: root.join(format!("training-{}", permit.id().simple())),
        quality: (!instant).then_some(request.quality),
        steps: request.brush_tuning.and_then(|v| v.steps),
        max_splats: None,
        max_resolution: request.brush_tuning.and_then(|v| v.max_resolution),
        gpu: request.gpu.clone(),
    };
    let value = Box::pin(work::train_original(app, service, permit, args, &source)).await?;
    request.root().await?;
    check(permit)?;
    compose::publish_gui_training(app, service, permit, project_id, value).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retrain_accepts_a_registered_project_not_files_or_pipeline_overrides() {
        let base = json!({"projectId":Uuid::new_v4(),"trainer":"brush","quality":"balanced"});
        serde_json::from_value::<RetrainRequest>(base.clone())
            .unwrap()
            .validate()
            .unwrap();
        for field in [
            "input",
            "output",
            "sfm",
            "fromArtifact",
            "projectPath",
            "agentSession",
        ] {
            let mut request = base.clone();
            request[field] = json!("unexpected");
            assert!(
                serde_json::from_value::<RetrainRequest>(request).is_err(),
                "{field}"
            );
        }
        for (field, value) in [
            ("trainer", "external"),
            ("trainerArgs", "--steps 10"),
            ("gpu", " "),
        ] {
            let mut request = base.clone();
            request[field] = json!(value);
            let request: RetrainRequest = serde_json::from_value(request).unwrap();
            assert!(request.validate().is_err(), "{field}");
        }
    }
}
