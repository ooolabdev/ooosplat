//! Decode only selected lens frames. FFmpeg owns the two decoders, while the
//! bounded RGB pipes and the stitcher never materialize an intermediate movie.
mod cache;
use super::*;
use crate::{
    process::{ProcessStream, ProcessUpdate},
    video::{
        insv::{Clip, GpuTarget, InsvError, LensTrack},
        insv_source, VideoInfo,
    },
};
use image::{codecs::jpeg::JpegEncoder, RgbImage};
use tokio::sync::mpsc;

fn failed(stage: &str, index: usize) {
    tracing::warn!(stage, index, "INSV frame extraction failed");
    #[cfg(test)]
    eprintln!("INSV frame extraction failed: {stage} at {index}");
}

struct Decoder<'a> {
    executable: &'a Path,
    clip: &'a Clip,
    script: &'a Path,
    side: u32,
    count: usize,
    manager: &'a ProcessManager,
}

impl Decoder<'_> {
    async fn run(
        &self,
        track: LensTrack,
        stats: &Path,
        sink: mpsc::Sender<Vec<u8>>,
    ) -> Result<Vec<EncodedFrameMapping>> {
        let input = &self.clip.sources[track.source_index];
        let spec = ProcessSpec {
            executable: self.executable.into(),
            args: vec![
                "-hide_banner".into(),
                "-v".into(),
                "error".into(),
                "-nostdin".into(),
                "-nostats".into(),
                "-xerror".into(),
                "-copyts".into(),
                "-threads".into(),
                "2".into(),
                "-i".into(),
                input.into(),
                "-map".into(),
                format!("0:v:{}", track.video_index).into(),
                "-filter_threads".into(),
                "2".into(),
                // Read the selection graph from a file without the deprecated
                // filter_script option (removed in FFmpeg 9).
                "-/filter:v".into(),
                self.script.into(),
                "-fps_mode".into(),
                "passthrough".into(),
                "-frames:v".into(),
                self.count.to_string().into(),
                "-c:v".into(),
                "rawvideo".into(),
                "-threads:v".into(),
                "1".into(),
                "-stats_enc_pre".into(),
                stats.into(),
                "-stats_enc_pre_fmt".into(),
                FRAME_STATS_FORMAT.into(),
                "-f".into(),
                "rawvideo".into(),
                "pipe:1".into(),
            ],
            working_directory: input.parent().map(Path::to_owned),
            log_path: None,
            observer: None,
        };
        let size = self.side as usize * self.side as usize * 3;
        let output = self.manager.run_frames(spec, size, sink).await?;
        if !output.success {
            failed("decoder", track.video_index);
            #[cfg(test)]
            eprintln!("{}", output.failure_detail());
            tracing::warn!(code = ?output.exit_code, detail = %output.failure_detail(), "INSV decoder failed");
            return Err(InsvError::Mismatch.into());
        }
        read_frame_stats(stats, self.count).await
    }
}

fn frame(rx: &mut mpsc::Receiver<Vec<u8>>, side: u32) -> Result<RgbImage> {
    rx.blocking_recv()
        .and_then(|bytes| RgbImage::from_raw(side, side, bytes))
        .ok_or_else(|| InsvError::Mismatch.into())
}

fn encode(pixels: &RgbImage, path: &Path, png: bool) -> Result<()> {
    let mut file = std::io::BufWriter::new(std::fs::File::create_new(path)?);
    let result = if png {
        pixels.write_to(&mut file, image::ImageFormat::Png)
    } else {
        JpegEncoder::new_with_quality(&mut file, 95).encode_image(pixels)
    };
    result.map_err(|err| SplatError::Io(std::io::Error::other(err)))?;
    std::io::Write::flush(&mut file)?;
    Ok(())
}

type Samples = std::collections::BTreeMap<u64, Vec<[[f64; 3]; 2]>>;

#[derive(Default)]
struct RenderStats {
    gpu: usize,
    cpu: usize,
    cached: usize,
    fallback: bool,
    elapsed: std::time::Duration,
}

struct StitchJob {
    output: PathBuf,
    cache: Option<cache::Cache>,
    gpu: Option<Box<GpuTarget>>,
    side: u32,
    video: VideoInfo,
    frames: Vec<PlannedFrame>,
    png: bool,
    observer: Option<ProcessObserver>,
}

impl StitchJob {
    fn run(
        &self,
        clip: &Clip,
        mut left: mpsc::Receiver<Vec<u8>>,
        mut right: mpsc::Receiver<Vec<u8>>,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<(Samples, Vec<PathBuf>, RenderStats)> {
        let mut stitcher =
            clip.prepare(self.video.total_frames as usize, self.video.fps, self.side)?;
        let mut stats = RenderStats::default();
        if let Some(target) = &self.gpu {
            stats.fallback = !stitcher.bind_gpu(target, cancel)?;
        }
        tracing::debug!(
            stabilized = stitcher.stabilized(),
            "INSV orientation timeline"
        );
        let mut samples = Samples::new();
        let mut files = Vec::with_capacity(self.frames.len());
        let stride = self.frames.len().div_ceil(32);
        let ext = if self.png { "png" } else { "jpg" };
        for (i, planned) in self.frames.iter().enumerate() {
            let index = planned.source_frame_index as usize;
            let a = frame(&mut left, self.side).inspect_err(|_| failed("left pipe", index))?;
            let b = frame(&mut right, self.side).inspect_err(|_| failed("right pipe", index))?;
            if clip.centers_m.is_some() && i % stride == 0 {
                match stitcher.stereo(index, [&a, &b], cancel) {
                    Ok(points) if !points.is_empty() => {
                        samples.insert(
                            planned.source_frame_index,
                            points
                                .into_iter()
                                .map(|p| [p.direction, p.point_m])
                                .collect(),
                        );
                    }
                    Err(InsvError::Cancelled) => return Err(SplatError::Cancelled),
                    _ => {} // Metric evidence is optional; stitching is not.
                }
            }
            let use_gpu = stitcher.uses_gpu();
            let slot = self.cache.as_ref().map(|c| (c, c.key(index, [&a, &b])));
            let saved = slot
                .as_ref()
                .and_then(|(c, key)| c.verified(&cache::render_key(key, use_gpu), self.side));
            if let Some(path) = saved {
                stats.cached += 1;
                files.push(path);
            } else {
                let started = std::time::Instant::now();
                let pixels = stitcher
                    .stitch(index, [&a, &b], cancel)
                    .inspect_err(|err| {
                        if !matches!(err, InsvError::Cancelled) {
                            failed("projection", index);
                        }
                    })?;
                stats.elapsed += started.elapsed();
                let gpu_rendered = stitcher.uses_gpu();
                if gpu_rendered {
                    stats.gpu += 1;
                } else {
                    stats.cpu += 1;
                    stats.fallback |= use_gpu;
                }
                let path = self.output.join(format!("frame_{:06}.{ext}", i + 1));
                encode(&pixels, &path, self.png)?;
                // A failed dispatch re-renders this very frame on CPU.
                let saved = slot.and_then(|(c, key)| {
                    c.checkpoint(&cache::render_key(&key, gpu_rendered), &path)
                });
                files.push(saved.unwrap_or(path));
            }
            if let Some(observer) = &self.observer {
                observer(ProcessUpdate::Line {
                    stream: ProcessStream::Stdout,
                    line: format!("frame={}", i + 1),
                });
            }
        }
        Ok((samples, files, stats))
    }
}

fn timestamps_match(selected: &[PlannedFrame], frames: &[EncodedFrameMapping]) -> bool {
    frames.len() == selected.len()
        && frames.iter().zip(selected).all(|(actual, planned)| {
            let Some((n, d)) = actual.input_time_base.split_once('/') else {
                return false;
            };
            let (Ok(n), Ok(d), Some(pts)) = (n.parse::<f64>(), d.parse::<f64>(), actual.input_pts)
            else {
                return false;
            };
            actual.source_frame_index == planned.source_frame_index
                && n > 0.
                && d > 0.
                && planned
                    .timestamp_seconds
                    .is_none_or(|t| (pts as f64 * n / d - t).abs() <= 0.000_001)
        })
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn extract(
    executable: &Path,
    input: &Path,
    output: &Path,
    mirror: Option<(&Path, &Path)>,
    selected: &[PlannedFrame],
    dimensions: (u32, u32),
    log: Option<PathBuf>,
    manager: &ProcessManager,
    observer: Option<ProcessObserver>,
    initial: Option<(&VideoInfo, Option<PathBuf>)>,
    gpu: Option<Box<GpuTarget>>,
) -> Result<FrameExtractionResult> {
    let selected = validated_selected_frames(selected)?;
    let selected = selected.as_slice();
    if let Some((colmap, masks)) = mirror {
        ensure_clean_output(output, colmap, masks).await?;
        tokio::fs::create_dir_all(colmap).await?;
    }
    tokio::fs::create_dir_all(output).await?;
    if tokio::fs::read_dir(output)
        .await?
        .next_entry()
        .await?
        .is_some()
    {
        return Err(SplatError::InvalidPath(output.to_owned()));
    }
    let identity = crate::video::panorama::source_identity(input)?;
    let clip = std::sync::Arc::new(insv_source::recording(input)?);
    // Both bundled utilities live in the same directory on all supported platforms.
    let ffprobe = executable.with_file_name(if cfg!(windows) {
        "ffprobe.exe"
    } else {
        "ffprobe"
    });
    let (video, cache) = match initial {
        Some((video, dir)) => (video.clone(), dir),
        None => (
            Box::pin(crate::engines::ffprobe::probe_video(
                &ffprobe, input, None, manager,
            ))
            .await?,
            None,
        ),
    };
    let (width, side) = dimensions;
    if side > video.height
        || side < 16
        || width != 2 * side
        || selected
            .iter()
            .any(|f| f.source_frame_index >= video.total_frames)
    {
        return Err(InsvError::Mismatch.into());
    }
    let parent = output.parent().ok_or(InsvError::Invalid)?;
    let temp = tempfile::Builder::new()
        .prefix(".insv-")
        .tempdir_in(parent)?;
    let script = temp.path().join("select.ffscript");
    let expression = selection_expression(selected);
    let filter = format!("select='{expression}',setpts=N/TB,scale={side}:{side}:flags=lanczos+accurate_rnd:out_range=full,format=rgb24");
    tokio::fs::write(&script, filter).await?;
    let png = mirror.is_none();
    let (tx0, rx0) = mpsc::channel(1);
    let (tx1, rx1) = mpsc::channel(1);
    let pair = manager.child_process_manager();
    let decoder = Decoder {
        executable,
        clip: &clip,
        script: &script,
        side,
        count: selected.len(),
        manager: &pair,
    };
    let job = StitchJob {
        gpu,
        cache: cache.and_then(|path| cache::Cache::open(path, &identity, side, png).ok()),
        output: temp.path().to_path_buf(),
        side,
        frames: selected.to_vec(),
        video,
        png,
        observer,
    };
    let rig = clip.clone();
    let stop = pair.clone();
    let pipeline = tokio::task::spawn_blocking(move || {
        let result = job.run(&rig, rx0, rx1, &stop.child_token());
        if result.is_err() {
            stop.cancel();
        }
        result
    });
    let stats0 = temp.path().join("first.stats");
    let stats1 = temp.path().join("second.stats");
    let (a, b, stitched) = tokio::join!(
        Box::pin(decoder.run(clip.tracks[0], &stats0, tx0)),
        Box::pin(decoder.run(clip.tracks[1], &stats1, tx1)),
        pipeline,
    );
    if manager.child_token().is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    let stitched = stitched.map_err(|err| SplatError::Process(err.to_string()))?;
    // A failed decoder closes its pipe, which also ends the consumer. Preserve
    // real engine/IO failures instead of reporting that secondary short read.
    let (samples, files, stats) = match stitched {
        Ok(value) => value,
        Err(error @ SplatError::InvalidVideo(_)) => {
            return Err([a.err(), b.err()]
                .into_iter()
                .flatten()
                .find(|e| !matches!(e, SplatError::Cancelled | SplatError::InvalidVideo(_)))
                .unwrap_or(error));
        }
        Err(error) => return Err(error),
    };
    let records = a?;
    let other = b?;
    let failure = if records != other {
        Some("unequal lens statistics")
    } else if !timestamps_match(selected, &records) {
        Some("source timestamps")
    } else if !assess_frame_mapping(selected, &records, None, records.len(), 0, false, false).valid
    {
        Some("frame mapping")
    } else if crate::video::panorama::source_identity(input)? != identity {
        Some("recording identity")
    } else {
        None
    };
    if let Some(stage) = failure {
        failed(stage, records.len());
        #[cfg(test)]
        eprintln!(
            "first lens: {:?}; second lens: {:?}",
            records.first(),
            other.first()
        );
        return Err(InsvError::Mismatch.into());
    }
    let ext = if png { "png" } else { "jpg" };
    for (record, from) in records.iter().zip(files) {
        if manager.child_token().is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        let to = output.join(format!("frame_{:010}.{ext}", record.source_frame_index));
        tokio::fs::rename(from, to).await?;
    }
    persist_frame_manifest(
        &parent.join("frame-extraction-map.json"),
        selected,
        &records,
        None,
        records.len(),
        0,
        Some(0),
        &[],
        &[],
        true,
        None,
    )
    .await;
    append_frame_mapping_log(
        log.as_deref(),
        &format!(
            "INSV: matched {} frame pairs; gpu={} cpu={} cached={} fallback={} render_ms={}",
            records.len(),
            stats.gpu,
            stats.cpu,
            stats.cached,
            stats.fallback,
            stats.elapsed.as_millis()
        ),
    )
    .await;
    let evidence = serde_json::json!({ "version":1, "identity":identity, "samples": samples });
    if let Err(error) = tokio::fs::write(
        parent.join("insv-stereo.json"),
        serde_json::to_vec(&evidence)?,
    )
    .await
    {
        tracing::warn!(%error, "Could not persist optional stereo samples");
    }
    let mut result = if let Some((colmap, masks)) = mirror {
        mirror_images(output, colmap).await?;
        validate_extraction(output, colmap, masks, false).await?
    } else {
        FrameExtractionResult {
            frame_count: records.len() as u64,
            width,
            height: side,
            image_format: FrameImageFormat::Png,
            mask_count: 0,
            has_alpha: false,
            source_indices: None,
        }
    };
    result.source_indices = Some(records.into_iter().map(|r| r.source_frame_index).collect());
    Ok(result)
}
