//! Explicit opt-in, local-only host test. The fixture is not distributed.
#[cfg(all(windows, not(feature = "e2e")))]
mod full_generation;
#[cfg(all(windows, not(feature = "e2e")))]
mod rig_samples;

use super::{
    insv, insv_source,
    panorama::{read_actual_frame_times, FrameTiming},
    PlannedFrame,
};
use crate::{
    engines::{
        ffmpeg::{extract_selected_frames_with_completeness, FrameImageFormat},
        ffprobe::probe_video_metadata,
    },
    process::ProcessManager,
};
use std::{fs, path::PathBuf};
use tokio_util::sync::CancellationToken;

#[test]
fn admission_only_discards_matching_local_previews_and_deduplicates_both_lenses() {
    use crate::pipeline::input_discovery::{classify, GenerationPathSelection};
    let tmp = tempfile::tempdir().unwrap();
    let [a, b] = insv::tests::split_fixture(tmp.path());
    let preview = tmp.path().join("LRV_20250101_123456_01_001.lrv");
    let other = tmp.path().join("LRV_20250101_123456_01_002.lrv");
    let folder = tmp.path().join("other");
    fs::create_dir(&folder).unwrap();
    let foreign = folder.join(preview.file_name().unwrap());
    for path in [&preview, &other, &foreign] {
        fs::write(path, b"preview").unwrap();
    }
    assert!(classify(vec![preview.clone()]).is_err());
    assert!(classify(vec![a.clone(), other]).is_err());
    assert!(classify(vec![b.clone(), foreign]).is_err());
    for selection in [
        vec![a.clone(), preview.clone()],
        vec![preview.clone(), b.clone()],
        vec![b.clone(), a.clone(), preview],
    ] {
        let GenerationPathSelection::Materials { items } = classify(selection).unwrap() else {
            panic!("expected a material selection");
        };
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].source.members().unwrap(),
            [a.canonicalize().unwrap(), b.canonicalize().unwrap()]
        );
    }
}

#[test]
fn structured_selection_merges_only_distinct_lenses_with_matching_settings() {
    use crate::pipeline::inputs::{GenerationInputs, MaterialInput};
    let tmp = tempfile::tempdir().unwrap();
    let [a, b] = insv::tests::split_fixture(tmp.path());
    let item = |id: &str, path: &PathBuf| -> MaterialInput {
        serde_json::from_value(serde_json::json!({"id":id,"source":{"kind":"video","path":path}}))
            .unwrap()
    };
    let request = |other| GenerationInputs::Materials {
        items: vec![item("first", &b), other],
    };
    let selected = request(item("second", &a));
    let members = [a.canonicalize().unwrap(), b.canonicalize().unwrap()];
    let authorized = selected.paired_authorized_paths().unwrap();
    assert!(members.iter().all(|p| authorized.contains(p)));
    let GenerationInputs::Materials { items } = selected.canonicalized().unwrap() else {
        unreachable!()
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, "first");
    assert_eq!(items[0].source.members().unwrap(), members);
    let mut conflict = item("second", &a);
    conflict.frame_removal_fps = Some(2.);
    for invalid in [request(conflict), request(item("second", &b))] {
        assert!(invalid.canonicalized().is_err());
        assert!(invalid.paired_authorized_paths().is_err());
    }
}

#[test]
fn dual_lens_source_can_never_be_forced_to_perspective() {
    use super::panorama::{detect_metadata, resolve, VideoProjection};
    let video = super::VideoInfo {
        width: 7680,
        height: 3840,
        total_frames: 1435,
        fps: 30000. / 1001.,
        duration: 47.881,
        codec: "hevc".into(),
        rotation: 0,
        pixel_format: "yuv420p10le".into(),
        has_alpha: false,
    };
    let metadata = serde_json::json!({"insvModel":"Insta360 X6"});
    let detection = detect_metadata(&metadata, &video, false);
    assert!(resolve(VideoProjection::Auto, &detection).unwrap());
    assert!(resolve(VideoProjection::Equirectangular, &detection).unwrap());
    assert!(resolve(VideoProjection::Perspective, &detection).is_err());
    let ordinary = detect_metadata(&serde_json::json!({}), &video, true);
    assert!(!resolve(VideoProjection::Perspective, &ordinary).unwrap());
}

#[tokio::test]
#[ignore = "Needs the local 008 X6 original, FFmpeg with ffprobe, and an empty private output directory"]
async fn native_x6_008_probe_both_tracks_and_stitch_first_middle_last() {
    let path = |name| {
        let value =
            PathBuf::from(std::env::var_os(name).expect("explicit INSV test input required"));
        assert!(value.is_absolute());
        value
    };
    let input = path("OOOSPLAT_INSV_X6_008");
    let ffmpeg = path("OOOSPLAT_INSV_FFMPEG");
    let root = path("OOOSPLAT_INSV_OUTPUT");
    let ffprobe = ffmpeg.with_file_name(if cfg!(windows) {
        "ffprobe.exe"
    } else {
        "ffprobe"
    });
    assert!(fs::read_dir(&root).unwrap().next().is_none());
    let before = insv::calibration_identity(&input).unwrap();
    let clip = insv_source::recording(&input).unwrap();
    assert_eq!(clip.sources.len(), 1);
    assert_eq!(clip.tracks.map(|t| t.video_index), [1, 0]);
    assert!(clip.centers_m.is_some());
    let manager = ProcessManager::new();
    let (video, meta) = probe_video_metadata(&ffprobe, &input, None, &manager)
        .await
        .unwrap();
    assert_eq!(meta["insvModel"], "Insta360 X6");
    assert_eq!(
        (video.width, video.height, video.total_frames),
        (7680, 3840, 1435)
    );
    assert!((video.fps - 30000. / 1001.).abs() < 1e-5);
    let timing = FrameTiming::Synchronized;
    let times = read_actual_frame_times(&ffprobe, &input, &video, &manager, timing)
        .await
        .unwrap();
    assert_eq!(times.len(), 1435);
    for (i, t) in times.iter().enumerate() {
        assert_eq!(t.source_frame_index, i as u64);
        assert_eq!(t.pts, Some(i as i64 * 1001));
        assert!((t.timestamp_seconds.unwrap() - i as f64 * 1001. / 30000.).abs() < 0.000_001);
    }
    let indices = [0usize, 717, 1434];
    let selected = indices.map(|i| PlannedFrame {
        source_frame_index: times[i].source_frame_index,
        timestamp_seconds: times[i].timestamp_seconds,
    });
    let prepared = clip.prepare(times.len(), video.fps, 1024).unwrap();
    assert!(prepared.stabilized());
    // Even with a baseline, a featureless overlap supplies no metric evidence.
    let blank = image::RgbImage::new(1024, 1024);
    assert!(prepared
        .stereo(717, [&blank, &blank], &CancellationToken::new())
        .unwrap()
        .is_empty());
    let frames = root.join("frames");
    let copies = root.join("colmap_frames");
    let masks = root.join("masks");
    let result = Box::pin(extract_selected_frames_with_completeness(
        &ffmpeg,
        &input,
        &frames,
        &copies,
        &masks,
        &selected,
        false,
        Some((2048, 1024)),
        None,
        &manager,
        None,
        timing,
        false,
        None,
    ))
    .await
    .unwrap();
    assert_eq!(result.source_indices, Some(vec![0, 717, 1434]));
    assert_eq!(result.image_format, FrameImageFormat::Jpeg);
    assert_eq!(
        (result.width, result.height, result.frame_count),
        (2048, 1024, 3)
    );
    assert_eq!(result.mask_count, 0);
    let mut previous = None;
    for i in indices {
        let name = format!("frame_{i:010}.jpg");
        let data = fs::read(frames.join(&name)).unwrap();
        assert!(data == fs::read(copies.join(name)).unwrap());
        assert!(previous.as_ref() != Some(&data));
        let rgb = image::load_from_memory(&data).unwrap().into_rgb8();
        assert_eq!(rgb.dimensions(), (2048, 1024));
        for x in [0, 512, 1024, 1536] {
            let patch = image::imageops::crop_imm(&rgb, x, 256, 512, 512);
            let mut range = (255, 0);
            for pixel in patch.to_image().pixels().step_by(17) {
                range = (range.0.min(pixel.0[1]), range.1.max(pixel.0[1]));
            }
            assert!(range.1 - range.0 > 30);
        }
        previous = Some(data);
    }
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("frame-extraction-map.json")).unwrap()).unwrap();
    assert_eq!(report["mappingValid"], true);
    let stereo: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("insv-stereo.json")).unwrap()).unwrap();
    let samples = stereo["samples"].as_object().unwrap();
    assert!(samples.len() <= indices.len());
    for (frame, points) in samples {
        assert!(indices.contains(&frame.parse::<usize>().unwrap()));
        let values: Vec<[[f64; 3]; 2]> = serde_json::from_value(points.clone()).unwrap();
        for [dir, p] in &values {
            assert!((insta360_stitch::math::norm(dir) - 1.).abs() < 1e-8);
            assert!((0.14..=60.1).contains(&insta360_stitch::math::norm(p)));
        }
        eprintln!(
            "source frame {frame}, {} independent stereo matches",
            values.len()
        );
    }
    assert_eq!(insv::calibration_identity(&input).unwrap(), before);
}
