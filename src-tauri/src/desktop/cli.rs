use super::{delivery, operations::Admission, steps, transport, Authority, Permit};
use crate::pipeline::stage_control::StageOverrides;
use crate::tasks::{Result as ServiceResult, ServiceError, TaskService};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use tauri::Manager;
use uuid::Uuid;

use crate::{
    engines::{ffmpeg::extract_selected_frames, ffprobe::probe_video},
    error::{Result, SplatError},
    pipeline::runner::PipelineRunner,
    presets::Quality,
    process::ProcessManager,
    video::{analyze_image_sequence, create_image_plan, prepare_image_sequence},
};
use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "ooosplat",
    version,
    about = "Control the running OOOSplat desktop app"
)]
struct Cli {
    /// Assert the running desktop is using this engine directory.
    #[arg(long, global = true)]
    engine_dir: Option<PathBuf>,
    /// Request machine-readable output and errors.
    #[arg(long, global = true)]
    json: bool,
    /// Print this command's JSON Schema locally, without providing its inputs.
    #[arg(long, global = true)]
    schema: bool,
    /// Reuse this ID for the same submission to recover its receipt.
    #[arg(long, global = true)]
    request_id: Option<String>,
    /// Return after desktop acceptance; work continues in the app.
    #[arg(long, global = true)]
    no_wait: bool,
    /// Check a work request without starting it or publishing output.
    #[arg(long, global = true)]
    dry_run: bool,
    /// Require the current control revision returned by control status.
    #[arg(long, global = true)]
    control_revision: Option<u64>,
    /// Session ID from control connect in Agent mode.
    #[arg(long, global = true)]
    agent_session: Option<Uuid>,
    /// Pause generation at a verified stage and wait for an explicit resume.
    #[arg(long,global=true,value_parser=["masks","reconstruction","training"])]
    stop_after: Option<String>,
    /// Read the registered output of a previous step instead of a path.
    #[arg(long, global = true)]
    from_artifact: Option<Uuid>,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Default, Clone, clap::Args, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectArgs {
    /// Record this step in an existing desktop project.
    #[arg(long, conflicts_with = "new_project")]
    pub(crate) project_id: Option<Uuid>,
    /// Create a step-by-step project for this operation.
    #[arg(long)]
    pub(crate) new_project: Option<String>,
}

#[derive(Debug, clap::Args)]
struct PolicyArgs {
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    auto_retry: bool,
    /// Experimental depth and normal assistance. Disable for RGB-only training.
    #[arg(long, default_value_t = crate::pipeline::generation_policy::DEFAULT_GEOMETRY_ASSISTANCE_ENABLED, action = clap::ArgAction::Set)]
    geometry_assistance: bool,
    /// Fraction of source frames for the first extraction (0.001..=1).
    #[arg(long, value_parser = discovery::sampling_ratio)]
    frame_sampling_ratio: Option<f64>,
    /// Shared video target FPS. Mutually exclusive with the legacy ratio.
    #[arg(long, conflicts_with = "frame_sampling_ratio", value_parser = discovery::sampling_fps)]
    frame_sampling_fps: Option<f64>,
}
impl PolicyArgs {
    fn policy(&self) -> Result<crate::pipeline::generation_policy::GenerationPolicy> {
        crate::pipeline::generation_policy::GenerationPolicy {
            auto_retry_enabled: self.auto_retry,
            geometry_assistance_enabled: Some(self.geometry_assistance),
            frame_sampling_ratio: self.frame_sampling_ratio,
            frame_sampling_fps: self.frame_sampling_fps,
            ..Default::default()
        }
        .validate()
    }
}

#[derive(Debug, Subcommand)]
// Clap constructs this one command value once; boxing its path flags is not useful.
#[allow(clippy::large_enum_variant)]
enum Commands {
    /// Report supported commands without running any engines.
    Capabilities,
    /// Inspect global control or connect to a user-enabled Agent session.
    #[command(subcommand)]
    Control(ControlAction),
    /// Find, follow, cancel or resume a desktop task or operation.
    #[command(subcommand)]
    Task(TaskAction),
    /// Create a project for step-by-step work, or inspect the desktop catalog.
    #[command(subcommand)]
    Project(ProjectAction),
    /// Inspect review evidence or decide a managed task's next step.
    #[command(subcommand)]
    Review(review::ReviewAction),
    /// Compare, adopt or reject snapshots and reconstruction candidates.
    #[command(subcommand)]
    Artifact(ArtifactAction),
    /// Run all SfM stages, or exactly one of features, match and map.
    Sfm(steps::SfmArgs),
    /// Train from a registered reconstruction or geometry output.
    Train(steps::TrainArgs),
    /// Prepare geometry assistance for a registered reconstruction.
    Geometry(steps::GeometryArgs),
    /// Export a completed project to its exports directory.
    Export(delivery::ExportArgs),
    /// Save a PNG of the project from a specified camera position.
    Render(delivery::RenderArgs),
    /// Validate FFmpeg, FFprobe, COLMAP, Brush and installed MoGe-2 resources.
    Health,
    /// Read video metadata or image-sequence information.
    Probe { input: PathBuf },
    /// List installed and optional local mask models. Never downloads weights.
    MaskModels,
    /// Create a mask for one photo or zero-based source view. Requires installed models.
    Mask {
        #[command(flatten)]
        project: ProjectArgs,
        input: PathBuf,
        /// New output directory; never reused.
        output: PathBuf,
        #[arg(long, default_value_t = 0)]
        frame: u64,
        /// Detect an English target, e.g. shoe. Otherwise select the main subject.
        #[arg(long, conflicts_with = "recipe")]
        target: Option<String>,
        /// JSON recipe with points, box and per-view corrections.
        #[arg(long)]
        recipe: Option<PathBuf>,
        /// Ignore the selected pixels instead of keeping them.
        #[arg(long)]
        foreground: bool,
        /// Include seam and pole views when locating people in a panorama.
        #[arg(long, requires = "foreground", conflicts_with = "recipe")]
        panorama: bool,
        /// Also ignore sufficiently supported shadows touching people's feet.
        #[arg(long, requires = "foreground", conflicts_with = "recipe")]
        shadows: bool,
        /// Use this local GPU if compatible. A standalone mask otherwise uses CPU.
        #[arg(long)]
        gpu: Option<String>,
    },
    /// Show the video frame plan or image-sequence plan.
    Plan {
        #[command(flatten)]
        policy: PolicyArgs,
        input: PathBuf,
        #[arg(long, value_enum, default_value_t = Quality::Balanced)]
        quality: Quality,
    },
    /// Prepare video frames or an image sequence and optional COLMAP masks.
    #[command(visible_alias = "process")]
    Extract {
        #[command(flatten)]
        project: ProjectArgs,
        #[command(flatten)]
        policy: PolicyArgs,
        input: PathBuf,
        output: PathBuf,
        #[arg(long, value_enum, default_value_t = Quality::Balanced)]
        quality: Quality,
    },
    /// Run the end-to-end pipeline after all fixed engine CLIs are verified.
    Generate {
        #[command(flatten)]
        review: review::Options,
        #[command(flatten)]
        tweaks: Tweaks,
        #[command(flatten)]
        policy: PolicyArgs,
        input: Vec<PathBuf>,
        /// Ordered shared input JSON, including per-set projections and confirmed answers.
        #[arg(long,conflicts_with_all=["input","colmap_model"])]
        input_manifest: Option<PathBuf>,
        #[arg(long, requires = "images", conflicts_with = "input")]
        /// Temporarily unavailable: direct COLMAP imports are disabled.
        colmap_model: Option<PathBuf>,
        #[arg(long, requires = "colmap_model")]
        images: Option<PathBuf>,
        #[arg(long, requires = "colmap_model")]
        database: Option<PathBuf>,
        #[arg(long,value_parser=["sequential","exhaustive"])]
        image_order: Option<String>,
        #[arg(long)]
        accept_small_image_warning: bool,
        #[arg(long)]
        source_project: Option<uuid::Uuid>,
        #[arg(long,value_parser=["good","appearance","geometry","unsure"])]
        model_condition: Option<String>,
        #[arg(long,value_parser=["same","different","unsure"])]
        camera_relation: Option<String>,
        /// Print metadata/plans only; no task or generation process is created.
        #[arg(long)]
        inspect: bool,
        /// Override the remembered projects root (useful for diagnostics).
        #[arg(long)]
        projects_root: Option<PathBuf>,
        /// Select a concrete Brush-compatible GPU by the opaque device ID
        /// reported by `generate --inspect`.
        #[arg(long)]
        gpu: Option<String>,
        #[arg(long, value_enum, default_value_t = Quality::Balanced)]
        quality: Quality,
        #[arg(long, value_enum, default_value_t = crate::video::panorama::VideoProjection::Auto)]
        video_projection: crate::video::panorama::VideoProjection,
    },
}

#[derive(Debug, Subcommand)]
enum ProjectAction {
    /// Create an empty project in the desktop projects directory.
    Create {
        #[arg(long)]
        name: String,
    },
    /// List projects known to this desktop.
    List,
    /// Show a project, its runs and individual step results.
    Inspect { id: Uuid },
}

#[derive(Debug, Subcommand)]
enum ControlAction {
    /// Show the global controller and its current revision.
    Status,
    /// Connect only after the user has selected Agent in the desktop app.
    Connect {
        #[arg(long,value_parser=["cli","mcp"],default_value="cli")]
        via: String,
        /// Local integration binding. This selects a preference, never grants authority.
        #[arg(long, value_enum)]
        client: Option<crate::agent_integrations::Client>,
    },
    /// Keep the current Agent connection alive.
    Heartbeat,
    /// Disconnect this Agent session without cancelling accepted work.
    Disconnect,
}

#[derive(Debug, Subcommand)]
enum TaskAction {
    /// List desktop tasks and standalone operations.
    List,
    /// Read one task or operation by ID.
    Status { id: Uuid },
    /// Show progress until a stopping point or a terminal state.
    Watch { id: Uuid },
    /// Wait for completion or a stage boundary; does not start work.
    Wait { id: Uuid },
    /// Cancel a standalone operation, or a task with its current --run-id.
    Cancel {
        id: Uuid,
        #[arg(long)]
        run_id: Option<Uuid>,
    },
    /// Continue an existing task with the specified run as a precondition.
    Resume {
        id: Uuid,
        #[arg(long)]
        run_id: Uuid,
        #[command(flatten)]
        tweaks: Tweaks,
    },
}

#[derive(Debug, Subcommand)]
enum ArtifactAction {
    /// List standalone snapshots or candidates for --task-id.
    List {
        #[arg(long)]
        task_id: Option<Uuid>,
        #[arg(long, conflicts_with = "task_id")]
        project_id: Option<Uuid>,
    },
    /// Inspect a snapshot, or a task candidate and its registered cameras.
    Inspect {
        id: Uuid,
        #[arg(long)]
        task_id: Option<Uuid>,
    },
    /// Derive another reconstruction without adopting it.
    Create {
        #[arg(long)]
        task_id: Uuid,
        #[arg(long)]
        run_id: Uuid,
        /// Use this verified mask from an independent mask command.
        #[arg(long, requires = "view")]
        mask_artifact: Option<Uuid>,
        /// Exact registered image name in the active reconstruction.
        #[arg(long, requires = "mask_artifact")]
        view: Option<String>,
        #[command(flatten)]
        tweaks: Tweaks,
    },
    /// Adopt the selected revision without starting training.
    Adopt(Decision),
    /// Reject an unselected candidate at the specified revision.
    Reject(Decision),
}

#[derive(Debug, clap::Args)]
struct Decision {
    id: Uuid,
    #[arg(long)]
    revision: u64,
    #[arg(long, requires = "run_id")]
    task_id: Option<Uuid>,
    #[arg(long, requires = "task_id")]
    run_id: Option<Uuid>,
}

#[derive(Debug, clap::Args)]
struct Tweaks {
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=discovery::MAX_STEPS))]
    steps: Option<u32>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=discovery::MAX_RESOLUTION))]
    max_resolution: Option<u32>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=discovery::MAX_SPLATS))]
    max_splats: Option<u32>,
    #[arg(long,value_parser=["sequential","exhaustive"])]
    matching: Option<String>,
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=discovery::MAX_FEATURES))]
    max_features: Option<u32>,
}
impl Tweaks {
    fn resolve(&self) -> Result<StageOverrides> {
        let overrides = StageOverrides {
            training_steps: self.steps,
            max_resolution: self.max_resolution,
            max_splats: self.max_splats,
            matching: self
                .matching
                .as_deref()
                .map(|v| serde_json::from_value(json!(v)))
                .transpose()?,
            max_features: self.max_features,
        };
        overrides.validate()?;
        Ok(overrides)
    }
}

pub(super) mod candidates;
pub(crate) mod discovery;
mod projects;
mod review;
mod work;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    args: Vec<String>,
    cwd: PathBuf,
}

pub async fn run_cli() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if let Some(result) = discovery::schema_request(&args) {
        match result {
            Ok(schema) => println!("{schema:#}"),
            Err(error) => {
                eprintln!("{}", json!(error));
                std::process::exit(2);
            }
        }
        return;
    }
    // Keep opt-in diagnostic logging out of both machine-readable streams.
    if !args.iter().any(|arg| arg == "--json") && std::env::var_os("RUST_LOG").is_some() {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_writer(std::io::stderr)
            .with_target(false)
            .try_init();
    }
    let parsed = match parse(&args) {
        Ok(c) => c,
        Err(e) if e.use_stderr() && args.iter().any(|a| a == "--json") => {
            eprintln!(
                "{}",
                json!({"code":"INVALID_ARGUMENT","message":e.to_string()})
            );
            std::process::exit(2);
        }
        Err(e) => e.exit(),
    };
    match client(&parsed, args).await {
        Ok(value) => {
            let show = if parsed.json || parsed.no_wait || parsed.dry_run {
                &value
            } else {
                value
                    .get("result")
                    .filter(|v| !v.is_null())
                    .unwrap_or(&value)
            };
            println!(
                "{}",
                serde_json::to_string_pretty(show).expect("serializable result")
            );
        }
        Err(error) => {
            if parsed.json {
                eprintln!("{}", json!(error))
            } else {
                eprintln!("{error}")
            }
            std::process::exit(1);
        }
    }
}

fn parse(args: &[String]) -> std::result::Result<Cli, clap::Error> {
    Cli::try_parse_from(std::iter::once("ooosplat").chain(args.iter().map(String::as_str)))
}

async fn send(args: Vec<String>, cwd: &Path) -> ServiceResult<Value> {
    transport::call(serde_json::to_value(Request {
        args,
        cwd: cwd.into(),
    })?)
    .await
}

// Full tasks expose the measured stage and the monotonic run estimate
// separately. Older clients/standalone operations only have progress.
fn check_wait_run(previous: &Value, next: &Value) -> ServiceResult<()> {
    // The operation id is already immutable. A task id can gain a new run
    // between polls without the client ever observing the first one's end.
    if previous["operationId"].is_null()
        && previous["runId"].is_string()
        && previous["runId"] != next["runId"]
    {
        return Err(ServiceError::new(
            "STALE_RUN_ID",
            "The task changed runs while waiting. Check task status before continuing.",
        ));
    }
    Ok(())
}

fn progress_line(value: &Value) -> Option<String> {
    let percent = value.get("estimatedProgress").unwrap_or(&value["progress"]);
    let counts = value["current"]
        .as_u64()
        .zip(value["total"].as_u64())
        .filter(|(current, total)| *total != 0 && current <= total);
    let percent = percent.as_f64().map(|p| {
        let display = format!("{p:.1}");
        display.trim_end_matches(".0").to_owned()
    });
    let line = match (percent, counts) {
        (Some(percent), Some((current, total))) => format!("{percent}% ({current}/{total})"),
        (Some(percent), None) => format!("{percent}%"),
        (None, Some((current, total))) => format!("{current}/{total}"),
        (None, None) => return None,
    };
    Some(if value["unit"] == "maskedFramePairs" {
        format!("AI mask: {line}")
    } else {
        line
    })
}

async fn client(cli: &Cli, args: Vec<String>) -> ServiceResult<Value> {
    let cwd = std::env::current_dir()?;
    let mut value = send(args, &cwd).await?;
    let explicit = matches!(
        cli.command,
        Commands::Task(TaskAction::Wait { .. } | TaskAction::Watch { .. })
    );
    let wait = explicit || (!cli.no_wait && cli.work_kind().is_some() && !cli.dry_run);
    if !wait {
        return Ok(value);
    }
    let Some(id) = value["operationId"]
        .as_str()
        .or_else(|| value["taskId"].as_str())
        .map(String::from)
    else {
        return Ok(value);
    };
    let mut last = None;
    while matches!(
        value["status"].as_str(),
        Some("starting" | "preparing" | "running" | "cancelling")
    ) {
        let line = progress_line(&value);
        if line != last {
            if let Some(progress) = &line {
                eprintln!("{progress}");
            }
            last = line;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let mut args = vec!["task".into(), "status".into(), id.clone()];
        if let (Some(rev), Some(session)) = (cli.control_revision, cli.agent_session) {
            args.extend([
                "--control-revision".into(),
                rev.to_string(),
                "--agent-session".into(),
                session.to_string(),
            ]);
        }
        let next = send(args, &cwd).await?;
        check_wait_run(&value, &next)?;
        value = next;
    }
    if matches!(
        value["status"].as_str(),
        Some("interrupted" | "cancelled" | "failed")
    ) {
        return Err(ServiceError::new(
            "TASK_NOT_COMPLETED",
            format!("{}: {}", id, value["status"]),
        ));
    }
    Ok(value)
}

fn invalid(msg: impl Into<String>) -> ServiceError {
    ServiceError::new("INVALID_ARGUMENT", msg)
}

fn absolutize(path: &mut PathBuf, cwd: &Path) {
    if path.is_relative() {
        *path = cwd.join(&*path)
    }
}

impl Cli {
    fn work_kind(&self) -> Option<&'static str> {
        Some(match &self.command {
            Commands::Extract { .. } => "extract",
            Commands::Mask { .. } => "mask",
            Commands::Generate { inspect: false, .. } => "generate",
            Commands::Sfm(s) => s.stage(),
            Commands::Train(_) => "training",
            Commands::Geometry(_) => "geometry",
            Commands::Export(_) => "export",
            Commands::Render(_) => "render",
            Commands::Task(TaskAction::Resume { .. }) => "resume",
            Commands::Artifact(ArtifactAction::Create { .. }) => "candidate",
            _ => return None,
        })
    }

    fn resolve_paths(&mut self, cwd: &Path) {
        let abs = |p: &mut PathBuf| absolutize(p, cwd);
        if let Some(p) = &mut self.engine_dir {
            abs(p)
        }
        match &mut self.command {
            Commands::Mask {
                input,
                output,
                recipe,
                ..
            } => {
                abs(input);
                abs(output);
                if let Some(p) = recipe {
                    abs(p)
                }
            }
            Commands::Extract { input, output, .. } => {
                abs(input);
                abs(output)
            }
            Commands::Probe { input } | Commands::Plan { input, .. } => abs(input),
            Commands::Generate {
                input,
                input_manifest,
                projects_root,
                colmap_model,
                images,
                database,
                ..
            } => {
                input.iter_mut().for_each(abs);
                for p in [
                    input_manifest,
                    projects_root,
                    colmap_model,
                    images,
                    database,
                ]
                .into_iter()
                .flatten()
                {
                    abs(p)
                }
            }
            Commands::Sfm(args) => args.absolutize(cwd),
            Commands::Train(args) => args.absolutize(cwd),
            Commands::Geometry(args) => args.absolutize(cwd),
            Commands::Render(args) => args.absolutize(cwd),
            Commands::Export(args) => args.absolutize(cwd),
            _ => {}
        }
    }
}

pub(super) async fn dispatch(
    app: tauri::AppHandle,
    service: TaskService,
    request: Value,
) -> ServiceResult<Value> {
    let Request { args, cwd } =
        serde_json::from_value(request).map_err(|_| invalid("Invalid command request"))?;
    if !cwd.is_absolute() {
        return Err(invalid("An absolute client working directory is required"));
    }
    let mut cli = parse(&args).map_err(|e| invalid(e.to_string()))?;
    if cli.schema {
        return Err(invalid("--schema is a local CLI query"));
    }
    if cli.dry_run && cli.work_kind().is_none() {
        return Err(invalid("--dry-run requires a compute command"));
    }
    cli.resolve_paths(&cwd);
    let engines = crate::commands::paths_for_app(&app);
    if let Some(ref root) = cli.engine_dir {
        let supplied = crate::engines::EnginePaths::from_root(root);
        if supplied.brush.canonicalize()? != engines.brush.canonicalize()? {
            return Err(invalid("Use the engine directory of the running desktop"));
        }
    }
    let auth = Authority {
        revision: cli.control_revision,
        session: cli.agent_session,
        listener: None,
    };
    if cli.from_artifact.is_some()
        && !matches!(
            cli.command,
            Commands::Sfm(_) | Commands::Train(_) | Commands::Geometry(_)
        )
    {
        return Err(invalid("--from-artifact requires sfm, geometry or train"));
    }
    if cli.stop_after.is_some()
        && !matches!(
            cli.command,
            Commands::Generate { .. } | Commands::Task(TaskAction::Resume { .. })
        )
    {
        return Err(invalid("--stop-after requires generate or task resume"));
    }
    if let Commands::Control(action) = &cli.command {
        return match action {
            ControlAction::Status => Ok(service.control.snapshot(Vec::new())),
            ControlAction::Connect { via, client } => {
                crate::agent_integrations::connect(
                    &service.control,
                    *client,
                    via,
                    auth.revision
                        .ok_or_else(|| invalid("--control-revision is required"))?,
                )
                .await
            }
            ControlAction::Heartbeat => {
                service.control.check("cli", &auth)?;
                Ok(service.control.snapshot(Vec::new()))
            }
            ControlAction::Disconnect => {
                service.control.disconnect("cli", &auth)?;
                Ok(service.control.snapshot(Vec::new()))
            }
        };
    }

    if auth.session.is_some() {
        service.control.check("cli", &auth)?;
    }
    if cli.dry_run {
        return work::preflight(&app, &service, &engines, cli, &cwd).await;
    }
    let Some(kind) = cli.work_kind() else {
        return query(&app, service, cli, engines, &auth, &cwd).await;
    };
    use sha2::{Digest, Sha256};
    let signature = format!(
        "{:?}:{:?}:{:?}",
        cli.command, cli.stop_after, cli.from_artifact
    );
    let fingerprint = format!("{:x}", Sha256::digest(signature.as_bytes()));
    let request_id = cli
        .request_id
        .clone()
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let (permit, reservation) = match service
        .operations
        .admit(&service, &auth, kind, &request_id, fingerprint)
        .await?
    {
        Admission::Existing(value) => return Ok(value),
        Admission::New(permit, reservation) => (permit, reservation),
    };
    let id = permit.id();
    let project = projects::bind(&service, &cli, Some(&permit)).await?;
    let pending = service.operations.running(reservation, project).await?;
    service.control.notify();
    // This future is owned by the desktop, not by a socket reader.
    let generation = matches!(kind, "generate" | "resume");
    let execution = tokio::spawn(async move {
        let task = service.as_actor("cli", auth).with_permit(permit.clone());
        let work_permit = permit.clone();
        let work = tokio::spawn(async move {
            let imports = app.state::<crate::imports::ImportController>();
            let _import_guard = crate::mcp::generation_admission(Some(imports.inner())).await?;
            if work_permit.token().is_cancelled() || work_permit.handoff().is_cancelled() {
                return Err(SplatError::Cancelled.into());
            }
            if generation {
                let result = work::generate(&task, engines, cli, &cwd).await?;
                let task_record = task.get(result.task_id).await?;
                return task.operations.bind_task(id, &task_record).await;
            }
            drop(_import_guard);
            work::execute(&app, &task, &work_permit, engines, cli, project).await
        })
        .await
        .unwrap_or_else(|e| Err(ServiceError::new("EXECUTION_FAILED", e.to_string())));
        if generation && work.is_ok() {
            return work;
        }
        let value = service.operations.finish(id, work).await;
        drop(permit);
        value
    });
    if generation {
        execution
            .await
            .map_err(|e| ServiceError::new("START_FAILED", e.to_string()))?
    } else {
        Ok(pending)
    }
}

async fn query(
    app: &tauri::AppHandle,
    service: TaskService,
    cli: Cli,
    engines: crate::engines::EnginePaths,
    auth: &Authority,
    cwd: &Path,
) -> ServiceResult<Value> {
    match cli.command {
        Commands::Capabilities => Ok(discovery::capabilities(&service, &engines)),
        Commands::Project(action) => projects::query(&service, auth, action).await,
        Commands::Review(action) => review::command(&service, auth, action, engines).await,
        Commands::Task(action) => match action {
            TaskAction::List => Ok(
                json!({"tasks":service.desktop_views().await?,"operations":service.operations.views().await}),
            ),
            TaskAction::Status { id } | TaskAction::Watch { id } | TaskAction::Wait { id } => {
                match service.operations.get(id).await {
                    Err(e) if e.code == "OPERATION_NOT_FOUND" => task_view(service.get(id).await?),
                    Ok(mut receipt) if receipt["endedAt"].is_null() => {
                        if let (Ok(task), Ok(run)) = (
                            serde_json::from_value(receipt["taskId"].clone()),
                            serde_json::from_value(receipt["runId"].clone()),
                        ) {
                            service.update_live_receipt(task, run, &mut receipt);
                        }
                        Ok(receipt)
                    }
                    result => result,
                }
            }
            TaskAction::Cancel { id, run_id } => {
                let revision = service.control.check("cli", auth)?;
                if let Some(run) = run_id {
                    return task_view(
                        service
                            .as_actor(
                                "cli",
                                Authority {
                                    revision: Some(revision),
                                    ..auth.clone()
                                },
                            )
                            .cancel(id, run)
                            .await?,
                    );
                }
                service.control.cancel(id, revision)?;
                service.operations.get(id).await
            }
            TaskAction::Resume { .. } => unreachable!(),
        },
        Commands::Artifact(action) => candidates::command(app, &service, auth, action).await,
        other => Ok(work::inspect(other, engines, cwd).await?),
    }
}

fn task_view(task: crate::tasks::TaskRecord) -> ServiceResult<Value> {
    let actions = crate::tasks::review::actions(&task);
    Ok(
        json!({"taskId":task.task_id,"runId":task.run_id,"status":task.status,
        "projectId":task.project_id,"stage":task.stage,"substage":task.substage,"progress":task.progress,
        "estimatedProgress":task.estimated_progress,"current":task.current,"total":task.total,"unit":task.unit,
        "error":task.error,"result":task.result,"source":task.source,"revision":task.revision,
        "review":task.review.as_deref().map(|r|r.summary()),"actions":actions}),
    )
}

#[cfg(test)]
mod input_admission_tests {
    use super::*;
    use crate::pipeline::runner::default_engine_paths;

    #[test]
    fn task_wait_never_conflates_two_runs_even_if_the_second_is_done() {
        let current = json!({"taskId":"t","runId":"a","status":"running"});
        let done = json!({"taskId":"t","runId":"a","status":"completed"});
        check_wait_run(&current, &done).unwrap();
        for other in [
            json!({"taskId":"t","runId":"b","status":"running"}),
            json!({"taskId":"t","runId":"b","status":"completed"}),
            json!({"taskId":"t","status":"completed"}),
        ] {
            assert_eq!(
                check_wait_run(&current, &other).unwrap_err().code,
                "STALE_RUN_ID"
            );
        }
        // An accepted operation may acquire a run only after admission.
        check_wait_run(
            &json!({"operationId":"op"}),
            &json!({"operationId":"op","runId":"a"}),
        )
        .unwrap();
    }

    #[test]
    fn task_watch_uses_run_estimate_and_keeps_counting_during_mask_inference() {
        let mut value = json!({"estimatedProgress":20,"progress":96});
        assert_eq!(progress_line(&value).as_deref(), Some("20%"));
        value["progress"] = Value::Null;
        value["total"] = json!(48);
        for done in [8, 9] {
            value["current"] = json!(done);
            assert_eq!(progress_line(&value), Some(format!("20% ({done}/48)")));
        }
        value["unit"] = json!("maskedFramePairs");
        assert_eq!(
            progress_line(&value).as_deref(),
            Some("AI mask: 20% (9/48)")
        );
        value["unit"] = json!("files");
        value["estimatedProgress"] = Value::Null;
        assert_eq!(progress_line(&value).as_deref(), Some("9/48"));
        assert_eq!(
            progress_line(&json!({"progress":87})).as_deref(),
            Some("87%")
        );
        assert_eq!(progress_line(&json!({"progress":null})), None);
        assert_eq!(
            progress_line(&json!({"estimatedProgress":99.9_f32})).as_deref(),
            Some("99.9%")
        );
    }

    #[test]
    fn desktop_help_and_process_alias_work_without_a_connection() {
        let help = parse(&["--help".into()]).unwrap_err();
        assert_eq!(help.kind(), clap::error::ErrorKind::DisplayHelp);
        let text = help.to_string();
        for flag in [
            "ooosplat",
            "process",
            "--no-wait",
            "--agent-session",
            "--control-revision",
        ] {
            assert!(text.contains(flag), "{flag} omitted from help");
        }
        let args = ["process", "a.mp4", "frames"].map(String::from);
        assert!(matches!(
            parse(&args).unwrap().command,
            Commands::Extract { .. }
        ));
    }

    #[test]
    fn new_generation_and_reshoot_cli_geometry_defaults_to_off() {
        for reshoot in [false, true] {
            for choice in [None, Some(false), Some(true)] {
                let mut args = vec!["splatstudio", "generate", "photos", "--inspect"];
                if reshoot {
                    args.extend(["--source-project", "00000000-0000-4000-8000-000000000001"]);
                }
                if let Some(choice) = choice {
                    args.extend([
                        "--geometry-assistance",
                        if choice { "true" } else { "false" },
                    ]);
                }
                let Commands::Generate { policy, .. } = Cli::try_parse_from(args).unwrap().command
                else {
                    panic!("expected generate arguments")
                };
                let policy = policy.policy().unwrap().for_new_task();
                let enabled = choice.unwrap_or(false);
                assert_eq!(policy.geometry_assistance_enabled, Some(enabled));
                assert_eq!(policy.geometry_view_policy.is_some(), enabled);
            }
        }
    }

    #[tokio::test]
    #[ignore = "Requires the original 90-photo Fast validation project, pinned native engines and GPU; continues only its isolated task"]
    async fn real_original_ordinary_alpha_fast_validation_continue() {
        let root = PathBuf::from(
            std::env::var_os("OOOSPLAT_ORDINARY_FAST_VALIDATION_ROOT")
                .expect("OOOSPLAT_ORDINARY_FAST_VALIDATION_ROOT is required"),
        );
        let expected_base = std::fs::canonicalize(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap()
                .join("experiments"),
        )
        .unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        assert!(root.starts_with(&expected_base));
        assert_eq!(root.file_name().unwrap(), "projects");
        assert!(root
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("ordinary-alpha-fast-full-"));
        let registry = root.join(".cli-task-records");
        let _owner = crate::tasks::cli_guard::claim(&registry).unwrap();
        let service = crate::tasks::TaskService::at(registry)
            .with_run_lock(crate::tasks::TaskService::desktop_execution_lock().unwrap());
        let tasks = service.all().await.unwrap();
        assert_eq!(
            tasks.len(),
            1,
            "The real-input fixture must contain exactly one isolated task"
        );
        let saved = &tasks[0];
        let id = saved.task_id;
        assert_eq!(saved.quality, Quality::Fast);
        assert!(saved.project_id.is_some());
        assert_eq!(saved.ordinary_image_preparation_version, Some(1));
        let engines = default_engine_paths(Some(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/debug/engines"),
        ));
        let receipt = service
            .continue_identified(id, saved.run_id.unwrap(), engines, None)
            .await
            .unwrap();
        let mut sequence = 0;
        loop {
            let task = service.get(id).await.unwrap();
            assert_eq!(task.run_id, receipt.run_id);
            for event in task
                .recent_events
                .iter()
                .filter(|event| event.sequence > sequence)
            {
                eprintln!(
                    "{:>6.2}% {:?}: {}",
                    event.progress, event.stage, event.message
                );
            }
            sequence = task.sequence;
            if !task.status.active() && service.execution_settled(task.run_id) {
                assert_eq!(
                    task.status,
                    crate::tasks::TaskStatus::Completed,
                    "{:?}",
                    task.error
                );
                println!("{}", serde_json::to_string_pretty(&task.result).unwrap());
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }

    #[tokio::test]
    async fn new_colmap_flags_and_manifest_are_rejected_before_engine_or_task_work() {
        #[cfg(feature = "e2e")]
        let native_fixture = {
            let token = uuid::Uuid::new_v4().to_string();
            let owned = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap()
                .join(".cache/e2e/runs")
                .join(format!("cli-unit-{token}"));
            std::fs::create_dir_all(&owned).unwrap();
            std::fs::write(owned.join(".owner"), &token).unwrap();
            std::fs::write(owned.join("scenario.json"), serde_json::to_vec(&serde_json::json!({"name":"cli-admission-unit","inputs":[{"name":"photos","kind":"images","count":3}],"allowedOperations":["colmap:help"]})).unwrap()).unwrap();
            std::env::set_var("OOOSPLAT_E2E_ROOT", &owned);
            std::env::set_var("OOOSPLAT_E2E_TOKEN", token);
            crate::testing::initialize().unwrap();
            owned
        };
        let root = tempfile::tempdir().unwrap();
        let model = root.path().join("missing-model");
        let images = root.path().join("missing-images");
        let manifest = root.path().join("input.json");
        let inputs = crate::pipeline::inputs::GenerationInputs::Colmap {
            input: crate::pipeline::inputs::ColmapInput {
                masks: None,
                model: model.clone(),
                images: images.clone(),
                database: None,
                identity: None,
            },
        };
        std::fs::write(&manifest, serde_json::to_vec(&inputs).unwrap()).unwrap();
        let cases = [
            vec![
                "splatstudio".to_owned(),
                "generate".to_owned(),
                "--colmap-model".to_owned(),
                model.to_string_lossy().into_owned(),
                "--images".to_owned(),
                images.to_string_lossy().into_owned(),
                "--inspect".to_owned(),
            ],
            vec![
                "splatstudio".to_owned(),
                "generate".to_owned(),
                "--input-manifest".to_owned(),
                manifest.to_string_lossy().into_owned(),
                "--inspect".to_owned(),
            ],
        ];
        for args in cases {
            let cli = Cli::try_parse_from(args).unwrap();
            assert!(matches!(
                work::inspect(cli.command, default_engine_paths(None), Path::new(".")).await,
                Err(SplatError::InputAdmission(
                    crate::error::InputAdmissionReason::ColmapDisabled
                ))
            ));
        }
        assert!(!model.exists() && !images.exists());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
        #[cfg(feature = "e2e")]
        assert!(!native_fixture.join("invocations.json").exists());
    }
}
