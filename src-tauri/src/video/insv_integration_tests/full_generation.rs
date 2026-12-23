//! Run alone in a fresh ordinary libtest process. No desktop, task service or catalog registration.
use crate::{
    engines::{brush, gpu_selection, ColmapBackend, EnginePaths},
    pipeline::{
        generation_policy::GenerationPolicy, inputs::InputCheckpoint, runner::PipelineRunner,
        EventKind, PipelineStage,
    },
    presets::Quality,
    project::{catalog, PipelineStateFile},
    reconstruction::{direct_input::read_model, splat_transform::validate_training_ply},
    video::{insv, insv_source, panorama::VideoProjection},
};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

fn required_path(name: &str) -> PathBuf {
    let path = PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("Missing {name}")));
    assert!(path.is_absolute(), "{name} must be absolute");
    path
}

fn scale_evidence(project: &Path, checkpoint: &InputCheckpoint) -> Value {
    use sha2::{Digest, Sha256};
    let source = &checkpoint.sources[0];
    let root = project.join("work/colmap");
    let visual = read_model(&root.join("authoritative")).unwrap();
    let binding = checkpoint.insv_scale.as_ref().expect("no scale decision");
    let dir = root.join(format!("insv-v1-{}", binding.key));
    let stamp = fs::read_to_string(dir.join("identity")).unwrap();
    assert_eq!(stamp, binding.output.as_deref().unwrap_or("relative"));
    let mut sample_counts = Vec::new();
    if let Some(expected) = checkpoint.insv_stereo.get(&source.identity) {
        let bytes = fs::read(project.join("work/inputs/0000/insv-stereo.json")).unwrap();
        assert_eq!(&format!("{:x}", Sha256::digest(&bytes)), expected);
        let sidecar: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(sidecar["identity"], source.identity);
        for frame in &source.panorama_records {
            if visual
                .images
                .iter()
                .any(|i| i.pose.name == frame.prepared_name)
            {
                let n = sidecar["samples"][frame.source_index.to_string()]
                    .as_array()
                    .map_or(0, Vec::len);
                sample_counts.push((frame.source_index, n));
            }
        }
    }
    // Five stereo samples are necessary, not sufficient, for a per-frame vote.
    let possible = sample_counts.iter().filter(|(_, n)| *n >= 5).count();
    let (decision, factor) = if binding.output.is_some() {
        assert!(possible >= 6);
        let metric = read_model(&dir.join("model")).unwrap();
        assert_eq!(visual.points.len(), metric.points.len());
        assert_eq!(visual.images.len(), metric.images.len());
        let radius = |xyz: [f64; 3]| xyz[0].hypot(xyz[1]).hypot(xyz[2]);
        let max_radius = |model: &crate::reconstruction::direct_input::Model| {
            model
                .points
                .iter()
                .map(|p| radius(p.xyz))
                .fold(0., f64::max)
        };
        let k = max_radius(&metric) / max_radius(&visual);
        assert!(k.is_finite() && k > 0.);
        let check = |a: [f64; 3], b: [f64; 3]| {
            for (x, y) in a.into_iter().zip(b) {
                assert!((x * k - y).abs() <= 1e-8 * y.abs().max(1.));
            }
        };
        for (a, b) in visual.points.iter().zip(&metric.points) {
            assert_eq!(a.id, b.id);
            check(a.xyz, b.xyz);
        }
        for (a, b) in visual.images.iter().zip(&metric.images) {
            assert_eq!(a.pose.name, b.pose.name);
            assert_eq!(a.pose.qvec, b.pose.qvec);
            check(a.pose.tvec, b.pose.tvec);
        }
        ("metric", Some(k))
    } else if sample_counts.is_empty() && checkpoint.insv_stereo.is_empty() {
        ("relative_no_stereo_receipt", None)
    } else if possible < 6 {
        ("relative_insufficient_registered_stereo_frames", None)
    } else {
        ("relative_no_accepted_consensus", None)
    };
    json!({"decision":decision, "metresPerUnit":factor, "stamp":stamp,
        "registeredStereoSampleCounts":sample_counts, "registeredViews":visual.images.len(),
        "points":visual.points.len()})
}

#[tokio::test]
#[ignore = "Requires X6 008, an empty private directory, pinned Windows engines and an idle RTX 3060 Ti"]
async fn native_x6_008_full_generation_and_scale() {
    let input = required_path("OOOSPLAT_INSV_X6_008");
    let root = required_path("OOOSPLAT_INSV_OUTPUT");
    let engines = required_path("OOOSPLAT_INSV_ENGINES");
    assert!(std::env::args_os().any(|a| a == "--exact"));
    assert!(!fs::symlink_metadata(&root).unwrap().is_symlink());
    assert!(!input.starts_with(&root) && !engines.starts_with(&root));
    assert!(fs::read_dir(&root).unwrap().next().is_none());
    assert!(std::env::var_os("OOOSPLAT_BRUSH").is_none());
    assert!(std::env::var_os("OOOSPLAT_PIPELINE_CONFIG").is_none());
    let app = root.join("app-data");
    fs::create_dir(&app).unwrap();
    catalog::INSV_TEST_APP_DATA.set(app.clone()).unwrap();
    assert_eq!(catalog::app_data_root().unwrap(), app);
    let projects = root.join("projects");
    fs::create_dir(&projects).unwrap();
    let name = input
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .to_ascii_lowercase();
    assert!(name.starts_with("vid_") && name.ends_with("_008.insv"));
    let identity = insv::calibration_identity(&input).unwrap();
    let clip = insv_source::recording(&input).unwrap();
    assert_eq!(clip.tracks.map(|t| t.video_index), [1, 0]);
    assert!(clip.centers_m.is_some());
    let paths = EnginePaths::from_root(engines);
    assert!(brush::is_pinned_runtime(&paths.brush));
    let inventory = gpu_selection::inventory(&paths, true).await.unwrap();
    let gpu = inventory.devices.iter().find(|d| d.recommended).unwrap();
    assert!(gpu.name.contains("RTX 3060 Ti") && gpu.colmap_compatible && !gpu.duplicate_model);
    assert_eq!(gpu.colmap_gpu_index, Some(0));
    let policy = GenerationPolicy {
        frame_sampling_fps: Some(1.0),
        ..Default::default()
    }
    .for_new_task()
    .validate()
    .unwrap();
    let start = Instant::now();
    let timeline = Arc::new(Mutex::new(Vec::new()));
    let capture = timeline.clone();
    let runner = PipelineRunner::new(paths, move |event| {
        if matches!(event.kind, EventKind::Runtime | EventKind::Stage) {
            let mut rows = capture.lock().unwrap();
            let phase = (event.stage, event.engine, event.kind);
            if rows.last().map(|(_, last)| *last) != Some(phase) {
                rows.push((start.elapsed().as_millis(), phase));
            }
        }
    })
    .with_gpu_selection(Some(gpu.selection()))
    .with_generation_policy(Some(policy));
    let outcome = Box::pin(runner.generate_for_diagnostics(&input, Quality::Fast, &projects)).await;
    let elapsed = start.elapsed().as_millis();
    let rows = std::mem::take(&mut *timeline.lock().unwrap());
    let durations: Vec<_> = rows
        .iter()
        .enumerate()
        .map(|(i, (ms, phase))| {
            let end = rows.get(i + 1).map_or(elapsed, |row| row.0);
            json!({"startMs":ms,"durationMs":end.saturating_sub(*ms),"stage":phase.0,
            "engine":phase.1,"kind":phase.2})
        })
        .collect();
    fs::write(
        root.join("timeline.json"),
        serde_json::to_vec_pretty(&durations).unwrap(),
    )
    .unwrap();
    assert_eq!(insv::calibration_identity(&input).unwrap(), identity);
    assert!(!app.join("project-index.json").exists() && !app.join("settings.json").exists());
    let result = outcome.unwrap();
    fs::write(
        root.join("result.json"),
        serde_json::to_vec_pretty(&result).unwrap(),
    )
    .unwrap();
    for expected in [
        PipelineStage::ExtractingFeatures,
        PipelineStage::Matching,
        PipelineStage::Reconstructing,
        PipelineStage::TrainingSplats,
    ] {
        assert!(
            rows.iter()
                .any(|(_, (stage, _, kind))| { *stage == expected && *kind == EventKind::Runtime }),
            "No native runtime evidence for {expected:?}"
        );
    }
    assert!(result
        .project_path
        .canonicalize()
        .unwrap()
        .starts_with(projects.canonicalize().unwrap()));
    assert_eq!(result.final_ply, result.project_path.join("final.ply"));
    let state: PipelineStateFile =
        serde_json::from_slice(&fs::read(result.project_path.join("state.json")).unwrap()).unwrap();
    assert_eq!(state.stage, PipelineStage::Completed);
    assert!(state.features_complete && state.matching_complete && state.reconstruction_complete);
    assert!(state.brush_complete && state.preset == Quality::Fast);
    let hw = state.resolved_hardware.as_ref().unwrap();
    assert_eq!(hw.selection, gpu.selection());
    assert_eq!(hw.colmap_backend, ColmapBackend::Gpu);
    let inputs = state.inputs.as_ref().unwrap();
    assert!(!inputs.imported_reconstruction && inputs.sources.len() == 1);
    let source = &inputs.sources[0];
    assert_eq!(source.projection, VideoProjection::Equirectangular);
    let video = source.video.as_ref().unwrap();
    assert_eq!(
        (video.width, video.height, video.total_frames),
        (7680, 3840, 1435)
    );
    let frames = source.frames.as_ref().unwrap();
    assert_eq!(frames.initial_extracted_frames, 48);
    assert!(source.working_dimensions.is_some());
    assert!(source.panorama_records.len() >= 48);
    assert_eq!(source.adopted, result.registered_images);
    assert!(result.registered_images >= 2 && result.points_3d > 0);
    let (ply, degree, hash) =
        validate_training_ply(&result.final_ply, &CancellationToken::new()).unwrap();
    assert!(ply.splat_count > 0);
    assert_eq!(ply.splat_count, result.splat_count);
    assert_eq!(ply.file_size, result.file_size);
    let scale = scale_evidence(&result.project_path, inputs);
    let report = json!({
        "elapsedMs":elapsed, "device":hw.device_name, "brushDevice":hw.brush_device,
        "colmapGpu":hw.colmap_gpu_index, "samplingFps":frames.sampling_fps,
        "initialFrames":frames.initial_extracted_frames, "bridgeFrames":source.bridge_frames.len(),
        "workingDimensions":source.working_dimensions, "registered":result.registered_images,
        "prepared":result.input_images, "points":result.points_3d, "scale":scale,
        "training":state.brush_training.resolved, "ply":ply, "shDegree":degree, "sha256":hash
    });
    fs::write(
        root.join("validation.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
    eprintln!("{report}");
}
