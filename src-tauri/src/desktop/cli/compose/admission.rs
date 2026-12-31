use super::*;
use crate::{
    engines::{brush, colmap, ffprobe, gpu_selection},
    error::SplatError,
    project::{catalog, steps as step_projects},
    video::{self, panorama, VideoInfo},
};

pub(super) fn unsupported() -> ServiceError {
    ServiceError::new(
        "UNSUPPORTED_INPUT",
        "可选引擎只接受单个普通视频或单目录透视照片，不支持全景、INSV、Alpha 或遮罩",
    )
}

impl EngineProject {
    pub(super) async fn prepare(
        &mut self,
        service: &TaskService,
        caller: &Caller,
        permit: &Permit,
        engines: &EnginePaths,
        first: Stage,
        video: bool,
    ) -> Result<paths::Project> {
        let id = self.project_id.unwrap_or_else(Uuid::new_v4);
        let settings = catalog::load_settings().await?;
        let configured = &settings.projects_root;
        let parent = paths::check_root(configured, self.projects_root.as_deref(), &self.input)?;
        let existing = if self.project_id.is_some() {
            Some(paths::registered(id, &self.input, self.expected_artifact_id).await?)
        } else {
            None
        };
        let probe = paths::run_directory(existing.as_ref().unwrap_or(&parent), permit.id());
        let store = service
            .operations
            .artifacts
            .clone()
            .with_cancel(permit.token());
        store.check_destination(&probe)?;
        let raw = if self.from_artifact.is_some() {
            Path::new("")
        } else {
            self.input.as_path()
        };
        if store
            .check_step_paths(raw, &probe, self.project_id)
            .await?
            .is_some()
        {
            // A delivery or private snapshot cannot be reintroduced as new media.
            return Err(projects::mismatch());
        }
        caller.check(service, permit)?;
        let input = match self.from_artifact {
            Some(artifact) => store.resolve(artifact).await?,
            None => self.input.clone(),
        };
        caller.check(service, permit)?;
        self.check_source(engines, permit, video, first).await?;
        caller.check(service, permit)?;
        // A missing upstream engine must not hide a bad downstream recipe.
        // Keep grants, source and artifact checks ahead of parameter diagnostics.
        self.validate_stage_options(first)?;
        if first == Stage::Extract && !engines.ffmpeg.is_file() {
            return Err(SplatError::EngineMissing(engines.ffmpeg.display().to_string()).into());
        }
        self.select_gpu(engines, first).await?;
        caller.check(service, permit)?;
        let mut cli = self.command(first, id, probe, video, self.from_artifact);
        match &mut cli.command {
            Commands::Extract { .. } => {
                // No frames exist yet. Verify the reconstruction runtime,
                // adapter arguments and selected card before creating anything.
                if self.sfm != Sfm::Flash {
                    colmap::require_verified_cli(&engines.colmap)?;
                }
                if self.sfm != Sfm::Colmap {
                    crate::components::preflight_engine(
                        engines,
                        self.engine(Stage::Sfm),
                        self.sfm_args.as_deref(),
                        self.gpu.as_deref(),
                    )
                    .await?;
                }
            }
            Commands::Sfm(args) => {
                args.input = input;
                // This also preflights the selected component and its options.
                steps::preflight_sfm(engines, args).await?;
                if self.sfm == Sfm::Colmap && self.trainer == Trainer::Instantgs {
                    check_training_colors(&args.input, permit).await?;
                }
            }
            Commands::Train(args) => {
                args.input = input;
                steps::preflight_train(engines, args).await?;
            }
            _ => unreachable!(),
        }
        if first != Stage::Train {
            caller.check(service, permit)?;
            match self.trainer {
                Trainer::Brush => brush::require_verified_cli(&engines.brush)?,
                Trainer::Instantgs => {
                    crate::components::preflight_engine(
                        engines,
                        self.engine(Stage::Train),
                        self.trainer_args.as_deref(),
                        self.gpu.as_deref(),
                    )
                    .await?;
                }
            }
        }
        caller.check(service, permit)?;
        let (root, allocation_root) = match existing {
            Some(root) => (root, None),
            None => {
                // The GUI-supplied root is only a precondition. Let the
                // desktop's steps API allocate and register the actual folder.
                if catalog::load_settings().await?.projects_root != *configured {
                    return Err(ServiceError::new(
                        "PROJECT_ROOT_CHANGED",
                        "项目根目录已变更",
                    ));
                }
                caller.check(service, permit)?;
                let metadata = step_projects::create(id, &self.name, &self.input).await?;
                service.control.catalog_changed();
                (metadata.project_path, Some(settings.projects_root))
            }
        };
        Ok(paths::Project::new(id, root, permit.id(), allocation_root))
    }

    async fn select_gpu(&mut self, engines: &EnginePaths, first: Stage) -> Result<()> {
        let inventory = gpu_selection::inventory(engines, true).await?;
        let unavailable = || ServiceError::new("GPU_SELECTION_UNAVAILABLE", "所选显卡不可用");
        let device = match (self.gpu.as_deref(), inventory.devices.as_slice()) {
            (Some(id), devices) => devices
                .iter()
                .find(|d| d.local_device_id == id)
                .ok_or_else(unavailable)?,
            (None, [only]) => only,
            (None, []) => return Err(unavailable()),
            (None, _) => {
                return Err(ServiceError::new(
                    "GPU_SELECTION_REQUIRED",
                    "请选择运行可选引擎的显卡",
                ))
            }
        };
        if first != Stage::Train
            && self.sfm == Sfm::VggtMu
            && (!device.colmap_compatible || device.colmap_gpu_index.is_none())
        {
            return Err(ServiceError::new(
                "GPU_SELECTION_UNAVAILABLE",
                "VGGT-μ 需要可用的 COLMAP GPU 加速",
            ));
        }
        // Never let a default-device change redirect downstream stages.
        self.gpu = Some(device.local_device_id.clone());
        Ok(())
    }

    async fn check_source(
        &self,
        engines: &EnginePaths,
        permit: &Permit,
        video: bool,
        first: Stage,
    ) -> Result<()> {
        if video {
            let (info, metadata) = ffprobe::probe_video_metadata(
                &engines.ffprobe,
                &self.input,
                None,
                permit.process(),
            )
            .await?;
            self.check_video(&info, &metadata, first)?;
        } else if self.frame_sampling_fps.is_some() {
            return Err(invalid("照片项目不接受视频抽帧帧率"));
        } else if self.from_artifact.is_some() {
            // A prepared snapshot may have lost the original alpha or
            // projection metadata. Check the actual source on resume too.
            let path = self.input.clone();
            let scan = crate::presets::spawn_pipeline_blocking(move || {
                video::image_projection::analyze(&path)
            })
            .await
            .map_err(|error| ServiceError::new("TASK_ERROR", error.to_string()))??;
            if scan.info.has_alpha
                || scan.detection.requires_choice
                || scan.detection.unsupported
                || scan.images.iter().any(|image| image.complete_erp)
            {
                return Err(unsupported());
            }
        }
        Ok(())
    }

    pub(super) fn check_video(
        &self,
        info: &VideoInfo,
        metadata: &Value,
        first: Stage,
    ) -> Result<()> {
        let detection = panorama::detect_metadata(
            metadata,
            info,
            self.input
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("mp4")),
        );
        let spherical = metadata["streams"][0]["side_data_list"]
            .as_array()
            .is_some_and(|entries| {
                entries.iter().any(|item| {
                    item["side_data_type"]
                        .as_str()
                        .is_some_and(|tag| tag.contains("Spherical"))
                })
            });
        if info.has_alpha
            || info.pixel_format.is_empty()
            || spherical
            || detection.insv_model.is_some()
            || detection.unsupported
            || detection.confirmed_erp
            || detection.requires_choice
            || info.width == info.height.saturating_mul(2)
        {
            return Err(unsupported());
        }
        if first == Stage::Extract {
            let count = self
                .policy()
                .policy()?
                .frame_plan(info, self.quality)
                .selected_frames
                .len();
            let minimum = if self.sfm == Sfm::Flash { 3 } else { 2 };
            if count < minimum {
                return Err(ServiceError::new(
                    "INSUFFICIENT_IMAGES",
                    format!("该重建引擎至少需要 {minimum} 帧"),
                ));
            }
            if self.sfm == Sfm::VggtMu && count > 32 {
                return Err(ServiceError::new(
                    "UNSUPPORTED_INPUT",
                    "当前 VGGT-μ 配方最多支持 32 帧，请降低抽帧帧率或更换引擎",
                ));
            }
        }
        Ok(())
    }
}

// COLMAP also accepts grayscale. Avoid discovering after reconstruction
// that the selected trainer cannot consume any of the registered photos.
pub(super) async fn check_training_colors(input: &Path, permit: &Permit) -> Result<()> {
    use image::{ColorType, ImageDecoder, ImageReader};
    let input = input.to_owned();
    let cancel = permit.token();
    crate::presets::spawn_pipeline_blocking(move || {
        // Registered extractions may use the images/ layout accepted by
        // Photos::inspect. Check the same files COLMAP will actually read.
        let nested = crate::pipeline::geometry_supervision::owned(&input, Path::new("images"))?;
        let photos = if nested.is_dir() { nested } else { input };
        let files = video::list_images(&photos)?;
        if files.is_empty() {
            return Err(unsupported());
        }
        for path in files {
            if cancel.is_cancelled() {
                return Err(SplatError::Cancelled.into());
            }
            let mut reader = ImageReader::open(path)?.with_guessed_format()?;
            let mut limits = image::Limits::default();
            limits.max_alloc = Some(panorama::MAX_DECODE_BYTES);
            reader.limits(limits);
            let decoder = reader.into_decoder().map_err(|_| unsupported())?;
            if !matches!(decoder.color_type(), ColorType::Rgb8 | ColorType::Rgb16)
                || decoder.total_bytes() > panorama::MAX_DECODE_BYTES
            {
                return Err(ServiceError::new(
                    "UNSUPPORTED_INPUT",
                    "InstantGS 只支持普通 RGB 照片",
                ));
            }
        }
        Ok(())
    })
    .await
    .map_err(|error| ServiceError::new("TASK_ERROR", error.to_string()))?
}
