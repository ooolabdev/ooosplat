//! Resolve only explicitly selected custom layers in the original view.
//! The command admits and rechecks the source. We freeze the external inputs
//! separately so a change while decoding cannot publish a stale mask.
use super::{blocking, changed, check, Media, Selected};
use crate::{
    engines::{ffmpeg, ffprobe, EnginePaths},
    error::{Result, SplatError},
    pipeline::{
        inputs::InputSource,
        material_masks::{self as masks, MaskSource, MaterialMasks, ViewMask, ViewMasks},
    },
    process::ProcessManager,
    video::{
        self,
        panorama::{read_actual_frame_times, FrameTime, FrameTiming},
        PlannedFrame, VideoInfo,
    },
};
use image::{DynamicImage, GenericImageView, GrayImage, Luma};
use std::{path::Path, sync::Arc};
use tempfile::TempDir;
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;

fn pairing() -> SplatError {
    SplatError::Process(masks::PAIRING_ERROR.into())
}

fn timeline() -> SplatError {
    SplatError::Process(masks::TIMELINE_ERROR.into())
}

fn check_layers(masks: &MaterialMasks) -> Result<()> {
    if (masks.background.is_none() && masks.foreground.is_none())
        || [&masks.background, &masks.foreground]
            .into_iter()
            .flatten()
            .any(|role| !matches!(role, MaskSource::SourceAlpha | MaskSource::External { .. }))
    {
        return Err(pairing());
    }
    Ok(())
}

struct Paired {
    roles: ViewMasks,
    dimensions: (u32, u32),
    count: u64,
    // Keep each lossless video extraction alive through the blocking decode.
    scratch: Vec<TempDir>,
}

fn still(
    source: &InputSource,
    masks: &MaterialMasks,
    frame: u64,
    cancel: &CancellationToken,
) -> Result<Paired> {
    if matches!(source, InputSource::Images { paths } if paths.iter().any(|p| !video::is_image_file(p)))
    {
        return Err(pairing());
    }
    let views = masks::image_views(source)?;
    check(cancel)?;
    let index = usize::try_from(frame).map_err(|_| pairing())?;
    let view = views.get(index).ok_or_else(pairing)?;
    // Match every file before selecting by the original material's order.
    let roles = masks
        .pair_images(&views, false)?
        .into_iter()
        .nth(index)
        .ok_or_else(pairing)?;
    Ok(Paired {
        roles,
        dimensions: view.dimensions,
        count: views.len() as u64,
        scratch: Vec::new(),
    })
}

fn synchronized_frame(
    source: &[FrameTime],
    mask: &[FrameTime],
    frame: u64,
) -> Result<PlannedFrame> {
    let index = usize::try_from(frame).map_err(|_| timeline())?;
    let timestamp = |times: &[FrameTime]| {
        times
            .get(index)
            .filter(|t| t.source_frame_index == frame && t.pts.is_some())
            .and_then(|t| t.timestamp_seconds)
            .filter(|s| s.is_finite())
            .ok_or_else(timeline)
    };
    let seconds = timestamp(mask)?;
    // The two streams may have different time bases. ffprobe rounds each
    // timestamp to microseconds, as in masked_preparation::aligned_video_frames.
    if source.len() != mask.len() || (timestamp(source)? - seconds).abs() > 0.0000011 {
        return Err(timeline());
    }
    Ok(PlannedFrame {
        source_frame_index: frame,
        timestamp_seconds: Some(seconds),
    })
}

async fn times(
    engines: &EnginePaths,
    path: &Path,
    video: &VideoInfo,
    process: &ProcessManager,
) -> Result<Vec<FrameTime>> {
    Box::pin(read_actual_frame_times(
        &engines.ffprobe,
        path,
        video,
        process,
        FrameTiming::Synchronized,
    ))
    .await
}

async fn movie(
    engines: &EnginePaths,
    media: &Media,
    frame: u64,
    process: &ProcessManager,
    masks: &MaterialMasks,
) -> Result<Paired> {
    let cancel = process.child_token();
    let original = media.source.path();
    let video = media.video(engines, process).await?;
    if frame >= video.total_frames {
        return Err(timeline());
    }
    let dimensions = video::scaled_video_dimensions(video, u32::MAX);
    let mut roles = ViewMasks::default();
    let mut scratch = Vec::new();
    let source_times = OnceCell::new();
    for (role, output) in [
        (&masks.background, &mut roles.background),
        (&masks.foreground, &mut roles.foreground),
    ] {
        check(&cancel)?;
        *output = Some(match role {
            None => continue,
            Some(MaskSource::SourceAlpha) if video.has_alpha => ViewMask::SourceAlpha,
            Some(MaskSource::External {
                source: InputSource::Video { path },
                ..
            }) => {
                let mask =
                    Box::pin(ffprobe::probe_video(&engines.ffprobe, path, None, process)).await?;
                masks::check_video_metadata(video, &mask)?;
                check(&cancel)?;
                let original_times = source_times
                    .get_or_try_init(|| times(engines, original, video, process))
                    .await?;
                check(&cancel)?;
                let selected = {
                    let actual = times(engines, path, &mask, process).await?;
                    check(&cancel)?;
                    synchronized_frame(original_times, &actual, frame)?
                };
                let dir = tempfile::Builder::new()
                    .prefix("ooo-preview-mask-")
                    .tempdir()?;
                let out = dir.path().join("frames");
                let extracted = Box::pin(ffmpeg::extract_lossless_selected_frames(
                    &engines.ffmpeg,
                    path,
                    &out,
                    &[selected],
                    dimensions,
                    None,
                    process,
                    None,
                    FrameTiming::Synchronized,
                    false,
                    None,
                ))
                .await?;
                if extracted.frame_count != 1 {
                    return Err(timeline());
                }
                scratch.push(dir);
                ViewMask::External(out.join(format!("frame_{frame:010}.png")))
            }
            Some(MaskSource::External { source, .. }) => {
                let source = source.clone();
                let stop = cancel.clone();
                blocking(move || {
                    check(&stop)?;
                    let file = masks::video_sequence(&source, dimensions)?
                        .remove(&frame)
                        .ok_or_else(timeline)?;
                    Ok(ViewMask::External(file))
                })
                .await?
            }
            _ => return Err(pairing()),
        });
    }
    Ok(Paired {
        roles,
        dimensions,
        count: video.total_frames,
        scratch,
    })
}

/// Borrow the cached original. Only the validity planes are needed here,
/// so an 8K panorama never needs a second full-size training image.
fn effective(
    image: &DynamicImage,
    roles: &ViewMasks,
    cancel: &CancellationToken,
) -> Result<GrayImage> {
    if !image.color().has_alpha()
        && [&roles.background, &roles.foreground]
            .into_iter()
            .any(|role| matches!(role, Some(ViewMask::SourceAlpha)))
    {
        return Err(pairing());
    }
    // Reduce the soft plane before decoding the other mask. Threshold the
    // foreground at native precision, exactly as in compose_pixels.
    let background = masks::validity(image, roles.background.as_ref(), cancel)?
        .map(|plane| DynamicImage::ImageLuma16(plane).into_luma8());
    let foreground =
        masks::validity(image, roles.foreground.as_ref(), cancel)?.map(masks::strict_foreground);
    check(cancel)?;
    Ok(match (background, foreground) {
        (Some(mut alpha), Some(valid)) => {
            for (row, keep) in alpha.rows_mut().zip(valid.rows()) {
                check(cancel)?;
                for (pixel, gate) in row.zip(keep) {
                    pixel[0] = pixel[0].min(gate[0]);
                }
            }
            alpha
        }
        (Some(mask), None) | (None, Some(mask)) => mask,
        // A mixed photo group can contain RGB views with no source alpha.
        (None, None) => GrayImage::from_pixel(image.width(), image.height(), Luma([255])),
    })
}

fn display(
    (image, count): (Arc<DynamicImage>, u64),
    paired: Paired,
    frozen: &MaterialMasks,
    cancel: &CancellationToken,
) -> Result<GrayImage> {
    check(cancel)?;
    if count != paired.count || image.dimensions() != paired.dimensions {
        return Err(changed());
    }
    let valid = effective(&image, &paired.roles, cancel)?;
    drop(paired.scratch);
    check(cancel)?;
    let display = if valid.width().max(valid.height()) > 1600 {
        DynamicImage::ImageLuma8(valid)
            .thumbnail(1600, 1600)
            .into_luma8()
    } else {
        valid
    };
    check(cancel)?;
    frozen.check_identities()?;
    check(cancel)?;
    Ok(display)
}

pub(super) async fn validity(
    engines: &EnginePaths,
    media: &Media,
    selected: &Selected,
    process: &ProcessManager,
    masks: &MaterialMasks,
) -> Result<GrayImage> {
    let cancel = process.child_token();
    check(&cancel)?;
    check_layers(masks)?;
    let frame = selected.frame;
    let source = media.source.clone();
    let masks = masks.clone();
    let stop = cancel.clone();
    let (frozen, photo) = blocking(move || {
        check(&stop)?;
        let frozen = masks.frozen()?;
        check(&stop)?;
        let photo = if let InputSource::Video { path } = &source {
            let original = path.canonicalize()?;
            let same_video = [&frozen.background, &frozen.foreground]
                .into_iter()
                .flatten()
                .filter_map(MaskSource::external)
                .any(|source| matches!(source, InputSource::Video { path } if *path == original));
            if !video::is_video_file(&original) || same_video {
                return Err(pairing());
            }
            None
        } else {
            Some(still(&source, &frozen, frame, &stop)?)
        };
        Ok((frozen, photo))
    })
    .await?;
    check(&cancel)?;
    let paired = match photo {
        Some(paired) => paired,
        None => Box::pin(movie(engines, media, frame, process, &frozen)).await?,
    };
    check(&cancel)?;
    let image = Box::pin(selected.original(engines, media, process)).await?;
    blocking(move || display(image, paired, &frozen, &cancel)).await
}

#[cfg(test)]
mod tests {
    use super::super::Previews;
    use super::*;
    use image::{ImageEncoder, RgbImage, Rgba, RgbaImage};

    fn engines() -> EnginePaths {
        EnginePaths {
            root: Default::default(),
            ffmpeg: Default::default(),
            ffprobe: Default::default(),
            colmap: Default::default(),
            brush: Default::default(),
        }
    }

    async fn admit(source: InputSource) -> Arc<Media> {
        let identity = source.identity().unwrap();
        Previews::default()
            .admit(source, identity, &CancellationToken::new())
            .await
            .unwrap()
    }

    async fn preview(media: &Media, frame: u64, masks: &MaterialMasks) -> Result<GrayImage> {
        let selected = Selected::new(frame, Default::default());
        validity(&engines(), media, &selected, &ProcessManager::new(), masks).await
    }

    fn external(dir: &Path) -> MaskSource {
        MaskSource::External {
            source: InputSource::ImageFolder { path: dir.into() },
            identity: None,
        }
    }

    #[test]
    fn only_explicit_custom_layers_are_accepted() {
        assert!(check_layers(&MaterialMasks::default()).is_err());
        for layer in [
            serde_json::json!({"kind":"ai","recipe":{"version":1}}),
            serde_json::json!({"kind":"combined","recipe":{"version":1},"custom":{"kind":"sourceAlpha"}}),
        ] {
            let masks = MaterialMasks {
                background: Some(MaskSource::SourceAlpha),
                foreground: Some(serde_json::from_value(layer).unwrap()),
            };
            assert!(check_layers(&masks).is_err());
        }
    }

    #[test]
    fn borrowed_planes_match_production_at_both_source_bit_depths() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("external.png");
        let samples = [0_u16, 1, 127, 128, 32_767, 32_768, 65_534, 65_535];
        let width = samples.len() as u32;
        let native = DynamicImage::ImageRgba16(image::ImageBuffer::from_fn(width, 1, |x, _| {
            Rgba([10, 20, 30, samples[x as usize]])
        }));
        DynamicImage::ImageLuma16(image::ImageBuffer::from_fn(width, 1, |x, _| {
            Luma([samples[(width - x - 1) as usize]])
        }))
        .save(&file)
        .unwrap();
        let cancel = CancellationToken::new();
        for image in [DynamicImage::ImageRgba8(native.to_rgba8()), native] {
            let external = Some(ViewMask::External(file.clone()));
            let alpha = Some(ViewMask::SourceAlpha);
            for (background, foreground) in [
                (alpha.clone(), external.clone()),
                (external.clone(), alpha.clone()),
                (external, None),
                (None, alpha),
            ] {
                let roles = ViewMasks {
                    background,
                    foreground,
                };
                let expected = masks::compose_pixels(image.clone(), &roles, &cancel)
                    .unwrap()
                    .effective_mask()
                    .unwrap()
                    .unwrap();
                assert_eq!(effective(&image, &roles, &cancel).unwrap(), expected);
            }
        }
    }

    #[tokio::test]
    async fn stills_pair_by_name_and_preserve_only_selected_alpha() {
        let root = tempfile::tempdir().unwrap();
        let second = root.path().join("shot_2.png");
        let tenth = root.path().join("shot_10.png");
        let folder = root.path().join("masks");
        std::fs::create_dir(&folder).unwrap();
        RgbImage::new(3, 1).save(&second).unwrap();
        RgbaImage::from_fn(3, 1, |x, _| Rgba([0, 0, 0, [41, 79, 128][x as usize]]))
            .save(&tenth)
            .unwrap();
        let media = admit(InputSource::Images {
            paths: vec![tenth, second],
        })
        .await;
        let mut masks = MaterialMasks {
            background: Some(MaskSource::SourceAlpha),
            foreground: Some(external(&folder)),
        };
        let mask = folder.join("shot_10.png.png");
        RgbaImage::from_fn(3, 1, |x, _| {
            let v = [127, 128, 255][x as usize];
            Rgba([v, v, v, 255])
        })
        .save(&mask)
        .unwrap();
        // Even the unselected member must be paired.
        assert!(preview(&media, 1, &masks).await.is_err());
        GrayImage::from_pixel(3, 1, Luma([255]))
            .save(folder.join("shot_2.png"))
            .unwrap();
        assert_eq!(
            preview(&media, 0, &masks).await.unwrap().as_raw(),
            &[255; 3]
        );
        assert_eq!(
            preview(&media, 1, &masks).await.unwrap().as_raw(),
            &[0, 79, 128]
        );
        masks.background = None;
        let frozen = masks.frozen().unwrap();
        assert_eq!(
            preview(&media, 1, &frozen).await.unwrap().as_raw(),
            &[0, 255, 255]
        );
        assert!(preview(&media, 2, &frozen).await.is_err());
        // Change a *different* mask between pairing and the final read. The
        // selected pixels still decode, but their collection is no longer valid.
        let stop = CancellationToken::new();
        let paired = still(&media.source, &frozen, 1, &stop).unwrap();
        let image = Selected::new(1, Default::default())
            .original(&engines(), &media, &ProcessManager::new())
            .await
            .unwrap();
        std::fs::write(folder.join("shot_2.png"), b"changed").unwrap();
        assert!(matches!(display(image, paired, &frozen, &stop),
            Err(SplatError::Process(message)) if message == masks::IDENTITY_ERROR));
        assert!(matches!(preview(&media, 1, &frozen).await,
            Err(SplatError::Process(message)) if message == masks::IDENTITY_ERROR));
    }

    #[tokio::test]
    async fn source_exif_and_transparent_external_pixels_share_display_coordinates() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("view.png");
        let mut encoder =
            image::codecs::png::PngEncoder::new(std::fs::File::create(&path).unwrap());
        let mut tiff = b"II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
        tiff.extend([6, 0, 0, 0, 0, 0, 0, 0]);
        encoder.set_exif_metadata(tiff).unwrap();
        RgbaImage::from_fn(2, 1, |x, _| Rgba([0, 0, 0, if x == 0 { 255 } else { 0 }]))
            .write_with_encoder(encoder)
            .unwrap();
        let media = admit(InputSource::Images { paths: vec![path] }).await;
        let folder = root.path().join("masks");
        std::fs::create_dir(&folder).unwrap();
        RgbaImage::from_pixel(1, 2, Rgba([255, 255, 255, 63]))
            .save(folder.join("view.png"))
            .unwrap();
        let masks = MaterialMasks {
            background: Some(external(&folder)),
            foreground: Some(MaskSource::SourceAlpha),
        };
        let valid = preview(&media, 0, &masks).await.unwrap();
        assert_eq!(valid.dimensions(), (1, 2));
        assert_eq!(valid.as_raw(), &[63, 0]);
    }

    #[test]
    fn matching_actual_frames_requires_count_ordinal_and_presentation_time() {
        let times = [0, 137].map(|ms| FrameTime {
            source_frame_index: u64::from(ms != 0),
            pts: Some(ms),
            timestamp_seconds: Some(ms as f64 / 1000.0),
        });
        let mut mask = times.clone();
        mask[1].pts = Some(137_001);
        mask[1].timestamp_seconds = Some(0.137001);
        assert_eq!(
            synchronized_frame(&times, &mask, 1)
                .unwrap()
                .timestamp_seconds,
            Some(0.137001)
        );
        assert!(synchronized_frame(&times, &mask[..1], 0).is_err());
        assert!(synchronized_frame(&times, &mask, 2).is_err());
        mask[1].timestamp_seconds = Some(0.137002);
        assert!(synchronized_frame(&times, &mask, 1).is_err());
        mask[1].timestamp_seconds = Some(f64::NAN);
        assert!(synchronized_frame(&times, &mask, 1).is_err());
        mask[1].timestamp_seconds = Some(0.137);
        mask[1].pts = None;
        assert!(synchronized_frame(&mask, &times, 1).is_err());
        mask[1].pts = Some(137);
        mask[1].source_frame_index = 0;
        assert!(synchronized_frame(&times, &mask, 1).is_err());
    }

    #[tokio::test]
    async fn video_sequences_use_rotated_size_and_original_frame_without_synthetic_alpha() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("clip.mov");
        std::fs::write(&path, b"fixture").unwrap();
        let media = admit(InputSource::Video { path }).await;
        media
            .info
            .set(VideoInfo {
                duration: 1.0,
                width: 2,
                height: 3,
                rotation: 90,
                fps: 24.0,
                total_frames: 24,
                codec: "h264".into(),
                pixel_format: "yuv420p".into(),
                has_alpha: false,
            })
            .unwrap();
        let selected = Selected::new(17, Default::default());
        selected
            .image
            .set((Arc::new(DynamicImage::new_rgba8(3, 2)), 24))
            .unwrap();
        for (name, v) in [("1.png", 10), ("frame_0000000017.png", 90)] {
            GrayImage::from_pixel(3, 2, Luma([v]))
                .save(root.path().join(name))
                .unwrap();
        }
        let mut masks = MaterialMasks {
            background: Some(external(root.path())),
            foreground: None,
        };
        let process = ProcessManager::new();
        let valid = validity(&engines(), &media, &selected, &process, &masks)
            .await
            .unwrap();
        assert_eq!(valid.dimensions(), (3, 2));
        assert_eq!(valid.as_raw(), &[90; 6]);
        assert!(matches!(preview(&media, 0, &masks).await,
            Err(SplatError::Process(message)) if message == masks::TIMELINE_ERROR));
        masks.background = Some(MaskSource::SourceAlpha);
        assert!(
            matches!(validity(&engines(), &media, &selected, &process, &masks).await,
            Err(SplatError::Process(message)) if message == masks::PAIRING_ERROR)
        );
        masks.background = Some(MaskSource::External {
            source: media.source.clone(),
            identity: None,
        });
        assert!(
            matches!(validity(&engines(), &media, &selected, &process, &masks).await,
            Err(SplatError::Process(message)) if message == masks::PAIRING_ERROR)
        );
        process.cancel();
        assert!(matches!(
            validity(&engines(), &media, &selected, &process, &masks).await,
            Err(SplatError::Cancelled)
        ));
    }

    #[test]
    fn staged_video_mask_keeps_native_threshold_and_is_cleaned_on_cancel() {
        for cancelled in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().to_owned();
            let file = root.join("frame_0000000017.png");
            DynamicImage::ImageLuma16(image::ImageBuffer::from_fn(2, 1, |x, _| {
                Luma([if x == 0 { 32_767 } else { 32_768 }])
            }))
            .save(&file)
            .unwrap();
            let paired = Paired {
                roles: ViewMasks {
                    background: None,
                    foreground: Some(ViewMask::External(file)),
                },
                dimensions: (2, 1),
                count: 18,
                scratch: vec![dir],
            };
            let stop = CancellationToken::new();
            if cancelled {
                stop.cancel();
            }
            let image = Arc::new(DynamicImage::new_rgb8(2, 1));
            let result = display((image, 18), paired, &MaterialMasks::default(), &stop);
            if cancelled {
                assert!(matches!(result, Err(SplatError::Cancelled)));
            } else {
                assert_eq!(result.unwrap().as_raw(), &[0, 255]);
            }
            assert!(!root.exists());
        }
    }

    #[test]
    fn display_never_upscales_and_matches_the_original_thumbnail() {
        for (w, h) in [(4, 3), (1600, 3), (3200, 6), (4, 3200)] {
            let image = DynamicImage::new_rgb8(w, h);
            let expected = if w.max(h) > 1600 {
                image.thumbnail(1600, 1600).dimensions()
            } else {
                (w, h)
            };
            let paired = Paired {
                roles: ViewMasks::default(),
                dimensions: (w, h),
                count: 1,
                scratch: vec![],
            };
            let valid = display(
                (Arc::new(image), 1),
                paired,
                &MaterialMasks::default(),
                &CancellationToken::new(),
            )
            .unwrap();
            assert_eq!(valid.dimensions(), expected);
            assert!(valid.as_raw().iter().all(|&v| v == 255));
        }
    }
}
