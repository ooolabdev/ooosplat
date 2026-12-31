use super::*;
use crate::{engines::EnginePaths, pipeline::inputs::GenerationInputs};

enum Prepared {
    Inspect(Value),
    Run {
        input: PathBuf,
        quality: Quality,
        root: PathBuf,
        request: Value,
    },
}

async fn prepare(
    command: Commands,
    engines: &EnginePaths,
    cwd: &Path,
    dry_run: bool,
) -> Result<Prepared> {
    let Commands::Generate {
        review,
        tweaks,
        policy,
        input,
        projects_root,
        quality,
        video_projection,
        input_manifest,
        colmap_model,
        images,
        database,
        image_order,
        accept_small_image_warning,
        source_project,
        model_condition,
        camera_relation,
        inspect,
        gpu,
    } = command
    else {
        return Err(SplatError::Process("Expected generate".into()));
    };
    use crate::pipeline::{inputs::*, reshoot::ReshootOptions};
    if review.plan()?.is_some() && source_project.is_some() {
        return Err(SplatError::Process("UNSUPPORTED_INPUT".into()));
    }
    let policy = policy.policy()?;
    let mut inputs = if let Some(manifest) = input_manifest {
        manifest_inputs(&manifest, cwd).await?
    } else if let Some(model) = colmap_model {
        GenerationInputs::Colmap {
            input: ColmapInput {
                masks: None,
                model,
                images: images.unwrap(),
                database,
                identity: None,
            },
        }
    } else {
        GenerationInputs::Materials {
            items: crate::commands::classify_material_paths(input, None).await?,
        }
    };
    crate::pipeline::input_admission::ensure_new_inputs_supported(&inputs)?;
    inputs = inputs.canonicalized()?;
    inputs.authorized_paths()?;
    if source_project.is_some() && matches!(inputs, GenerationInputs::Colmap { .. }) {
        return Err(SplatError::Process(
            "COLMAP direct training cannot append inputs".into(),
        ));
    }
    let mut analyses = vec![];
    if let GenerationInputs::Materials { items } = &mut inputs {
        for item in items.iter_mut() {
            if video_projection != crate::video::panorama::VideoProjection::Auto {
                item.projection = video_projection;
            }
            let a = inspect_new_material(engines, item, quality, policy).await?;
            if a.projection_detection.insv_model.is_some() {
                crate::pipeline::inputs::projection(item, &a)?;
            }
            if item
                .identity
                .as_deref()
                .is_some_and(|expected| expected != a.identity)
            {
                return Err(SplatError::Process("INPUT_CHANGED".into()));
            }
            item.identity = Some(a.identity.clone());
            if !a.projection_detection.requires_choice
                && item.projection == crate::video::panorama::VideoProjection::Auto
            {
                item.projection = if a.projection_detection.confirmed_erp {
                    crate::video::panorama::VideoProjection::Equirectangular
                } else {
                    crate::video::panorama::VideoProjection::Perspective
                };
            }
            if let Some(order) = &image_order {
                item.image_matching_strategy = serde_json::from_value(serde_json::json!(order))?;
                item.confirmed_image_order = true;
            }
            item.confirmed_small_images |= accept_small_image_warning || source_project.is_some();
            if let Some(relation) = &camera_relation {
                item.camera_relation = Some(serde_json::from_value(serde_json::json!(relation))?);
            }
            analyses.push(a);
        }
    }
    let overrides = tweaks.resolve()?;
    overrides.check_request(&inputs, policy, source_project.is_some())?;
    if !inspect {
        validate_for_task(engines, &inputs, quality, policy, source_project.is_some()).await?;
        // Normal admission verifies the installed files in TaskService.
        // Preflight does not create a task, so it verifies them here instead.
        if let (true, GenerationInputs::Materials { items }) = (dry_run, &inputs) {
            let detector = items
                .iter()
                .filter_map(|i| i.masks.as_deref())
                .filter(|m| m.uses_ai())
                .map(|m| m.needs_detector())
                .reduce(|a, b| a || b);
            if let Some(detector) = detector {
                crate::mask_models::verify_installed(detector)
                    .await
                    .map_err(|_| SplatError::Process("MASK_MODELS_UNAVAILABLE".into()))?;
            }
        }
    }
    let mut settings = crate::project::catalog::load_settings().await?;
    let gpu_inventory = crate::engines::gpu_selection::inventory(engines, true).await?;
    settings.hardware =
        crate::project::catalog::hardware_settings_for_inventory(&gpu_inventory).await?;
    let requested_gpu = gpu
        .as_deref()
        .map(|device_id| {
            gpu_inventory
                .devices
                .iter()
                .find(|device| device.local_device_id == device_id)
                .map(|device| device.selection())
                .ok_or_else(|| SplatError::Process("GPU_SELECTION_UNAVAILABLE".into()))
        })
        .transpose()?;
    let saved_gpu = settings
        .hardware
        .default_gpu
        .as_ref()
        .and_then(|selection| {
            gpu_inventory
                .devices
                .iter()
                .find(|device| {
                    device.local_device_id == selection.local_device_id
                        && device.device_kind == selection.device_kind
                })
                .map(|device| device.selection())
        });
    let gpu_selection = requested_gpu
        .or_else(|| {
            (gpu_inventory.devices.len() == 1
                && (!cfg!(windows)
                    || settings.hardware.default_gpu.is_none()
                    || saved_gpu.is_some()))
            .then(|| gpu_inventory.devices[0].selection())
        })
        .or_else(|| {
            (!settings.hardware.ask_on_multiple_gpus)
                .then_some(saved_gpu)
                .flatten()
        });
    if inspect {
        let count = GenerationInputCount::from_analyses(&analyses);
        let warning = match &inputs {
            GenerationInputs::Materials { items }
                if count.needs_small_warning(source_project.is_some())
                    && items.iter().any(|item| !item.confirmed_small_images) =>
            {
                Some(ServiceError::small_image_details(
                    count.images,
                    vggt_candidate(items, &analyses),
                ))
            }
            _ => None,
        };
        let mut summaries = serde_json::to_value(&analyses)?;
        for (analysis, material) in summaries
            .as_array_mut()
            .into_iter()
            .flatten()
            .zip(&analyses)
        {
            if let Some(frames) = material.mask_frames() {
                analysis["maskFrames"] = serde_json::json!(frames);
            }
            if let Some(plan) = analysis
                .get_mut("plan")
                .and_then(serde_json::Value::as_object_mut)
            {
                plan.remove("selectedFrames");
                plan.remove("candidateFrames");
            }
        }
        let colmap = match &inputs {
            GenerationInputs::Colmap { input } => Some(
                crate::reconstruction::direct_input::inspect_with_masks(input)?,
            ),
            _ => None,
        };
        return Ok(Prepared::Inspect(
            serde_json::json!({"inputs":inputs,"materials":summaries,"smallPhotoSetConfirmation":warning,"colmap":colmap,"generationPolicy":policy,"overrides":overrides,"planIsEstimate":true,"gpu":{"devices":gpu_inventory.devices,"recommendedDeviceId":gpu_inventory.recommended_device_id,"selection":gpu_selection}}),
        ));
    }
    let gpu_selection = gpu_selection.ok_or_else(|| {
                let options = gpu_inventory.devices.iter().map(|device| {
                    format!("{} ({}){}", device.local_device_id, device.name, if device.recommended { " [recommended]" } else { "" })
                }).collect::<Vec<_>>().join(", ");
                SplatError::Process(format!(
                    "CONFIRMATION_REQUIRED: multiple GPUs are available; pass --gpu <device-id>. Options: {options}"
                ))
            })?;
    if source_project.is_some() {
        let GenerationInputs::Materials { items } = &inputs else {
            return Err(SplatError::Process(
                "COLMAP direct training cannot append inputs".into(),
            ));
        };
        if items.iter().any(|i| {
            i.projection != crate::video::panorama::VideoProjection::Equirectangular
                && i.camera_relation.is_none()
        }) {
            return Err(SplatError::Process(
                "CONFIRMATION_REQUIRED: --camera-relation is required for every ordinary source"
                    .into(),
            ));
        }
    }
    let options = if let Some(id) = source_project {
        let source = PipelineRunner::new(engines.clone(), |_| {})
            .inspect_reshoot_source_v2(id)
            .await?;
        let condition = model_condition.ok_or_else(|| {
            SplatError::Process("CONFIRMATION_REQUIRED: --model-condition is required".into())
        })?;
        Some(ReshootOptions {
            condition: serde_json::from_value(serde_json::json!(condition))?,
            camera_relation: None,
            allow_fallback: policy.auto_retry_enabled,
            source_identity: source.source_identity,
            input_identity: serde_json::to_string(
                &analyses.iter().map(|a| &a.identity).collect::<Vec<_>>(),
            )?,
            projection: crate::video::panorama::VideoProjection::Perspective,
            image_matching_strategy: Default::default(),
        })
    } else {
        None
    };
    let root = match projects_root {
        Some(root) => root,
        None => settings.projects_root,
    };

    let request = json!({"inputs":inputs,"generationPolicy":policy,"source_project_id":source_project,"reshootOptions":options,"gpuSelection":gpu_selection});
    Ok(Prepared::Run {
        input: inputs.primary_path().to_path_buf(),
        quality,
        root,
        request,
    })
}

async fn manifest_inputs(file: &Path, cwd: &Path) -> Result<GenerationInputs> {
    use crate::pipeline::{
        inputs::InputSource,
        material_masks::{CustomMaskSource, MaskSource, MaterialMasks},
    };
    let mut inputs: GenerationInputs = serde_json::from_slice(&tokio::fs::read(file).await?)?;
    let resolve = |source: &mut InputSource| match source {
        InputSource::Video { path } | InputSource::ImageFolder { path } => absolutize(path, cwd),
        InputSource::Images { paths } => paths.iter_mut().for_each(|p| absolutize(p, cwd)),
    };
    let masks = |material: &mut MaterialMasks| {
        for mask in [&mut material.background, &mut material.foreground]
            .into_iter()
            .flatten()
        {
            match mask {
                MaskSource::External { source, .. }
                | MaskSource::Combined {
                    custom: CustomMaskSource::External { source, .. },
                    ..
                } => resolve(source),
                _ => {}
            }
        }
    };
    match &mut inputs {
        GenerationInputs::Materials { items } => {
            for item in items {
                resolve(&mut item.source);
                if let Some(m) = &mut item.masks {
                    masks(m)
                }
            }
        }
        GenerationInputs::Colmap { input } => {
            absolutize(&mut input.model, cwd);
            absolutize(&mut input.images, cwd);
            if let Some(p) = &mut input.database {
                absolutize(p, cwd)
            }
            if let Some(m) = &mut input.masks {
                masks(m)
            }
        }
    }
    Ok(inputs)
}

pub(super) async fn generate(
    service: &TaskService,
    engines: EnginePaths,
    cli: Cli,
    cwd: &Path,
    telemetry: TelemetryService,
) -> ServiceResult<crate::tasks::StartReceipt> {
    if let Commands::Task(TaskAction::Resume { id, run_id, tweaks }) = cli.command {
        return service
            .clone()
            .with_steps(cli.stop_after, tweaks.resolve()?)?
            .start_selected(id, Some(run_id), None, engines, Some(telemetry))
            .await;
    }
    let Commands::Generate {
        ref tweaks,
        ref review,
        ..
    } = cli.command
    else {
        return Err(invalid("Expected generate"));
    };
    let service = service
        .clone()
        .with_review(review.plan()?)?
        .with_steps(cli.stop_after, tweaks.resolve()?)?;
    let Prepared::Run {
        input,
        quality,
        root,
        request,
    } = Box::pin(prepare(cli.command, &engines, cwd, false)).await?
    else {
        return Err(invalid("Expected executable plan"));
    };
    let task = service
        .create_with_engines(
            None,
            input,
            quality,
            root,
            true,
            "cli",
            None,
            Some(request),
            engines.clone(),
        )
        .await?;
    service.start(task.task_id, engines, Some(telemetry)).await
}

pub(super) async fn inspect(command: Commands, engines: EnginePaths, cwd: &Path) -> Result<Value> {
    match command {
        Commands::MaskModels => crate::pipeline::ai_mask::model_status().await,
        Commands::Health => {
            let (mut statuses, model) = tokio::join!(
                engines.check_all(),
                crate::pipeline::geometry_supervision::check_model_health(&engines.brush)
            );
            if let Some(brush) = statuses
                .iter_mut()
                .find(|e| e.kind == crate::engines::EngineKind::Brush)
            {
                brush.geometry_model = Some(model)
            }
            Ok(serde_json::to_value(statuses)?)
        }
        Commands::Probe { input } => {
            if input.is_dir() {
                return Ok(serde_json::to_value(analyze_image_sequence(&input)?)?);
            }
            let video = probe_video(&engines.ffprobe, &input, None, &ProcessManager::new()).await?;
            Ok(serde_json::to_value(video)?)
        }
        Commands::Plan {
            input,
            quality,
            policy,
        } => {
            let policy = policy.policy()?;
            let plan = if input.is_dir() {
                create_image_plan(&analyze_image_sequence(&input)?, &quality.preset())
            } else {
                let video =
                    probe_video(&engines.ffprobe, &input, None, &ProcessManager::new()).await?;
                policy.frame_plan(&video, quality)
            };
            Ok(serde_json::to_value(plan)?)
        }
        cmd @ Commands::Generate { inspect: true, .. } => {
            let Prepared::Inspect(value) = Box::pin(prepare(cmd, &engines, cwd, false)).await?
            else {
                unreachable!()
            };
            Ok(value)
        }
        _ => Err(SplatError::Process("Expected a query".into())),
    }
}

async fn upstream(
    service: &TaskService,
    cli: &mut Cli,
    project: Option<Uuid>,
) -> ServiceResult<Vec<Uuid>> {
    let kind = cli.work_kind().unwrap_or_default();
    let (input, allowed): (&mut PathBuf, &[&str]) = match &mut cli.command {
        Commands::Sfm(a) => (
            &mut a.input,
            match kind {
                "map" => &["match", "matching"],
                "match" => &["features"],
                _ => &["extract", "process"],
            },
        ),
        Commands::Train(a) => (&mut a.input, &["reconstruction", "map", "sfm", "geometry"]),
        Commands::Geometry(a) => (&mut a.input, &["reconstruction", "map", "sfm"]),
        _ if cli.from_artifact.is_some() => {
            return Err(invalid("--from-artifact requires sfm, geometry or train"))
        }
        _ => return Ok(vec![]),
    };
    let store = &service.operations.artifacts;
    let id = if let Some(id) = cli.from_artifact {
        if !input.as_os_str().is_empty() {
            return Err(invalid("Choose either --input or --from-artifact"));
        }
        id
    } else if matches!(kind, "sfm" | "features") {
        match store.find_output(input).await? {
            Some(id) => id,
            None => return Ok(vec![]),
        }
    } else {
        store.find_output(input).await?.ok_or_else(|| {
            ServiceError::new(
                "MISSING_UPSTREAM",
                "Use --from-artifact with a registered upstream result",
            )
        })?
    };
    let artifact = store.lookup(id).await?;
    if project.is_none() || artifact.project.as_ref().map(|p| p.project_id) != project {
        return Err(projects::mismatch());
    }
    if !allowed.contains(&artifact.stage.as_str()) {
        return Err(ServiceError::new(
            "MISSING_UPSTREAM",
            format!("Expected {}", allowed.join(" or ")),
        ));
    }
    *input = store.resolve(id).await?;
    Ok(vec![id])
}

fn output_available(path: &Path) -> ServiceResult<()> {
    if path.try_exists()? || std::fs::symlink_metadata(path).is_ok() {
        return Err(ServiceError::new("OUTPUT_EXISTS", "选择新的输出目录"));
    }
    let parent = path
        .parent()
        .filter(|p| p.is_dir())
        .ok_or_else(|| invalid("Output parent must exist"))?;
    if !parent.is_absolute() || path.file_name().is_none() {
        return Err(invalid("Invalid destination"));
    }
    Ok(())
}

pub(super) async fn preflight(
    app: &tauri::AppHandle,
    service: &TaskService,
    engines: &EnginePaths,
    mut cli: Cli,
    cwd: &Path,
) -> ServiceResult<Value> {
    let kind = cli
        .work_kind()
        .ok_or_else(|| invalid("--dry-run requires a compute command"))?;
    let project = projects::bind(service, &cli, None).await?;
    let deps = upstream(service, &mut cli, project).await?;
    if let Some((input, output)) = match &cli.command {
        Commands::Sfm(a) => Some((&a.input, &a.output)),
        Commands::Geometry(a) => Some((&a.input, &a.output)),
        Commands::Train(a) => Some((&a.input, &a.output)),
        Commands::Mask { input, output, .. } | Commands::Extract { input, output, .. } => {
            Some((input, output))
        }
        _ => None,
    } {
        output_available(output)?;
        service.operations.artifacts.check_destination(output)?;
        if input.is_dir()
            && output
                .parent()
                .ok_or_else(|| invalid("Invalid output"))?
                .canonicalize()?
                .starts_with(input.canonicalize()?)
        {
            return Err(invalid("Output cannot be inside input"));
        }
    }
    let details = match cli.command {
        Commands::Sfm(a) => steps::preflight_sfm(engines, &a).await?,
        Commands::Geometry(a) => steps::preflight_geometry(engines, &a).await?,
        Commands::Train(a) => steps::preflight_train(engines, &a).await?,
        Commands::Project(ProjectAction::Retrain(args)) => args.preflight(engines).await?,
        Commands::Export(a) => a.preflight(app).await?,
        Commands::Render(a) => a.preflight(app).await?,
        Commands::Extract {
            input,
            output,
            policy,
            quality,
            additional_inputs,
            ..
        } if !additional_inputs.is_empty() => {
            output_available(&output)?;
            let paths: Vec<_> = std::iter::once(input).chain(additional_inputs).collect();
            steps::materials::Batch::inspect(
                &paths,
                engines,
                &ProcessManager::new(),
                quality,
                policy.policy()?,
                &[],
            )
            .await?
            .summary()
        }
        Commands::Extract {
            input,
            output,
            policy,
            quality,
            ..
        } => {
            output_available(&output)?;
            inspect(
                Commands::Plan {
                    input,
                    quality,
                    policy,
                },
                engines.clone(),
                cwd,
            )
            .await?
        }
        Commands::Mask {
            input,
            output,
            recipe,
            target,
            foreground,
            panorama,
            shadows,
            frame,
            gpu,
            ..
        } => {
            output_available(&output)?;
            if let Some(id) = gpu {
                let inventory = crate::engines::gpu_selection::inventory(engines, false).await?;
                if !inventory.devices.iter().any(|d| d.local_device_id == id) {
                    return Err(ServiceError::new(
                        "GPU_SELECTION_UNAVAILABLE",
                        "Selected GPU is unavailable",
                    ));
                }
            }
            let prompt =
                crate::pipeline::ai_mask::Recipe::from_cli(target, recipe.as_deref(), foreground)?
                    .people_options(
                        panorama,
                        shadows,
                        crate::video::insv::is_insv(&input) && foreground && recipe.is_none(),
                    )?;
            let model = prompt.for_frame(frame);
            crate::mask_models::verify_installed(model.needs_detector())
                .await
                .map_err(|e| ServiceError::new("MODEL_NOT_INSTALLED", e))?;
            json!({"input":input.canonicalize()?,"output":output,"frame":frame,"recipe":prompt})
        }
        Commands::Task(TaskAction::Resume { id, run_id, tweaks }) => {
            let task = service.get(id).await?;
            if task.run_id != Some(run_id) {
                return Err(ServiceError::new("STALE_RUN_ID", "任务执行批次已变更"));
            }
            if !task.status.can_continue() {
                return Err(invalid("Run cannot be resumed"));
            }
            crate::tasks::review::check_plain_resume(&task)?;
            let overrides = tweaks.resolve()?;
            let mut changed = false;
            if let Some(root) = task.project_path.as_ref() {
                let bytes =
                    crate::project::manager::read_durable_json_bytes(root.join("state.json"))
                        .await?;
                let state =
                    serde_json::from_slice::<Box<crate::project::PipelineStateFile>>(&bytes)?;
                changed = PipelineRunner::checked_stage_changes(&state, overrides)?.is_some();
                Box::pin(crate::pipeline::stage_control::verify_resume_selection(
                    root,
                    &state,
                    &tokio_util::sync::CancellationToken::new(),
                ))
                .await?;
            }
            json!({"taskId":id,"runId":run_id,"stage":task.substage,"overrides":overrides,
                "changesRecipe":changed,"generationPolicy":task.generation_policy,
                "review":task.review.as_deref().map(|review| &review.plan),
                "stopAfter":cli.stop_after.or(task.stop_after)})
        }
        Commands::Artifact(ArtifactAction::Create {
            task_id,
            run_id,
            mask_artifact,
            view,
            tweaks,
        }) => {
            let (task, root) = candidates::project(service, task_id, Some(run_id)).await?;
            crate::tasks::review::check_plain_resume(&task)?;
            let overrides = candidates::overrides(tweaks)?;
            if let Some(correction) = candidates::correction(
                service,
                None,
                mask_artifact.zip(view.clone()),
                task.project_id,
            )
            .await?
            {
                crate::pipeline::stage_control::verify_correction(&root, &correction).await?;
            }
            json!({"taskId":task_id,"runId":run_id,"overrides":overrides,"maskArtifact":mask_artifact,"view":view})
        }
        generate @ Commands::Generate { .. } => {
            let Commands::Generate {
                ref tweaks,
                ref review,
                ..
            } = generate
            else {
                unreachable!()
            };
            let overrides = tweaks.resolve()?;
            let plan = review.plan()?;
            // Run the same admission path as generate, including actual input
            // choices and device selection. Only task creation is omitted.
            let Prepared::Run {
                input,
                quality,
                root,
                request,
            } = Box::pin(prepare(generate, engines, cwd, true)).await?
            else {
                return Err(invalid("Expected an executable plan"));
            };
            json!({"input":input,"quality":quality,"projectsRoot":root,"inputs":request["inputs"],
                "gpuSelection":request["gpuSelection"],"generationPolicy":request["generationPolicy"],
                "overrides":overrides,"review":plan,"stopAfter":cli.stop_after})
        }
        _ => return Err(invalid("Unsupported command")),
    };
    let (compute, affects) = impacts(kind, &details);
    let deps = if details["retraining"] == true {
        json!(["trainingDataset"])
    } else {
        json!(deps)
    };
    let mut missing = vec![];
    if !details["review"].is_null() && cli.agent_session.is_none() {
        missing.push("agent_session");
    }
    Ok(
        json!({"preflight":true,"projectId":project,"reuse":deps,"compute":compute,"affects":affects,"missing":missing,"details":details}),
    )
}

fn impacts(kind: &str, details: &Value) -> (Vec<String>, Vec<String>) {
    if let Some(engine @ ("flashsfm" | "vggt-mu" | "instantgs")) = details["engine"].as_str() {
        let compute = match engine {
            "vggt-mu" => vec!["features", "match", engine],
            "instantgs" if details["undistort"] == true => vec!["undistort", engine],
            _ => vec![engine],
        };
        let mut affects = vec![kind.to_owned()];
        if let Some(extra) = details["affected"].as_array() {
            affects.extend(extra.iter().filter_map(Value::as_str).map(str::to_owned));
        }
        return (compute.into_iter().map(str::to_owned).collect(), affects);
    }
    let steps = super::discovery::GENERATION_STEPS;
    let start = match kind {
        "generate" => 0,
        "resume" => {
            let Some(index) = steps.iter().position(|s| details["stage"] == *s) else {
                return (vec![kind.to_owned()], vec![kind.to_owned()]);
            };
            if details["stage"] == "training" && details["changesRecipe"] == true {
                index
            } else {
                index + 1
            }
        }
        _ => return (vec![kind.to_owned()], vec![kind.to_owned()]),
    };
    let stop = details["stopAfter"].as_str();
    let review = !details["review"].is_null();
    let geometry =
        details.pointer("/generationPolicy/geometryAssistanceEnabled") == Some(&Value::Bool(true));
    let items = details.pointer("/inputs/items").and_then(Value::as_array);
    let masked = items.is_some_and(|items| items.iter().any(|item| !item["masks"].is_null()));
    let ai = items.is_some_and(|items| {
        items.iter().any(|item| {
            ["background", "foreground"].iter().any(|role| {
                matches!(
                    item["masks"][*role]["kind"].as_str(),
                    Some("ai" | "combined")
                )
            })
        })
    });
    let imported = details.pointer("/inputs/mode").and_then(Value::as_str) == Some("colmap");
    let affects: Vec<_> = steps[start..]
        .iter()
        .filter(|&&s| {
            (s != "geometry" || geometry)
                && (s != "masks" || masked || stop == Some("masks"))
                && (!imported || !matches!(s, "features" | "matching"))
        })
        .map(|s| s.to_string())
        .collect();
    // Plan through the first mandatory stop. An abnormal reconstruction
    // can introduce an earlier review, which is unknown before mapping.
    let mut compute = Vec::new();
    for step in &affects {
        if review && step == "publication" {
            break;
        }
        compute.push(step.clone());
        if stop == Some(step.as_str()) || (review && ai && step == "masks") {
            break;
        }
    }
    (compute, affects)
}

async fn engine_fingerprint(
    engines: &EnginePaths,
    kind: &str,
    command: &Commands,
) -> ServiceResult<Value> {
    let component = match command {
        Commands::Sfm(args) => args.engine.as_deref().filter(|id| *id != "colmap"),
        Commands::Train(args) => args.engine.as_deref().filter(|id| *id != "brush"),
        _ => None,
    };
    let pinned = component.map(crate::components::fingerprint).transpose()?;
    // Bind the selected executables by content rather than capturing user paths.
    let paths = match kind {
        _ if component == Some("flashsfm") => vec![],
        _ if component.is_some() => vec![&engines.colmap],
        "extract" => vec![&engines.ffmpeg, &engines.ffprobe],
        "training" => vec![&engines.brush],
        "geometry" => vec![&engines.brush, &engines.colmap],
        "mask" => vec![&engines.brush, &engines.ffmpeg, &engines.ffprobe],
        _ => vec![&engines.colmap],
    }
    .into_iter()
    .cloned()
    .collect::<Vec<_>>();
    let manifest = component
        .is_none()
        .then(|| engines.root.join("inference/bundle/resources.json"));
    let hashes = tokio::task::spawn_blocking(move || -> std::io::Result<Vec<String>> {
        use sha2::Digest;
        let mut hashes = Vec::new();
        for path in paths.into_iter().chain(manifest) {
            if path.is_file() {
                let mut hasher = sha2::Sha256::new();
                std::io::copy(&mut std::fs::File::open(path)?, &mut hasher)?;
                hashes.push(format!("{:x}", hasher.finalize()));
            }
        }
        Ok(hashes)
    })
    .await
    .map_err(|e| invalid(e.to_string()))??;
    let mut value = json!({"app":env!("CARGO_PKG_VERSION"),"stage":kind,"sha256":hashes});
    if let Some(pinned) = pinned {
        value["component"] = pinned;
    }
    Ok(value)
}

pub(super) async fn execute(
    app: &tauri::AppHandle,
    service: &TaskService,
    permit: &Permit,
    engines: EnginePaths,
    mut cli: Cli,
    project: Option<Uuid>,
) -> ServiceResult<Value> {
    let kind = cli
        .work_kind()
        .ok_or_else(|| invalid("Not a computation"))?;
    if let Commands::Project(ProjectAction::Retrain(args)) = &cli.command {
        return Box::pin(args.run(app, service, permit)).await;
    }
    let dependencies = upstream(service, &mut cli, project).await?;
    execute_bound(
        app,
        service,
        permit,
        engines,
        BoundStep {
            command: cli.command,
            kind,
            project,
            dependencies,
            original: None,
        },
    )
    .await
}

struct BoundStep<'a> {
    command: Commands,
    kind: &'static str,
    project: Option<Uuid>,
    dependencies: Vec<Uuid>,
    original: Option<&'a crate::pipeline::retrain::Source>,
}

/// Only the native project reader can supply a verified ordinary dataset.
/// CLI input paths still go through upstream() above.
pub(super) async fn train_original(
    app: &tauri::AppHandle,
    service: &TaskService,
    permit: &Permit,
    args: steps::TrainArgs,
    source: &crate::pipeline::retrain::Source,
) -> ServiceResult<Value> {
    execute_bound(
        app,
        service,
        permit,
        crate::commands::paths_for_app(app),
        BoundStep {
            project: args.project.project_id,
            command: Commands::Train(args),
            kind: "training",
            dependencies: Vec::new(),
            original: Some(source),
        },
    )
    .await
}

async fn execute_bound(
    app: &tauri::AppHandle,
    service: &TaskService,
    permit: &Permit,
    engines: EnginePaths,
    mut cli: BoundStep<'_>,
) -> ServiceResult<Value> {
    let BoundStep {
        kind,
        dependencies,
        project,
        original,
        ..
    } = cli;
    let process = permit.process();
    use super::super::artifacts::NewArtifact;
    let (input, output, mut parameters) = match &cli.command {
        Commands::Extract {
            policy,
            input,
            output,
            quality,
            ..
        } => (
            input,
            output,
            json!({"policy":policy.policy()?,"quality":quality}),
        ),
        Commands::Mask {
            input,
            output,
            frame,
            foreground,
            recipe,
            target,
            panorama,
            shadows,
            gpu,
            ..
        } => (
            input,
            output,
            json!({
                "frame":frame,"foreground":foreground,"recipe":recipe,"target":target,"panorama":panorama,"shadows":shadows,"gpu":gpu
            }),
        ),
        Commands::Sfm(args) => (&args.input, &args.output, json!(args)),
        Commands::Geometry(args) => (&args.input, &args.output, json!(args)),
        Commands::Train(args) => (&args.input, &args.output, json!(args)),
        _ => {
            return match cli.command {
                Commands::Export(args) => delivery::export(app, process, args).await,
                Commands::Render(args) => delivery::render(app, process, args).await,
                Commands::Artifact(ArtifactAction::Create {
                    task_id,
                    run_id,
                    mask_artifact,
                    view,
                    tweaks,
                }) => {
                    crate::tasks::review::check_plain_resume(&service.get(task_id).await?)?;
                    candidates::create(
                        service,
                        permit,
                        engines,
                        task_id,
                        run_id,
                        candidates::overrides(tweaks)?,
                        mask_artifact.zip(view),
                    )
                    .await
                }
                _ => Err(invalid("Unsupported computation")),
            }
        }
    };
    let input = if let Some(source) = original {
        parameters["input"] = json!(source.original_dataset);
        parameters["trainingIdentity"] = json!(source.identity);
        &source.original_dataset
    } else {
        input
    };
    if input.as_os_str().is_empty() {
        return Err(invalid("--input or --from-artifact is required"));
    }
    output_available(output)?;
    service.operations.artifacts.check_destination(output)?;
    let destination = output.clone();
    if input.is_dir()
        && output
            .parent()
            .ok_or_else(|| invalid("Invalid output"))?
            .canonicalize()?
            .starts_with(input.canonicalize()?)
    {
        return Err(invalid("Output cannot be inside input"));
    }
    let mut inputs = if !dependencies.is_empty() {
        vec![]
    } else if crate::video::insv::is_insv(input) {
        crate::video::insv::sources(input).map_err(SplatError::from)?
    } else {
        vec![input.clone()]
    };
    if let Commands::Extract {
        additional_inputs,
        frame_removal_fps,
        ..
    } = &cli.command
    {
        inputs.extend_from_slice(additional_inputs);
        if !frame_removal_fps.is_empty() {
            parameters["frameRemovalFps"] = json!(frame_removal_fps);
        }
    }
    if let Commands::Mask {
        recipe: Some(path), ..
    } = &cli.command
    {
        inputs.push(path.clone())
    }
    let store = service
        .operations
        .artifacts
        .clone()
        .with_cancel(permit.token());
    let project_id = project.ok_or_else(projects::mismatch)?;
    let owner = if let Some(id) = dependencies.first() {
        store
            .lookup(*id)
            .await?
            .project
            .filter(|p| p.project_id == project_id)
            .ok_or_else(projects::mismatch)?
    } else {
        super::super::artifacts::ArtifactProject {
            project_id,
            task_id: None,
            run_id: None,
            input_path: inputs.first().ok_or_else(projects::mismatch)?.clone(),
        }
    };
    let engine = engine_fingerprint(&engines, kind, &cli.command).await?;
    let mut pending = store
        .prepare(NewArtifact {
            operation_id: permit.id(),
            project: Some(owner),
            stage: kind.to_owned(),
            inputs,
            dependencies,
            parameters: parameters.clone(),
            engine: engine.clone(),
        })
        .await?;
    if permit.token().is_cancelled() {
        return Err(SplatError::Cancelled.into());
    }
    let mut delivery = super::super::artifacts::Delivery::stage(destination.clone())?;
    let stage = delivery.work();
    match &mut cli.command {
        Commands::Extract { output, .. } | Commands::Mask { output, .. } => *output = stage.clone(),
        Commands::Sfm(args) => args.output = stage.clone(),
        Commands::Train(args) => args.output = stage.clone(),
        Commands::Geometry(args) => args.output = stage.clone(),
        _ => unreachable!(),
    }
    let mut value = match cli.command {
        Commands::Mask {
            input,
            output,
            frame,
            target,
            recipe,
            foreground,
            panorama,
            shadows,
            gpu,
            ..
        } => {
            let request =
                crate::pipeline::ai_mask::Recipe::from_cli(target, recipe.as_deref(), foreground)?
                    .people_options(
                        panorama,
                        shadows,
                        recipe.is_none() && foreground && crate::video::insv::is_insv(&input),
                    )?;
            crate::pipeline::ai_mask::export_view_controlled(
                &engines,
                &input,
                &output,
                frame,
                request,
                foreground,
                gpu.as_deref(),
                process.clone(),
            )
            .await?
        }
        Commands::Extract {
            input,
            output,
            quality,
            policy,
            additional_inputs,
            frame_removal_fps,
            ..
        } if !additional_inputs.is_empty() => {
            let paths: Vec<_> = std::iter::once(input).chain(additional_inputs).collect();
            let batch = steps::materials::Batch::inspect(
                &paths,
                &engines,
                process,
                quality,
                policy.policy()?,
                &frame_removal_fps,
            )
            .await?;
            Box::pin(batch.stage(&engines, process, output)).await?
        }
        Commands::Extract {
            input,
            output,
            quality,
            policy,
            ..
        } => extract(&engines, input, output, quality, policy, process).await?,
        cmd => {
            tokio::fs::create_dir(&stage).await?;
            match cmd {
                Commands::Sfm(a) => steps::sfm(&engines, process, a).await?,
                Commands::Train(a) => {
                    steps::train(
                        &engines,
                        process,
                        a,
                        service.operations.training_observer(permit),
                    )
                    .await?
                }
                Commands::Geometry(a) => steps::geometry(&engines, process, a).await?,
                _ => unreachable!(),
            }
        }
    };
    if let Some(source) = original {
        crate::pipeline::retrain::verify(project_id, source, permit.token()).await?;
        if permit.token().is_cancelled() || permit.handoff().is_cancelled() {
            return Err(permit.admission_cancelled());
        }
        value["retraining"] = json!(true);
        if permit.source() == "cli" {
            value["requiresAdoption"] = json!(true);
        }
        value["input"] = json!(source.original_dataset);
        value["trainingIdentity"] = json!(source.identity);
        value["registeredImages"] = json!(source.registered);
    }
    delivery.map_result(&mut value)?;
    pending.record_effective(json!({"requested":parameters,"actual":value.get("actualParameters"),"recipe":value.get("recipe")}),
        json!({"engines":engine,"device":value.get("device"),"models":value.get("models")}));
    value["output"] = json!(destination);
    value["projectId"] = json!(project_id);
    service
        .operations
        .stage_delivery(permit.id(), &value)
        .await?;
    let artifact = store.publish(pending, delivery).await?;
    value["artifactId"] = json!(artifact.id);
    value["revision"] = json!(artifact.revision);
    Ok(value)
}

async fn extract(
    engines: &EnginePaths,
    input: PathBuf,
    output: PathBuf,
    quality: Quality,
    policy: PolicyArgs,
    process: &ProcessManager,
) -> Result<Value> {
    let policy = policy.policy()?;
    let parent = output
        .parent()
        .ok_or_else(|| SplatError::InvalidPath(output.clone()))?;
    let masks = parent.join("masks");
    let colmap = parent.join("colmap_frames");
    if input.is_dir() {
        for dir in [&masks, &colmap] {
            if dir.try_exists()? || dir == &output {
                return Err(SplatError::InvalidPath(dir.clone()));
            }
        }
        let result = crate::presets::spawn_pipeline_blocking(move || {
            prepare_image_sequence(&input, &output, &colmap, &masks)
        })
        .await
        .map_err(|e| SplatError::Process(e.to_string()))??;
        return Ok(json!({"frameCount":result.image_count,"maskCount":result.mask_count}));
    }
    let video = probe_video(&engines.ffprobe, &input, None, process).await?;
    let plan = policy.frame_plan(&video, quality);
    let (w, h) = if video.rotation.rem_euclid(180) == 90 {
        (video.height, video.width)
    } else {
        (video.width, video.height)
    };
    let res = policy.resolution(quality, None, w, h, true);
    let result = extract_selected_frames(
        &engines.ffmpeg,
        &input,
        &output,
        &colmap,
        &masks,
        &plan.selected_frames,
        video.has_alpha,
        Some((res.working_width, res.working_height)),
        None,
        process,
        None,
    )
    .await?;
    Ok(
        json!({"frameCount":result.frame_count,"width":result.width,"height":result.height,
        "samplingFps":plan.sampling_fps,"imageFormat":result.image_format,
        "maskCount":result.mask_count,"sourceIndices":result.source_indices}),
    )
}
