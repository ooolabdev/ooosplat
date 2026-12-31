//! Whole-stage component dispatch. The adapter sees only a private copy of
//! the admitted images and, for VGGT-μ, a copy of the sealed matches.
use super::{
    blocking, check_cancel, child, closed_database, colmap, copy_new, invalid, publish_database,
    required_file, selection, sqlite_recovery, unsupported, Database, Device, EnginePaths,
    Matching, Photos, ProcessManager, Result, ServiceError, SfmArgs, DATABASE, PINHOLE,
};
use crate::{components, reconstruction::direct_input};
use image::ImageDecoder;
use serde_json::{json, Value};
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Component {
    Flash,
    VggtMu,
}

impl Component {
    pub(super) fn requested(args: &SfmArgs) -> Result<Option<Self>> {
        if (args.max_image_size.is_some() || args.max_features.is_some())
            && (!matches!(args.engine.as_deref(), None | Some("colmap"))
                || !matches!(args.step, None | Some(super::SfmStep::Features)))
        {
            return Err(invalid(
                "--max-image-size and --max-features require COLMAP sfm or sfm features",
            ));
        }
        let engine = match args.engine.as_deref() {
            None | Some("colmap") => {
                if args.engine_args.is_some() {
                    return Err(invalid("COLMAP 不接受 --engine-args"));
                }
                return Ok(None);
            }
            Some("flashsfm") => Self::Flash,
            Some("vggt-mu") => Self::VggtMu,
            Some(_) => return Err(invalid("未知的 SfM 引擎")),
        };
        if args.step.is_some() {
            return Err(invalid("FlashSfM 和 VGGT-μ 只支持完整 sfm，不能指定子步骤"));
        }
        if args.quality.is_some() {
            return Err(invalid("FlashSfM 和 VGGT-μ 使用独立配方，不接受 --quality"));
        }
        match (engine, args.matching) {
            (Self::Flash, Some(_)) => return Err(invalid("FlashSfM 不接受 --matching")),
            (Self::VggtMu, Some(Matching::Sequential)) => {
                return Err(invalid("VGGT-μ 只支持 --matching exhaustive"));
            }
            _ => {}
        }
        Ok(Some(engine))
    }

    fn id(self) -> &'static str {
        match self {
            Self::Flash => "flashsfm",
            Self::VggtMu => "vggt-mu",
        }
    }

    async fn parameters(self, engines: &EnginePaths, args: &SfmArgs) -> Result<Value> {
        if self == Self::VggtMu {
            colmap::require_verified_cli(&engines.colmap)?;
        }
        components::preflight_engine(
            engines,
            self.id(),
            args.engine_args.as_deref(),
            args.gpu.as_deref(),
        )
        .await
    }

    pub(super) async fn preflight(
        self,
        engines: &EnginePaths,
        args: &SfmArgs,
        count: usize,
    ) -> Result<Value> {
        let mut actual = self.parameters(engines, args).await?;
        let compute = match self {
            Self::Flash => vec![self.id()],
            Self::VggtMu => {
                actual["colmap"] = feature_recipe();
                vec!["features", "match", self.id()]
            }
        };
        Ok(json!({
            "step": args.stage(), "input": args.input, "output": args.output, "inputImages": count,
            "engine": self.id(), "actualParameters": actual, "reuse": [], "compute": compute,
            "affected": ["geometry", "train"], "missing": []
        }))
    }

    pub(super) async fn run(
        self,
        engines: &EnginePaths,
        process: &ProcessManager,
        args: &SfmArgs,
        photos: Photos,
        input: TempDir,
    ) -> Result<Value> {
        let root = &args.output;
        let token = process.child_token();
        check_cancel(&token)?;
        let logs = root.join("logs");
        fs::create_dir(&logs)?;
        let photos = Arc::new(photos);
        let hashes = {
            let (mut staged, photos, cancel) = (args.clone(), photos.clone(), token.clone());
            staged.input = input.path().to_owned();
            blocking(move || {
                // The source may have changed after inspection but before
                // copy_new opened it. Recheck the actual pixels' headers.
                let copied = Photos::inspect(&staged, Some(self), &cancel)?;
                if (copied.width, copied.height) != (photos.width, photos.height)
                    || copied.names != photos.names
                {
                    return Err(ServiceError::new("INPUT_CHANGED", "SfM 暂存照片与输入不符"));
                }
                image_hashes(&staged.input, &photos, &cancel)
            })
            .await?
        };
        let prepared = if self == Self::VggtMu {
            // Reject an unavailable component or bad engine options before
            // spending time on the separate COLMAP extraction and matching.
            self.parameters(engines, args).await?;
            let device = Device::resolve(engines, args.gpu.as_deref()).await?;
            let gpu = device.acceleration.gpu_index().ok_or_else(|| {
                ServiceError::new(
                    "GPU_SELECTION_UNAVAILABLE",
                    "VGGT-μ 需要可用的 COLMAP GPU 加速",
                )
            })?;
            let db =
                prepare_matches(engines, process, root, input.path(), photos.clone(), gpu).await?;
            Some((db, device, gpu))
        } else {
            None
        };

        check_cancel(&token)?;
        let output = tempfile::Builder::new()
            .prefix(".sfm-result-")
            .tempdir_in(root)?;
        // Keep the component on the same physical board as COLMAP, even
        // if the configured default changes during matching.
        let gpu = prepared
            .as_ref()
            .map(|(_, device, _)| device.plan.selection.local_device_id.as_str())
            .or(args.gpu.as_deref());
        let mut result = components::run_engine(
            engines,
            process,
            self.id(),
            args.engine_args.as_deref(),
            gpu,
            input.path(),
            output.path(),
            &logs.join(format!("{}.log", self.id())),
            None,
        )
        .await?;
        check_cancel(&token)?;
        if result["engine"].as_str() != Some(self.id())
            || !result["actualParameters"].is_object()
            || result["device"].is_null()
        {
            return Err(ServiceError::new(
                "INVALID_OUTPUT",
                "SfM 组件回执中的引擎、实际参数或设备无效",
            ));
        }
        result["step"] = json!(args.stage());
        result["input"] = json!(args.input);
        result["output"] = json!(root);
        result["images"] = json!(root.join("images"));
        result["inputImages"] = json!(photos.names.len());
        let state = prepared.map(|(db, device, gpu)| {
            result["database"] = json!(root.join(DATABASE));
            result["verifiedPairs"] = json!(db.verified_pairs);
            result["actualParameters"]["colmap"] = feature_recipe();
            result["actualParameters"]["colmap"]["gpuIndex"] = json!(gpu);
            if result["device"].is_object() {
                result["device"]["colmap"] = device.receipt();
            } else {
                result["colmapDevice"] = device.receipt();
            }
            db
        });
        let root = root.clone();
        result["reconstruction"] = blocking(move || {
            for dir in [&input, &output] {
                let name = dir.path().file_name().ok_or_else(direct_input::invalid)?;
                child(&root, name)?;
            }
            if hashes != image_hashes(input.path(), &photos, &token)? {
                return Err(ServiceError::new("INPUT_CHANGED", "SfM 组件修改了暂存照片"));
            }
            let target = child(&root, "images")?;
            if target.try_exists()? {
                return Err(ServiceError::new("OUTPUT_EXISTS", "SfM 输出中已有 images/"));
            }
            fs::rename(child(input.path(), "images")?, target)?;
            let published =
                selection::publish(&root, output.path(), &photos, state.as_ref(), &token)?;
            input.close()?;
            output.close()?;
            check_cancel(&token)?;
            Ok(published)
        })
        .await?;
        Ok(result)
    }
}

pub(super) fn require_rgb(files: &[PathBuf], cancel: &CancellationToken) -> Result<()> {
    for path in files {
        check_cancel(cancel)?;
        let decoder = image::ImageReader::open(path)?
            .into_decoder()
            .map_err(|_| unsupported("无法读取 SfM 组件输入图片"))?;
        // Photos::inspect verifies every alpha sample; staging emits RGB.
        if !matches!(
            decoder.color_type(),
            image::ColorType::Rgb8 | image::ColorType::Rgba8
        ) {
            return Err(unsupported("SfM 组件只接受 8 位 RGB 照片"));
        }
    }
    Ok(())
}

fn image_hashes(root: &Path, photos: &Photos, cancel: &CancellationToken) -> Result<Vec<String>> {
    let images = child(root, "images")?;
    let count = fs::read_dir(&images)?.try_fold(0usize, |n, item| item.map(|_| n + 1))?;
    if count != photos.names.len() {
        return Err(ServiceError::new(
            "INPUT_CHANGED",
            "SfM 暂存照片列表发生变化",
        ));
    }
    photos
        .names
        .iter()
        .map(|name| {
            let path = required_file(&images, name)?;
            Ok(colmap::sfm_identity::file_hash(&path, cancel)?)
        })
        .collect()
}

fn feature_recipe() -> Value {
    json!({"cameraModel": "PINHOLE", "singleCamera": true, "matching": Matching::Exhaustive, "useGpu": true})
}

// The pinned 01 recipe uses shared PINHOLE and COLMAP's SIFT defaults.
// extract_group would instead choose SIMPLE_RADIAL and the desktop preset.
pub(super) fn feature_args(database: &Path, images: &Path, gpu: u32) -> Vec<OsString> {
    vec![
        "feature_extractor".into(),
        "--database_path".into(),
        database.into(),
        "--image_path".into(),
        images.into(),
        "--ImageReader.single_camera".into(),
        "1".into(),
        "--ImageReader.camera_model".into(),
        "PINHOLE".into(),
        "--FeatureExtraction.use_gpu".into(),
        "1".into(),
        "--FeatureExtraction.gpu_index".into(),
        gpu.to_string().into(),
    ]
}

async fn prepare_matches(
    engines: &EnginePaths,
    process: &ProcessManager,
    root: &Path,
    input: &Path,
    photos: Arc<Photos>,
    gpu: u32,
) -> Result<Database> {
    let token = process.child_token();
    check_cancel(&token)?;
    let scratch = tempfile::Builder::new()
        .prefix(".sfm-db-")
        .tempdir_in(root)?;
    let database = scratch.path().join(DATABASE);
    colmap::run_colmap(
        &engines.colmap,
        feature_args(&database, &input.join("images"), gpu),
        scratch.path(),
        root.join("logs/features.log"),
        process,
        None,
    )
    .await?;
    {
        let (root, path, photos, cancel) = (
            root.to_owned(),
            database.clone(),
            photos.clone(),
            token.clone(),
        );
        blocking(move || {
            let db = sqlite_recovery::settle_owned(&root, &path, &cancel)?;
            Database::read(db, &photos, false, PINHOLE, &cancel).map(drop)
        })
        .await?;
    }
    check_cancel(&token)?;
    colmap::match_exhaustive(
        &engines.colmap,
        &database,
        root.join("logs/match.log"),
        process,
        None,
        Some(gpu),
    )
    .await?;
    let (root, input) = (root.to_owned(), input.to_owned());
    blocking(move || {
        publish_database(&root, scratch, &token)?;
        let snapshot = closed_database(&root)?;
        let db = direct_input::open_immutable_database(&snapshot)?;
        let state = Database::read(db, &photos, true, PINHOLE, &token)?;
        // pycolmap may open its database read-write. Keep the public snapshot
        // independent and use it later to check the returned feature indices.
        copy_new(&snapshot, &input.join(DATABASE), &token)?;
        Ok(state)
    })
    .await
}
