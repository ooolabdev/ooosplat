use super::*;
#[path = "review_tests.rs"]
mod review;

use rmcp::{
    transport::{
        streamable_http_client::StreamableHttpClientTransportConfig, StreamableHttpClientTransport,
    },
    ServiceExt,
};

/// HTTP may construct several layers of futures per poll. A new slow path must
/// not embed its entire pipeline state in every MCP request on the worker stack.
#[test]
fn mcp_http_dispatch_has_a_bounded_inline_state() {
    let root = tempfile::tempdir().unwrap();
    let tools = McpTools {
        app: None,
        tasks: TaskService::at(root.path().join("registry")),
        engines: EnginePaths::from_root(root.path().join("engines")),
        settings: McpSettings::default(),
        telemetry: None,
    };
    let name = "inspect_reshoot_input";
    let outer = std::mem::size_of_val(&tools.dispatch(name, json!({})));
    let control = std::mem::size_of_val(&tools.controlled(name, json!({})));
    let pipeline = std::mem::size_of_val(&tools.dispatch_inner(name, json!({})));
    eprintln!("MCP inline state in bytes: outer={outer}, control={control}, pipeline={pipeline}");
    assert!(outer < 16 * 1024, "MCP dispatch grew to {outer} bytes");
}

/// Validate the JSON Schema vocabulary used by the advertised output
/// contracts against real structuredContent. Select the successful branch for
/// a successful call: a failed *task* is still a successful status response,
/// and must not escape validation through the generic tool-error branch.
pub(super) fn check_schema(
    schema: &Value,
    value: &Value,
    path: &str,
) -> std::result::Result<(), String> {
    let fail = |reason: &str| Err(format!("{path}: {reason}; value={value}"));
    if let Some(types) = schema.get("type") {
        let matches = |kind: &Value| match kind.as_str() {
            Some("null") => value.is_null(),
            Some("boolean") => value.is_boolean(),
            Some("string") => value.is_string(),
            Some("number") => value.is_number(),
            Some("integer") => {
                value.as_i64().is_some()
                    || value.as_u64().is_some()
                    || value.as_f64().is_some_and(|n| n.fract() == 0.0)
            }
            Some("object") => value.is_object(),
            Some("array") => value.is_array(),
            _ => false,
        };
        if !types
            .as_array()
            .map_or_else(|| matches(types), |types| types.iter().any(matches))
        {
            return fail(&format!("expected type {types}"));
        }
    }
    if schema
        .get("const")
        .is_some_and(|expected| expected != value)
        || schema["enum"]
            .as_array()
            .is_some_and(|choices| !choices.contains(value))
    {
        return fail("not an allowed value");
    }
    if let Some(branches) = schema["allOf"].as_array() {
        for branch in branches {
            check_schema(branch, value, path)?;
        }
    }
    if let Some(condition) = schema.get("if") {
        let branch = if check_schema(condition, value, path).is_ok() {
            "then"
        } else {
            "else"
        };
        if let Some(rule) = schema.get(branch) {
            check_schema(rule, value, path)?;
        }
    }
    if schema
        .get("not")
        .is_some_and(|rule| check_schema(rule, value, path).is_ok())
    {
        return fail("forbidden combination");
    }
    for (keyword, exactly_one) in [("anyOf", false), ("oneOf", true)] {
        if let Some(branches) = schema[keyword].as_array() {
            let valid = branches
                .iter()
                .filter(|branch| check_schema(branch, value, path).is_ok())
                .count();
            if valid == 0 || (exactly_one && valid != 1) {
                return fail(keyword);
            }
        }
    }
    if let Some(map) = value.as_object() {
        for key in schema["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !map.contains_key(key) {
                return fail(&format!("missing {key}"));
            }
        }
        for (key, child) in map {
            if let Some(property) = schema["properties"].get(key) {
                check_schema(property, child, &format!("{path}.{key}"))?;
            } else if schema["additionalProperties"] == false {
                return fail(&format!("unexpected {key}"));
            }
        }
    }
    if let Some(items) = value.as_array() {
        if schema["maxItems"]
            .as_u64()
            .is_some_and(|n| items.len() as u64 > n)
            || schema["minItems"]
                .as_u64()
                .is_some_and(|n| (items.len() as u64) < n)
        {
            return fail("array length");
        }
        if let Some(item_schema) = schema.get("items") {
            for (index, item) in items.iter().enumerate() {
                check_schema(item_schema, item, &format!("{path}[{index}]"))?;
            }
        }
    }
    if let Some(number) = value.as_f64() {
        if schema["minimum"].as_f64().is_some_and(|n| number < n)
            || schema["maximum"].as_f64().is_some_and(|n| number > n)
        {
            return fail("numeric range");
        }
    }
    if let Some(value) = value.as_str() {
        if (schema["format"] == "uuid" && Uuid::parse_str(value).is_err())
            || (schema["format"] == "date-time"
                && chrono::DateTime::parse_from_rfc3339(value).is_err())
        {
            return fail("string format");
        }
    }
    Ok(())
}

pub(super) fn assert_tool_schema(tools: &[Tool], name: &str, value: &Value, error: bool) {
    let definition = tools.iter().find(|tool| tool.name == name).unwrap();
    let schema = definition.output_schema.as_ref().unwrap();
    check_schema(&schema["anyOf"][usize::from(error)], value, name)
        .unwrap_or_else(|error| panic!("{error}"));
}

#[cfg(windows)]
#[tokio::test]
async fn app_status_requires_a_gpu_but_does_not_pick_one_or_probe_when_busy() {
    use crate::engines::gpu_selection::inventory_for_status;
    use std::future::ready;

    let idle = || ready(Ok((None::<u8>, true)));
    let busy = || ready(Ok((Some(7), false)));
    assert_eq!(
        status_with_gpu(busy, async { panic!("busy or missing engine") })
            .await
            .unwrap(),
        (Some(7), false)
    );
    let failure = crate::error::SplatError::Process("probe failed".into());
    assert_eq!(
        status_with_gpu(idle, ready(Err(failure))).await.unwrap(),
        (None, false)
    );

    let root = tempfile::tempdir().unwrap();
    let engines = EnginePaths {
        root: root.path().into(),
        brush: root.path().join("brush"),
        colmap: root.path().join("colmap"),
        ffmpeg: root.path().join("ffmpeg"),
        ffprobe: root.path().join("ffprobe"),
    };
    let mut inventory = inventory_for_status(&engines).await.unwrap();
    assert_eq!(
        status_with_gpu(idle, ready(Ok(inventory.clone())))
            .await
            .unwrap(),
        (None, true)
    );
    for started in [Some(9), None] {
        // A task or an import started during the probe.
        let probing = std::cell::Cell::new(false);
        let snapshot = || async {
            Ok(if probing.get() {
                (started, false)
            } else {
                (None, true)
            })
        };
        let result = status_with_gpu(snapshot, async {
            probing.set(true);
            Ok(inventory.clone())
        })
        .await
        .unwrap();
        assert_eq!(result, (started, false));
    }
    let mut second = inventory.devices[0].clone();
    second.local_device_id = "second".into();
    inventory.devices.push(second);
    assert_eq!(
        status_with_gpu(idle, ready(Ok(inventory.clone())))
            .await
            .unwrap(),
        (None, true)
    );
    assert!(inventory.first_selection(&Default::default()).is_none());
    inventory.devices.clear();
    assert_eq!(
        status_with_gpu(idle, ready(Ok(inventory))).await.unwrap(),
        (None, false)
    );
}

#[test]
fn app_status_cpu_only_accepts_nullable_mac_and_cuda_fixtures() {
    use crate::engines::{EngineKind, EngineStatus};
    let definition = definitions();
    let engine = |kind, cpu_only| {
        public_engine_status(EngineStatus {
            kind,
            path: "PRIVATE_ENGINE_PATH".into(),
            exists: true,
            can_start: true,
            version: None,
            cpu_only,
            acceleration: None,
            colmap_cli_family: None,
            geometry_model: None,
            detail: "fixture".into(),
        })
    };
    let mut status = json!({"app_version":"0.9.0","engines":[engine(EngineKind::Ffmpeg,None),engine(EngineKind::Ffprobe,None),engine(EngineKind::Colmap,Some(true)),engine(EngineKind::Brush,None)],"capabilities":generation_capabilities(),"running_task":null,"can_start_task":true,"recommended_poll_seconds":20});
    assert_tool_schema(&definition, "get_app_status", &status, false);
    assert_eq!(status["engines"][2]["cpu_only"], true);
    assert!(status["engines"][0]["cpu_only"].is_null());
    status["engines"][2] = engine(EngineKind::Colmap, Some(false));
    assert_tool_schema(&definition, "get_app_status", &status, false);
    assert_eq!(status["engines"][2]["cpu_only"], false);
    // Negative control: the old boolean-only contract must reject the exact
    // nullable response, and a non-boolean CPU observation is still invalid.
    let mut old = schema::output("get_app_status");
    old["anyOf"][0]["properties"]["engines"]["items"]["properties"]["cpu_only"]["type"] =
        json!("boolean");
    assert!(check_schema(&old["anyOf"][0], &status, "old get_app_status").is_err());
    status["engines"][0]["cpu_only"] = json!("unknown");
    assert!(check_schema(
        &schema::output("get_app_status")["anyOf"][0],
        &status,
        "get_app_status"
    )
    .is_err());
    assert!(!status.to_string().contains("PRIVATE_ENGINE_PATH"));
}

#[test]
fn preparation_service_error_redacts_nested_details_without_losing_safe_context() {
    let mut error = ServiceError::new("IO_ERROR", r"Cannot read C:\private\project\state.json");
    let failure_id = Uuid::new_v4();
    let preparation_id = Uuid::new_v4();
    error.details = Some(json!({
        "pipelineError": { "code":"pipeline_failed", "engine":"system", "failedStage":null,
            "message":r"read_retry_state failed for C:\private\project\state.json (os error 5)",
            "failureId":failure_id, "classificationVersion":1, "classificationIsHeuristic":false,
            "projectPath":r"C:\private\project", "logsDirectory":r"C:\private\project\logs",
            "extra":[r"/private/source/input.mov", {"detail":"https://private.invalid/path"}] },
        "preparation": { "preparationId":preparation_id, "operation":"read_retry_state", "pathRole":"project_state",
            "ioSubstep":"read_file", "osError":5, "errorKind":"PermissionDenied", "projectRoot":"/private/root" },
    }));
    let sanitized = sanitize_service_error(error);
    let encoded = serde_json::to_string(&sanitized).unwrap();
    assert!(!encoded.contains("private"));
    let details = sanitized.details.unwrap();
    assert_eq!(
        details["pipelineError"]["failureId"],
        failure_id.to_string()
    );
    assert_eq!(details["pipelineError"]["engine"], "system");
    assert!(details["pipelineError"]["failedStage"].is_null());
    assert_eq!(
        details["preparation"]["preparationId"],
        preparation_id.to_string()
    );
    assert_eq!(details["preparation"]["operation"], "read_retry_state");
    assert_eq!(details["preparation"]["pathRole"], "project_state");
    assert_eq!(details["preparation"]["osError"], 5);
    assert_eq!(details["preparation"]["ioSubstep"], "read_file");
    assert!(details["pipelineError"].get("projectPath").is_none());
    assert!(details["pipelineError"].get("logsDirectory").is_none());
    assert!(details["preparation"].get("projectRoot").is_none());
    assert!(details["pipelineError"]["message"]
        .as_str()
        .unwrap()
        .contains("os error 5"));
}

#[test]
fn preparation_redaction_keeps_confirmation_identities_and_source_ids_unchanged() {
    let preflight = Uuid::new_v4();
    let identity = "a8b7c6d5e4f30123456789";
    let source_id = r"C:\authorized\capture\photo.jpg";
    let mut error = ServiceError::new("CONFIRMATION_REQUIRED", "Collect the missing answers");
    error.details = Some(
        json!({"preflight_id":preflight, "input_source_identity":identity,
        "questions":[{"sourceId":source_id,"key":"camera_relation",
            "title":r"Confirm C:\private\capture\photo.jpg", "nested":{"detail":"Read /private/file.png"},
            "options":[{"value":"same","label":"Same settings"}]}]}),
    );
    let details = sanitize_service_error(error).details.unwrap();
    assert_eq!(details["preflight_id"], preflight.to_string());
    assert_eq!(details["input_source_identity"], identity);
    assert_eq!(details["questions"][0]["sourceId"], source_id);
    assert_eq!(details["questions"][0]["key"], "camera_relation");
    assert_eq!(details["questions"][0]["options"][0]["value"], "same");
    assert!(!details["questions"][0]["title"]
        .as_str()
        .unwrap()
        .contains("private"));
    assert!(!details["questions"][0]["nested"]["detail"]
        .as_str()
        .unwrap()
        .contains("private"));
}

#[test]
fn disabled_colmap_is_not_advertised_as_a_generation_capability() {
    let capabilities = generation_capabilities();
    assert!(!capabilities.contains(&"colmap_direct_training"));
    assert!(capabilities.contains(&"task_resume"));
    let encoded = serde_json::to_value(ServiceError::from(
        crate::error::SplatError::InputAdmission(
            crate::error::InputAdmissionReason::ColmapDisabled,
        ),
    ))
    .unwrap();
    assert_eq!(encoded["code"], "UNSUPPORTED_INPUT");
    assert_eq!(encoded["reason"], "colmap_disabled");
    assert!(encoded.get("task_id").unwrap().is_null());
}

#[test]
fn public_generation_schema_and_descriptions_match_the_import_capability() {
    for name in ["inspect_generation_input", "create_generation_task"] {
        let tool = definitions()
            .into_iter()
            .find(|tool| tool.name == name)
            .unwrap();
        let value = serde_json::to_value(tool).unwrap();
        let branches = value
            .pointer("/inputSchema/properties/inputs/oneOf")
            .and_then(Value::as_array)
            .unwrap();
        assert_eq!(branches.len(), 1);
        assert_eq!(
            branches[0].pointer("/properties/mode/const").unwrap(),
            "materials"
        );
        assert!(value["description"]
            .as_str()
            .unwrap()
            .contains("Importing COLMAP files or folders is temporarily unavailable."));
    }
    // Public discovery changes do not remove the saved-data/request parser.
    let old = serde_json::from_value::<crate::pipeline::inputs::GenerationInputs>(json!({
        "mode":"colmap","input":{"model":"saved-model","images":"saved-images"}}));
    assert!(old.is_ok());
}

#[tokio::test]
async fn continuation_defers_original_reads_and_uses_the_current_callers_scope() {
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("original.mov");
    std::fs::write(&input, b"fixture").unwrap();
    let registry = root.path().join("registry");
    let tasks = TaskService::at(registry.clone());
    let task = tasks
        .create(
            None,
            input.clone(),
            Quality::Fast,
            root.path().join("projects"),
            true,
            "gui",
            None,
            None,
        )
        .await
        .unwrap();
    *tasks.executor.lock().unwrap() = Some(Arc::new(|_, _| {
        Box::pin(async {
            Err(crate::error::SplatError::Process(
                "controlled failure".into(),
            ))
        })
    }));
    tasks
        .start(
            task.task_id,
            crate::pipeline::runner::default_engine_paths(None),
            None,
        )
        .await
        .unwrap();
    let stopped = tasks.wait(task.task_id).await.unwrap();
    let request = crate::pipeline::inputs::GenerationInputs::Materials { items: vec![] };
    let manager = crate::project::ProjectManager::for_diagnostics(root.path().join("projects"));
    let (paths, _) = manager
        .create_collection(Quality::Fast, request)
        .await
        .unwrap();
    let mut state = manager.read_state(&paths.state).await.unwrap();
    state.generation_policy = Some(Default::default());
    manager.write_state(&paths.state, &state).await.unwrap();
    // Simulate the already-bound project of a stopped GUI task. MCP must use
    // this caller's scope, not infer a grant from who originally created it.
    let mut saved: Value =
        serde_json::from_slice(&std::fs::read(registry.join("tasks.json")).unwrap()).unwrap();
    saved["tasks"][task.task_id.to_string()]["project_id"] = json!(paths.id);
    saved["tasks"][task.task_id.to_string()]["project_path"] = json!(paths.project);
    crate::project::manager::atomic_write_json(&registry.join("tasks.json"), &saved)
        .await
        .unwrap();
    std::fs::remove_file(&input).unwrap();
    let reloaded = TaskService::at(registry);
    let old_path = input.clone();
    *reloaded.executor.lock().unwrap() = Some(Arc::new(move |_, runner| {
        let old_path = old_path.clone();
        Box::pin(async move {
            // A real external read is checked, even though acceptance itself
            // can proceed without originals (e.g. publication-only recovery).
            let error = runner
                .prepare_frames(
                    &old_path,
                    Quality::Fast,
                    Path::new("unused"),
                    Path::new("unused"),
                    Path::new("unused"),
                    None,
                    true,
                    None,
                    None,
                    false,
                    None,
                )
                .await
                .err()
                .expect("the original is missing and cannot be read");
            assert!(error.to_string().contains("INVALID_PATH"));
            Err(crate::error::SplatError::Cancelled)
        })
    }));
    let mut tools = McpTools {
        app: None,
        tasks: reloaded.clone(),
        engines: crate::engines::EnginePaths::from_root(root.path().join("missing-engines")),
        settings: McpSettings {
            input_roots: vec![],
            ..Default::default()
        },
        telemetry: None,
    };
    // A missing original is not a grant. Even a publication-only resume
    // requires current authorization of the original parent.
    let denied = tools
        .dispatch(
            "resume_task",
            json!({"task_id":task.task_id,"expected_run_id":stopped.run_id}),
        )
        .await
        .unwrap_err();
    assert_eq!(denied.code, "PATH_NOT_AUTHORIZED");
    assert_eq!(
        reloaded.get(task.task_id).await.unwrap().run_id,
        stopped.run_id
    );
    tools.settings.input_roots = vec![root.path().canonicalize().unwrap()];
    let accepted = tools
        .dispatch(
            "resume_task",
            json!({"task_id":task.task_id,"expected_run_id":stopped.run_id}),
        )
        .await
        .unwrap();
    assert_eq!(accepted["accepted"], true);
    assert_eq!(
        reloaded.wait(task.task_id).await.unwrap().status,
        crate::tasks::TaskStatus::Cancelled
    );
}

#[tokio::test]
async fn stale_or_unauthorized_mcp_starts_never_bind_a_gpu_or_rewrite_the_request() {
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("private-clip.mp4");
    std::fs::write(&input, b"fixture").unwrap();
    let registry = root.path().join("registry");
    let tasks = TaskService::at(registry.clone());
    let task = tasks
        .create(
            None,
            input,
            Quality::Balanced,
            root.path().join("projects"),
            true,
            "gui",
            None,
            None,
        )
        .await
        .unwrap();
    *tasks.executor.lock().unwrap() = Some(Arc::new(|_, _| {
        Box::pin(async { Err(crate::error::SplatError::Cancelled) })
    }));
    let mut tools = McpTools {
        app: None,
        tasks: tasks.clone(),
        engines: EnginePaths::from_root(root.path().join("missing-engines")),
        settings: McpSettings {
            input_roots: vec![],
            ..Default::default()
        },
        telemetry: None,
    };
    let gpu = crate::engines::gpu_selection::inventory(&tools.engines, false)
        .await
        .unwrap()
        .devices[0]
        .selection();
    let file = registry.join("tasks.json");
    let created = std::fs::read(&file).unwrap();
    let denied = tools
        .dispatch(
            "start_task",
            json!({"task_id":task.task_id,"gpu_selection":gpu}),
        )
        .await
        .unwrap_err();
    assert_eq!(denied.code, "PATH_NOT_AUTHORIZED");
    assert!(!denied.message.contains("private-clip"));
    assert_eq!(std::fs::read(&file).unwrap(), created);
    tasks
        .start(task.task_id, tools.engines.clone(), None)
        .await
        .unwrap();
    let first = tasks.wait(task.task_id).await.unwrap();
    tasks
        .continue_identified(
            task.task_id,
            first.run_id.unwrap(),
            tools.engines.clone(),
            None,
        )
        .await
        .unwrap();
    let stopped = tasks.wait(task.task_id).await.unwrap();
    assert!(stopped.gpu_selection.is_none());
    let original = std::fs::read(&file).unwrap();
    for (tool, key) in [
        ("resume_task", "expected_run_id"),
        ("start_task", "retry_failed_run_id"),
    ] {
        for selection in [None, Some(&gpu)] {
            let mut args = json!({"task_id":task.task_id,(key):first.run_id});
            if let Some(gpu) = selection {
                args["gpu_selection"] = json!(gpu);
            }
            assert_eq!(
                tools.dispatch(tool, args).await.unwrap_err().code,
                "STALE_RUN_ID"
            );
        }
        let args = json!({"task_id":task.task_id,(key):stopped.run_id,"gpu_selection":gpu});
        assert_eq!(
            tools.dispatch(tool, args).await.unwrap_err().code,
            "PATH_NOT_AUTHORIZED"
        );
        assert_eq!(std::fs::read(&file).unwrap(), original);
        let unchanged = tasks.get(task.task_id).await.unwrap();
        assert!(unchanged.gpu_selection.is_none());
        assert_eq!(unchanged.revision, stopped.revision);
        assert_eq!(unchanged.creation_intent, stopped.creation_intent);
    }
    tools.settings.input_roots = vec![root.path().canonicalize().unwrap()];
    let started = tools
        .dispatch(
            "resume_task",
            json!({"task_id":task.task_id,"expected_run_id":stopped.run_id,"gpu_selection":gpu}),
        )
        .await
        .unwrap();
    assert_eq!(started["accepted"], true);
    let resumed = tasks.wait(task.task_id).await.unwrap();
    assert_eq!(resumed.gpu_selection, Some(gpu));
    assert_eq!(resumed.creation_intent, stopped.creation_intent);
}

#[tokio::test]
async fn active_start_replay_is_idempotent_for_the_same_gpu_and_rejects_a_different_one() {
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("input.mp4");
    std::fs::write(&input, b"fixture").unwrap();
    let tasks = TaskService::at(root.path().join("registry"));
    let task = tasks
        .create(
            None,
            input,
            Quality::Fast,
            root.path().join("projects"),
            false,
            "gui",
            None,
            None,
        )
        .await
        .unwrap();
    let done = CancellationToken::new();
    let wait = done.clone();
    *tasks.executor.lock().unwrap() = Some(Arc::new(move |_, _| {
        let wait = wait.clone();
        Box::pin(async move {
            wait.cancelled().await;
            Err(crate::error::SplatError::Cancelled)
        })
    }));
    let (telemetry, recorded) = TelemetryService::recording(root.path().join("telemetry.json"));
    telemetry.enable_for_test().await;
    let tools = McpTools {
        app: None,
        tasks: tasks.clone(),
        engines: EnginePaths::from_root(root.path().join("missing-engines")),
        settings: McpSettings {
            input_roots: vec![root.path().canonicalize().unwrap()],
            ..Default::default()
        },
        telemetry: Some(telemetry),
    };
    let gpu = crate::engines::gpu_selection::inventory(&tools.engines, false)
        .await
        .unwrap()
        .devices[0]
        .selection();
    let mut args = json!({"task_id":task.task_id,"gpu_selection":gpu});
    let first = tools.dispatch("start_task", args.clone()).await.unwrap();
    let duplicate = tools.dispatch("start_task", args.clone()).await.unwrap();
    assert_eq!(duplicate["accepted"], false);
    assert_eq!(duplicate["run_id"], first["run_id"]);
    args["gpu_selection"]["localDeviceId"] = json!("different");
    assert_eq!(
        tools.dispatch("start_task", args).await.unwrap_err().code,
        "GPU_SELECTION_CHANGED"
    );
    done.cancel();
    let stopped = tasks.wait(task.task_id).await.unwrap();
    assert_eq!(stopped.gpu_selection, Some(gpu));
    assert_eq!(stopped.runs.len(), 1);
    drop(tools);
    let events = crate::telemetry::drain_recording(recorded).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["event"], "generation_started");
}

#[tokio::test]
async fn resume_and_legacy_retry_tool_aliases_share_continuation_without_new_consent() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("clip.mp4");
    std::fs::write(&input, b"protocol fixture; no engine executed").unwrap();
    let tasks = TaskService::at(temp.path().join("registry"));
    let task = tasks
        .create(
            None,
            input,
            Quality::Balanced,
            temp.path().join("projects"),
            true,
            "mcp",
            None,
            Some(json!({"generationPolicy":{"autoRetryEnabled":false}})),
        )
        .await
        .unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = calls.clone();
    *tasks.executor.lock().unwrap() = Some(Arc::new(move |task, _| {
        let attempt = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move {
            assert!(!task.generation_policy.unwrap().auto_retry_enabled);
            if attempt == 0 {
                Err(crate::error::SplatError::Process(
                    "controlled initial failure".into(),
                ))
            } else {
                Err(crate::error::SplatError::Cancelled)
            }
        })
    }));
    let tools = McpTools {
        app: None,
        tasks: tasks.clone(),
        engines: crate::engines::EnginePaths::from_root(temp.path().join("missing-engines")),
        settings: McpSettings {
            input_roots: vec![std::fs::canonicalize(temp.path()).unwrap()],
            ..Default::default()
        },
        telemetry: None,
    };
    let first = tools
        .dispatch("start_task", json!({"task_id":task.task_id}))
        .await
        .unwrap();
    let stopped = tasks.wait(task.task_id).await.unwrap();
    assert_eq!(stopped.status, crate::tasks::TaskStatus::Failed);
    let continued = tools
        .dispatch(
            "resume_task",
            json!({"task_id":task.task_id,"expected_run_id":first["run_id"]}),
        )
        .await
        .unwrap();
    assert_eq!(continued["accepted"], true);
    let cancelled = tasks.wait(task.task_id).await.unwrap();
    assert_eq!(cancelled.status, crate::tasks::TaskStatus::Cancelled);
    assert_eq!(cancelled.runs[1].kind, "continue");
    assert_eq!(
        cancelled.runs[1].continued_from_status,
        Some(crate::tasks::TaskStatus::Failed)
    );
    let alias = tools
        .dispatch(
            "start_task",
            json!({"task_id":task.task_id,"retry_failed_run_id":continued["run_id"]}),
        )
        .await
        .unwrap();
    assert_eq!(alias["accepted"], true);
    let terminal = tasks.wait(task.task_id).await.unwrap();
    assert_eq!(terminal.status, crate::tasks::TaskStatus::Cancelled);
    assert_eq!(
        terminal.runs[2].continued_from_status,
        Some(crate::tasks::TaskStatus::Cancelled)
    );
    assert!(!terminal.automatically_retried);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    assert_eq!(
        tools
            .dispatch(
                "resume_task",
                json!({"task_id":task.task_id,"expected_run_id":first["run_id"]})
            )
            .await
            .unwrap_err()
            .code,
        "STALE_RUN_ID"
    );
    let public = public_task(terminal).unwrap();
    assert_eq!(public["runs"][1]["continued_from_status"], "failed");
    assert_eq!(public["runs"][2]["continued_from_status"], "cancelled");
}

#[test]
fn generation_policy_schema_accepts_saved_versions_and_defaults_to_v9() {
    let definition = definitions()
        .into_iter()
        .find(|t| t.name == "create_generation_task")
        .unwrap();
    let schema = serde_json::to_value(definition.input_schema).unwrap();
    let version = schema
        .pointer("/properties/generation_policy/properties/version")
        .unwrap();
    assert_eq!(version["minimum"], 1);
    assert_eq!(version["maximum"], 9);
    assert_eq!(version["default"], 9);
    for name in [
        "inspect_generation_input",
        "inspect_reshoot_input",
        "create_generation_task",
    ] {
        let definition = definitions()
            .into_iter()
            .find(|tool| tool.name == name)
            .unwrap();
        let schema = serde_json::to_value(definition.input_schema).unwrap();
        assert_eq!(
            schema
                .pointer(
                    "/properties/generation_policy/properties/geometryAssistanceEnabled/default"
                )
                .unwrap(),
            false
        );
    }
    for version in 1..=9 {
        let request: CreateRequest = serde_json::from_value(json!({"input_path":"clip.mp4","quality":"fast",
            "client_request_id":"version-test","generation_policy":{"version":version,"frameSamplingRatio":0.9}})).unwrap();
        assert_eq!(
            request
                .generation_policy
                .unwrap()
                .validate()
                .unwrap()
                .version,
            version
        );
    }
    assert_eq!(
        schema
            .pointer("/properties/inputs/oneOf/0/properties/items/items/properties/frameRemovalFps/minimum")
            .unwrap(),
        0.0
    );
}

#[tokio::test]
async fn omitted_geometry_recovers_saved_on_intent_across_both_mcp_transports() {
    use crate::pipeline::generation_policy::GenerationPolicy;
    for materials in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("photos");
        std::fs::create_dir_all(&input).unwrap();
        for i in 0..30 {
            image::RgbImage::new(4, 3)
                .save(input.join(format!("{i}.png")))
                .unwrap();
        }
        let registry = temp.path().join("registry");
        let tools = McpTools {
            app: None,
            tasks: TaskService::at(registry.clone()),
            engines: crate::pipeline::runner::default_engine_paths(Some(
                temp.path().join("missing-engines"),
            )),
            settings: McpSettings {
                enabled: true,
                port: 39877,
                input_roots: vec![std::fs::canonicalize(temp.path()).unwrap()],
            },
            telemetry: None,
        };
        let mut request = json!({"quality":"fast","client_request_id":"old-default-on"});
        if materials {
            request["inputs"] = json!({"mode":"materials","items":[{"id":"input","source":{"kind":"imageFolder","path":input},"projection":"perspective"}]});
        } else {
            request["input_path"] = json!(input);
        }
        let created = tools
            .dispatch("create_generation_task", request.clone())
            .await
            .unwrap();
        let id = created["task_id"].as_str().unwrap();
        let path = registry.join("tasks.json");
        let mut saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let old_policy = serde_json::to_value(GenerationPolicy {
            version: 8,
            geometry_assistance_enabled: Some(true),
            ..Default::default()
        })
        .unwrap();
        saved["tasks"][id]["generation_policy"] = old_policy.clone();
        saved["tasks"][id]["request_parameters"]["generationPolicy"] = old_policy.clone();
        saved["tasks"][id]["request_parameters"]["mcp_intent"]["generation_policy"] = old_policy;
        let bytes = serde_json::to_vec(&saved).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let reopened = McpTools {
            tasks: TaskService::at(registry),
            ..tools
        };
        let replay = reopened
            .dispatch("create_generation_task", request.clone())
            .await
            .unwrap();
        assert_eq!(replay["task_id"], id);
        assert_eq!(
            replay["generation_policy"]["geometry_assistance_enabled"],
            true
        );
        let mut changed = request.clone();
        changed["generation_policy"] = json!({"geometryAssistanceEnabled":false});
        assert_eq!(
            reopened
                .dispatch("create_generation_task", changed)
                .await
                .unwrap_err()
                .code,
            "IDEMPOTENCY_CONFLICT"
        );
        request["quality"] = json!("high");
        assert_eq!(
            reopened
                .dispatch("create_generation_task", request)
                .await
                .unwrap_err()
                .code,
            "IDEMPOTENCY_CONFLICT"
        );
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        assert_eq!(reopened.tasks.all().await.unwrap().len(), 1);
    }
}

#[test]
fn reshoot_requests_are_explicit_and_old_generation_requests_remain_unchanged() {
    let old: CreateRequest = serde_json::from_value(
        json!({"input_path":"clip.mp4","quality":"fast","client_request_id":"old"}),
    )
    .unwrap();
    assert!(old.source_project_id.is_none() && old.reshoot_options.is_none());
    let new: CreateRequest = serde_json::from_value(json!({"input_path":"new-images","quality":"high","client_request_id":"new","source_project_id":Uuid::nil(),"reshoot_options":{"condition":"good","allowFallback":false,"sourceIdentity":"source","inputIdentity":"input","projection":"perspective"}})).unwrap();
    assert!(!new.reshoot_options.unwrap().allow_fallback);
    assert!(serde_json::from_value::<CreateRequest>(json!({"input_path":"new-images","quality":"high","client_request_id":"invalid","reshoot_options":{"condition":"good"}})).is_err());
    let definition = definitions()
        .into_iter()
        .find(|t| t.name == "inspect_reshoot_input")
        .unwrap();
    assert!(definition.output_schema.is_some());
    assert!(definition
        .input_schema
        .get("required")
        .unwrap()
        .as_array()
        .unwrap()
        .contains(&json!("source_project_id")));
}

#[tokio::test]
async fn official_client_token_free_http_smoke_and_local_request_rejections() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("ordinary-images");
    std::fs::create_dir(&input).unwrap();
    // Real, unambiguous image headers; only execution is controlled, not admission.
    for index in 0..31 {
        image::RgbImage::new(3, 3)
            .save(input.join(format!("{index:03}.png")))
            .unwrap();
    }
    let tasks = TaskService::at(temp.path().join("registry"));
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let url = format!("http://127.0.0.1:{port}/mcp");
    let release = Arc::new(tokio::sync::Notify::new());
    let worker_release = release.clone();
    *tasks.executor.lock().unwrap() = Some(Arc::new(move |_, _| {
        let release = worker_release.clone();
        Box::pin(async move {
            release.notified().await;
            Err(crate::error::SplatError::Process(
                "controlled protocol fixture failure; no GPU executed".into(),
            ))
        })
    }));
    let stop = CancellationToken::new();
    let tools = McpTools {
        app: None,
        tasks: tasks.clone(),
        engines: crate::pipeline::runner::default_engine_paths(Some(
            temp.path().join("missing-engines"),
        )),
        settings: McpSettings {
            enabled: true,
            port,
            input_roots: vec![std::fs::canonicalize(temp.path()).unwrap()],
        },
        telemetry: None,
    };
    let app = router(tools, LocalRequestGuard { port }, stop.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::new();
    assert_eq!(
        http.post(&url)
            .header("Origin", "https://untrusted.example")
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        http.post(&url)
            .header("Host", "untrusted.example")
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let transport = StreamableHttpClientTransport::with_client(
        reqwest13::Client::new(),
        StreamableHttpClientTransportConfig::with_uri(url.clone()),
    );
    let client = ().serve(transport).await.unwrap();
    let definitions = client.list_tools(None).await.unwrap();
    assert_eq!(definitions.tools.len(), 24);
    for name in [
        "list_engine_components",
        "start_component_project",
        "get_component_project_status",
        "list_candidates",
        "inspect_candidate",
        "adopt_candidate",
        "reject_candidate",
        "disconnect_agent",
        "inspect_agent_review",
        "decide_agent_review",
    ] {
        assert!(
            definitions.tools.iter().any(|tool| tool.name == name),
            "Missing {name}"
        );
    }
    assert!(definitions.tools.iter().all(|t| t.output_schema.is_some()));
    let app_status = client
        .call_tool(CallToolRequestParams::new("get_app_status"))
        .await
        .unwrap();
    assert_eq!(app_status.is_error, Some(false));
    assert_tool_schema(
        &definitions.tools,
        "get_app_status",
        app_status.structured_content.as_ref().unwrap(),
        false,
    );
    assert_eq!(
        app_status.structured_content.as_ref().unwrap()["geometry_assistance"]["resource_state"],
        "not_configured"
    );
    assert_eq!(
        app_status.structured_content.as_ref().unwrap()["geometry_assistance"]["default_enabled"],
        false
    );
    assert_eq!(
        app_status.structured_content.as_ref().unwrap()["authorized_input_roots"][0],
        serde_json::to_value(std::fs::canonicalize(temp.path()).unwrap()).unwrap()
    );
    let arguments =
        json!({"input_path":input,"quality":"fast","client_request_id":"protocol-request-1"});
    let inspected = client
        .call_tool(
            CallToolRequestParams::new("inspect_generation_input").with_arguments(
                json!({"input_path":input,"quality":"fast","generation_policy":{"geometryAssistanceEnabled":false}})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    assert_eq!(inspected.is_error, Some(false), "{inspected:#?}");
    let inspected = inspected.structured_content.unwrap();
    assert_tool_schema(
        &definitions.tools,
        "inspect_generation_input",
        &inspected,
        false,
    );
    assert_eq!(inspected["geometry_assistance"]["requested"], false);
    assert_eq!(inspected["geometry_assistance"]["planned_mode"], "off");
    assert!(inspected["questions"].as_array().unwrap().is_empty());
    assert_eq!(inspected["plan_is_estimate"], true);
    assert!(inspected["max_splats"].is_null());
    assert!(!inspected.to_string().contains("preview_jpeg"));
    let omitted = client
        .call_tool(
            CallToolRequestParams::new("inspect_generation_input").with_arguments(
                json!({"input_path":input,"quality":"fast"})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    assert_eq!(omitted.is_error, Some(false));
    let omitted = omitted.structured_content.unwrap();
    assert_eq!(
        omitted["generation_policy"]["geometry_assistance_enabled"],
        false
    );
    assert_eq!(omitted["geometry_assistance"]["requested"], false);
    assert!(omitted["geometry_assistance"]["view_policy"].is_null());
    assert_eq!(omitted["geometry_assistance"]["planned_mode"], "off");
    assert_eq!(
        omitted["geometry_assistance"]["requires_confirmation_to_disable"],
        false
    );
    assert_eq!(omitted["preflight_id"], inspected["preflight_id"]);
    let initial = client
        .call_tool(
            CallToolRequestParams::new("inspect_generation_input").with_arguments(
                json!({"input_path":input,"quality":"fast","generation_policy":{"geometryAssistanceEnabled":true}})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    assert_eq!(initial.is_error, Some(false));
    let initial = initial.structured_content.unwrap();
    assert_tool_schema(
        &definitions.tools,
        "inspect_generation_input",
        &initial,
        false,
    );
    assert_eq!(initial["geometry_assistance"]["requested"], true);
    assert_eq!(initial["geometry_assistance"]["planned_mode"], "full");
    assert_eq!(
        initial["geometry_assistance"]["requires_confirmation_to_disable"],
        true
    );
    assert_ne!(initial["preflight_id"], inspected["preflight_id"]);
    let unavailable = client.call_tool(
        CallToolRequestParams::new("create_generation_task").with_arguments(
            json!({"input_path":input,"quality":"fast","client_request_id":"unavailable-assistance","generation_policy":{"geometryAssistanceEnabled":true},"preflight_id":initial["preflight_id"],"input_source_identity":initial["input_source_identity"]}).as_object().unwrap().clone()
        ),
    ).await.unwrap();
    assert_eq!(unavailable.is_error, Some(true));
    let unavailable = unavailable.structured_content.unwrap();
    assert_tool_schema(
        &definitions.tools,
        "create_generation_task",
        &unavailable,
        true,
    );
    assert_eq!(unavailable["error"]["code"], "GEOMETRY_UNAVAILABLE");
    let guidance = &unavailable["error"]["details"]["geometry_assistance"];
    assert_eq!(guidance["requires_user_confirmation"], true);
    assert_eq!(guidance["requires_new_preflight"], true);
    assert_eq!(
        guidance["suggested_generation_policy"]["geometryAssistanceEnabled"],
        false
    );
    assert!(tasks.all().await.unwrap().is_empty());
    let wrong_preflight=client.call_tool(CallToolRequestParams::new("create_generation_task").with_arguments(json!({"input_path":input,"quality":"fast","client_request_id":"unavailable-assistance","generation_policy":{"geometryAssistanceEnabled":false},"preflight_id":initial["preflight_id"],"input_source_identity":initial["input_source_identity"]}).as_object().unwrap().clone())).await.unwrap();
    assert_eq!(wrong_preflight.is_error, Some(true));
    assert_eq!(
        wrong_preflight.structured_content.unwrap()["error"]["code"],
        "INPUT_CHANGED"
    );
    assert!(tasks.all().await.unwrap().is_empty());
    let created = client
        .call_tool(
            CallToolRequestParams::new("create_generation_task")
                .with_arguments(arguments.as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    assert_eq!(created.is_error, Some(false), "{created:#?}");
    assert_tool_schema(
        &definitions.tools,
        "create_generation_task",
        created.structured_content.as_ref().unwrap(),
        false,
    );
    assert_eq!(
        created.structured_content.as_ref().unwrap()["generation_policy"]
            ["geometry_assistance_enabled"],
        false
    );
    let task_id = created.structured_content.as_ref().unwrap()["task_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let duplicate = client
        .call_tool(
            CallToolRequestParams::new("create_generation_task")
                .with_arguments(arguments.as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    assert_tool_schema(
        &definitions.tools,
        "create_generation_task",
        duplicate.structured_content.as_ref().unwrap(),
        false,
    );
    assert_eq!(
        duplicate.structured_content.as_ref().unwrap()["task_id"],
        task_id
    );
    let args = json!({"task_id":task_id});
    let started = client
        .call_tool(
            CallToolRequestParams::new("start_task")
                .with_arguments(args.as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    assert_eq!(started.is_error, Some(false));
    assert_tool_schema(
        &definitions.tools,
        "start_task",
        started.structured_content.as_ref().unwrap(),
        false,
    );
    let run_id = started.structured_content.as_ref().unwrap()["run_id"].clone();
    assert_eq!(
        started.structured_content.as_ref().unwrap()["accepted"],
        true
    );
    client.cancel().await.unwrap(); // Explicitly disconnect while execution is still blocked.
    assert!(tasks
        .get(Uuid::parse_str(&task_id).unwrap())
        .await
        .unwrap()
        .status
        .active());
    release.notify_one();
    let terminal = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        tasks.wait(Uuid::parse_str(&task_id).unwrap()),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(terminal.status, crate::tasks::TaskStatus::Failed);
    assert!(terminal.error.is_some());
    let reconnect = StreamableHttpClientTransport::with_client(
        reqwest13::Client::new(),
        StreamableHttpClientTransportConfig::with_uri(url.clone()),
    );
    let client = ().serve(reconnect).await.unwrap();
    for name in ["get_task_status", "read_task_logs"] {
        let result = client
            .call_tool(
                CallToolRequestParams::new(name).with_arguments(args.as_object().unwrap().clone()),
            )
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(false), "{name}");
        assert_tool_schema(
            &definitions.tools,
            name,
            result.structured_content.as_ref().unwrap(),
            false,
        );
    }
    let listed = client
        .call_tool(CallToolRequestParams::new("list_tasks"))
        .await
        .unwrap();
    assert_eq!(listed.is_error, Some(false));
    assert_tool_schema(
        &definitions.tools,
        "list_tasks",
        listed.structured_content.as_ref().unwrap(),
        false,
    );
    let cancel = json!({"task_id":task_id,"run_id":run_id});
    assert_eq!(
        client
            .call_tool(
                CallToolRequestParams::new("cancel_task")
                    .with_arguments(cancel.as_object().unwrap().clone())
            )
            .await
            .unwrap()
            .is_error,
        Some(false)
    );
    let unauthorized = json!({"input_path":temp.path().parent().unwrap(),"quality":"high","client_request_id":"outside"});
    let rejection = client
        .call_tool(
            CallToolRequestParams::new("create_generation_task")
                .with_arguments(unauthorized.as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    assert_eq!(rejection.is_error, Some(true));
    assert_tool_schema(
        &definitions.tools,
        "create_generation_task",
        rejection.structured_content.as_ref().unwrap(),
        true,
    );
    assert_eq!(
        rejection.structured_content.unwrap()["error"]["code"],
        "PATH_NOT_AUTHORIZED"
    );
    let invalid_cursor = client
        .call_tool(
            CallToolRequestParams::new("read_task_logs").with_arguments(
                json!({"task_id":task_id,"run_id":run_id,"cursor":"invalid-cursor"})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .unwrap();
    assert_eq!(invalid_cursor.is_error, Some(true));
    assert_eq!(
        invalid_cursor.structured_content.unwrap()["error"]["code"],
        "INVALID_CURSOR"
    );
    // A token left in an older client configuration is ignored, not required.
    let legacy_transport = StreamableHttpClientTransport::with_client(
        reqwest13::Client::new(),
        StreamableHttpClientTransportConfig::with_uri(url).auth_header("obsolete-client-token"),
    );
    let legacy = ().serve(legacy_transport).await.unwrap();
    assert_eq!(
        legacy
            .call_tool(CallToolRequestParams::new("get_app_status"))
            .await
            .unwrap()
            .is_error,
        Some(false)
    );
    legacy.cancel().await.unwrap();
    // Turning off the HTTP entry point also leaves a second accepted execution alive.
    let created=client.call_tool(CallToolRequestParams::new("create_generation_task").with_arguments(json!({"input_path":input,"quality":"fast","client_request_id":"protocol-request-2","generation_policy":{"geometryAssistanceEnabled":false}}).as_object().unwrap().clone())).await.unwrap();
    let second = created.structured_content.unwrap()["task_id"]
        .as_str()
        .unwrap()
        .to_owned();
    client
        .call_tool(
            CallToolRequestParams::new("start_task")
                .with_arguments(json!({"task_id":second}).as_object().unwrap().clone()),
        )
        .await
        .unwrap();
    client.cancel().await.unwrap();
    stop.cancel();
    assert!(tasks
        .get(Uuid::parse_str(&second).unwrap())
        .await
        .unwrap()
        .status
        .active());
    release.notify_one();
    tasks.wait(Uuid::parse_str(&second).unwrap()).await.unwrap();
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn default_input_directory_is_created_authorized_and_kept_separate_from_saved_scopes() {
    let temp = tempfile::tempdir().unwrap();
    let projects = temp.path().join("Projects");
    let custom = temp.path().join("UserMedia");
    std::fs::create_dir(&custom).unwrap();
    let settings = McpSettings {
        input_roots: vec![std::fs::canonicalize(&custom).unwrap()],
        ..Default::default()
    };
    let (default, effective) = with_default_input_root(&settings, &projects).await.unwrap();
    assert_eq!(
        default,
        std::fs::canonicalize(projects.join("Inputs")).unwrap()
    );
    assert!(default.is_dir());
    assert_eq!(settings.input_roots.len(), 1);
    assert_eq!(effective.input_roots.len(), 2);
    let video = default.join("clip.mov");
    std::fs::write(&video, b"fixture").unwrap();
    assert!(authorize_input(&video, &effective.input_roots).is_ok());
    let outside = projects.join("private.mov");
    std::fs::write(&outside, b"fixture").unwrap();
    assert_eq!(
        authorize_input(&outside, &effective.input_roots)
            .unwrap_err()
            .code,
        "PATH_NOT_AUTHORIZED"
    );
    let (_, again) = with_default_input_root(&settings, &projects).await.unwrap();
    assert_eq!(effective.input_roots, again.input_roots);
    let (moved, updated) = with_default_input_root(&settings, &temp.path().join("OtherProjects"))
        .await
        .unwrap();
    assert!(updated.input_roots.contains(&moved));
    assert!(!updated.input_roots.contains(&default));
}

#[tokio::test]
async fn default_input_directory_rejects_relative_roots() {
    assert_eq!(
        with_default_input_root(
            &McpSettings::default(),
            std::path::Path::new("relative-projects")
        )
        .await
        .unwrap_err()
        .code,
        "INVALID_PATH"
    );
}

#[tokio::test]
async fn default_input_directory_rejects_redirected_folders() {
    let temp = tempfile::tempdir().unwrap();
    let projects = temp.path().join("Projects");
    let outside = temp.path().join("Outside");
    std::fs::create_dir(&projects).unwrap();
    std::fs::create_dir(&outside).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(&outside, projects.join("Inputs"))
        .expect("This test needs permission for its temporary symlink fixture");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, projects.join("Inputs")).unwrap();
    assert_eq!(
        with_default_input_root(&McpSettings::default(), &projects)
            .await
            .unwrap_err()
            .code,
        "INVALID_INPUT_ROOT"
    );
}

#[test]
fn local_request_guard_keeps_host_and_origin_checks_without_credentials() {
    let guard = LocalRequestGuard { port: 39877 };
    for host in ["127.0.0.1:39877", "localhost:39877"] {
        for origin in [
            None,
            Some("http://127.0.0.1:39877"),
            Some("http://localhost:39877"),
        ] {
            let mut request = Request::builder()
                .header("Host", host)
                .header("Authorization", "Bearer old-unused-token");
            if let Some(origin) = origin {
                request = request.header("Origin", origin);
            }
            assert!(local_request_allowed(
                &request.body(axum::body::Body::empty()).unwrap(),
                &guard
            ));
        }
    }
    for (host, origin) in [
        ("untrusted.example", "http://127.0.0.1:39877"),
        ("127.0.0.1:39878", "http://127.0.0.1:39877"),
        ("127.0.0.1:39877", "https://untrusted.example"),
        ("127.0.0.1:39877", "null"),
    ] {
        let request = Request::builder()
            .header("Host", host)
            .header("Origin", origin)
            .body(axum::body::Body::empty())
            .unwrap();
        assert!(!local_request_allowed(&request, &guard));
    }
    assert!(!local_request_allowed(
        &Request::new(axum::body::Body::empty()),
        &guard
    ));
}

#[test]
fn schemas_and_annotations_match_the_tool_contracts() {
    for tool in definitions() {
        let annotation = tool.annotations.unwrap();
        assert_eq!(annotation.open_world_hint, Some(false));
        assert_eq!(
            annotation.idempotent_hint,
            Some(!matches!(
                tool.name.as_ref(),
                "confirm_model_export" | "decide_agent_review" | "start_component_project"
            ))
        );
        assert_eq!(
            annotation.destructive_hint,
            Some(matches!(
                tool.name.as_ref(),
                "cancel_task" | "cancel_model_export" | "decide_agent_review"
            ))
        );
        assert_eq!(tool.input_schema["additionalProperties"], false);
        let schema = tool.output_schema.unwrap();
        assert_eq!(
            schema["anyOf"][1]["properties"]["error"]["required"],
            json!(["code", "message"])
        );
    }
}

#[test]
fn brush_release_keeps_the_public_mcp_key_across_registry_formats() {
    for (field, value) in [
        ("brushRelease", "ooo-v1.1.0"),
        ("brushRelease", "ooo-v1.2.0"),
        ("brushRuntime", "ooo-v1.3.0"),
    ] {
        let facts = serde_json::from_value(json!({
            (field): value, "colmapRuntime":"colmap-4.2.1-runtime.3"
        }))
        .unwrap();
        let public = public_run_observations(&facts);
        assert_eq!(public["brush_release"], value);
        assert_eq!(public["colmap_release"], "colmap-4.2.1-runtime.3");
        assert!(public.get("brush_runtime").is_none());
    }
}

#[test]
fn colmap_release_uses_one_public_field_for_both_record_formats() {
    for (field, version) in [
        ("colmapRelease", "colmap-4.2.1-runtime.2"),
        ("colmapRuntime", "colmap-4.2.1-runtime.3"),
    ] {
        let observed = serde_json::from_value(json!({(field): version})).unwrap();
        let public = public_run_observations(&observed);
        assert_eq!(public["colmap_release"], version);
        assert!(public.get("colmap_runtime").is_none());
    }
}

#[tokio::test]
async fn task_status_bounds_execution_evidence_and_excludes_local_gps_and_tokens() {
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("video.mp4");
    std::fs::write(&input, b"fixture").unwrap();
    let service = TaskService::at(root.path().join("registry"));
    let mut task = service
        .create(
            None,
            input,
            Quality::High,
            root.path().join("projects"),
            true,
            "mcp",
            None,
            None,
        )
        .await
        .unwrap();
    task.actual_configuration = Some(
        json!({"reshoot_recipe":{"version":2,"init_georeference":"PRIVATE_GEO","init_ply_path":"PRIVATE_INIT","source_names":["PRIVATE_SOURCE"],"actual":"retrain","options":{"condition":"appearance","camera_relation":"unsure","allow_fallback":true,"source_identity":"PRIVATE_ID"}},
        "brush_training":{"oomRetrySourceCount":1250,"geometry":{"effective":crate::reconstruction::geometry::GeometryConfig::default().normals_only(),"alphaChannelRestricted":true,"resourceManifest":"PRIVATE_RESOURCE","prepared":{"version":3,"maxResolution":1200,"files":{"PRIVATE_FRAME":"PRIVATE_HASH"}},"raw":null}}}),
    );
    let mut runtime = crate::pipeline::runtime::RuntimeTracker::new().snapshot;
    runtime.device = Some("Fixture GPU".into());
    runtime.process_id = 12345;
    runtime
        .config
        .insert("private".into(), "PRIVATE_DEVICE_ID".into());
    runtime
        .config
        .insert("device_total_memory_mb".into(), "8192".into());
    runtime
        .config
        .insert("device_driver_version".into(), "616.92".into());
    let execution = crate::pipeline::brush_execution::BrushExecutionSnapshot::new(&runtime, None);
    task.runs.push(crate::tasks::TaskRun {
        agent_created: None,
        stages: vec![],
        step_history: Default::default(),
        training_changes: None,
        source: None,
        status: None,
        control_revision: None,
        operation_id: None,
        run_id: Uuid::new_v4(),
        kind: "generation".into(),
        continued_from_status: None,
        started_at: chrono::Utc::now(),
        ended_at: None,
        logs: Default::default(),
        last_engine: None,
        last_exit_code: None,
        error: None,
        brush_executions: vec![execution; 10],
        current_brush_execution: Some(9),
        run_observations: None,
        resolved_hardware: None,
    });
    use crate::pipeline::run_observation as observation;
    let mut execution = task.runs[0].clone();
    execution.run_id = Uuid::new_v4();
    execution.run_observations = Some(Box::new(observation::RunObservations {
        geometry_requested: Some(true),
        geometry_mode: Some(observation::GeometryMode::NormalsOnly),
        alpha_restricted: Some(true),
        inference: Some(observation::WorkSummary {
            executions: 1,
            backend: Some(observation::Backend::WebGpu),
            elapsed_ms: Some(120),
            webgpu_ms: Some(110),
            ..Default::default()
        }),
        sfm: Some(observation::SfmSummary {
            mapper_starts: 1,
            last_mapper: Some(observation::MapperSettings {
                global_backend: Some(observation::BaBackend::Ceres),
                global_frames_ratio: Some(1.30),
                global_points_ratio: Some(1.30),
            }),
            index_builds: 1,
            index_reuses: 2,
            expansion: Some(observation::Expansion::AlreadyCovered),
            expansion_mapper_started: false,
        }),
        colmap_release: Some(observation::EngineRelease::Colmap421Runtime2),
        brush_release: Some(observation::EngineRelease::Brush110),
        brush_starts: 2,
        oom_retry_starts: 1,
        oom: (1..=10)
            .map(|attempt| observation::OomAttempt {
                attempt,
                failed_cap: Some(2000),
                confirmed_failure_splats: Some(1250),
                retry_cap: Some(1000),
                retry_started: true,
            })
            .collect(),
        publication_reused: false,
        ..Default::default()
    }));
    task.runs.push(execution);
    let public = public_task(task).unwrap();
    assert_tool_schema(&definitions(), "get_task_status", &public, false);
    let text = public.to_string();
    for private in [
        "PRIVATE_GEO",
        "PRIVATE_INIT",
        "PRIVATE_SOURCE",
        "PRIVATE_ID",
        "PRIVATE_DEVICE_ID",
        "PRIVATE_RESOURCE",
        "PRIVATE_FRAME",
        "PRIVATE_HASH",
        "request_parameters",
        "process_id",
    ] {
        assert!(!text.contains(private), "{private}");
    }
    assert_eq!(
        public["runs"][0]["brush_executions"]
            .as_array()
            .unwrap()
            .len(),
        8
    );
    assert_eq!(public["runs"][0]["brush_executions_truncated"], true);
    assert_eq!(
        public["runs"][0]["brush_executions"][7]["device"]["name"],
        "Fixture GPU"
    );
    let device = &public["runs"][0]["brush_executions"][7]["device"];
    assert_eq!(device["total_memory_mb"], 8192);
    assert_eq!(device["driver_version"], "616.92");
    assert!(device.get("totalMemoryMb").is_none());
    assert!(device.get("driverVersion").is_none());
    assert!(public["runs"][0]["run_observations"].is_null());
    let facts = &public["runs"][1]["run_observations"];
    assert_eq!(facts["geometry_mode"], "normals_only");
    assert_eq!(facts["inference"]["backend"], "webgpu");
    assert_eq!(facts["sfm"]["last_mapper"]["global_frames_ratio"], 1.30);
    assert_eq!(facts["sfm"]["index_reuses"], 2);
    assert_eq!(facts["brush_release"], "ooo-v1.1.0");
    assert!(facts["free_space"].is_null());
    assert_eq!(facts["oom_truncated"], true);
    assert_eq!(facts["oom"].as_array().unwrap().len(), 8);
    assert_eq!(facts["oom"][0]["attempt"], 3);
    assert_eq!(facts["oom"][7]["confirmed_failure_splats"], 1250);
    assert_eq!(facts["oom"][7]["retry_cap"], 1000);
    assert_eq!(
        public["actual_configuration"]["brush_training"]["geometry"]["mode"],
        "normals_only"
    );
    assert_eq!(
        public["actual_configuration"]["brush_training"]["oom_retry_source_count"],
        1250
    );
}

#[tokio::test]
async fn task_status_reports_bounded_per_source_frame_plans_without_zero_fps_aggregate() {
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("video.mp4");
    std::fs::write(&input, b"fixture").unwrap();
    let service = TaskService::at(root.path().join("registry"));
    let mut task = service
        .create(
            None,
            input,
            Quality::High,
            root.path().join("projects"),
            true,
            "mcp",
            None,
            None,
        )
        .await
        .unwrap();
    let source = |id: &str, fps: f64, frames: u64| {
        json!({
            "id": id,
            "identity": format!("{id}-identity"),
            "projection": "perspective",
            "cameraIds": [1],
            "cameraAssignment": null,
            "names": [format!("{id}-000001.png")],
            "featureMaskNames":[],
            "originals": [],
            "video": {"duration":10.0,"width":1920,"height":1080,"fps":30.0,"totalFrames":300,"codec":"h264","rotation":0,"pixelFormat":"yuv420p","hasAlpha":false},
            "imageSequence": null,
            "dimensions": [[1920,1080]],
            "frames": {
                "retentionRatio": frames as f64 / 300.0,
                "samplingFps": fps,
                "estimatedFrames": frames,
                "extractedFrames": frames + 2,
                "initialExtractedFrames": frames,
                "selectedFrames": [{"sourceFrameIndex":0,"timestampSeconds":0.0}],
                "candidateFrames": [{"sourceFrameIndex":0,"timestampSeconds":0.0}],
                "bridgeSourceFrames": 300,
                "rescueMaxFrames": frames + frames / 5,
                "minimumFrameOverrideApplied": false
            },
            "panoramaRecords": [],
            "adopted": frames,
            "bridgeFrames": []
        })
    };
    task.actual_configuration = Some(json!({
        "frame_plan":{"sampling_fps":0.0,"estimated_frames":180},
        "inputs":{
            "version":1,
            "importedReconstruction":false,
            "reshootEligible":true,
            "bridgeUsed":true,
            "expandedMatching":false,
            "unused":[],
            "referenceImage":null,
            "sources":[source("first",6.0,60),source("second",12.0,120)]
        }
    }));

    let multi = public_task(task.clone()).unwrap();
    assert_eq!(
        multi["actual_configuration"]["inputs"]["sources"][0]["source_alpha_channel"],
        false
    );
    assert_eq!(
        multi["actual_configuration"]["inputs"]["sources"][0]["feature_mask_required_count"],
        0
    );
    assert!(multi["actual_configuration"]["frame_plan"].is_null());
    assert_eq!(
        multi["actual_configuration"]["inputs"]["sources"][0]["frame_plan"]["sampling_fps"],
        6.0
    );
    assert_eq!(
        multi["actual_configuration"]["inputs"]["sources"][1]["frame_plan"]
            ["initial_extracted_frames"],
        120
    );
    assert!(
        multi["actual_configuration"]["inputs"]["sources"][0]["frame_plan"]
            .get("selected_frames")
            .is_none()
    );

    task.actual_configuration.as_mut().unwrap()["inputs"]["sources"] =
        json!([source("only", 8.0, 80)]);
    let single = public_task(task.clone()).unwrap();
    assert_eq!(
        single["actual_configuration"]["frame_plan"]["sampling_fps"],
        8.0
    );
    assert_eq!(
        single["actual_configuration"]["frame_plan"]["rescue_max_frames"],
        96
    );

    task.actual_configuration.as_mut().unwrap()["inputs"]["importedReconstruction"] = json!(true);
    task.actual_configuration.as_mut().unwrap()["inputs"]["sources"] = json!([]);
    let colmap = public_task(task).unwrap();
    assert!(colmap["actual_configuration"]["frame_plan"].is_null());
}
