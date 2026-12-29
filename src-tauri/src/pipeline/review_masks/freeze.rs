//! Freeze only information lost by composing AI with source alpha / custom
//! validity. RGB stays in the existing lossless training frames, including
//! beneath transparent pixels. No inference cache is consulted at review.
use super::*;
use crate::pipeline::material_masks::{CustomViewMask, ViewMask, ViewMasks};
use image::GenericImageView;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::pipeline) struct Receipt {
    pub(super) source: String,
    pub(super) frame: u64,
    pub(super) native: [u32; 2],
    pub(super) source_alpha: bool,
    pub(super) background: Option<Plane>,
    pub(super) foreground: Option<Plane>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) edit: Option<Edit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Edit {
    pub generation: Uuid,
    pub previous_identity: String,
    pub before_sha256: String,
    pub patch_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Plane {
    /// A missing ceiling means the AI role was unrestricted. A missing
    /// referenced file is an error, never permission to paint through it.
    pub limit: Option<String>,
    pub excluded: u64,
}

pub(in crate::pipeline) struct Freeze<'a> {
    pub work: &'a Path,
    pub key: &'a str,
    pub frame: u64,
    pub roles: &'a ViewMasks,
    pub lens_native: Option<(u32, u32)>,
}

pub(in crate::pipeline::runner) fn source_key(item: &MaterialInput) -> Result<String> {
    Ok(digest(&serde_json::to_vec(&(
        "review-mask-source-v1",
        &item.id,
        &item.identity,
        &item.source,
        &item.masks,
    ))?))
}

fn limit_path(work: &Path, hash: &str) -> Result<PathBuf> {
    if !is_digest(hash) {
        return Err(invalid());
    }
    let path = work
        .join("mask-review-limits-v1")
        .join(format!("{hash}.png"));
    owned_path(work, &path)?;
    Ok(path)
}

fn save_limit(work: &Path, limit: DynamicImage, cancel: &CancellationToken) -> Result<String> {
    check(cancel)?;
    let dir = work.join("mask-review-limits-v1");
    owned_path(work, &dir)?;
    fs::create_dir_all(&dir)?;
    let temp = tempfile::Builder::new()
        .prefix(".plane-")
        .tempdir_in(&dir)?;
    let staged = temp.path().join("limit.png");
    masks::save_png(&limit, &staged)?;
    let hash = fingerprint(&staged, cancel)?;
    let path = limit_path(work, &hash)?;
    if !path.try_exists()? {
        fs::rename(staged, &path)?;
    }
    verify_hash(&path, &hash, cancel)?;
    Ok(hash)
}

impl Plane {
    pub(super) fn verify(&self, work: &Path, cancel: &CancellationToken) -> Result<()> {
        if let Some(hash) = &self.limit {
            verify_hash(&limit_path(work, hash)?, hash, cancel)?;
        }
        Ok(())
    }

    pub(super) fn read(
        &self,
        work: &Path,
        size: (u32, u32),
        cancel: &CancellationToken,
    ) -> Result<Option<DynamicImage>> {
        let Some(hash) = &self.limit else {
            return Ok(None);
        };
        let file = limit_path(work, hash)?;
        Ok(Some(verified_image(&file, hash, size, cancel)?))
    }
}

impl Freeze<'_> {
    pub(in crate::pipeline) fn capture(
        self,
        image: &DynamicImage,
        target: Option<(u32, u32)>,
        cancel: &CancellationToken,
    ) -> Result<Box<Receipt>> {
        let native = image.dimensions();
        let size = target.unwrap_or(native);
        let freeze = |role: &Option<ViewMask>, foreground| -> Result<Option<Plane>> {
            let Some(role) = role.as_ref() else {
                return Ok(None);
            };
            let Some((_, frame)) = role.pending_ai() else {
                return Ok(None);
            };
            if frame != self.frame {
                return Err(invalid());
            }
            check(cancel)?;
            let limit = if let Some(lens_native) = self.lens_native {
                // The same independently resized custom plane caps both
                // eyes. Never infer its extent from a stitched AI result.
                insv_rig::masks::custom_plane(role, lens_native, size, foreground, cancel)?
                    .map(DynamicImage::ImageLuma8)
            } else {
                ordinary_limit(image, role, foreground, size, cancel)?
            };
            Ok(Some(Plane {
                limit: limit
                    .map(|limit| save_limit(self.work, limit, cancel))
                    .transpose()?,
                excluded: 0,
            }))
        };
        let background = freeze(&self.roles.background, false)?;
        let foreground = freeze(&self.roles.foreground, true)?;
        if background.is_none() && foreground.is_none() {
            return Err(invalid());
        }
        Ok(Box::new(Receipt {
            source: self.key.into(),
            frame: self.frame,
            native: [native.0, native.1],
            source_alpha: image.color().has_alpha(),
            background,
            foreground,
            edit: None,
        }))
    }
}

fn ordinary_limit(
    source: &DynamicImage,
    role: &ViewMask,
    foreground: bool,
    size: (u32, u32),
    cancel: &CancellationToken,
) -> Result<Option<DynamicImage>> {
    let custom = match role {
        ViewMask::Ai(..) => None,
        ViewMask::Combined(_, _, CustomViewMask::SourceAlpha) => Some(ViewMask::SourceAlpha),
        ViewMask::Combined(_, _, CustomViewMask::External(path)) => {
            Some(ViewMask::External(path.clone()))
        }
        _ => return Err(invalid()),
    };
    let mut bound = masks::validity(source, custom.as_ref(), cancel)?;
    // compose_pixels implicitly intersects generated background with native
    // alpha, even for an AI-only recipe. Retain native 16-bit precision.
    if !foreground && source.color().has_alpha() && custom != Some(ViewMask::SourceAlpha) {
        let alpha =
            masks::validity(source, Some(&ViewMask::SourceAlpha), cancel)?.ok_or_else(invalid)?;
        if let Some(limit) = &mut bound {
            for (row, native) in limit.rows_mut().zip(alpha.rows()) {
                check(cancel)?;
                for (value, alpha) in row.zip(native) {
                    value[0] = value[0].min(alpha[0]);
                }
            }
        } else {
            bound = Some(alpha);
        }
    }
    let Some(bound) = bound else { return Ok(None) };
    let limit = if foreground {
        let keep = masks::strict_foreground(bound);
        DynamicImage::ImageLuma8(if keep.dimensions() == size {
            keep
        } else {
            masks::resize_validity_lanczos3(&keep, size.0, size.1, cancel)?
        })
    } else {
        let mut alpha = DynamicImage::ImageLuma16(bound);
        if !matches!(
            source.color(),
            image::ColorType::L16
                | image::ColorType::La16
                | image::ColorType::Rgb16
                | image::ColorType::Rgba16
        ) {
            alpha = DynamicImage::ImageLuma8(alpha.into_luma8());
        }
        if alpha.dimensions() == size {
            alpha
        } else {
            alpha.resize_exact(size.0, size.1, image::imageops::FilterType::Lanczos3)
        }
    };
    check(cancel)?;
    Ok(Some(limit))
}

impl Receipt {
    pub(super) fn plane(&self, role: Role) -> Result<&Plane> {
        match role {
            Role::Background => self.background.as_ref(),
            Role::Foreground => self.foreground.as_ref(),
        }
        .ok_or_else(invalid)
    }

    pub(in crate::pipeline) fn measure(
        &mut self,
        pixels: &masks::MaskedPixels,
        cancel: &CancellationToken,
    ) -> Result<()> {
        check(cancel)?;
        if let Some(bg) = &mut self.background {
            bg.excluded = match &pixels.training {
                DynamicImage::ImageRgba8(img) => img.pixels().filter(|p| p[3] < 128).count() as u64,
                DynamicImage::ImageRgba16(img) => {
                    img.pixels().filter(|p| p[3] < 32768).count() as u64
                }
                other if !other.color().has_alpha() => 0,
                _ => return Err(invalid()),
            };
        }
        check(cancel)?;
        if let Some(fg) = &mut self.foreground {
            fg.excluded = pixels.foreground.as_ref().map_or(0, |plane| {
                plane.as_raw().iter().filter(|&&p| p == 0).count() as u64
            });
        }
        check(cancel)
    }
}
