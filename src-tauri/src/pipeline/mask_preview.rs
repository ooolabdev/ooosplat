//! Decode one exact source view for the desktop preview and CLI. No paths are
//! returned and caller-supplied data never selects an executable or a model.
use super::{
    ai_mask::{Batch, Recipe, FAILED},
    inputs::InputSource,
    material_masks::IDENTITY_ERROR,
};
use crate::{
    engines::{ffmpeg, ffprobe, EnginePaths},
    error::{Result, SplatError},
    process::ProcessManager,
    video::{self, panorama::FrameTiming, PlannedFrame},
};
use image::DynamicImage;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tauri::ipc::Response;
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) mod batch;
mod custom;

pub(super) async fn decode_view(
    engines: &crate::engines::EnginePaths,
    source: &InputSource,
    frame: u64,
    scratch: &std::path::Path,
    process: &ProcessManager,
) -> Result<(std::path::PathBuf, u64)> {
    let (path, count) = match source {
        InputSource::Video { path } => {
            let info = ffprobe::probe_video(&engines.ffprobe, path, None, process).await?;
            if frame >= info.total_frames {
                return Err(failed());
            }
            let out = scratch.join("frames");
            let frames = [PlannedFrame {
                source_frame_index: frame,
                timestamp_seconds: None,
            }];
            let size = video::scaled_video_dimensions(&info, u32::MAX);
            let extracted = Box::pin(ffmpeg::extract_lossless_selected_frames(
                &engines.ffmpeg,
                path,
                &out,
                &frames,
                size,
                None,
                process,
                None,
                FrameTiming::ByIndex,
                false,
                None,
            ))
            .await?;
            if extracted.frame_count != 1 {
                return Err(failed());
            }
            (
                out.join(format!("frame_{frame:010}.png")),
                info.total_frames,
            )
        }
        _ => {
            let files = source.members()?;
            let index = usize::try_from(frame).map_err(|_| failed())?;
            (
                files.get(index).ok_or_else(failed)?.clone(),
                files.len() as u64,
            )
        }
    };
    Ok((path, count))
}

// A frame is shared only within an editor session and an admitted input.
// Dropping the slot detaches in-flight work so it cannot populate a new view.
type Pair = [image::RgbImage; 2];
type Timeline = Arc<OnceCell<Arc<video::insv::Stitcher>>>;

struct Selected {
    frame: u64,
    timeline: Timeline,
    lenses: OnceCell<Arc<Pair>>,
    image: OnceCell<(Arc<DynamicImage>, u64)>,
}

impl Selected {
    fn new(frame: u64, timeline: Timeline) -> Self {
        Self {
            frame,
            timeline,
            lenses: OnceCell::new(),
            image: OnceCell::new(),
        }
    }

    async fn lenses(
        &self,
        engines: &EnginePaths,
        media: &Media,
        process: &ProcessManager,
    ) -> Result<Arc<Pair>> {
        let info = media.video(engines, process).await?;
        let frame = self.frame;
        if !media.insv() || frame >= info.total_frames {
            return Err(failed());
        }
        self.lenses
            .get_or_try_init(|| async {
                let cancel = process.child_token();
                check(&cancel)?;
                let clip = video::insv_source::recording(media.source.path())?;
                let mut pairs = Box::pin(ffmpeg::insv::preview_pairs(
                    &engines.ffmpeg,
                    &clip,
                    &[planned(frame)],
                    info.height,
                    process,
                ))
                .await?;
                check(&cancel)?;
                Ok::<_, SplatError>(Arc::new(pairs.pop().ok_or_else(failed)?))
            })
            .await
            .cloned()
    }

    async fn stitcher(
        &self,
        engines: &EnginePaths,
        media: &Media,
        process: &ProcessManager,
    ) -> Result<Arc<video::insv::Stitcher>> {
        let info = media.video(engines, process).await?;
        self.timeline
            .get_or_try_init(|| async {
                let path = media.source.path().to_owned();
                let cancel = process.child_token();
                let (count, fps, side) = (info.total_frames as usize, info.fps, info.height);
                blocking(move || {
                    check(&cancel)?;
                    let clip = video::insv_source::recording(&path)?;
                    let stitcher = clip.prepare_cancellable(count, fps, side, &cancel)?;
                    check(&cancel)?;
                    Ok(Arc::new(stitcher))
                })
                .await
            })
            .await
            .cloned()
    }

    async fn original(
        &self,
        engines: &EnginePaths,
        media: &Media,
        process: &ProcessManager,
    ) -> Result<(Arc<DynamicImage>, u64)> {
        let frame = self.frame;
        let cancel = process.child_token();
        if let Some(original) = self.image.get() {
            check(&cancel)?;
            return Ok(original.clone());
        }
        let (count, file) = if matches!(media.source, InputSource::Video { .. }) {
            (media.video(engines, process).await?.total_frames, None)
        } else {
            let source = media.source.clone();
            blocking(move || {
                let files = source.members()?;
                let index = usize::try_from(frame).map_err(|_| failed())?;
                Ok((files.len() as u64, files.get(index).cloned()))
            })
            .await?
        };
        if frame >= count {
            return Err(failed());
        }
        let image = self
            .image
            .get_or_try_init(|| async {
                check(&cancel)?;
                let image = if let Some(path) = file {
                    blocking(move || video::image_projection::decode_mask_aligned_image(&path))
                        .await?
                } else if media.insv() {
                    let pair = self.lenses(engines, media, process).await?;
                    let stitcher = self.stitcher(engines, media, process).await?;
                    let stop = cancel.clone();
                    blocking(move || {
                        let rgb = stitcher.stitch(frame as usize, [&pair[0], &pair[1]], &stop)?;
                        Ok(DynamicImage::ImageRgb8(rgb))
                    })
                    .await?
                } else {
                    let info = media.video(engines, process).await?;
                    Box::pin(ffmpeg::mask_preview_frame(
                        &engines.ffmpeg,
                        media.source.path(),
                        frame,
                        video::scaled_video_dimensions(info, u32::MAX),
                        process,
                    ))
                    .await?
                };
                check(&cancel)?;
                Ok::<_, SplatError>((Arc::new(image), count))
            })
            .await?;
        Ok(image.clone())
    }
}

fn planned(source_frame_index: u64) -> PlannedFrame {
    PlannedFrame {
        source_frame_index,
        timestamp_seconds: None,
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    crate::presets::spawn_pipeline_blocking(work)
        .await
        .map_err(|_| failed())?
}

fn check(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err(SplatError::Cancelled)
    } else {
        Ok(())
    }
}

#[derive(PartialEq, Eq)]
struct Revision {
    path: PathBuf,
    len: u64,
    modified: std::time::SystemTime,
    change: super::artifacts::FileChangeIdentity,
}

// Only a reliable change identity for every video member can spare another
// read of the motion blocks. Folder membership is always checked afresh.
fn revisions(source: &InputSource) -> Result<Option<Vec<Revision>>> {
    if !matches!(source, InputSource::Video { .. }) {
        return Ok(None);
    }
    let mut result = Vec::new();
    for path in source.members()? {
        let path = std::fs::canonicalize(path)?;
        let metadata = std::fs::metadata(&path)?;
        let Some(change) = super::artifacts::file_change_identity(&path, &metadata)? else {
            return Ok(None);
        };
        result.push(Revision {
            path,
            len: metadata.len(),
            modified: metadata.modified()?,
            change,
        });
    }
    Ok(Some(result))
}

struct Media {
    source: InputSource,
    identity: String,
    revision: Option<Vec<Revision>>,
    info: OnceCell<video::VideoInfo>,
    current: Mutex<Option<(Uuid, Arc<Selected>)>>,
}

impl Media {
    fn insv(&self) -> bool {
        matches!(&self.source, InputSource::Video { path } if video::insv::is_insv(path))
    }

    fn check(&self, cancel: &CancellationToken) -> Result<()> {
        check(cancel)?;
        let unchanged = if self.revision.is_some() {
            revisions(&self.source)? == self.revision
        } else {
            self.source.identity()? == self.identity
        };
        if !unchanged {
            return Err(changed());
        }
        check(cancel)
    }

    async fn video(
        &self,
        engines: &EnginePaths,
        process: &ProcessManager,
    ) -> Result<&video::VideoInfo> {
        let cancel = process.child_token();
        let info = self
            .info
            .get_or_try_init(|| async {
                check(&cancel)?;
                let info = Box::pin(ffprobe::probe_video(
                    &engines.ffprobe,
                    self.source.path(),
                    None,
                    process,
                ))
                .await?;
                check(&cancel)?;
                Ok::<_, SplatError>(info)
            })
            .await?;
        check(&cancel)?;
        Ok(info)
    }

    fn select(
        &self,
        session: Option<Uuid>,
        frame: u64,
        cancel: &CancellationToken,
    ) -> Result<Arc<Selected>> {
        let Some(session) = session else {
            return Ok(Arc::new(Selected::new(frame, Timeline::default())));
        };
        let mut slot = self.current.lock().map_err(|_| failed())?;
        check(cancel)?;
        let timeline = match slot.as_ref() {
            Some((id, current)) if *id == session => {
                if current.frame == frame {
                    return Ok(current.clone());
                }
                current.timeline.clone()
            }
            _ => Timeline::default(),
        };
        let selected = Arc::new(Selected::new(frame, timeline));
        *slot = Some((session, selected.clone()));
        Ok(selected)
    }
}

struct Request {
    id: Uuid,
    session: Option<Uuid>,
    page_epoch: u64,
    process: ProcessManager,
}

type Slot = Mutex<Option<Request>>;

#[derive(Default)]
pub(crate) struct Previews {
    view: Slot,
    inference: Slot,
    strip: Slot,
    map: Slot,
    custom: Slot,
    batch: Slot,
    media: Mutex<Option<Arc<Media>>>,
}

impl Previews {
    async fn admit(
        &self,
        source: InputSource,
        identity: String,
        cancel: &CancellationToken,
    ) -> Result<Arc<Media>> {
        check(cancel)?;
        let cached = self.media.lock().map_err(|_| failed())?.clone();
        let candidate = blocking(move || {
            let revision = revisions(&source)?;
            if let Some(previous) = cached.filter(|p| p.identity == identity && p.source == source)
            {
                if previous.revision != revision {
                    return Err(changed());
                }
                if revision.is_none() && source.identity()? != identity {
                    return Err(changed());
                }
                return Ok(previous);
            }
            if source.identity()? != identity {
                return Err(changed());
            }
            Ok(Arc::new(Media {
                source,
                identity,
                revision,
                info: OnceCell::new(),
                current: Mutex::new(None),
            }))
        })
        .await?;
        let mut slot = self.media.lock().map_err(|_| failed())?;
        check(cancel)?;
        // A strip and the main frame can arrive together. Join the same
        // lazy probe without inheriting the other request's cancellation.
        if let Some(active) = slot.as_ref() {
            if active.identity == candidate.identity
                && active.source == candidate.source
                && active.revision == candidate.revision
            {
                return Ok(active.clone());
            }
        }
        *slot = Some(candidate.clone());
        Ok(candidate)
    }
}

struct Active<'a>(&'a Slot, Uuid);

fn begin<'a>(
    slot: &'a Slot,
    id: Uuid,
    session: Option<Uuid>,
    process: &ProcessManager,
    page_epoch: u64,
) -> Result<Active<'a>> {
    let request = Request {
        id,
        session,
        page_epoch,
        process: process.clone(),
    };
    let mut current = slot.lock().map_err(|_| failed())?;
    if current.as_ref().is_some_and(|r| r.page_epoch > page_epoch) {
        return Err(SplatError::Cancelled);
    }
    if let Some(previous) = current.replace(request) {
        previous.process.cancel();
    }
    Ok(Active(slot, id))
}

impl Drop for Active<'_> {
    fn drop(&mut self) {
        if let Ok(mut current) = self.0.lock() {
            if current.as_ref().is_some_and(|request| request.id == self.1) {
                current.take();
            }
        }
    }
}

fn failed() -> SplatError {
    SplatError::Process(FAILED.into())
}

fn changed() -> SplatError {
    SplatError::Process(IDENTITY_ERROR.into())
}

pub(crate) fn cancel_unloaded_masks(previews: tauri::State<'_, Previews>, epoch: u64) {
    cancel_matching(&previews, |r| r.page_epoch < epoch);
}

fn cancel_matching(previews: &Previews, matches: impl Fn(&Request) -> bool) {
    for slot in [
        &previews.view,
        &previews.inference,
        &previews.strip,
        &previews.map,
        &previews.custom,
        &previews.batch,
    ] {
        if let Ok(current) = slot.lock() {
            if let Some(request) = current.as_ref().filter(|v| matches(v)) {
                request.process.cancel();
            }
        }
    }
}

#[tauri::command]
pub(crate) fn cancel_mask_preview(previews: tauri::State<'_, Previews>, id: Uuid) {
    cancel_matching(&previews, |r| r.id == id);
}

#[tauri::command]
pub(crate) fn release_mask_view(previews: tauri::State<'_, Previews>, session: Uuid) {
    cancel_matching(&previews, |r| r.session == Some(session));
    if let Ok(mut slot) = previews.media.lock() {
        let owned = slot.as_ref().is_some_and(|media| {
            media
                .current
                .lock()
                .is_ok_and(|mut current| current.take_if(|(id, _)| *id == session).is_some())
        });
        if owned {
            slot.take();
        }
    }
}

fn png(image: &DynamicImage, cancel: &CancellationToken) -> Result<Response> {
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    check(cancel)?;
    let mut bytes = Vec::new();
    image
        .write_with_encoder(PngEncoder::new_with_quality(
            &mut bytes,
            CompressionType::Fast,
            FilterType::Sub,
        ))
        .map_err(|_| failed())?;
    check(cancel)?;
    Ok(Response::new(bytes))
}

fn circles(pair: &Pair, limit: u32, cancel: &CancellationToken) -> Result<DynamicImage> {
    let side = limit.min(pair[0].width());
    let mut pixels = image::RgbImage::new(2 * side, side);
    for (i, lens) in pair.iter().enumerate() {
        check(cancel)?;
        let scaled;
        let src = if lens.width() == side {
            lens
        } else {
            scaled = image::imageops::thumbnail(lens, side, side);
            &scaled
        };
        image::imageops::replace(&mut pixels, src, i as i64 * i64::from(side), 0);
    }
    Ok(DynamicImage::ImageRgb8(pixels))
}

#[tauri::command]
pub(crate) async fn mask_lens_map(
    app: tauri::AppHandle,
    previews: tauri::State<'_, Previews>,
    id: Uuid,
    session: Uuid,
    source: InputSource,
    identity: String,
    frame: u64,
) -> Result<Response> {
    if !matches!(&source, InputSource::Video { path } if video::insv::is_insv(path)) {
        return Err(failed());
    }
    let process = ProcessManager::new();
    let _active = begin(
        &previews.map,
        id,
        Some(session),
        &process,
        crate::commands::gui_page_epoch(&app),
    )?;
    let cancel = process.child_token();
    let media = previews.admit(source, identity, &cancel).await?;
    let selected = media.select(Some(session), frame, &cancel)?;
    let engines = crate::commands::paths_for_app(&app);
    let pair = Box::pin(selected.lenses(&engines, &media, &process)).await?;
    let stitcher = selected.stitcher(&engines, &media, &process).await?;
    blocking(move || {
        let bytes = stitcher.lens_map(frame as usize, [&pair[0], &pair[1]], &cancel)?;
        media.check(&cancel)?;
        Ok(Response::new(bytes))
    })
    .await
}

#[tauri::command]
pub(crate) async fn mask_filmstrip(
    app: tauri::AppHandle,
    previews: tauri::State<'_, Previews>,
    id: Uuid,
    source: InputSource,
    identity: String,
    frames: Vec<u64>,
) -> Result<Response> {
    if frames.is_empty() || frames.len() > 7 || frames.windows(2).any(|p| p[0] >= p[1]) {
        return Err(failed());
    }
    let process = ProcessManager::new();
    let _active = begin(
        &previews.strip,
        id,
        None,
        &process,
        crate::commands::gui_page_epoch(&app),
    )?;
    let cancel = process.child_token();
    let media = previews.admit(source, identity, &cancel).await?;
    let mut strip = image::RgbaImage::new(160 * frames.len() as u32, 96);
    let mut temp = None;
    let files = match &media.source {
        InputSource::Video { path } => {
            let engines = crate::commands::paths_for_app(&app);
            let info = media.video(&engines, &process).await?;
            if frames.iter().any(|&f| f >= info.total_frames) {
                return Err(failed());
            }
            let selected: Vec<_> = frames.iter().copied().map(planned).collect();
            if media.insv() {
                let clip = video::insv_source::recording(path)?;
                let pairs = Box::pin(ffmpeg::insv::preview_pairs(
                    &engines.ffmpeg,
                    &clip,
                    &selected,
                    80,
                    &process,
                ))
                .await?;
                return blocking(move || {
                    for (i, pair) in pairs.iter().enumerate() {
                        let view = circles(pair, 80, &cancel)?;
                        image::imageops::replace(&mut strip, &view, i as i64 * 160, 8);
                    }
                    media.check(&cancel)?;
                    png(&DynamicImage::ImageRgba8(strip), &cancel)
                })
                .await;
            }
            let dir = tempfile::Builder::new()
                .prefix("ooo-mask-strip-")
                .tempdir()?;
            let out = dir.path().join("frames");
            temp = Some(dir);
            let size = video::scaled_video_dimensions(info, 160);
            let result = Box::pin(ffmpeg::extract_mask_thumbnails(
                &engines.ffmpeg,
                path,
                &out,
                &selected,
                size,
                &process,
            ))
            .await?;
            if result.frame_count != frames.len() as u64 {
                return Err(failed());
            }
            Some(
                frames
                    .iter()
                    .map(|f| out.join(format!("frame_{f:010}.png")))
                    .collect::<Vec<_>>(),
            )
        }
        _ => None,
    };
    blocking(move || {
        let _temp = temp;
        let cached = if matches!(media.source, InputSource::Video { .. }) {
            None
        } else {
            media
                .current
                .lock()
                .map_err(|_| failed())?
                .as_ref()
                .and_then(|(_, s)| s.image.get().map(|(image, _)| (s.frame, image.clone())))
        };
        let files = match files {
            Some(files) => files,
            None => {
                let members = media.source.members()?;
                frames
                    .iter()
                    .map(|&f| {
                        let i = usize::try_from(f).map_err(|_| failed())?;
                        members.get(i).cloned().ok_or_else(failed)
                    })
                    .collect::<Result<Vec<_>>>()?
            }
        };
        for (i, path) in files.iter().enumerate() {
            check(&cancel)?;
            let view = if let Some((_, image)) = cached.as_ref().filter(|(f, _)| *f == frames[i]) {
                image.thumbnail(160, 96)
            } else {
                video::image_projection::decode_mask_aligned_image(path)?.thumbnail(160, 96)
            };
            let x = (160 - view.width()) / 2 + 160 * i as u32;
            let y = (96 - view.height()) / 2;
            image::imageops::overlay(&mut strip, &view, i64::from(x), i64::from(y));
        }
        media.check(&cancel)?;
        png(&DynamicImage::ImageRgba8(strip), &cancel)
    })
    .await
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CustomPreview {
    id: Uuid,
    session: Uuid,
    source: InputSource,
    identity: String,
    frame: u64,
    masks: super::material_masks::MaterialMasks,
}

/// This input carries no recipe or model paths. It uses its own slot so
/// toggling the merged preview never interrupts the active model request.
#[tauri::command]
pub(crate) async fn mask_custom_preview(
    app: tauri::AppHandle,
    previews: tauri::State<'_, Previews>,
    preview: CustomPreview,
) -> Result<Response> {
    let CustomPreview {
        id,
        session,
        source,
        identity,
        frame,
        masks,
    } = preview;
    let process = ProcessManager::new();
    let _active = begin(
        &previews.custom,
        id,
        Some(session),
        &process,
        crate::commands::gui_page_epoch(&app),
    )?;
    let cancel = process.child_token();
    let media = previews.admit(source, identity, &cancel).await?;
    let selected = media.select(Some(session), frame, &cancel)?;
    let engines = crate::commands::paths_for_app(&app);
    let valid = Box::pin(custom::validity(
        &engines, &media, &selected, &process, &masks,
    ))
    .await?;
    blocking(move || {
        media.check(&cancel)?;
        png(&DynamicImage::ImageLuma8(valid), &cancel)
    })
    .await
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Preview {
    id: Uuid,
    session: Option<Uuid>,
    gpu: Option<crate::engines::gpu_selection::GpuSelection>,
    source: InputSource,
    identity: String,
    frame: u64,
    foreground: bool,
    recipe: Option<Recipe>,
    #[serde(default)]
    lenses: bool,
    rig_side: Option<u32>,
}

#[tauri::command]
pub(crate) async fn mask_preview(
    app: tauri::AppHandle,
    previews: tauri::State<'_, Previews>,
    preview: Preview,
    control_revision: Option<u64>,
) -> std::result::Result<Response, tauri::ipc::InvokeError> {
    let epoch = crate::commands::gui_page_epoch(&app);
    // Admission precedes touching a slot. A busy or stale submission must not
    // displace an inference that has already been accepted.
    let permit = preview
        .recipe
        .as_ref()
        .map(|_| crate::desktop::reserve_at(&app, "gui", "mask", control_revision))
        .transpose()?;
    render_preview(&app, &previews, preview, epoch, permit)
        .await
        .map_err(Into::into)
}

async fn render_preview(
    app: &tauri::AppHandle,
    previews: &Previews,
    preview: Preview,
    epoch: u64,
    permit: Option<crate::desktop::Permit>,
) -> Result<Response> {
    let Preview {
        id,
        session,
        gpu,
        source,
        identity,
        frame,
        foreground,
        recipe,
        lenses,
        rig_side,
    } = preview;
    let engines = crate::commands::paths_for_app(app);
    let (slot, process) = match &permit {
        Some(p) => (&previews.inference, p.process().clone()),
        None => (&previews.view, ProcessManager::new()),
    };
    let _active = begin(slot, id, session, &process, epoch)?;
    if epoch != crate::commands::gui_page_epoch(app) {
        return Err(SplatError::Cancelled);
    }
    let cancel = process.child_token();
    let media = previews.admit(source, identity, &cancel).await?;
    let selected = media.select(session, frame, &cancel)?;
    if lenses {
        if !media.insv() || recipe.is_some() {
            return Err(failed());
        }
        let pair = Box::pin(selected.lenses(&engines, &media, &process)).await?;
        return blocking(move || {
            let photo = circles(&pair, 800, &cancel)?;
            media.check(&cancel)?;
            png(&photo, &cancel)
        })
        .await;
    }
    if let Some(ref requested) = recipe {
        if media.insv() && rig_side.is_some() {
            let info = media.video(&engines, &process).await?;
            if frame >= info.total_frames {
                return Err(failed());
            }
            requested.check_frames(info.total_frames)?;
            let requested = requested.clone();
            let views = Box::pin(batch::LensViews::new(&media, info, rig_side, &cancel)).await?;
            let pair = Box::pin(views.preview(&media, &selected, &engines, &process)).await?;
            check(&cancel)?;
            let mut batch = Box::pin(Batch::standalone(&engines, gpu.as_ref())).await;
            batch.enable_preview_cache();
            return blocking(move || {
                let _permit = permit;
                check(&cancel)?;
                let pixels = views.mask(
                    frame,
                    &pair,
                    |image| {
                        batch.generate(
                            &engines.brush,
                            image,
                            &requested,
                            frame,
                            foreground,
                            &cancel,
                        )
                    },
                    &cancel,
                )?;
                media.check(&cancel)?;
                if pixels.width() > 1600 {
                    png(&pixels.thumbnail(1600, 1600), &cancel)
                } else {
                    png(&pixels, &cancel)
                }
            })
            .await;
        }
    }
    let (image, count) = Box::pin(selected.original(&engines, &media, &process)).await?;
    check(&cancel)?;
    let mut batch = Batch::standalone(&engines, gpu.as_ref().filter(|_| recipe.is_some())).await;
    batch.enable_preview_cache();
    blocking(move || {
        // A blocking inference must retain the reservation even if the IPC
        // consumer goes away before the worker has stopped.
        let _permit = permit;
        check(&cancel)?;
        let mask;
        let image = if let Some(recipe) = recipe {
            recipe.check_frames(count)?;
            mask = DynamicImage::ImageLuma8(batch.generate(
                &engines.brush,
                &image,
                &recipe,
                frame,
                foreground,
                &cancel,
            )?);
            &mask
        } else {
            image.as_ref()
        };
        check(&cancel)?;
        // Do not clone a native photo just to shrink it for the canvas.
        let reduced;
        let display = if image.width().max(image.height()) > 1600 {
            reduced = image.thumbnail(1600, 1600);
            &reduced
        } else {
            image
        };
        media.check(&cancel)?;
        png(display, &cancel)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    #[test]
    fn circles_keep_optical_order_and_do_not_mirror_or_flip_either_eye() {
        let pair =
            [10, 50].map(|value| RgbImage::from_fn(16, 16, |x, y| Rgb([value, x as u8, y as u8])));
        let stop = CancellationToken::new();
        let out = circles(&pair, 800, &stop).unwrap().into_rgb8();
        assert_eq!(out.dimensions(), (32, 16));
        assert_eq!(out.get_pixel(2, 7).0, [10, 2, 7]);
        assert_eq!(out.get_pixel(19, 13).0, [50, 3, 13]);
        stop.cancel();
        assert!(matches!(
            circles(&pair, 80, &stop),
            Err(SplatError::Cancelled)
        ));
    }

    #[test]
    fn read_only_photos_do_not_replace_ai_and_old_page_cleanup_skips_the_new_view() {
        let control = crate::desktop::Control::default();
        let permit = control.acquire("gui", "mask", &Default::default()).unwrap();
        let worker = permit.clone();
        let previews = Previews::default();
        let session = Uuid::new_v4();
        let ai = begin(
            &previews.inference,
            Uuid::new_v4(),
            Some(session),
            permit.process(),
            1,
        )
        .unwrap();
        let read = ProcessManager::new();
        let _view = begin(&previews.view, Uuid::new_v4(), Some(session), &read, 2).unwrap();
        assert!(!permit.token().is_cancelled());
        assert!(matches!(
            begin(
                &previews.view,
                Uuid::new_v4(),
                None,
                &ProcessManager::new(),
                1
            ),
            Err(SplatError::Cancelled)
        ));
        assert_eq!(
            control
                .acquire("gui", "mask", &Default::default())
                .err()
                .unwrap()
                .code,
            "TASK_BUSY"
        );
        cancel_matching(&previews, |r| r.page_epoch < 2);
        assert!(worker.token().is_cancelled());
        assert!(!read.child_token().is_cancelled());
        drop(ai);
        drop(permit);
        assert!(control.busy());
        drop(worker);
        assert!(!control.busy());
    }

    #[test]
    fn maps_have_an_independent_cancel_slot_and_share_only_the_current_pair() {
        let state = Previews::default();
        let id = Uuid::new_v4();
        let photo = ProcessManager::new();
        let map = ProcessManager::new();
        let next = ProcessManager::new();
        let _photo = begin(&state.view, Uuid::new_v4(), Some(id), &photo, 1).unwrap();
        let old = begin(&state.map, Uuid::new_v4(), Some(id), &map, 1).unwrap();
        let _new = begin(&state.map, Uuid::new_v4(), Some(id), &next, 1).unwrap();
        drop(old);
        assert!(map.child_token().is_cancelled());
        assert!(!photo.child_token().is_cancelled());
        assert!(!next.child_token().is_cancelled());
        let media = Media {
            source: InputSource::Video {
                path: "a.insv".into(),
            },
            identity: "video".into(),
            revision: None,
            info: OnceCell::new(),
            current: Mutex::new(None),
        };
        let stop = photo.child_token();
        let first = media.select(Some(id), 0, &stop).unwrap();
        let same = media.select(Some(id), 0, &stop).unwrap();
        assert!(Arc::ptr_eq(&first, &same));
        let second = media.select(Some(id), 15, &stop).unwrap();
        assert!(!Arc::ptr_eq(&first, &second));
        assert!(Arc::ptr_eq(&first.timeline, &second.timeline));
        let other = media.select(Some(Uuid::new_v4()), 15, &stop).unwrap();
        assert!(!Arc::ptr_eq(&other.timeline, &second.timeline));
    }
}
