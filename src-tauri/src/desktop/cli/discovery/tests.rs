use super::*;
use crate::desktop::cli::{parse, Commands};
use crate::pipeline::stage_control::StageOverrides;

fn query(args: &[&str]) -> Value {
    let mut args = args.iter().map(ToString::to_string).collect::<Vec<_>>();
    args.push("--schema".into());
    schema_request(&args)
        .unwrap()
        .unwrap_or_else(|e| panic!("{args:?}: {e}"))
}

fn has(array: &Value, text: &str) -> bool {
    array
        .as_array()
        .is_some_and(|items| items.iter().any(|v| v == text))
}

fn accepted(args: &[&str]) -> bool {
    parse(&args.iter().map(ToString::to_string).collect::<Vec<_>>()).is_ok()
}

#[test]
fn optional_components_require_explicit_engines_and_whole_sfm() {
    let sfm = query(&["sfm"]);
    assert!(has(&sfm["properties"]["engine"]["enum"], "flashsfm"));
    assert_eq!(
        sfm["constraints"]["optionalEngines"]["vggt-mu"]["maximumImages"],
        32
    );
    for cmd in ["sfm", "train"] {
        let doc = query(&[cmd]);
        assert!(has(&doc["dependentRequired"]["engine-args"], "engine"));
        assert_eq!(doc["properties"]["engine-args"]["maxLength"], 2048);
    }
    let sub = query(&["sfm", "map"]);
    assert_eq!(sub["properties"]["engine"]["enum"], json!(["colmap"]));
    assert!(sub["properties"].get("engine-args").is_none());
    assert_eq!(
        query(&["component", "install"])["constraints"]["startsTransfer"],
        false
    );
}

#[test]
fn every_command_and_group_can_be_discovered_before_supplying_inputs() {
    fn visit(cmd: &Command, path: &mut Vec<String>) {
        let parts = path.iter().map(String::as_str).collect::<Vec<_>>();
        let doc = query(&parts);
        assert_eq!(doc["path"], json!(parts));
        assert_eq!(doc["$schema"], DIALECT);
        assert_eq!(doc["additionalProperties"], false);
        let props = doc["properties"].as_object().unwrap();
        for (key, prop) in props {
            assert_ne!(
                has(&doc["required"], key),
                has(&doc["optional"], key),
                "{parts:?} {key}"
            );
            assert!(prop["type"].is_string(), "{parts:?} {key}");
            assert!(
                prop["description"]
                    .as_str()
                    .is_some_and(|v| !v.trim().is_empty()),
                "missing parameter description: {parts:?} {key}"
            );
            assert!(
                prop["position"].is_number() ^ prop["flag"].is_string(),
                "{parts:?} {key}"
            );
            if let Some(default) = prop.get("default") {
                if let Some(choices) = prop["enum"].as_array() {
                    assert!(choices.contains(default), "{parts:?} {key} {default}");
                }
            }
            if let Some(others) = prop["conflictsWith"].as_array() {
                for other in others {
                    assert!(has(&props[other.as_str().unwrap()]["conflictsWith"], key));
                }
            }
        }
        for (key, deps) in doc["dependentRequired"].as_object().unwrap() {
            assert!(props.contains_key(key));
            assert!(deps
                .as_array()
                .unwrap()
                .iter()
                .all(|dep| props.contains_key(dep.as_str().unwrap())));
        }
        for sub in visible_commands(cmd) {
            assert!(has(&doc["subcommands"], sub.get_name()));
            path.push(sub.get_name().to_owned());
            visit(sub, path);
            path.pop();
        }
    }
    visit(&command_tree(), &mut vec![]);
}

#[test]
fn schema_is_local_and_does_not_echo_arguments_or_consume_escaped_paths() {
    let escaped = ["probe", "--", "--schema"].map(String::from);
    assert!(schema_request(&escaped).is_none());
    assert!(matches!(
        parse(&escaped).unwrap().command,
        Commands::Probe { .. }
    ));
    assert!(!accepted(&["probe"]));
    assert_eq!(query(&["--json", "process"]), query(&["extract"]));
    let batch = query(&["extract"]);
    assert_eq!(batch["properties"]["add-input"]["type"], "array");
    assert_eq!(batch["properties"]["add-input"]["maxItems"], 4095);
    assert_eq!(
        batch["constraints"]["withAdditionalInputs"]["pngAlpha"],
        "fullyOpaqueOnly"
    );
    assert_eq!(query(&["probe", "private-location"]), query(&["probe"]));
    let unknown = ["task", "private-location", "--schema"].map(String::from);
    let error = schema_request(&unknown).unwrap().unwrap_err();
    assert_eq!(error.code, "INVALID_ARGUMENT");
    assert!(!error.to_string().contains("private-location"));
}

#[test]
fn generation_reports_supported_inputs_only_and_preserves_cli_defaults() {
    let doc = query(&["generate"]);
    let p = &doc["properties"];
    assert_eq!(p["input"]["type"], "array");
    assert_eq!(p["input"]["items"]["format"], "path");
    assert_eq!(p["input"]["minItems"], 1);
    assert_eq!(
        doc["oneOf"],
        json!([{"required":["input"]},{"required":["input-manifest"]}])
    );
    assert!(has(&p["input"]["conflictsWith"], "input-manifest"));
    for key in ["colmap-model", "images", "database"] {
        assert!(p.get(key).is_none());
        assert_eq!(doc["unavailable"][key], "colmap_disabled");
    }
    assert_eq!(p["quality"]["enum"], json!(["fast", "balanced", "high"]));
    assert_eq!(p["quality"]["default"], "balanced");
    assert_eq!(p["video-projection"]["default"], "auto");
    assert_eq!(p["auto-retry"]["default"], true);
    assert_eq!(
        p["geometry-assistance"]["default"],
        generation_policy::DEFAULT_GEOMETRY_ASSISTANCE_ENABLED
    );
    assert_eq!(p["geometry-assistance"]["takesValue"], true);
    assert_eq!(p["inspect"]["takesValue"], false);
    assert_eq!(p["inspect"]["default"], false);
    for option in ["dry-run", "request-id", "no-wait", "stop-after"] {
        assert!(has(&p["inspect"]["conflictsWith"], option));
    }
    assert!(p.get("from-artifact").is_none());
    assert!(p.get("project-id").is_none());
    assert!(p.get("new-project").is_none());
    assert_eq!(
        p["stop-after"]["enum"],
        json!(["masks", "reconstruction", "training"])
    );
    assert!(has(
        &p["frame-sampling-ratio"]["conflictsWith"],
        "frame-sampling-fps"
    ));
    assert_eq!(p["frame-sampling-ratio"]["minimum"], 0.001);
    assert_eq!(p["frame-sampling-ratio"]["maximum"], 1.0);
    assert_eq!(p["frame-sampling-fps"]["minimum"], 0.1);
}

#[test]
fn project_commands_and_artifact_filters_are_discoverable_without_a_desktop() {
    let project = query(&["project"]);
    for action in ["create", "list", "inspect"] {
        assert!(has(&project["subcommands"], action));
        let doc = query(&["project", action]);
        assert_eq!(doc["supportsDryRun"], false);
        assert!(doc["properties"].get("dry-run").is_none());
    }
    let create = query(&["project", "create"]);
    assert!(has(&create["required"], "name"));
    assert_eq!(create["properties"]["name"]["flag"], "--name");
    assert_eq!(create["properties"]["name"]["pattern"], r"\S");
    let max = create["properties"]["name"]["maxLength"].as_u64().unwrap() as usize;
    assert!(crate::project::steps::validate_name(&"目".repeat(max)).is_ok());
    assert!(crate::project::steps::validate_name(&"目".repeat(max + 1)).is_err());
    assert_eq!(
        create["properties"]["name"]["allowControlCharacters"],
        false
    );
    let inspect = query(&["project", "inspect"]);
    assert!(has(&inspect["required"], "id"));
    assert_eq!(inspect["properties"]["id"]["position"], 1);
    assert_eq!(inspect["properties"]["id"]["format"], "uuid");

    let list = query(&["artifact", "list"]);
    for key in ["project-id", "task-id"] {
        assert!(has(&list["optional"], key));
        assert_eq!(list["properties"][key]["format"], "uuid");
    }
    assert!(has(
        &list["properties"]["project-id"]["conflictsWith"],
        "task-id"
    ));
    let id = "01234567-89ab-4cde-8012-3456789abcde";
    assert!(accepted(&["artifact", "list", "--project-id", id]));
    assert!(!accepted(&[
        "artifact",
        "list",
        "--project-id",
        id,
        "--task-id",
        id
    ]));
    let adopt = query(&["artifact", "adopt"]);
    assert_eq!(adopt["constraints"]["trainingSetsCurrentModel"], true);
    assert_eq!(adopt["constraints"]["unownedArtifactsReadOnly"], true);
    assert_eq!(
        query(&["train"])["constraints"]["requiresAdoptionForCurrentModel"],
        true
    );
}

#[test]
fn project_selection_preserves_input_choices_and_explicit_artifact_inheritance() {
    for path in [
        &["extract"][..],
        &["process"],
        &["mask"],
        &["sfm"],
        &["sfm", "features"],
        &["sfm", "match"],
        &["sfm", "map"],
        &["geometry"],
        &["train"],
    ] {
        let doc = query(path);
        let p = &doc["properties"];
        assert_eq!(doc["supportsDryRun"], true, "{path:?}");
        assert_eq!(p["project-id"]["format"], "uuid", "{path:?}");
        assert_eq!(p["new-project"]["pattern"], r"\S");
        assert_eq!(p["new-project"]["maxLength"], 128);
        assert!(has(&p["new-project"]["conflictsWith"], "project-id"));
        if matches!(path[0], "extract" | "process" | "mask") {
            assert!(p.get("from-artifact").is_none());
            assert_eq!(
                doc["oneOf"],
                json!([{"required":["project-id"]},{"required":["new-project"]}])
            );
        } else {
            assert_eq!(
                doc["oneOf"],
                json!([{"required":["input"]},{"required":["from-artifact"]}])
            );
            if matches!(path, ["sfm"] | ["sfm", "features"]) {
                assert_eq!(
                    doc["anyOf"],
                    json!([
                        {"required":["project-id"]}, {"required":["new-project"]}, {"required":["from-artifact"]}
                    ])
                );
            } else {
                assert_eq!(doc["dependentRequired"]["input"], json!(["project-id"]));
            }
            assert!(has(&p["from-artifact"]["conflictsWith"], "new-project"));
            assert!(!has(&p["from-artifact"]["conflictsWith"], "project-id"));
            assert_eq!(p["from-artifact"]["requiresProject"], true);
            assert_eq!(p["project-id"]["defaultSource"], "from-artifact");
            assert_eq!(p["project-id"]["mustMatchUpstream"], true);
        }
    }
    for cmd in ["export", "render"] {
        let doc = query(&[cmd]);
        assert!(has(&doc["required"], "project-id"));
        assert!(doc["properties"].get("new-project").is_none());
    }
}

#[test]
fn advertised_numeric_bounds_agree_with_the_cli_and_pipeline_validators() {
    let doc = query(&["generate"]);
    for key in ["steps", "max-resolution", "max-splats", "max-features"] {
        let prop = &doc["properties"][key];
        let max = prop["maximum"].as_u64().unwrap() as u32;
        assert_eq!(prop["minimum"], 1);
        for (n, valid) in [(0, false), (1, true), (max, true), (max + 1, false)] {
            let mut overrides = StageOverrides::default();
            match key {
                "steps" => overrides.training_steps = Some(n),
                "max-resolution" => overrides.max_resolution = Some(n),
                "max-splats" => overrides.max_splats = Some(n),
                _ => overrides.max_features = Some(n),
            }
            assert_eq!(overrides.validate().is_ok(), valid, "{key} {n}");
            assert_eq!(
                accepted(&["generate", "photos", &format!("--{key}"), &n.to_string()]),
                valid
            );
        }
    }
    for (name, value, valid) in [
        ("ratio", "0.001", true),
        ("ratio", "0.0009", false),
        ("ratio", "1", true),
        ("ratio", "1.1", false),
        ("ratio", "NaN", false),
        ("fps", "inf", false),
        ("fps", "0.09", false),
        ("fps", "0.1", true),
        ("fps", "120", true),
    ] {
        assert_eq!(
            accepted(&["plan", "a.mp4", &format!("--frame-sampling-{name}"), value]),
            valid
        );
    }
    assert!(!accepted(&[
        "plan",
        "a.mp4",
        "--frame-sampling-fps",
        "1",
        "--frame-sampling-ratio",
        "1"
    ]));
}

#[test]
fn stage_queries_distinguish_omitted_defaults_and_inapplicable_flags() {
    let sfm = query(&["sfm"]);
    assert_eq!(sfm["properties"]["quality"]["default"], "balanced");
    assert_eq!(sfm["properties"]["matching"]["default"], "exhaustive");
    assert_eq!(
        sfm["properties"]["matching"]["aliases"],
        json!(["--image-order"])
    );
    assert!(sfm["properties"]["input"].get("default").is_none());
    assert!(has(
        &sfm["properties"]["input"]["conflictsWith"],
        "from-artifact"
    ));
    assert!(has(&sfm["required"], "output"));
    assert_eq!(sfm["oneOf"].as_array().unwrap().len(), 2);
    assert!(sfm["allOf"].as_array().unwrap().iter().any(|rule| {
        rule["if"]["properties"]["step"]["enum"] == json!(["match", "map"])
            && has(&rule["then"]["not"]["required"], "new-project")
    }));
    for step in ["features", "match", "map"] {
        let stage = query(&["sfm", step]);
        assert_eq!(stage["command"], format!("sfm {step}"));
        let p = &stage["properties"];
        assert!(p.get("step").is_none());
        assert_eq!(p.get("matching").is_some(), step == "match");
        assert_eq!(
            p.get("accept-small-image-warning").is_some(),
            step == "features"
        );
    }
    let train = query(&["train"]);
    assert_eq!(train["properties"]["quality"]["fallback"], "balanced");
    assert_eq!(
        train["properties"]["quality"]["defaultSource"],
        "geometryArtifactQuality"
    );
    assert_eq!(train["properties"]["steps"]["maximum"], MAX_STEPS);
    assert!(train["properties"].get("stop-after").is_none());
    let create = query(&["artifact", "create"]);
    for key in ["steps", "max-splats", "max-resolution"] {
        assert!(create["properties"].get(key).is_none());
        assert_eq!(create["unavailable"][key], "trainingOnly");
    }
    assert_eq!(
        create["dependentRequired"]["view"],
        json!(["mask-artifact"])
    );
    assert_eq!(
        create["dependentRequired"]["mask-artifact"],
        json!(["view"])
    );
    let resume = query(&["task", "resume"]);
    assert!(has(&resume["required"], "run-id"));
    for cmd in [resume, create] {
        assert_eq!(cmd["constraints"]["pendingReviewRequiresDecision"], true);
    }
    assert!(has(
        &query(&["control", "connect"])["required"],
        "control-revision"
    ));
}

#[test]
fn mask_export_and_render_preserve_clap_choices_and_runtime_constraints() {
    let mask = query(&["mask"]);
    assert_eq!(mask["properties"]["frame"]["default"], 0);
    assert_eq!(mask["properties"]["target"]["type"], "string");
    assert_eq!(mask["dependentRequired"]["shadows"], json!(["foreground"]));
    assert!(has(
        &mask["properties"]["recipe"]["conflictsWith"],
        "target"
    ));
    assert!(has(
        &mask["properties"]["recipe"]["conflictsWith"],
        "panorama"
    ));
    assert!(!accepted(&[
        "mask",
        "input",
        "output",
        "--new-project",
        "Example",
        "--shadows"
    ]));
    let export = query(&["export"]);
    let format = &export["properties"]["format"];
    assert!(has(&format["enum"], "compressed-ply"));
    assert!(!has(&format["enum"], "png"));
    assert_eq!(format["valueAliases"]["compressed_ply"], "compressed-ply");
    assert_eq!(export["properties"]["project-id"]["format"], "uuid");
    let render = query(&["render"]);
    let p = &render["properties"];
    assert!(has(&render["required"], "eye"));
    assert!(has(&render["required"], "target"));
    assert_eq!(p["up"]["default"], json!([0.0, 1.0, 0.0]));
    assert_eq!(p["eye"]["minItems"], 3);
    assert_eq!(p["target"]["maxItems"], 3);
    assert_eq!(p["width"]["default"], 1280);
    assert_eq!(p["height"]["maximum"], 4096);
    assert_eq!(p["fov"]["minimum"], 1);
    assert_eq!(p["fov"]["maximum"], 179);
}

#[test]
fn explicit_review_is_optional_and_valid_only_for_new_generation() {
    let doc = query(&["generate"]);
    let p = &doc["properties"];
    assert!(has(&doc["optional"], "review-goal"));
    assert!(has(&p["review-goal"]["conflictsWith"], "source-project"));
    assert_eq!(p["review-retries"]["default"], 2);
    assert_eq!(p["review-retries"]["maximum"], 5);
    assert_eq!(p["review-timeout-minutes"]["default"], 30);
    assert_eq!(p["review-output"]["default"], "ply");
    assert_eq!(
        doc["dependentRequired"]["review-output"],
        json!(["review-goal"])
    );
    assert!(!accepted(&["generate", "photos", "--review-output", "ply"]));
    let inspect = query(&["review", "inspect"]);
    assert_eq!(inspect["dependentRequired"]["crop"], json!(["view"]));
    assert_eq!(inspect["properties"]["crop"]["maxItems"], 4);
    assert_eq!(
        inspect["properties"]["crop"]["prefixItems"][2]["maximum"],
        2048
    );
    assert_eq!(inspect["properties"]["offset"]["default"], 0);
    assert_eq!(inspect["properties"]["limit"]["default"], 8);
    assert_eq!(inspect["properties"]["limit"]["maximum"], 32);
    let decide = query(&["review", "decide"]);
    assert!(has(&decide["properties"]["decision"]["enum"], "correct"));
    assert!(has(&decide["required"], "evidence"));
    assert!(has(&decide["required"], "reason"));
    assert!(has(&decide["required"], "agent-session"));
    assert!(has(&decide["required"], "control-revision"));
    assert_eq!(decide["properties"]["reason"]["maxLength"], 1024);
    assert_eq!(decide["properties"]["evidence"]["minLength"], 64);
    let patch = &decide["properties"]["patch"]["contentSchema"];
    assert_eq!(patch["properties"]["strokes"]["maxItems"], 64);
    assert_eq!(patch["constraints"]["maxTotalPoints"], 4096);
    assert_eq!(
        decide["constraints"]["retryOverridesByStage"]["reconstruction"],
        json!(["matching", "max-features"])
    );
    assert_eq!(
        decide["constraints"]["retryOverridesByStage"]["delivery"],
        json!(["steps", "max-resolution", "max-splats"])
    );
    assert!(decide["properties"].get("dry-run").is_none());
}

#[test]
fn cached_devices_only_report_public_selection_fields() {
    let mut inventory: gpu_selection::GpuInventory = serde_json::from_value(json!({
        "recommendedDeviceId":"gpu-123",
        "devices":[{
            "localDeviceId":"gpu-123", "name":"Example adapter", "deviceKind":"discreteGpu",
            "vendor":"Example", "driver":"private-driver", "adapterIndex":3, "totalMemoryMb":4096,
            "colmapCompatible":true, "colmapGpuIndex":9, "recommended":true,
            "selectionConfidence":"uniqueModel", "duplicateModel":false
        }]
    }))
    .unwrap();
    let snapshot = devices(Some(inventory.clone()));
    assert_eq!(snapshot["state"], "cached");
    assert_eq!(snapshot["devices"][0]["localDeviceId"], "gpu-123");
    assert_eq!(snapshot["recommendedDeviceId"], "gpu-123");
    assert_eq!(snapshot["devices"][0]["name"], "Example adapter");
    assert!(snapshot["devices"][0].get("adapterIndex").is_none());
    assert!(snapshot["devices"][0].get("driver").is_none());
    inventory.devices[0].name = r"C:\private-driver".into();
    assert!(!devices(Some(inventory))
        .to_string()
        .contains("private-driver"));
}

#[test]
fn capabilities_check_each_mask_revision_in_the_supplied_profile() {
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path().join("isolated-profile");
    let inspect = || model_status_at(Some(&profile), None);
    let initial = inspect();
    let sam = initial
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == "sam")
        .unwrap();
    assert_eq!(sam["state"], "missing");
    assert!(!profile.exists());

    // Mimic a published but incomplete SAM installation. Leave DINO absent.
    let root = profile.join("mask-models");
    std::fs::create_dir_all(root.join(format!("sam-{}", sam["version"].as_str().unwrap())))
        .unwrap();
    let models = inspect();
    for (id, state) in [("sam", "invalid"), ("dino", "missing")] {
        let model = models
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == id)
            .unwrap();
        assert_eq!(model["state"], state);
        assert_eq!(model["available"], false);
        assert_eq!(model["verified"], false);
        assert!(model.get("files").is_none());
        assert!(model.get("repo").is_none());
    }
    assert_eq!(std::fs::read_dir(root).unwrap().count(), 1);
    assert!(!models.to_string().contains("isolated-profile"));
}

#[test]
fn model_presence_is_metadata_only_and_ignores_redirected_weights() {
    use crate::mask_models::{installation_hint, Model};
    use std::fs;
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path().join("isolated-profile");
    let model: Model = serde_json::from_value(json!({
        "id":"sam","name":"Fixture","version":"v1","license":"fixture","repo":"example",
        "files":[{"path":"private/weights.bin","bytes":4,"sha256":"deliberately-invalid"}]
    }))
    .unwrap();
    let hint = || installation_hint(&model, &profile);
    assert_eq!(hint(), "missing");
    assert!(!profile.exists());
    let models = profile.join("mask-models");
    fs::create_dir_all(&models).unwrap();
    assert_eq!(hint(), "missing");
    let dir = models.join("sam-v1");
    fs::create_dir(&dir).unwrap();
    assert_eq!(hint(), "invalid");
    let file = dir.join("weights.bin");
    fs::write(&file, b"x").unwrap();
    assert_eq!(hint(), "invalid");
    fs::write(&file, b"abcd").unwrap();
    assert_eq!(hint(), "unverified");
    let target = temp.path().join("other-weights");
    fs::rename(&file, &target).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &file).unwrap();
    #[cfg(windows)]
    if let Err(error) = std::os::windows::fs::symlink_file(&target, &file) {
        if error.raw_os_error() == Some(1314) {
            return; // Windows requires the symbolic link privilege or Developer Mode.
        }
        panic!("{error}");
    }
    assert_eq!(hint(), "invalid");
}

#[test]
fn capabilities_are_passive_redacted_and_keep_legacy_fields() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("private-configuration");
    let service = TaskService::at(root.clone());
    let engines = EnginePaths {
        root: temp.path().into(),
        brush: temp.path().join("private-brush"),
        colmap: temp.path().join("private-colmap"),
        ffmpeg: temp.path().join("private-ffmpeg"),
        ffprobe: temp.path().join("private-ffprobe"),
    };
    std::fs::write(&engines.ffmpeg, b"unverified file").unwrap();
    let before = service.control.snapshot(vec![]);
    let value = capabilities(&service, &engines);
    assert_eq!(service.control.snapshot(vec![]), before);
    assert!(!root.exists());
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
    assert_eq!(value["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(value["requiresDesktop"], true);
    assert_eq!(value["protocolVersion"], PROTOCOL_VERSION);
    assert_eq!(value["aliases"]["process"], "extract");
    assert_eq!(value["schema"]["requiresDesktop"], false);
    assert!(has(&value["generationSteps"], "publication"));
    for stop in value["stopAfter"].as_array().unwrap() {
        assert!(has(&value["generationSteps"], stop.as_str().unwrap()));
    }
    assert!(has(&value["dryRun"]["commands"], "artifact create"));
    assert_eq!(value["dryRun"]["createsProject"], false);
    assert_eq!(value["limits"]["standaloneProject"]["required"], true);
    assert_eq!(
        value["limits"]["standaloneProject"]["inheritFrom"],
        "--from-artifact"
    );
    for action in ["project list", "project create", "project inspect"] {
        assert!(has(&value["actions"], action));
        assert!(!has(&value["dryRun"]["commands"], action));
    }
    assert!(!has(&value["dryRun"]["commands"], "task cancel"));
    assert!(has(&value["outputs"]["exportFormats"], "spz"));
    assert!(has(&value["inputs"]["imageExtensions"], "jpeg"));
    for ext in value["inputs"]["videoExtensions"].as_array().unwrap() {
        let path = format!("video.{}", ext.as_str().unwrap());
        assert!(crate::video::is_video_file(Path::new(&path)));
    }
    for command in [
        "generate", "process", "extract", "project", "task", "artifact", "review",
    ] {
        assert!(has(&value["commands"], command));
    }
    assert_eq!(
        value["stopAfter"],
        json!(["masks", "reconstruction", "training"])
    );
    assert_eq!(value["inputs"]["colmapDirectImport"], false);
    assert_eq!(value["desktop"]["ready"], true);
    assert_eq!(value["desktop"]["revision"], before["revision"]);
    assert_eq!(value["devices"]["state"], "unknown");
    assert!(value["devices"]["devices"].is_null());
    for id in ["sam", "dino"] {
        let model = value["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["id"] == id)
            .unwrap();
        assert_eq!(model["verified"], false);
        assert_ne!(model["available"], true);
        #[cfg(not(feature = "e2e"))]
        assert_eq!(model["state"], "unknown");
    }
    let engines = value["engines"].as_array().unwrap();
    let ffmpeg = engines.iter().find(|v| v["name"] == "ffmpeg").unwrap();
    assert_eq!(ffmpeg["present"], true);
    assert!(ffmpeg["available"].is_null());
    assert_eq!(ffmpeg["verified"], false);
    assert_eq!(
        engines.iter().find(|v| v["name"] == "brush").unwrap()["state"],
        "missing"
    );
    let encoded = value.to_string();
    for private in [
        "private-",
        "repo\"",
        "sha256",
        "onnx/",
        "operations\"",
        "agent-session",
    ] {
        assert!(!encoded.contains(private));
    }
    let status = desktop_status(&json!({"agent":true, "active":"private-task",
        "session":"private-session","operations":[{"summary":"private-path"}]}));
    assert_eq!(status["busy"], true);
    assert!(!status.to_string().contains("private"));
}
#[test]
fn help_and_execution_share_schema_global_restrictions() {
    for (path, arg) in [
        ("control status", "--dry-run"),
        ("task list", "--stop-after"),
        ("project create", "--request-id"),
        ("sfm features", "--matching"),
        ("sfm map", "--engine-args"),
        ("artifact create", "--max-splats"),
    ] {
        let mut words = path
            .split_whitespace()
            .map(String::from)
            .collect::<Vec<_>>();
        words.push("--help".into());
        let help = parse_request(&words).unwrap_err();
        assert_eq!(help.kind(), clap::error::ErrorKind::DisplayHelp);
        assert!(!help.to_string().contains(arg), "{path} advertised {arg}");
    }
    for words in [
        "--request-id once project create --name x",
        "project create --name x --request-id once",
        "task list --stop-after reconstruction",
        "--dry-run control status",
        "project list --no-wait",
    ] {
        let (_, error) = parse_request(
            &words
                .split_whitespace()
                .map(String::from)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(error.unwrap().code, "INVALID_ARGUMENT", "{words}");
    }
}
