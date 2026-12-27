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
use tokio_util::sync::CancellationToken;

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

/// Called in calibration order, before stereo, the render cache or blending.
/// Stage only: the paired frame statistics and source are checked at EOF.
pub(crate) type PairSink =
    Box<dyn Fn(u64, [&RgbImage; 2], &CancellationToken) -> Result<()> + Send + Sync>;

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
    pairs: Option<PairSink>,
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
            if let Some(write) = &self.pairs {
                rig_check(cancel)?;
                write(planned.source_frame_index, [&a, &b], cancel)?;
                rig_check(cancel)?;
            }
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

/// The editor needs one native pair (shared by display, mapping and later
/// inference), or a tiny page of pairs. Never run stereo or produce a movie.
pub(crate) async fn preview_pairs(
    executable: &Path,
    clip: &Clip,
    selected: &[PlannedFrame],
    side: u32,
    manager: &ProcessManager,
) -> Result<Vec<[RgbImage; 2]>> {
    if !(1..=7).contains(&selected.len())
        || !(16..=6144).contains(&side)
        || (selected.len() > 1 && side > 128)
        || selected
            .windows(2)
            .any(|p| p[0].source_frame_index >= p[1].source_frame_index)
    {
        return Err(InsvError::Invalid.into());
    }
    let dir = tempfile::Builder::new()
        .prefix("ooo-mask-lenses-")
        .tempdir()?;
    let script = dir.path().join("select.ffscript");
    let selection = preview_selection(selected)?;
    let filter = format!(
        "{selection},scale={side}:{side}:flags=lanczos+accurate_rnd:out_range=full,format=rgb24"
    );
    tokio::fs::write(&script, filter).await?;
    let decoder = Decoder {
        executable,
        clip,
        script: &script,
        side,
        count: selected.len(),
        manager,
    };
    let read = |index: usize| {
        let decoder = &decoder;
        let stats = dir.path().join(format!("{index}.stats"));
        async move {
            let (tx, mut rx) = mpsc::channel(1);
            let collect = async move {
                let mut frames = Vec::with_capacity(selected.len());
                while let Some(data) = rx.recv().await {
                    if frames.len() == selected.len() {
                        return Err(InsvError::Mismatch);
                    }
                    frames.push(RgbImage::from_raw(side, side, data).ok_or(InsvError::Mismatch)?);
                }
                Ok(frames)
            };
            let (records, images) = tokio::join!(
                Box::pin(decoder.run(clip.tracks[index], &stats, tx)),
                collect,
            );
            let records = records?;
            let images = images?;
            if images.len() != selected.len() || !timestamps_match(selected, &records) {
                return Err(InsvError::Mismatch.into());
            }
            Ok::<_, SplatError>((records, images))
        }
    };
    let (left, right) = tokio::join!(Box::pin(read(0)), Box::pin(read(1)));
    if manager.child_token().is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    let (first, left) = left?;
    let (second, right) = right?;
    if first != second {
        return Err(InsvError::Mismatch.into());
    }
    Ok(left.into_iter().zip(right).map(|(a, b)| [a, b]).collect())
}

fn rig_check(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    Ok(())
}

fn rig_selection(selected: &[PlannedFrame], video: &VideoInfo, side: u32) -> Result<String> {
    // Unlike a filename-based extraction, a streaming writer cannot reorder
    // its output after the fact. Refuse duplicate or out-of-order requests.
    if !(16..=6144).contains(&video.height)
        || video.width != 2 * video.height
        || !(16..=video.height).contains(&side)
        || !(1..=1_000_000).contains(&video.total_frames)
        || selected.is_empty()
        || selected.iter().any(|f| {
            f.source_frame_index >= video.total_frames
                || f.timestamp_seconds.is_some_and(|t| !t.is_finite())
        })
        || selected
            .windows(2)
            .any(|p| p[0].source_frame_index >= p[1].source_frame_index)
    {
        return Err(InsvError::Mismatch.into());
    }
    preview_selection(selected)
}

fn rig_records(
    selected: &[PlannedFrame],
    left: &[EncodedFrameMapping],
    right: &[EncodedFrameMapping],
) -> bool {
    left == right
        && timestamps_match(selected, left)
        && left.windows(2).all(|p| {
            p[0].input_time_base == p[1].input_time_base && p[0].input_pts < p[1].input_pts
        })
        && assess_frame_mapping(selected, left, None, left.len(), 0, false, false).valid
}

fn consume_pairs(
    indices: &[u64],
    side: u32,
    [mut left, mut right]: [mpsc::Receiver<Vec<u8>>; 2],
    cancel: &CancellationToken,
    mut writer: impl FnMut(u64, [&RgbImage; 2], &CancellationToken) -> Result<()>,
) -> Result<()> {
    for &index in indices {
        rig_check(cancel)?;
        let a = frame(&mut left, side)?;
        rig_check(cancel)?;
        let b = frame(&mut right, side)?;
        rig_check(cancel)?;
        writer(index, [&a, &b], cancel)?;
    }
    rig_check(cancel)
}

/// Refill missing raw pairs (e.g. on resume or bridge insertion). The caller
/// supplies the probed recording and stages output privately until this returns
/// Ok. Only the two bounded RGB pipes, filter and stats are held here.
pub(crate) async fn decode_rig_pairs<F>(
    executable: &Path,
    input: &Path,
    selected: &[PlannedFrame],
    video: &VideoInfo,
    side: u32,
    manager: &ProcessManager,
    writer: F,
) -> Result<()>
where
    F: FnMut(u64, [&RgbImage; 2], &CancellationToken) -> Result<()> + Send + 'static,
{
    decode_pairs::<true, _>(executable, input, selected, video, side, manager, writer).await
}

/// Preview can also stitch recordings without a calibrated stereo baseline.
/// Keep the exact frame and timestamp checks of the dual-lens reader.
pub(crate) async fn decode_preview_pairs<F>(
    executable: &Path,
    input: &Path,
    selected: &[PlannedFrame],
    video: &VideoInfo,
    side: u32,
    manager: &ProcessManager,
    writer: F,
) -> Result<()>
where
    F: FnMut(u64, [&RgbImage; 2], &CancellationToken) -> Result<()> + Send + 'static,
{
    decode_pairs::<false, _>(executable, input, selected, video, side, manager, writer).await
}

async fn decode_pairs<const REQUIRE_BASELINE: bool, F>(
    executable: &Path,
    input: &Path,
    selected: &[PlannedFrame],
    video: &VideoInfo,
    side: u32,
    manager: &ProcessManager,
    writer: F,
) -> Result<()>
where
    F: FnMut(u64, [&RgbImage; 2], &CancellationToken) -> Result<()> + Send + 'static,
{
    let parent = manager.child_token();
    rig_check(&parent)?;
    let selection = rig_selection(selected, video, side)?;
    if !crate::video::insv::is_insv(input) {
        return Err(InsvError::Unsupported.into());
    }
    let identity = crate::video::panorama::source_identity(input)?;
    let clip = insv_source::recording(input)?;
    if REQUIRE_BASELINE && clip.centers_m.is_none() {
        return Err(InsvError::Unsupported.into());
    }
    rig_check(&parent)?;
    let temp = tempfile::Builder::new().prefix("ooo-rig-").tempdir()?;
    let script = temp.path().join("select.ffscript");
    let filter = format!(
        "{selection},scale={side}:{side}:flags=lanczos+accurate_rnd:out_range=full,format=rgb24"
    );
    tokio::fs::write(&script, filter).await?;
    let pair = manager.child_process_manager();
    let decoder = Decoder {
        executable,
        clip: &clip,
        script: &script,
        side,
        count: selected.len(),
        manager: &pair,
    };
    let run = |lens: usize, sink| {
        let decoder = &decoder;
        let stats = temp.path().join(format!("{lens}.stats"));
        let track = clip.tracks[lens];
        async move {
            decoder
                .run(track, &stats, sink)
                .await
                .inspect_err(|_| decoder.manager.cancel())
        }
    };
    let (tx0, rx0) = mpsc::channel(1);
    let (tx1, rx1) = mpsc::channel(1);
    let indices = selected
        .iter()
        .map(|p| p.source_frame_index)
        .collect::<Vec<_>>();
    let stop = pair.clone();
    let token = pair.child_token();
    // If the enclosing future is dropped mid-write, signal the blocking
    // callback too. Do not cancel the whole job when just one pipe fails.
    let _guard = token.clone().drop_guard();
    let consumer = tokio::task::spawn_blocking(move || {
        consume_pairs(&indices, side, [rx0, rx1], &token, writer).inspect_err(|_| stop.cancel())
    });
    let (a, b, written) = tokio::join!(Box::pin(run(0, tx0)), Box::pin(run(1, tx1)), consumer);
    rig_check(&parent)?;
    let written = written.map_err(|e| SplatError::Process(e.to_string()))?;
    let (left, right) = match (a, b, written) {
        (Ok(a), Ok(b), Ok(())) => (a, b),
        (a, b, written) => {
            // A failed decoder can cause a secondary short read, and a
            // failed writer cancels both decoders. Keep the original cause.
            return Err([written.err(), a.err(), b.err()]
                .into_iter()
                .flatten()
                .min_by_key(|e| match e {
                    SplatError::Cancelled => 2,
                    SplatError::InvalidVideo(_) => 1,
                    _ => 0,
                })
                .unwrap_or(SplatError::Cancelled));
        }
    };
    if !rig_records(selected, &left, &right)
        || crate::video::panorama::source_identity(input)? != identity
    {
        return Err(InsvError::Mismatch.into());
    }
    rig_check(&parent)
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
    Box::pin(extract_with_pairs(
        executable, input, output, mirror, selected, dimensions, log, manager, observer, initial,
        gpu, None,
    ))
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn extract_with_pairs(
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
    pairs: Option<PairSink>,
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
        pairs,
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

#[cfg(test)]
mod rig_tests {
    use super::*;

    fn selected() -> [PlannedFrame; 2] {
        [1, 7].map(|source_frame_index| PlannedFrame {
            source_frame_index,
            timestamp_seconds: Some(source_frame_index as f64 / 25.),
        })
    }

    fn video() -> VideoInfo {
        VideoInfo {
            duration: 1.,
            width: 256,
            height: 128,
            fps: 25.,
            total_frames: 25,
            codec: "hevc".into(),
            rotation: 0,
            pixel_format: "yuv420p10le".into(),
            has_alpha: false,
        }
    }

    #[test]
    fn selected_pairs_are_ordered_bounded_and_stop_at_the_last_source_index() {
        let plan = selected();
        let filter = rig_selection(&plan, &video(), 128).unwrap();
        assert!(filter.starts_with("trim=end_frame=8,select="));
        assert!(rig_selection(&plan, &video(), 129).is_err());
        assert!(rig_selection(&[], &video(), 64).is_err());
        let [a, b] = plan;
        for plan in [[b, a.clone()], [a.clone(), a]] {
            assert!(rig_selection(&plan, &video(), 64).is_err());
        }
        let mut plan = selected();
        plan[1].source_frame_index = video().total_frames;
        assert!(rig_selection(&plan, &video(), 64).is_err());
    }

    #[test]
    fn both_stats_must_match_the_timeline_even_when_the_same_frame_is_missing_twice() {
        let plan = selected();
        let records = std::array::from_fn::<_, 2, _>(|i| EncodedFrameMapping {
            output_sequence: i as u64,
            source_frame_index: plan[i].source_frame_index,
            input_pts: Some(40 * plan[i].source_frame_index as i64),
            input_time_base: "1/1000".into(),
        });
        assert!(rig_records(&plan, &records, &records));
        assert!(!rig_records(&plan, &records[..1], &records[..1]));
        let mut moved = records.clone();
        moved[1].input_pts = Some(281);
        assert!(!rig_records(&plan, &records, &moved));
        assert!(!rig_records(&plan, &moved, &moved));
        let untimed = plan.map(|mut p| {
            p.timestamp_seconds = None;
            p
        });
        moved[1].input_pts = Some(40);
        assert!(!rig_records(&untimed, &moved, &moved));
        moved[1].input_pts = None;
        assert!(!rig_records(&untimed, &moved, &moved));
        moved = records;
        moved[1].output_sequence = 0;
        assert!(!rig_records(&untimed, &moved, &moved));
    }

    fn stream(v: &[u8]) -> mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = mpsc::channel(2);
        for &value in v {
            tx.try_send(vec![value; 16 * 16 * 3]).unwrap();
        }
        rx
    }

    #[test]
    fn writer_gets_original_indices_and_ordered_unmixed_pairs_only() {
        let stop = CancellationToken::new();
        let mut frames = Vec::new();
        let mut write = |index, [a, b]: [&RgbImage; 2], _: &CancellationToken| {
            frames.push((index, a.as_raw()[0], b.as_raw()[0]));
            Ok(())
        };
        consume_pairs(
            &[1, 7],
            16,
            [stream(&[11, 12]), stream(&[21, 22])],
            &stop,
            &mut write,
        )
        .unwrap();
        assert!(consume_pairs(&[8], 16, [stream(&[13]), stream(&[])], &stop, &mut write).is_err());
        assert_eq!(frames, [(1, 11, 21), (7, 12, 22)]);
    }

    #[test]
    fn consumer_preserves_writer_failure_and_stops_on_cancellation() {
        for cancel in [false, true] {
            let stop = CancellationToken::new();
            let result = consume_pairs(
                &[1, 7],
                16,
                [stream(&[1, 2]), stream(&[3, 4])],
                &stop,
                |i, _, token| {
                    assert_eq!(i, 1);
                    if cancel {
                        token.cancel();
                        Ok(())
                    } else {
                        Err(std::io::Error::other("sink").into())
                    }
                },
            );
            if cancel {
                assert!(matches!(result, Err(SplatError::Cancelled)));
            } else {
                assert!(matches!(result,Err(SplatError::Io(e)) if e.to_string() == "sink"));
            }
        }
    }
}
