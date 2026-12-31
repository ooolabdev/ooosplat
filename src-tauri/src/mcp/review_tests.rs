use super::*;
use crate::desktop::Authority;

fn tools(root: &Path) -> McpTools {
    McpTools {
        app: None,
        tasks: TaskService::at(root.join("registry")).as_actor(
            "mcp",
            Authority {
                listener: Some(CancellationToken::new()),
                ..Default::default()
            },
        ),
        engines: EnginePaths::from_root(root.join("missing-engines")),
        settings: McpSettings {
            enabled: true,
            input_roots: vec![root.canonicalize().unwrap()],
            ..Default::default()
        },
        telemetry: None,
    }
}

fn delegate(tools: &McpTools, source: &str) -> Value {
    let control = &tools.tasks.control;
    let revision = control.check("gui", &Authority::default()).unwrap();
    control.transfer(true, revision, false, None, None).unwrap();
    let lease = control.connect(source, revision + 1).unwrap();
    json!({"control_revision":lease["revision"],"agent_session":lease["session"]})
}

fn authenticated(mut request: Value, auth: &Value) -> Value {
    request
        .as_object_mut()
        .unwrap()
        .extend(auth.as_object().unwrap().clone());
    request
}

#[test]
fn review_tools_describe_delegation_pixel_coordinates_and_cli_evidence() {
    let tools = definitions();
    let tool = |name: &str| tools.iter().find(|tool| tool.name == name).unwrap();
    let create = &tool("create_generation_task").input_schema;
    let plan = &create["properties"]["review"];
    assert_eq!(plan["required"], json!(["goal"]));
    assert_eq!(plan["additionalProperties"], false);
    assert_eq!(plan["properties"]["maxRetries"]["default"], 2);
    assert_eq!(plan["properties"]["timeoutMinutes"]["default"], 30);
    assert_eq!(plan["properties"]["output"]["default"], "ply");
    assert_eq!(create["if"]["required"], json!(["review"]));
    assert_eq!(
        create["then"]["required"],
        json!(["control_revision", "agent_session"])
    );
    for (name, readonly) in [
        ("inspect_agent_review", true),
        ("decide_agent_review", false),
    ] {
        let t = tool(name);
        assert_eq!(
            t.annotations.as_ref().unwrap().read_only_hint,
            Some(readonly)
        );
        for key in ["task_id", "run_id", "control_revision", "agent_session"] {
            assert!(t.input_schema["required"]
                .as_array()
                .unwrap()
                .contains(&json!(key)));
            assert!(t.input_schema["properties"][key].is_object());
        }
    }
    let inspect = &tool("inspect_agent_review").input_schema;
    assert_eq!(inspect["dependentRequired"]["crop"], json!(["view"]));
    assert_eq!(inspect["properties"]["limit"]["maximum"], 32);
    let id = Uuid::new_v4();
    let mut request = json!({"task_id":id,"run_id":id,"control_revision":1,"agent_session":id,
        "view":"c".repeat(64),"offset":0,"limit":1,"crop":{"x":0,"y":0,"width":16,"height":12}});
    let inspect = serde_json::to_value(inspect).unwrap();
    check_schema(&inspect, &request, "inspect").unwrap();
    request["crop"]["width"] = json!(0);
    assert!(check_schema(&inspect, &request, "inspect").is_err());
    let decision = serde_json::to_value(&tool("decide_agent_review").input_schema).unwrap();
    let mut request = json!({"task_id":id,"run_id":id,"control_revision":1,"agent_session":id,
        "decision":"retry","evidence":"a".repeat(64),"reason":"Insufficient registration",
        "overrides":{"matching":"exhaustive","maxFeatures":8192}});
    check_schema(&decision, &request, "decide").unwrap();
    request["overrides"]["command"] = json!("unknown");
    assert!(check_schema(&decision, &request, "decide").is_err());
    let image = |n| {
        json!({"file":std::env::temp_dir().join(format!("proof-{n}.png")),
        "sha256":"a".repeat(64),"view":"c".repeat(64),"width":16,"height":12})
    };
    let mut payload = json!({"taskId":id,"runId":id,"stage":"masks","evidence":"b".repeat(64),"identity":"d".repeat(64),
        "review":{"goal":"Inspect","maxRetries":2,"timeoutMinutes":30,"output":"ply","pending":"masks",
            "deadline":"2026-12-28T12:30:00Z","closed":false,"history":[]},"remainingRetries":2,
        "views":[{"view":"c".repeat(64)}],"images":[image(1),image(2)]});
    assert_tool_schema(&tools, "inspect_agent_review", &payload, false);
    let schema = &schema::output("inspect_agent_review")["anyOf"][0];
    assert!(check_schema(schema, &snake(payload.clone()), "inspect").is_err());
    payload["images"] = json!([image(1)]);
    assert!(check_schema(schema, &payload, "inspect").is_err());
    payload.as_object_mut().unwrap().remove("views");
    payload.as_object_mut().unwrap().remove("images");
    payload["stage"] = json!("reconstruction");
    payload["review"]["pending"] = json!("reconstruction");
    assert_tool_schema(&tools, "inspect_agent_review", &payload, false);
    payload["stage"] = json!("delivery");
    payload["review"]["pending"] = json!("delivery");
    payload["sha256"] = payload["identity"].clone();
    payload["images"] = json!([image(1), image(2)]);
    assert!(check_schema(schema, &payload, "inspect").is_err());
    payload["images"].as_array_mut().unwrap().push(image(3));
    assert_tool_schema(&tools, "inspect_agent_review", &payload, false);
    for result in [
        json!({"taskId":id,"runId":id,"status":"failed","code":"REVIEW_REJECTED"}),
        json!({"taskId":id,"runId":id,"status":"waiting","stage":"masks","result":{},"requiresInspection":true}),
        json!({"taskId":id,"runId":id,"status":"starting","accepted":true,"revision":4}),
    ] {
        assert_tool_schema(&tools, "decide_agent_review", &result, false);
    }
}

#[tokio::test]
async fn review_rejects_manual_cross_transport_stale_and_retired_sessions_before_lookup() {
    let root = tempfile::tempdir().unwrap();
    let tools = tools(root.path());
    let requests = [
        (
            "create_generation_task",
            json!({"review":{"goal":"Inspect registration"}}),
        ),
        (
            "inspect_agent_review",
            json!({"task_id":Uuid::new_v4(),"run_id":Uuid::new_v4()}),
        ),
        (
            "decide_agent_review",
            json!({"task_id":Uuid::new_v4(),"run_id":Uuid::new_v4(),
            "evidence":"a".repeat(64),"decision":"reject","reason":"Not usable"}),
        ),
    ];
    for (name, request) in &requests {
        assert_eq!(
            tools
                .dispatch(name, request.clone())
                .await
                .unwrap_err()
                .code,
            "AGENT_REQUIRED"
        );
    }
    let cli = delegate(&tools, "cli");
    let control = &tools.tasks.control;
    let revision = cli["control_revision"].as_u64().unwrap();
    for (name, request) in &requests {
        let args = authenticated(request.clone(), &cli);
        assert_eq!(
            tools.dispatch(name, args).await.unwrap_err().code,
            "CONTROL_NOT_GRANTED"
        );
    }
    control.revoke("cli");
    let lease = control.connect("mcp", revision).unwrap();
    let auth = json!({"control_revision":revision,"agent_session":lease["session"]});
    for (name, request) in &requests {
        let mut stale = auth.clone();
        stale["control_revision"] = json!(revision - 1);
        for (credentials, expected) in [(&cli, "CONTROL_NOT_GRANTED"), (&stale, "CONTROL_CHANGED")]
        {
            let args = authenticated(request.clone(), credentials);
            assert_eq!(tools.dispatch(name, args).await.unwrap_err().code, expected);
        }
    }
    tools.tasks.listener().unwrap().cancel();
    for (name, request) in requests {
        let err = tools
            .dispatch(name, authenticated(request, &auth))
            .await
            .unwrap_err();
        assert_eq!(err.code, "PATH_NOT_AUTHORIZED");
    }
    assert!(!control.busy());
    assert!(!root.path().join("registry/tasks.json").exists());
}

#[tokio::test]
async fn review_rechecks_the_run_and_current_roots_before_entering_the_shared_service() {
    let root = tempfile::tempdir().unwrap();
    let mut tools = tools(root.path());
    let (telemetry, recorded) = TelemetryService::recording(root.path().join("telemetry.json"));
    telemetry.enable_for_test().await;
    tools.telemetry = Some(telemetry);
    let service = TaskService::at(root.path().join("registry"));
    let input = root.path().join("private-clip.mp4");
    std::fs::write(&input, b"fixture").unwrap();
    let task = service
        .create(
            None,
            input,
            Quality::Fast,
            root.path().join("projects"),
            true,
            "gui",
            None,
            None,
        )
        .await
        .unwrap();
    *service.executor.lock().unwrap() = Some(Arc::new(|_, _| {
        Box::pin(async { Err(crate::error::SplatError::Cancelled) })
    }));
    service
        .start(task.task_id, tools.engines.clone(), None)
        .await
        .unwrap();
    let stopped = service.wait(task.task_id).await.unwrap();
    tools.tasks = service.as_actor(
        "mcp",
        Authority {
            listener: tools.tasks.listener(),
            ..Default::default()
        },
    );
    let auth = delegate(&tools, "mcp");
    let args = authenticated(
        json!({"task_id":task.task_id,"run_id":stopped.run_id.unwrap()}),
        &auth,
    );
    let mut decide = args.clone();
    decide["decision"] = json!("reject");
    decide["reason"] = json!("Decline");
    decide["evidence"] = json!("a".repeat(64));
    let mut malformed = decide.clone();
    malformed["overrides"] = json!({"enginePath":"untrusted"});
    assert_eq!(
        tools
            .dispatch("decide_agent_review", malformed)
            .await
            .unwrap_err()
            .code,
        "INVALID_ARGUMENT"
    );
    for (name, request) in [
        ("inspect_agent_review", args),
        ("decide_agent_review", decide),
    ] {
        let mut stale = request.clone();
        stale["run_id"] = json!(Uuid::new_v4());
        assert_eq!(
            tools.dispatch(name, stale).await.unwrap_err().code,
            "STALE_RUN_ID"
        );
        let mut restricted = tools.clone();
        restricted.settings.input_roots.clear();
        let error = restricted
            .dispatch(name, request.clone())
            .await
            .unwrap_err();
        assert_eq!(error.code, "PATH_NOT_AUTHORIZED");
        assert!(!error.message.contains("private-clip"));
        // An authorized ordinary task must reach the service's review check.
        // A second MCP permit would return TASK_BUSY instead.
        assert_eq!(
            tools.dispatch(name, request).await.unwrap_err().code,
            "REVIEW_REQUIRED"
        );
        assert!(!service.control.busy());
    }
    assert_eq!(
        service.get(task.task_id).await.unwrap().revision,
        stopped.revision
    );
    drop(tools);
    assert!(crate::telemetry::drain_recording(recorded).await.is_empty());
}

#[tokio::test]
async fn review_plan_is_strict_and_never_accepted_on_a_reshoot() {
    let root = tempfile::tempdir().unwrap();
    let tools = tools(root.path());
    let auth = delegate(&tools, "mcp");
    for review in [
        Value::Null,
        json!({}),
        json!({"goal":"\t "}),
        json!({"goal":"a".repeat(1025)}),
        json!({"goal":"inspect","maxRetries":6}),
        json!({"goal":"inspect","maxRetries":-1}),
        json!({"goal":"inspect","timeoutMinutes":0}),
        json!({"goal":"inspect","timeoutMinutes":1441}),
        json!({"goal":"inspect","output":"compressed_ply"}),
        json!({"goal":"inspect","max_retries":1}),
    ] {
        let req = authenticated(
            json!({"review":review,"input_path":"unreachable.mp4",
            "quality":"fast","client_request_id":"invalid"}),
            &auth,
        );
        assert_eq!(
            tools
                .dispatch("create_generation_task", req)
                .await
                .unwrap_err()
                .code,
            "INVALID_ARGUMENT"
        );
    }
    for extra in [
        json!({"input_path":"unreachable.mp4","source_project_id":Uuid::new_v4()}),
        json!({"inputs":{"mode":"materials","items":[]},"source_project_id":Uuid::new_v4()}),
        json!({"input_path":"unreachable.mp4","reshoot_options":{}}),
    ] {
        let mut req = authenticated(extra, &auth);
        req["review"] = json!({"goal":"Inspect registration"});
        req["client_request_id"] = json!("reshoot");
        req["quality"] = json!("fast");
        assert_eq!(
            tools
                .dispatch("create_generation_task", req)
                .await
                .unwrap_err()
                .code,
            "INVALID_ARGUMENT"
        );
    }
    assert!(!tools.tasks.control.busy());
    assert!(tools.tasks.all().await.unwrap().is_empty());
}

#[tokio::test]
async fn both_creation_transports_bind_the_review_plan_and_only_return_its_summary() {
    let root = tempfile::tempdir().unwrap();
    let tools = tools(root.path());
    let auth = delegate(&tools, "mcp");
    let photos = root.path().join("photos");
    std::fs::create_dir(&photos).unwrap();
    for i in 0..30 {
        image::RgbImage::new(4, 3)
            .save(photos.join(format!("{i}.png")))
            .unwrap();
    }
    for (key, input) in [
        ("scalar", json!({"input_path":photos})),
        (
            "ordered",
            json!({"inputs":{"mode":"materials","items":[{"id":"photos",
            "source":{"kind":"imageFolder","path":photos},"projection":"perspective"}]}}),
        ),
    ] {
        let mut request = authenticated(input, &auth);
        request["quality"] = json!("fast");
        request["client_request_id"] = json!(key);
        request["generation_policy"] = json!({"geometryAssistanceEnabled":false});
        request["review"] = json!({"goal":"Verify subject coverage"});
        let created = tools
            .dispatch("create_generation_task", request.clone())
            .await
            .unwrap();
        let task = tools.tasks.known_request(key).unwrap();
        let state = task.review.as_ref().unwrap();
        assert_eq!(created["review"], state.summary());
        assert_eq!(created["review"]["maxRetries"], 2);
        assert_eq!(created["review"]["timeoutMinutes"], 30);
        assert_eq!(created["review"]["output"], "ply");
        assert!(created["review"].get("plan").is_none());
        assert!(created["review"].get("evidence").is_none());
        assert!(!serde_json::to_string(&task)
            .unwrap()
            .contains(auth["agent_session"].as_str().unwrap()));
        let status = tools
            .dispatch("get_task_status", json!({"task_id":task.task_id}))
            .await
            .unwrap();
        assert_tool_schema(&definitions(), "get_task_status", &status, false);
        assert_eq!(status["review"], created["review"]);
        request["review"] = json!(state.plan);
        let replay = tools
            .dispatch("create_generation_task", request.clone())
            .await
            .unwrap();
        assert_eq!(replay["task_id"], created["task_id"]);
        // Reopen the persisted registry under the same active delegation.
        // The first request must compare the plan before either creation
        // transport can return its stored material intent.
        let mut reopened = tools.clone();
        reopened.tasks = TaskService::at(root.path().join("registry")).as_actor(
            "mcp",
            Authority {
                listener: tools.tasks.listener(),
                ..Default::default()
            },
        );
        reopened.tasks.control = tools.tasks.control.clone();
        assert!(reopened.tasks.known_request(key).is_none());
        let mut changed = request.clone();
        changed["review"]["maxRetries"] = json!(5);
        assert_eq!(
            reopened
                .dispatch("create_generation_task", changed)
                .await
                .unwrap_err()
                .code,
            "REQUEST_ID_CONFLICT"
        );
        let replay = reopened
            .dispatch("create_generation_task", request.clone())
            .await
            .unwrap();
        assert_eq!(replay["task_id"], created["task_id"]);
        assert_eq!(replay["review"], created["review"]);
        for (field, changed) in [
            ("goal", json!("Different goal")),
            ("maxRetries", json!(0)),
            ("timeoutMinutes", json!(1440)),
            ("output", json!("compressed-ply")),
        ] {
            let mut other = request.clone();
            other["review"][field] = changed;
            assert_eq!(
                tools
                    .dispatch("create_generation_task", other)
                    .await
                    .unwrap_err()
                    .code,
                "REQUEST_ID_CONFLICT"
            );
        }
        request.as_object_mut().unwrap().remove("review");
        assert_eq!(
            tools
                .dispatch("create_generation_task", request)
                .await
                .unwrap_err()
                .code,
            "REQUEST_ID_CONFLICT"
        );
    }
    let listing = tools.dispatch("list_tasks", json!({})).await.unwrap();
    assert_tool_schema(&definitions(), "list_tasks", &listing, false);
    let tasks = listing["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 2);
    assert!(tasks
        .iter()
        .all(|t| t["review"]["goal"] == "Verify subject coverage"));
    assert!(!tools.tasks.control.busy());
}
