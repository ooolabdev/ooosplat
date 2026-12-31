use serde_json::{json, Value};

pub(super) fn component_project() -> Value {
    let options = json!({"type":"string","maxLength":2048,"description":"Only documented parameters for this optional engine from list_engine_components. Omit for bundled engines. No commands, executables or file destinations."});
    json!({
        "input":{"type":"string","minLength":1,"description":"First authorized absolute path: loose photo, flat photo folder, MP4 or MOV."},
        "additionalInputs":{"type":"array","maxItems":4095,"items":{"type":"string","minLength":1},"description":"More ordered sources. Same size and camera only. No transparency, masks or panoramas. Mixed groups require matching camera metadata."},
        "name":{"type":"string","minLength":1,"maxLength":128,"pattern":r"\S","description":"Display name for a new desktop project."},
        "sfm":{"type":"string","enum":["colmap","flashsfm","vggt-mu"]},
        "trainer":{"type":"string","enum":["brush","instantgs"]},
        "sfmArgs":options,"trainerArgs":options,
        "gpu":{"type":"string","minLength":1,"description":"Local device ID chosen by the user."},
        "quality":{"type":"string","enum":["fast","balanced","high"]},
        "matching":{"type":"string","enum":["sequential","exhaustive"],"description":"COLMAP matching strategy."},
        "acceptSmallImageWarning":{"type":"boolean","description":"Set true only after the user acknowledges the small photo set warning."},
        "frameSamplingFps":{"type":"number","minimum":0.1,"description":"Requested sampling rate for a video."}
    })
}

pub(super) fn extend_components(name: &str, schema: &mut Value) {
    match name {
        "start_component_project" => {
            schema["not"] =
                json!({"properties":{"sfm":{"const":"colmap"},"trainer":{"const":"brush"}}});
            schema["allOf"] = json!([
                {"if":{"properties":{"sfm":{"const":"colmap"}}},"then":{"not":{"required":["sfmArgs"]}}},
                {"if":{"properties":{"sfm":{"const":"flashsfm"}}},"then":{"not":{"required":["matching"]}}},
                {"if":{"properties":{"sfm":{"const":"vggt-mu"}}},"then":{"properties":{"matching":{"const":"exhaustive"}}}},
                {"if":{"properties":{"trainer":{"const":"brush"}}},"then":{"not":{"required":["trainerArgs"]}}}
            ]);
        }
        "get_component_project_status" => {
            schema["oneOf"] = json!([{"required":["operation_id"]},{"required":["project_id"]}]);
        }
        "list_engine_components" => {}
        _ => return,
    }
    schema["dependentRequired"] = json!({"agent_session":["control_revision"]});
}

fn component_catalog() -> Value {
    let flag = json!({"type":"boolean"});
    json!({"type":"object","required":["items"],"properties":{
        "customMaterials":{"type":"object"},
        "items":{"type":"array","items":{
            "type":"object","required":["id","name","description","installed","available","online","usable","compatibility","parameters"],
            "properties":{
                "id":{"type":"string"},"name":{"type":"string"},"version":{"type":"string"},"license":{"type":"string"},
                "dependencies":{"type":"array","items":{"type":"string"}},
                "description":{"type":"object","properties":{"zh":{"type":"string"},"en":{"type":"string"}}},
                "installed":flag,"available":flag,"online":flag,"usable":flag,"updateRequired":flag,
                "installedCompatibleGpus":{"type":"array","items":{"type":"string"}},
                "compatibility":{"type":"object","required":["state","reason","compatibleGpus","requirements"],"properties":{
                    "state":{"type":"string"},"reason":{"type":["string","null"]},
                    "compatibleGpus":{"type":"array","items":{"type":"string"}},"requirements":{"type":"object"}
                }},
                "parameters":{"type":"object"}
            }
        }}
    }})
}

fn component_status(id: &Value, nullable_id: &Value) -> Value {
    let count = json!({"type":["integer","null"],"minimum":0});
    let step = json!({"type":"object","additionalProperties":false,
        "required":["operationId","kind","status","progress","artifactId","error"],"properties":{
            "operationId":id,"kind":{"enum":["extract","sfm","training"]},"engine":{"type":["string","null"]},
            "engineParameters":{"type":["object","null"],"additionalProperties":{"type":["number","boolean"]}},
            "status":{"enum":["preparing","running","cancelling","completed","failed","interrupted","cancelled"]},
            "progress":{"type":["number","null"],"minimum":0,"maximum":100},"current":count,"total":count,
            "startedAt":{"type":"string","format":"date-time"},"endedAt":{"type":["string","null"],"format":"date-time"},
            "error":{"type":["string","null"]},"artifactId":nullable_id,"revision":count,
            "frameCount":count,"samplingFps":{"type":["number","null"]},"fileSize":count,"splatCount":count
        }
    });
    json!({"type":"object","additionalProperties":false,
        "required":["projectId","active","operations","result"],"properties":{
            "projectId":id,"active":nullable_id,
            "operations":{"type":"array","items":step},
            "result":{"type":["object","null"],"additionalProperties":false,
                "required":["operationId","artifactId","revision","fileSize","splatCount","isCurrentModel"],"properties":{
                    "operationId":id,"artifactId":id,"revision":count,"fileSize":count,
                    "splatCount":count,"isCurrentModel":{"type":"boolean"}
                }}
        }
    })
}

fn review_text() -> Value {
    json!({"type":"string","minLength":1,"maxLength":1024,"pattern":r"\S"})
}

fn evidence_id() -> Value {
    json!({"type":"string","pattern":"^[0-9a-fA-F]{64}$","minLength":64,"maxLength":64})
}

fn review_plan() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["goal"],"properties":{
        "goal":review_text(),
        "maxRetries":{"type":"integer","minimum":0,"maximum":5,"default":2},
        "timeoutMinutes":{"type":"integer","minimum":1,"maximum":1440,"default":30},
        "output":{"type":"string","enum":["ply","compressed-ply","sog","spz"],"default":"ply",
            "description":"Requested deliverable format. This does not authorize export."}
    }})
}

pub(super) fn review_inspection(id: &Value) -> Value {
    let index = json!({"type":"integer","minimum":0,"maximum":u32::MAX});
    let size = json!({"type":"integer","minimum":1,"maximum":2048});
    json!({
        "task_id":id,"run_id":id,
        "offset":{"type":"integer","minimum":0,"maximum":u32::MAX,"default":0},
        "limit":{"type":"integer","minimum":1,"maximum":32,"default":8},
        "view":{"type":"string","pattern":"^[0-9a-f]{64}$","description":"Opaque view ID from mask evidence."},
        "crop":{"type":"object","additionalProperties":false,"required":["x","y","width","height"],
            "properties":{"x":index,"y":index,"width":size,"height":size}}
    })
}

pub(super) fn extend_review(name: &str, schema: &mut Value) {
    match name {
        "create_generation_task" => {
            schema["properties"]["review"] = review_plan();
            schema["if"] = json!({"required":["review"]});
            schema["then"] = json!({"required":["control_revision","agent_session"],
                "not":{"anyOf":[{"required":["source_project_id"]},{"required":["reshoot_options"]}]}});
        }
        "inspect_agent_review" => {
            schema["dependentRequired"] = json!({"crop":["view"]});
            schema["if"] = json!({"required":["view"]});
            schema["then"] = json!({"properties":{"offset":{"const":0}}});
        }
        "decide_agent_review" => {
            let training = json!({"anyOf":[{"required":["trainingSteps"]},{"required":["maxResolution"]},{"required":["maxSplats"]}]});
            let reconstruction =
                json!({"anyOf":[{"required":["matching"]},{"required":["maxFeatures"]}]});
            let visual = json!({"required":["visual"],"properties":{"visual":{"const":true}}});
            schema["allOf"] = json!([
                {"if":{"properties":{"decision":{"const":"correct"}}},
                 "then":{"required":["patch"],"allOf":[visual]},"else":{"not":{"required":["patch"]}}},
                {"if":{"properties":{"decision":{"const":"retry"}}},
                 "then":{"required":["overrides"],"properties":{"overrides":{"oneOf":[training,reconstruction]}}},
                 "else":{"properties":{"overrides":{"maxProperties":0}}}},
                {"if":{"required":["overrides"],"properties":{"overrides":training}},"then":visual}
            ]);
        }
        _ => {}
    }
}

pub(super) fn review_decision(id: &Value) -> Value {
    let point = json!({"type":"array","minItems":2,"maxItems":2,
        "items":{"type":"integer","minimum":0,"maximum":u32::MAX}});
    let patch = json!({"type":"object","additionalProperties":false,"required":["view","strokes"],
        "description":"One inspected mask view in full-size pixels. Use at most 4096 points across all strokes.",
        "properties":{
            "view":{"type":"string","pattern":"^[0-9a-f]{64}$"},
            "strokes":{"type":"array","minItems":1,"maxItems":64,"items":{
                "type":"object","additionalProperties":false,"required":["mode","radius","points"],
                "properties":{"mode":{"type":"string","enum":["restore","exclude"]},
                    "radius":{"type":"integer","minimum":1,"maximum":1024},
                    "points":{"type":"array","minItems":1,"maxItems":4096,"items":point}}
            }}
        }
    });
    json!({
        "task_id":id,"run_id":id,"evidence":evidence_id(),
        "decision":{"type":"string","enum":["approve","correct","reject","retry"]},
        "reason":review_text(),"visual":{"type":"boolean","default":false},
        "patch":patch,
        "overrides":{"type":"object","additionalProperties":false,"properties":{
            "trainingSteps":{"type":"integer","minimum":1,"maximum":1_000_000},
            "maxResolution":{"type":"integer","minimum":1,"maximum":16_384},
            "maxSplats":{"type":"integer","minimum":1,"maximum":100_000_000},
            "matching":{"type":"string","enum":["sequential","exhaustive"]},
            "maxFeatures":{"type":"integer","minimum":1,"maximum":65_536}
        }}
    })
}

fn review_summary() -> Value {
    let mut schema = review_plan();
    schema["required"] = json!([
        "goal",
        "maxRetries",
        "timeoutMinutes",
        "output",
        "pending",
        "deadline",
        "closed",
        "history"
    ]);
    schema["properties"]["pending"] = json!({"enum":["masks","reconstruction","delivery",null]});
    schema["properties"]["deadline"] = json!({"type":["string","null"],"format":"date-time"});
    schema["properties"]["closed"] = json!({"type":"boolean"});
    schema["properties"]["history"] = json!({"type":"array","items":{"type":"object",
        "required":["stage","decision","reason","at","runId"],"properties":{
        "stage":{"type":"string"},"decision":{"type":"string"},"reason":{"type":"string"},
        "at":{"type":"string","format":"date-time"},"runId":{"type":"string","format":"uuid"}
    }}});
    schema
}

fn geometry_resources() -> Value {
    json!({"type":"object","required":["default_enabled","development_only","resources_bundled","resource_state","resource_ready","detail"],"properties":{
        "default_enabled":{"type":"boolean"},"development_only":{"type":"boolean"},"resources_bundled":{"type":"boolean"},
        "resource_state":{"enum":["not_configured","checking","ready","invalid"]},"resource_ready":{"type":["boolean","null"],"description":"Static resource verification only; null while checking. Not proof of successful runtime admission or GPU inference."},"detail":{"type":"string"}
    }})
}

fn geometry_mode() -> Value {
    json!({"type":["string","null"],"enum":["off","normals_only","full","custom",null]})
}

fn geometry_preflight() -> Value {
    let mut schema = geometry_resources();
    schema["properties"]["requested"] = json!({"type":"boolean"});
    schema["properties"]["planned_mode"] = geometry_mode();
    schema["properties"]["alpha_restricted"] = json!({"type":["boolean","null"]});
    schema["properties"]["view_policy"] =
        json!({"type":["string","null"],"enum":["bounded64V2",null]});
    schema["properties"]["plan_is_estimate"] = json!({"const":true});
    schema["properties"]["requires_confirmation_to_disable"] = json!({"type":"boolean"});
    schema["required"].as_array_mut().unwrap().extend(
        [
            "requested",
            "planned_mode",
            "alpha_restricted",
            "view_policy",
            "plan_is_estimate",
            "requires_confirmation_to_disable",
        ]
        .map(|key| json!(key)),
    );
    schema
}

fn run_observations() -> Value {
    let nullable_count = json!({"type":["integer","null"],"minimum":0});
    let count = json!({"type":"integer","minimum":0});
    let work = json!({"type":["object","null"],"properties":{
        "executions":count,"reused":count,"backend":{"type":["string","null"],"enum":["cpu","webgpu",null]},
        "elapsed_ms":nullable_count,"cpu_ms":nullable_count,"webgpu_ms":nullable_count,"fallback":{"type":["string","null"]}
    }});
    json!({"type":["object","null"],"description":"Persisted facts for this run, never inferred from current defaults.","properties":{
        "geometry_requested":{"type":["boolean","null"]},"geometry_mode":geometry_mode(),"alpha_restricted":{"type":["boolean","null"]},
        "inference":work,"free_space":work,"sfm":{"type":["object","null"],"properties":{
            "mapper_starts":count,"index_builds":count,"index_reuses":count,"expansion":{"type":["string","null"],"enum":["already_covered","no_changed_geometry","changed_geometry","unverified_model","unverified_matches",null]},"expansion_mapper_started":{"type":"boolean"},
            "last_mapper":{"type":["object","null"],"properties":{"global_backend":{"type":["string","null"],"enum":["ceres","caspar",null]},"global_frames_ratio":{"type":["number","null"]},"global_points_ratio":{"type":["number","null"]}}}
        }},"colmap_release":{"type":["string","null"]},"brush_release":{"type":["string","null"]},
        "brush_starts":count,"oom_retry_starts":count,"oom_truncated":{"type":"boolean"},"oom":{"type":"array","maxItems":8,"items":{"type":"object","properties":{
            "attempt":count,"failed_cap":nullable_count,"confirmed_failure_splats":nullable_count,"retry_cap":nullable_count,"retry_started":{"type":"boolean"}
        }}},"publication_reused":{"type":"boolean"}
    }})
}

fn saved_culling() -> Value {
    let count = json!({"type":"integer","minimum":0});
    json!({"type":["object","null"],"description":"Recorded committed publication and saved preview setting; not a fresh verification of model/vote files or edited point count.","required":["raw_splat_count","published_splat_count","published_removed_splats","default_strength","saved_strength","maximum_strength","edit_revision"],"properties":{
        "raw_splat_count":count,"published_splat_count":count,"published_removed_splats":count,"default_strength":count,"saved_strength":count,"maximum_strength":count,"edit_revision":count
    }})
}

pub(super) fn output(name: &str) -> Value {
    let id = json!({"type":"string","format":"uuid"});
    let nullable_id = json!({"type":["string","null"],"format":"uuid"});
    let nullable_number = json!({"type":["number","null"]});
    let status = json!({"type":"string","enum":["created","starting","running","cancelling","completed","failed","cancelled","interrupted","waiting"]});
    let error = json!({"type":["object","null"],"properties":{"code":{"type":"string"},"message":{"type":"string"},"failed_stage":{"type":["string","null"]},"engine":{"type":["string","null"]},"exit_code":{"type":["integer","null"]},"classification":{"type":["string","null"]},"classification_is_heuristic":{"type":"boolean"},"failure_id":nullable_id,"log_sources":{"type":"array","items":{"type":"string"}}}});
    let mut task = json!({"type":"object","required":["task_id","run_id","project_id","status","stage","revision","source","quality","input_path","error","result"],"properties":{
        "task_id":id,"run_id":nullable_id,"project_id":nullable_id,"project_path":{"type":["string","null"]},"input_path":{"type":"string"},"projects_root":{"type":"string"},"quality":{"type":"string","enum":["fast","balanced","high"]},"source":{"type":["string","null"],"enum":["gui","mcp","cli",null]},"configuration_inferred":{"type":"boolean"},"project_deleted":{"type":"boolean"},"input_type":{"type":"string","enum":["video","images"]},"task_kind":{"type":"string"},"status":status,"stage":{"type":["string","null"]},"revision":{"type":"integer","minimum":1},"sequence":{"type":"integer","minimum":0},"created_at":{"type":"string","format":"date-time"},"updated_at":{"type":"string","format":"date-time"},"elapsed_ms":{"type":"integer","minimum":0},"planner_enabled":{"type":"boolean"},"configuration":{"type":"object"},"actual_configuration":{"type":["object","null"]},"progress":{"type":["number","null"],"description":"Last observed actual stage percentage, never an estimated overall percentage."},"estimated_progress":{"type":["number","null"],"description":"Estimated overall percentage from existing stage mapping."},"current":{"type":["integer","null"]},"total":{"type":["integer","null"]},"unit":{"type":["string","null"]},"eta_seconds":nullable_number,"error":error,"result":{"type":["object","null"],"properties":{"final_ply":{"type":"string"},"file_size":{"type":"integer"},"splat_count":{"type":"integer"}}},"runs":{"type":"array","items":{"type":"object","properties":{"run_id":id,"kind":{"type":"string"},"started_at":{"type":"string"},"ended_at":{"type":["string","null"]},"log_sources":{"type":"array","items":{"type":"string"}}}}}
    }});
    task["properties"]["generation_policy"] = json!({"type":["object","null"]});
    task["properties"]["review"] = review_summary();
    task["properties"]["review"]["type"] = json!(["object", "null"]);
    for version in [
        "ordinary_image_preparation_version",
        "camera_grouping_policy_version",
        "ba_policy_version",
    ] {
        task["properties"][version] = json!({"type":["integer","null"],"minimum":1});
    }
    task["properties"]["geometry_culling"] = saved_culling();
    task["properties"]["actual_configuration"]["properties"] = json!({
        "brush_training":{"type":["object","null"],"properties":{
            "geometry":{"type":["object","null"],"properties":{
                "effective":{"type":["object","null"]},"mode":geometry_mode(),"alpha_channel_restricted":{"type":["boolean","null"]},"reason":{"type":["string","null"]},
                "prepared":{"type":["object","null"],"properties":{"version":{"type":["integer","null"]},"view_policy":{"type":["string","null"]},"max_resolution":{"type":["integer","null"]}}},
                "raw":{"type":["object","null"],"properties":{"output":{"type":"object","properties":{"splat_count":{"type":["integer","null"]},"file_size":{"type":["integer","null"]}}}}}
            }},"oom_retry_source_count":{"type":["integer","null"]}
        }},"inputs":{"type":["object","null"],"properties":{"sources":{"type":"array","items":{"type":"object","properties":{"source_alpha_channel":{"type":["boolean","null"]},"feature_mask_required_count":{"type":["integer","null"]}}}}}}
    });
    task["properties"]["automatically_retried"] = json!({"type":"boolean"});
    task["properties"]["gpu_selection"] = json!({"type":["object","null"],"properties":{
        "local_device_id":{"type":"string"},"device_kind":{"type":"string","enum":["discreteGpu","integratedGpu"]},"selection_confidence":{"type":"string","enum":["pciIdentity","uniqueModel","ordered"]}
    }});
    task["properties"]["substage"] = json!({"type":["string","null"]});
    task["properties"]["operation"] = json!({"type":["object","null"]});
    task["properties"]["runtime"] = json!({"type":["object","null"]});
    task["properties"]["error"]["properties"]["classification_version"] =
        json!({"type":["integer","null"]});
    task["properties"]["error"]["properties"]["termination"] = json!({"type":["object","null"]});
    task["properties"]["runs"]["items"]["properties"]["brush_executions_truncated"] =
        json!({"type":"boolean"});
    task["properties"]["runs"]["items"]["properties"]["continued_from_status"] = json!({"type":["string","null"],"enum":["failed","cancelled","interrupted","waiting",null]});
    task["properties"]["runs"]["items"]["properties"]["brush_executions"] = json!({"type":"array","maxItems":8,"items":{"type":"object","properties":{
        "operation":{"type":["object","null"]},"started_at":{"type":"string"},"ended_at":{"type":["string","null"]},"exit_code":{"type":["integer","null"]},
        "backend":{"type":["string","null"]},"device":{"type":["object","null"],"properties":{"name":{"type":"string"},"total_memory_mb":{"type":["integer","null"]},"driver_version":{"type":["string","null"]}}},"configuration":{"type":["object","null"]}
    }}});
    task["properties"]["runs"]["items"]["properties"]["hardware_plan"] = json!({"type":["object","null"],"properties":{
        "device_name":{"type":"string"},"device_vendor":{"type":"string"},"brush_device":{"type":"string"},"colmap_backend":{"type":"string"},"colmap_gpu_index":{"type":["integer","null"]},"ba_backend":{"type":"string"},"selection_confidence":{"type":"string"}
    }});
    task["properties"]["runs"]["items"]["properties"]["run_observations"] = run_observations();
    let mut success = match name {
        "list_engine_components" => component_catalog(),
        "start_component_project" => {
            json!({"type":"object","additionalProperties":false,"required":["accepted","operationId","projectId"],
                "properties":{"accepted":{"const":true},"operationId":id,"projectId":id}})
        }
        "get_component_project_status" => component_status(&id, &nullable_id),
        "inspect_agent_review" => {
            json!({"type":"object","required":["taskId","runId","stage","identity","evidence","review","remainingRetries"],
            "oneOf":[
                {"properties":{"stage":{"const":"reconstruction"}}},
                {"required":["images","views"],"properties":{"stage":{"const":"masks"},
                    "images":{"type":"array","minItems":2},"views":{"type":"array","minItems":1}}},
                {"required":["images","sha256"],"properties":{"stage":{"const":"delivery"},
                    "images":{"type":"array","minItems":3},"sha256":evidence_id()}}
            ],"properties":{
                "taskId":id,"runId":id,"stage":{"type":"string","enum":["masks","reconstruction","delivery"]},
                "identity":evidence_id(),"evidence":evidence_id(),"review":review_summary(),
                "remainingRetries":{"type":"integer","minimum":0,"maximum":5},
                "images":{"type":["array","null"],"items":{"type":"object","required":["file","sha256","view","width","height"],"properties":{
                    "file":{"type":"string","minLength":1,"description":"Absolute local evidence image path."},
                    "view":{"type":"string","minLength":1},"width":{"type":"integer","minimum":1},"height":{"type":"integer","minimum":1},
                    "sha256":evidence_id()
                }}}
            }})
        }
        "decide_agent_review" => {
            json!({"type":"object","required":["taskId","runId","status"],"properties":{
                "taskId":id,"runId":id,"status":status,"accepted":{"type":"boolean"},
                "revision":{"type":"integer","minimum":1},"stage":{"type":"string"},
                "code":{"type":"string"},"requiresInspection":{"type":"boolean"},"result":{"type":"object"}
            }})
        }
        "inspect_generation_input" => {
            json!({"type":"object","required":["preflight_id","input_source_identity","input","plan","questions","gps","gpu"],"properties":{"preflight_id":id,"input_source_identity":{"type":"string"},"input":{"type":"object"},"source":{"type":["object","null"]},"generation_policy":{"type":"object"},"plan":{"type":"object"},"plan_is_estimate":{"const":true},"max_splats":{"type":"null"},"questions":{"type":"array","items":{"type":"object"}},"gps":{"type":"object"},"gpu":{"type":"object","required":["recommended_device_id","devices"],"properties":{"recommended_device_id":{"type":["string","null"]},"devices":{"type":"array","items":{"type":"object"}}}}}})
        }
        "start_model_export"
        | "get_model_export_status"
        | "confirm_model_export"
        | "cancel_model_export" => {
            json!({"type":"object","required":["export_id","project_id","format","phase","progress","confirmation","result","error"],"properties":{"export_id":id,"project_id":id,"format":{"type":"string","enum":["ply","compressed_ply","spz","sog"]},"phase":{"type":"string","enum":["starting","preparing","awaiting_confirmation","encoding","validating","publishing","cancelling","completed","failed","cancelled","interrupted"]},"progress":{"type":["number","null"],"minimum":0,"maximum":100},"edit_revision":{"type":"integer"},"confirmation":{"type":["object","null"]},"result":{"type":["object","null"]},"error":{"type":["object","null"]}}})
        }
        "inspect_reshoot_input" => {
            json!({"type":"object","required":["source","input"],"properties":{"source":{"type":"object"},"input":{"type":"object"}}})
        }
        "create_generation_task" | "get_task_status" | "cancel_task" => task,
        "start_task" | "resume_task" => {
            json!({"type":"object","required":["accepted","task_id","run_id","status","revision"],"properties":{"accepted":{"type":"boolean"},"task_id":id,"run_id":nullable_id,"status":status,"revision":{"type":"integer"}}})
        }
        "list_tasks" => {
            json!({"type":"object","required":["tasks","next_cursor","has_more"],"properties":{"tasks":{"type":"array","items":task},"next_cursor":nullable_id,"has_more":{"type":"boolean"}}})
        }
        "get_app_status" => {
            json!({"type":"object","required":["app_version","engines","capabilities","running_task","can_start_task","recommended_poll_seconds"],"properties":{"app_version":{"type":"string"},"engines":{"type":"array","items":{"type":"object","properties":{"name":{"type":"string"},"version":{"type":["string","null"]},"available":{"type":"boolean"}}}},"capabilities":{"type":"array","items":{"type":"string"}},"authorized_input_roots":{"type":"array","items":{"type":"string"}},"running_task":{"anyOf":[task,{"type":"null"}]},"can_start_task":{"type":"boolean"},"recommended_poll_seconds":{"type":"integer"}}})
        }
        "read_task_logs" => {
            json!({"type":"object","required":["task_id","run_id","entries","next_cursor","has_more","truncated","cursor_reset","reset_reason","available_sources","content_is_untrusted"],"properties":{"task_id":id,"run_id":nullable_id,"entries":{"type":"array","items":{"type":"object","required":["source","text","partial_line"],"properties":{"source":{"type":"string"},"text":{"type":"string"},"partial_line":{"type":"boolean"}}}},"activity_events":{"type":"array","maxItems":500,"items":{"type":"object"}},"activity_journal_persisted":{"type":"boolean"},"next_cursor":{"type":["string","null"]},"has_more":{"type":"boolean"},"truncated":{"type":"boolean"},"cursor_reset":{"type":"boolean"},"reset_reason":{"type":["string","null"]},"available_sources":{"type":"array","items":{"type":"string"}},"content_is_untrusted":{"type":"boolean"}}})
        }
        _ => json!({"type":"object"}),
    };
    if name == "get_app_status" {
        success["properties"]["desktop_capabilities"] = json!({"type":"object"});
        success["properties"]["generation_policy_version"] = json!({"type":"integer","minimum":1});
        success["properties"]["model_export"] = json!({"type":"object","required":["executor_ready","formats","active_export"],"properties":{
            "executor_ready":{"type":"boolean"},"busy":{"type":"boolean"},"formats":{"type":"array","items":{"enum":["ply","compressed_ply","spz","sog"]}},"active_export":{"type":["object","null"]}
        }});
        success["properties"]["engines"]["items"]["properties"]["cpu_only"] = json!({"type":["boolean","null"],"description":"Whether the engine is CPU-only, or null when unknown or not applicable."});
        success["properties"]["engines"]["items"]["properties"]["detail"] =
            json!({"type":"string"});
        success["properties"]["geometry_assistance"] = geometry_resources();
    }
    if matches!(name, "inspect_generation_input" | "inspect_reshoot_input") {
        success["properties"]["geometry_assistance"] = geometry_preflight();
    }
    // MCP output schemas describe structured errors and pending questions too.
    let mut failure = json!({"type":"object","required":["error"],"properties":{
        "error":{"type":"object","required":["code","message"],"properties":{
            "code":{"type":"string"},"message":{"type":"string"},"reason":{"type":"string","enum":["colmap_disabled","unsupported_input","insufficient_images"]},"details":{"type":["object","null"],"properties":{"geometry_assistance":{"type":"object","properties":{
                "resources":geometry_resources(),"requires_user_confirmation":{"type":"boolean"},"requires_new_preflight":{"type":"boolean"},"saved_policy_unchanged":{"type":"boolean"},"suggested_generation_policy":{"type":["object","null"]},"detail":{"type":"string"}
            }}}}
        }}
    }});
    if name == "start_component_project" {
        failure["properties"]["error"]["properties"]["details"]["properties"]
            ["requires_desktop_confirmation"] = json!({"type":"boolean"});
    }
    let mut variants = vec![success, failure];
    if name == "get_app_status" {
        variants.push(json!({"type":"object","additionalProperties":false,
            "required":["app_version","control","desktop_capabilities","capabilities_only"],
            "properties":{"app_version":{"type":"string"},"control":{"type":"object"},
                "desktop_capabilities":{"type":"object"},"capabilities_only":{"const":true}}}));
    }
    json!({"type":"object","anyOf":variants})
}
