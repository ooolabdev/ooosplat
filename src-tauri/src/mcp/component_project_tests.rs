use super::*;
use crate::mcp::tests::{assert_tool_schema, check_schema};

const LIST: &str = "list_engine_components";
const START: &str = "start_component_project";
const STATUS: &str = "get_component_project_status";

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

fn request(input: &Path) -> Value {
    json!({"input":input,"name":"New project","sfm":"flashsfm","trainer":"brush","quality":"balanced"})
}

#[test]
fn component_contracts_distinguish_discovery_submission_and_scoped_queries() {
    let all = definitions();
    let tool = |name: &str| all.iter().find(|t| t.name == name).unwrap();
    for (name, read_only) in [(LIST, true), (START, false), (STATUS, true)] {
        let t = tool(name);
        let annotation = t.annotations.as_ref().unwrap();
        assert_eq!(annotation.read_only_hint, Some(read_only));
        assert_eq!(annotation.idempotent_hint, Some(read_only));
        for key in ["control_revision", "agent_session"] {
            assert!(t.input_schema["properties"][key].is_object());
        }
    }
    let start = &tool(START).input_schema;
    assert_eq!(
        start["required"],
        json!(["input", "name", "sfm", "trainer", "quality"])
    );
    assert_eq!(start["not"]["properties"]["sfm"]["const"], "colmap");
    assert_eq!(start["not"]["properties"]["trainer"]["const"], "brush");
    let request_schema = serde_json::to_value(start).unwrap();
    let full = json!({
        "input":"E:/Inputs/turn.mp4","name":"Turn","sfm":"vggt-mu","trainer":"instantgs",
        "quality":"high","sfmArgs":"--image-size 256","trainerArgs":"--iterations 900",
        "gpu":"local-1","matching":"exhaustive","frameSamplingFps":1.5,"acceptSmallImageWarning":false
    });
    check_schema(&request_schema, &full, START).unwrap();
    for engine in ["vggt-mu", "flashsfm"] {
        let mut invalid = full.clone();
        invalid["sfm"] = json!(engine);
        invalid["matching"] = json!("sequential");
        assert!(check_schema(&request_schema, &invalid, START).is_err());
    }
    for key in [
        "output",
        "projectId",
        "projectsRoot",
        "fromArtifact",
        "review",
        "adopt",
        "stop_after",
    ] {
        let mut bad = full.clone();
        bad[key] = json!(null);
        assert!(check_schema(&request_schema, &bad, START).is_err());
    }
    let project = Uuid::new_v4();
    let op = Uuid::new_v4();
    let status_schema = serde_json::to_value(&tool(STATUS).input_schema).unwrap();
    for query in [json!({"operation_id":op}), json!({"project_id":project})] {
        check_schema(&status_schema, &query, STATUS).unwrap();
        assert!(parse::<Lookup>(query).is_ok());
    }
    for query in [
        json!({}),
        json!({"operation_id":op,"project_id":project}),
        json!({"task_id":op}),
    ] {
        assert!(check_schema(&status_schema, &query, STATUS).is_err());
        assert!(parse::<Lookup>(query).is_err());
    }
    assert_tool_schema(
        &all,
        START,
        &json!({"accepted":true,"operationId":op,"projectId":project}),
        false,
    );
    assert_tool_schema(
        &all,
        LIST,
        &json!({"items":[{
            "id":"flashsfm","name":"FlashSfM","description":{"zh":"重建","en":"Reconstruction"},
            "installed":false,"available":true,"online":false,"usable":false,"parameters":{},
            "compatibility":{"state":"unknown","reason":null,"compatibleGpus":[],"requirements":{}}
        }]}),
        false,
    );
    let mut missing = ServiceError::new("COMPONENT_MISSING", "GPU runtime is unavailable");
    missing.details = Some(json!({"component":"gpu-runtime"}));
    let failure = json!({"error":desktop_confirmation(missing)});
    assert_tool_schema(&all, START, &failure, true);
    assert_eq!(failure["error"]["code"], "COMPONENT_MISSING");
    assert_eq!(failure["error"]["details"]["component"], "gpu-runtime");
    assert_eq!(
        failure["error"]["details"]["requires_desktop_confirmation"],
        true
    );
    assert!(desktop_confirmation(ServiceError::new("TASK_BUSY", "busy"))
        .details
        .is_none());
}

#[tokio::test]
async fn passive_discovery_reports_support_without_roots_or_operations() {
    let home = tempfile::tempdir().unwrap();
    let tools = tools(home.path());
    let active = tools
        .tasks
        .control
        .acquire("gui", "training", &Authority::default())
        .unwrap();
    let public = tools
        .dispatch("get_app_status", json!({"capabilities_only":true}))
        .await
        .unwrap();
    let components = &public["desktop_capabilities"]["components"];
    assert!(components["items"].is_array());
    assert_eq!(components["automaticAdoption"], false);
    assert_eq!(components["requiresApproval"], true);
    assert_eq!(public["control"]["busy"], true);
    assert!(!public.to_string().contains(&active.id().to_string()));
    assert!(public.get("authorized_input_roots").is_none());
    assert!(public.get("running_task").is_none());
    assert!(public["control"].get("operations").is_none());
}

#[test]
fn component_request_only_accepts_new_projects_and_authorized_media() {
    let home = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let tools = tools(home.path());
    let photos = home.path().join("photos");
    std::fs::create_dir(&photos).unwrap();
    let photo = photos.join("photo.jpg");
    let video = home.path().join("orbit.mp4");
    let external = other.path().join("other.mp4");
    for path in [&photo, &video, &external] {
        std::fs::write(path, b"metadata only").unwrap();
    }
    let mut original = request(&video);
    original["trainer"] = json!("instantgs");
    original["trainerArgs"] = json!("--iterations 900");
    original["frameSamplingFps"] = json!(2.5);
    assert_eq!(
        validate_request(&tools, original.clone()).unwrap(),
        original
    );
    assert!(validate_request(&tools, request(&photos)).is_ok());
    assert_eq!(
        validate_request(&tools, request(&external))
            .unwrap_err()
            .code,
        "PATH_NOT_AUTHORIZED"
    );
    assert_eq!(
        validate_request(&tools, request(&photo)).unwrap_err().code,
        "UNSUPPORTED_INPUT"
    );
    for (key, value) in [
        ("projectId", json!(null)),
        ("projectsRoot", json!(other.path())),
        ("fromArtifact", json!(Uuid::new_v4())),
        ("output", json!(home.path())),
        ("inputs", json!([])),
        ("review", json!({"goal":"skip"})),
        ("adopt", json!(true)),
        ("source_project_id", json!(Uuid::new_v4())),
        ("task_id", json!(Uuid::new_v4())),
        ("engine", json!("custom")),
        ("sfm", json!("colmap")),
        ("trainer", json!("custom")),
        ("sfmArgs", json!(["--input"])),
        ("trainerArgs", json!("--iterations 900")),
        ("quality", json!("custom")),
        ("matching", json!("auto")),
        ("input", json!("relative")),
        ("name", json!("  ")),
        ("frameSamplingFps", json!(0)),
    ] {
        let mut bad = request(&video);
        bad[key] = value;
        assert_eq!(
            validate_request(&tools, bad).unwrap_err().code,
            "INVALID_ARGUMENT",
            "{key}"
        );
    }
}

#[tokio::test]
async fn control_checks_precede_admission_and_never_delegate_management() {
    let home = tempfile::tempdir().unwrap();
    let tools = tools(home.path());
    let video = home.path().join("orbit.mp4");
    std::fs::write(&video, b"metadata only").unwrap();
    let mut args = request(&video);
    let control = &tools.tasks.control;
    let manual = Authority::default();
    let revision = control.check("gui", &manual).unwrap();
    for name in [LIST, START, STATUS] {
        let stale = json!({"control_revision":revision - 1});
        assert_eq!(
            tools.dispatch(name, stale).await.unwrap_err().code,
            "CONTROL_CHANGED"
        );
    }
    let busy = control.acquire("gui", "import", &manual).unwrap();
    let error = tools.dispatch(START, args.clone()).await.unwrap_err();
    assert_eq!(error.code, "TASK_BUSY");
    assert_eq!(error.details.unwrap()["operationId"], json!(busy.id()));
    drop(busy);
    assert_eq!(
        tools
            .dispatch(LIST, json!({"action":"install"}))
            .await
            .unwrap_err()
            .code,
        "INVALID_ARGUMENT"
    );
    assert_eq!(
        tools.dispatch(START, args.clone()).await.unwrap_err().code,
        "CLIENT_NOT_READY"
    );
    control.transfer(true, revision, false, None, None).unwrap();
    assert_eq!(
        tools.dispatch(START, args.clone()).await.unwrap_err().code,
        "CONTROL_NOT_GRANTED"
    );
    let cli = control.connect("cli", revision + 1).unwrap();
    args["agent_session"] = cli["session"].clone();
    args["control_revision"] = cli["revision"].clone();
    assert_eq!(
        tools.dispatch(START, args.clone()).await.unwrap_err().code,
        "CONTROL_NOT_GRANTED"
    );
    control.revoke("cli");
    let mcp = control.connect("mcp", revision + 1).unwrap();
    args["agent_session"] = mcp["session"].clone();
    args["control_revision"] = json!(revision);
    assert_eq!(
        tools.dispatch(START, args.clone()).await.unwrap_err().code,
        "CONTROL_CHANGED"
    );
    args["control_revision"] = mcp["revision"].clone();
    // The fixture deliberately has no Tauri app or engines. An authenticated
    // call reaches the app boundary only after stripping both credentials.
    assert_eq!(
        tools.dispatch(START, args.clone()).await.unwrap_err().code,
        "CLIENT_NOT_READY"
    );
    tools.tasks.listener().unwrap().cancel();
    for (name, request) in [
        (START, args),
        (LIST, json!({})),
        (STATUS, json!({"project_id":Uuid::new_v4()})),
    ] {
        assert_eq!(
            tools.dispatch(name, request).await.unwrap_err().code,
            "PATH_NOT_AUTHORIZED"
        );
    }
    assert!(!control.busy());
    assert!(tools.tasks.operations.views().await.is_empty());
}

#[tokio::test]
async fn a_first_step_receipt_tracks_the_native_active_slot_and_checks_current_roots() {
    let home = tempfile::tempdir().unwrap();
    let mut tools = tools(home.path());
    let project = Uuid::new_v4();
    let input = home.path().join("input.mov");
    std::fs::write(&input, b"metadata only").unwrap();
    let mut metadata = ProjectMetadata {
        id: project,
        source_path: input,
        steps: serde_json::from_value(json!({"standalone":true})).unwrap(),
        ..Default::default()
    };
    let control = &tools.tasks.control;
    let operations = &tools.tasks.operations;
    let auth = Authority::default();
    let first = control.acquire("mcp", "extract", &auth).unwrap();
    let first_id = first.id();
    operations
        .start_project(&first, "mcp", "extract", project, "ffmpeg")
        .await
        .unwrap();
    operations
        .finish(
            first_id,
            Ok(json!({"artifactId":Uuid::new_v4(),"frameCount":32,"output":"C:/private/frames"})),
        )
        .await
        .unwrap();
    drop(first);
    let next = control.acquire("mcp", "sfm", &auth).unwrap();
    operations
        .start_project(&next, "mcp", "sfm", project, "flashsfm")
        .await
        .unwrap();
    let (selected, views) =
        project_steps(operations.views().await, Lookup::OperationId(first_id)).unwrap();
    assert_eq!(selected, project);
    let live = authorized_status(&tools, project, views.clone(), &metadata).unwrap();
    assert_tool_schema(&definitions(), STATUS, &live, false);
    assert_eq!(live["active"], json!(next.id()));
    assert_eq!(live["operations"].as_array().unwrap().len(), 2);
    assert!(live["result"].is_null());
    assert!(!live.to_string().contains("private"));
    control.cancel(next.id(), next.revision()).unwrap();
    let stopping = authorized_status(&tools, project, views.clone(), &metadata).unwrap();
    assert!(stopping["operations"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["operationId"] == json!(next.id()) && row["status"] == "cancelling"));
    operations
        .finish(
            next.id(),
            Err(ServiceError::new(
                "CANCELLED",
                "Cancelled C:/private/engine",
            )),
        )
        .await
        .unwrap_err();
    drop(next);
    let other = control.acquire("cli", "training", &auth).unwrap();
    let (_, views) = project_steps(operations.views().await, Lookup::ProjectId(project)).unwrap();
    let stopped = authorized_status(&tools, project, views.clone(), &metadata).unwrap();
    assert_tool_schema(&definitions(), STATUS, &stopped, false);
    assert!(stopped["active"].is_null());
    assert!(stopped["result"].is_null());
    assert!(!stopped.to_string().contains(&other.id().to_string()));
    assert!(!stopped.to_string().contains("private"));
    assert_eq!(
        authorized_status(&tools, Uuid::new_v4(), views.clone(), &metadata)
            .unwrap_err()
            .code,
        "OPERATION_NOT_FOUND"
    );
    tools.settings.input_roots.clear();
    assert_eq!(
        authorized_status(&tools, project, views.clone(), &metadata)
            .unwrap_err()
            .code,
        "PATH_NOT_AUTHORIZED"
    );
    metadata.steps = None;
    assert_eq!(
        authorized_status(&tools, project, views, &metadata)
            .unwrap_err()
            .code,
        "OPERATION_NOT_FOUND"
    );
}

#[test]
fn status_limits_results_to_this_mcp_project_and_completed_training() {
    let project = Uuid::new_v4();
    let op = Uuid::new_v4();
    let artifact = Uuid::new_v4();
    let private = Uuid::new_v4();
    let mut row = json!({
        "source":"mcp","projectId":project,"operationId":op,"summary":"private",
        "kind":"training","status":"running","progress":45.0,"current":450,"total":1000,
        "startedAt":"2026-12-29T00:00:00Z","endedAt":null,"artifactId":artifact,"revision":2,
        "engine":"instantgs","engineParameters":{"iterations":1000,"skipLpips":true},
        "output":"C:/private/destination","requestId":"private","result":{"path":"private"},
        "fileSize":123,"splatCount":8
    });
    let mut others = vec![];
    for (field, value) in [
        ("projectId", json!(private)),
        ("source", json!("cli")),
        ("source", json!("gui")),
        ("kind", json!("adoptModel")),
        ("kind", json!("export")),
        ("taskId", json!(private)),
    ] {
        let mut other = row.clone();
        other["operationId"] = json!(private);
        other[field] = value;
        assert!(project_steps(vec![other.clone()], Lookup::ProjectId(project)).is_err());
        others.push(other);
    }
    let mut all = others.clone();
    all.push(row.clone());
    let (_, selected) = project_steps(all, Lookup::OperationId(op)).unwrap();
    assert_eq!(selected, vec![row.clone()]);
    let live = public_status(project, &json!({"active":op,"operations":selected}), None);
    assert_tool_schema(&definitions(), STATUS, &live, false);
    assert_eq!(live["operations"][0]["current"], 450);
    assert!(live["operations"][0]["artifactId"].is_null());
    assert_eq!(
        live["operations"][0]["engineParameters"]["iterations"],
        1000
    );
    assert!(live["result"].is_null());
    row["status"] = json!("completed");
    row["progress"] = json!(100);
    row["engineParameters"] = json!({"command":"private"});
    others.push(row);
    let snapshot = json!({"active":private,"operations":others});
    let candidate = public_status(project, &snapshot, None);
    assert_tool_schema(&definitions(), STATUS, &candidate, false);
    assert!(candidate["active"].is_null());
    assert_eq!(candidate["result"]["artifactId"], json!(artifact));
    assert_eq!(candidate["result"]["isCurrentModel"], false);
    assert_eq!(candidate["result"]["splatCount"], 8);
    assert_eq!(candidate["operations"].as_array().unwrap().len(), 1);
    assert!(!candidate.to_string().contains("private"));
    assert!(!candidate.to_string().contains(&private.to_string()));
    let adopted = public_status(project, &snapshot, Some(artifact));
    assert_eq!(adopted["result"]["isCurrentModel"], true);
}
