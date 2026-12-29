//! Per-material mask sources. Input admission is independent of the training
//! engine: background alpha and foreground validity are never interchangeable.
use super::{ai_mask::Recipe, inputs::InputSource};
use crate::{
    error::{Result, SplatError},
    video::{image_projection, probe::scaled_video_dimensions, VideoInfo},
};
use image::{DynamicImage, GenericImageView, GrayImage, ImageBuffer, Luma};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    path::{Component, Path, PathBuf},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

pub const PAIRING_ERROR: &str = "遮罩与素材无法一一对应，请检查文件名和分辨率。";
pub const TIMELINE_ERROR: &str = "遮罩视频与原视频不同步，请使用时间轴一致的遮罩。";
pub const IDENTITY_ERROR: &str = "遮罩文件已发生变化，请重新选择遮罩。";
pub const INSUFFICIENT_ERROR: &str = "遮罩未保留足够的有效画面，请检查遮罩。";

fn pairing() -> SplatError {
    SplatError::Process(PAIRING_ERROR.into())
}
fn timeline() -> SplatError {
    SplatError::Process(TIMELINE_ERROR.into())
}
fn changed() -> SplatError {
    SplatError::Process(IDENTITY_ERROR.into())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum MaskSource {
    SourceAlpha,
    Ai {
        recipe: Box<Recipe>,
    },
    Combined {
        recipe: Box<Recipe>,
        custom: CustomMaskSource,
    },
    External {
        source: InputSource,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        identity: Option<String>,
    },
}

/// A combined role can have exactly one non-AI input. The empty struct
/// variant also rejects stray fields that serde ignores on tagged units.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum CustomMaskSource {
    SourceAlpha {},
    External {
        source: InputSource,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        identity: Option<String>,
    },
}

impl MaskSource {
    pub fn recipe(&self) -> Option<&Recipe> {
        match self {
            Self::Ai { recipe } | Self::Combined { recipe, .. } => Some(recipe),
            _ => None,
        }
    }

    pub(super) fn checked_recipe(&self, frames: u64) -> Result<Option<Arc<Recipe>>> {
        self.recipe()
            .map(|recipe| {
                recipe.check_frames(frames)?;
                Ok(Arc::new(recipe.clone()))
            })
            .transpose()
    }

    pub fn uses_source_alpha(&self) -> bool {
        matches!(
            self,
            Self::SourceAlpha
                | Self::Combined {
                    custom: CustomMaskSource::SourceAlpha {},
                    ..
                }
        )
    }

    fn external_binding(&self) -> Option<(&InputSource, Option<&str>)> {
        match self {
            Self::External { source, identity }
            | Self::Combined {
                custom: CustomMaskSource::External { source, identity },
                ..
            } => Some((source, identity.as_deref())),
            _ => None,
        }
    }

    pub fn external(&self) -> Option<&InputSource> {
        self.external_binding().map(|(source, _)| source)
    }
}

/// Absence of this entire record on an input preserves legacy alpha semantics;
/// an explicit record with an empty role is a user's choice of "None".
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MaterialMasks {
    #[serde(default)]
    pub background: Option<MaskSource>,
    #[serde(default)]
    pub foreground: Option<MaskSource>,
}

/// Names in image sets correspond to actual image files, never list position.
/// Model imports supply their registered relative image names directly.
#[derive(Debug, Clone)]
pub struct ImageView {
    pub relative_name: PathBuf,
    pub path: PathBuf,
    pub dimensions: (u32, u32),
    pub has_alpha: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewMask {
    SourceAlpha,
    Ai(Arc<Recipe>, u64),
    Combined(Arc<Recipe>, u64, CustomViewMask),
    Generated(GrayImage),
    GeneratedCombined(GrayImage, CustomViewMask),
    External(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CustomViewMask {
    SourceAlpha,
    External(PathBuf),
}

impl ViewMask {
    pub(super) fn from_layers(
        recipe: Option<&Arc<Recipe>>,
        frame: u64,
        custom: Option<CustomViewMask>,
    ) -> Option<Self> {
        match (recipe, custom) {
            (Some(recipe), Some(custom)) => Some(Self::Combined(recipe.clone(), frame, custom)),
            (Some(recipe), None) => Some(Self::Ai(recipe.clone(), frame)),
            (None, Some(CustomViewMask::SourceAlpha)) => Some(Self::SourceAlpha),
            (None, Some(CustomViewMask::External(path))) => Some(Self::External(path)),
            (None, None) => None,
        }
    }

    pub(super) fn pending_ai(&self) -> Option<(&Recipe, u64)> {
        match self {
            Self::Ai(recipe, frame) | Self::Combined(recipe, frame, _) => Some((recipe, *frame)),
            _ => None,
        }
    }

    /// The generated pixels already include inversion and all brush edits.
    /// Keep the custom constraint until both are in source coordinates.
    pub fn with_generated(&self, pixels: GrayImage) -> Result<Self> {
        match self {
            Self::Ai(..) => Ok(Self::Generated(pixels)),
            Self::Combined(_, _, custom) => Ok(Self::GeneratedCombined(pixels, custom.clone())),
            _ => Err(pairing()),
        }
    }

    fn generated(&self) -> bool {
        matches!(self, Self::Generated(_) | Self::GeneratedCombined(..))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ViewMasks {
    pub background: Option<ViewMask>,
    pub foreground: Option<ViewMask>,
}

/// Every explicitly prepared raster has its own receipt. All-white padding
/// required by COLMAP's group is not a strict training sidecar.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedMaskView {
    pub dimensions: [u32; 2],
    pub usable_pixels: u64,
    pub background_alpha: bool,
    pub background_transparent: bool,
    pub frame_sha256: String,
    pub sfm_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feature_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_sha256: Option<String>,
    /// Only present on newly prepared dual-lens AI recordings. The preview
    /// raster is not a substitute for either sensor's validity map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lens_masks: Option<Box<LensMasks>>,
    /// Only delegated AI preparations carry an upper bound for local edits.
    /// It travels with the view through renames, recovery and Bridge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) review: Option<Box<super::runner::review_masks::Receipt>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LensMasks {
    pub background: Option<[String; 2]>,
    pub foreground: Option<[String; 2]>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedMaskSet {
    pub binding: String,
    pub views: BTreeMap<String, PreparedMaskView>,
}

impl PreparedMaskSet {
    /// Ignore masks (including lens cut-offs) do not imply a transparent
    /// subject. The stitched preview alone cannot prove either eye opaque.
    pub(crate) fn removes_background(&self) -> bool {
        self.views.values().any(|view| {
            view.background_transparent
                || view
                    .lens_masks
                    .as_ref()
                    .is_some_and(|m| m.background.is_some())
        })
    }

    pub fn effective(&self) -> bool {
        self.views
            .values()
            .any(|view| view.background_transparent || view.foreground_sha256.is_some())
    }

    pub fn foreground(&self) -> BTreeMap<String, String> {
        self.views
            .iter()
            .filter_map(|(name, view)| {
                view.foreground_sha256
                    .as_ref()
                    .map(|digest| (name.clone(), digest.clone()))
            })
            .collect()
    }

    pub fn validate(
        &self,
        images_root: &Path,
        sfm_root: &Path,
        feature_root: &Path,
        foreground_root: &Path,
        cancel: &CancellationToken,
    ) -> Result<()> {
        if self.binding.is_empty() || self.views.is_empty() {
            return Err(changed());
        }
        for (name, view) in &self.views {
            let dimensions = (view.dimensions[0], view.dimensions[1]);
            if dimensions.0 == 0
                || dimensions.1 == 0
                || view.usable_pixels > u64::from(dimensions.0) * u64::from(dimensions.1)
            {
                return Err(changed());
            }
            for (root, digest) in [
                (images_root, &view.frame_sha256),
                (sfm_root, &view.sfm_sha256),
            ] {
                let file = crate::reconstruction::direct_input::image_path(root, name)?;
                if crate::video::panorama::fingerprint_cancellable(&file, cancel)? != *digest {
                    return Err(changed());
                }
            }
            let mask_name = format!("{name}.png");
            if let Some(digest) = &view.feature_sha256 {
                let file =
                    crate::reconstruction::direct_input::image_path(feature_root, &mask_name)?;
                if crate::video::panorama::fingerprint_cancellable(&file, cancel)? != *digest {
                    return Err(changed());
                }
            } else if feature_root.join(&mask_name).try_exists()? {
                // A white file is only permitted here as opaque padding for
                // a COLMAP feature group, never as an unrecorded real mask.
                let file =
                    crate::reconstruction::direct_input::image_path(feature_root, &mask_name)?;
                let decoded = decode_oriented(&file)?;
                let DynamicImage::ImageLuma8(gray) = decoded else {
                    return Err(changed());
                };
                if gray.dimensions() != dimensions || gray.pixels().any(|pixel| pixel[0] != 255) {
                    return Err(changed());
                }
            }
            if let Some(digest) = &view.foreground_sha256 {
                let file =
                    crate::reconstruction::direct_input::image_path(foreground_root, &mask_name)?;
                read_strict_mask(&file, dimensions)?;
                if crate::video::panorama::fingerprint_cancellable(&file, cancel)? != *digest {
                    return Err(changed());
                }
            }
        }
        Ok(())
    }
}

/// Content identity of both mask roles and the exact source files; the old
/// default/unmasked path never pays this additional hashing cost.
pub fn binding_identity(
    masks: &MaterialMasks,
    originals: &[PathBuf],
    cancel: &CancellationToken,
) -> Result<String> {
    let mut hash = Sha256::new();
    hash.update(b"material-mask-binding-v1");
    hash.update(masks.content_identity(cancel)?);
    for file in originals {
        let path = std::fs::canonicalize(file)?;
        let name = path.as_os_str().as_encoded_bytes();
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name);
        hash.update(crate::video::panorama::fingerprint_cancellable(
            &path, cancel,
        )?);
    }
    Ok(format!("{:x}", hash.finalize()))
}

pub fn read_strict_mask(path: &Path, dimensions: (u32, u32)) -> Result<GrayImage> {
    use std::io::Read;
    // The binary sidecar contract is a native grayscale PNG, not a palette,
    // oriented file, or higher-bit-depth payload decoded into grayscale.
    let mut header = [0u8; 29];
    std::fs::File::open(path)?.read_exact(&mut header)?;
    if &header[..8] != b"\x89PNG\r\n\x1a\n"
        || &header[8..16] != b"\0\0\0\rIHDR"
        || header[24..26] != [8, 0]
        || image_projection::inspect(path)?.orientation != 1
    {
        return Err(pairing());
    }
    let decoded = decode_oriented(path)?;
    let DynamicImage::ImageLuma8(gray) = decoded else {
        return Err(pairing());
    };
    if gray.dimensions() != dimensions
        || gray.pixels().any(|pixel| !matches!(pixel[0], 0 | 255))
        || !gray.pixels().any(|pixel| pixel[0] == 0)
    {
        return Err(pairing());
    }
    Ok(gray)
}

/// Exact sidecar inventory. An unlisted or redirected file is not allowed
/// to silently change what Brush will train on.
pub fn foreground_inventory(
    root: &Path,
    images: &Path,
    cancel: &CancellationToken,
) -> Result<BTreeMap<String, String>> {
    let mut inventory = BTreeMap::new();
    match std::fs::symlink_metadata(root) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(inventory),
        Ok(metadata) if metadata.is_dir() && !redirected(&metadata) => {}
        Ok(_) => return Err(pairing()),
        Err(e) => return Err(e.into()),
    }
    let mut stack = vec![root.to_owned()];
    let mut portable = HashSet::new();
    while let Some(directory) = stack.pop() {
        for entry in std::fs::read_dir(directory)? {
            if cancel.is_cancelled() {
                return Err(SplatError::Cancelled);
            }
            let path = entry?.path();
            let metadata = std::fs::symlink_metadata(&path)?;
            if redirected(&metadata) {
                return Err(pairing());
            }
            if metadata.is_dir() {
                stack.push(path);
                continue;
            }
            if !metadata.is_file() {
                return Err(pairing());
            }
            let relative = path.strip_prefix(root).map_err(|_| pairing())?;
            let name = relative.to_str().ok_or_else(pairing)?.replace('\\', "/");
            let name = name.strip_suffix(".png").ok_or_else(pairing)?.to_owned();
            if !portable.insert(relative_key(Path::new(&name))?) {
                return Err(pairing());
            }
            let image = crate::reconstruction::direct_input::image_path(images, &name)?;
            let dimensions = image_projection::inspect(&image)?;
            read_strict_mask(&path, (dimensions.width, dimensions.height))?;
            inventory.insert(
                name,
                crate::video::panorama::fingerprint_cancellable(&path, cancel)?,
            );
        }
    }
    Ok(inventory)
}

/// Detach an app-owned file before writing to avoid truncating a hard link
/// to an immutable source or another prepared file. No arbitrary source is
/// removed; new writes are confined to the derived raster directories.
fn prepare_destination(root: &Path, path: &Path) -> Result<()> {
    crate::pipeline::runner::owned_path(root, path)?;
    std::fs::create_dir_all(path.parent().ok_or_else(pairing)?)?;
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn save_png(image: &DynamicImage, path: &Path) -> Result<()> {
    use std::io::Write;
    let mut output = std::io::BufWriter::new(
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?,
    );
    image
        .write_to(&mut output, image::ImageFormat::Png)
        .map_err(|error| match error {
            image::ImageError::IoError(error) => SplatError::Io(error),
            other => SplatError::Process(other.to_string()),
        })?;
    output.flush()?;
    Ok(())
}

/// SourceAlpha and external masks are decoded before any resizing. Keep
/// training background alpha and strict foreground separate on disk.
#[cfg(test)]
pub fn prepare_view(
    root: &Path,
    name: &str,
    source: &Path,
    roles: &ViewMasks,
    target: Option<(u32, u32)>,
    preserve_camera_metadata: bool,
    cancel: &CancellationToken,
) -> Result<PreparedMaskView> {
    prepare_material_view(
        root,
        name,
        source,
        roles,
        target,
        preserve_camera_metadata,
        cancel,
        Path::new(""),
        &mut super::ai_mask::Batch::default(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_material_view(
    root: &Path,
    name: &str,
    source: &Path,
    roles: &ViewMasks,
    target: Option<(u32, u32)>,
    preserve_camera_metadata: bool,
    cancel: &CancellationToken,
    brush: &Path,
    batch: &mut super::ai_mask::Batch,
) -> Result<PreparedMaskView> {
    prepare_reviewable_view(
        root,
        name,
        source,
        roles,
        target,
        preserve_camera_metadata,
        cancel,
        brush,
        batch,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_reviewable_view(
    root: &Path,
    name: &str,
    source: &Path,
    roles: &ViewMasks,
    target: Option<(u32, u32)>,
    preserve_camera_metadata: bool,
    cancel: &CancellationToken,
    brush: &Path,
    batch: &mut super::ai_mask::Batch,
    freeze: Option<super::runner::review_masks::Freeze<'_>>,
) -> Result<PreparedMaskView> {
    if !name.ends_with(".png") || relative_key(Path::new(name)).is_err() {
        return Err(pairing());
    }
    let header = image_projection::inspect(source)?;
    let image = image_projection::decode_mask_aligned_image(source)?;
    let mut resolve = |role: &Option<ViewMask>, foreground| -> Result<Option<ViewMask>> {
        if let Some(role) = role {
            if let Some((recipe, frame)) = role.pending_ai() {
                let pixels = batch.generate(brush, &image, recipe, frame, foreground, cancel)?;
                return Ok(Some(role.with_generated(pixels)?));
            }
        }
        Ok(role.clone())
    };
    let effective = ViewMasks {
        background: resolve(&roles.background, false)?,
        foreground: resolve(&roles.foreground, true)?,
    };
    let review = freeze
        .map(|f| f.capture(&image, target, cancel))
        .transpose()?;
    let pixels = compose_pixels(image, &effective, cancel)?;
    let pixels = match target {
        Some((width, height)) => pixels.resize_lanczos3(width, height, cancel)?,
        None => pixels,
    };
    let metadata = (preserve_camera_metadata
        && header.orientation == 1
        && pixels.training.dimensions() == (header.width, header.height))
        .then_some(source);
    let require_usable = [&roles.background, &roles.foreground]
        .into_iter()
        .flatten()
        .any(|role| role.pending_ai().is_some());
    write_prepared_pixels(root, name, pixels, metadata, require_usable, review, cancel)
}

/// Republish an edited, already oriented view through exactly the same
/// training / premultiplied SfM / binary validity writers as preparation.
pub(super) fn write_prepared_pixels(
    root: &Path,
    name: &str,
    pixels: MaskedPixels,
    metadata: Option<&Path>,
    require_usable: bool,
    mut review: Option<Box<super::runner::review_masks::Receipt>>,
    cancel: &CancellationToken,
) -> Result<PreparedMaskView> {
    if !name.ends_with(".png") || relative_key(Path::new(name)).is_err() {
        return Err(pairing());
    }
    if let Some(receipt) = &mut review {
        receipt.measure(&pixels, cancel)?;
    }
    let dimensions = pixels.training.dimensions();
    let background_alpha = pixels.training.color().has_alpha();
    let background_transparent =
        crate::video::image_sequence::has_native_transparency(&pixels.training);
    let effective = pixels.effective_mask()?;
    let usable_pixels =
        effective
            .as_ref()
            .map_or(u64::from(dimensions.0) * u64::from(dimensions.1), |mask| {
                // Foreground has already been thresholded. A soft, nonzero
                // background alpha remains a legitimate useful observation.
                mask.pixels().filter(|pixel| pixel[0] > 0).count() as u64
            });
    if usable_pixels == 0 && require_usable {
        return Err(SplatError::Process(INSUFFICIENT_ERROR.into()));
    }
    let paths = [
        root.join("frames").join(name),
        root.join("colmap_frames").join(name),
        root.join("masks").join(format!("{name}.png")),
        root.join("foreground_masks").join(format!("{name}.png")),
    ];
    for path in &paths {
        prepare_destination(root, path)?;
    }
    save_png(&pixels.training, &paths[0])?;
    let mut feature = pixels.training;
    if let Some(foreground) = &pixels.foreground {
        // The feature image, unlike the training image, excludes BOTH roles.
        match feature {
            DynamicImage::ImageRgb16(_) | DynamicImage::ImageRgba16(_) => {
                let mut rgba = feature.into_rgba16();
                for (pixel, valid) in rgba.pixels_mut().zip(foreground.pixels()) {
                    if valid[0] == 0 {
                        pixel[3] = 0;
                    }
                }
                feature = DynamicImage::ImageRgba16(rgba);
            }
            _ => {
                let mut rgba = feature.into_rgba8();
                for (pixel, valid) in rgba.pixels_mut().zip(foreground.pixels()) {
                    if valid[0] == 0 {
                        pixel[3] = 0;
                    }
                }
                feature = DynamicImage::ImageRgba8(rgba);
            }
        }
    }
    crate::video::image_sequence::write_mask_aware_sfm_png(
        metadata,
        &feature,
        &paths[1],
        effective.as_ref().map(|_| paths[2].as_path()),
        cancel,
    )?;
    let foreground_sha256 = if let Some(mask) = pixels.foreground {
        save_png(&DynamicImage::ImageLuma8(mask), &paths[3])?;
        Some(crate::video::panorama::fingerprint_cancellable(
            &paths[3], cancel,
        )?)
    } else {
        None
    };
    Ok(PreparedMaskView {
        dimensions: [dimensions.0, dimensions.1],
        usable_pixels,
        background_alpha,
        background_transparent,
        frame_sha256: crate::video::panorama::fingerprint_cancellable(&paths[0], cancel)?,
        sfm_sha256: crate::video::panorama::fingerprint_cancellable(&paths[1], cancel)?,
        feature_sha256: effective
            .map(|_| crate::video::panorama::fingerprint_cancellable(&paths[2], cancel))
            .transpose()?,
        foreground_sha256,
        lens_masks: None,
        review,
    })
}

fn redirected(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_type().is_symlink() || metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn folder_members(root: &Path, result: &mut Vec<PathBuf>) -> Result<()> {
    let mut stack = vec![root.to_owned()];
    while let Some(directory) = stack.pop() {
        let metadata = std::fs::symlink_metadata(&directory)?;
        if !metadata.is_dir()
            || redirected(&metadata)
            || !std::fs::canonicalize(&directory)?.starts_with(root)
        {
            return Err(pairing());
        }
        for entry in std::fs::read_dir(directory)? {
            let path = entry?.path();
            let metadata = std::fs::symlink_metadata(&path)?;
            if redirected(&metadata) {
                return Err(pairing());
            }
            if metadata.is_dir() {
                stack.push(path);
            } else if crate::video::is_image_file(&path) {
                if !metadata.is_file() || !std::fs::canonicalize(&path)?.starts_with(root) {
                    return Err(pairing());
                }
                result.push(path);
            }
        }
    }
    Ok(())
}

fn members(source: &InputSource) -> Result<Vec<PathBuf>> {
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() {
        let root = crate::testing::data_root()?.parent().unwrap().to_path_buf();
        for path in declared(source) {
            crate::testing::validate_path(&root, &path)?;
        }
    }
    let mut files = match source {
        InputSource::ImageFolder { path } => {
            let root = std::fs::canonicalize(path)?;
            let mut files = vec![];
            // Check entries before descending: directory symlinks/junctions
            // must never grant access to an external subtree.
            folder_members(&root, &mut files)?;
            files
        }
        InputSource::Images { paths } => paths.clone(),
        InputSource::Video { path } => vec![path.clone()],
    };
    if files.is_empty() {
        return Err(pairing());
    }
    let mut unique = HashSet::new();
    for file in &mut files {
        let metadata = std::fs::symlink_metadata(&*file)?;
        if !metadata.is_file() || redirected(&metadata) {
            return Err(pairing());
        }
        *file = std::fs::canonicalize(&*file)?;
        #[cfg(feature = "e2e")]
        if crate::testing::enabled() {
            let root = crate::testing::data_root()?.parent().unwrap().to_path_buf();
            crate::testing::validate_path(&root, file)?;
        }
        if !unique.insert(file.clone()) {
            return Err(pairing());
        }
        let supported = match source {
            InputSource::Video { .. } => file.extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("mov") || ext.eq_ignore_ascii_case("mp4")
            }),
            _ => crate::video::is_image_file(file),
        };
        if !supported {
            return Err(pairing());
        }
    }
    files.sort();
    Ok(files)
}

pub(crate) fn classify_paths(paths: Vec<PathBuf>) -> Result<Vec<super::inputs::MaterialInput>> {
    if paths.iter().any(|path| crate::video::insv::is_insv(path)) {
        return Err(pairing());
    }
    // Unlike ordinary photo groups, a mask directory can match nested
    // registered relative image names. Reuse the same safe recursive
    // enumeration as pairing and authorization, not a top-level-only test.
    let items = super::input_discovery::classify_media_paths(paths)?;
    for item in &items {
        members(&item.source)?;
    }
    Ok(items)
}

fn declared(source: &InputSource) -> Vec<PathBuf> {
    match source {
        InputSource::Images { paths } => paths.clone(),
        other => vec![other.path().to_path_buf()],
    }
}

fn stamp(source: &InputSource) -> Result<String> {
    let mut hash = Sha256::new();
    hash.update(b"material-mask-source-v1");
    hash.update(match source {
        InputSource::Video { .. } => b"video".as_slice(),
        InputSource::ImageFolder { .. } => b"folder".as_slice(),
        InputSource::Images { .. } => b"images".as_slice(),
    });
    for file in members(source)? {
        let metadata = std::fs::metadata(&file)?;
        let name = file.as_os_str().as_encoded_bytes();
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name);
        hash.update(metadata.len().to_le_bytes());
        hash.update(
            metadata
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| changed())?
                .as_nanos()
                .to_le_bytes(),
        );
    }
    Ok(format!("{:x}", hash.finalize()))
}

impl MaterialMasks {
    fn roles(&self) -> impl Iterator<Item = &MaskSource> {
        self.background.iter().chain(self.foreground.iter())
    }

    pub(crate) fn uses_ai(&self) -> bool {
        self.roles().any(|role| role.recipe().is_some())
    }
    pub(crate) fn needs_detector(&self) -> bool {
        self.roles()
            .filter_map(MaskSource::recipe)
            .any(Recipe::needs_detector)
    }
    pub(super) fn check_plan(&self, plan: &crate::video::FramePlan) -> Result<()> {
        for recipe in self.roles().filter_map(MaskSource::recipe) {
            recipe.check_plan(Some(plan))?;
        }
        Ok(())
    }
    pub(super) fn lock_models(&self) -> Result<Option<tokio::sync::RwLockReadGuard<'static, ()>>> {
        self.uses_ai()
            .then(crate::mask_models::acquire)
            .transpose()
            .map_err(|_| SplatError::Process(super::ai_mask::MISSING.into()))
    }
    pub(super) fn check_ai_source(
        &self,
        expected: Option<&str>,
        actual: &str,
        plan: Option<&crate::video::FramePlan>,
    ) -> Result<()> {
        for recipe in self.roles().filter_map(MaskSource::recipe) {
            if expected.is_some_and(|id| id != actual) {
                return Err(changed());
            }
            recipe.check_plan(plan)?;
        }
        Ok(())
    }

    /// Caller permissions must be checked on these declarations before
    /// checking members, reading headers or opening a mask video.
    pub fn declared_paths(&self) -> Vec<PathBuf> {
        self.roles()
            .filter_map(MaskSource::external)
            .flat_map(declared)
            .collect()
    }

    pub fn authorized_paths(&self) -> Result<Vec<PathBuf>> {
        let mut paths = self.declared_paths();
        let mut unique = BTreeSet::new();
        let mut alpha = false;
        for mask in self.roles() {
            if let Some(recipe) = mask.recipe() {
                recipe.validate()?;
            }
            if mask.uses_source_alpha() {
                if alpha {
                    return Err(pairing());
                }
                alpha = true;
            }
            if let Some(source) = mask.external() {
                for file in members(source)? {
                    if !unique.insert(file) {
                        // The same file, even through another collection
                        // spelling, may not be used for both roles.
                        return Err(pairing());
                    }
                }
            }
        }
        paths.extend(unique);
        Ok(paths)
    }

    pub fn check_identities(&self) -> Result<()> {
        for mask in self.roles() {
            if let Some((source, Some(expected))) = mask.external_binding() {
                if stamp(source)? != expected {
                    return Err(changed());
                }
            }
        }
        Ok(())
    }

    /// Freeze external identities using existing canonical-path/metadata
    /// semantics. The preparation manifest must additionally bind actual
    /// decoded inputs, mappings and derived pixels before reuse.
    pub fn frozen(&self) -> Result<Self> {
        self.authorized_paths()?;
        self.check_identities()?;
        let mut frozen = self.clone();
        for mask in [&mut frozen.background, &mut frozen.foreground]
            .into_iter()
            .flatten()
        {
            if let MaskSource::External { source, identity }
            | MaskSource::Combined {
                custom: CustomMaskSource::External { source, identity },
                ..
            } = mask
            {
                match source {
                    InputSource::ImageFolder { path } | InputSource::Video { path } => {
                        *path = std::fs::canonicalize(&*path)?;
                    }
                    InputSource::Images { paths } => {
                        for path in paths {
                            *path = std::fs::canonicalize(&*path)?;
                        }
                    }
                }
                let actual = stamp(source)?;
                if identity
                    .as_ref()
                    .is_some_and(|expected| expected != &actual)
                {
                    return Err(changed());
                }
                *identity = Some(actual);
            }
        }
        frozen.check_identities()?;
        Ok(frozen)
    }

    /// Preparation-time identity: the inexpensive preflight stamp is not a
    /// replacement for content-bound manifests. Include role order and all
    /// actual external mask bytes, and recheck the frozen metadata afterwards.
    pub fn content_identity(&self, cancel: &CancellationToken) -> Result<String> {
        if cancel.is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        self.check_identities()?;
        self.authorized_paths()?;
        let mut hash = Sha256::new();
        hash.update(b"material-mask-content-v1");
        for role in [&self.background, &self.foreground] {
            let Some(role) = role else {
                hash.update([0u8]);
                continue;
            };
            // Preserve the exact v1 bytes for single inputs. A fourth tag
            // distinguishes one combined role from two independent roles.
            if let Some(recipe) = role.recipe() {
                hash.update([if matches!(role, MaskSource::Combined { .. }) {
                    4u8
                } else {
                    3
                }]);
                hash.update(Sha256::digest(serde_json::to_vec(&recipe.revisions())?));
                hash.update(Sha256::digest(
                    serde_json::to_vec(recipe).map_err(|_| pairing())?,
                ));
            }
            if role.uses_source_alpha() {
                hash.update([1u8]);
            }
            if let Some(source) = role.external() {
                hash.update([2u8]);
                for file in members(source)? {
                    let path = file.as_os_str().as_encoded_bytes();
                    hash.update((path.len() as u64).to_le_bytes());
                    hash.update(path);
                    hash.update(crate::video::panorama::fingerprint_cancellable(
                        &file, cancel,
                    )?);
                }
            }
        }
        self.check_identities()?;
        Ok(format!("{:x}", hash.finalize()))
    }

    /// Only the old alpha interpretation can use a legacy preparation and
    /// training pipeline. An explicit override requires mask-aware execution.
    pub fn is_legacy_equivalent(&self, has_alpha: bool) -> bool {
        self.foreground.is_none()
            && matches!(
                (&self.background, has_alpha),
                (None, false) | (Some(MaskSource::SourceAlpha), true)
            )
    }

    pub fn pair_images(&self, views: &[ImageView], allow_unused: bool) -> Result<Vec<ViewMasks>> {
        self.authorized_paths()?;
        self.check_identities()?;
        let background = match_image_role(self.background.as_ref(), views, allow_unused)?;
        let foreground = match_image_role(self.foreground.as_ref(), views, allow_unused)?;
        self.check_identities()?;
        Ok(background
            .into_iter()
            .zip(foreground)
            .map(|(background, foreground)| ViewMasks {
                background,
                foreground,
            })
            .collect())
    }
}

fn relative_key(path: &Path) -> Result<String> {
    let parts = path
        .components()
        .map(|part| match part {
            Component::Normal(name) => name
                .to_str()
                .filter(|name| !name.is_empty() && !name.contains(['\\', ':']))
                .map(str::to_lowercase)
                .ok_or_else(pairing),
            _ => Err(pairing()),
        })
        .collect::<Result<Vec<_>>>()?;
    if parts.is_empty() {
        return Err(pairing());
    }
    Ok(parts.join("/"))
}

pub fn image_views(source: &InputSource) -> Result<Vec<ImageView>> {
    let root = if let InputSource::ImageFolder { path } = source {
        Some(path.as_path())
    } else if matches!(source, InputSource::Video { .. }) {
        return Err(pairing());
    } else {
        None
    };
    source
        .members()?
        .into_iter()
        .map(|path| {
            let header = image_projection::inspect(&path)?;
            let relative_name = if let Some(root) = &root {
                path.strip_prefix(root)
                    .map_err(|_| pairing())?
                    .to_path_buf()
            } else {
                PathBuf::from(path.file_name().ok_or_else(pairing)?)
            };
            Ok(ImageView {
                path,
                relative_name,
                dimensions: (header.width, header.height),
                has_alpha: header.alpha,
            })
        })
        .collect()
}

pub fn colmap_views(input: &super::inputs::ColmapInput) -> Result<Vec<ImageView>> {
    crate::reconstruction::colmap_model::read_registered_images(&input.model)?
        .into_iter()
        .map(|registered| {
            let path =
                crate::reconstruction::direct_input::image_path(&input.images, &registered.name)?;
            let header = image_projection::inspect(&path)?;
            Ok(ImageView {
                relative_name: PathBuf::from(registered.name),
                path,
                dimensions: (header.width, header.height),
                has_alpha: header.alpha,
            })
        })
        .collect()
}

pub async fn inspect_material_binding(
    engines: &crate::engines::EnginePaths,
    input: &super::inputs::MaterialInput,
    video: Option<&VideoInfo>,
) -> Result<Option<Box<MaterialMasks>>> {
    let Some(masks) = &input.masks else {
        return Ok(None);
    };
    let frozen = masks.frozen()?;
    if let Some(video) = video {
        let source_path = std::fs::canonicalize(input.source.path())?;
        for role in frozen.roles() {
            if let Some(recipe) = role.recipe() {
                recipe.check_frames(video.total_frames)?;
            }
            if role.uses_source_alpha() && !video.has_alpha {
                return Err(pairing());
            }
            match role.external() {
                Some(InputSource::Video { path }) => {
                    if *path == source_path {
                        return Err(pairing());
                    }
                    let mask = crate::engines::ffprobe::probe_video(
                        &engines.ffprobe,
                        path,
                        None,
                        &crate::process::ProcessManager::new(),
                    )
                    .await?;
                    check_video_metadata(video, &mask)?;
                }
                Some(source) => {
                    video_sequence(source, scaled_video_dimensions(video, u32::MAX))?;
                }
                None => {}
            }
        }
    } else {
        frozen.pair_images(&image_views(&input.source)?, false)?;
    }
    frozen.check_identities()?;
    Ok(Some(Box::new(frozen)))
}

fn mask_image_names(source: &InputSource) -> Result<Vec<(PathBuf, PathBuf)>> {
    if matches!(source, InputSource::Video { .. }) {
        return Err(pairing());
    }
    let root = if let InputSource::ImageFolder { path } = source {
        Some(std::fs::canonicalize(path)?)
    } else {
        None
    };
    members(source)?
        .into_iter()
        .map(|path| {
            let relative = if let Some(root) = &root {
                path.strip_prefix(root)
                    .map_err(|_| pairing())?
                    .to_path_buf()
            } else {
                PathBuf::from(path.file_name().ok_or_else(pairing)?)
            };
            Ok((relative, path))
        })
        .collect()
}

fn match_image_role(
    role: Option<&MaskSource>,
    views: &[ImageView],
    allow_unused: bool,
) -> Result<Vec<Option<ViewMask>>> {
    let Some(role) = role else {
        return Ok(vec![None; views.len()]);
    };
    if allow_unused && role.recipe().is_some() {
        return Err(pairing());
    }
    let recipe = role.checked_recipe(views.len() as u64)?;
    match role.external() {
        None => {
            let alpha = role.uses_source_alpha();
            if alpha && !views.iter().any(|view| view.has_alpha) {
                return Err(pairing());
            }
            Ok(views
                .iter()
                .enumerate()
                .map(|(index, view)| {
                    // In mixed groups an RGB still has no alpha restriction.
                    let custom = (alpha && view.has_alpha).then_some(CustomViewMask::SourceAlpha);
                    ViewMask::from_layers(recipe.as_ref(), index as u64, custom)
                })
                .collect())
        }
        Some(source) => {
            let mut stems = BTreeMap::<String, Vec<PathBuf>>::new();
            let mut names = HashSet::new();
            for (relative, path) in mask_image_names(source)? {
                if !names.insert(relative_key(&relative)?) {
                    return Err(pairing());
                }
                stems
                    .entry(relative_key(&relative.with_extension(""))?)
                    .or_default()
                    .push(path);
            }
            let mut used = HashSet::new();
            let mut output = Vec::with_capacity(views.len());
            for (index, view) in views.iter().enumerate() {
                let mut candidates = Vec::new();
                for key in [
                    relative_key(&view.relative_name.with_extension(""))?,
                    relative_key(&view.relative_name)?,
                ] {
                    if let Some(files) = stems.get(&key) {
                        candidates.extend(files.iter().cloned());
                    }
                }
                candidates.sort();
                candidates.dedup();
                let [mask] = candidates.as_slice() else {
                    return Err(pairing());
                };
                if !used.insert(mask.clone()) || std::fs::canonicalize(&view.path)? == *mask {
                    return Err(pairing());
                }
                let header = image_projection::inspect(mask)?;
                if (header.width, header.height) != view.dimensions {
                    return Err(pairing());
                }
                output.push(ViewMask::from_layers(
                    recipe.as_ref(),
                    index as u64,
                    Some(CustomViewMask::External(mask.clone())),
                ));
            }
            if !allow_unused && used.len() != names.len() {
                return Err(pairing());
            }
            Ok(output)
        }
    }
}

/// Metadata is only an early rejection screen. An accepted mask video still
/// needs its real frame timestamps compared during preparation and Bridge.
pub fn check_video_metadata(source: &VideoInfo, mask: &VideoInfo) -> Result<()> {
    if scaled_video_dimensions(source, u32::MAX) != scaled_video_dimensions(mask, u32::MAX)
        || !source.fps.is_finite()
        || !mask.fps.is_finite()
        || source.fps <= 0.0
        || mask.fps <= 0.0
        || (source.fps - mask.fps).abs() > source.fps.max(mask.fps) * 0.000001
        || !source.duration.is_finite()
        || !mask.duration.is_finite()
        || source.duration <= 0.0
        || mask.duration <= 0.0
        || (source.duration - mask.duration).abs() > 0.5 / source.fps
    {
        return Err(timeline());
    }
    Ok(())
}

/// Exact zero-based original-frame indices, not dense extracted sequence
/// numbers. A selected frame may only use the entry with its own index.
pub fn video_sequence(
    source: &InputSource,
    dimensions: (u32, u32),
) -> Result<BTreeMap<u64, PathBuf>> {
    let mut frames = BTreeMap::new();
    for (relative, file) in mask_image_names(source)? {
        let stem = relative
            .file_stem()
            .and_then(|name| name.to_str())
            .ok_or_else(timeline)?;
        let index = stem.strip_prefix("frame_").unwrap_or(stem);
        if index.is_empty() || !index.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(timeline());
        }
        let index = index.parse::<u64>().map_err(|_| timeline())?;
        let header = image_projection::inspect(&file)?;
        if (header.width, header.height) != dimensions || frames.insert(index, file).is_some() {
            return Err(timeline());
        }
    }
    Ok(frames)
}

#[derive(Debug)]
pub struct MaskedPixels {
    /// Background alpha only. No background role means RGB without alpha.
    pub training: DynamicImage,
    /// Independent binary foreground validity, omitted for a fully valid image.
    pub foreground: Option<GrayImage>,
}

type Gray16 = ImageBuffer<Luma<u16>, Vec<u16>>;

pub(super) fn decode_oriented(path: &Path) -> Result<DynamicImage> {
    image_projection::decode_mask_aligned_image(path).map_err(|error| {
        if error.io_error().is_some() {
            error
        } else {
            pairing()
        }
    })
}

fn alpha_plane(image: &DynamicImage) -> Gray16 {
    let rgba = image.to_rgba16();
    Gray16::from_fn(image.width(), image.height(), |x, y| {
        Luma([rgba.get_pixel(x, y)[3]])
    })
}

pub(super) fn external_validity(
    path: &Path,
    dimensions: (u32, u32),
    cancel: &CancellationToken,
) -> Result<Gray16> {
    if cancel.is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    let decoded = decode_oriented(path)?;
    if decoded.dimensions() != dimensions {
        return Err(pairing());
    }
    // Fully opaque RGBA grayscale masks use their luminance, not a
    // meaningless constant alpha channel.
    let mask = if crate::video::image_sequence::has_native_transparency(&decoded) {
        alpha_plane(&decoded)
    } else {
        decoded.into_luma16()
    };
    if cancel.is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    Ok(mask)
}

pub(super) fn validity(
    source: &DynamicImage,
    mask: Option<&ViewMask>,
    cancel: &CancellationToken,
) -> Result<Option<Gray16>> {
    if cancel.is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    let mut plane = match mask {
        None => return Ok(None),
        Some(ViewMask::SourceAlpha) if !source.color().has_alpha() => return Ok(None),
        Some(
            ViewMask::SourceAlpha | ViewMask::GeneratedCombined(_, CustomViewMask::SourceAlpha),
        ) => {
            if !source.color().has_alpha() {
                return Err(pairing());
            }
            alpha_plane(source)
        }
        Some(ViewMask::Ai(..) | ViewMask::Combined(..)) => return Err(pairing()),
        Some(ViewMask::Generated(mask)) => {
            if mask.dimensions() != source.dimensions() {
                return Err(pairing());
            }
            return Ok(Some(Gray16::from_fn(
                mask.width(),
                mask.height(),
                |x, y| Luma([u16::from(mask.get_pixel(x, y)[0]) * 257]),
            )));
        }
        Some(
            ViewMask::External(path)
            | ViewMask::GeneratedCombined(_, CustomViewMask::External(path)),
        ) => external_validity(path, source.dimensions(), cancel)?,
    };
    if let Some(ViewMask::GeneratedCombined(generated, _)) = mask {
        if generated.dimensions() != plane.dimensions() {
            return Err(pairing());
        }
        for (custom, ai) in plane.rows_mut().zip(generated.rows()) {
            if cancel.is_cancelled() {
                return Err(SplatError::Cancelled);
            }
            for (value, keep) in custom.zip(ai) {
                value[0] = value[0].min(u16::from(keep[0]) * 257);
            }
        }
    }
    if cancel.is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    Ok(Some(plane))
}

pub(super) fn strict_foreground(mask: Gray16) -> GrayImage {
    GrayImage::from_fn(mask.width(), mask.height(), |x, y| {
        Luma([if mask.get_pixel(x, y)[0] >= 32_768 {
            255
        } else {
            0
        }])
    })
}

/// Compose roles on already orientation-normalized pixels, before any resize,
/// reprojection or feature extraction. Never modify the original image.
pub fn compose_pixels(
    source: DynamicImage,
    roles: &ViewMasks,
    cancel: &CancellationToken,
) -> Result<MaskedPixels> {
    let background = validity(&source, roles.background.as_ref(), cancel)?;
    let generated_background = roles.background.as_ref().is_some_and(ViewMask::generated);
    let ai_with_alpha = source.color().has_alpha()
        && (generated_background || roles.foreground.as_ref().is_some_and(ViewMask::generated));
    let preserve_alpha = ai_with_alpha && generated_background;
    // An external white mask is a no-op, not a reason to introduce a
    // full-image alpha target on an RGB view. Explicit SourceAlpha keeps its
    // historical channel semantics, including fully opaque source alpha.
    let background = background.filter(|mask| {
        matches!(roles.background, Some(ViewMask::SourceAlpha))
            || preserve_alpha
            || mask.pixels().any(|value| value[0] < u16::MAX)
    });
    let foreground = validity(&source, roles.foreground.as_ref(), cancel)?.map(strict_foreground);
    let foreground = foreground.filter(|mask| mask.pixels().any(|pixel| pixel[0] == 0));
    let high_precision = matches!(
        &source,
        DynamicImage::ImageRgb16(_)
            | DynamicImage::ImageRgba16(_)
            | DynamicImage::ImageLuma16(_)
            | DynamicImage::ImageLumaA16(_)
    );
    let training = match (background, high_precision) {
        (Some(alpha), true) => {
            let mut rgba = source.into_rgba16();
            for (row, validity) in rgba.rows_mut().zip(alpha.rows()) {
                if cancel.is_cancelled() {
                    return Err(SplatError::Cancelled);
                }
                for (pixel, value) in row.zip(validity) {
                    pixel[3] = if preserve_alpha {
                        pixel[3].min(value[0])
                    } else {
                        value[0]
                    };
                }
            }
            DynamicImage::ImageRgba16(rgba)
        }
        (Some(alpha), false) => {
            let mut rgba = source.into_rgba8();
            for (row, validity) in rgba.rows_mut().zip(alpha.rows()) {
                if cancel.is_cancelled() {
                    return Err(SplatError::Cancelled);
                }
                for (pixel, value) in row.zip(validity) {
                    let value = ((u32::from(value[0]) + 128) / 257) as u8;
                    pixel[3] = if preserve_alpha {
                        pixel[3].min(value)
                    } else {
                        value
                    };
                }
            }
            DynamicImage::ImageRgba8(rgba)
        }
        // Ignoring moving foreground must not turn transparent source pixels
        // into an opaque training backdrop for CLI/MCP inputs either.
        (None, _) if ai_with_alpha && roles.background.is_none() => source,
        (None, true) => DynamicImage::ImageRgb16(source.into_rgb16()),
        (None, false) => DynamicImage::ImageRgb8(source.into_rgb8()),
    };
    Ok(MaskedPixels {
        training,
        foreground,
    })
}

impl MaskedPixels {
    /// Combined effective region for COLMAP and auxiliary supervision only.
    /// Do not use this as a Brush background-alpha target.
    pub fn effective_mask(&self) -> Result<Option<GrayImage>> {
        if self
            .foreground
            .as_ref()
            .is_some_and(|mask| mask.dimensions() != self.training.dimensions())
        {
            return Err(pairing());
        }
        if self.foreground.is_none()
            && !crate::video::image_sequence::has_native_transparency(&self.training)
        {
            return Ok(None);
        }
        let alpha = self.training.to_rgba8();
        Ok(Some(GrayImage::from_fn(
            alpha.width(),
            alpha.height(),
            |x, y| {
                let valid = self
                    .foreground
                    .as_ref()
                    .is_none_or(|mask| mask.get_pixel(x, y)[0] == 255);
                Luma([if valid { alpha.get_pixel(x, y)[3] } else { 0 }])
            },
        )))
    }

    /// For the existing Lanczos3 preparation filter, conservatively discard
    /// every destination pixel whose filter support includes ignored pixels.
    /// Keep background alpha independent, even on the ignored output pixels.
    pub fn resize_lanczos3(
        self,
        width: u32,
        height: u32,
        cancel: &CancellationToken,
    ) -> Result<Self> {
        if cancel.is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        if width == 0
            || height == 0
            || u64::from(width) * u64::from(height) > crate::video::panorama::MAX_DECODE_BYTES / 8
        {
            return Err(pairing());
        }
        if self
            .foreground
            .as_ref()
            .is_some_and(|mask| mask.dimensions() != self.training.dimensions())
        {
            return Err(pairing());
        }
        if self.training.dimensions() == (width, height) {
            return Ok(self);
        }
        let foreground = self
            .foreground
            .as_ref()
            .map(|mask| resize_validity_lanczos3(mask, width, height, cancel))
            .transpose()?;
        let training =
            self.training
                .resize_exact(width, height, image::imageops::FilterType::Lanczos3);
        if cancel.is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        Ok(Self {
            training,
            foreground,
        })
    }
}

fn support(index: u32, input: u32, output: u32) -> (usize, usize) {
    // image's resize uses the center (index + 0.5) * ratio in source-edge
    // coordinates. Match the confirmed OOOBrush strict foreground sampler,
    // including all taps at the edges of the support (f32 arithmetic).
    let ratio = input as f32 / output as f32;
    let radius = 3.0 * ratio.max(1.0);
    let center = (index as f32 + 0.5) * ratio;
    let start = ((center - radius).floor() as i64).clamp(0, i64::from(input) - 1);
    let end = ((center + radius).ceil() as i64).clamp(start + 1, i64::from(input));
    (start as usize, end as usize)
}

pub(crate) fn resize_validity_lanczos3(
    mask: &GrayImage,
    width: u32,
    height: u32,
    cancel: &CancellationToken,
) -> Result<GrayImage> {
    if mask.dimensions() == (width, height) {
        return Ok(mask.clone());
    }
    if mask.width() == 0
        || mask.height() == 0
        || width == 0
        || height == 0
        || u64::from(width) * u64::from(mask.height())
            > crate::video::panorama::MAX_DECODE_BYTES / 4
    {
        return Err(pairing());
    }
    let mut horizontal = GrayImage::new(width, mask.height());
    let x_bounds = (0..width)
        .map(|x| support(x, mask.width(), width))
        .collect::<Vec<_>>();
    // Separable prefix counts avoid an O(radius^2) cost for large reductions.
    let mut prefix = vec![0u64; mask.width() as usize + 1];
    for (y, row) in mask.rows().enumerate() {
        if cancel.is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        for (x, value) in row.enumerate() {
            prefix[x + 1] = prefix[x] + u64::from(value[0] != 255);
        }
        for (x, (start, end)) in x_bounds.iter().copied().enumerate() {
            horizontal.put_pixel(
                x as u32,
                y as u32,
                Luma([if prefix[start] == prefix[end] { 255 } else { 0 }]),
            );
        }
    }
    let mut result = GrayImage::new(width, height);
    let y_bounds = (0..height)
        .map(|y| support(y, mask.height(), height))
        .collect::<Vec<_>>();
    prefix.resize(mask.height() as usize + 1, 0);
    for x in 0..width {
        if cancel.is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        for y in 0..horizontal.height() {
            prefix[y as usize + 1] =
                prefix[y as usize] + u64::from(horizontal.get_pixel(x, y)[0] != 255);
        }
        for (y, (start, end)) in y_bounds.iter().copied().enumerate() {
            result.put_pixel(
                x,
                y as u32,
                Luma([if prefix[start] == prefix[end] { 255 } else { 0 }]),
            );
        }
    }
    Ok(result)
}

/// Bilinear reprojection validity for already-matched pixel-center
/// coordinates. ERP longitude wraps; points outside the non-wrapped domain
/// are conservatively invalid. Every nonzero contributing tap must be valid.
pub fn bilinear_valid(mask: &GrayImage, x: f64, y: f64, wrap_x: bool) -> bool {
    if !x.is_finite() || !y.is_finite() || mask.width() == 0 || mask.height() == 0 {
        return false;
    }
    let width = f64::from(mask.width());
    let height = f64::from(mask.height());
    if y < 0.0 || y > height - 1.0 || (!wrap_x && (x < 0.0 || x > width - 1.0)) {
        return false;
    }
    let x = if wrap_x {
        let wrapped = x.rem_euclid(width);
        if wrapped >= width {
            0.0
        } else {
            wrapped
        }
    } else {
        x
    };
    let x0 = x.floor() as u32;
    let y0 = y.floor() as u32;
    let x1 = if wrap_x {
        (x0 + 1) % mask.width()
    } else {
        (x0 + 1).min(mask.width() - 1)
    };
    let y1 = (y0 + 1).min(mask.height() - 1);
    let x_taps = [(x0, 1.0 - x.fract()), (x1, x.fract())];
    let y_taps = [(y0, 1.0 - y.fract()), (y1, y.fract())];
    x_taps.iter().all(|(x, wx)| {
        y_taps
            .iter()
            .all(|(y, wy)| wx * wy == 0.0 || mask.get_pixel(*x, *y)[0] == 255)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};
    use serde_json::json;

    fn gray(path: &Path, width: u32, height: u32, value: u8) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        GrayImage::from_pixel(width, height, Luma([value]))
            .save(path)
            .unwrap();
    }

    fn folder(path: &Path) -> MaskSource {
        MaskSource::External {
            source: InputSource::ImageFolder {
                path: path.to_path_buf(),
            },
            identity: None,
        }
    }

    fn combined(custom: CustomMaskSource) -> MaskSource {
        MaskSource::Combined {
            recipe: Box::new(
                serde_json::from_value(json!({"version":1,"target":"person"})).unwrap(),
            ),
            custom,
        }
    }

    #[test]
    fn combined_wire_accepts_one_custom_layer_and_checks_the_recipe() {
        let recipe = json!({"version":1,"positive":[[5000,5000]]});
        let wire = |custom| json!({"kind":"combined","recipe":recipe,"custom":custom});
        for custom in [
            json!({"kind":"sourceAlpha"}),
            json!({"kind":"external","source":{"kind":"video","path":"mask.mp4"},"identity":"saved"}),
        ] {
            let source: MaskSource = serde_json::from_value(wire(custom.clone())).unwrap();
            assert_eq!(serde_json::to_value(&source).unwrap()["custom"], custom);
            assert!(source.recipe().is_some());
            assert_eq!(source.external().is_some(), !source.uses_source_alpha());
        }
        for custom in [
            json!(null),
            json!({"kind":"ai","recipe":recipe}),
            wire(json!({"kind":"sourceAlpha"})),
            json!({"kind":"sourceAlpha","custom":{"kind":"external"}}),
            json!({"kind":"external","source":{"kind":"images","paths":[]},"recipe":recipe}),
        ] {
            assert!(serde_json::from_value::<MaskSource>(wire(custom)).is_err());
        }
        let invalid: MaterialMasks = serde_json::from_value(json!({
            "foreground":{"kind":"combined","recipe":{"version":1},"custom":{"kind":"sourceAlpha"}}
        }))
        .unwrap();
        assert!(invalid.authorized_paths().is_err());
    }

    #[test]
    fn combined_alpha_uses_ai_admission_and_original_still_indices() {
        let masks: MaterialMasks = serde_json::from_value(json!({
            "background":{"kind":"combined","custom":{"kind":"sourceAlpha"},
                "recipe":{"version":1,"automatic":true,"overrides":[{"frame":1,"target":"person"}]}}
        }))
        .unwrap();
        assert!(masks.uses_ai() && masks.needs_detector());
        assert!(!masks.is_legacy_equivalent(true));
        assert!(masks.check_ai_source(Some("old"), "new", None).is_err());
        assert!(masks
            .check_plan(&crate::video::FramePlan::default())
            .is_err());
        let views = [false, true].map(|has_alpha| ImageView {
            relative_name: "view.png".into(),
            path: "view.png".into(),
            dimensions: (4, 3),
            has_alpha,
        });
        let paired = masks.pair_images(&views, false).unwrap();
        assert!(matches!(paired[0].background, Some(ViewMask::Ai(_, 0))));
        assert!(matches!(
            paired[1].background,
            Some(ViewMask::Combined(_, 1, CustomViewMask::SourceAlpha))
        ));
        assert!(masks.pair_images(&views, true).is_err());
        assert!(masks.pair_images(&views[1..], false).is_err());
        assert!(masks
            .pair_images(&[views[0].clone(), views[0].clone()], false)
            .is_err());
        assert!(MaterialMasks {
            foreground: Some(MaskSource::SourceAlpha),
            ..masks
        }
        .frozen()
        .is_err());
    }

    #[test]
    fn combined_external_authorizes_pairs_and_freezes_the_custom_files() {
        use crate::pipeline::{access::InvocationAccess, inputs::GenerationInputs};

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("masks");
        let images = root.path().join("images");
        let make = || MaterialMasks {
            background: Some(combined(CustomMaskSource::External {
                source: InputSource::ImageFolder { path: dir.clone() },
                identity: None,
            })),
            foreground: None,
        };
        // Declarations must be visible to the access check before any I/O.
        assert_eq!(make().declared_paths(), std::slice::from_ref(&dir));
        for name in ["a.png", "b.png"] {
            gray(&images.join(name), 4, 3, 170);
            gray(&dir.join(name), 4, 3, 255);
        }
        let inputs: GenerationInputs = serde_json::from_value(json!({
            "mode":"materials","items":[{"id":"still","source":{"kind":"imageFolder","path":images},
                "masks":make()}]
        }))
        .unwrap();
        let allowed = std::fs::canonicalize(&images).unwrap();
        let masks_root = std::fs::canonicalize(&dir).unwrap();
        assert!(InvocationAccess::restricted(vec![allowed.clone()])
            .authorize_inputs(&inputs)
            .unwrap_err()
            .to_string()
            .contains("PATH_NOT_AUTHORIZED"));
        InvocationAccess::restricted(vec![allowed, masks_root.clone()])
            .authorize_inputs(&inputs)
            .unwrap();
        let mut views = image_views(&InputSource::ImageFolder { path: images }).unwrap();
        views.reverse();
        let masks = make().frozen().unwrap();
        let paths = masks.authorized_paths().unwrap();
        assert_eq!(paths.len(), 3);
        let role = masks.background.as_ref().unwrap();
        let (source, Some(identity)) = role.external_binding().unwrap() else {
            panic!()
        };
        assert_eq!(identity, stamp(source).unwrap());
        assert_eq!(source.path(), masks_root.as_path());
        for (index, pair) in masks.pair_images(&views, false).unwrap().iter().enumerate() {
            let Some(ViewMask::Combined(_, frame, CustomViewMask::External(path))) =
                &pair.background
            else {
                panic!()
            };
            assert_eq!(*frame, index as u64);
            assert_eq!(path.file_name(), views[index].path.file_name());
            assert!(paths.contains(path));
        }
        assert!(MaterialMasks {
            foreground: Some(folder(&dir)),
            ..make()
        }
        .frozen()
        .is_err());
        let cancel = CancellationToken::new();
        let key = masks.content_identity(&cancel).unwrap();
        assert_eq!(key, make().content_identity(&cancel).unwrap());
        let mut revised = serde_json::to_value(&masks).unwrap();
        revised["background"]["recipe"]["target"] = json!("shoe");
        let revised: MaterialMasks = serde_json::from_value(revised).unwrap();
        assert_ne!(key, revised.content_identity(&cancel).unwrap());
        assert_ne!(
            key,
            MaterialMasks {
                background: None,
                foreground: masks.background.clone()
            }
            .content_identity(&cancel)
            .unwrap()
        );
        gray(&dir.join("extra.png"), 4, 3, 255);
        assert!(masks.check_identities().is_err());
        assert!(masks.frozen().is_err());
        assert!(masks.content_identity(&cancel).is_err());
        assert_ne!(key, make().content_identity(&cancel).unwrap());
        assert!(make().pair_images(&views, false).is_err());
    }

    #[test]
    fn two_roles_pair_by_relative_names_and_freeze_independently() {
        let root = tempfile::tempdir().unwrap();
        let images = root.path().join("images");
        let bg = root.path().join("bg");
        let fg = root.path().join("fg");
        for (name, size) in [("shot_1.jpg", (4, 6)), ("shot_2.png", (6, 4))] {
            gray(&images.join(name), size.0, size.1, 128);
            gray(&bg.join(format!("{name}.png")), size.0, size.1, 64);
            gray(
                &fg.join(Path::new(name).with_extension("png")),
                size.0,
                size.1,
                255,
            );
        }
        let views = image_views(&InputSource::ImageFolder { path: images }).unwrap();
        let binding = MaterialMasks {
            background: Some(folder(&bg)),
            foreground: Some(folder(&fg)),
        }
        .frozen()
        .unwrap();
        let paired = binding.pair_images(&views, false).unwrap();
        assert_eq!(paired.len(), 2);
        assert!(paired
            .iter()
            .all(|record| record.background.is_some() && record.foreground.is_some()));
        gray(&bg.join("shot_1.jpg.png"), 8, 6, 64);
        assert!(binding.check_identities().is_err());
    }

    #[test]
    fn ambiguity_dimensions_and_duplicate_role_are_rejected() {
        let root = tempfile::tempdir().unwrap();
        let image = root.path().join("images/a.png");
        let dir = root.path().join("masks");
        gray(&image, 4, 6, 128);
        gray(&dir.join("a.png"), 4, 6, 255);
        let views = image_views(&InputSource::Images { paths: vec![image] }).unwrap();
        let one = MaterialMasks {
            background: Some(folder(&dir)),
            foreground: None,
        };
        assert!(one.pair_images(&views, false).is_ok());
        gray(&dir.join("a.png.png"), 4, 6, 128);
        assert!(one.pair_images(&views, false).is_err());
        std::fs::remove_file(dir.join("a.png.png")).unwrap();
        gray(&dir.join("a.png"), 6, 4, 255);
        assert!(one.pair_images(&views, false).is_err());
        assert!(MaterialMasks {
            background: Some(folder(&dir)),
            foreground: Some(folder(&dir))
        }
        .frozen()
        .is_err());
        assert!(MaterialMasks {
            background: Some(MaskSource::SourceAlpha),
            foreground: Some(MaskSource::SourceAlpha)
        }
        .frozen()
        .is_err());
    }

    #[test]
    fn combined_pixels_limit_completed_edits_before_writing_separate_roles() {
        let root = tempfile::tempdir().unwrap();
        let bg = root.path().join("background.png");
        let fg = root.path().join("foreground.png");
        Gray16::from_raw(5, 1, vec![0, 12345, 60000, 65535, 60000])
            .unwrap()
            .save(&bg)
            .unwrap();
        Gray16::from_raw(5, 1, vec![65535, 32767, 32768, 0, 65535])
            .unwrap()
            .save(&fg)
            .unwrap();
        let image = DynamicImage::ImageRgba16(ImageBuffer::from_fn(5, 1, |x, _| {
            Rgba([1, 2, 3, [65535, 35000, 50000, 0, 12345][x as usize]])
        }));
        let recipe = combined(CustomMaskSource::SourceAlpha {})
            .checked_recipe(1)
            .unwrap()
            .unwrap();
        let resolved = |path, pixels| {
            ViewMask::Combined(recipe.clone(), 0, CustomViewMask::External(path))
                .with_generated(GrayImage::from_raw(5, 1, pixels).unwrap())
                .unwrap()
        };
        // 255 includes a finished "keep" stroke. Neither role may use it
        // to recover a pixel discarded by that role's custom input.
        let roles = ViewMasks {
            background: Some(resolved(bg, vec![255, 255, 71, 255, 255])),
            foreground: Some(resolved(fg, vec![0, 255, 128, 255, 127])),
        };
        let cancel = CancellationToken::new();
        let composed = compose_pixels(image.clone(), &roles, &cancel).unwrap();
        let rgba = composed.training.as_rgba16().unwrap();
        assert_eq!(
            rgba.pixels().map(|p| p[3]).collect::<Vec<_>>(),
            [0, 12345, 71 * 257, 0, 12345]
        );
        assert_eq!(
            composed.foreground.as_ref().unwrap().as_raw(),
            &[0, 0, 255, 0, 0]
        );
        assert_eq!(
            composed.effective_mask().unwrap().unwrap().as_raw(),
            &[0, 0, 71, 0, 0]
        );
        let image_path = root.path().join("src.png");
        image.save(&image_path).unwrap();
        let view = prepare_view(
            root.path(),
            "v.png",
            &image_path,
            &roles,
            None,
            false,
            &cancel,
        )
        .unwrap();
        assert_eq!(view.usable_pixels, 1);
        assert!(view.background_transparent && view.foreground_sha256.is_some());
        assert_eq!(
            decode_oriented(&root.path().join("frames/v.png")).unwrap(),
            composed.training
        );
        assert_eq!(
            read_strict_mask(&root.path().join("foreground_masks/v.png.png"), (5, 1)).unwrap(),
            composed.foreground.unwrap()
        );
    }

    #[test]
    fn combined_source_alpha_is_soft_for_background_and_binary_for_foreground() {
        let image = DynamicImage::ImageRgba8(RgbaImage::from_fn(4, 1, |x, _| {
            Rgba([9, 8, 7, [0, 127, 128, 255][x as usize]])
        }));
        let generated = |values| {
            ViewMask::GeneratedCombined(
                GrayImage::from_raw(4, 1, values).unwrap(),
                CustomViewMask::SourceAlpha,
            )
        };
        let cancel = CancellationToken::new();
        let background = ViewMasks {
            background: Some(generated(vec![255, 255, 70, 255])),
            foreground: None,
        };
        let composed = compose_pixels(image.clone(), &background, &cancel).unwrap();
        assert_eq!(
            composed
                .training
                .to_rgba8()
                .pixels()
                .map(|p| p[3])
                .collect::<Vec<_>>(),
            [0, 127, 70, 255]
        );
        assert!(composed.foreground.is_none());
        let foreground = ViewMasks {
            background: None,
            foreground: Some(generated(vec![255, 255, 128, 127])),
        };
        let composed = compose_pixels(image.clone(), &foreground, &cancel).unwrap();
        assert_eq!(composed.training, image);
        assert_eq!(composed.foreground.unwrap().as_raw(), &[0, 0, 255, 0]);
        assert!(compose_pixels(DynamicImage::new_rgb8(4, 1), &foreground, &cancel).is_err());
        assert!(compose_pixels(DynamicImage::new_rgba8(3, 1), &foreground, &cancel).is_err());
        cancel.cancel();
        assert!(matches!(
            compose_pixels(image, &foreground, &cancel),
            Err(SplatError::Cancelled)
        ));
    }

    #[test]
    fn single_layer_content_keeps_the_original_role_tags_and_hash_order() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("mask.png");
        gray(&file, 2, 2, 120);
        let file = std::fs::canonicalize(file).unwrap();
        let recipe: Recipe = serde_json::from_value(json!({"version":1,"automatic":true})).unwrap();
        let cancel = CancellationToken::new();
        let old = MaterialMasks {
            background: Some(folder(root.path())),
            foreground: Some(MaskSource::Ai {
                recipe: Box::new(recipe.clone()),
            }),
        };
        let mut hash = Sha256::new();
        hash.update(b"material-mask-content-v1");
        hash.update([2u8]);
        let path = file.as_os_str().as_encoded_bytes();
        hash.update((path.len() as u64).to_le_bytes());
        hash.update(path);
        hash.update(crate::video::panorama::fingerprint_cancellable(&file, &cancel).unwrap());
        hash.update([3u8]);
        hash.update(Sha256::digest(
            serde_json::to_vec(&recipe.revisions()).unwrap(),
        ));
        hash.update(Sha256::digest(serde_json::to_vec(&recipe).unwrap()));
        assert_eq!(
            old.content_identity(&cancel).unwrap(),
            format!("{:x}", hash.finalize())
        );
        let mut hash = Sha256::new();
        hash.update(b"material-mask-content-v1");
        hash.update([1u8, 0]);
        let alpha = MaterialMasks {
            background: Some(MaskSource::SourceAlpha),
            foreground: None,
        };
        assert_eq!(
            alpha.content_identity(&cancel).unwrap(),
            format!("{:x}", hash.finalize())
        );
    }

    #[test]
    fn both_roles_preserve_background_alpha_and_independent_foreground() {
        let root = tempfile::tempdir().unwrap();
        let external = root.path().join("foreground.png");
        // Opaque RGBA mask must use its black/white luminance.
        RgbaImage::from_fn(2, 1, |x, _| {
            if x == 0 {
                Rgba([0, 0, 0, 255])
            } else {
                Rgba([255, 255, 255, 255])
            }
        })
        .save(&external)
        .unwrap();
        let source = DynamicImage::ImageRgba8(RgbaImage::from_pixel(2, 1, Rgba([120, 80, 60, 70])));
        let composed = compose_pixels(
            source.clone(),
            &ViewMasks {
                background: Some(ViewMask::SourceAlpha),
                foreground: Some(ViewMask::External(external)),
            },
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(composed.training, source);
        assert_eq!(composed.foreground.as_ref().unwrap().as_raw(), &[0, 255]);
        assert_eq!(
            composed.effective_mask().unwrap().unwrap().as_raw(),
            &[0, 70]
        );
        let foreground_only = compose_pixels(
            source,
            &ViewMasks {
                background: None,
                foreground: Some(ViewMask::SourceAlpha),
            },
            &CancellationToken::new(),
        )
        .unwrap();
        assert!(!foreground_only.training.color().has_alpha());
        assert_eq!(foreground_only.foreground.unwrap().as_raw(), &[0, 0]);
    }

    #[test]
    fn video_sequences_use_original_indices_and_reject_duplicate_spellings() {
        let root = tempfile::tempdir().unwrap();
        gray(&root.path().join("frame_0000000000.png"), 2, 3, 0);
        gray(&root.path().join("frame_0000000017.png"), 2, 3, 255);
        let source = InputSource::ImageFolder {
            path: root.path().to_owned(),
        };
        let map = video_sequence(&source, (2, 3)).unwrap();
        assert!(map.contains_key(&0) && map.contains_key(&17) && !map.contains_key(&1));
        gray(&root.path().join("17.png"), 2, 3, 0);
        assert!(video_sequence(&source, (2, 3)).is_err());
    }

    #[test]
    fn nested_model_image_names_and_legacy_equivalence_are_distinct() {
        let root = tempfile::tempdir().unwrap();
        let img = root.path().join("images/cam/a.png");
        let masks = root.path().join("masks");
        gray(&img, 2, 2, 90);
        gray(&masks.join("cam/a.png"), 2, 2, 0);
        let view = ImageView {
            relative_name: "cam/a.png".into(),
            path: img,
            dimensions: (2, 2),
            has_alpha: false,
        };
        let binding = MaterialMasks {
            background: Some(folder(&masks)),
            foreground: None,
        };
        assert!(binding.pair_images(&[view], false).is_ok());
        assert!(!binding.is_legacy_equivalent(false));
        assert!(MaterialMasks::default().is_legacy_equivalent(false));
        assert!(!MaterialMasks::default().is_legacy_equivalent(true));
        assert!(MaterialMasks {
            background: Some(MaskSource::SourceAlpha),
            foreground: None
        }
        .is_legacy_equivalent(true));
    }

    #[test]
    fn foreground_resize_cannot_leak_ignored_rgb_or_alpha_into_valid_outputs() {
        let valid = GrayImage::from_fn(64, 48, |x, y| {
            Luma([if (30..=32).contains(&x) && (20..=22).contains(&y) {
                0
            } else {
                255
            }])
        });
        let a = RgbaImage::from_fn(64, 48, |_, _| Rgba([40, 70, 90, 100]));
        let b = RgbaImage::from_fn(64, 48, |x, y| {
            if valid.get_pixel(x, y)[0] == 0 {
                Rgba([255, 20, 1, 255])
            } else {
                *a.get_pixel(x, y)
            }
        });
        let token = CancellationToken::new();
        for (width, height) in [(32, 24), (80, 61), (64, 24)] {
            let make = |pixels| {
                MaskedPixels {
                    training: DynamicImage::ImageRgba8(pixels),
                    foreground: Some(valid.clone()),
                }
                .resize_lanczos3(width, height, &token)
                .unwrap()
            };
            let left = make(a.clone());
            let right = make(b.clone());
            assert_eq!(left.foreground, right.foreground);
            let mask = left.foreground.unwrap();
            assert!(mask.pixels().any(|pixel| pixel[0] == 0));
            assert!(mask.pixels().any(|pixel| pixel[0] == 255));
            for (x, y, pixel) in mask.enumerate_pixels() {
                if pixel[0] == 255 {
                    assert_eq!(
                        left.training.get_pixel(x, y),
                        right.training.get_pixel(x, y),
                        "{x},{y} {width}x{height}"
                    );
                }
            }
        }
    }

    #[test]
    fn projected_validity_checks_each_contributing_tap_and_wraps_only_longitude() {
        let mut mask = GrayImage::from_pixel(4, 3, Luma([255]));
        mask.put_pixel(0, 0, Luma([0]));
        assert!(bilinear_valid(&mask, 1.0, 0.0, false));
        assert!(!bilinear_valid(&mask, 0.5, 0.0, false));
        assert!(!bilinear_valid(&mask, 3.5, 0.0, true));
        assert!(bilinear_valid(&mask, 3.5, 1.0, true));
        assert!(!bilinear_valid(&mask, 3.5, 1.0, false));
        assert!(!bilinear_valid(&mask, 1.0, -0.01, true));
        assert!(!bilinear_valid(&mask, f64::NAN, 1.0, true));
    }
}
