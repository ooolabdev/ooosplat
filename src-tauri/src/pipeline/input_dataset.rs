//! Reuse supported native training views; derive ERP/compatibility views only.
use super::*;
use crate::pipeline::generation_policy::RegisteredTrainingDimensions;
use crate::pipeline::{
    material_masks,
    training_masks::{self, TrainingMaskManifest},
};
use crate::reconstruction::direct_input::{
    self, read_model, read_undistorted_training_model, Model, UndistortionRepair,
};
use crate::video::panorama;
use tokio_util::sync::CancellationToken;

#[derive(Serialize, Deserialize)]
pub(in crate::pipeline) struct Dataset {
    pub path: PathBuf,
    pub has_erp: bool,
    pub max_edge: u32,
    pub reference: String,
    #[serde(default)]
    pub derivation_version: u32,
    /// Converted rasters cannot be compared byte-for-byte with the source.
    /// The base artifact manifest seals this digest together with the signature.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output_pixel_identity: Option<String>,
    /// Only present after a proven projection repair. The digest binds the
    /// evidence to the final binary model (including any merged ERP views).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) undistortion_repair: Option<UndistortionRepairReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mask_training: Option<Box<TrainingMaskManifest>>,
    /// Invocation-local dimensions, recovered from the validated final model
    /// even on cache hits. Keep the historical on-disk dataset key unchanged.
    #[serde(skip)]
    pub registered_dimensions: RegisteredTrainingDimensions,
}

const DATASET_DERIVATION_VERSION: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct UndistortionRepairReceipt {
    model_identity: String,
    pub(super) repair: UndistortionRepair,
}

impl Dataset {
    fn verify_undistortion_repair(&self, model: &Path, cancel: &CancellationToken) -> Result<()> {
        if let Some(saved) = &self.undistortion_repair {
            if !saved.repair.changed()
                || saved.model_identity != derived_model_identity(model, cancel)?
            {
                return Err(direct_input::invalid());
            }
        }
        Ok(())
    }
}

// Match the existing model identity's ordered file digests. No extra scan
// for ordinary, anomaly-free datasets, and no global dataset key/version bump.
fn derived_model_identity(model: &Path, cancel: &CancellationToken) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for name in ["cameras.bin", "images.bin", "points3D.bin"] {
        hash.update(panorama::fingerprint_cancellable(
            &model.join(name),
            cancel,
        )?);
    }
    Ok(format!("{:x}", hash.finalize()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DatasetReuse {
    Normal,
    /// No training/geometry recipe has bound these derived views yet. Reuse
    /// only content-proven pixels; otherwise run normal dataset preparation.
    FirstMogeBinding,
    /// Never change cached files or promote a legacy signature for a frozen recipe.
    Frozen,
}

#[cfg(test)]
fn registered_pixel_identity(
    pixels: Vec<(String, PathBuf)>,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<String> {
    registered_pixel_identity_observed(pixels, cancel, None)
}

pub(in crate::pipeline) fn registered_pixel_identity_observed(
    mut pixels: Vec<(String, PathBuf)>,
    cancel: &tokio_util::sync::CancellationToken,
    observer: Option<&(dyn Fn(u64, u64) + Send + Sync)>,
) -> Result<String> {
    use sha2::{Digest, Sha256};
    pixels.sort_by(|a, b| a.0.cmp(&b.0));
    let mut digest = Sha256::new();
    let total = pixels.len() as u64;
    for (index, (name, path)) in pixels.into_iter().enumerate() {
        digest.update((name.len() as u64).to_le_bytes());
        digest.update(name.as_bytes());
        digest.update(crate::video::panorama::fingerprint_cancellable(
            &path, cancel,
        )?);
        if let Some(observer) = observer {
            observer(index as u64 + 1, total);
        }
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn model_pixel_identity(
    model: &Model,
    images: &Path,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<String> {
    let pixels = model
        .images
        .iter()
        .map(|image| {
            let name = &image.pose.name;
            Ok((
                name.clone(),
                crate::reconstruction::direct_input::image_path(images, name)?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    registered_pixel_identity_observed(pixels, cancel, None)
}

/// The signed dataset key records the registered input bytes. Native copies
/// use that same digest; derived rasters need their own output digest.
pub(in crate::pipeline) fn verified_training_views(
    root: &Path,
    state: &PipelineStateFile,
    model_identity: &str,
    source_pixels: Option<&str>,
    cancel: &CancellationToken,
) -> Result<Option<Dataset>> {
    let (key, mut dataset): (String, Dataset) =
        serde_json::from_slice(&std::fs::read(root.join("inputs-dataset.json"))?)?;
    let Ok(fields) = serde_json::from_str::<serde_json::Value>(&key) else {
        return Ok(None);
    };
    if fields[0] != "content-bound-dataset-v1"
        || dataset.has_erp
        || dataset.derivation_version != DATASET_DERIVATION_VERSION
        || fields[1] != DATASET_DERIVATION_VERSION
        || fields[6] != panorama::CONVERSION_VERSION
        || !fields[7].is_boolean()
    {
        return Ok(None);
    }
    let checkpoint = state
        .inputs
        .as_ref()
        .ok_or_else(|| SplatError::Process("Missing input checkpoint".into()))?;
    let input = fields[3]
        .as_str()
        .filter(|v| v.len() == 64)
        .ok_or_else(|| SplatError::Process("Missing training dataset identity".into()))?;
    let order = checkpoint
        .sources
        .iter()
        .flat_map(|s| &s.names)
        .collect::<Vec<_>>();
    if fields[2] != model_identity
        || source_pixels.is_some_and(|saved| saved != input)
        || fields[4] != serde_json::to_value(order)?
        || fields[5] != serde_json::to_value(state.preset)?
        || checkpoint.reference_image.as_ref() != Some(&dataset.reference)
        || state
            .brush_training
            .dataset_identity
            .as_ref()
            .is_some_and(|saved| saved != &key)
        || checkpoint.mask_bindings.is_empty() != dataset.mask_training.is_none()
    {
        return Err(SplatError::Process(
            "Saved training recipe is incompatible with the regenerated training dataset".into(),
        ));
    }
    if let Some(masks) = &dataset.mask_training {
        if !masks.excluded.is_empty() || !masks.legacy_source_names.is_empty() {
            return Ok(None);
        }
        let mut views = std::collections::BTreeMap::new();
        for source in &checkpoint.sources {
            if let Some(receipt) = &source.mask_preparation {
                if checkpoint.mask_bindings.get(&source.id) != Some(&receipt.binding) {
                    return Err(SplatError::Process(material_masks::IDENTITY_ERROR.into()));
                }
                views.extend(receipt.views.clone());
            }
        }
        if masks.source_views != views || dataset.output_pixel_identity.is_none() {
            return Err(SplatError::Process(material_masks::IDENTITY_ERROR.into()));
        }
    }
    let model_root = root.join("sparse/0");
    let training = read_model(&model_root)?;
    dataset.verify_undistortion_repair(&model_root, cancel)?;
    if model_pixel_identity(&training, &root.join("images"), cancel)?
        != dataset.output_pixel_identity.as_deref().unwrap_or(input)
    {
        return Ok(None);
    }
    dataset.registered_dimensions = registered_training_dimensions(&training, &training)?;
    dataset.path = root.to_owned();
    Ok(Some(dataset))
}

/// Old native datasets copied or linked the registered frames. Their saved
/// content key therefore proves both sets of pixels, even on a filesystem
/// where a file can be replaced without changing its length or timestamp.
pub(super) fn verify_moge_base_pixels(
    paths: &ProjectPaths,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<()> {
    let root = paths.brush.join("dataset");
    let authority = read_model(&paths.colmap.join("authoritative"))?;
    let source = model_pixel_identity(&authority, &paths.frames, cancel)?;
    verify_training_rasters(&root, Some(&source), cancel)
}

/// Registered input pixels are keyed by logical exposure, whereas the
/// derived dataset contains one set of faces per physical sensor. Recheck
/// both, including the link to the generation used for the actual training.
pub(super) fn verify_moge_rig_pixels(
    paths: &ProjectPaths,
    inputs: &crate::pipeline::inputs::InputCheckpoint,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<()> {
    let rig = inputs.insv_rig.as_ref().ok_or_else(direct_input::invalid)?;
    let model = super::insv_scale::recorded_model(&paths.project, inputs)?;
    let authority = read_model(&model)?;
    insv_rig::validate_model(&authority, inputs)?;
    let pixels = insv_rig::logical_names(&authority, true)?
        .into_iter()
        .map(|name| {
            let path = direct_input::image_path(&paths.frames, &name)?;
            Ok((name, path))
        })
        .collect::<Result<Vec<_>>>()?;
    let source = registered_pixel_identity_observed(pixels, cancel, None)?;
    let root = paths.brush.join("dataset");
    let (key, _): (String, serde::de::IgnoredAny) =
        serde_json::from_slice(&std::fs::read(root.join("inputs-dataset.json"))?)?;
    let key: serde_json::Value = serde_json::from_str(&key)?;
    if key[2] != super::gps_runner::model_identity(&model)? || key[9] != rig_dataset_key(rig)? {
        return Err(direct_input::invalid());
    }
    verify_training_rasters(&root, Some(&source), cancel)
}

fn rig_dataset_key(rig: &crate::pipeline::inputs::InsvRig) -> Result<serde_json::Value> {
    Ok(serde_json::json!([
        "insv-rig-v1",
        rig.pinhole,
        rig.manifest_sha256
            .as_ref()
            .ok_or_else(direct_input::invalid)?
    ]))
}

pub(in crate::pipeline) fn verify_training_rasters(
    root: &Path,
    actual_source: Option<&str>,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<()> {
    let (key, dataset): (String, Dataset) =
        serde_json::from_slice(&std::fs::read(root.join("inputs-dataset.json"))?)?;
    let key: serde_json::Value = serde_json::from_str(&key)?;
    let source = key
        .get(3)
        .and_then(|v| v.as_str())
        .filter(|_| key.get(0).and_then(|v| v.as_str()) == Some("content-bound-dataset-v1"))
        .ok_or_else(|| {
            SplatError::Process("Saved MoGe dataset has no content-bound input identity".into())
        })?;
    let training = read_model(&root.join("sparse/0"))?;
    dataset.verify_undistortion_repair(&root.join("sparse/0"), cancel)?;
    training_masks::verified_manifest(root, cancel)?;
    if actual_source.is_some_and(|actual| actual != source)
        || model_pixel_identity(&training, &root.join("images"), cancel)?
            != dataset.output_pixel_identity.as_deref().unwrap_or(source)
    {
        return Err(SplatError::Process(
            "Saved MoGe source or training pixels changed".into(),
        ));
    }
    Ok(())
}

struct PreparationProgress<'a> {
    events: &'a EventSink,
    activity: super::application_activity::ApplicationActivity,
    total: u64,
    last: Option<Instant>,
}
impl<'a> PreparationProgress<'a> {
    fn new(
        events: &'a EventSink,
        total: usize,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Self {
        let mut progress = Self {
            events,
            activity: super::application_activity::ApplicationActivity::new(
                events,
                PipelineStage::TrainingSplats,
                cancel,
                "正在准备训练图片",
                None,
            ),
            total: total as u64,
            last: None,
        };
        progress.update(0);
        progress
    }
    fn update(&mut self, current: u64) {
        self.activity.touch();
        if current != self.total && self.last.is_some_and(|last| last.elapsed().as_secs() < 1) {
            return;
        }
        self.last = Some(Instant::now());
        self.events.send(
            PipelineStage::TrainingSplats,
            Some(PipelineEngine::System),
            EventKind::Progress,
            EventLevel::Info,
            Some(current as f32 / self.total.max(1) as f32 * 0.95),
            true,
            format!("正在准备训练图片 {current}/{}", self.total),
            Some(current),
            Some(self.total),
            Some("images"),
        );
    }
}

/// Remove an old destination before writing: it may be a hard link to immutable
/// prepared input from an interrupted previous derivation.
async fn unlink_destination(path: &Path) -> Result<()> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

async fn reuse_prepared_image(source: &Path, destination: &Path) -> Result<()> {
    tokio::fs::create_dir_all(destination.parent().unwrap()).await?;
    unlink_destination(destination).await?;
    if tokio::fs::hard_link(source, destination).await.is_err() {
        tokio::fs::copy(source, destination).await?;
    }
    Ok(())
}

/// Keep ordinary and geometry-only conversions separately isolatable. The
/// long-lived derived dataset and its saved identity are unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UndistortionScope {
    Base,
    Geometry,
}

impl UndistortionScope {
    fn component(self) -> &'static str {
        match self {
            Self::Base => "b",
            Self::Geometry => "g",
        }
    }
}

const UNDISTORTION_ATTEMPT_LEN: usize = 16;

fn undistortion_root(paths: &ProjectPaths, scope: UndistortionScope) -> PathBuf {
    paths.project.join("work/ud").join(scope.component())
}

#[cfg(any(windows, test))]
const WINDOWS_DIRECTORY_LIMIT: usize = 247;
#[cfg(any(windows, test))]
const WINDOWS_FILE_LIMIT: usize = 259;

#[cfg(any(windows, test))]
fn legacy_path_units(path: &Path) -> usize {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().count()
    }
    #[cfg(not(windows))]
    {
        path.to_string_lossy().encode_utf16().count()
    }
}

#[cfg(any(windows, test))]
fn check_legacy_path(path: &Path, directory: bool, role: &str) -> Result<()> {
    // Reserve the terminating NUL. The locked Windows COLMAP runtime has no
    // longPathAware manifest and its directory APIs also reserve 8.3 space.
    let limit = if directory {
        WINDOWS_DIRECTORY_LIMIT
    } else {
        WINDOWS_FILE_LIMIT
    };
    let units = legacy_path_units(path);
    if units > limit {
        // This is a preflight rejection, not an invented OS error. Keep the
        // existing I/O classification and exclude it from geometry/OOM rescue.
        return Err(SplatError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "项目路径过长，请选择层级较少的保存位置，或缩短项目名称。",
        ))
        .with_io_diagnostic(format!(
            "engine_path_budget_role={role}; path_utf16_units={units}; limit={limit}"
        )));
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn check_undistortion_layout(
    frames: &Path,
    input: &Path,
    output: &Path,
    names: &[&str],
) -> Result<()> {
    for (path, role) in [
        (frames, "undistort_source_directory"),
        (input, "undistort_input_directory"),
        (output, "undistort_output_directory"),
    ] {
        // All three roots already exist when COLMAP starts. Only its newly
        // created descendants require the stricter directory-creation budget.
        check_legacy_path(path, false, role)?;
    }
    for relative in [
        "images",
        "sparse",
        "stereo",
        "stereo/depth_maps",
        "stereo/normal_maps",
        "stereo/consistency_graphs",
    ] {
        check_legacy_path(
            &output.join(relative),
            true,
            "undistort_output_subdirectory",
        )?;
    }
    for name in [
        "cameras.bin",
        "images.bin",
        "points3D.bin",
        "rigs.bin",
        "frames.bin",
    ] {
        check_legacy_path(&input.join(name), false, "undistort_input_model")?;
        check_legacy_path(
            &output.join("sparse").join(name),
            false,
            "undistort_output_model",
        )?;
    }
    for relative in [
        "stereo/patch-match.cfg",
        "stereo/fusion.cfg",
        "run-colmap-geometric.sh",
        "run-colmap-photometric.sh",
    ] {
        check_legacy_path(&output.join(relative), false, "undistort_output_config")?;
    }
    for &name in names {
        let relative = Path::new(name);
        if relative.as_os_str().is_empty()
            || relative
                .components()
                .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            return Err(direct_input::invalid());
        }
        check_legacy_path(&frames.join(relative), false, "undistort_source_image")?;
        check_legacy_path(
            &output.join("images").join(relative),
            false,
            "undistort_output_image",
        )?;
        if let Some(parent) = relative.parent().filter(|p| !p.as_os_str().is_empty()) {
            for directory in [
                "images",
                "stereo/depth_maps",
                "stereo/normal_maps",
                "stereo/consistency_graphs",
            ] {
                check_legacy_path(
                    &output.join(directory).join(parent),
                    true,
                    "undistort_image_subdirectory",
                )?;
            }
        }
    }
    Ok(())
}

/// Predict exactly the paths a fresh conversion will use without allocating an
/// attempt or starting the external engine. On other platforms the Windows
/// legacy limits do not apply. Use the same check before actual conversion.
#[cfg(windows)]
fn validate_undistortion_budget(
    paths: &ProjectPaths,
    scope: UndistortionScope,
    names: &[&str],
) -> Result<()> {
    let run = undistortion_root(paths, scope).join("0".repeat(UNDISTORTION_ATTEMPT_LEN));
    check_undistortion_layout(&paths.frames, &run.join("i"), &run.join("o"), names)
}

/// Give every actual conversion its own empty, application-owned input and
/// output. A short root avoids the long geometry-preparation nesting while a
/// collision never reuses a partial conversion. Preserve all old files.
async fn undistortion_workspace(
    paths: &ProjectPaths,
    scope: UndistortionScope,
) -> Result<(PathBuf, PathBuf)> {
    let parent = undistortion_root(paths, scope);
    check_owned_derivation_path(&paths.project, &parent)?;
    tokio::fs::create_dir_all(&parent).await?;
    check_owned_derivation_path(&paths.project, &parent)?;
    for _ in 0..8 {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let run = parent.join(&id[..UNDISTORTION_ATTEMPT_LEN]);
        check_owned_derivation_path(&paths.project, &run)?;
        match tokio::fs::create_dir(&run).await {
            Ok(()) => {
                let input = run.join("i");
                let output = run.join("o");
                check_owned_derivation_path(&paths.project, &input)?;
                check_owned_derivation_path(&paths.project, &output)?;
                tokio::fs::create_dir(&input).await?;
                tokio::fs::create_dir(&output).await?;
                return Ok((input, output));
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(SplatError::Io(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "Could not allocate an independent undistortion workspace",
    )))
}

fn check_owned_derivation_path(root: &Path, path: &Path) -> Result<()> {
    super::training_initialization::owned_path(root, path).map_err(|error| {
        if error.io_error().is_some() {
            error
        } else {
            direct_input::invalid()
        }
    })
}

fn undistorted_model_root(project: &Path, output: &Path) -> Result<PathBuf> {
    let direct = output.join("sparse");
    let nested = direct.join("0");
    let contains_model = |root: &Path| -> Result<bool> {
        check_owned_derivation_path(project, root)?;
        let mut found = false;
        for name in [
            "cameras.bin",
            "images.bin",
            "points3D.bin",
            "cameras.txt",
            "images.txt",
            "points3D.txt",
        ] {
            match std::fs::symlink_metadata(root.join(name)) {
                Ok(metadata) if metadata.file_type().is_file() => found = true,
                Ok(_) => return Err(direct_input::invalid()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(found)
    };
    match (contains_model(&direct)?, contains_model(&nested)?) {
        (true, false) => Ok(direct),
        (false, true) => Ok(nested),
        // No result or ambiguous locations are not a proven conversion.
        _ => Err(direct_input::invalid()),
    }
}

fn checked_undistortion_raster(
    images: &Path,
    name: &str,
    camera: &ColmapCamera,
) -> Result<PathBuf> {
    let path = direct_input::image_path(images, name)?;
    let (width, height) = image::image_dimensions(&path).map_err(|error| match error {
        image::ImageError::IoError(error) => SplatError::Io(error),
        _ => direct_input::invalid(),
    })?;
    if (u64::from(width), u64::from(height)) != (camera.width, camera.height) {
        return Err(direct_input::invalid());
    }
    Ok(path)
}

fn prune(model: &mut Model, keep: impl Fn(&ColmapCamera) -> bool) {
    model.cameras.retain(keep);
    model
        .images
        .retain(|i| model.cameras.iter().any(|c| c.id == i.pose.camera_id));
    let ids = model
        .images
        .iter()
        .map(|i| i.pose.id)
        .collect::<HashSet<_>>();
    for p in &mut model.points {
        p.track.retain(|(id, _)| ids.contains(id));
    }
}

/// Partition the already parsed and validated authority. Both projections
/// retain the exact poses, observations and sparse point properties; only
/// camera/image membership and the corresponding tracks are filtered.
fn training_model_subset(authority: &Model, erp: bool) -> Model {
    let mut model = Model {
        cameras: authority.cameras.clone(),
        images: authority.images.clone(),
        points: authority.points.clone(),
    };
    prune(&mut model, |camera| (camera.model_id == 17) == erp);
    model
}

pub(super) fn registered_training_dimensions(
    authority: &Model,
    derived: &Model,
) -> Result<RegisteredTrainingDimensions> {
    let ordinary_cameras = authority
        .cameras
        .iter()
        .filter(|camera| camera.model_id != 17)
        .map(|camera| camera.id)
        .collect::<HashSet<_>>();
    let ordinary_names = authority
        .images
        .iter()
        .filter(|image| ordinary_cameras.contains(&image.pose.camera_id))
        .map(|image| image.pose.name.as_str())
        .collect::<HashSet<_>>();
    let has_registered_erp = authority.images.iter().any(|image| {
        authority
            .cameras
            .iter()
            .any(|camera| camera.id == image.pose.camera_id && camera.model_id == 17)
    });
    let cameras = derived
        .cameras
        .iter()
        .map(|camera| (camera.id, camera))
        .collect::<HashMap<_, _>>();
    let mut dimensions = RegisteredTrainingDimensions::default();
    for image in &derived.images {
        let camera = cameras
            .get(&image.pose.camera_id)
            .ok_or_else(|| SplatError::Process("Missing registered training camera".into()))?;
        let edge = u32::try_from(camera.width.max(camera.height))
            .ok()
            .filter(|edge| *edge > 0)
            .ok_or_else(|| SplatError::Process("Training dimensions overflow".into()))?;
        // Ordinary conversions retain the exact authoritative names; the
        // generated ERP views have their own prefix. An unknown ordinary
        // image must not be mistaken for ERP and escape the tier limit.
        let target = if ordinary_names.contains(image.pose.name.as_str()) {
            &mut dimensions.ordinary_max_edge
        } else if has_registered_erp && image.pose.name.starts_with("erp/") {
            &mut dimensions.erp_max_edge
        } else {
            return Err(SplatError::Process(
                "Unknown registered training image".into(),
            ));
        };
        *target = Some(target.unwrap_or(0).max(edge));
    }
    dimensions.max_edge()?;
    Ok(dimensions)
}

fn mask_context(
    paths: &ProjectPaths,
    cancel: &CancellationToken,
) -> Result<(
    Option<Box<TrainingMaskManifest>>,
    Option<crate::pipeline::inputs::InsvRig>,
)> {
    let state = match crate::project::manager::read_durable_json_bytes_sync(&paths.state) {
        Ok(bytes) => Some(serde_json::from_slice::<PipelineStateFile>(&bytes)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let mut views = std::collections::BTreeMap::new();
    let mut expected = std::collections::BTreeMap::new();
    let mut bound = HashSet::new();
    if let Some(inputs) = state.as_ref().and_then(|state| state.inputs.as_ref()) {
        for source in &inputs.sources {
            if let Some(receipt) = &source.mask_preparation {
                if source.id != "__source" {
                    if inputs.mask_bindings.get(&source.id) != Some(&receipt.binding) {
                        return Err(SplatError::Process(material_masks::IDENTITY_ERROR.into()));
                    }
                    bound.insert(source.id.clone());
                }
                receipt.validate(
                    &paths.frames,
                    &paths.colmap_frames,
                    &paths.masks,
                    &paths.foreground_masks(),
                    cancel,
                )?;
                for (name, view) in &receipt.views {
                    if !source.names.contains(name)
                        || views.insert(name.clone(), view.clone()).is_some()
                    {
                        return Err(SplatError::Process(material_masks::IDENTITY_ERROR.into()));
                    }
                }
                expected.extend(receipt.foreground());
            }
        }
        if inputs.mask_bindings.keys().any(|id| !bound.contains(id)) {
            return Err(SplatError::Process(material_masks::IDENTITY_ERROR.into()));
        }
    }
    if material_masks::foreground_inventory(&paths.foreground_masks(), &paths.frames, cancel)?
        != expected
    {
        return Err(SplatError::Process(material_masks::IDENTITY_ERROR.into()));
    }
    let legacy = state
        .as_ref()
        .map(|state| super::inputs_runner::inherited_masked_names(&paths.project, state))
        .transpose()?
        .unwrap_or_default();
    let rig = state.and_then(|s| s.inputs).and_then(|c| c.insv_rig);
    if views.is_empty() && legacy.is_empty() && rig.is_none() {
        return Ok((None, None));
    }
    Ok((
        Some(Box::new(TrainingMaskManifest::new(views, legacy)?)),
        rig,
    ))
}

fn save_reprojected_foreground(
    source: &Path,
    dest: &Path,
    input: &ColmapCamera,
    output: &ColmapCamera,
    mask: &image::GrayImage,
    cancel: &CancellationToken,
) -> Result<image::GrayImage> {
    use image::GenericImageView;
    let source = material_masks::decode_oriented(source)?;
    if mask.dimensions() != source.dimensions() || output.model_id != 1 {
        return Err(direct_input::invalid());
    }
    let alpha = source.color().has_alpha();
    let rgba = source.into_rgba8();
    let width = u32::try_from(output.width).map_err(|_| direct_input::invalid())?;
    let height = u32::try_from(output.height).map_err(|_| direct_input::invalid())?;
    if u64::from(width) * u64::from(height) > panorama::MAX_DECODE_BYTES / 8 {
        return Err(direct_input::invalid());
    }
    let mut result = image::RgbaImage::new(width, height);
    let mut foreground = image::GrayImage::new(width, height);
    for y in 0..height {
        crate::reconstruction::geometry::cancelled(cancel)?;
        for x in 0..width {
            let (px, py) = project(
                input,
                (x as f64 + 0.5 - output.params[2]) / output.params[0],
                (y as f64 + 0.5 - output.params[3]) / output.params[1],
            )?;
            let (px, py) = (px - 0.5, py - 0.5);
            if px < 0.
                || py < 0.
                || px > f64::from(rgba.width() - 1)
                || py > f64::from(rgba.height() - 1)
            {
                continue;
            }
            let valid = material_masks::bilinear_valid(mask, px, py, false);
            let (x0, y0) = (px.floor() as u32, py.floor() as u32);
            let (x1, y1) = (
                (x0 + 1).min(rgba.width() - 1),
                (y0 + 1).min(rgba.height() - 1),
            );
            let (dx, dy) = (px.fract(), py.fract());
            let mut p = [0.; 4];
            for (sx, sy, w) in [
                (x0, y0, (1. - dx) * (1. - dy)),
                (x1, y0, dx * (1. - dy)),
                (x0, y1, (1. - dx) * dy),
                (x1, y1, dx * dy),
            ] {
                for (out, v) in p.iter_mut().zip(rgba.get_pixel(sx, sy).0) {
                    *out += f64::from(v) * w;
                }
            }
            result.put_pixel(
                x,
                y,
                image::Rgba(p.map(|v| v.round().clamp(0., 255.) as u8)),
            );
            // The ignored output is still a normal RGBA raster. Preserve
            // the independently transformed background target and colors;
            // only the validity sidecar controls whether a pixel trains.
            if valid {
                foreground.put_pixel(x, y, image::Luma([255]));
            }
        }
    }
    let raster = if alpha {
        image::DynamicImage::ImageRgba8(result)
    } else {
        image::DynamicImage::ImageRgb8(image::DynamicImage::ImageRgba8(result).into_rgb8())
    };
    std::fs::remove_file(dest)?;
    material_masks::save_png(&raster, dest)?;
    Ok(foreground)
}

fn projected_face_validity(
    mask: &image::GrayImage,
    face: &str,
    size: u32,
    cancel: &CancellationToken,
) -> Result<image::GrayImage> {
    let (_, rotation) = panorama::FACES
        .iter()
        .find(|(name, _)| *name == face)
        .ok_or_else(direct_input::invalid)?;
    let mut validity = image::GrayImage::new(size, size);
    for y in 0..size {
        crate::reconstruction::geometry::cancelled(cancel)?;
        for x in 0..size {
            let (u, v) = panorama::erp_pixel(*rotation, x, y, size, mask.width(), mask.height());
            if material_masks::bilinear_valid(mask, u, v, true) {
                validity.put_pixel(x, y, image::Luma([255]));
            }
        }
    }
    Ok(validity)
}
impl PipelineRunner {
    #[cfg(windows)]
    pub(super) fn preflight_new_undistortion_paths(
        &self,
        paths: &ProjectPaths,
        sources: &[crate::pipeline::inputs::SourceCheckpoint],
        geometry: bool,
    ) -> impl std::future::Future<Output = Result<()>> + Send + use<> {
        // Ordinary newly reconstructed cameras are SIMPLE_RADIAL. Geometry
        // needs pinhole views; native RGB-only training can bypass conversion.
        // ERP-only datasets do their own face derivation, not this converter.
        let names = sources
            .iter()
            .filter(|source| source.projection != panorama::VideoProjection::Equirectangular)
            .flat_map(|source| source.names.iter().map(String::as_str))
            .collect::<Vec<_>>();
        let scope = if geometry {
            UndistortionScope::Geometry
        } else {
            UndistortionScope::Base
        };
        let checked = if names.is_empty() {
            Ok(())
        } else {
            validate_undistortion_budget(paths, scope, &names)
        };
        let executable = self.engines.brush.clone();
        // Finish the borrowed name traversal before constructing the async
        // future; only owned results cross the optional blocking probe.
        async move {
            let Err(error) = checked else {
                return Ok(());
            };
            if geometry
                || !error
                    .io_error()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::InvalidInput)
            {
                return Err(error);
            }
            // Only consult the runtime on an actual over-budget RGB-only path,
            // so healthy tasks do not gain an additional binary hash/probe.
            let native = crate::presets::spawn_pipeline_blocking(move || {
                brush::supports_native_colmap(&executable, 0)
                    || crate::pipeline::geometry_supervision::local_brush_support(&executable)
            })
            .await
            .map_err(|error| SplatError::Process(error.to_string()))?;
            if native {
                Ok(())
            } else {
                Err(error)
            }
        }
    }

    pub(super) async fn input_dataset(
        &self,
        paths: &ProjectPaths,
        model: &Path,
        quality: Quality,
        records: &[crate::pipeline::reshoot::PanoramaFrameRecord],
        order: &[String],
    ) -> Result<Dataset> {
        self.prepare_input_dataset(
            paths,
            model,
            quality,
            records,
            order,
            None,
            DatasetReuse::Normal,
            UndistortionScope::Base,
        )
        .await
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn input_dataset_with_native_runtime(
        &self,
        paths: &ProjectPaths,
        model: &Path,
        quality: Quality,
        records: &[crate::pipeline::reshoot::PanoramaFrameRecord],
        order: &[String],
        native_runtime: bool,
    ) -> Result<Dataset> {
        self.prepare_input_dataset(
            paths,
            model,
            quality,
            records,
            order,
            Some(native_runtime),
            DatasetReuse::Normal,
            UndistortionScope::Base,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn prepare_input_dataset(
        &self,
        paths: &ProjectPaths,
        model: &Path,
        quality: Quality,
        records: &[crate::pipeline::reshoot::PanoramaFrameRecord],
        order: &[String],
        native_runtime: Option<bool>,
        reuse: DatasetReuse,
        scope: UndistortionScope,
    ) -> Result<Dataset> {
        let native_runtime = if let Some(value) = native_runtime {
            value
        } else {
            let executable = self.engines.brush.clone();
            crate::presets::spawn_pipeline_blocking(move || {
                brush::supports_native_colmap(&executable, 0)
                    || crate::pipeline::geometry_supervision::local_brush_support(&executable)
            })
            .await
            .map_err(|error| SplatError::Process(error.to_string()))?
        };
        Box::pin(self.load_or_build_input_dataset(
            paths,
            model,
            quality,
            records,
            order,
            native_runtime,
            reuse,
            scope,
        ))
        .await
        .map_err(|error| {
            error.with_io_diagnostic(
            "training_preparation_operation=prepare_training_dataset\npath_role=training_dataset"
        )
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn load_or_build_input_dataset(
        &self,
        paths: &ProjectPaths,
        model: &Path,
        quality: Quality,
        records: &[crate::pipeline::reshoot::PanoramaFrameRecord],
        order: &[String],
        native_runtime: bool,
        reuse: DatasetReuse,
        scope: UndistortionScope,
    ) -> Result<Dataset> {
        let reuse_only = reuse == DatasetReuse::Frozen;
        if self.process_manager.child_token().is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        let authority = read_model(model)?;
        let has_erp = authority.images.iter().any(|i| {
            authority
                .cameras
                .iter()
                .any(|c| c.id == i.pose.camera_id && c.model_id == 17)
        });
        self.events.training_substage("trainingPreparation");
        self.events.send(
            PipelineStage::TrainingSplats,
            Some(PipelineEngine::System),
            EventKind::Stage,
            EventLevel::Info,
            None,
            true,
            "正在准备训练图片",
            None,
            None,
            None,
        );
        let root = paths.brush.join("dataset");
        let mask_paths = paths.clone();
        let mask_token = self.process_manager.child_token();
        let (mut mask_training, rig) =
            crate::presets::spawn_pipeline_blocking(move || mask_context(&mask_paths, &mask_token))
                .await
                .map_err(|error| SplatError::Process(error.to_string()))??;
        self.events.training_substage("trainingValidation");
        let verification = Arc::new(self.application_activity(
            PipelineStage::TrainingSplats,
            "正在校验训练图片和相机数据",
            Some(authority.images.len() as u64),
        ));
        let model_identity = super::gps_runner::model_identity(model)?;
        let logical_names = insv_rig::logical_names(&authority, rig.is_some())?;
        let legacy_key = serde_json::to_string(&(
            &model_identity,
            crate::pipeline::inputs::InputSource::Images {
                paths: logical_names
                    .iter()
                    .map(|name| paths.frames.join(name))
                    .collect(),
            }
            .identity()?,
            order,
            quality,
            crate::video::panorama::CONVERSION_VERSION,
        ))?;
        let old_key =
            serde_json::to_string(&(DATASET_DERIVATION_VERSION, &legacy_key, native_runtime))?;
        // A recipe binds pixels and camera coordinates, not copy timestamps.
        // Rebuilding an identical prepared frame must not alter the recipe's
        // identity solely because its mtime changed.
        let pixels = logical_names
            .iter()
            .map(|name| (name.clone(), paths.frames.join(name)))
            .collect::<Vec<_>>();
        let cancel = self.process_manager.child_token();
        let progress = verification.clone();
        let recorder = self.artifact_recorder.clone();
        let content_identity = crate::presets::spawn_pipeline_blocking(move || {
            recorder.registered_pixels(
                pixels,
                &cancel,
                Some(&|current, total| progress.update(current, total)),
            )
        })
        .await
        .map_err(|error| SplatError::Process(error.to_string()))??;
        let base_key = (
            "content-bound-dataset-v1",
            DATASET_DERIVATION_VERSION,
            &model_identity,
            &content_identity,
            order,
            quality,
            crate::video::panorama::CONVERSION_VERSION,
            native_runtime,
        );
        let key = if let Some(masks) = &mask_training {
            let mut key = serde_json::to_value(base_key)?;
            key.as_array_mut()
                .expect("tuple")
                .push(serde_json::Value::String(masks.binding.clone()));
            if let Some(rig) = &rig {
                key.as_array_mut()
                    .expect("tuple")
                    .push(rig_dataset_key(rig)?);
            }
            serde_json::to_string(&key)?
        } else {
            serde_json::to_string(&base_key)?
        };
        let signature = root.join("inputs-dataset.json");
        let signature_bytes = match tokio::fs::read(&signature).await {
            Ok(bytes) => Some(bytes),
            Err(e) if reuse_only => return Err(e.into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(SplatError::Io(error).with_io_diagnostic(
                "training_preparation_operation=read_dataset_signature\npath_role=training_dataset\nio_substep=read",
            )),
        };
        if let Some(bytes) = signature_bytes {
            if let Ok((previous, mut dataset)) = serde_json::from_slice::<(String, Dataset)>(&bytes)
            {
                if reuse == DatasetReuse::FirstMogeBinding && previous != key {
                    // A missing legacy output digest is repairable; changed
                    // registered source pixels for the same model are not.
                    if let Ok(previous_key) = serde_json::from_str::<serde_json::Value>(&previous) {
                        if previous_key.get(0).and_then(|v| v.as_str())
                            == Some("content-bound-dataset-v1")
                            && previous_key.get(2).and_then(|v| v.as_str())
                                == Some(model_identity.as_str())
                            && previous_key
                                .get(3)
                                .and_then(|v| v.as_str())
                                .is_some_and(|saved| saved != content_identity)
                        {
                            return Err(SplatError::Process(
                                "Saved MoGe registered source pixels changed".into(),
                            ));
                        }
                    }
                }
                if (previous == key
                    || (mask_training.is_none()
                        && reuse == DatasetReuse::Normal
                        && (previous == old_key
                            || (dataset.derivation_version == 0 && previous == legacy_key))))
                    && dataset.path == root
                {
                    if let Ok(model) = read_model(&root.join("sparse/0")) {
                        dataset.verify_undistortion_repair(
                            &root.join("sparse/0"),
                            &self.process_manager.child_token(),
                        )?;
                        let ordinary = authority
                            .images
                            .iter()
                            .filter(|image| {
                                authority.cameras.iter().any(|camera| {
                                    camera.id == image.pose.camera_id && camera.model_id != 17
                                })
                            })
                            .collect::<Vec<_>>();
                        let expected_images = ordinary.len()
                            + (authority.images.len() - ordinary.len())
                                * rig.as_ref().map_or(6, |r| if r.pinhole { 5 } else { 1 });
                        let mask_complete = match (&mask_training, &dataset.mask_training) {
                            (Some(expected), Some(saved))
                                if expected.binding == saved.binding
                                    && saved.views.len() == expected_images =>
                            {
                                let actual = training_masks::verified_manifest(
                                    &root,
                                    &self.process_manager.child_token(),
                                )?;
                                actual.as_ref() == Some(saved.as_ref())
                                    && saved.views.values().collect::<HashSet<_>>()
                                        == logical_names.iter().collect::<HashSet<_>>()
                            }
                            (None, None) => {
                                training_masks::verified_manifest(
                                    &root,
                                    &self.process_manager.child_token(),
                                )?;
                                model.images.len() == expected_images
                            }
                            _ => false,
                        };
                        let complete = mask_complete
                            && dataset.has_erp == has_erp
                            && model
                                .images
                                .iter()
                                .any(|image| image.pose.name == dataset.reference)
                            && ordinary.iter().all(|expected| {
                                dataset
                                    .mask_training
                                    .as_ref()
                                    .is_some_and(|m| m.excluded.contains(&expected.pose.name))
                                    || {
                                        model
                                            .images
                                            .iter()
                                            .any(|image| image.pose.name == expected.pose.name)
                                    }
                            })
                            && model
                                .cameras
                                .iter()
                                .map(|camera| camera.width.max(camera.height))
                                .max()
                                == Some(u64::from(dataset.max_edge));
                        if complete
                            && model.images.iter().all(|i| {
                                model
                                    .cameras
                                    .iter()
                                    .find(|c| c.id == i.pose.camera_id)
                                    .is_some_and(|c| {
                                        image::image_dimensions(
                                            root.join("images").join(&i.pose.name),
                                        )
                                        .is_ok_and(
                                            |(w, h)| {
                                                (u64::from(w), u64::from(h)) == (c.width, c.height)
                                            },
                                        )
                                    })
                            })
                        {
                            let dimensions = registered_training_dimensions(&authority, &model)?;
                            let pixels_match = if previous == key
                                && (reuse == DatasetReuse::FirstMogeBinding
                                    || reuse == DatasetReuse::Normal
                                    || mask_training.is_some())
                            {
                                let images = root.join("images");
                                let cancel = self.process_manager.child_token();
                                let actual = crate::presets::spawn_pipeline_blocking(move || {
                                    model_pixel_identity(&model, &images, &cancel)
                                })
                                .await
                                .map_err(|error| SplatError::Process(error.to_string()))??;
                                actual
                                    == dataset
                                        .output_pixel_identity
                                        .as_deref()
                                        .unwrap_or(&content_identity)
                            } else {
                                true
                            };
                            if pixels_match {
                                dataset.registered_dimensions = dimensions;
                                verification.finish();
                                self.events.training_substage("trainingValidation");
                                self.events.stage(
                                    PipelineStage::TrainingSplats,
                                    1.,
                                    "已校验并复用训练缓存",
                                );
                                return Ok(dataset);
                            }
                        }
                    }
                }
            }
        }
        if reuse_only {
            return Err(SplatError::Process(
                "Saved MoGe training dataset cannot be reused without rebuilding".into(),
            ));
        }
        verification.finish();
        drop(verification);
        self.events.training_substage("trainingPreparation");
        self.events
            .stage(PipelineStage::TrainingSplats, 0., "正在准备训练图片");
        // Invalidate before writing any derived pixel/model file. A cancelled or
        // partially failed rebuild must never regain an old completed signature.
        if signature.exists() {
            tokio::fs::rename(
                &signature,
                root.join(format!(
                    "inputs-dataset.previous-{}.json",
                    uuid::Uuid::new_v4()
                )),
            )
            .await?;
        }
        tokio::fs::create_dir_all(root.join("images")).await?;
        if mask_training.is_some() {
            // First invalidate the signature; archive old app-derived mask
            // directories outside Brush's mounted dataset before rebuilding.
            for folder in ["foreground_masks", "masks"] {
                let from = root.join(folder);
                if from.try_exists()? {
                    check_owned_derivation_path(&paths.project, &from)?;
                    let to = paths.brush.join(format!(
                        "dataset-{folder}-previous-{}",
                        uuid::Uuid::new_v4()
                    ));
                    check_owned_derivation_path(&paths.project, &to)?;
                    super::rename_initialization_entry(
                        &from,
                        &to,
                        &self.process_manager.child_token(),
                    )
                    .await?;
                }
            }
        } else if root.join("foreground_masks").try_exists()? {
            // A promised foreground cannot disappear from the source state.
            training_masks::verified_manifest(&root, &self.process_manager.child_token())?;
        }
        let normal = training_model_subset(&authority, false);
        let mut derived = Model {
            cameras: vec![],
            images: vec![],
            points: authority.points.clone(),
        };
        let mut references = HashMap::new();
        let mut undistortion_repair = None;
        if !normal.images.is_empty() {
            let native = native_runtime
                && normal
                    .cameras
                    .iter()
                    .all(|camera| matches!(camera.model_id, 0 | 1 | 2 | 3 | 4 | 6));
            let mut progress = PreparationProgress::new(
                &self.events,
                normal.images.len(),
                &self.process_manager.child_token(),
            );
            if native {
                for (index, image) in normal.images.iter().enumerate() {
                    if self.process_manager.child_token().is_cancelled() {
                        return Err(SplatError::Cancelled);
                    }
                    let camera = normal
                        .cameras
                        .iter()
                        .find(|camera| camera.id == image.pose.camera_id)
                        .ok_or_else(|| {
                            SplatError::Process("Missing native training camera".into())
                        })?;
                    let source = crate::reconstruction::direct_input::image_path(
                        &paths.frames,
                        &image.pose.name,
                    )?;
                    let (width, height) = image::image_dimensions(&source)
                        .map_err(|error| SplatError::Process(error.to_string()))?;
                    if (u64::from(width), u64::from(height)) != (camera.width, camera.height) {
                        return Err(SplatError::Process(
                            "Native training image/camera dimensions mismatch".into(),
                        ));
                    }
                    reuse_prepared_image(&source, &root.join("images").join(&image.pose.name))
                        .await?;
                    if let Some(masks) = &mut mask_training {
                        let token = self.process_manager.child_token();
                        let name = &image.pose.name;
                        let foreground = masks
                            .source_views
                            .get(name)
                            .map(|view| {
                                training_masks::source_foreground(paths, name, view, &token)
                            })
                            .transpose()?
                            .flatten();
                        training_masks::record_view(masks, &root, name, name, foreground, &token)?;
                    }
                    #[cfg(feature = "e2e")]
                    crate::testing::lifecycle::at(
                        &root,
                        None,
                        "trainingDataset",
                        "partial",
                        serde_json::json!({"written":index+1,"total":normal.images.len()}),
                    )
                    .await?;
                    references.insert(image.pose.name.clone(), image.pose.name.clone());
                    progress.update((index + 1) as u64);
                }
                derived = normal;
            } else {
                #[cfg(windows)]
                {
                    let names = normal
                        .images
                        .iter()
                        .map(|image| image.pose.name.as_str())
                        .collect::<Vec<_>>();
                    validate_undistortion_budget(paths, scope, &names)?;
                }
                let (input, output) = undistortion_workspace(paths, scope).await?;
                #[cfg(windows)]
                {
                    let names = normal
                        .images
                        .iter()
                        .map(|image| image.pose.name.as_str())
                        .collect::<Vec<_>>();
                    check_undistortion_layout(&paths.frames, &input, &output, &names)?;
                }
                normal.write(&input)?;
                colmap::undistort_training_images(
                    &self.engines.colmap,
                    &paths.frames,
                    &input,
                    &output,
                    paths.logs.join("undistort.log"),
                    &self.process_manager,
                    Some(self.process_observer(
                        PipelineStage::TrainingSplats,
                        PipelineEngine::Colmap,
                        None,
                        ObserverMode::TrainingPreparation,
                    )),
                )
                .await?;
                let cancel = self.process_manager.child_token();
                crate::reconstruction::geometry::cancelled(&cancel)?;
                let model = undistorted_model_root(&paths.project, &output)?;
                let (converted, repair) =
                    read_undistorted_training_model(&model, &normal, &cancel)?;
                for (index, image) in converted.images.iter().enumerate() {
                    if self.process_manager.child_token().is_cancelled() {
                        return Err(SplatError::Cancelled);
                    }
                    let dest = root.join("images").join(&image.pose.name);
                    let original = authority
                        .cameras
                        .iter()
                        .find(|c| c.id == image.pose.camera_id)
                        .ok_or_else(|| SplatError::Process("Missing source camera".into()))?;
                    let target = converted
                        .cameras
                        .iter()
                        .find(|c| c.id == image.pose.camera_id)
                        .ok_or_else(|| SplatError::Process("Missing converted camera".into()))?;
                    // Establish raster provenance as well as model provenance
                    // before adopting a repaired conversion. A healthy result
                    // retains the existing copy/Alpha/manifest validation path.
                    let (source, converted_image) = if repair.is_some() {
                        (
                            checked_undistortion_raster(&paths.frames, &image.pose.name, original)?,
                            checked_undistortion_raster(
                                &output.join("images"),
                                &image.pose.name,
                                target,
                            )?,
                        )
                    } else {
                        (
                            paths.frames.join(&image.pose.name),
                            output.join("images").join(&image.pose.name),
                        )
                    };
                    tokio::fs::create_dir_all(dest.parent().unwrap()).await?;
                    unlink_destination(&dest).await?;
                    tokio::fs::copy(converted_image, &dest).await?;
                    let foreground = mask_training
                        .as_ref()
                        .and_then(|masks| masks.source_views.get(&image.pose.name))
                        .map(|view| {
                            training_masks::source_foreground(
                                paths,
                                &image.pose.name,
                                view,
                                &cancel,
                            )
                        })
                        .transpose()?
                        .flatten();
                    let (source, dest, original, target, cancel) = (
                        source,
                        dest,
                        original.clone(),
                        target.clone(),
                        self.process_manager.child_token(),
                    );
                    let foreground = crate::presets::spawn_pipeline_blocking(move || {
                        if let Some(mask) = foreground {
                            save_reprojected_foreground(
                                &source, &dest, &original, &target, &mask, &cancel,
                            )
                            .map(Some)
                        } else {
                            restore_undistorted_alpha(&source, &dest, &original, &target, &cancel)
                                .map(|_| None)
                        }
                    })
                    .await
                    .map_err(|error| SplatError::Process(error.to_string()))??;
                    if let Some(masks) = &mut mask_training {
                        training_masks::record_view(
                            masks,
                            &root,
                            &image.pose.name,
                            &image.pose.name,
                            foreground,
                            &self.process_manager.child_token(),
                        )?;
                    }
                    references.insert(image.pose.name.clone(), image.pose.name.clone());
                    progress.update((index + 1) as u64);
                }
                derived.cameras = converted.cameras;
                derived.images = converted.images;
                let tracks = converted
                    .points
                    .into_iter()
                    .map(|p| (p.id, p.track))
                    .collect::<HashMap<_, _>>();
                for p in &mut derived.points {
                    p.track = tracks.get(&p.id).cloned().unwrap_or_default();
                }
                undistortion_repair = repair;
            }
        } else {
            for p in &mut derived.points {
                p.track.clear();
            }
        }
        if let Some(rig) = &rig {
            let prior = root.join("images/erp");
            if prior.try_exists()? {
                check_owned_derivation_path(&paths.project, &prior)?;
                let archive = paths
                    .brush
                    .join(format!("paired-images-previous-{}", uuid::Uuid::new_v4()));
                super::rename_initialization_entry(
                    &prior,
                    &archive,
                    &self.process_manager.child_token(),
                )
                .await?;
            }
            let total = authority.images.len() as u64 * if rig.pinhole { 5 } else { 1 };
            let progress = self.application_activity(
                PipelineStage::TrainingSplats,
                "正在准备训练图片",
                Some(total),
            );
            insv_rig::dataset::build(
                paths,
                rig,
                &authority,
                &root,
                mask_training
                    .as_deref_mut()
                    .ok_or_else(direct_input::invalid)?,
                &mut references,
                &mut derived,
                &self.process_manager.child_token(),
                |done| progress.update(done, total),
            )?;
            progress.finish();
        } else if has_erp {
            self.events.training_substage("trainingPreparation");
            self.events
                .stage(PipelineStage::TrainingSplats, 0., "正在准备训练图片");
            let mut sphere = training_model_subset(&authority, true);
            let aliases = paths.work.join("sphere-training-images");
            tokio::fs::create_dir_all(&aliases).await?;
            let mut source_names = HashMap::new();
            let aliases_progress = self.application_activity(
                PipelineStage::TrainingSplats,
                "正在准备训练图片",
                Some(sphere.images.len() as u64),
            );
            let aliases_total = sphere.images.len() as u64;
            // Old sphere observations do not refer to the six derived pinhole views.
            for (index, i) in sphere.images.iter_mut().enumerate() {
                i.observations.clear();
                let name = format!("input_{index:010}.png");
                tokio::fs::copy(paths.frames.join(&i.pose.name), aliases.join(&name)).await?;
                source_names.insert(name.clone(), i.pose.name.clone());
                i.pose.name = name;
                aliases_progress.update(index as u64 + 1, aliases_total);
            }
            aliases_progress.finish();
            for p in &mut sphere.points {
                p.track.clear();
            }
            let subset = paths.work.join("sphere-training-model");
            sphere.write(&subset)?;
            let cache = paths.work.join("panorama-training");
            let frames = aliases;
            let model = subset.clone();
            let cache_path = cache.clone();
            let cancel = self.process_manager.child_token();
            let aliases_by_source = source_names
                .iter()
                .map(|(alias, name)| (name, alias))
                .collect::<HashMap<_, _>>();
            let records = records
                .iter()
                .filter_map(|r| {
                    aliases_by_source.get(&r.prepared_name).map(|alias| {
                        let mut r = r.clone();
                        r.prepared_name = (*alias).clone();
                        r
                    })
                })
                .collect::<Vec<_>>();
            self.events.training_substage("panoramaTrainingPreparation");
            self.events
                .stage(PipelineStage::TrainingSplats, 0., "正在准备训练图片");
            let events = self.events.clone();
            let face_activity = self.observed_activity("正在准备训练图片");
            let panorama_images = records
                .iter()
                .all(|record| record.timestamp_seconds.is_none());
            crate::presets::spawn_pipeline_blocking(move || {
                let last_progress = std::cell::Cell::new(None::<Instant>);
                panorama::prepare_reshoot_training_cache_for_policy(
                    &frames,
                    &model,
                    &cache_path,
                    &records,
                    quality,
                    true,
                    &cancel,
                    |update| {
                        face_activity.touch();
                        if let panorama::TrainingCacheUpdate::Faces {
                            completed, total, ..
                        } = update
                        {
                            if completed != total && last_progress.get().is_some_and(|last| last.elapsed().as_secs() < 1) {
                                return;
                            }
                            last_progress.set(Some(Instant::now()));
                            events.send(
                                PipelineStage::TrainingSplats,
                                Some(PipelineEngine::System),
                                EventKind::Progress,
                                EventLevel::Info,
                                Some(completed as f32 / total.max(1) as f32 * 0.95),
                                false,
                                if panorama_images {
                                    format!("正在准备训练图片：全景图片 {}/{}，六面图片 {completed}/{total}", completed / 6, total / 6)
                                } else {
                                    format!("正在准备训练图片：全景帧 {}/{}，六面图片 {completed}/{total}", completed / 6, total / 6)
                                },
                                Some(completed),
                                Some(total),
                                Some(if panorama_images { "panoramaImageFaces" } else { "panoramaFaces" }),
                            );
                        }
                    },
                )
            })
            .await
            .map_err(|e| SplatError::Process(e.to_string()))??;
            let mut faces = read_model(&cache.join("sparse/0"))?;
            let mut next_camera = derived.cameras.iter().map(|c| c.id).max().unwrap_or(0);
            let mut next_image = derived.images.iter().map(|i| i.pose.id).max().unwrap_or(0);
            let mut cameras = HashMap::new();
            for c in &mut faces.cameras {
                next_camera = next_camera
                    .checked_add(1)
                    .ok_or_else(|| SplatError::Process("Camera ID overflow".into()))?;
                cameras.insert(c.id, next_camera);
                c.id = next_camera;
            }
            let manifest: serde_json::Value =
                serde_json::from_slice(&std::fs::read(cache.join("manifest.json"))?)?;
            let fronts = manifest["faces"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|row| row["face"] == "front")
                .filter_map(|row| Some((row["image_name"].as_str()?, row["erp_name"].as_str()?)))
                .collect::<HashMap<_, _>>();
            let face_sources = manifest["faces"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|row| {
                    Some((
                        row["image_name"].as_str()?,
                        (row["erp_name"].as_str()?, row["face"].as_str()?),
                    ))
                })
                .collect::<HashMap<_, _>>();
            let mut cached_foreground: Option<(String, Option<image::GrayImage>)> = None;
            self.events.training_substage("trainingPreparation");
            let copy_progress = self.application_activity(
                PipelineStage::TrainingSplats,
                "正在准备训练图片",
                Some(faces.images.len() as u64),
            );
            let copy_total = faces.images.len() as u64;
            for (index, i) in faces.images.iter_mut().enumerate() {
                next_image = next_image
                    .checked_add(1)
                    .ok_or_else(|| SplatError::Process("Image ID overflow".into()))?;
                i.pose.id = next_image;
                i.pose.camera_id = cameras[&i.pose.camera_id];
                let name = format!("erp/{}", i.pose.name);
                let dest = root.join("images").join(&name);
                tokio::fs::create_dir_all(dest.parent().unwrap()).await?;
                unlink_destination(&dest).await?;
                tokio::fs::copy(cache.join("images").join(&i.pose.name), &dest).await?;
                if let Some(masks) = &mut mask_training {
                    let (alias, face) = face_sources
                        .get(i.pose.name.as_str())
                        .ok_or_else(direct_input::invalid)?;
                    let parent = source_names.get(*alias).ok_or_else(direct_input::invalid)?;
                    let token = self.process_manager.child_token();
                    if let Some(view) = masks.source_views.get(parent) {
                        if !cached_foreground
                            .as_ref()
                            .is_some_and(|(name, _)| name == parent)
                        {
                            cached_foreground = Some((
                                parent.clone(),
                                training_masks::source_foreground(paths, parent, view, &token)?,
                            ));
                        }
                        if !view.background_alpha {
                            let opaque = material_masks::decode_oriented(&dest)?.into_rgb8();
                            std::fs::remove_file(&dest)?;
                            material_masks::save_png(
                                &image::DynamicImage::ImageRgb8(opaque),
                                &dest,
                            )?;
                        }
                    }
                    let foreground = if let Some((source, Some(mask))) = &cached_foreground {
                        if source == parent {
                            let (width, height) = image::image_dimensions(&dest)
                                .map_err(crate::reconstruction::geometry::image_error)?;
                            if width != height {
                                return Err(direct_input::invalid());
                            }
                            Some(projected_face_validity(mask, face, width, &token)?)
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    training_masks::record_view(masks, &root, &name, parent, foreground, &token)?;
                }
                if let Some(erp) = fronts.get(i.pose.name.as_str()) {
                    references.insert(
                        source_names.get(*erp).cloned().ok_or_else(|| {
                            SplatError::Process("Missing ERP source identity".into())
                        })?,
                        name.clone(),
                    );
                }
                i.pose.name = name;
                copy_progress.update(index as u64 + 1, copy_total);
            }
            copy_progress.finish();
            derived.cameras.extend(faces.cameras);
            derived.images.extend(faces.images);
        }
        self.events.training_substage("trainingValidation");
        self.events.stage(
            PipelineStage::TrainingSplats,
            1.,
            "正在校验训练图片和相机数据",
        );
        if let Some(masks) = &mask_training {
            training_masks::filter_derived(
                masks,
                &root,
                &mut derived,
                &self.process_manager.child_token(),
            )?;
            if !has_erp && derived.points.iter().all(|point| point.track.is_empty()) {
                return Err(training_masks::insufficient());
            }
            if has_erp
                && !derived
                    .images
                    .iter()
                    .any(|view| view.pose.name.starts_with("erp/"))
            {
                return Err(training_masks::insufficient());
            }
            references.retain(|_, name| !masks.excluded.contains(name));
            for view in &derived.images {
                if let Some(parent) = masks.views.get(&view.pose.name) {
                    references
                        .entry(parent.clone())
                        .or_insert_with(|| view.pose.name.clone());
                }
            }
        }
        derived.validate()?;
        derived.write(&root.join("sparse/0"))?;
        let undistortion_repair = if let Some(repair) = undistortion_repair {
            let model = root.join("sparse/0");
            let cancel = self.process_manager.child_token();
            Some(
                crate::presets::spawn_pipeline_blocking(move || {
                    // Bind only a final, strictly readable derived model. No
                    // repair reader may be used for a saved/cached model.
                    read_model(&model)?;
                    Ok::<_, SplatError>(UndistortionRepairReceipt {
                        model_identity: derived_model_identity(&model, &cancel)?,
                        repair,
                    })
                })
                .await
                .map_err(|error| SplatError::Process(error.to_string()))??,
            )
        } else {
            None
        };
        let converted = has_erp
            || !native_runtime
            || !authority
                .cameras
                .iter()
                .all(|c| matches!(c.model_id, 0 | 1 | 2 | 3 | 4 | 6));
        let output_pixel_identity = if converted || mask_training.is_some() {
            let pixels = derived
                .images
                .iter()
                .map(|view| {
                    (
                        view.pose.name.clone(),
                        root.join("images").join(&view.pose.name),
                    )
                })
                .collect();
            let cancel = self.process_manager.child_token();
            Some(
                crate::presets::spawn_pipeline_blocking(move || {
                    registered_pixel_identity_observed(pixels, &cancel, None)
                })
                .await
                .map_err(|e| SplatError::Process(e.to_string()))??,
            )
        } else {
            None
        };
        let reference = order
            .iter()
            .find_map(|name| references.get(name))
            .cloned()
            .ok_or_else(|| SplatError::Process("Missing training reference view".into()))?;
        let max_edge = derived
            .cameras
            .iter()
            .map(|c| c.width.max(c.height))
            .max()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| SplatError::Process("Training dimensions overflow".into()))?;
        let dataset = Dataset {
            path: root,
            has_erp,
            max_edge,
            reference,
            derivation_version: DATASET_DERIVATION_VERSION,
            output_pixel_identity,
            undistortion_repair,
            mask_training,
            registered_dimensions: registered_training_dimensions(&authority, &derived)?,
        };
        crate::project::manager::atomic_write_json(&signature, &(&key, &dataset)).await?;
        #[cfg(feature = "e2e")]
        crate::testing::lifecycle::at(
            &signature,
            None,
            "trainingDatasetFiles",
            "written",
            serde_json::json!({"dataset":dataset.path}),
        )
        .await?;
        Ok(dataset)
    }
}

/// COLMAP writes RGB; restore alpha with the same output-pinhole -> input-camera mapping.
fn restore_undistorted_alpha(
    source: &Path,
    dest: &Path,
    input: &ColmapCamera,
    output: &ColmapCamera,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<()> {
    use image::ImageDecoder;
    let mut reader = image::ImageReader::open(source)?.with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(panorama::MAX_DECODE_BYTES);
    reader.limits(limits);
    let decoder = reader
        .into_decoder()
        .map_err(|e| SplatError::Process(e.to_string()))?;
    if !decoder.color_type().has_alpha() {
        return Ok(());
    }
    let rgba = image::DynamicImage::from_decoder(decoder)
        .map_err(|e| SplatError::Process(e.to_string()))?
        .to_rgba8();
    let mut reader = image::ImageReader::open(dest)?.with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(panorama::MAX_DECODE_BYTES);
    reader.limits(limits);
    let mut result = reader
        .decode()
        .map_err(|e| SplatError::Process(e.to_string()))?
        .to_rgba8();
    if output.model_id != 1
        || (u64::from(result.width()), u64::from(result.height())) != (output.width, output.height)
    {
        return Err(SplatError::Process(
            "Undistorted alpha camera mismatch".into(),
        ));
    }
    for y in 0..result.height() {
        if cancel.is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        for x in 0..result.width() {
            let nx = (x as f64 + 0.5 - output.params[2]) / output.params[0];
            let ny = (y as f64 + 0.5 - output.params[3]) / output.params[1];
            let (px, py) = project(input, nx, ny)?;
            let (px, py) = (px - 0.5, py - 0.5);
            let alpha = if px < 0.
                || py < 0.
                || px > rgba.width() as f64 - 1.
                || py > rgba.height() as f64 - 1.
            {
                0.
            } else {
                let x0 = px.floor() as u32;
                let y0 = py.floor() as u32;
                let dx = px - x0 as f64;
                let dy = py - y0 as f64;
                let a = |x, y| rgba.get_pixel(x, y)[3] as f64;
                (1. - dy) * ((1. - dx) * a(x0, y0) + dx * a((x0 + 1).min(rgba.width() - 1), y0))
                    + dy * ((1. - dx) * a(x0, (y0 + 1).min(rgba.height() - 1))
                        + dx * a(
                            (x0 + 1).min(rgba.width() - 1),
                            (y0 + 1).min(rgba.height() - 1),
                        ))
            };
            result.get_pixel_mut(x, y)[3] = alpha.round().clamp(0., 255.) as u8;
        }
    }
    result
        .save_with_format(dest, image::ImageFormat::Png)
        .map_err(|e| SplatError::Process(e.to_string()))?;
    Ok(())
}
fn project(c: &ColmapCamera, x: f64, y: f64) -> Result<(f64, f64)> {
    let p = &c.params;
    let r = x * x + y * y;
    let (fx, fy, cx, cy, k1, k2, p1, p2, k3, k4, k5, k6) = match c.model_id {
        0 => (p[0], p[0], p[1], p[2], 0., 0., 0., 0., 0., 0., 0., 0.),
        1 => (p[0], p[1], p[2], p[3], 0., 0., 0., 0., 0., 0., 0., 0.),
        2 => (p[0], p[0], p[1], p[2], p[3], 0., 0., 0., 0., 0., 0., 0.),
        3 => (p[0], p[0], p[1], p[2], p[3], p[4], 0., 0., 0., 0., 0., 0.),
        4 => (
            p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7], 0., 0., 0., 0.,
        ),
        6 => (
            p[0], p[1], p[2], p[3], p[4], p[5], p[6], p[7], p[8], p[9], p[10], p[11],
        ),
        _ => return Err(SplatError::Process("Unsupported distortion model".into())),
    };
    let radial =
        (1. + k1 * r + k2 * r * r + k3 * r * r * r) / (1. + k4 * r + k5 * r * r + k6 * r * r * r);
    let px = fx * (x * radial + 2. * p1 * x * y + p2 * (r + 2. * x * x)) + cx;
    let py = fy * (y * radial + p1 * (r + 2. * y * y) + 2. * p2 * x * y) + cy;
    if !px.is_finite() || !py.is_finite() {
        return Err(SplatError::Process("Invalid distortion mapping".into()));
    }
    Ok((px, py))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_path_budget_counts_utf16_and_reserves_the_terminator() {
        for (directory, limit) in [(true, WINDOWS_DIRECTORY_LIMIT), (false, WINDOWS_FILE_LIMIT)] {
            let boundary = PathBuf::from(format!("{}😀", "中".repeat(limit - 2)));
            assert_eq!(legacy_path_units(&boundary), limit);
            check_legacy_path(&boundary, directory, "test_path").unwrap();
            let overflow = PathBuf::from(format!("{}😀", "中".repeat(limit - 1)));
            let error = check_legacy_path(&overflow, directory, "test_path").unwrap_err();
            let io = error.io_error().unwrap();
            assert_eq!(io.kind(), std::io::ErrorKind::InvalidInput);
            assert_eq!(io.raw_os_error(), None);
            let detail = error.to_string();
            assert!(detail.contains("engine_path_budget_role=test_path"));
            assert!(detail.contains(&format!("path_utf16_units={}; limit={limit}", limit + 1)));
            assert!(!detail.contains('中'));
        }
    }

    #[test]
    fn short_conversion_layout_fits_the_original_deep_project_and_rejects_real_overflow() {
        let root = if cfg!(windows) { "E:\\" } else { "/" };
        let project = PathBuf::from(format!("{root}{}", "x".repeat(147 - root.len())));
        let paths = ProjectPaths::existing(uuid::Uuid::nil(), project);
        let image = format!("{}.png", "p".repeat(60));
        let run = undistortion_root(&paths, UndistortionScope::Geometry).join("0123456789abcdef");
        let output = run.join("o");
        let input = run.join("i");
        let old_output = paths.work.join("geometry-training-preparation/undistorted-training/12345678-1234-1234-1234-123456789012/output");
        assert!(legacy_path_units(&old_output.join("images").join(&image)) > WINDOWS_FILE_LIMIT);
        check_undistortion_layout(&paths.frames, &input, &output, &[&*image]).unwrap();
        // The maximal legal file name can be read even when the old layout
        // would have failed. One unit farther, or a traversal, cannot pass.
        let file_prefix = legacy_path_units(&output.join("images").join("a")) - 1;
        let boundary = "z".repeat(WINDOWS_FILE_LIMIT - file_prefix);
        check_undistortion_layout(&paths.frames, &input, &output, &[&*boundary]).unwrap();
        let overflow = format!("{boundary}z");
        assert!(check_undistortion_layout(&paths.frames, &input, &output, &[&*overflow]).is_err());
        assert!(
            check_undistortion_layout(&paths.frames, &input, &output, &["../outside.png"]).is_err()
        );
        assert!(
            check_undistortion_layout(&paths.frames, &input, &output, &["nested/view.png"]).is_ok()
        );
    }

    #[tokio::test]
    async fn conversion_attempts_have_unique_owned_short_workspaces_and_leave_legacy_files() {
        let temp = tempfile::tempdir().unwrap();
        let paths = ProjectPaths::existing(uuid::Uuid::nil(), temp.path().join("project"));
        let old = paths
            .work
            .join("geometry-training-preparation/undistorted-training/old/output");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("partial"), b"legacy").unwrap();
        let (input, output) = undistortion_workspace(&paths, UndistortionScope::Base)
            .await
            .unwrap();
        std::fs::write(output.join("partial"), b"first attempt").unwrap();
        let (next_input, next_output) = undistortion_workspace(&paths, UndistortionScope::Base)
            .await
            .unwrap();
        let (geo_input, geo_output) = undistortion_workspace(&paths, UndistortionScope::Geometry)
            .await
            .unwrap();
        for (i, o, scope) in [
            (&input, &output, UndistortionScope::Base),
            (&next_input, &next_output, UndistortionScope::Base),
            (&geo_input, &geo_output, UndistortionScope::Geometry),
        ] {
            assert_eq!(i.file_name().unwrap(), "i");
            assert_eq!(o.file_name().unwrap(), "o");
            assert_eq!(i.parent(), o.parent());
            let attempt = i.parent().unwrap();
            assert_eq!(
                attempt.parent(),
                Some(undistortion_root(&paths, scope).as_path())
            );
            let id = attempt.file_name().unwrap().to_str().unwrap();
            assert_eq!(id.len(), UNDISTORTION_ATTEMPT_LEN);
            assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
        }
        assert_ne!(input, next_input);
        assert_ne!(output, next_output);
        assert!(std::fs::read_dir(&next_output).unwrap().next().is_none());
        assert_eq!(
            std::fs::read(output.join("partial")).unwrap(),
            b"first attempt"
        );
        assert_eq!(std::fs::read(old.join("partial")).unwrap(), b"legacy");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn conversion_workspace_rejects_redirected_root() {
        let temp = tempfile::tempdir().unwrap();
        let paths = ProjectPaths::existing(uuid::Uuid::nil(), temp.path().join("project"));
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(&paths.work).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, paths.work.join("ud")).unwrap();
        assert!(undistortion_workspace(&paths, UndistortionScope::Base)
            .await
            .is_err());
        assert!(std::fs::read_dir(outside).unwrap().next().is_none());
    }

    #[test]
    fn projection_subsets_reuse_authority_without_changing_model_bytes_or_source_identity() {
        for mixed in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let input = crate::reconstruction::direct_input::tests::fixture(root.path(), mixed);
            let source_identity = super::super::gps_runner::model_identity(&input.model).unwrap();
            let authority = read_model(&input.model).unwrap();
            let source_tracks = authority
                .points
                .iter()
                .map(|point| point.track.clone())
                .collect::<Vec<_>>();
            let source_image_count = authority.images.len();
            for erp in [false, true] {
                let mut previous = read_model(&input.model).unwrap();
                prune(&mut previous, |camera| (camera.model_id == 17) == erp);
                let reused = training_model_subset(&authority, erp);
                assert_eq!(reused.images.len(), previous.images.len());
                assert_eq!(reused.cameras.len(), previous.cameras.len());
                assert_eq!(reused.points.len(), previous.points.len());
                if reused.images.is_empty() {
                    continue;
                }
                let expected_root = root.path().join(format!("reparsed-{erp}"));
                let reused_root = root.path().join(format!("reused-{erp}"));
                previous.write(&expected_root).unwrap();
                reused.write(&reused_root).unwrap();
                assert_eq!(
                    super::super::gps_runner::model_identity(&expected_root).unwrap(),
                    super::super::gps_runner::model_identity(&reused_root).unwrap(),
                );
            }
            assert_eq!(authority.images.len(), source_image_count);
            assert_eq!(
                authority
                    .points
                    .iter()
                    .map(|point| point.track.clone())
                    .collect::<Vec<_>>(),
                source_tracks
            );
            assert_eq!(
                super::super::gps_runner::model_identity(&input.model).unwrap(),
                source_identity
            );
        }
    }

    #[test]
    fn rebuilt_identical_pixels_keep_the_recipe_identity_but_changed_pixels_do_not() {
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("original.png");
        let b = root.path().join("rebuilt.png");
        std::fs::write(&a, b"same saved image bytes").unwrap();
        std::fs::copy(&a, &b).unwrap();
        let token = tokio_util::sync::CancellationToken::new();
        let original = registered_pixel_identity(vec![("frame.png".into(), a)], &token).unwrap();
        assert_eq!(
            original,
            registered_pixel_identity(vec![("frame.png".into(), b.clone())], &token).unwrap()
        );
        std::fs::write(&b, b"changed pixels").unwrap();
        assert_ne!(
            original,
            registered_pixel_identity(vec![("frame.png".into(), b)], &token).unwrap()
        );
        token.cancel();
        assert!(matches!(
            registered_pixel_identity(
                vec![("frame.png".into(), root.path().join("original.png"))],
                &token
            ),
            Err(SplatError::Cancelled)
        ));
    }

    #[test]
    fn registered_dimensions_ignore_unused_cameras_and_follow_the_final_conversion() {
        let root = tempfile::tempdir().unwrap();
        let input = crate::reconstruction::direct_input::tests::fixture(root.path(), false);
        let authority = read_model(&input.model).unwrap();
        let mut derived = training_model_subset(&authority, false);
        let mut unused = derived.cameras[0].clone();
        unused.id = 999;
        unused.width = 16000;
        unused.height = 9000;
        derived.cameras.push(unused);
        // Geometry/undistortion can change the actual registered pixel raster.
        for camera in derived.cameras.iter_mut().filter(|c| c.id != 999) {
            camera.width = 2000;
            camera.height = 1500;
        }
        assert_eq!(
            registered_training_dimensions(&authority, &derived).unwrap(),
            RegisteredTrainingDimensions {
                ordinary_max_edge: Some(2000),
                erp_max_edge: None,
            }
        );
        // Renaming an ordinary view cannot turn it into an unrestricted
        // panorama face, even when it resembles a generated face name.
        derived.images[0].pose.name = "erp/unexpected.png".into();
        assert!(registered_training_dimensions(&authority, &derived).is_err());
    }

    fn fixture_paths(root: &Path) -> (ProjectPaths, crate::pipeline::inputs::ColmapInput) {
        let input = crate::reconstruction::direct_input::tests::fixture(root, false);
        let paths = ProjectPaths::existing(uuid::Uuid::new_v4(), root.join("project"));
        for path in [&paths.frames, &paths.logs, &paths.brush] {
            std::fs::create_dir_all(path).unwrap();
        }
        for name in ["normal.png", "second.png"] {
            std::fs::copy(input.images.join(name), paths.frames.join(name)).unwrap();
        }
        (paths, input)
    }

    #[test]
    fn strict_undistortion_preserves_background_alpha_even_inside_ignore_region() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source.png");
        let dest = temp.path().join("derived.png");
        let image =
            image::RgbaImage::from_fn(32, 32, |x, y| image::Rgba([x as u8, y as u8, 100, 96]));
        image.save(&source).unwrap();
        image.save(&dest).unwrap();
        let foreground =
            image::GrayImage::from_fn(32, 32, |x, _| image::Luma([if x < 16 { 0 } else { 255 }]));
        let camera = ColmapCamera {
            id: 1,
            model_id: 1,
            model: "PINHOLE".into(),
            width: 32,
            height: 32,
            params: vec![32., 32., 16., 16.],
        };
        let mask = save_reprojected_foreground(
            &source,
            &dest,
            &camera,
            &camera,
            &foreground,
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(mask.get_pixel(4, 4)[0], 0);
        assert_eq!(mask.get_pixel(24, 4)[0], 255);
        let derived = image::open(dest).unwrap().to_rgba8();
        assert_eq!(derived.get_pixel(4, 4), image.get_pixel(4, 4));
        assert_eq!(derived.get_pixel(24, 4), image.get_pixel(24, 4));
    }

    #[tokio::test]
    async fn explicit_masks_bind_actual_native_and_erp_dataset_budget_and_moge_pixels() {
        use crate::pipeline::training_masks;
        use crate::pipeline::{
            inputs::{GenerationInputs, InputCheckpoint, SourceCheckpoint},
            material_masks::{PreparedMaskSet, ViewMask, ViewMasks},
        };
        use crate::video::panorama::VideoProjection;
        use image::GenericImageView;
        for erp in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let input = direct_input::tests::fixture(temp.path(), erp);
            let paths = ProjectPaths::existing(uuid::Uuid::new_v4(), temp.path().join("project"));
            std::fs::create_dir_all(&paths.logs).unwrap();
            let runner = PipelineRunner::new(
                default_engine_paths(Some(temp.path().join("no-engines"))),
                |_| {},
            );
            let cancel = runner.process_manager.child_token();
            let authority = paths.colmap.join("authoritative");
            read_model(&input.model).unwrap().write(&authority).unwrap();
            let original = super::super::gps_runner::model_identity(&authority).unwrap();
            let mut receipt = PreparedMaskSet {
                binding: "frozen-test".into(),
                views: Default::default(),
            };
            for name in ["normal.png", "second.png"] {
                let source = input.images.join(name);
                let dims = image::image_dimensions(&source).unwrap();
                let mask = temp.path().join(format!("{name}.gray.png"));
                image::GrayImage::from_fn(dims.0, dims.1, |x, _| {
                    image::Luma([
                        if (name == "normal.png" && x >= 38)
                            || (name == "second.png" && erp && (60..96).contains(&x))
                            || (name == "second.png" && !erp)
                        {
                            255
                        } else {
                            0
                        },
                    ])
                })
                .save(&mask)
                .unwrap();
                let roles = ViewMasks {
                    background: (name == "normal.png").then_some(ViewMask::SourceAlpha),
                    foreground: Some(ViewMask::External(mask)),
                };
                let view = material_masks::prepare_view(
                    &paths.work,
                    name,
                    &source,
                    &roles,
                    None,
                    false,
                    &cancel,
                )
                .unwrap();
                receipt.views.insert(name.to_owned(), view);
            }
            let mut checkpoint = InputCheckpoint::new(GenerationInputs::Colmap {
                input: input.clone(),
            });
            checkpoint
                .mask_bindings
                .insert("fixture".into(), receipt.binding.clone());
            checkpoint.sources.push(SourceCheckpoint {
                id: "fixture".into(),
                identity: "fixture".into(),
                mask_preparation: Some(Box::new(receipt)),
                feature_mask_names: None,
                ordinary_image_preparation_version: None,
                camera_ids: vec![],
                camera_assignment: None,
                projection: VideoProjection::Perspective,
                names: vec!["normal.png".into(), "second.png".into()],
                originals: vec![],
                video: None,
                image_sequence: None,
                dimensions: vec![],
                working_dimensions: None,
                frames: None,
                panorama_records: vec![],
                adopted: 2,
                bridge_frames: vec![],
            });
            let mut state = PipelineStateFile::created(Quality::Fast);
            state.inputs = Some(checkpoint);
            std::fs::write(&paths.state, serde_json::to_vec(&state).unwrap()).unwrap();
            let records = [crate::pipeline::reshoot::PanoramaFrameRecord {
                prepared_name: "second.png".into(),
                batch_id: "fixture".into(),
                source_name: "second.png".into(),
                source_sha256: String::new(),
                orientation: Some(1),
                source_index: 0,
                timestamp_seconds: None,
                pts: None,
            }];
            let order = ["normal.png".into(), "second.png".into()];
            let dataset = runner
                .prepare_input_dataset(
                    &paths,
                    &authority,
                    Quality::Fast,
                    &records,
                    &order,
                    Some(true),
                    DatasetReuse::Normal,
                    UndistortionScope::Base,
                )
                .await
                .unwrap();
            let manifest = training_masks::verified_manifest(&dataset.path, &cancel)
                .unwrap()
                .unwrap();
            let model = read_model(&dataset.path.join("sparse/0")).unwrap();
            assert_eq!(
                model
                    .images
                    .iter()
                    .find(|view| view.pose.name == "normal.png")
                    .unwrap()
                    .observations[0]
                    .point,
                None
            );
            assert_eq!(
                super::super::gps_runner::model_identity(&authority).unwrap(),
                original
            );
            assert!(manifest.foreground.contains_key("normal.png"));
            let normal = image::open(dataset.path.join("images/normal.png")).unwrap();
            assert_eq!(normal.get_pixel(8, 8)[3], 0);
            assert_eq!(normal.get_pixel(20, 8)[3], 255); // foreground does NOT erase background alpha
            let budget = crate::pipeline::splat_budget::calculate_current(
                &crate::pipeline::splat_budget::BudgetInput {
                    project: paths.project.clone(),
                    authority: authority.clone(),
                    dataset: dataset.path.clone(),
                    has_erp: erp,
                    quality: Quality::Fast,
                    max_resolution: 64,
                    proven_opaque: false,
                    external_input: false,
                    memory_mib: Some(8192),
                },
                &cancel,
            )
            .unwrap();
            if erp {
                assert!(!manifest.excluded.is_empty());
                assert_eq!(model.images.len() + manifest.excluded.len(), 7);
                assert!(budget.current.unwrap().excluded_erp_faces > 0);
            } else {
                assert_eq!(budget.effective_pixels, (26 + 64) * 48);
                assert_eq!((budget.tracked_points, budget.observations), (1, 1));
                assert!(!image::open(dataset.path.join("images/second.png"))
                    .unwrap()
                    .color()
                    .has_alpha());
            }
            let views = crate::reconstruction::geometry::views(&model).unwrap();
            let moge =
                training_masks::moge_inputs(&dataset.path, &views, 64, true, &cancel).unwrap();
            let sanitized = image::open(moge.root.join("normal.png"))
                .unwrap()
                .to_rgba8();
            assert_eq!(sanitized.get_pixel(20, 8).0, [0; 4]);
            assert_eq!(sanitized.get_pixel(50, 8)[3], 255);
            assert_eq!(
                training_masks::moge_inputs(&dataset.path, &views, 64, false, &cancel)
                    .unwrap()
                    .images,
                moge.images
            );
            let reused = runner
                .prepare_input_dataset(
                    &paths,
                    &authority,
                    Quality::Fast,
                    &records,
                    &order,
                    Some(true),
                    DatasetReuse::Frozen,
                    UndistortionScope::Base,
                )
                .await
                .unwrap();
            assert_eq!(reused.mask_training, dataset.mask_training);
            std::fs::remove_file(dataset.path.join("foreground_masks/normal.png.png")).unwrap();
            assert!(training_masks::verified_manifest(&dataset.path, &cancel).is_err());
        }
    }

    #[tokio::test]
    async fn native_colmap_models_reuse_rgba_without_undistortion() {
        for (id, name, params) in [
            (0, "SIMPLE_PINHOLE", vec![50., 32., 24.]),
            (1, "PINHOLE", vec![50., 51., 32., 24.]),
            (2, "SIMPLE_RADIAL", vec![50., 32., 24., 0.1]),
            (3, "RADIAL", vec![50., 32., 24., 0.1, -0.02]),
            (
                4,
                "OPENCV",
                vec![50., 51., 32., 24., 0.1, -0.02, 0.01, -0.01],
            ),
            (
                6,
                "FULL_OPENCV",
                vec![
                    50., 51., 32., 24., 0.1, -0.02, 0.01, -0.01, 0.003, 0.004, 0.005, 0.006,
                ],
            ),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let (paths, input) = fixture_paths(temp.path());
            let mut model = read_model(&input.model).unwrap();
            model.cameras[0].model_id = id;
            model.cameras[0].model = name.into();
            model.cameras[0].params = params.clone();
            model.write(&input.model).unwrap();
            let source = std::fs::read(paths.frames.join("normal.png")).unwrap();
            let events = Arc::new(std::sync::Mutex::new(Vec::new()));
            let captured = events.clone();
            let runner = PipelineRunner::new(
                default_engine_paths(Some(temp.path().join("no-engines"))),
                move |event| {
                    captured.lock().unwrap().push(event);
                },
            );
            let dataset = runner
                .input_dataset_with_native_runtime(
                    &paths,
                    &input.model,
                    Quality::Fast,
                    &[],
                    &["normal.png".into(), "second.png".into()],
                    true,
                )
                .await
                .unwrap();
            assert_eq!(dataset.derivation_version, DATASET_DERIVATION_VERSION);
            assert!(!dataset.has_erp);
            assert!(!paths.logs.join("undistort.log").exists());
            assert_eq!(
                std::fs::read(dataset.path.join("images/normal.png")).unwrap(),
                source
            );
            let result = read_model(&dataset.path.join("sparse/0")).unwrap();
            assert_eq!(result.cameras[0].model_id, id);
            assert_eq!(result.cameras[0].params, params);
            assert_eq!(result.points[0].xyz, model.points[0].xyz);
            assert_eq!(result.points[0].track, model.points[0].track);
            assert_eq!(
                result.images[0].observations[0].x,
                model.images[0].observations[0].x
            );
            assert_eq!(result.images[0].pose.qvec, model.images[0].pose.qvec);
            assert_eq!(result.images[0].pose.tvec, model.images[0].pose.tvec);
            let events = events.lock().unwrap();
            assert!(events.iter().any(|e| e.message == "正在准备训练图片 0/2"));
            assert!(events.iter().any(|e| e.message == "正在准备训练图片 2/2"));
            assert!(events.iter().all(|e| !e.message.contains("全景")));
        }
    }

    #[tokio::test]
    async fn moge_base_checks_pixels_after_restart_even_with_unchanged_file_size_and_time() {
        let temp = tempfile::tempdir().unwrap();
        let (paths, input) = fixture_paths(temp.path());
        let model = paths.colmap.join("authoritative");
        read_model(&input.model).unwrap().write(&model).unwrap();
        let runner = PipelineRunner::new(
            default_engine_paths(Some(temp.path().join("no-engines"))),
            |_| {},
        );
        let order = ["normal.png".into(), "second.png".into()];
        let dataset = runner
            .prepare_input_dataset(
                &paths,
                &model,
                Quality::Fast,
                &[],
                &order,
                Some(true),
                DatasetReuse::Normal,
                UndistortionScope::Base,
            )
            .await
            .unwrap();
        let cancel = runner.process_manager.child_token();
        verify_moge_base_pixels(&paths, &cancel).unwrap();
        let target = dataset.path.join("images/normal.png");
        let source = paths.frames.join("normal.png");
        let original = std::fs::read(&target).unwrap();
        let modified = std::fs::metadata(&target).unwrap().modified().unwrap();
        // Break the hard link so the registered source remains unchanged.
        std::fs::remove_file(&target).unwrap();
        let mut different = original.clone();
        let last = different.len() - 1;
        different[last] ^= 1;
        std::fs::write(&target, different).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&target)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_eq!(std::fs::read(source).unwrap(), original);
        assert!(verify_moge_base_pixels(&paths, &cancel).is_err());
        let signature = dataset.path.join("inputs-dataset.json");
        let (_, saved): (String, Dataset) =
            serde_json::from_slice(&std::fs::read(&signature).unwrap()).unwrap();
        let weak = serde_json::to_vec(&("unbound-legacy-key", saved)).unwrap();
        std::fs::write(&signature, &weak).unwrap();
        assert!(runner
            .prepare_input_dataset(
                &paths,
                &model,
                Quality::Fast,
                &[],
                &order,
                Some(true),
                DatasetReuse::Frozen,
                UndistortionScope::Base,
            )
            .await
            .is_err());
        assert_eq!(std::fs::read(signature).unwrap(), weak);
    }

    #[tokio::test]
    async fn moge_first_binding_recovers_legacy_erp_pixels_without_changing_sfm() {
        let temp = tempfile::tempdir().unwrap();
        let input = crate::reconstruction::direct_input::tests::fixture(temp.path(), true);
        let paths = ProjectPaths::existing(uuid::Uuid::new_v4(), temp.path().join("project"));
        std::fs::create_dir_all(&paths.frames).unwrap();
        for name in ["normal.png", "second.png"] {
            std::fs::copy(input.images.join(name), paths.frames.join(name)).unwrap();
        }
        let authority = paths.colmap.join("authoritative");
        read_model(&input.model).unwrap().write(&authority).unwrap();
        let original_model = super::super::gps_runner::model_identity(&authority).unwrap();
        let runner = PipelineRunner::new(
            default_engine_paths(Some(temp.path().join("no-engines"))),
            |_| {},
        );
        let order = ["second.png".into(), "normal.png".into()];
        let records = [crate::pipeline::reshoot::PanoramaFrameRecord {
            prepared_name: "second.png".into(),
            batch_id: "erp".into(),
            source_name: "second.png".into(),
            source_sha256: String::new(),
            orientation: Some(1),
            source_index: 0,
            timestamp_seconds: None,
            pts: None,
        }];
        let prepare = |reuse| {
            runner.prepare_input_dataset(
                &paths,
                &authority,
                Quality::Fast,
                &records,
                &order,
                Some(true),
                reuse,
                UndistortionScope::Base,
            )
        };
        let original = prepare(DatasetReuse::Normal).await.unwrap();
        let cancel = runner.process_manager.child_token();
        let signature = original.path.join("inputs-dataset.json");
        let source_identity =
            model_pixel_identity(&read_model(&authority).unwrap(), &paths.frames, &cancel).unwrap();
        let (key, mut legacy): (String, Dataset) =
            serde_json::from_slice(&std::fs::read(&signature).unwrap()).unwrap();
        assert!(legacy.output_pixel_identity.take().is_some());
        let original_signature = serde_json::to_vec(&(&key, &legacy)).unwrap();
        std::fs::write(&signature, &original_signature).unwrap();
        // A frozen recipe must still reject this old weak raster evidence.
        assert!(verify_moge_base_pixels(&paths, &cancel).is_err());
        assert_eq!(std::fs::read(&signature).unwrap(), original_signature);

        // Before the first probe binding, recover the disposable derived views
        // through normal preparation, rather than sealing old unproven bytes.
        let rebuilt = prepare(DatasetReuse::FirstMogeBinding).await.unwrap();
        assert_eq!(
            rebuilt.registered_dimensions,
            original.registered_dimensions
        );
        assert_eq!(rebuilt.reference, original.reference);
        assert!(rebuilt.output_pixel_identity.is_some());
        verify_moge_base_pixels(&paths, &cancel).unwrap();
        let archived = std::fs::read_dir(&rebuilt.path)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("inputs-dataset.previous-")
            })
            .unwrap();
        assert_eq!(std::fs::read(archived).unwrap(), original_signature);
        assert_eq!(
            super::super::gps_runner::model_identity(&authority).unwrap(),
            original_model
        );
        assert_eq!(
            model_pixel_identity(&read_model(&authority).unwrap(), &paths.frames, &cancel).unwrap(),
            source_identity
        );
        assert!(!paths.logs.join("undistort.log").exists());
        let new_signature = std::fs::read(&signature).unwrap();
        prepare(DatasetReuse::FirstMogeBinding).await.unwrap();
        assert_eq!(std::fs::read(&signature).unwrap(), new_signature);
    }

    #[tokio::test]
    async fn legacy_complete_dataset_is_reused_but_partial_dataset_is_rebuilt() {
        let temp = tempfile::tempdir().unwrap();
        let (paths, input) = fixture_paths(temp.path());
        let runner = PipelineRunner::new(
            default_engine_paths(Some(temp.path().join("no-engines"))),
            |_| {},
        );
        let order = ["normal.png".into(), "second.png".into()];
        let dataset = runner
            .input_dataset_with_native_runtime(
                &paths,
                &input.model,
                Quality::Fast,
                &[],
                &order,
                true,
            )
            .await
            .unwrap();
        let signature = dataset.path.join("inputs-dataset.json");
        let (_, mut saved): (String, Dataset) =
            serde_json::from_slice(&std::fs::read(&signature).unwrap()).unwrap();
        let legacy_key = serde_json::to_string(&(
            super::super::gps_runner::model_identity(&input.model).unwrap(),
            crate::pipeline::inputs::InputSource::Images {
                paths: read_model(&input.model)
                    .unwrap()
                    .images
                    .iter()
                    .map(|image| paths.frames.join(&image.pose.name))
                    .collect(),
            }
            .identity()
            .unwrap(),
            &order,
            Quality::Fast,
            crate::video::panorama::CONVERSION_VERSION,
        ))
        .unwrap();
        saved.derivation_version = 0;
        std::fs::write(
            &signature,
            serde_json::to_vec(&(legacy_key, &saved)).unwrap(),
        )
        .unwrap();
        let weak_signature = std::fs::read(&signature).unwrap();
        assert!(runner
            .prepare_input_dataset(
                &paths,
                &input.model,
                Quality::Fast,
                &[],
                &order,
                Some(false),
                DatasetReuse::Frozen,
                UndistortionScope::Base,
            )
            .await
            .is_err());
        assert_eq!(std::fs::read(&signature).unwrap(), weak_signature);
        let reused = runner
            .input_dataset_with_native_runtime(
                &paths,
                &input.model,
                Quality::Fast,
                &[],
                &order,
                false,
            )
            .await
            .unwrap();
        assert_eq!(reused.derivation_version, 0);
        let before = std::fs::read(paths.frames.join("normal.png")).unwrap();
        std::fs::remove_file(dataset.path.join("images/second.png")).unwrap();
        let rebuilt = runner
            .input_dataset_with_native_runtime(
                &paths,
                &input.model,
                Quality::Fast,
                &[],
                &order,
                true,
            )
            .await
            .unwrap();
        assert_eq!(rebuilt.derivation_version, DATASET_DERIVATION_VERSION);
        assert_eq!(
            std::fs::read(paths.frames.join("normal.png")).unwrap(),
            before
        );
        assert!(dataset.path.join("images/second.png").is_file());
    }

    #[tokio::test]
    async fn native_dataset_rejects_mismatched_dimensions_and_cancellation() {
        let temp = tempfile::tempdir().unwrap();
        let (paths, input) = fixture_paths(temp.path());
        let runner = PipelineRunner::new(
            default_engine_paths(Some(temp.path().join("no-engines"))),
            |_| {},
        );
        image::RgbaImage::new(32, 48)
            .save(paths.frames.join("normal.png"))
            .unwrap();
        assert!(runner
            .input_dataset_with_native_runtime(
                &paths,
                &input.model,
                Quality::Fast,
                &[],
                &["normal.png".into()],
                true
            )
            .await
            .is_err());
        assert!(!paths.brush.join("dataset/inputs-dataset.json").exists());
        runner.process_manager.cancel();
        assert!(matches!(
            runner
                .input_dataset_with_native_runtime(
                    &paths,
                    &input.model,
                    Quality::Fast,
                    &[],
                    &["normal.png".into()],
                    true
                )
                .await,
            Err(SplatError::Cancelled)
        ));
    }

    #[tokio::test]
    async fn dataset_cache_rejects_missing_model_image_and_reference() {
        let temp = tempfile::tempdir().unwrap();
        let (paths, input) = fixture_paths(temp.path());
        let runner = PipelineRunner::new(
            default_engine_paths(Some(temp.path().join("no-engines"))),
            |_| {},
        );
        let order = ["normal.png".into(), "second.png".into()];
        let dataset = runner
            .input_dataset_with_native_runtime(
                &paths,
                &input.model,
                Quality::Fast,
                &[],
                &order,
                true,
            )
            .await
            .unwrap();
        let sparse = dataset.path.join("sparse/0");
        let mut damaged = read_model(&sparse).unwrap();
        let removed = damaged.images.pop().unwrap().pose.id;
        for point in &mut damaged.points {
            point.track.retain(|(image, _)| *image != removed);
        }
        damaged.write(&sparse).unwrap();
        runner
            .input_dataset_with_native_runtime(
                &paths,
                &input.model,
                Quality::Fast,
                &[],
                &order,
                true,
            )
            .await
            .unwrap();
        assert_eq!(read_model(&sparse).unwrap().images.len(), 2);
        let signature = dataset.path.join("inputs-dataset.json");
        let (key, mut saved): (String, Dataset) =
            serde_json::from_slice(&std::fs::read(&signature).unwrap()).unwrap();
        saved.reference = "missing.png".into();
        std::fs::write(&signature, serde_json::to_vec(&(key, saved)).unwrap()).unwrap();
        let repaired = runner
            .input_dataset_with_native_runtime(
                &paths,
                &input.model,
                Quality::Fast,
                &[],
                &order,
                true,
            )
            .await
            .unwrap();
        assert_eq!(repaired.reference, "normal.png");
    }

    #[tokio::test]
    #[cfg(target_os = "windows")]
    #[ignore = "Read-only 251-frame toyWithMask preparation benchmark; isolated derived files, no SfM or Brush training"]
    async fn native_toy_mask_training_preparation_benchmark() {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf();
        let source = PathBuf::from(r"E:\GaussianSplatting\test\20261104-230239_toyWithMask");
        let authority = source.join("work/colmap/authoritative");
        let model = read_model(&authority).unwrap();
        assert_eq!(
            model.images.len(),
            251,
            "The benchmark must use the inspected source project"
        );
        let engines = default_engine_paths(Some(repo.join("engines")));
        assert!(brush::supports_native_colmap(&engines.brush, 2));
        let temporary_parent = repo.join(".tmp/training-preparation-validation");
        std::fs::create_dir_all(&temporary_parent).unwrap();
        let temporary = tempfile::Builder::new()
            .prefix("native-toy-")
            .tempdir_in(&temporary_parent)
            .unwrap();
        let paths = ProjectPaths::existing(uuid::Uuid::new_v4(), temporary.path().join("project"));
        for path in [&paths.frames, &paths.logs, &paths.brush] {
            std::fs::create_dir_all(path).unwrap();
        }
        let mut before = vec![];
        let mut order = vec![];
        for image in &model.images {
            let name = &image.pose.name;
            let original = source.join("work/frames").join(name);
            before.push((original.clone(), panorama::fingerprint(&original).unwrap()));
            order.push(name.clone());
            // Source projects outside the workspace are read-only. Copy the
            // fixture snapshot without creating another link to their inode.
            std::fs::copy(original, paths.frames.join(name)).unwrap();
        }
        for path in crate::reconstruction::colmap_model::reusable_model_files(&authority).unwrap() {
            before.push((path.clone(), panorama::fingerprint(&path).unwrap()));
        }
        let database = source.join("work/colmap/database.db");
        before.push((database.clone(), panorama::fingerprint(&database).unwrap()));
        let runner = PipelineRunner::new(engines, |_| {});
        let started = Instant::now();
        let dataset = runner
            .input_dataset(&paths, &authority, Quality::Fast, &[], &order)
            .await
            .unwrap();
        let prepare_ms = started.elapsed().as_millis();
        assert!(!dataset.has_erp);
        assert!(!paths.logs.join("undistort.log").exists());
        for image in &model.images {
            let original = source.join("work/frames").join(&image.pose.name);
            let derived = dataset.path.join("images").join(&image.pose.name);
            assert_eq!(
                panorama::fingerprint(&original).unwrap(),
                panorama::fingerprint(&derived).unwrap()
            );
        }
        let started = Instant::now();
        let cached = runner
            .input_dataset(&paths, &authority, Quality::Fast, &[], &order)
            .await
            .unwrap();
        let cache_ms = started.elapsed().as_millis();
        assert_eq!(cached.reference, dataset.reference);
        for (path, hash) in before {
            assert_eq!(
                panorama::fingerprint(&path).unwrap(),
                hash,
                "Source input changed"
            );
        }
        let proof = serde_json::json!({
            "registeredImages": model.images.len(), "preparationMs": prepare_ms,
            "cachedPreparationMs": cache_ms, "undistorterExecuted": false,
            "alphaReencoded": false, "sourceHashesUnchanged": true,
            "sfmExecuted": false, "brushExecuted": false,
            "historicalSerialAlphaPreparationMs": 189294,
            "historicalTimingIncludesOnlyImageGeneration": true,
        });
        println!("{proof}");
        std::fs::write(
            temporary_parent.join("native-toy-251.json"),
            serde_json::to_vec_pretty(&proof).unwrap(),
        )
        .unwrap();
    }
    #[tokio::test]
    async fn mixed_native_dataset_preserves_world_points_alpha_and_reference() {
        let root = tempfile::tempdir().unwrap();
        let input = crate::reconstruction::direct_input::tests::fixture(root.path(), true);
        let paths = ProjectPaths::existing(uuid::Uuid::new_v4(), root.path().join("project"));
        for p in [&paths.frames, &paths.logs, &paths.brush] {
            std::fs::create_dir_all(p).unwrap();
        }
        let mut hashes = vec![];
        for name in ["normal.png", "second.png"] {
            let source = input.images.join(name);
            hashes.push((
                source.clone(),
                crate::video::panorama::fingerprint(&source).unwrap(),
            ));
            std::fs::copy(source, paths.frames.join(name)).unwrap();
        }
        let events = Arc::new(std::sync::Mutex::new(vec![]));
        let capture = events.clone();
        let runner = PipelineRunner::new(
            default_engine_paths(Some(root.path().join("no-engines"))),
            move |e| capture.lock().unwrap().push(e),
        );
        let records = vec![crate::pipeline::reshoot::PanoramaFrameRecord {
            prepared_name: "second.png".into(),
            batch_id: "erp".into(),
            source_name: "second.png".into(),
            source_sha256: String::new(),
            orientation: Some(1),
            source_index: 0,
            timestamp_seconds: None,
            pts: None,
        }];
        let dataset = runner
            .input_dataset_with_native_runtime(
                &paths,
                &input.model,
                Quality::Fast,
                &records,
                &["second.png".into(), "normal.png".into()],
                true,
            )
            .await
            .unwrap();
        assert!(dataset.has_erp);
        assert!(dataset.reference.ends_with("front.png"));
        assert_eq!(
            dataset.registered_dimensions,
            RegisteredTrainingDimensions {
                ordinary_max_edge: Some(64),
                erp_max_edge: Some(32),
            }
        );
        let model = read_model(&dataset.path.join("sparse/0")).unwrap();
        assert_eq!(model.images.len(), 7);
        assert_eq!(model.points[0].xyz, [0., 0., 5.]);
        assert_eq!(model.points[0].track.len(), 1);
        let result = image::open(dataset.path.join("images/normal.png"))
            .unwrap()
            .to_rgba8();
        assert_eq!(result.get_pixel(0, 24)[3], 0);
        assert_eq!(result.get_pixel(32, 24)[3], 255);
        assert!(events
            .lock()
            .unwrap()
            .iter()
            .all(|e| e.stage == PipelineStage::TrainingSplats));
        assert!(!paths.logs.join("colmap.log").exists());
        assert!(!paths.logs.join("undistort.log").exists());
        let signature = dataset.path.join("inputs-dataset.json");
        let before = std::fs::metadata(&signature).unwrap().modified().unwrap();
        let cached = runner
            .input_dataset_with_native_runtime(
                &paths,
                &input.model,
                Quality::Fast,
                &records,
                &["second.png".into(), "normal.png".into()],
                true,
            )
            .await
            .unwrap();
        assert_eq!(cached.reference, dataset.reference);
        assert_eq!(cached.registered_dimensions, dataset.registered_dimensions);
        assert_eq!(
            std::fs::metadata(&signature).unwrap().modified().unwrap(),
            before
        );
        for (path, hash) in hashes {
            assert_eq!(crate::video::panorama::fingerprint(&path).unwrap(), hash);
        }
    }

    #[tokio::test]
    #[ignore = "Bundled COLMAP compatibility conversion of two synthetic images; no features, matching, Mapper or Brush training"]
    async fn native_compatibility_undistortion_preserves_alpha_and_source_files() {
        let temporary = tempfile::tempdir().unwrap();
        let (paths, input) = fixture_paths(temporary.path());
        let mut authority = read_model(&input.model).unwrap();
        authority.cameras[0].model_id = 2;
        authority.cameras[0].model = "SIMPLE_RADIAL".into();
        authority.cameras[0].params = vec![50., 32., 24., 0.08];
        authority.write(&input.model).unwrap();
        let mut hashes = vec![];
        for name in ["normal.png", "second.png"] {
            for root in [&paths.frames, &input.images] {
                let path = root.join(name);
                hashes.push((path.clone(), panorama::fingerprint(&path).unwrap()));
            }
        }
        for path in crate::reconstruction::colmap_model::reusable_model_files(&input.model).unwrap()
        {
            hashes.push((path.clone(), panorama::fingerprint(&path).unwrap()));
        }
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf();
        let events = Arc::new(std::sync::Mutex::new(vec![]));
        let capture = events.clone();
        let runner = PipelineRunner::new(
            default_engine_paths(Some(repo.join("engines"))),
            move |event| {
                capture.lock().unwrap().push(event);
            },
        );
        let dataset = runner
            .input_dataset_with_native_runtime(
                &paths,
                &input.model,
                Quality::Fast,
                &[],
                &["normal.png".into(), "second.png".into()],
                false,
            )
            .await
            .unwrap();
        assert!(!dataset.has_erp);
        assert_eq!(dataset.reference, "normal.png");
        assert!(paths.logs.join("undistort.log").is_file());
        assert!(!paths.logs.join("colmap.log").exists());
        assert!(!paths.logs.join("brush.log").exists());
        let derived = read_model(&dataset.path.join("sparse/0")).unwrap();
        assert_eq!(derived.images.len(), 2);
        assert_eq!(derived.points[0].xyz, authority.points[0].xyz);
        assert!(derived.cameras.iter().all(|camera| camera.model_id == 1));
        for image in &derived.images {
            let camera = derived
                .cameras
                .iter()
                .find(|camera| camera.id == image.pose.camera_id)
                .unwrap();
            let pixels = image::open(dataset.path.join("images").join(&image.pose.name)).unwrap();
            assert_eq!(
                (u64::from(pixels.width()), u64::from(pixels.height())),
                (camera.width, camera.height)
            );
            if image.pose.name == "normal.png" {
                assert!(pixels.color().has_alpha());
                let rgba = pixels.to_rgba8();
                assert!(rgba.pixels().any(|pixel| pixel[3] == 0));
                assert!(rgba.pixels().any(|pixel| pixel[3] == 255));
                assert_eq!(rgba.get_pixel(rgba.width() / 2, rgba.height() / 2)[3], 255);
            }
            let original = authority
                .images
                .iter()
                .find(|original| original.pose.id == image.pose.id)
                .unwrap();
            assert_eq!(image.pose.qvec, original.pose.qvec);
            assert_eq!(image.pose.tvec, original.pose.tvec);
        }
        assert!(events
            .lock()
            .unwrap()
            .iter()
            .all(|event| event.stage == PipelineStage::TrainingSplats));
        for (path, hash) in hashes {
            assert_eq!(
                panorama::fingerprint(&path).unwrap(),
                hash,
                "Compatibility conversion modified source input"
            );
        }
        let signature = dataset.path.join("inputs-dataset.json");
        let before = std::fs::metadata(&signature).unwrap().modified().unwrap();
        let cached = runner
            .input_dataset_with_native_runtime(
                &paths,
                &input.model,
                Quality::Fast,
                &[],
                &["normal.png".into(), "second.png".into()],
                false,
            )
            .await
            .unwrap();
        assert_eq!(cached.reference, dataset.reference);
        assert_eq!(
            std::fs::metadata(&signature).unwrap().modified().unwrap(),
            before
        );
    }

    #[tokio::test]
    #[ignore = "Bundled COLMAP compatibility conversion of two synthetic images with a linked invalid projection; no SfM or Brush training"]
    async fn native_compatibility_undistortion_repairs_linked_projection_without_losing_points() {
        use crate::reconstruction::direct_input::{Observation, Point};

        let temp = tempfile::tempdir().unwrap();
        let (paths, input) = fixture_paths(temp.path());
        let mut authority = read_model(&input.model).unwrap();
        authority.cameras[0].model_id = 2;
        authority.cameras[0].model = "SIMPLE_RADIAL".into();
        authority.cameras[0].params = vec![50., 32., 24., 0.08];
        // The finite but unprojectable pixel reproduces COLMAP's linked NaN
        // conversion without starting reconstruction or changing source data.
        authority.images[0].observations.extend([
            Observation {
                x: 1e120,
                y: 24.,
                point: Some(101),
            },
            Observation {
                x: 1e120,
                y: 24.,
                point: None,
            },
        ]);
        authority.images[1].pose.tvec = [-1., 0., 0.];
        authority.images[1].observations[0].x = 22.;
        authority.points.extend([
            Point {
                id: 101,
                xyz: [0., 1., 5.],
                rgb: [23, 45, 67],
                error: 0.,
                track: vec![(42, 1)],
            },
            Point {
                id: 102,
                xyz: [0., 2., 5.],
                rgb: [12, 23, 34],
                error: 0.,
                track: vec![],
            },
        ]);
        authority.validate().unwrap();
        authority.write(&input.model).unwrap();
        let cancel = CancellationToken::new();
        let source_identity = derived_model_identity(&input.model, &cancel).unwrap();
        let source_pixels = model_pixel_identity(&authority, &paths.frames, &cancel).unwrap();
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf();
        let runner = PipelineRunner::new(default_engine_paths(Some(repo.join("engines"))), |_| {});
        let order = ["normal.png".into(), "second.png".into()];
        let dataset = runner
            .input_dataset_with_native_runtime(
                &paths,
                &input.model,
                Quality::Fast,
                &[],
                &order,
                false,
            )
            .await
            .unwrap();
        let receipt = dataset.undistortion_repair.as_ref().unwrap();
        assert_eq!(
            receipt.repair,
            UndistortionRepair {
                normalized_unlinked: 1,
                detached_linked: 1,
                emptied_tracks: 1,
                remaining_tracked_points: 1,
            }
        );
        let sparse = dataset.path.join("sparse/0");
        dataset
            .verify_undistortion_repair(&sparse, &cancel)
            .unwrap();
        let repaired = read_model(&sparse).unwrap();
        assert_eq!(repaired.points.len(), authority.points.len());
        for (point, original) in repaired.points.iter().zip(&authority.points) {
            assert_eq!(
                (point.id, point.xyz, point.rgb, point.error),
                (original.id, original.xyz, original.rgb, original.error)
            );
        }
        let first = repaired
            .images
            .iter()
            .find(|image| image.pose.id == 42)
            .unwrap();
        assert_eq!(first.observations.len(), 3);
        assert_eq!(first.observations[0].point, Some(100));
        for observation in &first.observations[1..] {
            assert_eq!(
                (observation.x, observation.y, observation.point),
                (0., 0., None)
            );
        }
        assert!(repaired
            .points
            .iter()
            .find(|point| point.id == 101)
            .unwrap()
            .track
            .is_empty());
        assert_eq!(
            derived_model_identity(&input.model, &cancel).unwrap(),
            source_identity
        );
        assert_eq!(
            model_pixel_identity(&authority, &paths.frames, &cancel).unwrap(),
            source_pixels
        );
        assert!(!paths.logs.join("colmap.log").exists());
        assert!(!paths.logs.join("brush.log").exists());
        let signature = dataset.path.join("inputs-dataset.json");
        let before = std::fs::read(&signature).unwrap();
        let cached = runner
            .input_dataset_with_native_runtime(
                &paths,
                &input.model,
                Quality::Fast,
                &[],
                &order,
                false,
            )
            .await
            .unwrap();
        assert_eq!(cached.undistortion_repair, dataset.undistortion_repair);
        assert_eq!(std::fs::read(&signature).unwrap(), before);
    }

    #[test]
    fn distortion_models_use_their_actual_parameters() {
        let c = ColmapCamera {
            id: 1,
            model_id: 2,
            model: "SIMPLE_RADIAL".into(),
            width: 100,
            height: 80,
            params: vec![50., 50., 40., 0.1],
        };
        let (x, y) = project(&c, 0.2, 0.3).unwrap();
        assert!((x - (50. * 0.2 * (1. + 0.1 * 0.13) + 50.)).abs() < 1e-10);
        assert!((y - (50. * 0.3 * (1. + 0.1 * 0.13) + 40.)).abs() < 1e-10);
    }

    #[tokio::test]
    #[ignore = "Read-only public-photo import + bundled undistorter/Brush, 8 smoke iterations in an isolated directory; not quality acceptance"]
    async fn native_imported_public_photos_train_without_sfm() {
        let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf();
        let source = repo.join(".cache/gps-v1/public-projects/20261026-203054_images");
        let input_model = source.join("work/colmap/sparse/0");
        let mut model = read_model(&input_model).unwrap();
        model.images.truncate(2);
        let ids = model
            .images
            .iter()
            .map(|i| i.pose.id)
            .collect::<HashSet<_>>();
        for p in &mut model.points {
            p.track.retain(|(id, _)| ids.contains(id));
        }
        model
            .cameras
            .retain(|c| model.images.iter().any(|i| i.pose.camera_id == c.id));
        let temp = tempfile::tempdir().unwrap();
        let owned_model = temp.path().join("selected-model");
        model.write(&owned_model).unwrap();
        let mut hashes = vec![];
        for i in &model.images {
            let source = source.join("work/frames").join(&i.pose.name);
            hashes.push((source.clone(), panorama::fingerprint(&source).unwrap()));
        }
        let manager = ProjectManager::for_diagnostics(temp.path().join("derived"));
        let (paths, mut metadata) = manager
            .create_collection(
                Quality::Fast,
                crate::pipeline::inputs::GenerationInputs::Colmap {
                    input: crate::pipeline::inputs::ColmapInput {
                        masks: None,
                        model: owned_model,
                        images: source.join("work/frames"),
                        database: None,
                        identity: None,
                    },
                },
            )
            .await
            .unwrap();
        metadata.started_at = Some(Utc::now());
        let mut state = manager.read_state(&paths.state).await.unwrap();
        state.generation_policy = Some(crate::pipeline::generation_policy::GenerationPolicy {
            auto_retry_enabled: false,
            ..Default::default()
        });
        let mut resolved = crate::presets::resolve_brush_training_preset(
            Quality::Fast,
            true,
            None,
            1024,
            model.points.len() as u64,
        );
        resolved.preset.total_steps = 8;
        state.brush_training.resolved = Some(resolved);
        state.brush_training.initial_resolved = Some(resolved);
        let events = Arc::new(std::sync::Mutex::new(vec![]));
        let captured = events.clone();
        let runner =
            PipelineRunner::new(default_engine_paths(Some(repo.join("engines"))), move |e| {
                captured.lock().unwrap().push(e)
            });
        let acceleration = runner.verify_pipeline_engines().await.unwrap();
        let started = Instant::now();
        let result = runner
            .run_inputs(&manager, &paths, &mut metadata, state, &acceleration)
            .await
            .unwrap();
        let info = inspect_gaussian_ply(&result.final_ply).unwrap();
        let saved = manager.read_state(&paths.state).await.unwrap();
        assert!(saved.reconstruction_complete && saved.brush_complete);
        assert!(!saved.features_complete && !saved.matching_complete);
        assert!(events
            .lock()
            .unwrap()
            .iter()
            .any(|e| e.message == format!("已发布 {} 个 Splat", info.splat_count)));
        assert!(info.splat_count > 0);
        assert!(!paths.logs.join("colmap.log").exists());
        assert!(events.lock().unwrap().iter().all(|e| !matches!(
            e.stage,
            PipelineStage::ExtractingFeatures
                | PipelineStage::Matching
                | PipelineStage::Reconstructing
        )));
        for (path, hash) in hashes {
            assert_eq!(panorama::fingerprint(&path).unwrap(), hash);
        }
        let proof = serde_json::json!({"registeredImages":model.images.len(),"sparsePoints":model.points.len(),"smokeIterations":8,"splatCount":info.splat_count,"elapsedMs":started.elapsed().as_millis(),"sfmExecuted":false,"sourceHashesUnchanged":true,"qualityAcceptance":false});
        println!("{proof}");
        std::fs::create_dir_all(repo.join(".tmp/multi-input-validation")).unwrap();
        std::fs::write(
            repo.join(".tmp/multi-input-validation/native-public-import.json"),
            serde_json::to_vec_pretty(&proof).unwrap(),
        )
        .unwrap();
    }
}
