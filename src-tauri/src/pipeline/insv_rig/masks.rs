//! Run the existing prompt twice in the same stabilised angular frame.
//! In the overlap the two observations are different. A preview mask must
//! never erase the opposite eye's parallax or its manual corrections.
use super::*;
use crate::{
    engines::ffmpeg::insv::decode_rig_pairs,
    pipeline::{
        ai_mask,
        inputs::MaterialInput,
        material_masks::{self, CustomViewMask, LensMasks, ViewMask, ViewMasks},
    },
    video::{PlannedFrame, VideoInfo},
};
use image::{DynamicImage, GrayImage, RgbImage};
use std::{
    fs,
    sync::{Arc, Mutex},
};

#[path = "review.rs"]
mod review;
pub(super) use review::ReviewArea;
pub(in crate::pipeline::runner) use review::ReviewRig;

/// A separate external role still needs a native-size compatibility raster.
/// For combined roles each custom mask is decoded at native resolution by
/// the lens path itself, so the stitched preview can stay at working size.
pub(in crate::pipeline::runner) fn dimensions(
    item: &MaterialInput,
    video: &VideoInfo,
    target: (u32, u32),
    paired: bool,
) -> (u32, u32) {
    if paired
        && item.masks.as_deref().is_some_and(|m| {
            m.uses_ai()
                && [&m.background, &m.foreground]
                    .into_iter()
                    .flatten()
                    .all(|r| r.recipe().is_some() && !r.uses_source_alpha())
        })
    {
        target
    } else {
        crate::video::scaled_video_dimensions(video, u32::MAX)
    }
}

fn file(paths: &ProjectPaths, digest: &str) -> Result<PathBuf> {
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(changed());
    }
    let p = paths
        .project
        .join("work/insv-masks-v1")
        .join(format!("{digest}.png"));
    owned_path(&paths.project, &p)?;
    Ok(p)
}

pub(super) fn read(
    paths: &ProjectPaths,
    digest: &str,
    side: u32,
    cancel: &CancellationToken,
) -> Result<GrayImage> {
    let path = file(paths, digest)?;
    if panorama::fingerprint_cancellable(&path, cancel)? != digest
        || image::image_dimensions(&path).ok() != Some((2 * side, side))
    {
        return Err(changed());
    }
    match material_masks::decode_oriented(&path)? {
        DynamicImage::ImageLuma8(gray) => Ok(gray),
        _ => Err(changed()),
    }
}

fn freeze(paths: &ProjectPaths, image: GrayImage, cancel: &CancellationToken) -> Result<String> {
    let root = paths.project.join("work/insv-masks-v1");
    owned_path(&paths.project, &root)?;
    fs::create_dir_all(&root)?;
    let dir = tempfile::Builder::new()
        .prefix(".mask-")
        .tempdir_in(&root)?;
    let stage = dir.path().join("selection.png");
    material_masks::save_png(&DynamicImage::ImageLuma8(image), &stage)?;
    let digest = panorama::fingerprint_cancellable(&stage, cancel)?;
    let dest = file(paths, &digest)?;
    if dest.try_exists()? {
        if panorama::fingerprint_cancellable(&dest, cancel)? != digest {
            return Err(changed());
        }
    } else {
        fs::rename(&stage, &dest)?;
    }
    Ok(digest)
}

pub(in crate::pipeline::runner) struct Selection {
    pub(in crate::pipeline::runner) masks: LensMasks,
    axis: [f64; 3],
    side: u32,
}

impl Selection {
    #[cfg(test)]
    pub(in crate::pipeline::runner) fn test_pair(
        paths: &ProjectPaths,
        background: [GrayImage; 2],
        foreground: [GrayImage; 2],
        axis: [f64; 3],
    ) -> Self {
        let side = foreground[0].height();
        let save = |image| freeze(paths, image, &CancellationToken::new()).unwrap();
        Self {
            masks: LensMasks {
                background: Some(background.map(save)),
                foreground: Some(foreground.map(save)),
            },
            axis,
            side,
        }
    }

    /// Editing and the one-way compatibility fallback need one ERP. Keep
    /// the principal sensor at each direction; this composite is never a
    /// mask input for either paired virtual camera.
    pub(in crate::pipeline::runner) fn preview(
        &self,
        paths: &ProjectPaths,
        roles: &mut ViewMasks,
        size: (u32, u32),
        cancel: &CancellationToken,
    ) -> Result<()> {
        for (keys, role) in [
            (&self.masks.background, &mut roles.background),
            (&self.masks.foreground, &mut roles.foreground),
        ] {
            // A missing eye selection must never fall through to running
            // the recipe on the single stitched image.
            if keys.is_some() != role.as_ref().and_then(ViewMask::pending_ai).is_some() {
                return Err(changed());
            }
            let Some(keys) = keys else { continue };
            // Each recorded sensor already includes the custom restriction.
            *role = Some(ViewMask::Generated(
                self.composite(paths, keys, size, cancel)?,
            ));
        }
        Ok(())
    }

    fn composite(
        &self,
        paths: &ProjectPaths,
        keys: &[String; 2],
        size: (u32, u32),
        cancel: &CancellationToken,
    ) -> Result<GrayImage> {
        let mut raster = read(paths, &keys[0], self.side, cancel)?;
        let back = read(paths, &keys[1], self.side, cancel)?;
        let [u, v, w] = self.axis;
        let horizontal = (0..raster.width())
            .map(|x| {
                let theta = ((x as f64 + 0.5) / self.side as f64 - 1.) * std::f64::consts::PI;
                u * theta.sin() + w * theta.cos()
            })
            .collect::<Vec<_>>();
        for (y, (dst, src)) in raster.rows_mut().zip(back.rows()).enumerate() {
            check(cancel)?;
            let (s, c) =
                (((y as f64 + 0.5) / self.side as f64 - 0.5) * std::f64::consts::PI).sin_cos();
            for ((to, from), value) in dst.zip(src).zip(&horizontal) {
                if c * value + s * v < 0. {
                    *to = *from
                }
            }
        }
        if raster.dimensions() != size {
            raster = image::imageops::resize(
                &raster,
                size.0,
                size.1,
                image::imageops::FilterType::Nearest,
            );
        }
        Ok(raster)
    }
}

/// Both prompt views share the editor's stabilized angular coordinates.
/// Resample only the independent external plane, never a stitched AI result.
pub(in crate::pipeline::runner) fn custom_plane(
    role: &ViewMask,
    native: (u32, u32),
    size: (u32, u32),
    foreground: bool,
    cancel: &CancellationToken,
) -> Result<Option<GrayImage>> {
    let path = match role {
        ViewMask::Ai(..) => return Ok(None),
        ViewMask::Combined(_, _, CustomViewMask::External(path)) => path,
        // INSV decodes RGB sensors. There is no source alpha to substitute.
        _ => return Err(changed()),
    };
    let plane = material_masks::external_validity(path, native, cancel)?;
    let plane = if foreground {
        material_masks::strict_foreground(plane)
    } else {
        DynamicImage::ImageLuma16(plane).into_luma8()
    };
    if plane.dimensions() == size {
        return Ok(Some(plane));
    }
    let resized = if foreground {
        material_masks::resize_validity_lanczos3(&plane, size.0, size.1, cancel)?
    } else {
        image::imageops::resize(
            &plane,
            size.0,
            size.1,
            image::imageops::FilterType::Lanczos3,
        )
    };
    check(cancel)?;
    Ok(Some(resized))
}

fn finish_eye(
    matte: &mut GrayImage,
    custom: Option<&GrayImage>,
    foreground: bool,
    cancel: &CancellationToken,
) -> Result<()> {
    if let Some(custom) = custom {
        if matte.dimensions() != custom.dimensions() {
            return Err(changed());
        }
        for (ai, limit) in matte.rows_mut().zip(custom.rows()) {
            check(cancel)?;
            for (pixel, keep) in ai.zip(limit) {
                pixel[0] = pixel[0].min(keep[0]);
            }
        }
    }
    if foreground {
        for value in matte.as_mut() {
            *value = if *value >= 128 { 255 } else { 0 };
        }
    }
    check(cancel)
}

struct Segment {
    paths: ProjectPaths,
    brush: PathBuf,
    roles: BTreeMap<u64, ViewMasks>,
    native: (u32, u32),
    eyes: [ai_mask::Batch; 2],
    renderer: insv::Stitcher,
    side: u32,
    selections: BTreeMap<u64, Selection>,
}

impl Segment {
    fn frame(
        &mut self,
        index: u64,
        pair: [&RgbImage; 2],
        cancel: &CancellationToken,
    ) -> Result<()> {
        let frame = usize::try_from(index).map_err(|_| changed())?;
        let views = self
            .renderer
            .prompt_views(frame, pair, self.side, cancel)?
            .map(DynamicImage::ImageRgb8);
        let roles = self.roles.remove(&index).ok_or_else(changed)?;
        let mut masks = LensMasks::default();
        for (source, ids, foreground) in [
            (&roles.background, &mut masks.background, false),
            (&roles.foreground, &mut masks.foreground, true),
        ] {
            let Some(role) = source else { continue };
            let Some((recipe, bound)) = role.pending_ai() else {
                continue;
            };
            if bound != index {
                return Err(changed());
            }
            let custom = custom_plane(
                role,
                self.native,
                (2 * self.side, self.side),
                foreground,
                cancel,
            )?;
            let mut generate = |eye: usize| {
                let mut matte = self.eyes[eye].generate(
                    &self.brush,
                    &views[eye],
                    recipe,
                    index,
                    foreground,
                    cancel,
                )?;
                finish_eye(&mut matte, custom.as_ref(), foreground, cancel)?;
                freeze(&self.paths, matte, cancel)
            };
            *ids = Some([generate(0)?, generate(1)?]);
        }
        let axis = self.renderer.erp_to_rig(frame)?[2];
        if self
            .selections
            .insert(
                index,
                Selection {
                    masks,
                    axis,
                    side: self.side,
                },
            )
            .is_some()
        {
            return Err(changed());
        }
        Ok(())
    }
}

impl PipelineRunner {
    pub(in crate::pipeline::runner) async fn lens_selections(
        &self,
        paths: &ProjectPaths,
        item: &MaterialInput,
        video: &VideoInfo,
        selected: &[PlannedFrame],
        side: u32,
        roles: BTreeMap<u64, ViewMasks>,
    ) -> Result<BTreeMap<u64, Selection>> {
        if roles.len() != selected.len() {
            return Err(changed());
        }
        let batch = || {
            ai_mask::Batch::new(
                paths,
                item,
                &self.engines,
                self.resolved_hardware(),
                Some(video.fps),
            )
        };
        let eyes = [Box::pin(batch()).await?, Box::pin(batch()).await?];
        let input = item.source.path();
        let clip = insv_source::recording(input)?;
        let token = self.process_manager.child_token();
        let renderer =
            clip.prepare_cancellable(video.total_frames as usize, video.fps, side, &token)?;
        let segment = Segment {
            paths: paths.clone(),
            brush: self.engines.brush.clone(),
            roles,
            native: crate::video::scaled_video_dimensions(video, u32::MAX),
            eyes,
            renderer,
            side,
            selections: BTreeMap::new(),
        };
        let _lease = item.masks.as_deref().ok_or_else(changed)?.lock_models()?;
        // Each count represents both lenses of one frame, not the subsequent
        // training-image pass, whose counter starts again at zero.
        let progress = Arc::new(
            super::super::application_activity::ApplicationActivity::begin_counted(
                &self.events,
                super::super::PipelineStage::ExtractingFrames,
                &self.process_manager.child_token(),
                "正在进行 AI 消除",
                Some(selected.len() as u64),
                "maskedFramePairs",
            ),
        );
        let segment =
            if let Some(read_pair) = self.rig_spool.reader(paths, input, side, selected)? {
                let frames = selected.to_vec();
                let counter = progress.clone();
                crate::presets::spawn_pipeline_blocking(move || {
                    let mut segment = segment;
                    for (slot, p) in frames.iter().enumerate() {
                        check(&token)?;
                        let frame = p.source_frame_index;
                        let [a, b] = read_pair(frame)?;
                        segment.frame(frame, [&a, &b], &token)?;
                        counter.update(slot as u64 + 1, frames.len() as u64);
                    }
                    Ok::<_, SplatError>(segment)
                })
                .await
                .map_err(|e| SplatError::Process(e.to_string()))??
            } else {
                let shared = Arc::new(Mutex::new(segment));
                let writer = shared.clone();
                let counter = progress.clone();
                let total = selected.len() as u64;
                Box::pin(decode_rig_pairs(
                    &self.engines.ffmpeg,
                    input,
                    selected,
                    video,
                    side,
                    &self.process_manager,
                    move |index, pair, cancel| {
                        let mut view = writer.lock().map_err(|_| changed())?;
                        view.frame(index, pair, cancel)?;
                        counter.update(view.selections.len() as u64, total);
                        Ok(())
                    },
                ))
                .await?;
                Arc::try_unwrap(shared)
                    .map_err(|_| changed())?
                    .into_inner()
                    .map_err(|_| changed())?
            };
        progress.finish();
        if !segment.roles.is_empty() || segment.selections.len() != selected.len() {
            return Err(changed());
        }
        Ok(segment.selections)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Luma;

    fn combined(path: &Path) -> ViewMask {
        let recipe: ai_mask::Recipe =
            serde_json::from_value(serde_json::json!({"version":1,"automatic":true})).unwrap();
        ViewMask::Combined(
            Arc::new(recipe),
            9,
            CustomViewMask::External(path.to_owned()),
        )
    }

    #[test]
    fn each_sensor_freezes_its_own_intersection_before_the_preview() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = ProjectPaths::existing(uuid::Uuid::new_v4(), tmp.path().to_owned());
        let path = tmp.path().join("limit.png");
        let role = combined(&path);
        let cancel = CancellationToken::new();
        let size = (8, 4);
        GrayImage::from_fn(8, 4, |x, _| {
            Luma([match x {
                0 => 0,
                4 => 96,
                _ => 255,
            }])
        })
        .save(&path)
        .unwrap();
        let limit = custom_plane(&role, size, size, false, &cancel)
            .unwrap()
            .unwrap();
        let keys = [100, 200].map(|keep| {
            let mut eye = GrayImage::from_pixel(8, 4, Luma([keep]));
            finish_eye(&mut eye, Some(&limit), false, &cancel).unwrap();
            let key = freeze(&paths, eye, &cancel).unwrap();
            let frozen = read(&paths, &key, 4, &cancel).unwrap();
            assert_eq!(
                [0, 1, 3, 4].map(|x| frozen.get_pixel(x, 1)[0]),
                [0, keep, keep, 96]
            );
            key
        });
        assert_ne!(keys[0], keys[1]);
        let mut selection = Selection {
            masks: LensMasks::default(),
            axis: [0., 0., 1.],
            side: 4,
        };
        let mut roles = ViewMasks {
            background: Some(role),
            foreground: None,
        };
        assert!(selection
            .preview(&paths, &mut roles, size, &cancel)
            .is_err());
        selection.masks.background = Some(keys);
        selection
            .preview(&paths, &mut roles, size, &cancel)
            .unwrap();
        let Some(ViewMask::Generated(preview)) = roles.background else {
            panic!()
        };
        assert_eq!(
            [0, 1, 3, 4].map(|x| preview.get_pixel(x, 1)[0]),
            [0, 200, 100, 96]
        );
    }

    #[test]
    fn foreground_reduces_native_exclusions_conservatively_before_eye_intersection() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("limit.png");
        let role = combined(&path);
        let cancel = CancellationToken::new();
        let mut native = GrayImage::from_pixel(64, 32, Luma([255]));
        native.put_pixel(31, 15, Luma([127]));
        native.save(&path).unwrap();
        let target = (32, 16);
        assert!(custom_plane(&role, target, target, true, &cancel).is_err());
        let limit = custom_plane(&role, native.dimensions(), target, true, &cancel)
            .unwrap()
            .unwrap();
        let mut eye = GrayImage::from_pixel(32, 16, Luma([255]));
        eye.put_pixel(0, 0, Luma([127]));
        eye.put_pixel(1, 0, Luma([128]));
        finish_eye(&mut eye, Some(&limit), true, &cancel).unwrap();
        assert_eq!(eye.get_pixel(0, 0)[0], 0);
        assert_eq!(eye.get_pixel(1, 0)[0], 255);
        assert_eq!(eye.get_pixel(15, 7)[0], 0);
        assert_eq!(eye.get_pixel(16, 8)[0], 0);
        assert!(eye.pixels().all(|p| matches!(p[0], 0 | 255)));
        assert!(finish_eye(&mut eye, Some(&native), true, &cancel).is_err());
    }
}
