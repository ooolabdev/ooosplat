//! One pass over the selected source frames. Progress is provisional until
//! decoder mapping and source identity have both been checked at the end.
use super::*;
use crate::video::insv::Stitcher;
use image::{GrayImage, Rgb, RgbImage};
use tauri::ipc::Channel;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct BatchRequest {
    id: Uuid,
    session: Uuid,
    gpu: Option<crate::engines::gpu_selection::GpuSelection>,
    source: InputSource,
    identity: String,
    frames: Vec<u64>,
    recipe: Recipe,
    foreground: bool,
    rig_side: Option<u32>,
}

#[derive(serde::Serialize)]
pub(crate) struct Progress {
    frame: u64,
    review: bool,
}

struct Processor {
    _permit: crate::desktop::Permit,
    brush: PathBuf,
    ai: Batch,
    recipe: Recipe,
    foreground: bool,
    progress: Channel<Progress>,
    warnings: Arc<Mutex<Vec<u64>>>,
}

fn valid_indices(frames: &[u64], count: u64) -> bool {
    !frames.is_empty()
        && frames.len() <= 1_000_000
        && frames.last().is_some_and(|&last| last < count)
        && frames.windows(2).all(|p| p[0] < p[1])
}

fn review(mask: &GrayImage, removing: bool) -> bool {
    let kept =
        mask.as_raw().iter().filter(|&&p| p >= 128).count() as f64 / mask.as_raw().len() as f64;
    if removing {
        kept < 0.05
    } else {
        !(0.003..=0.995).contains(&kept)
    }
}

// Decode each original pair at the same working size as generation. The
// two prompts use a common coordinate system, never each other's selection.
pub(super) struct LensViews {
    renderer: Stitcher,
    side: u32,
    paired: bool,
}

impl LensViews {
    pub(super) async fn new(
        media: &Media,
        info: &video::VideoInfo,
        requested: Option<u32>,
        cancel: &CancellationToken,
    ) -> Result<Self> {
        let (count, fps, height) = (info.total_frames as usize, info.fps, info.height);
        let path = media.source.path().to_owned();
        let cancel = cancel.clone();
        blocking(move || {
            let clip = video::insv_source::recording(&path)?;
            let paired =
                requested.is_some() && super::super::runner::insv_rig::baseline(&clip).is_some();
            let side = if paired {
                match requested {
                    Some(side @ (1024 | 1536)) => side.min(height),
                    Some(0) => height,
                    _ => return Err(failed()),
                }
            } else {
                height
            };
            let renderer = clip.prepare_cancellable(count, fps, side, &cancel)?;
            Ok(Self {
                renderer,
                side,
                paired,
            })
        })
        .await
    }

    fn images(
        &self,
        index: u64,
        pair: [&RgbImage; 2],
        cancel: &CancellationToken,
    ) -> Result<Vec<DynamicImage>> {
        let index = usize::try_from(index).map_err(|_| failed())?;
        if self.paired {
            Ok(self
                .renderer
                .prompt_views(index, pair, self.side, cancel)?
                .into_iter()
                .map(DynamicImage::ImageRgb8)
                .collect())
        } else {
            Ok(vec![DynamicImage::ImageRgb8(
                self.renderer.stitch(index, pair, cancel)?,
            )])
        }
    }

    pub(super) async fn preview(
        &self,
        media: &Media,
        selected: &Selected,
        engines: &EnginePaths,
        process: &ProcessManager,
    ) -> Result<Arc<Pair>> {
        let info = media.video(engines, process).await?;
        if self.side == info.height {
            return selected.lenses(engines, media, process).await;
        }
        let clip = video::insv_source::recording(media.source.path())?;
        let mut pairs = Box::pin(ffmpeg::insv::preview_pairs(
            &engines.ffmpeg,
            &clip,
            &[planned(selected.frame)],
            self.side,
            process,
        ))
        .await?;
        Ok(Arc::new(pairs.pop().ok_or_else(failed)?))
    }

    /// Pack the separate lens masks and the dominant-eye ERP into RGB. A
    /// grayscale fallback decodes to equal RGB channels on non-rig clips.
    pub(super) fn mask(
        &self,
        index: u64,
        pair: &Pair,
        mut generate: impl FnMut(&DynamicImage) -> Result<GrayImage>,
        cancel: &CancellationToken,
    ) -> Result<DynamicImage> {
        let images = self.images(index, [&pair[0], &pair[1]], cancel)?;
        let front = generate(&images[0])?;
        if !self.paired {
            return Ok(DynamicImage::ImageLuma8(front));
        }
        let back = generate(&images[1])?;
        let [u, v, w] = self.renderer.erp_to_rig(index as usize)?[2];
        let (width, height) = front.dimensions();
        let mut packed = RgbImage::new(width, height);
        let lon = (0..width)
            .map(|x| {
                let theta = ((x as f64 + 0.5) / height as f64 - 1.) * std::f64::consts::PI;
                u * theta.sin() + w * theta.cos()
            })
            .collect::<Vec<_>>();
        for (y, row) in packed.rows_mut().enumerate() {
            check(cancel)?;
            let (s, c) =
                (((y as f64 + 0.5) / height as f64 - 0.5) * std::f64::consts::PI).sin_cos();
            for (x, pixel) in row.enumerate() {
                let i = y * width as usize + x;
                let (a, b) = (front.as_raw()[i], back.as_raw()[i]);
                *pixel = Rgb([a, b, if c * lon[x] + s * v < 0. { b } else { a }]);
            }
        }
        Ok(DynamicImage::ImageRgb8(packed))
    }
}

impl Processor {
    fn process<'a>(
        &mut self,
        frame: u64,
        images: impl IntoIterator<Item = &'a DynamicImage>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let mut warning = false;
        let remove = self
            .recipe
            .for_frame(frame)
            .removes_selection(self.foreground);
        for image in images {
            let matte = self.ai.generate(
                &self.brush,
                image,
                &self.recipe,
                frame,
                self.foreground,
                cancel,
            )?;
            warning |= review(&matte, remove);
        }
        check(cancel)?;
        if warning {
            self.warnings.lock().map_err(|_| failed())?.push(frame);
        }
        self.progress
            .send(Progress {
                frame,
                review: warning,
            })
            .map_err(|_| SplatError::Cancelled)
    }
}

#[tauri::command]
pub(crate) async fn mask_batch(
    app: tauri::AppHandle,
    previews: tauri::State<'_, Previews>,
    request: BatchRequest,
    on_progress: Channel<Progress>,
    control_revision: Option<u64>,
) -> std::result::Result<Vec<u64>, tauri::ipc::InvokeError> {
    let epoch = crate::commands::gui_page_epoch(&app);
    let permit = crate::desktop::reserve_at(&app, "gui", "mask", control_revision)?;
    run_batch(&app, &previews, request, on_progress, epoch, permit)
        .await
        .map_err(Into::into)
}

async fn run_batch(
    app: &tauri::AppHandle,
    previews: &Previews,
    request: BatchRequest,
    on_progress: Channel<Progress>,
    epoch: u64,
    permit: crate::desktop::Permit,
) -> Result<Vec<u64>> {
    let BatchRequest {
        id,
        session,
        gpu,
        source,
        identity,
        frames,
        recipe,
        foreground,
        rig_side,
    } = request;
    let engines = crate::commands::paths_for_app(app);
    let process = permit.process().clone();
    let _active = begin(&previews.batch, id, Some(session), &process, epoch)?;
    if epoch != crate::commands::gui_page_epoch(app) {
        return Err(SplatError::Cancelled);
    }
    let cancel = process.child_token();
    let media = previews.admit(source, identity, &cancel).await?;
    recipe.validate()?;
    let mut ai = Box::pin(Batch::standalone(&engines, gpu.as_ref())).await;
    check(&cancel)?;
    ai.enable_preview_cache();
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let mut worker = Processor {
        _permit: permit.clone(),
        warnings: warnings.clone(),
        brush: engines.brush.clone(),
        ai,
        recipe,
        foreground,
        progress: on_progress,
    };
    if let InputSource::Video { path } = &media.source {
        let info = media.video(&engines, &process).await?;
        if !valid_indices(&frames, info.total_frames) {
            return Err(failed());
        }
        worker.recipe.check_frames(info.total_frames)?;
        let selected = frames.into_iter().map(planned).collect::<Vec<_>>();
        if media.insv() {
            let lenses = Box::pin(LensViews::new(&media, info, rig_side, &cancel)).await?;
            Box::pin(ffmpeg::insv::decode_preview_pairs(
                &engines.ffmpeg,
                path,
                &selected,
                info,
                lenses.side,
                &process,
                move |index, pair, stop| {
                    let views = lenses.images(index, pair, stop)?;
                    worker.process(index, &views, stop)
                },
            ))
            .await?;
        } else {
            Box::pin(ffmpeg::mask_preview_frames(
                &engines.ffmpeg,
                path,
                &selected,
                video::scaled_video_dimensions(info, u32::MAX),
                &process,
                move |index, photo, stop| worker.process(index, [&photo], stop),
            ))
            .await?;
        }
    } else {
        let photos = media.clone();
        let stop = cancel.clone();
        blocking(move || {
            let files = photos.source.members()?;
            if !valid_indices(&frames, files.len() as u64) {
                return Err(failed());
            }
            worker.recipe.check_frames(files.len() as u64)?;
            for frame in frames {
                check(&stop)?;
                let photo =
                    video::image_projection::decode_mask_aligned_image(&files[frame as usize])?;
                worker.process(frame, [&photo], &stop)?;
            }
            Ok(())
        })
        .await?;
    }
    blocking(move || media.check(&cancel)).await?;
    let marked = warnings.lock().map_err(|_| failed())?.clone();
    Ok(marked)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn batch_requires_increasing_in_range_source_indices() {
        assert!(valid_indices(&[0, 15, 30], 31));
        for bad in [&[][..], &[30, 0], &[15, 15], &[0, 31]] {
            assert!(!valid_indices(bad, 31));
        }
    }

    #[test]
    fn an_empty_removal_is_normal_not_a_missing_subject() {
        let white = GrayImage::from_pixel(12, 12, image::Luma([255]));
        assert!(!review(&white, true));
        assert!(review(&white, false));
        assert!(review(&GrayImage::new(12, 12), true));
    }
}
