//! Single and batch previews share the exact same native RGBA decode.
use super::{
    preview_selection, read_frame_stats, EncodedFrameMapping, PlannedFrame, ProcessManager,
    ProcessSpec, Result, SplatError, FRAME_STATS_FORMAT,
};
use image::{DynamicImage, RgbaImage};
use std::{future::Future, path::Path};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

fn invalid() -> SplatError {
    SplatError::Process(crate::pipeline::material_masks::TIMELINE_ERROR.into())
}

fn check(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    Ok(())
}

fn frame_bytes((width, height): (u32, u32)) -> Result<usize> {
    (u64::from(width) * u64::from(height))
        .checked_mul(4)
        .filter(|&size| (1..=crate::video::panorama::MAX_DECODE_BYTES).contains(&size))
        .and_then(|size| usize::try_from(size).ok())
        .ok_or_else(invalid)
}

async fn preview_spec(
    executable: &Path,
    input: &Path,
    selected: &[PlannedFrame],
    stats: &Path,
) -> Result<ProcessSpec> {
    // selection_expression sorts and deduplicates. A streaming writer cannot
    // retrospectively repair an out-of-order or repeated request.
    if selected
        .windows(2)
        .any(|p| p[0].source_frame_index >= p[1].source_frame_index)
        || selected
            .iter()
            .any(|p| p.timestamp_seconds.is_some_and(|t| !t.is_finite()))
    {
        return Err(invalid());
    }
    let filter = format!("{},format=rgba", preview_selection(selected)?);
    let (option, graph) = if selected.len() == 1 {
        ("-vf", filter.into())
    } else {
        // Keep arbitrarily long selections off the Windows command line.
        let script = stats.with_extension("ffscript");
        tokio::fs::write(&script, filter).await?;
        ("-/filter:v", script.into_os_string())
    };
    Ok(ProcessSpec {
        executable: executable.into(),
        args: vec![
            "-hide_banner".into(),
            "-v".into(),
            "error".into(),
            "-nostdin".into(),
            "-nostats".into(),
            "-copyts".into(),
            "-threads".into(),
            "2".into(),
            "-i".into(),
            input.into(),
            "-map".into(),
            "0:v:0".into(),
            option.into(),
            graph,
            "-fps_mode".into(),
            "passthrough".into(),
            "-frames:v".into(),
            selected.len().to_string().into(),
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
    })
}

fn mapping_matches(selected: &[PlannedFrame], records: &[EncodedFrameMapping]) -> bool {
    selected.len() == records.len()
        && selected
            .iter()
            .zip(records)
            .enumerate()
            .all(|(n, (plan, actual))| {
                actual.output_sequence == n as u64
                    && actual.source_frame_index == plan.source_frame_index
            })
}

// A single preview returns its image. Batch callbacks return (), so no
// previous image is retained. Short reads defer to the decoder's own error.
fn consume<T>(
    indices: &[u64],
    (width, height): (u32, u32),
    rx: &mut mpsc::Receiver<Vec<u8>>,
    cancel: &CancellationToken,
    mut writer: impl FnMut(u64, DynamicImage, &CancellationToken) -> Result<T>,
) -> Result<Option<T>> {
    let mut result = None;
    for &index in indices {
        check(cancel)?;
        let Some(bytes) = rx.blocking_recv() else {
            return Ok(None);
        };
        check(cancel)?;
        let image = RgbaImage::from_raw(width, height, bytes).ok_or_else(invalid)?;
        result = Some(writer(index, DynamicImage::ImageRgba8(image), cancel)?);
    }
    check(cancel)?;
    if rx.blocking_recv().is_some() {
        return Err(invalid());
    }
    Ok(result)
}

// A writer failure must interrupt a decoder blocked on its next sparse match.
// Conversely, signal an in-flight inference when the decoder fails. Await
// both sides so a secondary cancellation or broken pipe cannot hide the cause.
async fn finish<T>(
    decoder: &ProcessManager,
    decode: impl Future<Output = Result<()>>,
    write: impl Future<Output = Result<Option<T>>>,
) -> Result<T> {
    tokio::pin!(decode, write);
    let result = tokio::select! {
        biased;
        written = &mut write => match written {
            Ok(value) => {
                decode.await?;
                value
            }
            Err(error) => {
                decoder.cancel();
                let _ = decode.await;
                return Err(error);
            }
        },
        decoded = &mut decode => match decoded {
            Ok(()) => write.await?,
            Err(error) => {
                decoder.cancel();
                let _ = write.await;
                return Err(error);
            }
        },
    };
    result.ok_or_else(invalid)
}

pub(super) async fn decode<T: Send + 'static>(
    executable: &Path,
    input: &Path,
    selected: &[PlannedFrame],
    dimensions: (u32, u32),
    manager: &ProcessManager,
    writer: impl FnMut(u64, DynamicImage, &CancellationToken) -> Result<T> + Send + 'static,
) -> Result<T> {
    let parent = manager.child_token();
    check(&parent)?;
    let bytes = frame_bytes(dimensions)?;
    let dir = tempfile::Builder::new()
        .prefix("ooo-mask-video-")
        .tempdir()?;
    let stats = dir.path().join("frame.stats");
    let spec = preview_spec(executable, input, selected, &stats).await?;
    let indices = selected
        .iter()
        .map(|f| f.source_frame_index)
        .collect::<Vec<_>>();
    check(&parent)?;

    let decoder = manager
        .child_process_manager()
        .with_output_capture_limit(64 * 1024);
    let token = decoder.child_token();
    // Dropping this future must also signal a writer already inside inference.
    let _guard = token.clone().drop_guard();
    let (tx, mut rx) = mpsc::channel(1);
    let task = tokio::task::spawn_blocking(move || {
        let written = consume(&indices, dimensions, &mut rx, &token, writer);
        // Keep the receiver open until the writer's result is observed. This
        // prevents a secondary broken pipe racing ahead of the original error.
        (written, rx)
    });
    let run = async {
        let output = Box::pin(decoder.run_frames(spec, bytes, tx)).await?;
        if !output.success {
            return Err(SplatError::Process(output.failure_detail()));
        }
        Ok(())
    };
    let write = async {
        let (written, _rx) = task.await.map_err(|e| SplatError::Process(e.to_string()))?;
        written
    };
    let result = finish(&decoder, run, write).await;
    check(&parent)?;
    let result = result?;
    let records = read_frame_stats(&stats, selected.len()).await?;
    check(&parent)?;
    if !mapping_matches(selected, &records) {
        return Err(invalid());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsStr, time::Duration};

    fn planned(source_frame_index: u64) -> PlannedFrame {
        PlannedFrame {
            source_frame_index,
            timestamp_seconds: None,
        }
    }

    fn value<'a>(spec: &'a ProcessSpec, option: &str) -> &'a OsStr {
        spec.args.windows(2).find(|p| p[0] == option).unwrap()[1].as_os_str()
    }

    #[tokio::test]
    async fn long_selection_stays_off_the_command_line_and_matches_one_frame_preview() {
        let dir = tempfile::tempdir().unwrap();
        let stats = dir.path().join("frame.stats");
        let executable = Path::new("ffmpeg");
        let input = Path::new("video/rotated source.mov");
        let plan = (0..4096).map(|n| planned(n * 3)).collect::<Vec<_>>();
        let one = preview_spec(executable, input, &plan[..1], &stats)
            .await
            .unwrap();
        let batch = preview_spec(executable, input, &plan, &stats)
            .await
            .unwrap();
        assert_eq!(
            value(&one, "-vf"),
            "trim=end_frame=1,select='eq(n\\,0)',setpts=N/TB,format=rgba"
        );
        assert_eq!(value(&one, "-frames:v"), "1");
        assert_eq!(value(&batch, "-frames:v"), "4096");
        let graph = std::fs::read_to_string(value(&batch, "-/filter:v")).unwrap();
        assert!(graph.len() > 32_767);
        assert_eq!(
            graph,
            format!("{},format=rgba", preview_selection(&plan).unwrap())
        );
        assert!(!batch
            .args
            .iter()
            .any(|a| a == "-vf" || a.to_string_lossy().contains("select=")));
        for spec in [&one, &batch] {
            assert_eq!(
                spec.args.iter().filter(|a| a.as_os_str() == "-i").count(),
                1
            );
            assert_eq!(value(spec, "-i"), input.as_os_str());
            assert_eq!(value(spec, "-map"), "0:v:0");
            assert_eq!(value(spec, "-fps_mode"), "passthrough");
            assert_eq!(value(spec, "-stats_enc_pre"), stats.as_os_str());
            assert_eq!(value(spec, "-stats_enc_pre_fmt"), FRAME_STATS_FORMAT);
            assert_eq!(value(spec, "-f"), "rawvideo");
            assert_eq!(spec.args.last().unwrap(), "pipe:1");
            assert!(!spec.args.iter().any(|a| a == "-noautorotate"));
        }
    }

    #[tokio::test]
    async fn invalid_requests_fail_before_starting_a_decoder() {
        let missing = Path::new("missing-ffmpeg");
        let manager = ProcessManager::new();
        let mut untimed = planned(7);
        untimed.timestamp_seconds = Some(f64::NAN);
        for plan in [
            vec![],
            vec![planned(8), planned(2)],
            vec![planned(8), planned(8)],
            vec![planned(u64::MAX)],
            vec![untimed],
        ] {
            let result = super::super::mask_preview_frames(
                missing,
                Path::new("input.mp4"),
                &plan,
                (2, 1),
                &manager,
                |_, _, _| unreachable!(),
            )
            .await;
            assert!(
                matches!(result, Err(SplatError::Process(message)) if message == crate::pipeline::material_masks::TIMELINE_ERROR)
            );
        }
        assert_eq!(frame_bytes((2, 1)).unwrap(), 8);
        for size in [(0, 1), (1, 0), (16_384, 16_384), (u32::MAX, u32::MAX)] {
            assert!(frame_bytes(size).is_err());
        }
        manager.cancel();
        let result =
            super::super::mask_preview_frame(missing, Path::new("input.mov"), 0, (1, 2), &manager)
                .await;
        assert!(matches!(result, Err(SplatError::Cancelled)));
    }

    fn stream(values: &[u8]) -> mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = mpsc::channel(values.len().max(1));
        for &v in values {
            tx.try_send(vec![v, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        }
        rx
    }

    #[test]
    fn writer_gets_ordered_source_indices_and_native_rgba_including_alpha() {
        let token = CancellationToken::new();
        let mut seen = Vec::new();
        let written = consume(
            &[0, 37],
            (1, 2),
            &mut stream(&[11, 22]),
            &token,
            |n, image, _| {
                let rgba = image.as_rgba8().unwrap();
                assert_eq!(rgba.dimensions(), (1, 2));
                assert_eq!(&rgba.as_raw()[1..], &[2, 3, 4, 5, 6, 7, 8]);
                seen.push((n, rgba.as_raw()[0]));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(written, Some(()));
        assert_eq!(seen, [(0, 11), (37, 22)]);
        let read = |indices: &[u64], dimensions, values: &[u8]| {
            consume(
                indices,
                dimensions,
                &mut stream(values),
                &token,
                |_, image, _| Ok(image),
            )
        };
        let single = read(&[37], (1, 2), &[22]).unwrap().unwrap();
        assert_eq!(single.as_bytes(), &[22, 2, 3, 4, 5, 6, 7, 8]);
        assert!(read(&[0, 37], (1, 2), &[11]).unwrap().is_none());
        assert!(read(&[0], (1, 2), &[11, 22]).is_err());
        assert!(read(&[0], (2, 2), &[11]).is_err());
    }

    #[test]
    fn cancelling_during_a_write_skips_the_next_buffered_frame() {
        let result = consume(
            &[4, 9],
            (1, 2),
            &mut stream(&[11, 22]),
            &CancellationToken::new(),
            |n, _, token| {
                assert_eq!(n, 4);
                token.cancel();
                Ok(())
            },
        );
        assert!(matches!(result, Err(SplatError::Cancelled)));
    }

    #[test]
    fn stats_must_match_every_source_and_output_position() {
        let plan = [0, 37].map(planned);
        let mut records = [0, 1].map(|n| EncodedFrameMapping {
            output_sequence: n as u64,
            source_frame_index: plan[n].source_frame_index,
            input_pts: None,
            input_time_base: "1/1000".into(),
        });
        assert!(mapping_matches(&plan, &records));
        assert!(!mapping_matches(&plan, &records[..1]));
        assert!(!mapping_matches(&plan[..1], &records));
        records[1].source_frame_index = 36;
        assert!(!mapping_matches(&plan, &records));
        records[1].source_frame_index = 37;
        records[1].output_sequence = 0;
        assert!(!mapping_matches(&plan, &records));
    }

    #[tokio::test]
    async fn writer_failure_reaps_only_this_decoder_and_survives_broken_pipe() {
        let manager = ProcessManager::new();
        let sibling = manager.child_token();
        for cancelled in [false, true] {
            let decoder = manager.child_process_manager();
            let token = decoder.child_token();
            let mut reaped = false;
            let run = async {
                token.cancelled().await;
                reaped = true;
                Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe).into())
            };
            let stop = decoder.child_token();
            let write = tokio::task::spawn_blocking(move || {
                consume(
                    &[4, 9],
                    (1, 2),
                    &mut stream(&[11, 22]),
                    &stop,
                    |n, _, _| -> Result<()> {
                        assert_eq!(n, 4);
                        if cancelled {
                            Err(SplatError::Cancelled)
                        } else {
                            Err(std::io::Error::other("writer").into())
                        }
                    },
                )
            });
            let joined = finish(&decoder, run, async { write.await.unwrap() });
            let result = tokio::time::timeout(Duration::from_secs(2), joined)
                .await
                .unwrap();
            if cancelled {
                assert!(matches!(result, Err(SplatError::Cancelled)));
            } else {
                assert!(
                    matches!(result, Err(SplatError::Io(error)) if error.to_string() == "writer")
                );
            }
            assert!(reaped);
            assert!(!sibling.is_cancelled());
        }
    }

    #[tokio::test]
    async fn decoder_failure_wins_over_short_reads_and_cancels_inference() {
        for waiting in [false, true] {
            let decoder = ProcessManager::new();
            let token = decoder.child_token();
            let run = async { Err(SplatError::EngineMissing("ffmpeg".into())) };
            let write = async {
                if waiting {
                    token.cancelled().await;
                    return Err(SplatError::Cancelled);
                }
                Ok(None::<()>)
            };
            let result = tokio::time::timeout(Duration::from_secs(2), finish(&decoder, run, write))
                .await
                .unwrap();
            assert!(matches!(result, Err(SplatError::EngineMissing(_))));
        }
    }
}
