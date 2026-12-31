//! InstantGS consumes a private RGB reconstruction. The component owns argument
//! parsing and GPU selection. No Brush preset or executable is needed here.
use super::{
    blocking, check_cancel, child, colmap, dataset, invalid, publish_training_ply, required_file,
    unsupported, workspace, Dataset, EnginePaths, ProcessManager, Result, ServiceError, TrainArgs,
    DATASET, GEOMETRY, GEOMETRY_FILES,
};
use crate::{components, process::ProcessObserver, reconstruction::colmap_model};
use image::ImageDecoder;
use serde_json::{json, Value};
use std::{fs, path::Path};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

#[cfg(test)]
#[path = "instantgs_tests.rs"]
mod tests;

const ID: &str = "instantgs";

/// Also validate deserialized requests, which do not go through clap.
pub(super) fn requested(args: &TrainArgs) -> Result<bool> {
    match args.engine.as_deref() {
        None | Some("brush") if args.engine_args.is_some() => {
            Err(invalid("--engine-args 需要选择 --engine instantgs"))
        }
        None | Some("brush") => Ok(false),
        Some(ID) if args.quality.is_some() || args.steps.is_some() || args.max_resolution.is_some() || args.max_splats.is_some() => Err(invalid(
            "InstantGS 不支持 --quality、--steps、--max-resolution 或 --max-splats，请使用 --engine-args '--iterations 1000' 设置迭代次数",
        )),
        Some(ID) => Ok(true),
        Some(_) => Err(invalid("不支持的训练引擎")),
    }
}

fn rgb_only() -> ServiceError {
    unsupported("InstantGS 仅支持无 Alpha、无遮罩的普通 RGB 图片")
}

/// A header-only hint for the native project picker. Opaque grayscale images
/// remain eligible for Brush. Alpha is not a supported retraining dependency.
pub(crate) fn retrain_image_is_rgb(path: &Path) -> Result<bool> {
    let mut reader = image::ImageReader::open(path)?.with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(crate::video::panorama::MAX_DECODE_BYTES);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(|_| rgb_only())?;
    if decoder.color_type().has_alpha()
        || decoder.total_bytes() > crate::video::panorama::MAX_DECODE_BYTES
    {
        return Err(rgb_only());
    }
    Ok(matches!(
        decoder.color_type(),
        image::ColorType::Rgb8 | image::ColorType::Rgb16
    ))
}

pub(super) fn images_are_rgb(
    root: &Path,
    data: &Dataset,
    cancel: &CancellationToken,
) -> Result<bool> {
    if data.alpha {
        return Err(rgb_only());
    }
    let images = child(root, "images")?;
    for entry in fs::read_dir(&images)? {
        check_cancel(cancel)?;
        if !entry?.file_type()?.is_file() {
            return Err(unsupported("InstantGS 的 images/ 只接受平铺的普通图片文件"));
        }
    }
    // The shared projection check validates dimensions, orientation and alpha,
    // but an opaque grayscale image also passes it. Read only decoder headers.
    let mut rgb = true;
    for name in data.views.keys() {
        check_cancel(cancel)?;
        rgb &= retrain_image_is_rgb(&required_file(&images, name)?)?;
    }
    Ok(rgb)
}

fn require_rgb(root: &Path, data: &Dataset, cancel: &CancellationToken) -> Result<()> {
    if !images_are_rgb(root, data, cancel)? {
        return Err(rgb_only());
    }
    Ok(())
}

fn inspect_rgb(root: &Path, cancel: &CancellationToken) -> Result<Dataset> {
    check_cancel(cancel)?;
    for name in std::iter::once(GEOMETRY).chain(GEOMETRY_FILES) {
        if child(root, name)?.try_exists()? {
            return Err(unsupported(
                "InstantGS 不支持几何辅助数据，请使用 SfM 或 map 产物",
            ));
        }
    }
    let data = dataset::inspect(root, cancel)?;
    require_rgb(root, &data, cancel)?;
    Ok(data)
}

async fn inspect(
    engines: &EnginePaths,
    args: &TrainArgs,
    preflight: bool,
    cancel: &CancellationToken,
) -> Result<(Dataset, Value)> {
    workspace::check_gpu_id(args.gpu.as_deref())?;
    workspace::check_paths(&args.input, &args.output, preflight)?;
    let (input, token) = (args.input.clone(), cancel.clone());
    let data = blocking(move || inspect_rgb(&input, &token)).await?;
    if !data.pinhole() {
        colmap::require_verified_cli(&engines.colmap)?;
    }
    check_cancel(cancel)?;
    let parameters = components::preflight_engine(
        engines,
        ID,
        args.engine_args.as_deref(),
        args.gpu.as_deref(),
    )
    .await?;
    check_cancel(cancel)?;
    Ok((data, parameters))
}

pub(super) async fn preflight(engines: &EnginePaths, args: &TrainArgs) -> Result<Value> {
    let (data, parameters) = inspect(engines, args, true, &CancellationToken::new()).await?;
    Ok(json!({
        "step": "train", "input": args.input, "output": args.output, "engine": ID,
        "reuse": ["sfm"], "compute": ["train"], "affected": ["render", "export"], "missing": [],
        "registeredImages": data.views.len(), "points3D": data.points, "geometry": false,
        "undistort": !data.pinhole(), "quality": null, "steps": parameters["iterations"],
        "actualParameters": parameters,
    }))
}

struct Prepared {
    source_sha256: String,
    dataset_sha256: String,
    undistort: bool,
}

fn changed() -> ServiceError {
    ServiceError::new(
        "INPUT_CHANGED",
        "InstantGS 训练输入的图片或重建模型发生了变化",
    )
}

fn verify_identity(root: &Path, expected: &str, cancel: &CancellationToken) -> Result<Dataset> {
    let data = inspect_rgb(root, cancel)?;
    if data.identity(root, cancel)? != expected {
        return Err(changed());
    }
    Ok(data)
}

fn verify_copy(root: &Path, expected: &str, cancel: &CancellationToken) -> Result<()> {
    let data = verify_identity(root, expected, cancel)?;
    // The upstream may have unregistered photos. A private copy contains only
    // the files in the identity, so no worker-generated sidecar can ride along.
    let model = child(root, dataset::MODEL)?;
    let files = colmap_model::reusable_model_files(&model)?;
    for (directory, count) in [
        (root.to_owned(), 2),
        (child(root, "images")?, data.views.len()),
        (child(root, "sparse")?, 1),
        (model, files.len()),
    ] {
        let mut entries = fs::read_dir(directory)?;
        for _ in 0..count {
            check_cancel(cancel)?;
            entries.next().transpose()?.ok_or_else(changed)?;
        }
        if entries.next().transpose()?.is_some() {
            return Err(changed());
        }
    }
    Ok(())
}

/// dataset::undistort has already matched the poses, image IDs and sparse
/// points to the staged source. Only its verified copy and log leave scratch.
fn keep_undistorted(
    scratch: TempDir,
    root: &Path,
    data: Dataset,
    source_sha256: &str,
    cancel: &CancellationToken,
) -> Result<String> {
    verify_identity(&child(scratch.path(), "source")?, source_sha256, cancel)?;
    let converted = child(scratch.path(), DATASET)?;
    require_rgb(&converted, &data, cancel)?;
    let identity = data.identity(&converted, cancel)?;
    check_cancel(cancel)?;
    fs::rename(converted, child(root, DATASET)?)?;
    fs::rename(child(scratch.path(), "logs")?, child(root, "logs")?)?;
    scratch.close()?;
    Ok(identity)
}

async fn stage(
    engines: &EnginePaths,
    process: &ProcessManager,
    args: &TrainArgs,
    source: Dataset,
    cancel: &CancellationToken,
) -> Result<Prepared> {
    let undistort = !source.pinhole();
    // COLMAP writes a complete intermediate model and image tree. Keep both it
    // and its source copy out of the delivered training artifact.
    let scratch = undistort
        .then(|| tempfile::tempdir_in(&args.output))
        .transpose()?;
    let work = scratch
        .as_ref()
        .map_or(args.output.as_path(), |dir| dir.path());
    let staging = work.join(if undistort { "source" } else { DATASET });
    let (input, token) = (args.input.clone(), cancel.clone());
    let (source, source_sha256) = blocking(move || {
        let identity = source.identity(&input, &token)?;
        source.stage(&input, &staging, &token)?;
        require_rgb(&staging, &source, &token)?;
        if source.identity(&staging, &token)? != identity {
            return Err(changed());
        }
        Ok((source, identity))
    })
    .await?;
    check_cancel(cancel)?;
    fs::create_dir(work.join("logs"))?;
    let dataset_sha256 = if let Some(scratch) = scratch {
        let data = dataset::undistort(engines, process, scratch.path(), source).await?;
        let (root, expected, token) = (args.output.clone(), source_sha256.clone(), cancel.clone());
        blocking(move || keep_undistorted(scratch, &root, data, &expected, &token)).await?
    } else {
        source_sha256.clone()
    };
    Ok(Prepared {
        source_sha256,
        dataset_sha256,
        undistort,
    })
}

fn finish(
    args: &TrainArgs,
    prepared: Prepared,
    parameters: Value,
    mut receipt: Value,
    output: TempDir,
    cancel: &CancellationToken,
) -> Result<Value> {
    check_cancel(cancel)?;
    let root = &args.output;
    if receipt["engine"] != ID
        || receipt["actualParameters"] != parameters
        || receipt["device"].is_null()
    {
        return Err(ServiceError::new(
            "INVALID_OUTPUT",
            "InstantGS 训练回执与预检不符",
        ));
    }
    let dir = output
        .path()
        .strip_prefix(root)
        .map_err(|_| invalid("无效的 InstantGS 输出路径"))?;
    let dir = child(root, dir)?;
    for entry in fs::read_dir(&dir)? {
        let name = entry?.file_name();
        if name != "result.json" && name != "final.ply" {
            return Err(ServiceError::new(
                "INVALID_OUTPUT",
                "InstantGS 输出包含未声明的文件",
            ));
        }
    }
    required_file(&dir, "result.json")?;
    verify_identity(&args.input, &prepared.source_sha256, cancel)?;
    verify_copy(&child(root, DATASET)?, &prepared.dataset_sha256, cancel)?;
    let (info, degree, sha) = publish_training_ply(root, &dir.join("final.ply"), None, cancel)?;
    output.close()?;
    let final_ply = required_file(root, "final.ply")?;
    if colmap::sfm_identity::file_hash(&final_ply, cancel)? != sha {
        return Err(ServiceError::new(
            "INVALID_OUTPUT",
            "InstantGS 发布的模型 SHA-256 不符",
        ));
    }
    check_cancel(cancel)?;
    receipt["step"] = json!("train");
    receipt["input"] = json!(args.input);
    receipt["output"] = json!(root);
    receipt["finalPly"] = json!(final_ply);
    receipt["splatCount"] = json!(info.splat_count);
    receipt["fileSize"] = json!(info.file_size);
    receipt["sha256"] = json!(sha);
    receipt["shDegree"] = json!(degree);
    receipt["sourceDatasetSha256"] = json!(prepared.source_sha256);
    receipt["datasetSha256"] = json!(prepared.dataset_sha256);
    // The desktop history and adopted model records read this common field.
    let actual = &mut receipt["actualParameters"];
    actual["steps"] = parameters["iterations"].clone();
    actual["undistort"] = json!(prepared.undistort);
    actual["geometry"] = Value::Null;
    actual["postCullApplied"] = json!(false);
    Ok(receipt)
}

pub(super) async fn train(
    engines: &EnginePaths,
    process: &ProcessManager,
    args: TrainArgs,
    observer: ProcessObserver,
    cancel: &CancellationToken,
) -> Result<Value> {
    let (source, parameters) = inspect(engines, &args, false, cancel).await?;
    let registered = source.views.len();
    let prepared = stage(engines, process, &args, source, cancel).await?;
    check_cancel(cancel)?;
    let output = tempfile::Builder::new()
        .prefix(".instantgs-result-")
        .tempdir_in(&args.output)?;
    let mut receipt = components::run_engine(
        engines,
        process,
        ID,
        args.engine_args.as_deref(),
        args.gpu.as_deref(),
        &child(&args.output, DATASET)?,
        output.path(),
        &child(&args.output, "logs/instantgs.log")?,
        Some(observer),
    )
    .await?;
    receipt["registeredImages"] = json!(registered);
    let token = cancel.clone();
    blocking(move || finish(&args, prepared, parameters, receipt, output, &token)).await
}
