//! The same checks guard custom drafts, CLI preflight, and the files actually
//! fed to the reconstruction. No implicit compositing or sensor guessing.
use super::{
    dataset,
    workspace::{blocking, check_cancel, copy_new, invalid, unsupported, write_new},
};
use crate::{
    engines::{ffmpeg::extract_selected_frames, ffprobe, EnginePaths},
    pipeline::generation_policy::GenerationPolicy,
    presets::Quality,
    process::ProcessManager,
    tasks::{Result, ServiceError},
    video::{self, image_projection, panorama},
};
use image::{DynamicImage, ImageDecoder, ImageReader};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

mod camera;
use camera::Camera;
#[cfg(test)]
mod tests;

fn issue(reason: &str, message: &str) -> ServiceError {
    let mut error = unsupported(message);
    error.details = Some(json!({"reason":reason, "alternative":"balanced"}));
    error
}

fn alpha() -> ServiceError {
    issue("alpha", "自定义档不支持透明背景，请使用预设档位")
}

fn incompatible() -> ServiceError {
    issue(
        "camera",
        "素材尺寸或相机参数不一致，或无法确认兼容性，请改用预设档位",
    )
}

pub(crate) fn plain_photo(path: &Path, cancel: &CancellationToken) -> Result<DynamicImage> {
    check_cancel(cancel)?;
    let mut reader = ImageReader::open(path)?.with_guessed_format()?;
    if reader.format() != Some(image::ImageFormat::Png) {
        return Err(alpha());
    }
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(panorama::MAX_DECODE_BYTES);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(|_| alpha())?;
    if decoder.total_bytes() > panorama::MAX_DECODE_BYTES {
        return Err(unsupported("图片超出解码限制"));
    }
    let image = DynamicImage::from_decoder(decoder).map_err(|_| alpha())?;
    check_cancel(cancel)?;
    // Test at native precision. 65534 is *not* opaque even though it rounds to 255.
    let opaque = match &image {
        DynamicImage::ImageRgba8(p) => p.pixels().all(|v| v[3] == 255),
        DynamicImage::ImageRgba16(p) => p.pixels().all(|v| v[3] == 65535),
        DynamicImage::ImageLumaA8(p) => p.pixels().all(|v| v[1] == 255),
        DynamicImage::ImageLumaA16(p) => p.pixels().all(|v| v[1] == 65535),
        _ => false,
    };
    if !opaque {
        return Err(alpha());
    }
    Ok(image)
}

pub(super) fn stage_photo(source: &Path, target: &Path, cancel: &CancellationToken) -> Result<()> {
    if !image_projection::inspect(source)?.alpha {
        return copy_new(source, target, cancel);
    }
    let image = plain_photo(source, cancel)?;
    if target.try_exists()? {
        return Err(invalid("不允许覆盖已有照片"));
    }
    video::image_sequence::write_mask_aware_sfm_png(Some(source), &image, target, None, cancel)?;
    Ok(())
}

pub(super) fn verify_photos(
    analysis: &image_projection::ImageFolderAnalysis,
    strict: bool,
    cancel: &CancellationToken,
) -> Result<Camera> {
    let mut camera = Camera::default();
    if analysis.detection.unsupported
        || analysis.detection.requires_choice
        || analysis.images.iter().any(|v| {
            v.complete_erp
                || v.unsupported
                || v.orientation != 1
                || v.width == v.height.saturating_mul(2)
        })
    {
        return Err(issue(
            "panorama",
            "全景、2:1 或未校正方向的图片请使用预设档位",
        ));
    }
    for photo in &analysis.images {
        check_cancel(cancel)?;
        if !dataset::within_decode_limit(photo.width, photo.height)
            || (photo.width, photo.height) != (analysis.info.width, analysis.info.height)
        {
            return Err(incompatible());
        }
        if photo.alpha {
            plain_photo(&photo.path, cancel)?;
        }
        camera.merge(Camera::photo(&photo.path)?, strict)?;
    }
    Ok(camera)
}

pub(crate) fn verify_video(path: &Path, info: &video::VideoInfo, metadata: &Value) -> Result<()> {
    let detection = panorama::detect_metadata(
        metadata,
        info,
        path.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("mp4")),
    );
    if info.has_alpha {
        return Err(alpha());
    }
    let spherical = metadata["streams"][0]["side_data_list"]
        .as_array()
        .is_some_and(|entries| {
            entries.iter().any(|item| {
                item["side_data_type"]
                    .as_str()
                    .is_some_and(|tag| tag.contains("Spherical"))
            })
        });
    if info.pixel_format.is_empty()
        || spherical
        || detection.insv_model.is_some()
        || detection.unsupported
        || detection.confirmed_erp
        || detection.requires_choice
        || info.width == info.height.saturating_mul(2)
        || video::insv::is_insv(path)
    {
        return Err(issue(
            "panorama",
            "自定义档不支持全景、INSV 或无法确认投影的视频，请使用预设档位",
        ));
    }
    Ok(())
}

enum Part {
    Photos { files: Vec<PathBuf>, loose: bool },
    Video(PathBuf, video::FramePlan),
}

/// An in-memory plan only. Preparing the output repeats the checks against
/// the actual sources and the artifact store fingerprints *each* input.
pub(crate) struct Batch {
    parts: Vec<(usize, Part)>,
    sources: usize,
    pub(crate) count: usize,
    pub(crate) video: bool,
    dimensions: (u32, u32),
    pub(crate) rgb8: bool,
    pub(crate) rgb: bool,
}

impl Batch {
    pub(crate) async fn inspect(
        paths: &[PathBuf],
        engines: &EnginePaths,
        process: &ProcessManager,
        quality: Quality,
        policy: GenerationPolicy,
        removals: &[Option<f64>],
    ) -> Result<Self> {
        if !removals.is_empty()
            && (removals.len() != paths.len()
                || policy.frame_sampling_fps.is_some()
                || policy.frame_sampling_ratio.is_some())
        {
            return Err(invalid("请为每段视频单独指定抽帧设置"));
        }
        let cancel = process.child_token();
        let strict = paths.len() > 1
            && paths
                .iter()
                .any(|path| !video::is_image_file(path) || path.is_dir());
        let mut seen = HashSet::new();
        let mut common = Camera::default();
        let mut dimensions = None;
        let mut parts = vec![];
        let mut count = 0usize;
        let mut video = false;
        let mut rgb8 = true;
        let mut rgb = true;
        let mut next = 0;
        while next < paths.len() {
            let i = next;
            next += 1;
            let path = &paths[i];
            let removal = removals.get(i).copied().flatten();
            check_cancel(&cancel)?;
            let (part, size, camera) = if !path.is_dir() && video::is_video_file(path) {
                if video::insv::is_insv(path) || !seen.insert(path.canonicalize()?) {
                    return Err(incompatible());
                }
                let (info, metadata) =
                    ffprobe::probe_video_metadata(&engines.ffprobe, path, None, process).await?;
                verify_video(path, &info, &metadata)?;
                let plan = policy.frame_plan_for_material(&info, quality, removal)?;
                let size = if info.rotation.rem_euclid(180) == 90 {
                    (info.height, info.width)
                } else {
                    (info.width, info.height)
                };
                if plan.selected_frames.is_empty() || !dataset::within_decode_limit(size.0, size.1)
                {
                    return Err(incompatible());
                }
                count += plan.selected_frames.len();
                video = true;
                (
                    Part::Video(path.clone(), plan),
                    size,
                    Camera::video(&metadata)?,
                )
            } else {
                // Inspect consecutive loose photos in one bounded reader pool,
                // not a new OS thread and blocking task for every single image.
                let loose = !path.is_dir();
                if loose {
                    while next < paths.len()
                        && video::is_image_file(&paths[next])
                        && !paths[next].is_dir()
                    {
                        next += 1;
                    }
                }
                if !removals.is_empty() && removals[i..next].iter().any(Option::is_some) {
                    return Err(invalid("照片不接受抽帧设置"));
                }
                let entries = paths[i..next].to_vec();
                let token = cancel.clone();
                let (files, size, camera, part_rgb8, part_rgb) = blocking(move || {
                    let files = if loose {
                        entries
                    } else {
                        video::list_images(&entries[0])?
                    };
                    let analysis = image_projection::analyze_files(&files, String::new(), true)?;
                    let camera = verify_photos(&analysis, strict, &token)?;
                    let mut part_rgb8 = true;
                    let mut part_rgb = true;
                    for file in &files {
                        check_cancel(&token)?;
                        let decoder = ImageReader::open(file)?
                            .into_decoder()
                            .map_err(|_| unsupported("图片解码失败"))?;
                        part_rgb &= matches!(
                            decoder.color_type(),
                            image::ColorType::Rgb8
                                | image::ColorType::Rgba8
                                | image::ColorType::Rgb16
                                | image::ColorType::Rgba16
                        );
                        part_rgb8 &= matches!(
                            decoder.color_type(),
                            image::ColorType::Rgb8 | image::ColorType::Rgba8
                        );
                    }
                    Ok((
                        files,
                        (analysis.info.width, analysis.info.height),
                        camera,
                        part_rgb8,
                        part_rgb,
                    ))
                })
                .await?;
                for file in &files {
                    if !seen.insert(file.canonicalize()?) {
                        return Err(invalid("请移除重复添加的素材"));
                    }
                }
                count += files.len();
                rgb8 &= part_rgb8;
                rgb &= part_rgb;
                (Part::Photos { files, loose }, size, camera)
            };
            if dimensions.replace(size).is_some_and(|old| old != size) {
                return Err(incompatible());
            }
            common.merge(camera, strict)?;
            parts.push((i, part));
        }
        if !video && (policy.frame_sampling_fps.is_some() || policy.frame_sampling_ratio.is_some())
        {
            return Err(invalid("照片项目不接受视频抽帧帧率"));
        }
        Ok(Self {
            parts,
            sources: paths.len(),
            count,
            video,
            dimensions: dimensions.ok_or_else(incompatible)?,
            rgb8,
            rgb,
        })
    }

    pub(crate) fn summary(&self) -> Value {
        json!({"frameCount":self.count,"sourceCount":self.sources,"width":self.dimensions.0,"height":self.dimensions.1,
            "hasVideo":self.video,"rgb8":self.rgb8,"rgb":self.rgb,"maskCount":0})
    }
}

impl Batch {
    pub(crate) async fn stage(
        self,
        engines: &EnginePaths,
        process: &ProcessManager,
        output: PathBuf,
    ) -> Result<Value> {
        let result = self.summary();
        let images = output.join("images");
        fs::create_dir(&output)?;
        fs::create_dir(&images)?;
        let mut mapping = Vec::with_capacity(self.count);
        let cancel = process.child_token();
        for (index, part) in self.parts {
            check_cancel(&cancel)?;
            let scratch;
            let (files, frames, loose) = match part {
                Part::Photos { files, loose } => (files, None, loose),
                Part::Video(path, plan) => {
                    scratch = tempfile::Builder::new()
                        .prefix(".frames-")
                        .tempdir_in(&output)?;
                    let frames = scratch.path().join("frames");
                    let actual = extract_selected_frames(
                        &engines.ffmpeg,
                        &path,
                        &frames,
                        &scratch.path().join("colmap"),
                        &scratch.path().join("masks"),
                        &plan.selected_frames,
                        false,
                        None,
                        None,
                        process,
                        None,
                    )
                    .await?;
                    let indices = actual.source_indices.ok_or_else(incompatible)?;
                    if actual.has_alpha
                        || actual.mask_count != 0
                        || (actual.width, actual.height) != self.dimensions
                        || actual.frame_count != plan.selected_frames.len() as u64
                        || !indices
                            .iter()
                            .copied()
                            .eq(plan.selected_frames.iter().map(|v| v.source_frame_index))
                    {
                        return Err(incompatible());
                    }
                    let files = video::list_images(&frames)?;
                    if files.len() != indices.len() {
                        return Err(incompatible());
                    }
                    (files, Some(indices), false)
                }
            };
            let folder = images.clone();
            let token = cancel.clone();
            let offset = mapping.len();
            let records = blocking(move || {
                let mut records = Vec::with_capacity(files.len());
                for (n, path) in files.iter().enumerate() {
                    check_cancel(&token)?;
                    let ext = path
                        .extension()
                        .and_then(|v| v.to_str())
                        .ok_or_else(incompatible)?
                        .to_ascii_lowercase();
                    let name = format!("frame_{:08}.{ext}", offset + n + 1);
                    stage_photo(path, &folder.join(&name), &token)?;
                    let source = if loose { index + n } else { index };
                    let mut row = json!({"sourceIndex":source,"preparedName":name});
                    if let Some(frames) = &frames {
                        row["sourceFrameIndex"] = json!(frames[n]);
                    } else {
                        row["sourceName"] = json!(dataset::image_name(path)?);
                    }
                    records.push(row);
                }
                Ok(records)
            })
            .await?;
            mapping.extend(records);
        }
        check_cancel(&cancel)?;
        if self.count != mapping.len() {
            return Err(incompatible());
        }
        write_new(
            &output.join("source-map.json"),
            &serde_json::to_vec(&json!({"version":1,"views":mapping}))?,
        )?;
        Ok(result)
    }
}
