//! Decoder concurrency is local to a single FFprobe frame scan.
use super::{
    normalize_frame_times, parse_frame_time, process_error, FrameTime, FrameTiming, VideoInfo,
    FRAME_LIMIT, INVALID_TIMES,
};
use crate::{
    error::{Result, SplatError},
    process::{ProcessManager, ProcessOutput, ProcessSpec, ProcessStream, ProcessUpdate},
};
use std::{
    ffi::OsString,
    future::Future,
    path::Path,
    sync::{Arc, Mutex},
};

pub(super) fn threads(video: &VideoInfo) -> Option<u8> {
    let cpus = std::thread::available_parallelism().ok()?.get();
    #[cfg(windows)]
    let cpus = {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessAffinityMask};
        // A Windows job can restrict the process to fewer CPUs than Rust reports.
        let (mut process, mut system) = (0, 0);
        // SAFETY: The current-process pseudo-handle is valid and both masks are writable.
        if unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut process, &mut system) } == 0 {
            return None;
        }
        affinity_limit(cpus, process, system)?
    };
    let mut system = sysinfo::System::new();
    system.refresh_memory_specifics(sysinfo::MemoryRefreshKind::nothing().with_ram());
    budget(
        cpus,
        system.available_memory(),
        video.width,
        video.height,
        &video.pixel_format,
    )
}

#[cfg(any(windows, test))]
fn affinity_limit(cpus: usize, process: usize, system: usize) -> Option<usize> {
    if process == 0 || process & !system != 0 {
        return None;
    }
    Some(cpus.min(process.count_ones() as usize))
}

fn budget(cpus: usize, available: u64, width: u32, height: u32, format: &str) -> Option<u8> {
    let cpu_limit = (cpus.checked_mul(3)? / 4).min(8) as u64;
    let bytes = u64::from(width)
        .checked_mul(u64::from(height))?
        .checked_mul(bytes_per_pixel(format)?)?;
    let allowance = (available / 4).min(available.saturating_sub(1 << 30));
    // Reserve sixteen reference frames and two full source frames per thread.
    let memory_limit = allowance.checked_div(bytes)?.saturating_sub(16) / 2;
    let threads = cpu_limit.min(memory_limit);
    (threads >= 2).then_some(threads as u8)
}

/// Conservative four-channel storage. Digits in e.g. nv12 and yuv420p
/// describe layout, so only infer depth for known pixel format families.
fn bytes_per_pixel(format: &str) -> Option<u64> {
    match format {
        "yuv420p" | "yuv422p" | "yuv444p" | "yuv440p" | "yuv411p" | "yuv410p" | "yuvj420p"
        | "yuvj422p" | "yuvj444p" | "yuvj440p" | "yuvj411p" | "yuva420p" | "yuva422p"
        | "yuva444p" | "nv12" | "nv21" | "nv16" | "nv24" | "nv42" | "yuyv422" | "uyvy422"
        | "rgb24" | "bgr24" | "rgba" | "bgra" | "argb" | "abgr" | "gbrp" | "gbrap" | "gray"
        | "ya8" | "pal8" => return Some(4),
        _ => {}
    }
    let base = format
        .strip_suffix("le")
        .or_else(|| format.strip_suffix("be"))?;
    if matches!(
        base,
        "p010"
            | "p012"
            | "p016"
            | "p210"
            | "p212"
            | "p216"
            | "p410"
            | "p412"
            | "p416"
            | "rgba64"
            | "bgra64"
            | "rgb48"
            | "bgr48"
            | "ya16"
            | "ayuv64"
    ) {
        return Some(8);
    }
    [
        "yuv420p", "yuv422p", "yuv444p", "yuv440p", "yuva420p", "yuva422p", "yuva444p", "gbrp",
        "gbrap", "gray",
    ]
    .iter()
    .any(|prefix| {
        matches!(
            base.strip_prefix(prefix),
            Some("9" | "10" | "12" | "14" | "16")
        )
    })
    .then_some(8)
}

fn arguments(input: &Path, threads: Option<u8>) -> Vec<OsString> {
    let mut args = vec![
        "-v".into(),
        "error".into(),
        "-select_streams".into(),
        "v:0".into(),
        "-show_frames".into(),
        "-show_entries".into(),
        "frame=best_effort_timestamp,best_effort_timestamp_time".into(),
        "-of".into(),
        "compact=p=1:nk=0".into(),
    ];
    if let Some(n) = threads {
        args.extend([OsString::from("-threads:v"), n.to_string().into()]);
    }
    args.push(input.into());
    args
}

fn thread_or_memory_error(line: &str) -> bool {
    // Match the diagnostic, never a substring of an input filename. The
    // decoder may add an av_log context such as "[h264 @ 000001...] ".
    let message = line
        .strip_prefix('[')
        .and_then(|line| line.split_once("] "))
        .map_or(line, |(_, message)| message)
        .trim()
        .to_ascii_lowercase();
    let message = message.trim_end_matches(['!', '.']);
    if matches!(message, "cannot allocate memory" | "out of memory")
        || message.ends_with(": cannot allocate memory")
    {
        return true;
    }
    let cause = message
        .strip_suffix(": resource temporarily unavailable")
        .unwrap_or(message);
    matches!(
        cause,
        "failed to create threads"
            | "pthread_create failed"
            | "pthread_create() failed"
            | "pthread_create() faild"
            | "thread initialization failed"
            | "failed to initialize threads"
            | "failed to allocate thread_data"
    ) || cause
        .strip_prefix("failed to allocate thread_data->")
        .is_some_and(|field| {
            !field.is_empty()
                && field
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_[]->".contains(&c))
        })
}

#[derive(Default)]
struct Capture {
    frames: Vec<FrameTime>,
    resource_error: bool,
}

impl Capture {
    fn observe(&mut self, stream: ProcessStream, line: &str, child: &ProcessManager) {
        match stream {
            // Observe every diagnostic before the bounded process tail is truncated.
            ProcessStream::Stderr => {
                self.resource_error = self.resource_error || thread_or_memory_error(line)
            }
            ProcessStream::Stdout => {
                // Count the section marker even when the decoder omitted both timestamps.
                if self.frames.len() >= FRAME_LIMIT
                    || (line != "frame" && !line.starts_with("frame|"))
                {
                    return;
                }
                self.frames
                    .push(parse_frame_time(line, self.frames.len() as u64));
                if self.frames.len() == FRAME_LIMIT {
                    child.cancel();
                }
            }
        }
    }
}

pub(super) async fn read(
    ffprobe: &Path,
    input: &Path,
    manager: &ProcessManager,
    timing: FrameTiming,
    threads: Option<u8>,
) -> Result<(Vec<FrameTime>, bool)> {
    read_track(ffprobe, input, manager, timing, threads, 0).await
}

pub(super) async fn read_track(
    ffprobe: &Path,
    input: &Path,
    manager: &ProcessManager,
    timing: FrameTiming,
    threads: Option<u8>,
    index: usize,
) -> Result<(Vec<FrameTime>, bool)> {
    read_with(
        ffprobe,
        input,
        manager,
        timing,
        threads,
        |child, mut spec| async move {
            let selector = spec
                .args
                .iter_mut()
                .find(|arg| *arg == "v:0")
                .expect("frame probe always selects a video stream");
            *selector = format!("v:{index}").into();
            child.run(spec).await
        },
    )
    .await
}

async fn read_with<F: Future<Output = Result<ProcessOutput>>>(
    ffprobe: &Path,
    input: &Path,
    manager: &ProcessManager,
    timing: FrameTiming,
    planned: Option<u8>,
    mut run: impl FnMut(ProcessManager, ProcessSpec) -> F,
) -> Result<(Vec<FrameTime>, bool)> {
    let parent = manager.child_token();
    let mut threads = planned;
    loop {
        if parent.is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        let child = manager
            .child_process_manager()
            .with_output_capture_limit(4096);
        let stop = child.clone();
        let capture = Arc::new(Mutex::new(Capture::default()));
        let target = capture.clone();
        let spec = ProcessSpec {
            executable: ffprobe.into(),
            args: arguments(input, threads),
            working_directory: None,
            log_path: None,
            observer: Some(Arc::new(move |update| {
                if let ProcessUpdate::Line { stream, line } = update {
                    target.lock().unwrap().observe(stream, &line, &stop);
                }
            })),
        };
        let result = run(child, spec).await;
        if parent.is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        let Capture {
            mut frames,
            resource_error,
        } = std::mem::take(&mut *capture.lock().unwrap());
        if frames.len() >= FRAME_LIMIT {
            tracing::warn!(limit = FRAME_LIMIT, "Video frame probe limit reached");
            return Err(process_error(INVALID_TIMES));
        }
        let result = result?;
        // FFprobe can report decoder initialization failure but exit zero
        // with a partial stream. Drop this entire attempt before starting over.
        if resource_error && threads.take().is_some() {
            tracing::warn!(exit_code = ?result.exit_code, "Retrying video frame probe with default threading");
            continue;
        }
        if resource_error || !result.success {
            tracing::warn!(exit_code = ?result.exit_code, "Video frame probe failed");
            return Err(process_error(result.failure_detail()));
        }
        normalize_frame_times(&mut frames, timing)?;
        return Ok((frames, planned != threads));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::ProcessTermination;
    use std::future::ready;

    const GIB: u64 = 1 << 30;
    const FRAME: &str = "frame|best_effort_timestamp=90|best_effort_timestamp_time=3.000000";

    #[test]
    fn process_affinity_only_tightens_parallelism_and_rejects_invalid_masks() {
        let single = affinity_limit(16, 1, 0xffff).unwrap();
        assert_eq!(budget(single, 8 * GIB, 1920, 1080, "yuv420p"), None);
        assert_eq!(affinity_limit(16, 0b10101, 0xff), Some(3));
        assert_eq!(affinity_limit(2, 0xff, 0xff), Some(2));
        assert_eq!(affinity_limit(16, 0, 0xff), None);
        assert_eq!(affinity_limit(16, 1, 0), None);
        assert_eq!(affinity_limit(16, 0b101, 0b011), None);
    }

    #[test]
    fn cpu_and_memory_bound_the_original_pixel_format() {
        for (cpus, expected) in [
            (0, None),
            (1, None),
            (2, None),
            (3, Some(2)),
            (4, Some(3)),
            (10, Some(7)),
            (11, Some(8)),
            (64, Some(8)),
            (usize::MAX, None),
        ] {
            assert_eq!(budget(cpus, 8 * GIB, 1920, 1080, "yuv420p"), expected);
        }
        let minimum = GIB + 20 * 1024 * 1024 * 4;
        for available in [0, GIB, minimum - 1] {
            assert_eq!(budget(16, available, 1024, 1024, "nv12"), None);
        }
        assert_eq!(budget(16, minimum, 1024, 1024, "nv12"), Some(2));
        for format in ["yuv420p", "yuvj422p", "yuva444p", "gray", "bgra"] {
            assert_eq!(budget(16, 3 * GIB, 4096, 2048, format), Some(4));
        }
        for format in [
            "yuv420p9le",
            "yuv422p10le",
            "yuva444p12be",
            "p010le",
            "gray16le",
            "rgba64le",
        ] {
            assert_eq!(budget(16, 3 * GIB, 4096, 2048, format), None);
            assert_eq!(budget(16, 8 * GIB, 4096, 2048, format), Some(8));
        }
        for format in ["", "unknown", "unknown10le", "gbrpf32le", "yuv420p32le"] {
            assert_eq!(budget(16, 8 * GIB, 1920, 1080, format), None);
        }
        assert_eq!(budget(16, u64::MAX, 0, 1080, "rgb24"), None);
        assert_eq!(budget(16, u64::MAX, u32::MAX, u32::MAX, "rgb24"), None);
    }

    #[test]
    fn thread_flag_only_precedes_the_input_when_budget_allows_it() {
        let input = Path::new("测试 片源.mov");
        let old = [
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_frames",
            "-show_entries",
            "frame=best_effort_timestamp,best_effort_timestamp_time",
            "-of",
            "compact=p=1:nk=0",
            "测试 片源.mov",
        ];
        assert_eq!(arguments(input, None), old);
        for n in 2..=8 {
            let mut expected = old.map(OsString::from).to_vec();
            expected.splice(9..9, [OsString::from("-threads:v"), n.to_string().into()]);
            assert_eq!(arguments(input, Some(n)), expected);
        }
    }

    #[test]
    fn retry_requires_a_specific_decoder_diagnostic() {
        for line in [
            "[h264 @ 000002] Failed to create threads",
            "pthread_create failed!",
            "pthread_create failed: Resource temporarily unavailable",
            "Failed to allocate thread_data->td->mv_costs_alloc",
            "Failed to allocate thread_data->tmp_obmc_bufs[i]",
            "thread initialization failed.",
            "Cannot allocate memory",
            "Error opening input: Cannot allocate memory",
        ] {
            assert!(thread_or_memory_error(line), "{line}");
        }
        for line in [
            "Could not open codec for input stream 0",
            "Resource temporarily unavailable",
            "Invalid data found when processing input",
            "Error while decoding stream #0:0",
            "Failed to create threads: No such file or directory",
            r"E:\Cannot allocate memory\Failed to create threads.mp4: Permission denied",
            "Failed to allocate thread_data.mov: Invalid data",
            "frame|tag:title=pthread_create failed!",
        ] {
            assert!(!thread_or_memory_error(line), "{line}");
        }
    }

    fn emit(spec: &ProcessSpec, stream: ProcessStream, line: &str) {
        spec.observer.as_ref().unwrap()(ProcessUpdate::Line {
            stream,
            line: line.into(),
        });
    }

    fn output(success: bool, message: &str) -> Result<ProcessOutput> {
        Ok(ProcessOutput {
            success,
            exit_code: Some(i32::from(!success)),
            termination: ProcessTermination::default(),
            stdout: String::new(),
            stderr: message.into(),
        })
    }

    #[tokio::test]
    async fn default_retry_discards_partial_output_even_on_zero_exit_and_truncated_stderr() {
        for success in [true, false] {
            let input = Path::new("input.mov");
            let mut commands = Vec::new();
            let (frames, retried) = read_with(
                Path::new("ffprobe"),
                input,
                &ProcessManager::new(),
                FrameTiming::Synchronized,
                Some(8),
                |_, spec| {
                    commands.push(spec.args.clone());
                    if commands.len() == 1 {
                        emit(&spec, ProcessStream::Stdout, "frame");
                        emit(&spec, ProcessStream::Stderr, "Failed to create threads");
                        ready(output(success, &"x".repeat(4096)))
                    } else {
                        emit(&spec, ProcessStream::Stdout, FRAME);
                        emit(&spec, ProcessStream::Stdout, FRAME);
                        ready(output(true, ""))
                    }
                },
            )
            .await
            .unwrap();
            assert!(retried);
            assert_eq!(
                commands,
                [arguments(input, Some(8)), arguments(input, None)]
            );
            assert_eq!(frames.len(), 2);
            for (i, f) in frames.iter().enumerate() {
                assert_eq!(
                    (f.source_frame_index, f.pts, f.timestamp_seconds),
                    (i as u64, Some(90), Some(3.))
                );
            }
        }
    }

    #[tokio::test]
    async fn no_retry_for_decoder_errors_invalid_times_or_default_command() {
        for (threads, success, message, attempts) in [
            (Some(4), false, "Could not open codec for input stream 0", 1),
            (Some(4), false, "Error while decoding stream #0:0", 1),
            (Some(4), true, "", 1),
            (None, true, "Cannot allocate memory", 1),
            (Some(4), true, "pthread_create failed!", 2),
        ] {
            let mut calls = 0;
            let result = read_with(
                Path::new("probe"),
                Path::new("video"),
                &ProcessManager::new(),
                FrameTiming::Synchronized,
                threads,
                |_, spec| {
                    calls += 1;
                    assert!(calls <= attempts);
                    emit(&spec, ProcessStream::Stderr, message);
                    emit(
                        &spec,
                        ProcessStream::Stdout,
                        if message.is_empty() { "frame" } else { FRAME },
                    );
                    ready(output(success, message))
                },
            )
            .await;
            assert!(result.is_err());
            assert_eq!(calls, attempts);
        }
    }

    #[tokio::test]
    async fn parent_cancellation_and_child_frame_limit_override_resource_errors() {
        for cancel_parent in [true, false] {
            let manager = ProcessManager::new();
            let mut calls = 0;
            let result = read_with(
                Path::new("probe"),
                Path::new("video"),
                &manager,
                FrameTiming::ByIndex,
                Some(4),
                |child, spec| {
                    calls += 1;
                    assert_eq!(calls, 1);
                    emit(&spec, ProcessStream::Stderr, "Cannot allocate memory");
                    if cancel_parent {
                        manager.cancel();
                    } else {
                        for _ in 0..FRAME_LIMIT {
                            emit(&spec, ProcessStream::Stdout, "frame");
                        }
                    }
                    assert!(child.child_token().is_cancelled());
                    ready(Err(SplatError::Cancelled))
                },
            )
            .await;
            assert_eq!(calls, 1);
            assert_eq!(manager.child_token().is_cancelled(), cancel_parent);
            if cancel_parent {
                assert!(matches!(result, Err(SplatError::Cancelled)));
            } else {
                assert!(
                    matches!(result, Err(SplatError::Process(reason)) if reason == INVALID_TIMES)
                );
            }
        }
    }
}
