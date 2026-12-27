//! The derived training dataset binds foreground validity separately from
//! background alpha, including per-view legacy Masked ancestry.
use crate::{
    error::{Result, SplatError},
    pipeline::material_masks::{self as masks, PreparedMaskView},
    project::manager::ProjectPaths,
    reconstruction::direct_input::{image_path, Model},
    video::panorama,
};
use image::{DynamicImage, GenericImageView, GrayImage, Luma};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

fn changed() -> SplatError {
    SplatError::Process(masks::IDENTITY_ERROR.into())
}
pub(crate) fn insufficient() -> SplatError {
    SplatError::Process(masks::INSUFFICIENT_ERROR.into())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TrainingMaskManifest {
    pub binding: String,
    /// Candidate derived view -> authoritative name, including excluded views.
    pub views: BTreeMap<String, String>,
    pub excluded: BTreeSet<String>,
    pub foreground: BTreeMap<String, String>,
    pub legacy_masked: BTreeMap<String, String>,
    pub source_views: BTreeMap<String, PreparedMaskView>,
    pub legacy_source_names: BTreeSet<String>,
}

impl TrainingMaskManifest {
    pub fn new(
        source_views: BTreeMap<String, PreparedMaskView>,
        legacy_source_names: BTreeSet<String>,
    ) -> Result<Self> {
        if source_views
            .keys()
            .any(|name| legacy_source_names.contains(name))
        {
            return Err(changed());
        }
        let binding = Self::binding(&source_views, &legacy_source_names)?;
        Ok(Self {
            binding,
            views: BTreeMap::new(),
            excluded: BTreeSet::new(),
            foreground: BTreeMap::new(),
            legacy_masked: BTreeMap::new(),
            source_views,
            legacy_source_names,
        })
    }

    fn binding(
        views: &BTreeMap<String, PreparedMaskView>,
        legacy: &BTreeSet<String>,
    ) -> Result<String> {
        let mut hash = Sha256::new();
        hash.update(b"training-material-masks-v1");
        hash.update(serde_json::to_vec(&(views, legacy))?);
        Ok(format!("{:x}", hash.finalize()))
    }

    pub fn verify(&self, root: &Path, model: &Model, cancel: &CancellationToken) -> Result<()> {
        let names: BTreeSet<_> = model
            .images
            .iter()
            .map(|image| image.pose.name.as_str())
            .collect();
        if self.binding != Self::binding(&self.source_views, &self.legacy_source_names)?
            || self
                .source_views
                .keys()
                .any(|name| self.legacy_source_names.contains(name))
            || self
                .views
                .keys()
                .filter(|name| !self.excluded.contains(*name))
                .map(String::as_str)
                .collect::<BTreeSet<_>>()
                != names
            || self.excluded.iter().any(|name| {
                !self.views.get(name).is_some_and(|parent| {
                    self.source_views.get(parent).is_some_and(|view| {
                        view.foreground_sha256.is_some()
                            || view
                                .lens_masks
                                .as_deref()
                                .is_some_and(|m| m.foreground.is_some())
                    })
                })
            })
            || self
                .foreground
                .keys()
                .chain(self.legacy_masked.keys())
                .any(|name| !names.contains(name.as_str()))
            || self
                .foreground
                .keys()
                .any(|name| self.legacy_masked.contains_key(name))
        {
            return Err(changed());
        }
        if masks::foreground_inventory(
            &root.join("foreground_masks"),
            &root.join("images"),
            cancel,
        )? != self.foreground
            || legacy_inventory(root, cancel)? != self.legacy_masked
        {
            return Err(changed());
        }
        // Legacy Brush matches mask stems and trailing relative directories.
        // Prove that each compatibility mask resolves to exactly one image;
        // an inherited root-level mask must not reach a new nested view.
        for name in self.legacy_masked.keys() {
            let mask = Path::new(name);
            let mask_file = mask.file_name().ok_or_else(changed)?.to_string_lossy();
            let mask_dir = mask
                .parent()
                .ok_or_else(changed)?
                .to_string_lossy()
                .to_lowercase();
            let mut matched = 0;
            for view in &model.images {
                let path = Path::new(&view.pose.name);
                let file = path.file_name().ok_or_else(changed)?.to_string_lossy();
                let stem = path.file_stem().ok_or_else(changed)?.to_string_lossy();
                let dir = path
                    .parent()
                    .ok_or_else(changed)?
                    .to_string_lossy()
                    .to_lowercase();
                if (mask_file.eq_ignore_ascii_case(&file)
                    || mask_file.eq_ignore_ascii_case(&stem)
                    || mask_file.eq_ignore_ascii_case(&format!("{stem}.mask")))
                    && (mask_dir.is_empty()
                        || dir == mask_dir
                        || dir.ends_with(&format!("/{mask_dir}")))
                {
                    if &view.pose.name != name {
                        return Err(changed());
                    }
                    matched += 1;
                }
            }
            if matched != 1 {
                return Err(changed());
            }
        }
        Ok(())
    }

    pub fn sidecars(&self, root: &Path) -> Vec<PathBuf> {
        self.foreground
            .keys()
            .map(|name| root.join("foreground_masks").join(format!("{name}.png")))
            .chain(
                self.legacy_masked
                    .keys()
                    .map(|name| root.join("masks").join(format!("{name}.png"))),
            )
            .collect()
    }

    pub fn foreground_path(&self, root: &Path, name: &str) -> Option<PathBuf> {
        self.foreground
            .contains_key(name)
            .then(|| root.join("foreground_masks").join(format!("{name}.png")))
    }

    /// The source hashes were frozen by the prepared artifact; check actual
    /// bytes again when using authoritative observations for ERP budgets.
    pub fn source_effective(
        &self,
        paths: &ProjectPaths,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<GrayImage>> {
        let Some(view) = self.source_views.get(name) else {
            return Ok(None);
        };
        if !view.background_transparent && view.foreground_sha256.is_none() {
            return Ok(None);
        }
        let path = image_path(&paths.frames, name)?;
        if panorama::fingerprint_cancellable(&path, cancel)? != view.frame_sha256 {
            return Err(changed());
        }
        let training = masks::decode_oriented(&path)?;
        let foreground = source_foreground(paths, name, view, cancel)?;
        masks::MaskedPixels {
            training,
            foreground,
        }
        .effective_mask()
    }
}

pub(crate) fn source_foreground(
    paths: &ProjectPaths,
    name: &str,
    view: &PreparedMaskView,
    cancel: &CancellationToken,
) -> Result<Option<GrayImage>> {
    let Some(digest) = &view.foreground_sha256 else {
        return Ok(None);
    };
    let path = image_path(&paths.foreground_masks(), &format!("{name}.png"))?;
    if panorama::fingerprint_cancellable(&path, cancel)? != *digest {
        return Err(changed());
    }
    Ok(Some(masks::read_strict_mask(
        &path,
        (view.dimensions[0], view.dimensions[1]),
    )?))
}

fn legacy_inventory(root: &Path, cancel: &CancellationToken) -> Result<BTreeMap<String, String>> {
    let directory = root.join("masks");
    let mut result = BTreeMap::new();
    if !directory.try_exists()? {
        return Ok(result);
    }
    crate::pipeline::runner::owned_path(root, &directory)?;
    let mut stack = vec![directory.clone()];
    let mut folded = HashSet::new();
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir)? {
            crate::reconstruction::geometry::cancelled(cancel)?;
            let path = entry?.path();
            crate::pipeline::runner::owned_path(root, &path)?;
            let metadata = std::fs::symlink_metadata(&path)?;
            if metadata.is_dir() {
                stack.push(path);
                continue;
            }
            if !metadata.is_file() {
                return Err(changed());
            }
            let relative = path.strip_prefix(&directory).map_err(|_| changed())?;
            let name = relative.to_str().ok_or_else(changed)?.replace('\\', "/");
            let name = name.strip_suffix(".png").ok_or_else(changed)?.to_owned();
            if !folded.insert(name.to_lowercase()) {
                return Err(changed());
            }
            let image = image_path(&root.join("images"), &name)?;
            if image::image_dimensions(&image)
                .map_err(crate::reconstruction::geometry::image_error)?
                != masks::decode_oriented(&path)?.dimensions()
            {
                return Err(changed());
            }
            result.insert(name, panorama::fingerprint_cancellable(&path, cancel)?);
        }
    }
    Ok(result)
}

/// Read and check the mask manifest, if present. Normal historical datasets
/// have no such manifest or directory and do not re-enter the model parser.
pub(crate) fn verified_manifest(
    root: &Path,
    cancel: &CancellationToken,
) -> Result<Option<TrainingMaskManifest>> {
    let signature = root.join("inputs-dataset.json");
    let bytes = match std::fs::read(signature) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    if let Some(bytes) = bytes {
        let (key, value): (String, serde_json::Value) = serde_json::from_slice(&bytes)?;
        let parsed_key = serde_json::from_str::<serde_json::Value>(&key).ok();
        if let Some(value) = value.get("mask_training").filter(|value| !value.is_null()) {
            let manifest: TrainingMaskManifest = serde_json::from_value(value.clone())?;
            if parsed_key
                .as_ref()
                .and_then(|key| key.get(8))
                .and_then(|v| v.as_str())
                != Some(&manifest.binding)
            {
                return Err(changed());
            }
            manifest.verify(
                root,
                &crate::reconstruction::direct_input::read_model(&root.join("sparse/0"))?,
                cancel,
            )?;
            return Ok(Some(manifest));
        }
        if parsed_key.as_ref().is_some_and(|key| key.get(8).is_some()) {
            return Err(changed());
        }
    }
    if !masks::foreground_inventory(&root.join("foreground_masks"), &root.join("images"), cancel)?
        .is_empty()
    {
        return Err(changed());
    }
    Ok(None)
}

/// Record one actual derived raster. Drop only views whose foreground leaves
/// no valid sample; a transparent background remains a training target.
pub(crate) fn record_view(
    manifest: &mut TrainingMaskManifest,
    root: &Path,
    name: &str,
    parent: &str,
    foreground: Option<GrayImage>,
    cancel: &CancellationToken,
) -> Result<()> {
    if manifest
        .views
        .insert(name.to_owned(), parent.to_owned())
        .is_some()
    {
        return Err(changed());
    }
    crate::reconstruction::geometry::cancelled(cancel)?;
    let path = image_path(&root.join("images"), name)?;
    if let Some(mask) = foreground {
        let dimensions =
            image::image_dimensions(&path).map_err(crate::reconstruction::geometry::image_error)?;
        if mask.dimensions() != dimensions {
            return Err(changed());
        }
        if !mask.as_raw().contains(&255) {
            manifest.excluded.insert(name.to_owned());
            return Ok(());
        }
        if mask.as_raw().contains(&0) {
            let destination = root.join("foreground_masks").join(format!("{name}.png"));
            crate::pipeline::runner::owned_path(root, &destination)?;
            std::fs::create_dir_all(destination.parent().ok_or_else(changed)?)?;
            masks::save_png(&DynamicImage::ImageLuma8(mask), &destination)?;
            manifest.foreground.insert(
                name.into(),
                panorama::fingerprint_cancellable(&destination, cancel)?,
            );
        }
    }
    if manifest.legacy_source_names.contains(parent) {
        let image = masks::decode_oriented(&path)?;
        if image.color().has_alpha() {
            // Keep the original rgba raster; this is the old Brush `masks/`
            // mode selector, not a new strict foreground layer.
            let rgba = image.to_rgba8();
            let alpha = GrayImage::from_fn(rgba.width(), rgba.height(), |x, y| {
                Luma([rgba.get_pixel(x, y)[3]])
            });
            let destination = root.join("masks").join(format!("{name}.png"));
            crate::pipeline::runner::owned_path(root, &destination)?;
            std::fs::create_dir_all(destination.parent().ok_or_else(changed)?)?;
            masks::save_png(&DynamicImage::ImageLuma8(alpha), &destination)?;
            manifest.legacy_masked.insert(
                name.into(),
                panorama::fingerprint_cancellable(&destination, cancel)?,
            );
        }
    }
    Ok(())
}

/// Remove only observation links, not sparse points or observation indices.
pub(crate) fn filter_observations(
    model: &mut Model,
    mut effective: impl FnMut(&str) -> Result<Option<GrayImage>>,
    cancel: &CancellationToken,
) -> Result<()> {
    let mut removed = HashSet::new();
    for view in &mut model.images {
        crate::reconstruction::geometry::cancelled(cancel)?;
        let Some(mask) = effective(&view.pose.name)? else {
            continue;
        };
        for (index, observation) in view.observations.iter_mut().enumerate() {
            if observation.point.is_none() {
                continue;
            }
            let (x, y) = (observation.x.floor(), observation.y.floor());
            if x < 0.
                || y < 0.
                || x >= f64::from(mask.width())
                || y >= f64::from(mask.height())
                || mask.get_pixel(x as u32, y as u32)[0] == 0
            {
                observation.point = None;
                removed.insert((view.pose.id, u32::try_from(index).map_err(|_| changed())?));
            }
        }
    }
    for point in &mut model.points {
        point.track.retain(|entry| !removed.contains(entry));
    }
    Ok(())
}

pub(crate) fn filter_derived(
    manifest: &TrainingMaskManifest,
    root: &Path,
    model: &mut Model,
    cancel: &CancellationToken,
) -> Result<()> {
    model
        .images
        .retain(|view| !manifest.excluded.contains(&view.pose.name));
    if model.images.len() < 2 {
        return Err(insufficient());
    }
    let ids: HashSet<_> = model.images.iter().map(|view| view.pose.id).collect();
    let cameras: HashSet<_> = model
        .images
        .iter()
        .map(|view| view.pose.camera_id)
        .collect();
    model.cameras.retain(|camera| cameras.contains(&camera.id));
    for point in &mut model.points {
        point.track.retain(|(id, _)| ids.contains(id));
    }
    filter_observations(
        model,
        |name| {
            let parent = manifest.views.get(name).ok_or_else(changed)?;
            if !manifest.source_views.contains_key(parent)
                && !manifest.legacy_source_names.contains(parent)
            {
                return Ok(None);
            }
            let image = masks::decode_oriented(&image_path(&root.join("images"), name)?)?;
            let foreground = manifest
                .foreground_path(root, name)
                .map(|path| masks::read_strict_mask(&path, image.dimensions()))
                .transpose()?;
            masks::MaskedPixels {
                training: image,
                foreground,
            }
            .effective_mask()
        },
        cancel,
    )?;
    manifest.verify(root, model, cancel)?;
    Ok(())
}

/// Exactly the same validity support as the locked strict Brush loader.
/// Used by the actual-resolution budget and geometry targets.
pub(crate) fn load_resized(
    path: &Path,
    foreground: Option<&Path>,
    dimensions: (u32, u32),
    cancel: &CancellationToken,
) -> Result<masks::MaskedPixels> {
    let training = masks::decode_oriented(path)?;
    let foreground = foreground
        .map(|path| masks::read_strict_mask(path, training.dimensions()))
        .transpose()?;
    masks::MaskedPixels {
        training,
        foreground,
    }
    .resize_lanczos3(dimensions.0, dimensions.1, cancel)
}

pub(crate) struct MogeInputs {
    pub root: PathBuf,
    pub images: Vec<ooo_splat_inference::ImageInput>,
    pub masked: BTreeSet<String>,
}

/// Sanitize only the new mask-aware views. MoGe's verified worker already
/// treats alpha=0 as invalid when fitting the affine depth shift and encoding
/// depth/normal maps. Give it exactly the target dimensions so its internal
/// Triangle resize cannot blend an ignored alpha back into the valid region.
pub(crate) fn moge_inputs(
    dataset: &Path,
    views: &[crate::reconstruction::geometry::View],
    max_resolution: u32,
    install: bool,
    cancel: &CancellationToken,
) -> Result<MogeInputs> {
    let original_root = dataset.join("images");
    let manifest = verified_manifest(dataset, cancel)?;
    let root = if manifest.is_some() {
        let id = panorama::fingerprint_cancellable(&dataset.join("inputs-dataset.json"), cancel)?;
        dataset
            .parent()
            .ok_or_else(changed)?
            .join("moge-mask-inputs")
            .join(format!("{id}-{max_resolution}"))
    } else {
        original_root.clone()
    };
    let mut images = Vec::with_capacity(views.len());
    let mut masked = BTreeSet::new();
    for view in views {
        crate::reconstruction::geometry::cancelled(cancel)?;
        let source = image_path(&original_root, &view.name)?;
        let mut camera = view.camera;
        let mut bytes = None;
        if let Some(manifest) = &manifest {
            let parent = manifest.views.get(&view.name).ok_or_else(changed)?;
            let explicit = manifest.source_views.get(parent).is_some_and(|v| {
                v.background_transparent || v.foreground_sha256.is_some() || v.lens_masks.is_some()
            });
            let legacy = manifest.legacy_source_names.contains(parent);
            if explicit || legacy || manifest.foreground.contains_key(&view.name) {
                let foreground = manifest.foreground_path(dataset, &view.name);
                let training = masks::decode_oriented(&source)?;
                let dimensions = training.dimensions();
                if dimensions != (camera.width, camera.height) {
                    return Err(changed());
                }
                let fg = foreground
                    .as_deref()
                    .map(|p| masks::read_strict_mask(p, dimensions))
                    .transpose()?;
                let pixels = masks::MaskedPixels {
                    training,
                    foreground: fg,
                };
                if let Some(effective) = pixels.effective_mask()? {
                    let binary = GrayImage::from_fn(dimensions.0, dimensions.1, |x, y| {
                        Luma([if effective.get_pixel(x, y)[0] > 0 {
                            255
                        } else {
                            0
                        }])
                    });
                    let training_dims = super::splat_budget::training_raster_dimensions(
                        &source,
                        dimensions,
                        max_resolution,
                        cancel,
                    )?;
                    let training_valid = pixels
                        .resize_lanczos3(training_dims.0, training_dims.1, cancel)?
                        .effective_mask()?;
                    let scale = (f64::from(ooo_splat_inference::MOGE2_MAX_EDGE)
                        / f64::from(dimensions.0.max(dimensions.1)))
                    .min(1.);
                    let (w, h) = (
                        (f64::from(dimensions.0) * scale).round().max(1.) as u32,
                        (f64::from(dimensions.1) * scale).round().max(1.) as u32,
                    );
                    let validity = masks::resize_validity_lanczos3(&binary, w, h, cancel)?;
                    let training_valid = training_valid
                        .map(|v| {
                            let binary = GrayImage::from_fn(v.width(), v.height(), |x, y| {
                                Luma([if v.get_pixel(x, y)[0] > 0 { 255 } else { 0 }])
                            });
                            masks::resize_validity_lanczos3(&binary, w, h, cancel)
                        })
                        .transpose()?;
                    let mut rgb = masks::decode_oriented(&source)?.into_rgba8();
                    for (pixel, valid) in rgb.pixels_mut().zip(binary.pixels()) {
                        if valid[0] == 0 {
                            *pixel = image::Rgba([0; 4]);
                        } else {
                            pixel[3] = 255;
                        }
                    }
                    let mut sanitized =
                        image::imageops::resize(&rgb, w, h, image::imageops::FilterType::Triangle);
                    for (index, pixel) in sanitized.pixels_mut().enumerate() {
                        if validity.as_raw()[index] == 0
                            || training_valid
                                .as_ref()
                                .is_some_and(|v| v.as_raw()[index] == 0)
                        {
                            *pixel = image::Rgba([0; 4]);
                        } else {
                            pixel[3] = 255;
                        }
                    }
                    let mut encoded = std::io::Cursor::new(Vec::new());
                    DynamicImage::ImageRgba8(sanitized)
                        .write_to(&mut encoded, image::ImageFormat::Png)
                        .map_err(crate::reconstruction::geometry::image_error)?;
                    bytes = Some(encoded.into_inner());
                    masked.insert(view.name.clone());
                    let (sx, sy) = (
                        f64::from(w) / f64::from(camera.width),
                        f64::from(h) / f64::from(camera.height),
                    );
                    camera.width = w;
                    camera.height = h;
                    camera.fx *= sx;
                    camera.cx *= sx;
                    camera.fy *= sy;
                    camera.cy *= sy;
                }
            }
        }
        let sha = if let Some(bytes) = &bytes {
            format!("{:x}", Sha256::digest(bytes))
        } else {
            panorama::fingerprint_cancellable(&source, cancel)?
        };
        if root != original_root {
            let target = root.join(&view.name);
            crate::pipeline::runner::owned_path(dataset.parent().ok_or_else(changed)?, &target)?;
            let matches = if target.try_exists()? {
                panorama::fingerprint_cancellable(&target, cancel)? == sha
            } else {
                false
            };
            if !matches {
                if !install {
                    return Err(changed());
                }
                std::fs::create_dir_all(target.parent().ok_or_else(changed)?)?;
                if target.try_exists()? {
                    std::fs::remove_file(&target)?;
                }
                if let Some(bytes) = bytes {
                    use std::io::Write;
                    let mut file = std::fs::OpenOptions::new()
                        .create_new(true)
                        .write(true)
                        .open(&target)?;
                    file.write_all(&bytes)?;
                    file.flush()?;
                } else if std::fs::hard_link(&source, &target).is_err() {
                    std::fs::copy(&source, &target)?;
                }
                if panorama::fingerprint_cancellable(&target, cancel)? != sha {
                    return Err(changed());
                }
            }
        }
        images.push(ooo_splat_inference::ImageInput {
            name: view.name.clone(),
            sha256: sha,
            camera,
        });
    }
    Ok(MogeInputs {
        root,
        images,
        masked,
    })
}

/// Only on geometry maps: protect a one-pixel rim against depth bleeding
/// across an occluder. Never erode the user's actual training/opacity mask.
fn protect_invalid_edges(mask: &GrayImage, cancel: &CancellationToken) -> Result<GrayImage> {
    let width = mask.width() as usize;
    if width == 0 || mask.height() == 0 {
        return Err(changed());
    }
    let mut result = mask.clone();
    // Expand whole runs, not each invalid pixel of a fisheye border.
    for (y, row) in mask.as_raw().chunks_exact(width).enumerate() {
        crate::reconstruction::geometry::cancelled(cancel)?;
        let mut x = 0;
        while let Some(offset) = row[x..].iter().position(|&v| v == 0) {
            x += offset;
            let start = x.saturating_sub(1);
            x += row[x..].iter().take_while(|&&v| v == 0).count();
            let end = (x + 1).min(width);
            for r in y.saturating_sub(1)..(y + 2).min(mask.height() as usize) {
                result.as_mut()[r * width + start..r * width + end].fill(0);
            }
        }
    }
    Ok(result)
}

/// Defense in depth, including simulated/previous workers: invalidate both
/// map rasters using the exact sanitized input's validity. Always keep the
/// raw worker receipt and maps unchanged for diagnostics/reuse.
pub(crate) fn invalidate_moge_maps(
    sanitized: &Path,
    depth: &Path,
    normal: Option<&Path>,
    protect_edges: bool,
    cancel: &CancellationToken,
) -> Result<()> {
    let source = masks::decode_oriented(sanitized)?.into_rgba8();
    let mut z = crate::reconstruction::geometry::read_depth(depth)?;
    let mask = GrayImage::from_fn(source.width(), source.height(), |x, y| {
        Luma([source.get_pixel(x, y)[3]])
    });
    // A resize already excludes every pixel touched by an invalid filter tap.
    let validity = if protect_edges && mask.dimensions() == z.dimensions() {
        protect_invalid_edges(&mask, cancel)?
    } else {
        masks::resize_validity_lanczos3(&mask, z.width(), z.height(), cancel)?
    };
    for (pixel, valid) in z.pixels_mut().zip(validity.pixels()) {
        if valid[0] == 0 {
            pixel[0] = 0;
        }
    }
    std::fs::remove_file(depth)?;
    masks::save_png(&DynamicImage::ImageLuma16(z), depth)?;
    if let Some(path) = normal {
        let mut map = masks::decode_oriented(path)?.into_rgb8();
        if map.dimensions() != validity.dimensions() {
            return Err(changed());
        }
        for (pixel, valid) in map.pixels_mut().zip(validity.pixels()) {
            if valid[0] == 0 {
                *pixel = image::Rgb([0; 3]);
            }
        }
        std::fs::remove_file(path)?;
        masks::save_png(&DynamicImage::ImageRgb8(map), path)?;
    }
    Ok(())
}

#[cfg(test)]
mod edge_tests {
    use super::*;

    #[test]
    fn same_size_maps_protect_one_pixel_including_diagonals_only_for_new_tasks() {
        let tmp = tempfile::tempdir().unwrap();
        let path = |name| tmp.path().join(name);
        let (input, mask) = (path("input.png"), path("foreground.png"));
        let (depth, normal) = (path("depth.png"), path("normal.png"));
        let mut keep = GrayImage::from_pixel(5, 5, Luma([255]));
        keep.put_pixel(2, 2, Luma([0]));
        keep.save(&mask).unwrap();
        image::RgbaImage::from_fn(5, 5, |x, y| image::Rgba([0, 0, 0, keep.get_pixel(x, y)[0]]))
            .save(&input)
            .unwrap();
        let originals = [&input, &mask].map(|p| std::fs::read(p).unwrap());
        for protect in [false, true] {
            image::ImageBuffer::from_pixel(5, 5, Luma([12345u16]))
                .save(&depth)
                .unwrap();
            image::RgbImage::from_pixel(5, 5, image::Rgb([128, 128, 255]))
                .save(&normal)
                .unwrap();
            invalidate_moge_maps(&input, &depth, Some(&normal), protect, &Default::default())
                .unwrap();
            let z = crate::reconstruction::geometry::read_depth(&depth).unwrap();
            let n = image::open(&normal).unwrap().into_rgb8();
            for (x, y, v) in z.enumerate_pixels() {
                let excluded = x.abs_diff(2).max(y.abs_diff(2)) <= u32::from(protect);
                assert_eq!(v[0], if excluded { 0 } else { 12345 });
                assert_eq!(
                    n.get_pixel(x, y).0,
                    if excluded { [0; 3] } else { [128, 128, 255] }
                );
            }
            assert_eq!(
                [&input, &mask].map(|p| std::fs::read(p).unwrap()),
                originals
            );
        }
    }
}
