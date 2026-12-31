//! A narrow MCP boundary for the desktop's step-by-step composer. The desktop
//! owns the project, execution permits, engine arguments and candidate files.
use super::*;
use crate::{
    desktop::Authority,
    project::{ImageMatchingStrategy, ProjectMetadata},
};

#[cfg(test)]
#[path = "component_project_tests.rs"]
mod tests;

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProjectRequest {
    input: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    additional_inputs: Vec<String>,
    name: String,
    sfm: String,
    trainer: String,
    quality: Quality,
    #[serde(skip_serializing_if = "Option::is_none")]
    sfm_args: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    trainer_args: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    gpu: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    matching: Option<ImageMatchingStrategy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    accept_small_image_warning: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    frame_sampling_fps: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Lookup {
    OperationId(Uuid),
    ProjectId(Uuid),
}

pub(super) async fn list(tools: &McpTools, args: Value) -> Result<Value> {
    if args != json!({}) {
        return Err(ServiceError::new(
            "INVALID_ARGUMENT",
            "组件列表只读。请用户在桌面客户端确认安装、更新、修复或移除组件。",
        ));
    }
    crate::components::public_catalog(&tools.engines).await
}

fn desktop_confirmation(mut error: ServiceError) -> ServiceError {
    if matches!(
        error.code.as_str(),
        "COMPONENT_MISSING"
            | "COMPONENT_INVALID"
            | "COMPONENT_UNAVAILABLE"
            | "COMPONENT_UPDATE_REQUIRED"
    ) {
        error
            .message
            .push_str("。请用户在桌面客户端检查所需组件并确认更改。");
        if let Some(details) = error
            .details
            .get_or_insert_with(|| json!({}))
            .as_object_mut()
        {
            details.insert("requires_desktop_confirmation".into(), json!(true));
        }
    }
    error
}

fn validate_request(tools: &McpTools, args: Value) -> Result<Value> {
    let request: ProjectRequest = parse(args)?;
    let input = Path::new(&request.input);
    if !input.is_absolute()
        || request.additional_inputs.len() >= 4096
        || request
            .additional_inputs
            .iter()
            .any(|v| !Path::new(v).is_absolute())
        || crate::project::steps::validate_name(&request.name).is_err()
        || !matches!(request.sfm.as_str(), "colmap" | "flashsfm" | "vggt-mu")
        || !matches!(request.trainer.as_str(), "brush" | "instantgs")
        || (request.sfm == "colmap" && request.sfm_args.is_some())
        || (request.trainer == "brush" && request.trainer_args.is_some())
        || request
            .frame_sampling_fps
            .is_some_and(|fps| !fps.is_finite() || fps < 0.1)
    {
        return Err(ServiceError::new("INVALID_ARGUMENT", "分步项目参数无效"));
    }
    if request.sfm == "colmap" && request.trainer == "brush" {
        return Err(ServiceError::new(
            "INVALID_ARGUMENT",
            "分步组合至少需要一个可选引擎。默认组合请用普通生成流程。",
        ));
    }
    for source in std::iter::once(input).chain(request.additional_inputs.iter().map(Path::new)) {
        let path = generation::authorize_new_input(tools, source)?;
        if !path.is_dir()
            && (crate::video::insv::is_insv(&path)
                || !crate::video::is_video_file(&path)
                    && (request.additional_inputs.is_empty()
                        || !crate::video::is_image_file(&path)))
        {
            return Err(crate::pipeline::input_admission::unsupported_input().into());
        }
    }
    // Keep the original path for the composer's own redirect checks. Engine
    // option strings go through its shared parameter allowlist, never a shell.
    value(request)
}

pub(super) async fn start(tools: &McpTools, args: Value, auth: Authority) -> Result<Value> {
    tools.tasks.control.require_available(None)?;
    let caller = tools.clone();
    let request = tokio::task::spawn_blocking(move || validate_request(&caller, args))
        .await
        .map_err(|_| ServiceError::new("START_FAILED", "素材授权检查失败"))??;
    tools.tasks.control.check("mcp", &auth)?;
    let app = tools
        .app
        .clone()
        .ok_or_else(|| ServiceError::new("CLIENT_NOT_READY", "请先打开桌面客户端"))?;
    let receipt = crate::desktop::cli::compose::start_mcp(
        app,
        tools.tasks.clone(),
        request,
        auth,
        tools.settings.input_roots.clone(),
    )
    .await
    .map_err(desktop_confirmation)?;
    // The first operation may just extract frames. Each subsequent step
    // receives its own operation ID under the same project.
    Ok(
        json!({"accepted":true,"operationId":receipt["operationId"],"projectId":receipt["projectId"]}),
    )
}

fn unavailable() -> ServiceError {
    ServiceError::new("OPERATION_NOT_FOUND", "找不到可访问的组件项目执行记录")
}

fn id(value: &Value) -> Option<Uuid> {
    Uuid::parse_str(value.as_str()?)
        .ok()
        .filter(|id| !id.is_nil())
}

fn component_step(row: &Value) -> bool {
    row["source"] == "mcp"
        && row["taskId"].is_null()
        && row["runId"].is_null()
        && matches!(row["kind"].as_str(), Some("extract" | "sfm" | "training"))
        && id(&row["operationId"]).is_some()
        && id(&row["projectId"]).is_some()
}

fn project_steps(mut views: Vec<Value>, lookup: Lookup) -> Result<(Uuid, Vec<Value>)> {
    views.retain(component_step);
    let project = match lookup {
        Lookup::OperationId(operation) => views
            .iter()
            .find(|row| id(&row["operationId"]) == Some(operation))
            .and_then(|row| id(&row["projectId"]))
            .ok_or_else(unavailable)?,
        Lookup::ProjectId(project) => project,
    };
    views.retain(|row| id(&row["projectId"]) == Some(project));
    if views.is_empty() {
        return Err(unavailable());
    }
    Ok((project, views))
}

fn public_step(row: &Value) -> Value {
    // Never return a raw receipt, command line, user summary, project path,
    // delivery path or private artifact snapshot to a polling client.
    let error = row["error"].as_str().map(|message| {
        crate::diagnostics::redact::sanitize(message, &[])
            .chars()
            .take(1024)
            .collect::<String>()
    });
    let engine = row["engine"]
        .as_str()
        .or_else(|| row["summary"].as_str())
        .filter(|name| {
            matches!(
                *name,
                "colmap" | "flashsfm" | "vggt-mu" | "brush" | "instantgs" | "ffmpeg"
            )
        });
    // The desktop view already projects the selected engine's public options.
    // Never fall back to raw arguments if the view lacks resolved parameters.
    let parameters = row["engineParameters"].as_object().filter(|fields| {
        engine.is_some()
            && fields
                .values()
                .all(|value| value.is_boolean() || value.is_u64())
    });
    let completed = row["status"] == "completed";
    json!({
        "operationId":row["operationId"],"kind":row["kind"],"engine":engine,"status":row["status"],
        "engineParameters":parameters,
        "progress":row["progress"],"current":row["current"],"total":row["total"],
        "startedAt":row["startedAt"],"endedAt":row["endedAt"],"error":error,
        "artifactId":id(&row["artifactId"]).filter(|_| completed),"revision":row["revision"],
        "frameCount":row["frameCount"],"samplingFps":row["samplingFps"],
        "fileSize":row["fileSize"],"splatCount":row["splatCount"]
    })
}

fn public_status(project: Uuid, snapshot: &Value, adopted: Option<Uuid>) -> Value {
    // Control can insert a transient, project-less slot or switch to another
    // task between the registry read and snapshot. Never expose that slot.
    let mut operations: Vec<_> = snapshot["operations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| component_step(row) && id(&row["projectId"]) == Some(project))
        .map(public_step)
        .collect();
    // Operations::views is newest first. Present the steps in execution order.
    operations.reverse();
    let active = id(&snapshot["active"]).filter(|active| {
        snapshot["activeRunId"].is_null()
            && operations
                .iter()
                .any(|row| id(&row["operationId"]) == Some(*active))
    });
    let result = operations
        .iter()
        .rev()
        .find(|row| row["kind"] == "training")
        .filter(|row| row["status"] == "completed")
        .and_then(|row| {
            let artifact = id(&row["artifactId"])?;
            Some(json!({
                "operationId":row["operationId"],"artifactId":artifact,"revision":row["revision"],
                "fileSize":row["fileSize"],"splatCount":row["splatCount"],
                "isCurrentModel":adopted == Some(artifact)
            }))
        });
    json!({"projectId":project,"active":active,"operations":operations,"result":result})
}

fn authorized_status(
    tools: &McpTools,
    project: Uuid,
    views: Vec<Value>,
    metadata: &ProjectMetadata,
) -> Result<Value> {
    if metadata.id != project || !metadata.is_steps_project() || !metadata.source_path.is_absolute()
    {
        return Err(unavailable());
    }
    // A saved receipt or a previously authorized listener grants no access.
    // Only read recorded metadata. Never reopen a model or run a new probe.
    authorize_input(&metadata.source_path, &tools.settings.input_roots)?;
    if let Some(steps) = &metadata.steps {
        for source in &steps.additional_inputs {
            authorize_input(source, &tools.settings.input_roots)?;
        }
    }
    let snapshot = tools.tasks.control.snapshot(views);
    Ok(public_status(
        project,
        &snapshot,
        metadata.adopted_artifact_id(),
    ))
}

pub(super) async fn status(tools: &McpTools, args: Value) -> Result<Value> {
    let lookup = parse(args)?;
    let (project, views) = project_steps(tools.tasks.operations.views().await, lookup)?;
    let (_, metadata) = crate::project::catalog::load_registered_project(project)
        .await
        .map_err(|_| unavailable())?;
    authorized_status(tools, project, views, &metadata)
}
