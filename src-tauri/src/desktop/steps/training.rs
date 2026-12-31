use super::{
    dataset::{self, Dataset, DATASET, MODEL},
    workspace::{
        self, blocking, check_cancel, child, copy_new, invalid, missing, required_file,
        unsupported, write_new, Device,
    },
    GeometryArgs, TrainArgs,
};
use crate::{
    engines::{brush, colmap, gpu_selection, health, EnginePaths},
    pipeline::{
        geometry_supervision::{self as supervision, PreparedGeometry},
        splat_budget, standalone_geometry,
    },
    presets::{self, pipeline_optimization_config, Quality, ResolvedBrushTrainingPreset},
    process::ProcessManager,
    project::metadata::BrushTrainingCheckpoint,
    reconstruction::{geometry::GeometryConfig, ply::PlyInfo, splat_transform},
    tasks::{Result, ServiceError},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{fs, io::BufReader, path::Path};
use tokio_util::sync::CancellationToken;

mod instantgs;

pub(crate) use instantgs::retrain_image_is_rgb;

/// The native pipeline supplies a private, sidecar-free snapshot. Use the same
/// camera, projection and image checks as train without probing either engine.
pub(crate) fn inspect_retrain_dataset(
    root: &Path,
    cancel: &CancellationToken,
) -> Result<(usize, bool)> {
    let data = dataset::inspect(root, cancel)?;
    if data.alpha {
        return Err(unsupported("暂不支持对带 Alpha 的原项目数据集再次训练"));
    }
    Ok((
        data.views.len(),
        instantgs::images_are_rgb(root, &data, cancel)?,
    ))
}

impl TrainArgs {
    pub(crate) fn validate_options(&self) -> Result<()> {
        workspace::check_gpu_id(self.gpu.as_deref())?;
        if instantgs::requested(self)? {
            crate::components::validate_options("instantgs", self.engine_args.as_deref())?;
        }
        Ok(())
    }
}

const GEOMETRY: &str = "geometry.json";
const GEOMETRY_FILES: [&str; 5] = [
    DATASET,
    "depths",
    "normals",
    "free-space",
    "depth-calibration.json",
];

/// Nothing in this receipt selects a worker, executable or resource path.
/// Training can consume verified maps even when MoGe is no longer installed.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GeometryReceipt {
    quality: Quality,
    effective: GeometryConfig,
    brush_sha256: String,
    resource_sha256: String,
    prepared: PreparedGeometry,
}

impl GeometryReceipt {
    async fn verify(&self, root: &Path, cancel: &CancellationToken) -> Result<()> {
        let expected = supervision::assistance_config(pipeline_optimization_config().geometry)?;
        let digest = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
        if (self.effective != expected && self.effective != expected.normals_only())
            || !digest(&self.brush_sha256)
            || !digest(&self.resource_sha256)
            || !digest(&self.prepared.base_identity)
            || self.prepared.dataset_relative != Path::new(DATASET)
            || self.prepared.files.keys().any(|p| {
                !p.starts_with(DATASET) || p.as_os_str().as_encoded_bytes().contains(&b':')
            })
        {
            return Err(unsupported("几何配方或文件清单与当前步骤不符"));
        }
        self.prepared
            .verify_async(root, self.effective, cancel, true)
            .await?;
        Ok(())
    }

    fn copy_maps(&self, input: &Path, output: &Path, cancel: &CancellationToken) -> Result<()> {
        // The model and registered images are already staged. Only the
        // independently verified map files belong in this fresh dataset.
        for file in self.prepared.files.keys() {
            let relative = file
                .strip_prefix(DATASET)
                .map_err(|_| unsupported("无效的几何路径"))?;
            if relative.starts_with("images") || relative.starts_with(MODEL) {
                continue;
            }
            if relative != Path::new("depth-calibration.json")
                && !["depths", "normals", "free-space"]
                    .iter()
                    .any(|folder| relative.starts_with(folder))
            {
                return Err(unsupported("几何文件清单含不支持的依赖"));
            }
            let source = required_file(input, file)?;
            let target = child(output, file)?;
            fs::create_dir_all(target.parent().ok_or_else(|| invalid("无效的几何目录"))?)?;
            copy_new(&source, &target, cancel)?;
        }
        Ok(())
    }
}

async fn geometry_input(
    engines: &EnginePaths,
    args: &GeometryArgs,
    preflight: bool,
    cancel: &CancellationToken,
) -> Result<Dataset> {
    workspace::check_gpu_id(args.gpu.as_deref())?;
    workspace::check_paths(&args.input, &args.output, preflight)?;
    let (root, token) = (args.input.clone(), cancel.clone());
    let source = blocking(move || dataset::inspect(&root, &token)).await?;
    let mut outputs = std::collections::BTreeSet::new();
    for name in source.views.keys() {
        let file = ooo_splat_inference::relative_name(name)
            .map_err(|_| unsupported("几何图片名称无效"))?;
        let name = file.with_extension("png");
        #[cfg(windows)]
        let name = name.to_string_lossy().to_lowercase();
        if !outputs.insert(name) {
            return Err(unsupported("多个注册图片会写入同一张几何图"));
        }
    }
    if !source.pinhole() {
        if source.alpha {
            return Err(unsupported("带 Alpha 的图片需要已去畸变的 PINHOLE 模型"));
        }
        colmap::require_verified_cli(&engines.colmap)?;
    }
    brush::require_verified_cli(&engines.brush)?;
    supervision::assistance_config(pipeline_optimization_config().geometry)?;
    let health = supervision::check_model_health(&engines.brush).await;
    check_cancel(cancel)?;
    if health.state != supervision::GeometryModelState::Ready {
        return Err(ServiceError::new("GEOMETRY_UNAVAILABLE", health.detail));
    }
    Ok(source)
}

pub(crate) async fn preflight_geometry(
    engines: &EnginePaths,
    args: &GeometryArgs,
) -> Result<Value> {
    let source = geometry_input(engines, args, true, &CancellationToken::new()).await?;
    Ok(
        json!({ "step": "geometry", "input": args.input, "output": args.output,
        "reuse": ["sfm"], "compute": ["geometry"], "affected": ["train"], "missing": [],
        "registeredImages": source.views.len(), "points3D": source.points,
        "undistort": !source.pinhole(), "normalsOnly": source.alpha || args.normals_only, "quality": args.quality }),
    )
}

pub(crate) async fn geometry(
    engines: &EnginePaths,
    process: &ProcessManager,
    args: GeometryArgs,
) -> Result<Value> {
    let token = process.child_token();
    check_cancel(&token)?;
    let source = geometry_input(engines, &args, false, &token).await?;
    let device = Device::resolve(engines, args.gpu.as_deref()).await?;
    let root = &args.output;
    let dataset = root.join(DATASET);
    let convert = !source.pinhole();
    let normals_only = source.alpha || args.normals_only;
    let staging = if convert {
        root.join("source")
    } else {
        dataset.clone()
    };
    let (input, cancel) = (args.input.clone(), token.clone());
    let (mut source, identity) = blocking(move || {
        source.stage(&input, &staging, &cancel)?;
        let hash = source.identity(&staging, &cancel)?;
        Ok((source, hash))
    })
    .await?;
    fs::create_dir(root.join("logs"))?;
    if convert {
        source = dataset::undistort(engines, process, root, source).await?;
    }
    let memory =
        brush::BrushGpuLaunchPolicy::from_hardware_plan(&device.acceleration, Some(&device.plan))
            .known_training_memory_mb(&device.acceleration);
    let (_, max_resolution) = source.resolution(args.quality, memory)?;
    let mut checkpoint = Box::pin(standalone_geometry::prepare(
        engines,
        process,
        &device.plan,
        root,
        identity,
        max_resolution,
        normals_only,
    ))
    .await?;
    let receipt = GeometryReceipt {
        quality: args.quality,
        effective: checkpoint.effective,
        brush_sha256: checkpoint
            .brush_sha256
            .take()
            .ok_or_else(|| missing("Brush SHA-256"))?,
        resource_sha256: checkpoint
            .resource_sha256
            .take()
            .ok_or_else(|| missing("MoGe-2 SHA-256"))?,
        prepared: checkpoint
            .prepared
            .take()
            .ok_or_else(|| missing("geometry maps"))?,
    };
    check_cancel(&token)?;
    let manifest = root.join(GEOMETRY);
    write_new(&manifest, &serde_json::to_vec(&receipt)?)?;
    Ok(
        json!({ "step": "geometry", "input": args.input, "output": root, "dataset": dataset,
        "manifest": manifest, "registeredImages": source.views.len(), "device": device.receipt(),
        "models": [{ "id": ooo_splat_inference::MOGE2_MODEL_ID, "resourceManifestSha256": receipt.resource_sha256 }],
        "actualParameters": { "quality": args.quality, "maxResolution": max_resolution,
            "undistort": convert, "normalsOnly": normals_only, "geometry": receipt.effective,
            "inference": checkpoint.device, "compute": checkpoint.compute_backend,
            "model": ooo_splat_inference::MOGE2_MODEL_ID, "resourceSha256": receipt.resource_sha256,
            "brushSha256": receipt.brush_sha256 } }),
    )
}

struct TrainingInput {
    data: Dataset,
    geometry: Option<GeometryReceipt>,
    quality: Quality,
}

impl TrainingInput {
    async fn inspect(
        engines: &EnginePaths,
        args: &TrainArgs,
        preflight: bool,
        cancel: &CancellationToken,
    ) -> Result<Self> {
        if let Some(steps) = args.steps {
            super::checked_steps(steps.get()).map_err(invalid)?;
        }
        workspace::check_gpu_id(args.gpu.as_deref())?;
        workspace::check_paths(&args.input, &args.output, preflight)?;
        let (input, token) = (args.input.clone(), cancel.clone());
        let (data, geometry) = blocking(move || {
            let geometry: Option<GeometryReceipt> = if child(&input, GEOMETRY)?.try_exists()? {
                let manifest = required_file(&input, GEOMETRY)?;
                Some(serde_json::from_reader(BufReader::new(fs::File::open(
                    manifest,
                )?))?)
            } else {
                None
            };
            let root = if geometry.is_some() {
                child(&input, DATASET)?
            } else {
                for name in GEOMETRY_FILES {
                    if child(&input, name)?.try_exists()? {
                        return Err(missing(GEOMETRY));
                    }
                }
                input
            };
            if !root.is_dir() {
                return Err(missing("dataset/"));
            }
            Ok((dataset::inspect(&root, &token)?, geometry))
        })
        .await?;
        let quality = args
            .quality
            .or_else(|| geometry.as_ref().map(|g| g.quality))
            .unwrap_or_default();
        if args
            .max_splats
            .is_some_and(|limit| u64::from(limit) < data.points)
        {
            return Err(invalid(
                "--max-splats must not be lower than the number of sparse points",
            ));
        }
        brush::require_verified_cli(&engines.brush)?;
        data.require_brush_camera(&engines.brush)?;
        if let Some(g) = &geometry {
            if !data.pinhole() || (data.alpha && g.effective != g.effective.normals_only()) {
                return Err(unsupported("已准备几何图与相机或 Alpha 约束不符"));
            }
            if g.quality != quality
                || g.prepared.max_resolution != data.resolution(quality, None)?.1
                || args
                    .max_resolution
                    .is_some_and(|n| n.min(data.max_edge) != g.prepared.max_resolution)
            {
                return Err(invalid(
                    "训练分辨率或质量与几何产物不符，请显式生成对应的 geometry 产物",
                ));
            }
            g.verify(&args.input, cancel).await?;
            if supervision::hash(&engines.brush, cancel).await? != g.brush_sha256 {
                return Err(ServiceError::new(
                    "INPUT_CHANGED",
                    "生成几何产物后 Brush 已更改",
                ));
            }
        }
        Ok(Self {
            data,
            geometry,
            quality,
        })
    }

    async fn stage(self, args: &TrainArgs, cancel: &CancellationToken) -> Result<(Self, String)> {
        let (input, output, token) = (args.input.clone(), args.output.clone(), cancel.clone());
        let staged = blocking(move || {
            let source = if self.geometry.is_some() {
                child(&input, DATASET)?
            } else {
                input.clone()
            };
            let target = output.join(DATASET);
            self.data.stage(&source, &target, &token)?;
            if let Some(g) = &self.geometry {
                g.copy_maps(&input, &output, &token)?;
            }
            let identity = self.data.identity(&target, &token)?;
            Ok((self, identity))
        })
        .await?;
        if let Some(g) = &staged.0.geometry {
            g.verify(&args.output, cancel).await?;
        }
        Ok(staged)
    }
}

pub(crate) async fn preflight_train(engines: &EnginePaths, args: &TrainArgs) -> Result<Value> {
    if instantgs::requested(args)? {
        return instantgs::preflight(engines, args).await;
    }
    let source = TrainingInput::inspect(engines, args, true, &CancellationToken::new()).await?;
    let reuse = if source.geometry.is_some() {
        vec!["sfm", "geometry"]
    } else {
        vec!["sfm"]
    };
    Ok(
        json!({ "step": "train", "input": args.input, "output": args.output,
        "reuse": reuse, "compute": ["train"], "affected": ["render", "export"], "missing": [],
        "registeredImages": source.data.views.len(), "points3D": source.data.points,
        "quality": source.quality, "steps": args.steps, "maxResolution":args.max_resolution,
        "maxSplats":args.max_splats, "geometry": source.geometry.is_some() }),
    )
}

async fn training_recipe(
    input: &TrainingInput,
    args: &TrainArgs,
    memory: Option<u64>,
    storage: brush::BrushStorage,
    cancel: &CancellationToken,
) -> Result<(ResolvedBrushTrainingPreset, BrushTrainingCheckpoint)> {
    let (resolution, planned) = input.data.resolution(input.quality, memory)?;
    // The requested edge is a ceiling, not an upscale. Budget and train
    // against exactly the same raster, including on a second training run.
    let max_resolution = args
        .max_resolution
        .unwrap_or(planned)
        .min(input.data.max_edge);
    let dataset = args.output.join(DATASET);
    let budget_input = splat_budget::BudgetInput {
        project: args.output.clone(),
        authority: dataset.join(MODEL),
        dataset,
        has_erp: false,
        quality: input.quality,
        max_resolution,
        proven_opaque: !input.data.alpha,
        external_input: false,
        memory_mib: memory,
    };
    let token = cancel.clone();
    let budget =
        blocking(move || Ok(splat_budget::calculate_current(&budget_input, &token)?)).await?;
    let initial = input.data.points;
    if budget.sparse_points != initial || budget.registered_images != input.data.views.len() as u64
    {
        return Err(ServiceError::new(
            "INPUT_CHANGED",
            "已注册图像或稀疏点发生了变化",
        ));
    }
    let mut template = presets::resolve_brush_training_preset_for_plan(
        input.quality,
        memory,
        input.data.max_edge,
        initial,
        &resolution,
    );
    template.preset.max_resolution = max_resolution;
    if let Some(steps) = args.steps {
        template.preset.total_steps = steps.get() as usize;
    }
    let mut checkpoint = BrushTrainingCheckpoint {
        execution_options: Some(Default::default()),
        ..Default::default()
    };
    let recipe = splat_budget::apply_current_budget_with_limit(
        &mut checkpoint,
        budget,
        template,
        memory,
        initial,
        true,
        Some(storage),
        args.max_splats,
    )?;
    Ok((recipe, checkpoint))
}

/// Validate the complete Gaussian payload before moving it into the artifact root.
fn publish_training_ply(
    project: &Path,
    candidate: &Path,
    max_splats: Option<u32>,
    cancel: &CancellationToken,
) -> Result<(PlyInfo, u32, String)> {
    let file = candidate
        .strip_prefix(project)
        .map_err(|_| invalid("无效的训练输出路径"))?;
    let candidate = required_file(project, file)?;
    let (info, degree, sha) = splat_transform::validate_training_ply(&candidate, cancel)?;
    if max_splats.is_some_and(|limit| info.splat_count > u64::from(limit)) {
        return Err(unsupported("训练输出超出已核准的点数预算"));
    }
    let target = child(project, "final.ply")?;
    if target.try_exists()? {
        return Err(ServiceError::new("OUTPUT_NOT_EMPTY", "final.ply 已存在"));
    }
    check_cancel(cancel)?;
    fs::rename(candidate, target)?;
    Ok((info, degree, sha))
}

pub(crate) async fn train(
    engines: &EnginePaths,
    process: &ProcessManager,
    args: TrainArgs,
    observer: crate::process::ProcessObserver,
) -> Result<Value> {
    let token = process.child_token();
    check_cancel(&token)?;
    if instantgs::requested(&args)? {
        return Box::pin(instantgs::train(engines, process, args, observer, &token)).await;
    }
    let source = TrainingInput::inspect(engines, &args, false, &token).await?;
    let device = Device::resolve(engines, args.gpu.as_deref()).await?;
    let mut launch =
        brush::BrushGpuLaunchPolicy::from_hardware_plan(&device.acceleration, Some(&device.plan));
    if let Some(selected) = gpu_selection::selected_device(engines, &device.plan).await {
        launch.allow_missing_pci = selected
            .geometry_adapter
            .as_ref()
            .is_some_and(|a| a.pci_bus_id.is_none())
            && !selected.duplicate_model;
        launch.physical = selected.physical;
    }
    let memory = launch.known_training_memory_mb(&device.acceleration);
    let (source, identity) = source.stage(&args, &token).await?;
    let root = &args.output;
    let logs = root.join("logs");
    fs::create_dir(&logs)?;
    let cli = health::brush_cli(&engines.brush, process, Some(logs.join("brush-help.log"))).await?;
    let storage = if cli.quant16_m8 {
        brush::BrushStorage::Quant16M8
    } else {
        brush::BrushStorage::Fp32
    };
    let geometry = match &source.geometry {
        Some(g) if cli.geometry => Some(g.effective),
        Some(_) => return Err(unsupported("当前 Brush 不支持已准备的几何训练数据")),
        None => standalone_geometry::rgb_cli(engines, process, &logs).await?,
    };
    let (recipe, checkpoint) = training_recipe(&source, &args, memory, storage, &token).await?;
    let dataset = root.join(DATASET);
    let (project, path, cancel) = (root.clone(), dataset.clone(), token.clone());
    blocking(move || {
        Ok(standalone_geometry::verify_sparse_initialization(
            &project, &path, &cancel,
        )?)
    })
    .await?;
    check_cancel(&token)?;
    let brush_output = root.join("brush");
    fs::create_dir(&brush_output)?;
    let candidate = Box::pin(brush::train(
        &engines.brush,
        &dataset,
        &brush_output,
        brush::BrushTrainingOptions {
            storage: checkpoint.launch_storage(),
            oom_retry: false,
            geometry,
            init_sh_degree: None,
            alpha_mode: checkpoint.alpha_mode(false)?,
            expected_mask_signature: None,
            warm: None,
            preset: recipe.preset,
            panorama: false,
            log_path: logs.join("brush.log"),
            gpu_launch_policy: &launch,
        },
        process,
        Some(observer),
    ))
    .await?;
    let (project, cancel) = (root.clone(), token.clone());
    let (info, degree, sha) = blocking(move || {
        publish_training_ply(&project, &candidate, recipe.preset.max_splats, &cancel)
    })
    .await?;
    check_cancel(&token)?;
    let mut result = json!({ "step": "train", "input": args.input, "output": root,
        "finalPly": root.join("final.ply"), "splatCount": info.splat_count, "fileSize": info.file_size,
        "sha256": sha, "shDegree": degree, "device": device.receipt(), "datasetSha256": identity,
        "registeredImages": source.data.views.len(),
        "actualParameters": { "quality": source.quality, "steps": recipe.preset.total_steps,
            "maxResolution": recipe.preset.max_resolution,
            "maxSplats": recipe.preset.max_splats,
            "training": recipe, "storage": storage, "budget": checkpoint.fine_splat_budget,
            "geometry": geometry, "postCullApplied": false } });
    // The actual raster may be smaller than the user's limit. Reopening the
    // editor must not turn the source dimensions into a new explicit ceiling.
    if let Some(limit) = args.max_resolution {
        result["requestedMaxResolution"] = json!(limit);
    }
    Ok(result)
}
