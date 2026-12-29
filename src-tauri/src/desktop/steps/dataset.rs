//! Validate and materialize only the registered training views. Never hand the
//! engine an upstream directory containing arbitrary sidecars or initializers.
use super::workspace::{
    blocking, check_cancel, child, copy_new, missing, required_file, unsupported,
};
use crate::{
    engines::{brush, colmap, EnginePaths},
    pipeline::generation_policy::{GenerationPolicy, RegisteredTrainingDimensions},
    presets::{PlannerResolutionPlan, Quality},
    process::ProcessManager,
    reconstruction::{colmap_model, direct_input},
    tasks::{Result, ServiceError},
    video::{self, image_projection},
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

pub(super) const MODEL: &str = "sparse/0";
pub(super) const DATASET: &str = "dataset";

pub(super) fn within_decode_limit(width: u32, height: u32) -> bool {
    (u64::from(width) * u64::from(height))
        .checked_mul(4)
        .is_some_and(|n| n > 0 && n <= video::panorama::MAX_DECODE_BYTES)
}

pub(super) fn image_name(path: &Path) -> Result<String> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|name| {
            !name.is_empty()
                && name.trim() == *name
                && !name.starts_with('#')
                && !name.contains(['\\', ':'])
                && !name.chars().any(char::is_control)
        })
        .filter(|_| video::is_image_file(path))
        .ok_or_else(|| unsupported("无效的图片文件名"))?;
    Ok(name.to_owned())
}

pub(super) fn reject_sidecars(root: &Path) -> Result<()> {
    for name in [
        "masks",
        "foreground_masks",
        "inputs-dataset.json",
        "init.ply",
        "panorama-camera.json",
    ] {
        if child(root, name)?.try_exists()? {
            return Err(unsupported(format!("独立步骤不接受带有 {name} 的数据集")));
        }
    }
    Ok(())
}

fn model_files(root: &Path) -> Result<Vec<PathBuf>> {
    for name in ["cameras.bin", "images.bin", "points3D.bin"] {
        required_file(root, name)?;
    }
    for name in [
        "cameras.txt",
        "images.txt",
        "points3D.txt",
        "rigs.txt",
        "frames.txt",
    ] {
        if child(root, name)?.try_exists()? {
            return Err(unsupported("独立步骤只接受单一的二进制稀疏模型"));
        }
    }
    let files = colmap_model::reusable_model_files(root)?;
    for path in &files {
        required_file(root, path.file_name().ok_or_else(direct_input::invalid)?)?;
    }
    Ok(files)
}

pub(super) fn copy_model(source: &Path, target: &Path, cancel: &CancellationToken) -> Result<()> {
    let files = model_files(source)?;
    fs::create_dir_all(target)?;
    for file in files {
        let name = file.file_name().ok_or_else(direct_input::invalid)?;
        copy_new(&file, &target.join(name), cancel)?;
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Dataset {
    pub views: BTreeMap<String, u32>,
    pub points: u64,
    pub alpha: bool,
    pub max_edge: u32,
    cameras: BTreeSet<i32>,
}

impl Dataset {
    pub fn pinhole(&self) -> bool {
        self.cameras.iter().all(|id| matches!(id, 0 | 1))
    }

    pub fn require_brush_camera(&self, executable: &Path) -> Result<()> {
        if !self.pinhole()
            && !self.cameras.iter().all(|id| {
                matches!(id, 0 | 1) || brush::supports_native_colmap(executable, *id as u32)
            })
        {
            return Err(unsupported(
                "当前 Brush 不支持该相机模型，请先提供去畸变的 PINHOLE 数据集",
            ));
        }
        Ok(())
    }

    pub fn resolution(
        &self,
        quality: Quality,
        memory: Option<u64>,
    ) -> Result<(PlannerResolutionPlan, u32)> {
        let policy = GenerationPolicy::default().for_new_task();
        let plan = policy.resolution(quality, memory, self.max_edge, self.max_edge, false);
        let limit = policy.registered_training_max_resolution(
            quality,
            &plan,
            RegisteredTrainingDimensions {
                ordinary_max_edge: Some(self.max_edge),
                erp_max_edge: None,
            },
        )?;
        Ok((plan, limit))
    }

    fn copy_images(&self, from: &Path, to: &Path, cancel: &CancellationToken) -> Result<()> {
        fs::create_dir_all(to)?;
        for name in self.views.keys() {
            copy_new(&required_file(from, name)?, &to.join(name), cancel)?;
        }
        Ok(())
    }

    pub fn stage(&self, from: &Path, to: &Path, cancel: &CancellationToken) -> Result<()> {
        fs::create_dir(to)?;
        copy_model(&child(from, MODEL)?, &to.join(MODEL), cancel)?;
        self.copy_images(&child(from, "images")?, &to.join("images"), cancel)?;
        if inspect(to, cancel)? != *self {
            return Err(ServiceError::new(
                "INPUT_CHANGED",
                "注册图片或相机在复制时发生变化",
            ));
        }
        Ok(())
    }

    /// Stable across a move from the private working directory to the chosen
    /// artifact location. The identity includes real pixels and camera bytes.
    pub fn identity(&self, dataset: &Path, cancel: &CancellationToken) -> Result<String> {
        let mut hash = Sha256::new();
        let files = model_files(&dataset.join(MODEL))?;
        for file in files
            .into_iter()
            .chain(self.views.keys().map(|n| dataset.join("images").join(n)))
        {
            let name = file
                .file_name()
                .ok_or_else(direct_input::invalid)?
                .as_encoded_bytes();
            colmap::sfm_identity::bytes(&mut hash, name);
            hash.update(colmap::sfm_identity::file_hash(&file, cancel)?);
        }
        Ok(format!("{:x}", hash.finalize()))
    }
}

pub(super) fn inspect(root: &Path, cancel: &CancellationToken) -> Result<Dataset> {
    check_cancel(cancel)?;
    reject_sidecars(root)?;
    let model_path = child(root, MODEL)?;
    if !model_path.is_dir() {
        return Err(missing("sparse/0/"));
    }
    model_files(&model_path)?;
    let images = child(root, "images")?;
    if !images.is_dir() {
        return Err(missing("images/"));
    }
    let model = direct_input::read_model(&model_path)?;
    if model.images.len() < 2 {
        return Err(unsupported("重建至少需要两张注册图片"));
    }
    let mut views = BTreeMap::new();
    let mut cameras = BTreeSet::new();
    let mut max_edge = 0;
    let mut alpha = false;
    for image in &model.images {
        check_cancel(cancel)?;
        let name = &image.pose.name;
        if image_name(Path::new(name))? != *name {
            return Err(unsupported("独立步骤只接受平铺的注册图片"));
        }
        let path = required_file(&images, name)?;
        let header = image_projection::inspect(&path)?;
        let camera = model
            .cameras
            .iter()
            .find(|c| c.id == image.pose.camera_id)
            .ok_or_else(direct_input::invalid)?;
        let focal_count = if matches!(camera.model_id, 1 | 4 | 6) {
            2
        } else {
            1
        };
        if !matches!(camera.model_id, 0 | 1 | 2 | 3 | 4 | 6)
            || camera.params.iter().take(focal_count).any(|f| *f <= 0.)
            || (camera.width, camera.height) != (u64::from(header.width), u64::from(header.height))
            || header.orientation != 1
            || header.unsupported
            || header.complete_erp
            || !within_decode_limit(header.width, header.height)
        {
            return Err(unsupported(
                "注册图片与相机不符，或不属于受支持的普通透视重建",
            ));
        }
        alpha |= header.alpha;
        max_edge = max_edge.max(header.width).max(header.height);
        views.insert(name.clone(), image.pose.id);
        cameras.insert(camera.model_id);
    }
    Ok(Dataset {
        views,
        cameras,
        alpha,
        max_edge,
        points: model.points.len() as u64,
    })
}

/// Geometry needs pinhole coordinates. This is a fixed pixel/camera conversion
/// of an already reconstructed private copy, with no feature, match or BA step.
pub(super) async fn undistort(
    engines: &EnginePaths,
    process: &ProcessManager,
    root: &Path,
    original: Dataset,
) -> Result<Dataset> {
    let source = root.join("source");
    let converted = root.join("converted");
    colmap::undistort_training_images(
        &engines.colmap,
        &source.join("images"),
        &source.join(MODEL),
        &converted,
        root.join("logs/undistort.log"),
        process,
        None,
    )
    .await?;
    let cancel = process.child_token();
    let target = root.join(DATASET);
    blocking(move || {
        check_cancel(&cancel)?;
        let direct = child(&converted, "sparse")?;
        let nested = child(&converted, MODEL)?;
        let path = match (
            direct.join("cameras.bin").try_exists()?,
            nested.join("cameras.bin").try_exists()?,
        ) {
            (true, false) => direct,
            (false, true) => nested,
            _ => return Err(unsupported("去畸变的相机结果缺失或有歧义")),
        };
        model_files(&path)?;
        let authority = direct_input::read_model(&source.join(MODEL))?;
        let (model, _) = direct_input::read_undistorted_training_model(&path, &authority, &cancel)?;
        // Match direct_input's undistortion tolerance. A quaternion and its
        // global negation represent the same rotation.
        let close = |a: f64, b: f64| (a - b).abs() <= 1e-9 * (1.0 + a.abs().max(b.abs()));
        let expected: BTreeMap<_, _> = authority
            .images
            .iter()
            .map(|i| (i.pose.id, &i.pose))
            .collect();
        if model.images.len() != expected.len()
            || model.cameras.len() != authority.cameras.len()
            || model.images.iter().any(|image| {
                let pose = &image.pose;
                expected.get(&pose.id).is_none_or(|old| {
                    old.name != pose.name
                        || old.camera_id != pose.camera_id
                        || !old
                            .tvec
                            .into_iter()
                            .zip(pose.tvec)
                            .all(|(a, b)| close(a, b))
                        || ![1.0, -1.0].into_iter().any(|sign| {
                            old.qvec
                                .into_iter()
                                .zip(pose.qvec)
                                .all(|(a, b)| close(a, sign * b))
                        })
                })
            })
        {
            return Err(unsupported("去畸变改变了已注册的图像或相机位姿"));
        }
        fs::create_dir(&target)?;
        model.write(&target.join(MODEL))?;
        drop(expected);
        drop(model);
        drop(authority);
        original.copy_images(
            &child(&converted, "images")?,
            &target.join("images"),
            &cancel,
        )?;
        let dataset = inspect(&target, &cancel)?;
        if !dataset.pinhole()
            || dataset.views != original.views
            || dataset.points != original.points
        {
            return Err(unsupported("去畸变输出与已注册稀疏模型不符"));
        }
        Ok(dataset)
    })
    .await
}
