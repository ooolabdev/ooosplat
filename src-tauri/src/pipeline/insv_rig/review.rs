//! The reviewed coordinate system is the actual spherical COLMAP camera.
//! Invert a stroke through that camera's calibrated sampling taps, then
//! resample *only* that eye's selected AI plane into its training views.
//! Color is already in the sealed lossless files, even where alpha is zero.
use super::super::project::{training_name, Manifest};
use super::*;
use crate::pipeline::{
    material_masks::PreparedMaskView,
    runner::review_masks::{bad_request, verified_image, Draft, Observation, Paint, Role, View},
    stage_control::invalid_artifact as invalid,
};
use image::Luma;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub(in crate::pipeline::runner::insv_rig) struct ReviewArea {
    observed: u64,
    background: u64,
    foreground: u64,
}

impl ReviewArea {
    pub(in crate::pipeline::runner::insv_rig) fn capture(
        renderer: &insv::Stitcher,
        frame: usize,
        eye: usize,
        spherical: &insv::RigImage,
        alpha: Option<&GrayImage>,
        foreground: Option<&GrayImage>,
        cancel: &CancellationToken,
    ) -> Result<(Self, GrayImage)> {
        let optical = match alpha {
            None => spherical.mask.clone(),
            Some(_) if foreground.is_some_and(|v| v.as_raw().iter().all(|&x| x == 255)) => {
                spherical.foreground.clone().ok_or_else(invalid)?
            }
            Some(plane) => {
                let side = spherical.mask.height();
                let mut optical = GrayImage::new(2 * side, side);
                let bytes: &mut [u8] = optical.as_mut();
                renderer.visit_rig_mask(
                    frame,
                    eye,
                    RigView::Spherical,
                    side,
                    plane,
                    cancel,
                    |i, _| bytes[i] = 255,
                )?;
                optical
            }
        };
        let area = Self::measure(
            &optical,
            alpha.map(|_| &spherical.mask),
            spherical.foreground.as_ref(),
            cancel,
        )?;
        Ok((area, optical))
    }

    fn measure(
        optical: &GrayImage,
        alpha: Option<&GrayImage>,
        foreground: Option<&GrayImage>,
        cancel: &CancellationToken,
    ) -> Result<Self> {
        let mut area = Self {
            observed: 0,
            background: 0,
            foreground: 0,
        };
        if [alpha, foreground]
            .into_iter()
            .flatten()
            .any(|p| p.dimensions() != optical.dimensions())
        {
            return Err(invalid());
        }
        for (i, &v) in optical.as_raw().iter().enumerate() {
            if i % 65536 == 0 {
                check(cancel)?;
            }
            if v == 0 {
                continue;
            }
            if v != 255 {
                return Err(invalid());
            }
            area.observed += 1;
            area.background += u64::from(alpha.is_some_and(|p| p.as_raw()[i] < 128));
            area.foreground += u64::from(foreground.is_some_and(|p| p.as_raw()[i] == 0));
        }
        if area.observed == 0 {
            return Err(invalid());
        }
        Ok(area)
    }
}

pub(in crate::pipeline::runner) struct ReviewRig {
    directory: PathBuf,
    manifest: Manifest,
}

pub(in crate::pipeline::runner) struct RevisedEye {
    pub rig: InsvRig,
    pub masks: Box<LensMasks>,
    pub preview: GrayImage,
    pub changed: u64,
}

fn id(name: &str, eye: usize) -> Result<String> {
    Ok(format!("{}/{name}", EYES.get(eye).ok_or_else(invalid)?))
}

fn alpha(image: &DynamicImage) -> Result<GrayImage> {
    let rgba = image.as_rgba8().ok_or_else(invalid)?;
    Ok(GrayImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        Luma([rgba.get_pixel(x, y)[3]])
    }))
}

fn replace_alpha(image: &mut DynamicImage, plane: &GrayImage) -> Result<()> {
    let rgba = image.as_mut_rgba8().ok_or_else(invalid)?;
    if rgba.dimensions() != plane.dimensions() {
        return Err(invalid());
    }
    for (pixel, &v) in rgba.pixels_mut().zip(plane.as_raw()) {
        pixel[3] = v;
    }
    Ok(())
}

fn validity(keep: &GrayImage, alpha: Option<&GrayImage>) -> GrayImage {
    let mut result = keep.clone();
    if let Some(alpha) = alpha {
        for (valid, &a) in result.as_mut().iter_mut().zip(alpha.as_raw()) {
            if a == 0 {
                *valid = 0;
            }
        }
    }
    result
}

impl ReviewRig {
    pub(in crate::pipeline::runner) fn open(
        paths: &ProjectPaths,
        inputs: &InputCheckpoint,
        cancel: &CancellationToken,
    ) -> Result<Self> {
        let rig = inputs.insv_rig.as_ref().ok_or_else(invalid)?;
        let source = inputs.single_requested_source().ok_or_else(invalid)?;
        let manifest = Manifest::open(paths, rig)?;
        manifest.check_source(source)?;
        let directory = root(paths, rig)?;
        let background = match &inputs.request {
            GenerationInputs::Materials { items } => items
                .first()
                .and_then(|i| i.masks.as_deref())
                .is_some_and(|m| m.background.is_some()),
            _ => return Err(invalid()),
        };
        let mut expected = BTreeSet::new();
        for (name, frame) in &manifest.frames {
            if !manifest.attitudes.contains_key(frame) || !name.ends_with(".png") {
                return Err(invalid());
            }
            for eye in 0..2 {
                let key = id(name, eye)?;
                let area = manifest.review.get(&key).ok_or_else(invalid)?;
                if manifest.usable.get(&key).is_none_or(|v| *v > area.observed) {
                    return Err(invalid());
                }
                expected.insert(format!("images/{key}"));
                expected.insert(format!("masks/{key}.png"));
                expected.insert(format!("review_optical/{key}.png"));
                if background {
                    expected.insert(format!("foreground_masks/{key}.png"));
                }
                for face in 0..manifest.view_count() {
                    let dest = training_name(eye, face, name)?;
                    expected.insert(format!("train/{dest}"));
                    expected.insert(format!("valid/{dest}"));
                }
            }
        }
        if manifest.review.len() != 2 * manifest.frames.len()
            || manifest.usable.len() != manifest.review.len()
            || manifest.attitudes.len() != manifest.frames.len()
            || expected.len() != manifest.files.len()
        {
            return Err(invalid());
        }
        // Verify both cameras and every projection, including the unedited
        // eye, before allowing a new generation to reference any old file.
        for key in expected {
            check(cancel)?;
            manifest.verify(&directory, &key, cancel)?;
        }
        Ok(Self {
            directory,
            manifest,
        })
    }

    pub(in crate::pipeline::runner) fn check_selections(
        &self,
        paths: &ProjectPaths,
        name: &str,
        view: &PreparedMaskView,
        background: bool,
        foreground: bool,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let side = self.manifest.side;
        let masks = view.lens_masks.as_deref().ok_or_else(invalid)?;
        if view.dimensions != [2 * side, side]
            || !self.manifest.frames.contains_key(name)
            || masks.background.is_some() != background
            || masks.foreground.is_some() != foreground
        {
            return Err(invalid());
        }
        for key in [&masks.background, &masks.foreground]
            .into_iter()
            .flatten()
            .flatten()
        {
            let path = file(paths, key)?;
            if panorama::fingerprint_cancellable(&path, cancel)? != *key
                || image::image_dimensions(&path).ok() != Some((2 * side, side))
            {
                return Err(invalid());
            }
        }
        Ok(())
    }

    pub(in crate::pipeline::runner) fn area(
        &self,
        name: &str,
        eye: usize,
        role: Role,
    ) -> Result<(u64, u64)> {
        let area = self
            .manifest
            .review
            .get(&id(name, eye)?)
            .ok_or_else(invalid)?;
        Ok((
            area.observed,
            match role {
                Role::Background => area.background,
                Role::Foreground => area.foreground,
            },
        ))
    }

    fn image(
        &self,
        key: &str,
        size: (u32, u32),
        cancel: &CancellationToken,
    ) -> Result<DynamicImage> {
        let hash = self.manifest.files.get(key).ok_or_else(invalid)?;
        let file = self.directory.join(key);
        owned_path(&self.directory, &file)?;
        verified_image(&file, hash, size, cancel)
    }

    fn binary(&self, key: &str, size: (u32, u32), cancel: &CancellationToken) -> Result<GrayImage> {
        match self.image(key, size, cancel)? {
            DynamicImage::ImageLuma8(p) if p.as_raw().iter().all(|&v| matches!(v, 0 | 255)) => {
                Ok(p)
            }
            _ => Err(invalid()),
        }
    }

    pub(in crate::pipeline::runner) fn observe(
        &self,
        name: &str,
        eye: usize,
        role: Role,
        cancel: &CancellationToken,
    ) -> Result<Observation> {
        let key = id(name, eye)?;
        let size = (2 * self.manifest.side, self.manifest.side);
        let image = self.image(&format!("images/{key}"), size, cancel)?;
        let keep = match role {
            Role::Background => alpha(&image)?,
            Role::Foreground => {
                let dir = if image.color().has_alpha() {
                    "foreground_masks"
                } else {
                    "masks"
                };
                self.binary(&format!("{dir}/{key}.png"), size, cancel)?
            }
        };
        let optical = self.binary(&format!("review_optical/{key}.png"), size, cancel)?;
        Ok(Observation {
            rgb: image.into_rgb8(),
            keep,
            optical: Some(optical),
        })
    }
}

/// A calibration read is authorized by the enclosing task. Bind it again to
/// the exact admitted source and pose. No video payload or model is decoded.
fn renderer(
    inputs: &InputCheckpoint,
    manifest: &Manifest,
    frame: usize,
    cancel: &CancellationToken,
) -> Result<insv::Stitcher> {
    let GenerationInputs::Materials { items } = &inputs.request else {
        return Err(invalid());
    };
    let [item] = items.as_slice() else {
        return Err(invalid());
    };
    let source = inputs.single_requested_source().ok_or_else(invalid)?;
    let video = source.video.as_ref().ok_or_else(invalid)?;
    let rig = inputs.insv_rig.as_ref().ok_or_else(invalid)?;
    check(cancel)?;
    if item.source.identity()? != source.identity {
        return Err(invalid());
    }
    let clip = insv_source::recording(item.source.path())?;
    if clip.sources != source.originals
        || baseline(&clip).is_none_or(|b| {
            b.into_iter()
                .zip(rig.rear_center_m)
                .any(|(a, b)| (a - b).abs() > 1e-9)
        })
    {
        return Err(invalid());
    }
    let renderer = clip.prepare_cancellable(
        usize::try_from(video.total_frames).map_err(|_| invalid())?,
        video.fps,
        manifest.side,
        cancel,
    )?;
    let rotation = renderer
        .erp_to_rig(frame)?
        .map(|row| row.map(|v| (v * 1e8).round() as i32));
    if manifest.attitudes.get(&(frame as u64)) != Some(&rotation)
        || item.source.identity()? != source.identity
    {
        return Err(invalid());
    }
    Ok(renderer)
}

struct Projection<'a> {
    renderer: &'a insv::Stitcher,
    frame: usize,
    eye: usize,
    role: Role,
    old: &'a GrayImage,
    new: &'a GrayImage,
}

impl Projection<'_> {
    /// Confirm the previous projection pixel-for-pixel. This catches an
    /// incorrect sensor, stale selection or changed calibration even where
    /// the physical output is a strict four-tap foreground intersection.
    fn update(
        &self,
        view: RigView,
        previous: &GrayImage,
        cancel: &CancellationToken,
    ) -> Result<GrayImage> {
        let (w, h) = previous.dimensions();
        let mut next = GrayImage::new(w, h);
        let mut proof = GrayImage::new(w, h);
        let before: &mut [u8] = proof.as_mut();
        let after: &mut [u8] = next.as_mut();
        self.renderer.visit_rig_mask(
            self.frame,
            self.eye,
            view,
            h,
            self.old,
            cancel,
            |i, taps| {
                let sample = |plane| match self.role {
                    Role::Background => taps.alpha(plane),
                    Role::Foreground => taps.keep(plane),
                };
                before[i] = sample(self.old);
                after[i] = sample(self.new);
            },
        )?;
        if &proof != previous {
            return Err(invalid());
        }
        Ok(next)
    }
}

impl ReviewRig {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::pipeline::runner) fn revise(
        mut self,
        paths: &ProjectPaths,
        inputs: &InputCheckpoint,
        view: &View,
        native: [u32; 2],
        paint: &Paint,
        limit: Option<DynamicImage>,
        draft: &mut Draft,
        cancel: &CancellationToken,
    ) -> Result<RevisedEye> {
        let eye = view.eye.filter(|&i| i < 2).ok_or_else(invalid)?;
        let frame = usize::try_from(view.frame).map_err(|_| invalid())?;
        let name = &view.name;
        let key = id(name, eye)?;
        let size = (2 * self.manifest.side, self.manifest.side);
        if size != view.size
            || size != paint.marks.dimensions()
            || self.manifest.frames.get(name) != Some(&view.frame)
        {
            return Err(invalid());
        }
        let renderer = renderer(inputs, &self.manifest, frame, cancel)?;
        let source = inputs.single_requested_source().ok_or_else(invalid)?;
        let mut masks = source
            .mask_preparation
            .as_deref()
            .and_then(|set| set.views.get(name))
            .and_then(|v| v.lens_masks.clone())
            .ok_or_else(invalid)?;
        let keys = match view.role {
            Role::Background => masks.background.as_mut(),
            Role::Foreground => masks.foreground.as_mut(),
        }
        .ok_or_else(invalid)?;
        let old = read(paths, &keys[eye], size.1, cancel)?;
        let limit = match limit {
            None => None,
            Some(DynamicImage::ImageLuma8(p)) if p.dimensions() == size => Some(p),
            _ => return Err(invalid()),
        };
        if view.role == Role::Foreground
            && std::iter::once(&old)
                .chain(limit.iter())
                .any(|p| p.as_raw().iter().any(|&x| !matches!(x, 0 | 255)))
        {
            return Err(invalid());
        }
        if limit
            .as_ref()
            .is_some_and(|bound| old.as_raw().iter().zip(bound.as_raw()).any(|(a, b)| a > b))
        {
            return Err(invalid());
        }

        let optical = self.binary(&format!("review_optical/{key}.png"), size, cancel)?;
        let mut mapped = GrayImage::new(size.0, size.1);
        let marks: &mut [u8] = mapped.as_mut();
        let mut visited = 0;
        let mut outside = false;
        renderer.visit_rig_mask(
            frame,
            eye,
            RigView::Spherical,
            size.1,
            &old,
            cancel,
            |i, taps| {
                visited += 1;
                outside |= optical.as_raw()[i] == 0;
                let stamp = paint.marks.as_raw()[i];
                if stamp != 0 {
                    for j in taps.contributing_pixels() {
                        marks[j] = marks[j].max(stamp);
                    }
                }
            },
        )?;
        if outside || visited != optical.as_raw().iter().filter(|&&v| v != 0).count() {
            return Err(invalid());
        }
        let mut new = old.clone();
        if paint.apply_gray(&mapped, &mut new, limit.as_ref(), cancel)? == 0 {
            return Err(bad_request());
        }
        drop(mapped);
        let mut rig = inputs.insv_rig.clone().ok_or_else(invalid)?;
        rig.generation = Uuid::new_v4();
        let target = root(paths, &rig)?;
        draft.create(&target)?;
        let projection = Projection {
            renderer: &renderer,
            frame,
            eye,
            role: view.role,
            old: &old,
            new: &new,
        };
        let changed = self.update_spherical(&target, &key, &optical, &projection, cancel)?;
        for face in 0..self.manifest.view_count() {
            let dest = training_name(eye, face, name)?;
            self.update_training(&target, &dest, face, &projection, cancel)?;
        }
        drop(old);
        keys[eye] = freeze(paths, new, cancel)?;
        let preview_keys = keys.clone();
        let selection = Selection {
            masks: *masks,
            axis: renderer.erp_to_rig(frame)?[2],
            side: self.manifest.side,
        };
        let mut preview =
            selection.composite(paths, &preview_keys, (native[0], native[1]), cancel)?;
        if preview.dimensions() != size {
            preview = match view.role {
                Role::Foreground => {
                    material_masks::resize_validity_lanczos3(&preview, size.0, size.1, cancel)?
                }
                Role::Background => image::imageops::resize(
                    &preview,
                    size.0,
                    size.1,
                    image::imageops::FilterType::Lanczos3,
                ),
            };
        }

        // All new pixels were written to fresh files first. Only immutable
        // verified derivatives are shared, never a mutable partial cache.
        for key in self.manifest.files.keys() {
            check(cancel)?;
            let to = target.join(key);
            if !to.try_exists()? {
                draft.link(&self.directory.join(key), &to, cancel)?;
            }
            self.manifest.verify(&target, key, cancel)?;
        }
        self.manifest.check_source(source)?;
        let bytes = serde_json::to_vec(&self.manifest)?;
        draft.write(&target.join("manifest.json"), &bytes, cancel)?;
        rig.manifest_sha256 = Some(panorama::fingerprint_cancellable(
            &target.join("manifest.json"),
            cancel,
        )?);
        Ok(RevisedEye {
            rig,
            masks: Box::new(selection.masks),
            preview,
            changed,
        })
    }

    fn update_spherical(
        &mut self,
        target: &Path,
        key: &str,
        optical: &GrayImage,
        projection: &Projection<'_>,
        cancel: &CancellationToken,
    ) -> Result<u64> {
        let size = optical.dimensions();
        let image_key = format!("images/{key}");
        let feature_key = format!("masks/{key}.png");
        let fg_key = format!("foreground_masks/{key}.png");
        let mut image = self.image(&image_key, size, cancel)?;
        let mut background = image
            .color()
            .has_alpha()
            .then(|| alpha(&image))
            .transpose()?;
        let old_feature = self.binary(&feature_key, size, cancel)?;
        let mut keep = if background.is_some() {
            self.binary(&fg_key, size, cancel)?
        } else {
            old_feature.clone()
        };
        if old_feature != validity(&keep, background.as_ref())
            || self.manifest.review.get(key)
                != Some(&ReviewArea::measure(
                    optical,
                    background.as_ref(),
                    Some(&keep),
                    cancel,
                )?)
        {
            return Err(invalid());
        }
        let plane = match projection.role {
            Role::Background => background.as_mut().ok_or_else(invalid)?,
            Role::Foreground => &mut keep,
        };
        let next = projection.update(RigView::Spherical, plane, cancel)?;
        let changed = plane
            .as_raw()
            .iter()
            .zip(next.as_raw())
            .filter(|(a, b)| a != b)
            .count() as u64;
        if changed == 0 {
            return Err(bad_request());
        }
        *plane = next;
        let feature = validity(&keep, background.as_ref());
        let usable = feature.as_raw().iter().filter(|&&v| v != 0).count() as u64;
        if usable == 0 {
            return Err(bad_request());
        }
        let area = ReviewArea::measure(optical, background.as_ref(), Some(&keep), cancel)?;
        self.manifest.review.insert(key.into(), area);
        self.manifest.usable.insert(key.into(), usable);
        if projection.role == Role::Background {
            replace_alpha(&mut image, background.as_ref().ok_or_else(invalid)?)?;
            self.manifest.save(target, image_key, image, cancel)?;
        } else if background.is_some() {
            self.manifest
                .save(target, fg_key, DynamicImage::ImageLuma8(keep), cancel)?;
        }
        if feature != old_feature {
            self.manifest.save(
                target,
                feature_key,
                DynamicImage::ImageLuma8(feature),
                cancel,
            )?;
        }
        Ok(changed)
    }

    fn update_training(
        &mut self,
        target: &Path,
        dest: &str,
        face: u8,
        projection: &Projection<'_>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let side = self.manifest.training_side();
        let size = (side, side);
        let view = self.manifest.view(face);
        match projection.role {
            Role::Background => {
                let key = format!("train/{dest}");
                let mut image = self.image(&key, size, cancel)?;
                let before = alpha(&image)?;
                let after = projection.update(view, &before, cancel)?;
                if before != after {
                    replace_alpha(&mut image, &after)?;
                    self.manifest.save(target, key, image, cancel)?;
                }
            }
            Role::Foreground => {
                let key = format!("valid/{dest}");
                let before = self.binary(&key, size, cancel)?;
                let after = projection.update(view, &before, cancel)?;
                if before != after {
                    self.manifest
                        .save(target, key, DynamicImage::ImageLuma8(after), cancel)?;
                }
            }
        }
        Ok(())
    }
}
