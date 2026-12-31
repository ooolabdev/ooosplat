//! Multi-input admission uses the same inspections, identities and Runner as the desktop.
use super::*;
use crate::pipeline::{
    generation_policy::GenerationPolicy,
    inputs::*,
    reshoot::{CameraRelation, ModelCondition, ReshootOptions},
};
use crate::project::ImageMatchingStrategy;
use crate::video::panorama::VideoProjection;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::OnceLock,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    inputs: GenerationInputs,
    quality: Quality,
    #[serde(default)]
    generation_policy: Option<GenerationPolicy>,
    #[serde(default)]
    source_project_id: Option<Uuid>,
}
#[derive(Clone)]
struct Preflight {
    id: Uuid,
    identity: String,
    inputs: GenerationInputs,
    quality: Quality,
    policy: GenerationPolicy,
    source: Option<crate::pipeline::runner::ReshootSourceInfo>,
    materials: Vec<MaterialAnalysis>,
    colmap: Option<crate::reconstruction::direct_input::Inspection>,
    estimate: Option<crate::pipeline::estimate::RuntimeEstimate>,
}
fn cache() -> &'static Mutex<VecDeque<Preflight>> {
    static CACHE: OnceLock<Mutex<VecDeque<Preflight>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}
fn ai_role() -> Value {
    let coordinate = json!({"type":"integer","minimum":0,"maximum":10000});
    let point = json!({"type":"array","minItems":2,"maxItems":2,"items":coordinate});
    let points = json!({"type":"array","maxItems":64,"items":point});
    let stroke = json!({"type":"object","additionalProperties":false,
    "required":["frame","radius","keep","points"],"properties":{
        "frame":{"type":"integer","minimum":0},"radius":{"type":"integer","minimum":1,"maximum":1000},
        "keep":{"type":"boolean"},"points":{"type":"array","minItems":1,"maxItems":32768,"items":point}
    }});
    let mut recipe = json!({
        "automatic":{"type":"boolean","default":false},
        "inverted":{"type":"boolean","default":false,"description":"Reverse the role's keep/discard selection before applying brush corrections."},
        "target":{"type":["string","null"],"minLength":1,"maxLength":128},
        "panorama":{"type":"boolean","default":false},"shadows":{"type":"boolean","default":false},
        "positive":points,"negative":points,
        "bounds":{"type":["array","null"],"minItems":4,"maxItems":4,"items":coordinate}
    });
    let mut view = recipe.clone();
    view["frame"] = json!({"type":"integer","minimum":0});
    recipe["version"] = json!({"const":1});
    recipe["strokes"] = json!({"type":"array","maxItems":1024,"items":stroke});
    recipe["overrides"] = json!({
        "type":"array","maxItems":1024,
        "description":"Replacement prompts for individual views, strictly increasing by original frame/photo index. Brush edits are applied last.",
        "items":{"type":"object","additionalProperties":false,"required":["frame"],"properties":view}
    });
    json!({"type":"object","additionalProperties":false,"required":["kind","recipe"],
    "description":"Installed models only. Choose automatic:true, a target (person for people), or positive points / xyxy bounds. Coordinates 0..10000, radius relative to the shorter edge. Zero-based original frame or photo index.",
    "properties":{"kind":{"const":"ai"},"recipe":{"type":"object","additionalProperties":false,
        "required":["version"],"properties":recipe}}})
}
pub(super) fn schema() -> Value {
    let path = json!({"type":"string","minLength":1});
    let source = json!({"oneOf":[{"type":"object","additionalProperties":false,"required":["kind","path"],"properties":{"kind":{"enum":["video","imageFolder"]},"path":path}},{"type":"object","additionalProperties":false,"required":["kind","paths"],"properties":{"kind":{"const":"images"},"paths":{"type":"array","minItems":1,"items":path}}}]});
    let mut schema = json!({"oneOf":[{"type":"object","additionalProperties":false,"required":["mode","items"],"properties":{"mode":{"const":"materials"},"items":{"type":"array","minItems":1,"items":{"type":"object","additionalProperties":false,"required":["id","source"],"properties":{"id":{"type":"string","minLength":1},"source":source,"identity":{"type":["string","null"]},"projection":{"enum":["auto","perspective","equirectangular"],"default":"auto"},"imageMatchingStrategy":{"enum":["sequential","exhaustive"]},"cameraRelation":{"enum":["same","different","unsure"]},"confirmedSmallImages":{"type":"boolean"},"confirmedImageOrder":{"type":"boolean"},"frameRemovalFps":{"type":["number","null"],"minimum":0.0}}}}}},{"type":"object","additionalProperties":false,"required":["mode","input"],"properties":{"mode":{"const":"colmap"},"input":{"type":"object","additionalProperties":false,"required":["model","images"],"properties":{"model":path,"images":path,"database":{"type":["string","null"]},"identity":{"type":["string","null"]}}}}}]});
    let mask_role = json!({"oneOf":[{"type":"null"},{"type":"object","additionalProperties":false,"required":["kind"],"properties":{"kind":{"const":"sourceAlpha"}}},{"type":"object","additionalProperties":false,"required":["kind","source"],"properties":{"kind":{"const":"external"},"source":source,"identity":{"type":["string","null"]}}}]});
    let masks = json!({"oneOf":[{"type":"null"},{"type":"object","additionalProperties":false,"properties":{"background":mask_role,"foreground":mask_role}}]});
    schema["oneOf"][1]["properties"]["input"]["properties"]["masks"] = masks.clone();
    let mut materials_masks = masks;
    for role in ["background", "foreground"] {
        let variants = materials_masks["oneOf"][1]["properties"][role]["oneOf"]
            .as_array_mut()
            .unwrap();
        let ai = ai_role();
        let combined = json!({
            "type":"object","additionalProperties":false,"required":["kind","recipe","custom"],
            "description":"Keep only pixels accepted by both the AI recipe and this separate custom mask.",
            "properties":{"kind":{"const":"combined"},"recipe":ai["properties"]["recipe"],
                "custom":{"oneOf":&variants[1..]}}
        });
        variants.extend([ai, combined]);
    }
    schema["oneOf"][0]["properties"]["items"]["items"]["properties"]["masks"] = materials_masks;
    if !crate::pipeline::input_admission::COLMAP_IMPORT_ENABLED {
        schema["oneOf"].as_array_mut().unwrap().retain(|branch| {
            branch
                .pointer("/properties/mode/const")
                .and_then(Value::as_str)
                != Some("colmap")
        });
    }
    schema
}
pub(super) fn extend_schema(schema: &mut Value) {
    schema["properties"]["inputs"] = self::schema();
    if let Some(required) = schema["required"].as_array_mut() {
        required.retain(|v| v != "input_path");
    }
    schema["oneOf"] = json!([{"required":["input_path"],"not":{"required":["inputs"]}},{"required":["inputs"],"not":{"required":["input_path"]}}]);
    if schema["properties"].get("answers").is_some() {
        schema["properties"]["answers"]["properties"]["inputs"] = json!({"type":"object","additionalProperties":{"type":"object","additionalProperties":false,"properties":{"input_projection":{"enum":["perspective","equirectangular"]},"small_images":{"type":"boolean"},"image_order":{"enum":["sequential","exhaustive"]},"camera_relation":{"enum":["same","different","unsure"]}}}});
    }
}
pub(super) fn authorize(tools: &McpTools, inputs: &GenerationInputs) -> Result<()> {
    // Authorize declared roots before enumerating members or parsing model data.
    for path in inputs.declared_mask_paths() {
        authorize_input(&path, &tools.settings.input_roots)?;
    }
    match inputs {
        GenerationInputs::Colmap { input } => {
            authorize_input(&input.model, &tools.settings.input_roots)?;
            for name in [
                "cameras.bin",
                "images.bin",
                "points3D.bin",
                "cameras.txt",
                "images.txt",
                "points3D.txt",
            ] {
                let file = input.model.join(name);
                if file.exists() {
                    authorize_input(&file, &tools.settings.input_roots)?;
                }
            }
            authorize_input(&input.images, &tools.settings.input_roots)?;
            if let Some(db) = &input.database {
                authorize_input(
                    if db.exists() {
                        db
                    } else {
                        db.parent().unwrap_or(Path::new(""))
                    },
                    &tools.settings.input_roots,
                )?;
            }
        }
        GenerationInputs::Materials { items } => {
            for item in items {
                match &item.source {
                    InputSource::Images { paths } => {
                        for path in paths {
                            authorize_input(path, &tools.settings.input_roots)?;
                        }
                    }
                    source => {
                        authorize_input(source.path(), &tools.settings.input_roots)?;
                    }
                }
            }
        }
    }
    // This helper admits new MCP input only. Check capability/type after the
    // declared paths are authorized, before Video's extension validation can
    // turn a database selection into an unrelated INVALID_PATH rejection.
    crate::pipeline::input_admission::ensure_new_inputs_supported(inputs)?;
    for path in inputs.paired_authorized_paths()? {
        authorize_input(&path, &tools.settings.input_roots)?;
    }
    Ok(())
}
async fn preflight(tools: &McpTools, mut r: Request) -> Result<Preflight> {
    if matches!(&r.inputs, GenerationInputs::Colmap { .. }) {
        // Capability rejection does not read any caller-supplied path.
        crate::pipeline::input_admission::ensure_colmap_import_enabled()?;
    }
    authorize(tools, &r.inputs)?;
    r.inputs = r.inputs.canonicalized()?;
    let policy = normalized_new_policy(r.generation_policy)?;
    let source = if let Some(id) = r.source_project_id {
        let runner = crate::pipeline::runner::PipelineRunner::new(tools.engines.clone(), |_| {})
            .with_invocation_access(Some(crate::pipeline::access::InvocationAccess::restricted(
                tools.settings.input_roots.clone(),
            )));
        Some(Box::pin(runner.inspect_reshoot_source_v2(id)).await?)
    } else {
        None
    };
    if source.is_some() && matches!(r.inputs, GenerationInputs::Colmap { .. }) {
        return Err(ServiceError::new("INVALID_ARGUMENT", INVALID_COLMAP));
    }
    let mut materials = vec![];
    let mut colmap = None;
    match &r.inputs {
        GenerationInputs::Materials { items } => {
            for item in items {
                let analysis =
                    inspect_new_material(&tools.engines, item, r.quality, policy).await?;
                if analysis.projection_detection.insv_model.is_some()
                    && item.projection == VideoProjection::Perspective
                {
                    return Err(ServiceError::new(
                        "INVALID_PROJECTION",
                        "The selected projection is incompatible with this input or source project.",
                    ));
                }
                materials.push(analysis);
            }
        }
        GenerationInputs::Colmap { input } => {
            colmap = Some(crate::reconstruction::direct_input::inspect_with_masks(
                input,
            )?)
        }
    }
    let key = serde_json::to_vec(&json!([
        r.inputs,
        r.quality,
        policy,
        source.as_ref().map(|s| &s.source_identity),
        source.as_ref().and_then(|s| s.source_alpha_channel),
        materials.iter().map(|a| &a.identity).collect::<Vec<_>>(),
        colmap.as_ref().map(|c| &c.identity)
    ]))?;
    let identity = format!("{:x}", Sha256::digest(key));
    let mut cache = cache().lock().await;
    if let Some(p) = cache.iter().find(|p| p.identity == identity) {
        return Ok(p.clone());
    }
    let p = Preflight {
        id: Uuid::new_v4(),
        identity,
        inputs: r.inputs,
        quality: r.quality,
        policy,
        source,
        estimate: crate::pipeline::inputs::estimate(
            &materials,
            r.quality,
            &crate::project::catalog::runtime_samples().await,
        ),
        materials,
        colmap,
    };
    if cache.len() >= 64 {
        cache.pop_front();
    }
    cache.push_back(p.clone());
    Ok(p)
}

fn normalized_new_policy(policy: Option<GenerationPolicy>) -> Result<GenerationPolicy> {
    let policy = policy.unwrap_or_default().validate()?;
    Ok(policy.for_new_task().validate()?)
}

/// Legacy transport facade: one stable material ID, the same canonicalization,
/// inspection and preflight identity as the ordered-input endpoint.
pub(super) async fn inspect_single(
    tools: &McpTools,
    path: PathBuf,
    quality: Quality,
    policy: GenerationPolicy,
    source_project_id: Option<Uuid>,
) -> Result<(
    Uuid,
    MaterialAnalysis,
    Option<crate::pipeline::runner::ReshootSourceInfo>,
)> {
    let source = InputSource::from_supported_path(path);
    let p = preflight(
        tools,
        Request {
            inputs: GenerationInputs::Materials {
                items: vec![MaterialInput {
                    masks: None,
                    id: "input".into(),
                    source,
                    identity: None,
                    projection: VideoProjection::Auto,
                    image_matching_strategy: Default::default(),
                    camera_relation: None,
                    confirmed_small_images: false,
                    confirmed_image_order: false,
                    frame_removal_fps: None,
                }],
            },
            quality,
            generation_policy: Some(policy),
            source_project_id,
        },
    )
    .await?;
    Ok((
        p.id,
        p.materials.into_iter().next().expect("one material"),
        p.source,
    ))
}

/// Preserve the old inspection tool's response shape, while resolving the
/// incoming material independently of the source's folded projection field.
pub(super) async fn inspect_reshoot_single(
    tools: &McpTools,
    path: PathBuf,
    quality: Quality,
    source_project_id: Uuid,
    generation_policy: Option<GenerationPolicy>,
) -> Result<Value> {
    let source = InputSource::from_supported_path(path);
    let p = preflight(
        tools,
        Request {
            inputs: GenerationInputs::Materials {
                items: vec![MaterialInput {
                    masks: None,
                    id: "input".into(),
                    source,
                    identity: None,
                    projection: VideoProjection::Auto,
                    image_matching_strategy: Default::default(),
                    camera_relation: None,
                    confirmed_small_images: false,
                    confirmed_image_order: false,
                    frame_removal_fps: None,
                }],
            },
            quality,
            generation_policy,
            source_project_id: Some(source_project_id),
        },
    )
    .await?;
    let a = &p.materials[0];
    let video = a.video.as_ref();
    let images = a.image_sequence.as_ref();
    let (width, height, alpha) = if let Some(v) = video {
        (v.width, v.height, v.has_alpha)
    } else {
        let i = images.expect("image material");
        (i.width, i.height, i.has_alpha)
    };
    let count = a.plan.as_ref().map_or_else(
        || images.map_or(0, |i| i.image_count),
        |f| f.estimated_frames,
    );
    let assistance = geometry::preflight(
        &tools.engines.brush,
        p.policy,
        [geometry::input_alpha(video, images)],
        p.source.as_ref(),
    )
    .await;
    Ok(
        json!({"source":p.source,"geometry_assistance":assistance,"input":{
            "video":a.video,"sourceIdentity":a.legacy_identity,"projectionDetection":a.projection_detection,
            "imageSequence":a.image_sequence,"inputType":if video.is_some(){"video"}else{"images"},
            "imageCount":images.map(|i|i.image_count),"duration":video.map(|v|v.duration),
            "preparedWidth":width,"preparedHeight":height,"estimatedFrames":count,"hasAlpha":alpha,
            "maskCount":if alpha{count}else{0},"compatible":true,"incompatibilityReason":null,"estimate":p.estimate
        }}),
    )
}

pub(super) fn single_questions(
    inspection: &generation::Inspection,
    answers: Option<&generation::Answers>,
) -> Vec<Value> {
    let source = inspection.material_source();
    let mapped = answers.map(|a| Answers {
        model_condition: a.model_condition,
        small_images: a.small_images,
        inputs: BTreeMap::from([(
            "input".into(),
            SourceAnswers {
                input_projection: a.input_projection,
                small_images: a.small_images,
                image_order: a.image_order,
                camera_relation: a.camera_relation,
            },
        )]),
    });
    let p = Preflight {
        id: inspection.id,
        identity: inspection.identity.clone(),
        inputs: GenerationInputs::Materials {
            items: vec![MaterialInput {
                masks: None,
                id: "input".into(),
                source,
                identity: None,
                projection: VideoProjection::Auto,
                image_matching_strategy: Default::default(),
                camera_relation: None,
                confirmed_small_images: false,
                confirmed_image_order: false,
                frame_removal_fps: None,
            }],
        },
        quality: inspection.quality,
        policy: inspection.policy,
        source: inspection.source.clone(),
        colmap: None,
        estimate: None,
        materials: vec![MaterialAnalysis {
            masks: None,
            id: "input".into(),
            identity: inspection.identity.clone(),
            legacy_identity: None,
            video: inspection.analysis.video.clone(),
            image_sequence: inspection.analysis.image_sequence.clone(),
            dimensions: vec![],
            projection_detection: inspection.analysis.projection_detection.clone(),
            plan: None,
            frame_sampling_range: None,
        }],
    };
    questions(&p, mapped.as_ref())
        .into_iter()
        .map(|mut q| {
            q.as_object_mut().unwrap().remove("source_id");
            q
        })
        .collect()
}
fn question(
    id: &str,
    key: &str,
    title: &str,
    description: Option<&str>,
    options: &[(&str, &str)],
    count: u64,
) -> Value {
    json!({"source_id":id,"key":key,"title":generation::text(title,count),"description":description.map(|s|generation::text(s,count)),"options":options.iter().map(|(value,label)|json!({"value":if key=="small_images"{json!(true)}else{json!(value)},"label":generation::text(label,count)})).collect::<Vec<_>>()})
}
/// New clients answer once for the task. Old clients can still acknowledge
/// every image source explicitly; a partial source answer is not task consent.
fn small_images_confirmed(items: &[MaterialInput], answers: Option<&Answers>) -> bool {
    if let Some(accepted) = answers.and_then(|a| a.small_images) {
        return accepted;
    }
    items.iter().all(|item| {
        matches!(&item.source, InputSource::Video { .. })
            || item.confirmed_small_images
            || answers
                .and_then(|a| a.inputs.get(&item.id))
                .and_then(|a| a.small_images)
                == Some(true)
    })
}

fn questions(p: &Preflight, answers: Option<&Answers>) -> Vec<Value> {
    let mut questions = vec![];
    if p.source.is_some() && answers.is_none_or(|a| a.model_condition.is_none()) {
        questions.push(question(
            "",
            "model_condition",
            "reshoot.conditionTitle",
            None,
            &[
                ("appearance", "reshoot.condition.appearance"),
                ("geometry", "reshoot.condition.geometry"),
                ("unsure", "reshoot.condition.unsure"),
                ("good", "reshoot.condition.good"),
            ],
            0,
        ));
        if let Some(options) = questions
            .last_mut()
            .and_then(|q| q["options"].as_array_mut())
        {
            for option in options {
                option["description"] = generation::text(
                    &format!(
                        "reshoot.condition.{}Hint",
                        option["value"].as_str().unwrap()
                    ),
                    0,
                );
            }
        }
    }
    if let GenerationInputs::Materials { items } = &p.inputs {
        for (item, a) in items.iter().zip(&p.materials) {
            let answer = answers.and_then(|answers| answers.inputs.get(&item.id));
            let count = a.image_sequence.as_ref().map_or(0, |i| i.image_count);
            let images = a.image_sequence.is_some();
            let projection = answer.and_then(|a| a.input_projection).unwrap_or(
                if a.projection_detection.confirmed_erp {
                    VideoProjection::Equirectangular
                } else if !a.projection_detection.requires_choice {
                    VideoProjection::Perspective
                } else {
                    item.projection
                },
            );
            if a.projection_detection.requires_choice && projection == VideoProjection::Auto {
                let mut options = vec![(
                    "perspective",
                    if images {
                        "source.images"
                    } else {
                        "panorama.ordinaryDetected"
                    },
                )];
                if a.projection_detection.supported_erp {
                    options.push((
                        "equirectangular",
                        if images {
                            "source.panoramaImages"
                        } else {
                            "source.fullPanorama"
                        },
                    ));
                }
                questions.push(question(
                    &item.id,
                    "input_projection",
                    if images {
                        "source.chooseImageType"
                    } else {
                        "source.chooseType"
                    },
                    Some(if images {
                        "source.ambiguousImages"
                    } else {
                        "panorama.ambiguous"
                    }),
                    &options,
                    count,
                ));
            }
            if p.source.is_some()
                && projection == VideoProjection::Perspective
                && answer
                    .and_then(|a| a.camera_relation)
                    .or(item.camera_relation)
                    .is_none()
            {
                questions.push(question(
                    &item.id,
                    "camera_relation",
                    "reshoot.cameraTitle",
                    Some("reshoot.cameraDescription"),
                    &[
                        ("same", "reshoot.camera.same"),
                        ("different", "reshoot.camera.different"),
                        ("unsure", "reshoot.camera.unsure"),
                    ],
                    count,
                ));
            }
            if images
                && count > 100
                && !item.confirmed_image_order
                && answer.and_then(|a| a.image_order).is_none()
            {
                questions.push(question(
                    &item.id,
                    "image_order",
                    "preflight.imageOrderTitle",
                    Some("preflight.imageOrderDescription"),
                    &[
                        ("sequential", "preflight.ordered"),
                        ("exhaustive", "preflight.unordered"),
                    ],
                    count,
                ));
            }
        }
        let count = GenerationInputCount::from_analyses(&p.materials);
        if count.needs_small_warning(p.source.is_some()) && !small_images_confirmed(items, answers)
        {
            let mut warning = question(
                "",
                "small_images",
                "dialog.smallSequenceTitle",
                Some("dialog.smallSequence"),
                &[("accepted", "preflight.acceptWarning")],
                count.images,
            );
            warning["image_count"] = json!(count.images);
            warning["recommended_count"] = json!(30);
            warning["requires_user_confirmation"] = json!(true);
            warning["vggt_mu_candidate"] =
                json!(crate::pipeline::inputs::vggt_candidate(items, &p.materials));
            questions.push(warning);
        }
    }
    questions
}
async fn public(tools: &McpTools, p: &Preflight) -> Result<Value> {
    let mut analyses = serde_json::to_value(&p.materials)?;
    for (a, material) in analyses
        .as_array_mut()
        .into_iter()
        .flatten()
        .zip(&p.materials)
    {
        if let Some(frames) = material.mask_frames() {
            a["maskFrames"] = json!(frames);
        }
        if let Some(plan) = a.get_mut("plan").and_then(Value::as_object_mut) {
            plan.remove("selectedFrames");
            plan.remove("candidateFrames");
        }
        if let Some(d) = a
            .get_mut("projectionDetection")
            .and_then(Value::as_object_mut)
        {
            d.remove("previewJpeg");
        }
    }
    let assistance = geometry::preflight(
        &tools.engines.brush,
        p.policy,
        p.materials
            .iter()
            .map(MaterialAnalysis::geometry_restriction_hint)
            .chain(p.colmap.as_ref().map(|view| {
                view.masks
                    .as_ref()
                    .map_or(view.source_has_alpha, |m| Some(m.background.is_some()))
            })),
        p.source.as_ref(),
    )
    .await;
    Ok(
        json!({"preflight_id":p.id,"input_source_identity":p.identity,"input":{"inputs":p.inputs,"materials":snake(analyses),"colmap":p.colmap.as_ref().map(|v|snake(serde_json::to_value(v).unwrap()))},"source":p.source.as_ref().map(|v|snake(serde_json::to_value(v).unwrap())),"generation_policy":snake(serde_json::to_value(p.policy)?),"plan":{"estimated_frames":p.colmap.as_ref().map(|c|c.image_count).unwrap_or_else(||p.materials.iter().map(|a|a.plan.as_ref().map_or_else(||a.image_sequence.as_ref().map_or(0,|i|i.image_count),|f|f.estimated_frames)).sum::<u64>())},"estimate":p.estimate,"plan_is_estimate":true,"max_splats":null,"questions":questions(p,None),"gps":{"status":"pending"},"gpu":gpu_inventory_public(tools).await?,"geometry_assistance":assistance}),
    )
}
pub(super) async fn inspect(tools: &McpTools, args: Value) -> Result<Value> {
    let p = preflight(tools, parse(args)?).await?;
    let mut result = public(tools, &p).await?;
    if p.materials
        .iter()
        .filter_map(|m| m.masks.as_deref())
        .any(|m| m.uses_ai())
    {
        result["mask_models"] = crate::pipeline::ai_mask::model_status().await?;
    }
    Ok(result)
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceAnswers {
    input_projection: Option<VideoProjection>,
    small_images: Option<bool>,
    image_order: Option<ImageMatchingStrategy>,
    camera_relation: Option<CameraRelation>,
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Answers {
    model_condition: Option<ModelCondition>,
    small_images: Option<bool>,
    #[serde(default)]
    inputs: BTreeMap<String, SourceAnswers>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    inputs: GenerationInputs,
    quality: Quality,
    client_request_id: String,
    generation_policy: Option<GenerationPolicy>,
    source_project_id: Option<Uuid>,
    preflight_id: Option<Uuid>,
    input_source_identity: Option<String>,
    #[serde(default)]
    answers: Answers,
    #[serde(default)]
    gpu_selection: Option<crate::engines::gpu_selection::GpuSelection>,
}
pub(super) async fn create(tools: &McpTools, args: Value) -> Result<Value> {
    let mut intent = args.clone();
    let object = intent
        .as_object_mut()
        .ok_or_else(|| ServiceError::new("INVALID_ARGUMENT", "Expected object"))?;
    object.remove("preflight_id");
    object.remove("client_request_id");
    let request: Create = parse(args)?;
    let legacy_intent = intent.clone();
    let geometry_explicit = intent
        .pointer("/generation_policy/geometryAssistanceEnabled")
        .is_some();
    let normalized_policy = normalized_new_policy(request.generation_policy)?;
    intent["generation_policy"] = serde_json::to_value(normalized_policy)?;
    if let Some(old) = tools
        .tasks
        .all()
        .await?
        .into_iter()
        .find(|t| t.client_request_id.as_ref() == Some(&request.client_request_id))
    {
        let saved_intent = old
            .request_parameters
            .as_ref()
            .and_then(|p| p.get("mcp_intent"));
        if saved_intent.is_some_and(|saved| {
            crate::pipeline::generation_policy::matches_creation_intent(
                saved,
                &intent,
                "generation_policy",
                geometry_explicit,
            )
        }) || saved_intent == Some(&legacy_intent)
        {
            return public_task(old);
        }
        return Err(ServiceError::new(
            "IDEMPOTENCY_CONFLICT",
            "client_request_id already identifies different parameters",
        ));
    }
    let p = preflight(
        tools,
        Request {
            inputs: request.inputs,
            quality: request.quality,
            generation_policy: Some(normalized_policy),
            source_project_id: request.source_project_id,
        },
    )
    .await?;
    if request.answers.inputs.keys().any(|id|!matches!(&p.inputs,GenerationInputs::Materials{items} if items.iter().any(|i|&i.id==id))){return Err(ServiceError::new("INPUT_CHANGED","Answers refer to another input"));}
    if request.preflight_id.is_some_and(|id| id != p.id)
        || request
            .input_source_identity
            .as_ref()
            .is_some_and(|id| id != &p.identity)
    {
        return Err(ServiceError::new(
            "INPUT_CHANGED",
            "Input or configuration changed; inspect and confirm again",
        ));
    }
    if matches!(&p.inputs, GenerationInputs::Materials { .. }) {
        GenerationInputCount::from_analyses(&p.materials).require_minimum(p.source.is_some())?;
    }
    let mut inputs = p.inputs.clone();
    if let GenerationInputs::Materials { items } = &mut inputs {
        for (item, a) in items.iter_mut().zip(&p.materials) {
            let answer = request.answers.inputs.get(&item.id);
            let count = a.image_sequence.as_ref().map(|i| i.image_count);
            item.identity = Some(a.identity.clone());
            item.projection = answer.and_then(|a| a.input_projection).unwrap_or(
                if a.projection_detection.confirmed_erp {
                    VideoProjection::Equirectangular
                } else if !a.projection_detection.requires_choice {
                    VideoProjection::Perspective
                } else {
                    item.projection
                },
            );
            if a.projection_detection.insv_model.is_some()
                && item.projection == VideoProjection::Perspective
            {
                return Err(ServiceError::new(
                    "INVALID_PROJECTION",
                    "The selected projection is incompatible with this input or source project.",
                ));
            }
            item.confirmed_small_images = p.source.is_some()
                || request.answers.small_images == Some(true)
                || answer.and_then(|a| a.small_images) == Some(true)
                || item.confirmed_small_images;
            item.confirmed_image_order =
                answer.and_then(|a| a.image_order).is_some() || item.confirmed_image_order;
            item.image_matching_strategy = if count.is_some_and(|n| n > 100) {
                answer
                    .and_then(|a| a.image_order)
                    .unwrap_or(item.image_matching_strategy)
            } else {
                ImageMatchingStrategy::Exhaustive
            };
            item.camera_relation = answer
                .and_then(|a| a.camera_relation)
                .or(item.camera_relation);
            if item.projection == VideoProjection::Equirectangular {
                item.camera_relation = None;
            }
        }
    } else if let GenerationInputs::Colmap { input } = &mut inputs {
        input.identity = p.colmap.as_ref().map(|c| c.identity.clone());
    }
    let pending = questions(&p, Some(&request.answers));
    if !pending.is_empty() {
        let mut error = ServiceError::new(
            "CONFIRMATION_REQUIRED",
            "Ask the user the pending input questions before creating a task",
        );
        error.details = Some(
            json!({"preflight_id":p.id,"input_source_identity":p.identity,"questions":pending}),
        );
        return Err(error);
    }
    crate::pipeline::inputs::validate_for_task(
        &tools.engines,
        &inputs,
        p.quality,
        p.policy,
        p.source.is_some(),
    )
    .await?;
    let gpu_selection = resolve_gpu_selection(tools, request.gpu_selection.clone(), None).await?;
    let options = p.source.as_ref().map(|source| ReshootOptions {
        condition: request.answers.model_condition.unwrap(),
        camera_relation: None,
        allow_fallback: p.policy.auto_retry_enabled,
        source_identity: source.source_identity.clone(),
        input_identity: serde_json::to_string(
            &p.materials.iter().map(|a| &a.identity).collect::<Vec<_>>(),
        )
        .unwrap(),
        projection: VideoProjection::Perspective,
        image_matching_strategy: ImageMatchingStrategy::Exhaustive,
    });
    let parameters = json!({"inputs":inputs,"generationPolicy":p.policy,"source_project_id":request.source_project_id,"reshootOptions":options,"mcp_intent":intent,"gpuSelection":gpu_selection});
    let root = crate::project::catalog::load_settings()
        .await?
        .projects_root;
    public_task(
        tools
            .tasks
            .create_with_engines(
                None,
                inputs.primary_path().to_path_buf(),
                p.quality,
                root,
                true,
                "mcp",
                Some(request.client_request_id),
                Some(parameters),
                tools.engines.clone(),
            )
            .await?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tools(root: &Path) -> McpTools {
        McpTools {
            app: None,
            tasks: TaskService::at(root.join("registry")),
            engines: crate::pipeline::runner::default_engine_paths(Some(root.join("no-engines"))),
            settings: McpSettings {
                enabled: true,
                port: 39877,
                input_roots: vec![std::fs::canonicalize(root).unwrap()],
            },
            telemetry: None,
        }
    }
    fn folder(path: &Path, count: usize) {
        std::fs::create_dir_all(path).unwrap();
        for i in 0..count {
            image::RgbImage::new(4, 3)
                .save(path.join(format!("{i}.png")))
                .unwrap();
        }
    }
    #[tokio::test]
    async fn geometry_preflight_combines_real_source_alpha_and_keeps_explicit_choice() {
        let root = tempfile::tempdir().unwrap();
        let tools = tools(root.path());
        let rgb = root.path().join("rgb");
        let rgba = root.path().join("opaque-alpha");
        folder(&rgb, 15);
        std::fs::create_dir(&rgba).unwrap();
        for i in 0..15 {
            image::RgbaImage::from_pixel(4, 3, image::Rgba([10, 20, 30, 255]))
                .save(rgba.join(format!("{i}.png")))
                .unwrap();
        }
        let inputs = json!({"mode":"materials","items":[{"id":"rgb","source":{"kind":"imageFolder","path":rgb}},{"id":"rgba","source":{"kind":"imageFolder","path":rgba}}]});
        let request = json!({"inputs":inputs,"quality":"fast","generation_policy":{"geometryAssistanceEnabled":true}});
        let plan = tools
            .dispatch("inspect_generation_input", request.clone())
            .await
            .unwrap();
        assert_eq!(
            plan["input"]["materials"][0]["image_sequence"]["has_alpha"],
            false
        );
        assert_eq!(
            plan["input"]["materials"][1]["image_sequence"]["has_alpha"],
            true
        );
        assert_eq!(plan["geometry_assistance"]["requested"], true);
        assert_eq!(plan["geometry_assistance"]["planned_mode"], "normals_only");
        assert_eq!(plan["geometry_assistance"]["alpha_restricted"], true);
        assert_eq!(
            plan["geometry_assistance"]["requires_confirmation_to_disable"],
            true
        );
        assert_eq!(plan["geometry_assistance"]["view_policy"], "bounded64V2");
        assert_eq!(
            tools
                .dispatch("inspect_generation_input", request.clone())
                .await
                .unwrap()["preflight_id"],
            plan["preflight_id"]
        );
        let mut off = request;
        off.as_object_mut().unwrap().remove("generation_policy");
        let disabled = tools
            .dispatch("inspect_generation_input", off.clone())
            .await
            .unwrap();
        assert_eq!(disabled["geometry_assistance"]["planned_mode"], "off");
        assert_eq!(disabled["geometry_assistance"]["requested"], false);
        assert_eq!(
            disabled["geometry_assistance"]["requires_confirmation_to_disable"],
            false
        );
        assert!(disabled["geometry_assistance"]["alpha_restricted"].is_null());
        assert_ne!(disabled["preflight_id"], plan["preflight_id"]);
        off["generation_policy"] = json!({"geometryAssistanceEnabled":false});
        assert_eq!(
            tools
                .dispatch("inspect_generation_input", off)
                .await
                .unwrap()["preflight_id"],
            disabled["preflight_id"]
        );
        assert!(tools.tasks.all().await.unwrap().is_empty());
    }
    #[tokio::test]
    async fn disabled_colmap_preflight_and_creation_create_no_task() {
        let root = tempfile::tempdir().unwrap();
        let tools = tools(root.path());
        let inputs = json!({"mode":"colmap","input":{"model":root.path().join("missing-model"),"images":root.path().join("missing-images")}});
        let inspected = inspect(&tools, json!({"inputs":inputs,"quality":"balanced"}))
            .await
            .unwrap_err();
        assert_eq!(inspected.code, "UNSUPPORTED_INPUT");
        assert_eq!(
            inspected.reason,
            Some(crate::error::InputAdmissionReason::ColmapDisabled)
        );
        let created = create(
            &tools,
            json!({"inputs":inputs,"quality":"balanced","client_request_id":"disabled-colmap"}),
        )
        .await
        .unwrap_err();
        assert_eq!(created.code, "UNSUPPORTED_INPUT");
        assert_eq!(created.reason, inspected.reason);
        assert!(tools.tasks.all().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn multiple_image_sources_share_one_count_confirmation() {
        let root = tempfile::tempdir().unwrap();
        let tools = tools(root.path());
        for (left, right) in [(15, 15), (14, 15), (1, 1)] {
            let a = root.path().join(format!("a-{left}-{right}"));
            let b = root.path().join(format!("b-{left}-{right}"));
            folder(&a, left);
            folder(&b, right);
            let inputs = json!({"mode":"materials","items":[{"id":"left","source":{"kind":"imageFolder","path":a}},{"id":"right","source":{"kind":"imageFolder","path":b}}]});
            let request = json!({"inputs":inputs,"quality":"fast","generation_policy":{"geometryAssistanceEnabled":false}});
            let p = inspect(&tools, request.clone()).await.unwrap();
            let mut create_request = request;
            create_request["client_request_id"] = json!(format!("count-{left}-{right}"));
            if left + right >= 30 {
                assert!(p["questions"].as_array().unwrap().is_empty());
            } else {
                assert_eq!(p["questions"].as_array().unwrap().len(), 1);
                assert_eq!(p["questions"][0]["key"], "small_images");
                assert_eq!(p["questions"][0]["source_id"], "");
                let warning = &p["questions"][0];
                assert_eq!(warning["image_count"], left + right);
                assert_eq!(warning["recommended_count"], 30);
                assert_eq!(warning["requires_user_confirmation"], true);
                // A combined count isn't sufficient for a one-folder engine.
                assert_eq!(warning["vggt_mu_candidate"], false);
                assert!(p["questions"][0]["description"]["en"]
                    .as_str()
                    .unwrap()
                    .contains(&(left + right).to_string()));
                create_request["answers"] = json!({"inputs":{"left":{"small_images":true}}});
                assert_eq!(
                    create(&tools, create_request.clone())
                        .await
                        .unwrap_err()
                        .code,
                    "CONFIRMATION_REQUIRED"
                );
                create_request["answers"] = json!({"small_images":false,"inputs":{"left":{"small_images":true},"right":{"small_images":true}}});
                assert_eq!(
                    create(&tools, create_request.clone())
                        .await
                        .unwrap_err()
                        .code,
                    "CONFIRMATION_REQUIRED"
                );
                // Check both the new task-wide answer and old source answers.
                create_request["answers"] = if left == 1 {
                    json!({"inputs":{"left":{"small_images":true},"right":{"small_images":true}}})
                } else {
                    json!({"small_images":true})
                };
            }
            let created = create(&tools, create_request.clone()).await.unwrap();
            assert_eq!(created["status"], "created");
            assert_eq!(
                create(&tools, create_request).await.unwrap()["task_id"],
                created["task_id"]
            );
        }
        assert_eq!(tools.tasks.all().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn singleton_material_is_inspectable_but_new_task_creation_is_rejected() {
        let root = tempfile::tempdir().unwrap();
        let tools = tools(root.path());
        let a = root.path().join("single");
        folder(&a, 1);
        for source in [
            json!({"kind":"imageFolder","path":a}),
            json!({"kind":"images","paths":[a.join("0.png")]}),
        ] {
            let request = json!({"inputs":{"mode":"materials","items":[{"id":"one","source":source}]},"quality":"fast"});
            let inspected = inspect(&tools, request.clone()).await.unwrap();
            assert_eq!(
                inspected["input"]["materials"][0]["image_sequence"]["image_count"],
                1
            );
            assert!(inspected["questions"].as_array().unwrap().is_empty());
            let mut create_request = request;
            create_request["client_request_id"] = json!("single");
            create_request["answers"] = json!({"small_images":true});
            let error = create(&tools, create_request).await.unwrap_err();
            assert_eq!(error.code, "INSUFFICIENT_IMAGES");
            assert_eq!(
                error.reason,
                Some(crate::error::InputAdmissionReason::InsufficientImages)
            );
        }
        assert!(tools.tasks.all().await.unwrap().is_empty());
    }
    #[tokio::test]
    async fn multi_input_admission_is_per_source_gated_idempotent_and_configuration_bound() {
        let root = tempfile::tempdir().unwrap();
        let tools = tools(root.path());
        folder(&root.path().join("left"), 101);
        folder(&root.path().join("right"), 101);
        let inputs = json!({"mode":"materials","items":[{"id":"left","source":{"kind":"imageFolder","path":root.path().join("left")}},{"id":"right","source":{"kind":"imageFolder","path":root.path().join("right")}}]});
        let request = json!({"inputs":inputs,"quality":"fast","generation_policy":{"version":5,"geometryAssistanceEnabled":false}});
        let p = inspect(&tools, request.clone()).await.unwrap();
        assert_eq!(
            p["generation_policy"]["version"],
            crate::pipeline::generation_policy::VERSION
        );
        assert_eq!(p["questions"].as_array().unwrap().len(), 2);
        assert_eq!(p["questions"][0]["source_id"], "left");
        assert!(p["input"]["materials"][0]
            .pointer("/projection_detection/preview_jpeg")
            .is_none());
        let mut create_request = request;
        create_request["client_request_id"] = json!("multi-1");
        create_request["preflight_id"] = p["preflight_id"].clone();
        create_request["input_source_identity"] = p["input_source_identity"].clone();
        let error = create(&tools, create_request.clone()).await.unwrap_err();
        assert_eq!(error.code, "CONFIRMATION_REQUIRED");
        assert!(tools.tasks.all().await.unwrap().is_empty());
        create_request["answers"] = json!({"inputs":{"left":{"image_order":"sequential"},"right":{"image_order":"exhaustive"}}});
        let created = create(&tools, create_request.clone()).await.unwrap();
        assert_eq!(created["status"], "created");
        let task = tools.tasks.all().await.unwrap().pop().unwrap();
        assert_eq!(
            task.request_parameters
                .as_ref()
                .unwrap()
                .pointer("/generationPolicy/version")
                .unwrap(),
            crate::pipeline::generation_policy::VERSION
        );
        assert_eq!(
            task.request_parameters
                .as_ref()
                .unwrap()
                .pointer("/inputs/items/0/imageMatchingStrategy")
                .unwrap(),
            "sequential"
        );
        assert_eq!(
            task.request_parameters
                .as_ref()
                .unwrap()
                .pointer("/inputs/items/1/imageMatchingStrategy")
                .unwrap(),
            "exhaustive"
        );
        assert_eq!(
            create(&tools, create_request.clone()).await.unwrap()["task_id"],
            created["task_id"]
        );
        assert_eq!(tools.tasks.all().await.unwrap().len(), 1);
        create_request["client_request_id"] = json!("multi-2");
        create_request["quality"] = json!("high");
        assert_eq!(
            create(&tools, create_request).await.unwrap_err().code,
            "INPUT_CHANGED"
        );
    }

    #[tokio::test]
    async fn legacy_multi_input_policy_is_normalized_before_preflight_identity() {
        let root = tempfile::tempdir().unwrap();
        let tools = tools(root.path());
        folder(&root.path().join("images"), 30);
        let inputs = json!({"mode":"materials","items":[{"id":"images","source":{"kind":"imageFolder","path":root.path().join("images")}}]});
        let legacy = inspect(
            &tools,
            json!({"inputs":inputs,"quality":"balanced","generation_policy":{"version":5}}),
        )
        .await
        .unwrap();
        let current = inspect(
            &tools,
            json!({"inputs":inputs,"quality":"balanced","generation_policy":{"version":crate::pipeline::generation_policy::VERSION}}),
        )
        .await
        .unwrap();
        assert_eq!(legacy["preflight_id"], current["preflight_id"]);
        assert_eq!(
            legacy["generation_policy"]["version"],
            crate::pipeline::generation_policy::VERSION
        );
    }

    #[test]
    fn ambiguous_reshoot_projection_defers_camera_question_until_perspective_answer() {
        let material = MaterialInput {
            masks: None,
            id: "ambiguous".into(),
            source: InputSource::Video {
                path: PathBuf::from("ambiguous.mov"),
            },
            identity: None,
            projection: VideoProjection::Auto,
            image_matching_strategy: Default::default(),
            camera_relation: None,
            confirmed_small_images: false,
            confirmed_image_order: false,
            frame_removal_fps: None,
        };
        let analysis = MaterialAnalysis {
            masks: None,
            id: material.id.clone(),
            identity: "material".into(),
            legacy_identity: None,
            video: Some(crate::video::VideoInfo {
                duration: 10.0,
                width: 1920,
                height: 960,
                fps: 30.0,
                total_frames: 300,
                codec: "h264".into(),
                rotation: 0,
                pixel_format: "yuv420p".into(),
                has_alpha: false,
            }),
            image_sequence: None,
            dimensions: vec![],
            projection_detection: crate::video::panorama::ProjectionDetection {
                source_identity: "material".into(),
                insv_model: None,
                unsupported: false,
                confirmed_erp: false,
                requires_choice: true,
                supported_erp: true,
                reason: String::new(),
                preview_jpeg: vec![],
            },
            plan: None,
            frame_sampling_range: None,
        };
        let p = Preflight {
            id: Uuid::new_v4(),
            identity: "preflight".into(),
            inputs: GenerationInputs::Materials {
                items: vec![material],
            },
            quality: Quality::Balanced,
            policy: GenerationPolicy::default(),
            source: Some(crate::pipeline::runner::ReshootSourceInfo {
                source_identity: "source".into(),
                projection: VideoProjection::Perspective,
                warm_available: true,
                project_id: Uuid::nil().to_string(),
                project_name: "source".into(),
                quality: Quality::Balanced,
                planner_enabled: true,
                camera_id: 1,
                camera_model: "SIMPLE_RADIAL".into(),
                width: 1920,
                height: 960,
                source_image_count: 10,
                eligible: true,
                reason: None,
                imported: false,
                source_alpha_channel: None,
            }),
            materials: vec![analysis],
            colmap: None,
            estimate: None,
        };
        let initial = questions(&p, None);
        assert_eq!(
            initial
                .iter()
                .map(|q| q["key"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["model_condition", "input_projection"]
        );

        let mut perspective = Answers {
            model_condition: Some(ModelCondition::Good),
            ..Default::default()
        };
        perspective.inputs.insert(
            "ambiguous".into(),
            SourceAnswers {
                input_projection: Some(VideoProjection::Perspective),
                ..Default::default()
            },
        );
        assert_eq!(
            questions(&p, Some(&perspective))[0]["key"],
            "camera_relation"
        );

        perspective
            .inputs
            .get_mut("ambiguous")
            .unwrap()
            .input_projection = Some(VideoProjection::Equirectangular);
        assert!(questions(&p, Some(&perspective)).is_empty());
    }
    #[tokio::test]
    async fn direct_colmap_readers_remain_available_but_new_preflight_and_create_are_disabled() {
        let root = tempfile::tempdir().unwrap();
        let input = crate::reconstruction::direct_input::tests::fixture(root.path(), false);
        let existing = crate::reconstruction::direct_input::inspect(&input).unwrap();
        assert_eq!(existing.image_count, 2);
        assert!(!existing.reshoot_eligible);
        let tools = tools(root.path());
        let request = json!({"inputs":{"mode":"colmap","input":input},"quality":"fast"});
        let error = inspect(&tools, request.clone()).await.unwrap_err();
        assert_eq!(error.code, "UNSUPPORTED_INPUT");
        assert_eq!(
            error.reason,
            Some(crate::error::InputAdmissionReason::ColmapDisabled)
        );
        let mut invalid = request.clone();
        invalid["input_path"] = json!(root.path());
        assert_eq!(
            inspect(&tools, invalid).await.unwrap_err().code,
            "INVALID_ARGUMENT"
        );
        let mut create_request = request;
        create_request["client_request_id"] = json!("direct-1");
        let error = create(&tools, create_request).await.unwrap_err();
        assert_eq!(error.code, "UNSUPPORTED_INPUT");
        assert!(tools.tasks.all().await.unwrap().is_empty());
    }
    #[tokio::test]
    async fn every_loose_image_and_nested_colmap_image_requires_authorization() {
        let root = tempfile::tempdir().unwrap();
        let allowed = root.path().join("allowed");
        let outside = root.path().join("outside");
        folder(&allowed, 2);
        folder(&outside, 2);
        let tools = tools(&allowed);
        let input = GenerationInputs::Materials {
            items: vec![MaterialInput {
                masks: None,
                id: "loose".into(),
                source: InputSource::Images {
                    paths: vec![allowed.join("0.png"), outside.join("1.png")],
                },
                identity: None,
                projection: VideoProjection::Perspective,
                image_matching_strategy: Default::default(),
                camera_relation: None,
                confirmed_small_images: true,
                confirmed_image_order: false,
                frame_removal_fps: None,
            }],
        };
        assert_eq!(
            authorize(&tools, &input).unwrap_err().code,
            "PATH_NOT_AUTHORIZED"
        );
    }
}
