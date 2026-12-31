//! Constraints applied after Clap parsing by dispatch, work admission and
//! individual stages. Keep data-dependent checks distinct from static bounds.
use super::*;
use crate::{presets::Quality, project::ImageMatchingStrategy};

// --inspect makes generate a read-only query. Submission-only options
// must not look like a request which can later be replayed.
pub(super) const SUBMISSION_ONLY: [&str; 4] = ["dry-run", "no-wait", "request-id", "stop-after"];

pub(super) fn unavailable(command: &str, stage: Option<&str>, key: &str) -> Option<&'static str> {
    Some(match (command, key) {
        (_, "dry-run" | "request-id" | "no-wait") if !supports_work(command) => "computeOnly",
        (_, "from-artifact") if !matches!(command, "sfm" | "geometry" | "train") => "upstreamOnly",
        (_, "stop-after") if !matches!(command, "generate" | "task resume") => "generationOnly",
        ("control status" | "control connect", "agent-session") => "noSession",
        ("control status", "control-revision") => "noRevision",
        ("generate", "colmap-model" | "images" | "database")
            if !input_admission::COLMAP_IMPORT_ENABLED =>
        {
            "colmap_disabled"
        }
        ("artifact create", "steps" | "max-resolution" | "max-splats") => "trainingOnly",
        ("sfm", "matching") if matches!(stage, Some("features" | "map")) => "matchingOnly",
        ("sfm", "max-features" | "max-image-size") if matches!(stage, Some("match" | "map")) => {
            "featureExtractionOnly"
        }
        ("sfm", "engine-args") if stage.is_some() => "wholeSfmOnly",
        ("sfm", "accept-small-image-warning") if matches!(stage, Some("match" | "map")) => {
            "newImagesOnly"
        }
        _ => return None,
    })
}

pub(super) fn required(command: &str, key: &str) -> bool {
    matches!(
        (command, key),
        ("control connect", "control-revision")
            | (
                "control disconnect" | "review inspect" | "review decide",
                "control-revision" | "agent-session"
            )
    )
}

pub(super) fn annotate(command: &str, key: &str, p: &mut Value) {
    let bounds = match key {
        "steps" => Some((1, MAX_STEPS)),
        "max-resolution" | "max-image-size" => Some((1, MAX_RESOLUTION)),
        "max-splats" => Some((1, MAX_SPLATS)),
        "max-features" => Some((1, MAX_FEATURES)),
        "width" | "height" if command == "render" => Some((1, 4096)),
        "fov" if command == "render" => Some((1, 179)),
        "review-retries" => Some((0, 5)),
        "review-timeout-minutes" => Some((1, 1440)),
        "limit" if command == "review inspect" => Some((1, 32)),
        _ => None,
    };
    if let Some((min, max)) = bounds {
        p["minimum"] = json!(min);
        p["maximum"] = json!(max);
    }
    match (command, key) {
        (_, "request-id") => {
            p["minLength"] = json!(1);
            p["maxBytes"] = json!(200);
            p["pattern"] = json!(r"\S");
            p["allowControlCharacters"] = json!(false);
            p["defaultSource"] = json!("generatedUuid");
        }
        (_, "agent-session") => p["writeOnly"] = json!(true),
        ("project create", "name") | (_, "new-project") => {
            p["minLength"] = json!(1);
            p["maxLength"] = json!(128);
            p["trimBeforeValidation"] = json!(true);
            p["allowControlCharacters"] = json!(false);
            p["pattern"] = json!(r"\S");
            p["not"] = json!({"pattern":r"[\u0000-\u001f\u007f-\u009f]"});
            if key == "new-project" {
                p["appliesTo"] = json!("sourceMedia");
            }
        }
        ("extract", "add-input") => {
            p["maxItems"] = json!(4095);
            p["items"]["minLength"] = json!(1);
            p["items"]["format"] = json!("path");
        }
        ("sfm" | "geometry" | "train", "project-id") => {
            p["defaultSource"] = json!("from-artifact");
            p["mustMatchUpstream"] = json!(true);
        }
        (_, "from-artifact") => p["requiresProject"] = json!(true),
        (_, "gpu") => {
            p["minLength"] = json!(1);
            p["format"] = json!("local-device-id");
            p["defaultSource"] = json!(match command {
                "mask" => "cpu",
                "generate" => "desktopSelectionOrConfirmation",
                _ => "automaticDeviceSelection",
            });
        }
        (_, "output") => {
            p["mustBeNew"] = json!(true);
            p["requiresExistingParent"] = json!(true);
            p["allowInsideInput"] = json!(false);
        }
        ("render", "eye" | "target" | "up") => {
            p["type"] = json!("array");
            p["items"] = json!({"type":"number", "minimum": f32::MIN, "maximum": f32::MAX});
            p["minItems"] = json!(3);
            p["maxItems"] = json!(3);
            p["separator"] = json!(",");
            if let Some(raw) = p["default"].as_str() {
                let xyz = raw
                    .split(',')
                    .map(|v| v.parse::<f32>().expect("Clap vector default"))
                    .collect::<Vec<_>>();
                p["default"] = json!(xyz);
            }
        }
        (_, "frame-sampling-ratio") => {
            p["minimum"] = json!(MIN_RATIO);
            p["maximum"] = json!(1.0);
            p["appliesTo"] = json!("singleVideo");
        }
        (_, "frame-sampling-fps") => {
            p["minimum"] = json!(MIN_FPS);
            p["appliesTo"] = json!("videos");
            p["cappedAtSourceFps"] = json!(true);
            p["defaultSource"] = json!("qualityAndVideoBounds");
            p["defaultTargetByQuality"] = json!({"fast":6, "balanced":8, "high":12});
        }
        ("plan" | "extract", "geometry-assistance" | "auto-retry") => {
            p["affectsFramePlan"] = json!(false)
        }
        ("generate", "projects-root") => p["defaultSource"] = json!("desktopSettings"),
        ("generate", "image-order") => {
            p["defaultSource"] = json!("materialOrDefault");
            p["fallback"] = json!(ImageMatchingStrategy::default());
        }
        ("generate", "review-goal") | ("review decide", "reason") => {
            p["minLength"] = json!(1);
            p["maxLength"] = json!(1024);
            p["pattern"] = json!(r"\S");
            p["not"] = json!({"pattern":r"\u0000"});
            if key == "review-goal" {
                p["trimBeforeValidation"] = json!(true);
            }
        }
        ("generate", "review-retries" | "review-timeout-minutes" | "review-output") => {
            p["appliesWhenPresent"] = json!("review-goal");
            p["default"] = match key {
                "review-retries" => json!(2),
                "review-timeout-minutes" => json!(30),
                _ => json!("ply"),
            };
        }
        ("sfm", "step") => p["whenOmitted"] = json!(["features", "match", "map"]),
        ("sfm", "engine") => p["default"] = json!("colmap"),
        ("train" | "project retrain", "engine") => p["default"] = json!("brush"),
        ("sfm" | "train" | "project retrain", "engine-args") => {
            p["maxLength"] = json!(2048);
            p["format"] = json!("component-options");
            p["parametersFrom"] = json!("capabilities.components.items[].parameters");
        }
        ("sfm" | "project retrain", "quality") => p["default"] = json!(Quality::default()),
        ("sfm", "matching") => {
            p["default"] = json!(ImageMatchingStrategy::default());
            p["requiredAboveImageCount"] = json!(100);
        }
        ("train", "quality") => {
            p["defaultSource"] = json!("geometryArtifactQuality");
            p["fallback"] = json!(Quality::default());
            p["mustMatchGeometryQuality"] = json!(true);
        }
        ("geometry", "normals-only") => p["forcedWhenAlpha"] = json!(true),
        ("mask", "target") => {
            p["minLength"] = json!(1);
            p["maxBytes"] = json!(128);
            p["allowControlCharacters"] = json!(false);
            p["allowSurroundingWhitespace"] = json!(false);
            p["whenOmittedWithoutRecipe"] =
                json!({"foreground": "person", "background": "automaticSubject"});
        }
        ("mask", "recipe") => p["maxFileBytes"] = json!(2 * 1024 * 1024),
        ("mask", "frame") => p["exclusiveMaximumSource"] = json!("sourceViewCount"),
        ("artifact create", "view") => {
            p["minLength"] = json!(1);
            p["maxBytes"] = json!(4096);
            p["pattern"] = json!(r"\S");
            p["allowControlCharacters"] = json!(false);
        }
        ("task cancel", "run-id") => p["requiredFor"] = json!("task"),
        ("review inspect", "offset") => {
            p["default"] = json!(0);
            p["exclusiveMaximumSource"] = json!("maskViewCount");
        }
        ("review inspect", "limit") => p["default"] = json!(8),
        ("review inspect", "view") => p["pattern"] = json!("^[0-9a-f]{64}$"),
        ("review inspect", "crop") => {
            p["separator"] = json!(",");
            p["minItems"] = json!(4);
            p["maxItems"] = json!(4);
            p["coordinates"] = json!(["x", "y", "width", "height"]);
            p["prefixItems"] =
                json!([{}, {}, {"minimum":1,"maximum":2048}, {"minimum":1,"maximum":2048}]);
        }
        ("review decide", "patch") => {
            p["contentMediaType"] = json!("application/json");
            p["contentSchema"] = review_patch();
        }
        ("review decide", "evidence") => {
            p["pattern"] = json!("^[0-9A-Fa-f]{64}$");
            p["minLength"] = json!(64);
            p["maxLength"] = json!(64);
        }
        (_, "steps" | "max-resolution" | "max-splats" | "max-features" | "matching") => {
            p["defaultSource"] = json!(match command {
                "task resume" | "artifact create" | "review decide" => "savedRecipe",
                "generate" if key == "matching" => "materialImageOrder",
                _ => "resolvedPreset",
            });
        }
        _ => {}
    }
}

// Clap's stable reflection API does not expose 'requires' relationships.
fn requires(doc: &mut Value, key: &str, dependency: &str) {
    if doc["properties"].get(key).is_some() && doc["properties"].get(dependency).is_some() {
        doc["dependentRequired"][key] = json!([dependency]);
    }
}

fn alternatives(doc: &mut Value, keys: &[&str]) {
    doc["oneOf"] = Value::Array(keys.iter().map(|key| json!({"required": [key]})).collect());
}

pub(super) fn apply(
    command: &str,
    stage: Option<&str>,
    doc: &mut Value,
    conflicts: &mut BTreeSet<[String; 2]>,
) {
    requires(doc, "agent-session", "control-revision");
    if matches!(command, "extract" | "mask") {
        alternatives(doc, &["project-id", "new-project"]);
    } else if matches!(command, "sfm" | "geometry" | "train") {
        alternatives(doc, &["input", "from-artifact"]);
        conflicts.insert(["from-artifact".into(), "input".into()]);
        // A path always needs an explicit project. An artifact ID can supply
        // its own project, optionally checked against the caller's project ID.
        if command == "sfm" && matches!(stage, None | Some("features")) {
            doc["anyOf"] = json!([
                {"required":["project-id"]}, {"required":["new-project"]}, {"required":["from-artifact"]}
            ]);
        } else {
            // A registered output path must continue in its existing project.
            requires(doc, "input", "project-id");
        }
        conflicts.insert(["from-artifact".into(), "new-project".into()]);
    }
    match command {
        "extract" => {
            doc["constraints"] = json!({
                "withAdditionalInputs": crate::components::custom_materials(),
                "sourceMap": "source-map.json"
            });
        }
        "generate" => {
            if input_admission::COLMAP_IMPORT_ENABLED {
                alternatives(doc, &["input", "input-manifest", "colmap-model"]);
                requires(doc, "colmap-model", "images");
                requires(doc, "images", "colmap-model");
                requires(doc, "database", "colmap-model");
            } else {
                alternatives(doc, &["input", "input-manifest"]);
            }
            for arg in ["review-retries", "review-timeout-minutes", "review-output"] {
                requires(doc, arg, "review-goal");
            }
            for arg in ["matching", "max-features"] {
                conflicts.insert([arg.into(), "source-project".into()]);
            }
            for flag in SUBMISSION_ONLY {
                conflicts.insert([flag.into(), "inspect".into()]);
            }
            push(
                doc,
                "allOf",
                json!({
                    "if": {"required":["review-goal"], "not":{"anyOf":[{"required":["inspect"]},{"required":["dry-run"]}]}},
                    "then": {"required":["control-revision","agent-session"]}
                }),
            );
            push(
                doc,
                "allOf",
                json!({
                    "if": {"required":["source-project"], "not":{"required":["inspect"]}},
                    "then": {"required":["model-condition"]}
                }),
            );
            push(
                doc,
                "allOf",
                json!({
                    "if": {"required":["video-projection"], "properties":{"video-projection":{"const":"equirectangular"}}},
                    "then": {"not":{"anyOf":[{"required":["matching"]},{"required":["max-features"]}]}}
                }),
            );
            doc["constraints"] = json!({
                "newPhotosOnlyMinimum": 2, "smallPhotoSetConfirmation": {"minimum":2,"maximum":29},
                "imageOrderConfirmationAbove": 100, "confirmationsMayComeFromManifest": true,
                "reshootCameraRelationRequiredFor": "eachOrdinarySource",
                "perspectivePhotosOnly": ["matching", "max-features"],
                "frameSamplingConflictsWithMaterialFrameRemovalFps": true,
                "maxSplatsAtLeastInitialPoints": true
            });
            doc["constraints"]["review"] = json!({"optIn": "review-goal", "reshoot": false,
                "requiresAgentSession": true, "authorizesExport": false});
        }
        "sfm" => {
            if stage.is_some() {
                doc["properties"]["engine"]["enum"] = json!(["colmap"]);
            } else {
                requires(doc, "engine-args", "engine");
                push(
                    doc,
                    "allOf",
                    json!({
                        "if":{"required":["engine-args"]},
                        "then":{"properties":{"engine":{"enum":["flashsfm","vggt-mu"]}}}
                    }),
                );
                push(
                    doc,
                    "allOf",
                    json!({
                        "if":{"required":["engine"],"properties":{"engine":{"enum":["flashsfm","vggt-mu"]}}},
                        "then":{"not":{"anyOf":[{"required":["step"]},{"required":["quality"]},
                            {"required":["max-features"]},{"required":["max-image-size"]}]},"properties":{"matching":{"const":"exhaustive"}}}
                    }),
                );
                push(
                    doc,
                    "allOf",
                    json!({
                        "if":{"required":["engine"],"properties":{"engine":{"const":"flashsfm"}}},
                        "then":{"not":{"required":["matching"]}}
                    }),
                );
            }
            if stage.is_none() {
                for (arg, excluded) in [
                    ("matching", ["features", "map"]),
                    ("max-features", ["match", "map"]),
                    ("max-image-size", ["match", "map"]),
                    ("accept-small-image-warning", ["match", "map"]),
                    ("new-project", ["match", "map"]),
                ] {
                    push(
                        doc,
                        "allOf",
                        json!({
                            "if": {"required": ["step"], "properties": {"step":{"enum":excluded}}},
                            "then": {"not":{"required":[arg]}}
                        }),
                    );
                }
            }
            doc["constraints"] = json!({
                "minimumImages": 2, "perspectiveOnly": true, "alpha": false, "pngAlpha":"fullyOpaqueOnly",
                "requiresUprightImages": true,
                "maxDecodedRgbaBytes": crate::video::panorama::MAX_DECODE_BYTES,
                "upstreamByStep": {
                    "sfm": ["photoDirectory","extract","process"], "features": ["photoDirectory","extract","process"],
                    "match": ["features"], "map": ["match","matching"]
                },
                "registeredOutputRequiredFor": ["match","map"],
                "smallPhotoSetConfirmation": {"minimum":2,"maximum":29,"steps":["sfm","features"]},
                "imageOrderConfirmationAbove": 100, "imageOrderSteps":["sfm","match"]
            });
            if stage.is_none() {
                doc["constraints"]["optionalEngines"] = json!({
                    "wholeStepOnly":true,"flatRgbOnly":true,
                    "flashsfm":{"minimumImages":3},
                    "vggt-mu":{"minimumImages":2,"maximumImages":32,"matching":"exhaustive","colmapGpu":true}
                });
            }
        }
        "train" | "geometry" | "project retrain" => {
            let mut upstream = vec!["sfm", "map", "reconstruction"];
            if command == "train" {
                upstream.push("geometry");
            }
            doc["constraints"] = json!({"registeredOutputRequired":true, "upstream":upstream});
            if command == "project retrain" {
                doc["constraints"] = json!({"registeredProjectRequired":true, "reuses":"sealedTrainingDataset",
                    "compute":["training"],"autoPublish":false,"inspectFirst":"project inspect"});
            }
            if matches!(command, "train" | "project retrain") {
                doc["constraints"]["requiresAdoptionForCurrentModel"] = json!(true);
                doc["constraints"]["instantgs"] =
                    json!({"flatRgbOnly":true,"geometry":false,"undistortWhenNeeded":true});
                requires(doc, "engine-args", "engine");
                push(
                    doc,
                    "allOf",
                    json!({
                        "if":{"required":["engine"],"properties":{"engine":{"const":"instantgs"}}},
                        "then":{"not":{"anyOf":[{"required":["steps"]},{"required":["quality"]},
                            {"required":["max-resolution"]},{"required":["max-splats"]}]}},
                        "else":{"not":{"required":["engine-args"]}}
                    }),
                );
            }
        }
        "component install" | "component update" | "component remove" => {
            doc["constraints"] = json!({"requiresDesktopConfirmation":true,"settingsOnly":true,"startsTransfer":false});
        }
        "mask" => {
            for flag in ["panorama", "shadows"] {
                requires(doc, flag, "foreground");
                push(
                    doc,
                    "allOf",
                    json!({
                        "if":{"required":[flag]},
                        "then":{"properties":{"foreground":{"const":true}, "target":{"const":"person"}}}
                    }),
                );
            }
            doc["constraints"] = json!({"requiresInstalledModels":true, "frameBase":0,
                "requiredModels":["sam"], "additionalModelsForTextTargets":["dino"]});
        }
        "export" => {
            push(
                doc,
                "allOf",
                json!({
                    "if":{"required":["accept-spz-adjustment"]}, "then":{"properties":{"format":{"const":"spz"}}}
                }),
            );
            doc["constraints"] = json!({"requiresCompletedProject":true});
        }
        "render" => {
            doc["constraints"] = json!({
                "requiresCompletedProject":true, "distinctPoints":["eye","target"], "upNonParallelTo":"targetMinusEye"
            })
        }
        "artifact create" => {
            requires(doc, "view", "mask-artifact");
            requires(doc, "mask-artifact", "view");
            doc["constraints"] = json!({"waitingAt":"reconstruction", "perspectivePhotosOnly":true,
                "pendingReviewRequiresDecision":true,
                "maskCorrection":{"singlePhotoSet":true,"existingExplicitMasks":false}});
        }
        "artifact adopt" | "artifact reject" => {
            requires(doc, "task-id", "run-id");
            requires(doc, "run-id", "task-id");
            doc["constraints"] = json!({"taskCandidateWaitingAt":"reconstruction",
                "unownedArtifactsReadOnly":true});
            if command == "artifact adopt" {
                doc["constraints"]["trainingSetsCurrentModel"] = json!(true);
            }
        }
        "task resume" => {
            doc["constraints"] = json!({
                "pendingReviewRequiresDecision":true,
                "requiresCurrentRun":true, "changesRequireWaitingCheckpoint":true,
                "cannotChangeAfter":{"max-features":"features","matching":"matching"},
                "perspectivePhotosOnly":["max-features","matching"], "maxSplatsAtLeastInitialPoints":true,
                "budgetChangesRestrictedAfter":["oomRetry","geometry"]
            })
        }
        "review decide" => review_decision(doc),
        "review inspect" => {
            requires(doc, "crop", "view");
            push(
                doc,
                "allOf",
                json!({
                    "if":{"required":["view"]}, "then":{"properties":{"offset":{"const":0}}}
                }),
            );
            doc["constraints"] = json!({"requiresAssignedSession":true, "cropUnits":"fullSizePixels",
                "cropWithinView":true, "masksOnly":["offset","limit","view","crop"]});
        }
        _ => {}
    }
}

fn review_patch() -> Value {
    let point = json!({"type":"array", "minItems":2, "maxItems":2,
        "items":{"type":"integer","minimum":0,"maximum":u32::MAX}});
    let stroke = json!({
        "type":"object", "additionalProperties":false, "required":["mode","radius","points"],
        "properties":{
            "mode":{"enum":["restore","exclude"]},
            "radius":{"type":"integer","minimum":1,"maximum":1024},
            "points":{"type":"array","minItems":1,"maxItems":4096,"items":point}
        }
    });
    json!({
        "type":"object", "additionalProperties":false, "required":["view","strokes"],
        "properties":{
            "view":{"type":"string","pattern":"^[0-9a-f]{64}$"},
            "strokes":{"type":"array","minItems":1,"maxItems":64,"items":stroke}
        },
        "constraints":{"maxTotalPoints":4096,"withinView":true,"units":"fullSizePixels"}
    })
}

fn review_decision(doc: &mut Value) {
    let training = ["steps", "max-resolution", "max-splats"];
    let reconstruction = ["matching", "max-features"];
    let has_any = |keys: &[&str]| json!({"anyOf":keys.iter().map(|key|json!({"required":[key]})).collect::<Vec<_>>()});
    let visual = json!({"required":["visual"],"properties":{"visual":{"const":true}}});
    push(
        doc,
        "allOf",
        json!({
            "if":{"properties":{"decision":{"const":"correct"}}},
            "then":{"required":["patch"],"allOf":[visual]},
            "else":{"not":{"required":["patch"]}}
        }),
    );
    // A retry has to change a recipe. Mixing both kinds cannot be valid at
    // either checkpoint, even if visual evidence is provided.
    push(
        doc,
        "allOf",
        json!({
            "if":{"properties":{"decision":{"const":"retry"}}},
            "then":{"oneOf":[has_any(&training),has_any(&reconstruction)]},
            "else":{"not":{"anyOf":[has_any(&training),has_any(&reconstruction)]}}
        }),
    );
    push(
        doc,
        "allOf",
        json!({"if":has_any(&training), "then":visual}),
    );
    doc["constraints"] = json!({
        "requiresAssignedSession":true, "requiresCurrentEvidence":true,
        "decisionsByStage": {
            "masks":["approve","correct","reject"],
            "reconstruction":["approve","retry","reject"],
            "delivery":["approve","retry","reject"]
        },
        "retryOverridesByStage":{"delivery":training,"reconstruction":reconstruction},
        "visualRequiredByStage":{"masks":["approve","correct"],"delivery":["approve","retry"]},
        "requiresRemainingRetries":["correct","retry"]
    });
}
