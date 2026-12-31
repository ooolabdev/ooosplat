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
        "自定义档只接受相机参数兼容的普通视频和照片，全景、INSV、透明背景或遮罩请使用预设档位",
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
        if self.from_artifact.is_some() {
            store
                .check_step_paths(Path::new(""), &probe, self.project_id)
                .await?;
        } else {
            // The probe lives under the checked project root. Validate every
            // input and the output boundary in one catalogue read.
            store
                .check_raw_sources(
                    &self.input,
                    &self.additional_inputs,
                    &probe,
                    self.project_id,
                )
                .await?;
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
        if first == Stage::Extract && video && !engines.ffmpeg.is_file() {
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
                let metadata = step_projects::create_materials(
                    id,
                    &self.name,
                    &self.input,
                    &self.additional_inputs,
                )
                .await?;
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
        if !self.additional_inputs.is_empty() || (!video && self.from_artifact.is_some()) {
            let paths: Vec<_> = std::iter::once(self.input.clone())
                .chain(self.additional_inputs.iter().cloned())
                .collect();
            let batch = steps::materials::Batch::inspect(
                &paths,
                engines,
                permit.process(),
                self.sampling_quality.unwrap_or(self.quality),
                self.policy().policy()?,
                &self.frame_removal_fps,
            )
            .await?;
            if first == Stage::Extract {
                let count = batch.count;
                let minimum = if self.sfm == Sfm::Flash { 3 } else { 2 };
                if count < minimum {
                    return Err(ServiceError::new(
                        "INSUFFICIENT_IMAGES",
                        format!("该重建引擎至少需要 {minimum} 张画面"),
                    ));
                }
                if self.sfm == Sfm::VggtMu && count > 32 {
                    return Err(ServiceError::new(
                        "UNSUPPORTED_INPUT",
                        format!("当前共 {count} 张画面，VGGT-μ 最多支持 32 张，请改用 COLMAP"),
                    ));
                }
                if self.sfm != Sfm::Colmap && !batch.rgb8 {
                    return Err(ServiceError::new(
                        "UNSUPPORTED_INPUT",
                        "该组件仅支持 8 位 RGB 图像，请改用 COLMAP",
                    ));
                }
                if self.trainer == Trainer::Instantgs && !batch.rgb {
                    return Err(ServiceError::new(
                        "UNSUPPORTED_INPUT",
                        "InstantGS 只支持 RGB 图像，请改用 Brush",
                    ));
                }
                if !video && count < 30 && !self.accept_small_image_warning {
                    return Err(SplatError::SmallImageSet {
                        images: count as u64,
                        vggt_candidate: self.sfm != Sfm::VggtMu && batch.rgb8,
                    }
                    .into());
                }
                if !video && count > 100 && self.sfm == Sfm::Colmap && self.matching.is_none() {
                    return Err(ServiceError::new(
                        "CONFIRMATION_REQUIRED",
                        "超过 100 张照片，请指定匹配方式",
                    ));
                }
            }
        } else if video {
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
        }
        Ok(())
    }

    pub(super) fn check_video(
        &self,
        info: &VideoInfo,
        metadata: &Value,
        first: Stage,
    ) -> Result<()> {
        steps::materials::verify_video(&self.input, info, metadata)?;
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
            let mut reader = ImageReader::open(&path)?.with_guessed_format()?;
            let mut limits = image::Limits::default();
            limits.max_alloc = Some(panorama::MAX_DECODE_BYTES);
            reader.limits(limits);
            let decoder = reader.into_decoder().map_err(|_| unsupported())?;
            if decoder.color_type().has_alpha() {
                steps::materials::plain_photo(&path, &cancel)?;
            }
            if !matches!(
                decoder.color_type(),
                ColorType::Rgb8 | ColorType::Rgb16 | ColorType::Rgba8 | ColorType::Rgba16
            ) || decoder.total_bytes() > panorama::MAX_DECODE_BYTES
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
