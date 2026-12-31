//! CLI entry: only the registered, sealed input may be reused. Never accept a
//! caller-supplied dataset path, and never use the GUI publication function.
use super::*;
use crate::{engines::EnginePaths, project::catalog};
use clap::builder::TypedValueParser;
use std::num::NonZeroU32;
use tokio_util::sync::CancellationToken;

#[derive(Debug, clap::Args)]
pub(in crate::desktop::cli) struct Args {
    /// Completed native project UUID. Use project inspect to check its training dataset.
    pub(in crate::desktop::cli) id: Uuid,
    /// Reuse existing cameras with Brush (default) or the optional InstantGS component.
    #[arg(long, value_parser = ["brush", "instantgs"])]
    engine: Option<String>,
    /// InstantGS options as one quoted argument, for example '--iterations 1000'.
    #[arg(long, requires = "engine", allow_hyphen_values = true)]
    engine_args: Option<String>,
    /// Brush preset, balanced by default. Explicit Brush limits override preset values.
    #[arg(long, value_enum)]
    quality: Option<Quality>,
    /// Brush iterations (1–1000000). More steps take longer and may improve detail.
    #[arg(long, value_parser = clap::value_parser!(u32).try_map(steps::checked_steps))]
    steps: Option<NonZeroU32>,
    /// Brush longest training edge, 1–16384 pixels. A lower value can reduce memory use.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=16384))]
    max_resolution: Option<u32>,
    /// Brush Splat ceiling, 1–100000000. Cannot be below the number of sparse points.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=100000000))]
    max_splats: Option<u32>,
    /// Local GPU ID from capabilities. No implicit change of the selected device.
    #[arg(long)]
    gpu: Option<String>,
    // Pinned by the desktop after idempotent admission, never by the client.
    #[arg(skip)]
    current: Option<Uuid>,
}

impl Args {
    pub(in crate::desktop::cli) fn engine(&self) -> &str {
        self.engine.as_deref().unwrap_or("brush")
    }

    fn options(&self) -> steps::TrainArgs {
        steps::TrainArgs {
            project: ProjectArgs {
                project_id: Some(self.id),
                new_project: None,
            },
            engine: self.engine.clone(),
            engine_args: self.engine_args.clone(),
            quality: self.quality,
            steps: self.steps,
            max_splats: self.max_splats,
            max_resolution: self.max_resolution,
            gpu: self.gpu.clone(),
            input: PathBuf::new(),
            output: PathBuf::new(),
        }
    }

    async fn inspect(&self, full: bool, token: CancellationToken) -> Result<retrain::Capability> {
        self.options().validate_options()?;
        let data = retrain::capability(self.id, full, token)
            .await
            .map_err(dataset_error)?;
        if self.engine() == "instantgs" && !data.instantgs {
            return Err(ServiceError::new(
                "UNSUPPORTED_INPUT",
                "InstantGS 仅支持普通 RGB 训练图，请改用 Brush。",
            ));
        }
        if self.max_splats.is_some_and(|n| u64::from(n) < data.points) {
            return Err(invalid("--max-splats 不能低于重建稀疏点数"));
        }
        Ok(data)
    }

    pub(in crate::desktop::cli) async fn admit(&mut self, permit: &Permit) -> Result<()> {
        check(permit)?;
        super::super::projects::check(self.id).await?;
        self.current = self.inspect(false, permit.token()).await?.current;
        check(permit)
    }

    pub(in crate::desktop::cli) async fn preflight(&self, engines: &EnginePaths) -> Result<Value> {
        let data = self.inspect(true, CancellationToken::new()).await?;
        let parameters = if self.engine() == "instantgs" {
            crate::components::preflight_engine(
                engines,
                "instantgs",
                self.engine_args.as_deref(),
                self.gpu.as_deref(),
            )
            .await?
        } else {
            crate::engines::brush::require_verified_cli(&engines.brush)?;
            steps::requested_gpu(engines, self.gpu.as_deref()).await?;
            json!({"quality":self.quality.unwrap_or_default(), "steps":self.steps,
                "maxResolution":self.max_resolution,"maxSplats":self.max_splats})
        };
        Ok(
            json!({"step":"train", "engine":self.engine(), "retraining":true,
            "registeredImages":data.registered,"points3D":data.points,"parameters":parameters,
            "currentArtifactId":data.current,"requiresAdoption":true,"autoPublish":false}),
        )
    }

    pub(in crate::desktop::cli) async fn run(
        &self,
        app: &tauri::AppHandle,
        service: &TaskService,
        permit: &Permit,
    ) -> Result<Value> {
        check(permit)?;
        let source = retrain::source(self.id, permit.token())
            .await
            .map_err(dataset_error)?;
        let (root, metadata) = catalog::load_registered_project(self.id)
            .await
            .map_err(super::super::projects::lookup_error)?;
        if metadata.is_steps_project()
            || source.current != self.current
            || metadata.adopted_artifact_id() != self.current
            || !source.original_dataset.starts_with(&root)
        {
            return Err(ServiceError::new(
                "STALE_REVISION",
                "项目模型已变更，请刷新后重试",
            ));
        }
        if self.engine() == "instantgs" && !source.instantgs {
            return Err(ServiceError::new(
                "UNSUPPORTED_INPUT",
                "此训练集不支持 InstantGS，请改用 Brush。",
            ));
        }
        check(permit)?;
        let args = steps::TrainArgs {
            input: source.dataset.clone(),
            output: root.join(format!("training-{}", permit.id().simple())),
            ..self.options()
        };
        Box::pin(work::train_original(app, service, permit, args, &source)).await
    }
}

fn dataset_error(error: ServiceError) -> ServiceError {
    match error.code.as_str() {
        "UNSUPPORTED_INPUT"
        | "INPUT_CHANGED"
        | "CANCELLED"
        | "PROJECT_NOT_FOUND"
        | "STALE_REVISION"
        | "PATH_NOT_AUTHORIZED"
        | "PROJECT_ACCESS_DENIED" => error,
        _ => ServiceError::new(
            "ARTIFACT_UNAVAILABLE",
            "原项目的训练数据或发布记录不完整，请检查项目目录。",
        ),
    }
}

pub(in crate::desktop::cli) async fn describe(id: Uuid, project: &Value) -> Value {
    let mut description = json!({"canRetrain":false,"trainers":[],"requiresAdoption":true,
        "command":"project retrain","check":"--dry-run"});
    let restriction = match project["taskKind"].as_str() {
        Some("steps") => Some((
            "STEP_PROJECT",
            "train --from-artifact <sfm-or-map-id> --output <new-directory>",
        )),
        Some("import") => Some(("IMPORTED_PROJECT", "project list")),
        Some("reshoot") => Some(("RESHOOT_PROJECT", "project list")),
        _ if project["status"] != "completed" => Some(("PROJECT_NOT_COMPLETED", "task list")),
        _ => None,
    };
    if let Some((reason, next)) = restriction {
        description["reason"] = json!(reason);
        description["nextAction"] = json!(next);
        return description;
    }
    match retrain::capability(id, false, CancellationToken::new()).await {
        Ok(data) => {
            description["canRetrain"] = json!(true);
            description["registeredImages"] = json!(data.registered);
            description["points3D"] = json!(data.points);
            description["trainers"] = json!([{"engine":"brush","options":["quality","steps","max-resolution","max-splats","gpu"]}]);
            if data.instantgs {
                description["trainers"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"engine":"instantgs",
                    "options":["engine-args","gpu"],"requiresComponent":true,"check":"--dry-run"}));
            }
        }
        Err(error) => {
            let error = dataset_error(error);
            description["reason"] = json!(error.code);
            if let Some(restriction) = error.details.as_ref().and_then(|d| d.get("restriction")) {
                description["restriction"] = restriction.clone();
            }
            description["message"] = json!(error.message);
        }
    }
    description
}
