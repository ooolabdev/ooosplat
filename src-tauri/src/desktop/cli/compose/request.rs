use super::*;

impl Stage {
    pub(super) fn kind(self) -> &'static str {
        match self {
            Self::Extract => "extract",
            Self::Sfm => "sfm",
            Self::Train => "training",
        }
    }

    pub(super) fn next(self) -> Option<Self> {
        match self {
            Self::Extract => Some(Self::Sfm),
            Self::Sfm => Some(Self::Train),
            Self::Train => None,
        }
    }
}

impl EngineProject {
    pub(super) fn mcp(value: Value) -> Result<Self> {
        // Keep the remote tool's contract independent of desktop-only fields,
        // even when clients send explicit nulls.
        if value.get("sfmQuality").is_some() {
            return Err(invalid("MCP 不接受 sfmQuality"));
        }
        if value.get("colmapTuning").is_some() || value.get("brushTuning").is_some() {
            return Err(invalid("MCP 不接受桌面精调参数"));
        }
        if !value.is_object()
            || [
                "projectsRoot",
                "projectId",
                "fromArtifact",
                "expectedArtifactId",
                "frameRemovalFps",
                "samplingQuality",
            ]
            .iter()
            .any(|key| value.get(*key).is_some())
        {
            return Err(invalid("MCP 只能在已设置的项目根目录中新建分步项目"));
        }
        let request: Self =
            serde_json::from_value(value).map_err(|_| invalid("无效的分步项目请求"))?;
        if request.sfm == Sfm::Colmap && request.trainer == Trainer::Brush {
            return Err(invalid("分步生成需要至少选择一个可选引擎"));
        }
        Ok(request)
    }

    pub(super) fn validate(&self) -> Result<()> {
        if self.sampling_quality.is_some()
            && (self.additional_inputs.is_empty() || self.from_artifact.is_some())
        {
            return Err(invalid("仅新建多素材项目可指定独立抽帧档位"));
        }
        if !self.frame_removal_fps.is_empty()
            && (self.additional_inputs.is_empty()
                || self.frame_removal_fps.len() != self.additional_inputs.len() + 1
                || self.frame_sampling_fps.is_some())
        {
            return Err(invalid("抽帧设置必须与素材逐一对应"));
        }
        crate::project::steps::validate_name(&self.name).map_err(|e| invalid(e.to_string()))?;
        if !self.input.is_absolute()
            || self
                .additional_inputs
                .iter()
                .any(|path| !path.is_absolute())
            || self.additional_inputs.len() >= 4096
            || (!self.additional_inputs.is_empty() && self.from_artifact.is_some())
            || self
                .projects_root
                .as_ref()
                .is_some_and(|p| !p.is_absolute())
        {
            return Err(invalid("素材和项目根目录必须是绝对路径"));
        }
        if self.sfm != Sfm::Colmap && self.sfm_quality.is_some() {
            return Err(invalid("只有 COLMAP 支持 sfmQuality"));
        }
        if let Some(tuning) = self.colmap_tuning {
            if self.sfm != Sfm::Colmap {
                return Err(invalid("只有 COLMAP 支持 colmapTuning"));
            }
            if tuning
                .max_features
                .is_some_and(|n| !(1..=65_536).contains(&n))
            {
                return Err(invalid("COLMAP 特征点上限须在 1 至 65536 之间"));
            }
            if tuning
                .max_image_size
                .is_some_and(|n| !(1..=16_384).contains(&n))
            {
                return Err(invalid("COLMAP 分析分辨率须在 1 至 16384 之间"));
            }
        }
        if let Some(tuning) = self.brush_tuning {
            if self.trainer != Trainer::Brush {
                return Err(invalid("只有 Brush 支持 brushTuning"));
            }
            tuning.validate()?;
        }
        if (self.sfm == Sfm::Colmap && self.sfm_args.is_some())
            || (self.trainer == Trainer::Brush && self.trainer_args.is_some())
        {
            return Err(invalid("默认引擎不接受可选组件参数"));
        }
        match (self.sfm, self.matching) {
            (Sfm::Flash, Some(_)) => return Err(invalid("FlashSfM 不接受 matching")),
            (Sfm::VggtMu, Some(steps::Matching::Sequential)) => {
                return Err(invalid("VGGT-μ 仅支持穷举匹配"));
            }
            _ => {}
        }
        if self
            .gpu
            .as_deref()
            .is_some_and(|id| id.trim().is_empty() || id.chars().any(char::is_control))
        {
            return Err(invalid("请选择设备列表中的显卡"));
        }
        if self.project_id.is_some() != self.from_artifact.is_some()
            || (self.expected_artifact_id.is_some() && self.project_id.is_none())
            || self.project_id.is_some_and(|id| id.is_nil())
            || self.from_artifact.is_some_and(|id| id.is_nil())
        {
            return Err(invalid("续跑须同时指定项目和已登记的上游产物"));
        }
        self.policy()
            .policy()
            .map_err(|_| invalid("抽帧帧率须为至少 0.1 的有效数字"))?;
        Ok(())
    }

    pub(super) fn validate_stage_options(&self, first: Stage) -> Result<()> {
        let check = |stage, field: &str, raw: Option<&str>| {
            let engine = self.engine(stage);
            crate::components::validate_options(engine, raw).map_err(|mut error| {
                error.message = format!("{field} ({engine}) — {}", error.message);
                error.details = Some(json!({"field":field,"engine":engine}));
                error
            })
        };
        // A registered reconstruction is reused as-is for train-only runs.
        if first != Stage::Train && self.sfm != Sfm::Colmap {
            check(Stage::Sfm, "sfmArgs", self.sfm_args.as_deref())?;
        }
        if self.trainer == Trainer::Instantgs {
            check(Stage::Train, "trainerArgs", self.trainer_args.as_deref())?;
        }
        Ok(())
    }

    // The upstream snapshot determines the source set, not the latest project
    // operation. Never accept replacement sources with a continuation request.
    pub(super) async fn restore_sources(&mut self, service: &TaskService) -> Result<()> {
        let Some(mut id) = self.from_artifact else {
            return Ok(());
        };
        for _ in 0..8 {
            let result = service.operations.artifacts.lookup(id).await?;
            let owner = result.project.as_ref().ok_or_else(projects::mismatch)?;
            if Some(owner.project_id) != self.project_id
                || !paths::same_source(&self.input, &owner.input_path)?
            {
                return Err(projects::mismatch());
            }
            if result.stage == "extract" && result.inputs.len() > 1 {
                if !paths::same_source(&self.input, &result.inputs[0].path)? {
                    return Err(projects::mismatch());
                }
                self.additional_inputs = result
                    .inputs
                    .into_iter()
                    .skip(1)
                    .map(|source| source.path)
                    .collect();
                break;
            }
            let [upstream] = result.dependencies.as_slice() else {
                break;
            };
            id = *upstream;
        }
        Ok(())
    }

    pub(super) async fn first_stage(&self, service: &TaskService, video: bool) -> Result<Stage> {
        let Some(id) = self.from_artifact else {
            return Ok(if video || !self.additional_inputs.is_empty() {
                Stage::Extract
            } else {
                Stage::Sfm
            });
        };
        let artifact = service.operations.artifacts.lookup(id).await?;
        let owner = artifact.project.as_ref().ok_or_else(projects::mismatch)?;
        if Some(owner.project_id) != self.project_id
            || !paths::same_source(&self.input, &owner.input_path)?
        {
            return Err(projects::mismatch());
        }
        match artifact.stage.as_str() {
            "extract" => Ok(Stage::Sfm),
            "sfm" | "map" => {
                // Only a registered recipe can identify the reconstruction.
                // The built-in command omits the selector, while an explicit
                // CLI selection records "colmap".
                if self.trainer == Trainer::Brush {
                    let engine = artifact.parameters["requested"]
                        .as_object()
                        .and_then(|args| match args.get("engine") {
                            None => Some("colmap"),
                            Some(value) => value.as_str(),
                        });
                    if engine != Some(self.engine(Stage::Sfm)) {
                        return Err(invalid("请使用该重建产物实际采用的引擎"));
                    }
                }
                Ok(Stage::Train)
            }
            _ => Err(ServiceError::new(
                "MISSING_UPSTREAM",
                "只能从抽帧、SfM 或建图产物继续",
            )),
        }
    }

    pub(super) fn engine(&self, stage: Stage) -> &'static str {
        match stage {
            Stage::Extract => "ffmpeg",
            Stage::Sfm => match self.sfm {
                Sfm::Colmap => "colmap",
                Sfm::Flash => "flashsfm",
                Sfm::VggtMu => "vggt-mu",
            },
            Stage::Train => match self.trainer {
                Trainer::Brush => "brush",
                Trainer::Instantgs => "instantgs",
            },
        }
    }

    pub(super) fn policy(&self) -> PolicyArgs {
        PolicyArgs {
            auto_retry: false,
            geometry_assistance: false,
            frame_sampling_ratio: None,
            frame_sampling_fps: self.frame_sampling_fps,
        }
    }

    pub(super) fn command(
        &self,
        stage: Stage,
        project_id: Uuid,
        output: PathBuf,
        video: bool,
        from_artifact: Option<Uuid>,
    ) -> Cli {
        let project = ProjectArgs {
            project_id: Some(project_id),
            new_project: None,
        };
        // work::execute resolves the verified snapshot by ID. A path in the
        // same command would bypass the explicit dependency relationship.
        let input = if from_artifact.is_some() {
            PathBuf::new()
        } else {
            self.input.clone()
        };
        let command = match stage {
            Stage::Extract => Commands::Extract {
                project,
                input,
                additional_inputs: self.additional_inputs.clone(),
                frame_removal_fps: self.frame_removal_fps.clone(),
                output,
                quality: self.sampling_quality.unwrap_or(self.quality),
                policy: self.policy(),
            },
            Stage::Sfm => {
                let stock = self.sfm == Sfm::Colmap;
                let matching = self
                    .matching
                    .or(video.then_some(steps::Matching::Sequential));
                Commands::Sfm(steps::SfmArgs {
                    project,
                    input,
                    output,
                    step: None,
                    engine: (!stock).then(|| self.engine(stage).to_owned()),
                    engine_args: self.sfm_args.clone(),
                    max_features: self.colmap_tuning.and_then(|v| v.max_features),
                    max_image_size: self.colmap_tuning.and_then(|v| v.max_image_size),
                    quality: stock.then_some(self.sfm_quality.unwrap_or(self.quality)),
                    matching: if stock { matching } else { None },
                    // The small-set warning concerns original stills only.
                    accept_small_image_warning: video || self.accept_small_image_warning,
                    gpu: self.gpu.clone(),
                })
            }
            Stage::Train => {
                let stock = self.trainer == Trainer::Brush;
                Commands::Train(steps::TrainArgs {
                    project,
                    input,
                    output,
                    engine: (!stock).then(|| self.engine(stage).to_owned()),
                    engine_args: self.trainer_args.clone(),
                    quality: stock.then_some(self.quality),
                    steps: self.brush_tuning.and_then(|v| v.steps),
                    max_splats: None,
                    max_resolution: self.brush_tuning.and_then(|v| v.max_resolution),
                    gpu: self.gpu.clone(),
                })
            }
        };
        Cli {
            command,
            lang: None,
            from_artifact,
            engine_dir: None,
            json: false,
            schema: false,
            request_id: None,
            no_wait: false,
            dry_run: false,
            control_revision: None,
            agent_session: None,
            stop_after: None,
        }
    }
}
