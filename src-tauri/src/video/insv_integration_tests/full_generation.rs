//! Run alone in a fresh ordinary libtest process. No desktop, task service or catalog registration.
use crate::{
    engines::{brush, gpu_selection, ColmapBackend, EnginePaths},
    pipeline::{
        generation_policy::GenerationPolicy, geometry_supervision, inputs::InputCheckpoint,
        material_masks::read_strict_mask, runner::PipelineRunner, EventKind, PipelineStage,
    },
    presets::Quality,
    project::{catalog, PipelineStateFile},
    reconstruction::{
        direct_input::{read_model, Model},
        gps::{center, mul, rotation},
        splat_transform::validate_training_ply,
    },
    video::{
        insv, insv_source,
        panorama::{fingerprint, PosedImage, VideoProjection},
    },
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

mod person;

fn required_path(name: &str) -> PathBuf {
    let path = PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("Missing {name}")));
    assert!(path.is_absolute(), "{name} must be absolute");
    path
}

struct ScaleEvidence {
    model: Model,
    factor: Option<f64>,
    report: Value,
}

fn model_identity(dir: &Path) -> String {
    let mut hash = Sha256::new();
    for file in ["cameras.bin", "images.bin", "points3D.bin"] {
        hash.update(fingerprint(&dir.join(file)).unwrap());
    }
    format!("{:x}", hash.finalize())
}

fn scale_evidence(project: &Path, checkpoint: &InputCheckpoint) -> ScaleEvidence {
    let source = &checkpoint.sources[0];
    let root = project.join("work/colmap");
    let visual = read_model(&root.join("authoritative")).unwrap();
    let binding = checkpoint.insv_scale.as_ref().expect("no scale decision");
    let names: Vec<_> = source
        .panorama_records
        .iter()
        .map(|frame| (&frame.prepared_name, frame.source_index))
        .collect();
    let mut key = Sha256::new();
    key.update(model_identity(&root.join("authoritative")));
    key.update(&source.identity);
    key.update(serde_json::to_vec(&names).unwrap());
    assert_eq!(binding.key, format!("{:x}", key.finalize()));
    let dir = root.join(format!("insv-v1-{}", binding.key));
    let stamp = fs::read_to_string(dir.join("identity")).unwrap();
    assert_eq!(stamp, binding.output.as_deref().unwrap_or("relative"));
    assert_eq!(
        dir.join("model").try_exists().unwrap(),
        binding.output.is_some()
    );
    let mut sample_counts = Vec::new();
    if let Some(expected) = checkpoint.insv_stereo.get(&source.identity) {
        let bytes = fs::read(project.join("work/inputs/0000/insv-stereo.json")).unwrap();
        assert_eq!(&format!("{:x}", Sha256::digest(&bytes)), expected);
        #[derive(serde::Deserialize)]
        struct StereoReceipt {
            version: u32,
            identity: String,
            samples: BTreeMap<u64, Vec<[[f64; 3]; 2]>>,
        }
        let sidecar: StereoReceipt = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(sidecar.version, 1);
        assert_eq!(sidecar.identity, source.identity);
        assert!(sidecar.samples.len() <= 32);
        let registered = poses(&visual);
        for (name, index) in names {
            let present = if checkpoint.insv_rig.is_some() {
                ["front", "back"]
                    .iter()
                    .all(|lens| registered.contains_key(format!("{lens}/{name}").as_str()))
            } else {
                registered.contains_key(name.as_str())
            };
            if present {
                let count = sidecar.samples.get(&index).map_or(0, Vec::len);
                assert!(count <= 4096);
                sample_counts.push((index, count));
            }
        }
    }
    // Five stereo samples are necessary, not sufficient, for a per-frame vote.
    let possible = sample_counts.iter().filter(|(_, n)| *n >= 5).count();
    let (decision, factor, model) = if let Some(expected) = &binding.output {
        assert!(possible >= 6);
        assert_eq!(&model_identity(&dir.join("model")), expected);
        let metric = read_model(&dir.join("model")).unwrap();
        assert_eq!(visual.cameras, metric.cameras);
        assert_eq!(visual.points.len(), metric.points.len());
        assert_eq!(visual.images.len(), metric.images.len());
        let radius = |xyz: [f64; 3]| xyz[0].hypot(xyz[1]).hypot(xyz[2]);
        let max_radius = |model: &Model| {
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
            assert_eq!(a.track, b.track);
            check(a.xyz, b.xyz);
        }
        for (a, b) in visual.images.iter().zip(&metric.images) {
            assert_eq!(a.pose.id, b.pose.id);
            assert_eq!(a.pose.camera_id, b.pose.camera_id);
            assert_eq!(a.pose.name, b.pose.name);
            assert_eq!(a.pose.qvec, b.pose.qvec);
            check(a.pose.tvec, b.pose.tvec);
            check(center(&a.pose), center(&b.pose));
        }
        ("metric", Some(k), metric)
    } else if sample_counts.is_empty() && checkpoint.insv_stereo.is_empty() {
        ("relative_no_stereo_receipt", None, visual)
    } else if possible < 6 {
        (
            "relative_insufficient_registered_stereo_frames",
            None,
            visual,
        )
    } else {
        ("relative_no_accepted_consensus", None, visual)
    };
    let report = json!({"decision":decision, "metresPerUnit":factor, "stamp":stamp,
        "bindingKey":binding.key, "registeredStereoSampleCounts":sample_counts,
        "registeredViews":model.images.len(), "points":model.points.len()});
    ScaleEvidence {
        model,
        factor,
        report,
    }
}

fn delta(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| a[i] - b[i])
}

fn check_vector(actual: [f64; 3], expected: [f64; 3], name: &str) {
    assert!(
        delta(actual, expected).iter().all(|x| x.abs() < 1e-6),
        "{name}: {actual:?} vs {expected:?}"
    );
}

// COLMAP stores world-to-camera rotations. Check all three axes, including roll.
fn check_view(eye: &PosedImage, view: &PosedImage, face: usize) {
    check_vector(center(view), center(eye), &view.name);
    let [right, down, forward] = rotation(eye.qvec);
    let expected = match face {
        0 => [right, down, forward],
        1 => [right, forward, down.map(|x| -x)],
        2 => [right, forward.map(|x| -x), down],
        3 => [forward, down, right.map(|x| -x)],
        4 => [forward.map(|x| -x), down, right],
        _ => unreachable!(),
    };
    for (axis, reference) in rotation(view.qvec).into_iter().zip(expected) {
        check_vector(axis, reference, &view.name);
    }
}

fn check_pair(front: &PosedImage, back: &PosedImage, baseline: [f64; 3]) {
    assert_ne!(front.camera_id, back.camera_id);
    let axes = rotation(front.qvec);
    let rear = rotation(back.qvec);
    check_vector(rear[0], axes[0].map(|x| -x), &back.name);
    check_vector(rear[1], axes[1], &back.name);
    check_vector(rear[2], axes[2].map(|x| -x), &back.name);
    let offset = mul(axes, delta(center(back), center(front)));
    assert!(offset.iter().any(|x| x.abs() > 1e-6));
    check_vector(offset, baseline, &back.name);
}

fn check_pixels(
    dataset: &Path,
    name: &str,
    valid: &image::GrayImage,
    face: usize,
    with_person: bool,
) -> bool {
    let size = valid.dimensions();
    let side = valid.width();
    let rgb = dataset.join("images").join(name);
    assert_eq!(image::image_dimensions(rgb).unwrap(), size, "{name}");
    let path = dataset.join("foreground_masks").join(format!("{name}.png"));
    if valid.as_raw().iter().all(|&v| v == 255) {
        assert_eq!(face, 0, "missing optical cut-off for {name}");
        assert!(!path.try_exists().unwrap(), "redundant mask for {name}");
        return false;
    }
    let mask = read_strict_mask(&path, size).unwrap();
    assert!(&mask == valid, "coverage differs for {name}");
    let mid = side / 2;
    let lo = side / 8;
    let hi = side - 1 - lo;
    // For the unmasked X6 clip the inward half of each lateral face sees
    // the lens. Its outer edge must not borrow pixels from the other eye.
    let (inside, outside) = match face {
        0 => ((mid, mid), (0, 0)),
        1 => ((mid, hi), (mid, lo)),
        2 => ((mid, lo), (mid, hi)),
        3 => ((hi, mid), (lo, mid)),
        4 => ((lo, mid), (hi, mid)),
        _ => unreachable!(),
    };
    if !with_person {
        assert_eq!(mask[inside][0], 255, "{name}");
    }
    if face != 0 {
        assert_eq!(mask[outside][0], 0, "{name}");
    }
    true
}

fn poses(model: &Model) -> BTreeMap<&str, &PosedImage> {
    let mut by_name = BTreeMap::new();
    for image in &model.images {
        let pose = &image.pose;
        assert!(by_name.insert(pose.name.as_str(), pose).is_none());
    }
    by_name
}

fn rig_evidence(
    project: &Path,
    inputs: &InputCheckpoint,
    assisted: bool,
    baseline: [f64; 3],
    person_input: Option<&Path>,
) -> Value {
    let rig = inputs.insv_rig.as_ref().expect("missing INSV rig");
    check_vector(rig.rear_center_m, baseline, "X6 calibration");
    assert_eq!(rig.version, 1);
    assert!(rig.pinhole);
    let ScaleEvidence {
        model: authority,
        factor,
        mut report,
    } = scale_evidence(project, inputs);
    let offset = rig.rear_center_m.map(|x| x * factor.unwrap_or(1.));
    let length = |v: [f64; 3]| v[0].hypot(v[1]).hypot(v[2]);
    let mut metric_distances = Vec::new();
    let root = project
        .join("work/insv-rig-v1")
        .join(rig.generation.simple().to_string());
    let path = root.join("manifest.json");
    let digest = fingerprint(&path).unwrap();
    assert_eq!(rig.manifest_sha256.as_ref(), Some(&digest));
    let manifest: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(manifest["version"], rig.version);
    assert_eq!(manifest["pinhole"], true);
    let side = u32::try_from(manifest["side"].as_u64().unwrap()).unwrap();
    let training_side = side / 2;
    let source = &inputs.sources[0];
    assert_eq!(manifest["recording"], source.identity);
    assert_eq!(source.working_dimensions, Some([2 * side, side]));
    let selected: BTreeSet<_> = source
        .frames
        .as_ref()
        .unwrap()
        .selected_frames
        .iter()
        .map(|frame| frame.source_frame_index)
        .collect();
    assert_eq!(selected.len(), 48);
    assert_eq!(source.names.len(), selected.len());
    assert_eq!(source.panorama_records.len(), selected.len());
    assert_eq!(
        manifest["frames"].as_object().unwrap().len(),
        selected.len()
    );
    assert_eq!(authority.cameras.len(), 2);
    for camera in &authority.cameras {
        assert_eq!(camera.model, "EQUIRECTANGULAR");
        assert_eq!(camera.height, u64::from(side));
        assert_eq!(camera.width, 2 * camera.height);
        assert_eq!(camera.params, [camera.width as f64, camera.height as f64]);
    }
    let base = project.join("work/brush/dataset");
    let dataset = if assisted {
        let prepared = project.join("work/brush/geometry/dataset");
        assert_eq!(
            model_identity(&base.join("sparse/0")),
            model_identity(&prepared.join("sparse/0"))
        );
        prepared
    } else {
        base.clone()
    };
    let training = read_model(&dataset.join("sparse/0")).unwrap();
    let points: BTreeMap<_, _> = authority.points.iter().map(|p| (p.id, p.xyz)).collect();
    for point in &training.points {
        assert_eq!(point.xyz, points[&point.id]);
    }
    let model = "PINHOLE";
    assert_eq!(training.cameras.len(), 2);
    for camera in &training.cameras {
        assert_eq!(camera.model, model);
        assert_eq!(camera.width, u64::from(training_side));
        assert_eq!(camera.height, camera.width);
        let half = f64::from(training_side) / 2.;
        assert_eq!(camera.params.len(), 4);
        for (value, expected) in camera.params.iter().zip([half; 4]) {
            assert!((value - expected).abs() < 1e-6);
        }
    }
    let mut spherical = poses(&authority);
    let mut views = poses(&training);
    let mut audit = person_input
        .map(|input| person::Audit::new(input, inputs, side, &base, &dataset, &training));
    let with_person = audit.is_some();
    let mut frames = BTreeSet::new();
    let mut counts = [[0usize; 5]; 2];
    let mut masks = 0usize;
    for record in &source.panorama_records {
        let logical = &record.prepared_name;
        assert!(source.names.contains(logical));
        let (stem, extension) = logical.rsplit_once('.').unwrap();
        assert!(matches!(extension, "jpg" | "png"));
        assert!(stem.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'));
        let (_, number) = stem.rsplit_once("_s0000_frame_").unwrap();
        assert_eq!(number.len(), 10);
        let index = number.parse::<u64>().unwrap();
        assert!(index < 1435 && frames.insert(index), "{logical}");
        assert_eq!(record.source_index, index);
        assert_eq!(manifest["frames"][logical], index);
        let planes = audit.as_mut().map(|a| a.planes(project, logical));
        let [front, back] = [(0, "front"), (1, "back")].map(|(eye, lens)| {
            let name = format!("{lens}/{logical}");
            let key = format!("masks/{name}.png");
            let path = root.join(&key);
            assert_eq!(manifest["files"][&key], fingerprint(&path).unwrap());
            let mask = read_strict_mask(&path, (2 * side, side)).unwrap();
            if let Some(a) = &mut audit {
                let plane = &planes.as_ref().unwrap()[eye];
                let optical = a.project(index, eye, plane, None, &mask);
                assert_eq!(optical[(side, side / 2)][0], 255, "{name}");
                assert_eq!(optical[(0, side / 2)][0], 0, "{name}");
            } else {
                assert_eq!(mask[(side, side / 2)][0], 255, "{name}");
            }
            assert_eq!(mask[(0, side / 2)][0], 0, "{name}");
            spherical
                .remove(name.as_str())
                .unwrap_or_else(|| panic!("missing {name}"))
        });
        check_pair(front, back, offset);
        if factor.is_some() {
            // Use the recovered model's actual centres, not just the factory
            // offset. The stereo fit permits a log-distance residual of 0.08.
            let distance = length(delta(center(back), center(front)));
            assert!(
                (distance / length(baseline)).ln().abs() <= 0.08,
                "{logical}"
            );
            metric_distances.push(distance);
        }
        let eyes = [(front, "front", 1), (back, "back", 2)];
        let sensors = eyes.into_iter().zip(&mut counts).enumerate();
        for (sensor, ((eye, lens, camera), tally)) in sensors {
            for (face, count) in tally.iter_mut().enumerate() {
                let name = format!("erp/{lens}/{face}/{stem}.png");
                let key = format!("valid/{name}");
                let path = root.join(&key);
                assert_eq!(manifest["files"][&key], fingerprint(&path).unwrap());
                let image::DynamicImage::ImageLuma8(valid) = image::open(path).unwrap() else {
                    panic!("expected grayscale coverage for {name}");
                };
                assert_eq!(valid.dimensions(), (training_side, training_side));
                let key = format!("train/{name}");
                let expected = manifest["files"][&key].as_str().unwrap();
                if let Some(a) = &mut audit {
                    assert_eq!(expected, fingerprint(&root.join(&key)).unwrap());
                    let plane = &planes.as_ref().unwrap()[sensor];
                    let optical = a.project(index, sensor, plane, Some(face as u8), &valid);
                    if a.excluded(&name, logical, &valid) {
                        assert!(!views.contains_key(name.as_str()), "{name}");
                        continue;
                    }
                    a.geometry(&dataset, &name, &valid, &optical);
                }
                assert!(valid.as_raw().contains(&255), "empty X6 face: {name}");
                let view = views
                    .remove(name.as_str())
                    .unwrap_or_else(|| panic!("missing {name}"));
                assert_eq!(view.camera_id, camera, "{name}");
                check_view(eye, view, face);
                let rgb = Path::new("images").join(&name);
                assert_eq!(expected, fingerprint(&base.join(&rgb)).unwrap());
                let masked = check_pixels(&base, &name, &valid, face, with_person);
                if assisted {
                    assert_eq!(expected, fingerprint(&dataset.join(&rgb)).unwrap());
                    assert_eq!(
                        check_pixels(&dataset, &name, &valid, face, with_person),
                        masked
                    );
                }
                masks += usize::from(masked);
                *count += 1;
            }
        }
    }
    assert_eq!(frames, selected);
    assert!(spherical.is_empty() && views.is_empty());
    if let Some(a) = audit {
        assert_eq!(training.images.len() + a.masks.excluded.len(), 480);
        report["personGeometry"] = a.finish(&dataset, training.images.len());
    } else {
        assert_eq!(counts, [[selected.len(); 5]; 2]);
        assert_eq!(training.images.len(), 480);
    }
    assert!(masks > 0);
    let rig_report = json!({"sourceFrames":frames,
        "sphericalImages":authority.images.len(), "trainingImages":training.images.len(),
        "projection":model, "viewsByEyeAndFace":counts, "partialMasks":masks,
        "manifestSha256":digest, "factorySeparationM":length(baseline),
        "metricSeparationsM":factor.map(|_| metric_distances)});
    report
        .as_object_mut()
        .unwrap()
        .extend(rig_report.as_object().unwrap().clone());
    report
}

#[tokio::test]
#[ignore = "Requires X6 008, an empty private directory, pinned Windows engines and an idle RTX 3060 Ti"]
async fn native_x6_008_full_generation_and_scale() {
    generate(None, false).await;
}

#[tokio::test]
#[ignore = "Run alone with X6 008, pinned engines, geometry resources and an empty private output"]
async fn native_x6_008_rig_pinhole() {
    generate(Some(true), false).await;
}

#[tokio::test]
#[ignore = "Run alone with X6 008, pinned engines and an empty private output"]
async fn native_x6_008_rig_without_geometry() {
    generate(Some(false), false).await;
}

#[tokio::test]
#[ignore = "Run alone with X6 008, private person models, full worker bundle and an idle GPU"]
async fn native_x6_008_rig_person_full_geometry() {
    generate(Some(true), true).await;
}

async fn generate(geometry: Option<bool>, with_person: bool) {
    let input = required_path("OOOSPLAT_INSV_X6_008");
    let root = required_path("OOOSPLAT_INSV_OUTPUT");
    let engines = required_path("OOOSPLAT_INSV_ENGINES");
    assert!(std::env::args_os().any(|a| a == "--exact"));
    assert!(!fs::symlink_metadata(&root).unwrap().is_symlink());
    assert!(!input.starts_with(&root) && !engines.starts_with(&root));
    assert!(fs::read_dir(&root).unwrap().next().is_none());
    assert!(std::env::var_os("OOOSPLAT_BRUSH").is_none());
    assert!(std::env::var_os("OOOSPLAT_PIPELINE_CONFIG").is_none());
    let app = if with_person {
        person::private_app(&root, &engines)
    } else {
        let app = root.join("app-data");
        fs::create_dir(&app).unwrap();
        app
    };
    catalog::INSV_TEST_APP_DATA.set(app.clone()).unwrap();
    assert_eq!(catalog::app_data_root().unwrap(), app);
    if with_person {
        crate::mask_models::verify_installed(true).await.unwrap();
    }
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
    let [front, back] = clip.centers_m.unwrap();
    let policy = GenerationPolicy {
        frame_sampling_fps: Some(1.0),
        geometry_assistance_enabled: geometry,
        ..Default::default()
    }
    .for_new_task()
    .validate()
    .unwrap();
    let assisted = policy.geometry_assistance_enabled.unwrap();
    if let Some(requested) = geometry {
        assert_eq!(assisted, requested);
    }
    if assisted || std::env::var_os("OOOSPLAT_INFERENCE_RESOURCES").is_some() {
        // Ordinary libtests do not resolve a bundled manifest implicitly.
        let manifest = required_path("OOOSPLAT_INFERENCE_RESOURCES");
        assert_eq!(
            manifest.canonicalize().unwrap(),
            engines
                .join("inference/bundle/resources.json")
                .canonicalize()
                .unwrap()
        );
    }
    let paths = EnginePaths::from_root(engines);
    assert!(brush::is_pinned_runtime(&paths.brush));
    if assisted {
        assert!(geometry_supervision::local_manifest(&paths.brush).is_some());
    }
    let inventory = gpu_selection::inventory(&paths, true).await.unwrap();
    let gpu = inventory.devices.iter().find(|d| d.recommended).unwrap();
    assert!(gpu.name.contains("RTX 3060 Ti") && gpu.colmap_compatible && !gpu.duplicate_model);
    assert_eq!(gpu.colmap_gpu_index, Some(0));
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
    .with_inputs(with_person.then(|| person::request(&input)))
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
    assert_eq!(result.input_images, 48);
    assert_eq!(result.registered_images, 48);
    let checkpoint = state.brush_training.geometry.as_deref();
    assert_eq!(checkpoint.is_some_and(|g| g.active()), assisted);
    if assisted {
        let g = checkpoint.unwrap();
        if with_person {
            assert!(inputs.mask_aware_geometry);
            assert_eq!(g.resource_sha256.as_deref(), Some(person::RESOURCES));
            assert_eq!(g.alpha_channel_restricted, Some(false));
            let c = &g.effective;
            assert!(c.orientation && c.free_space && c.depth_distortion && c.post_cull);
        }
        assert!(g.effective.training_enabled() && g.prepared.is_some());
        assert!(g.rgb_fallback.is_none());
        assert_eq!(
            g.prepared.as_ref().unwrap().dataset_relative,
            Path::new("work/brush/geometry/dataset")
        );
    }
    let mut scale = rig_evidence(
        &result.project_path,
        inputs,
        assisted,
        delta(back, front),
        with_person.then_some(input.as_path()),
    );
    if with_person {
        let publication = catalog::geometry_publication(&result.project_path)
            .unwrap()
            .expect("no completed geometry vote and cull");
        let g = checkpoint.unwrap();
        assert_eq!(publication.raw_sha256, g.raw.as_ref().unwrap().sha256);
        assert_eq!(publication.filtered_sha256, hash);
        assert_eq!(publication.default_threshold, g.effective.minimum_votes);
        let removed = publication
            .mask(
                &result.project_path,
                publication.default_threshold,
                &CancellationToken::new(),
            )
            .unwrap()
            .iter()
            .map(|b| u64::from(b.count_ones()))
            .sum::<u64>();
        assert_eq!(publication.raw_count, ply.splat_count + removed);
        scale["personGeometry"]["publication"] = json!(publication);
    }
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
