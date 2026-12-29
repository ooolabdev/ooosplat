use super::*;
use crate::reconstruction::{colmap_model::ColmapCamera, direct_input::ModelImage};
use panorama::{mul, rotation, transpose};
use serde_json::json;
use std::{f64::consts::FRAC_1_SQRT_2 as S, fs};

#[path = "selection_tests.rs"]
mod selection_tests;

const BASELINE: [f64; 3] = [0.002, -0.001, -0.032];
const NAMES: [&str; 2] = ["b001_000001.jpg", "b001_000009.jpg"];

fn close(actual: [f64; 3], expected: [f64; 3]) {
    assert!(
        actual
            .into_iter()
            .zip(expected)
            .all(|(a, b)| (a - b).abs() < 1e-10),
        "{actual:?} != {expected:?}"
    );
}

fn request(path: &Path) -> GenerationInputs {
    serde_json::from_value(json!({"mode":"materials","items":[{
        "id":"take", "identity":"recording", "source":{"kind":"video","path":path}
    }]}))
    .unwrap()
}

// A metadata-only X6 with reversed tracks, two nonzero sensor origins and no
// video payload. Exercise plan through the actual single-file calibration reader.
fn recording(path: &Path, distinct: bool) {
    fn var(mut n: usize) -> Vec<u8> {
        let mut out = Vec::new();
        while n >= 128 {
            out.push(n as u8 | 128);
            n >>= 7;
        }
        out.push(n as u8);
        out
    }
    let int = |field: usize, value| [var(field * 8), var(value)].concat();
    let bytes = |field: usize, v: &[u8]| [var(field * 8 + 2), var(v.len()), v.to_vec()].concat();
    let crop = [int(1, 1024), int(2, 1024), int(3, 1000), int(4, 1000)].concat();
    let eye = |cx, centre| {
        format!(
            "2_920_920_{cx}_512_0_0_90_{centre}_{}_2048_1024_193",
            "0_".repeat(12) + "0"
        )
    };
    let front = "0.001_0.002_0.010";
    let back = if distinct {
        "0.003_0.001_-0.022"
    } else {
        front
    };
    let offset = format!("2_{}_{}_394240", eye(512, front), eye(1536, back));
    let mut file = [
        bytes(2, b"Insta360 X6"),
        int(68, 0),
        int(79, 2),
        int(80, 1),
        bytes(27, &crop),
        bytes(111, offset.as_bytes()),
    ]
    .concat();
    let mut tail = [0u8; insta360_stitch::TAIL_LENGTH];
    tail[..2].copy_from_slice(&[1, 1]);
    tail[2..6].copy_from_slice(&(file.len() as u32).to_le_bytes());
    let length = (file.len() + tail.len()) as u32;
    tail[38..42].copy_from_slice(&length.to_le_bytes());
    tail[42..46].copy_from_slice(&3u32.to_le_bytes());
    tail[46..].copy_from_slice(b"8db42d694ccc418790edff439fe026bf");
    file.extend(tail);
    fs::write(path, file).unwrap();
}

#[test]
fn only_new_single_recordings_with_measured_centres_opt_in() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.insv");
    let input = request(&path);
    recording(&path, false);
    assert!(plan(&input, false).unwrap().is_none());
    recording(&path, true);
    for pinhole in [false, true] {
        let rig = plan(&input, pinhole).unwrap().unwrap();
        assert_eq!(rig.version, 1);
        assert_eq!(rig.pinhole, pinhole);
        close(rig.rear_center_m, BASELINE);
        assert!(rig.manifest_sha256.is_none());
    }
    // A legacy checkpoint can contain the very same source, but no opt-in.
    let old: InputCheckpoint =
        serde_json::from_value(json!({"version":1,"request":input})).unwrap();
    assert!(old.insv_rig.is_none());
    assert!(serde_json::to_value(old).unwrap().get("insvRig").is_none());
    assert!(plan(&request(Path::new("flat.mp4")), true)
        .unwrap()
        .is_none());
    let mut mixed = input;
    if let GenerationInputs::Materials { items } = &mut mixed {
        let mut second = items[0].clone();
        second.id = "other".into();
        second.source = InputSource::Images {
            paths: vec!["a.jpg".into()],
        };
        items.push(second);
    }
    assert!(plan(&mixed, true).unwrap().is_none());
}

fn checkpoint() -> InputCheckpoint {
    let mut c = InputCheckpoint::new(request(Path::new("a.insv")));
    c.insv_rig = Some(InsvRig {
        version: 1,
        pinhole: false,
        rear_center_m: BASELINE,
        generation: uuid::Uuid::new_v4(),
        manifest_sha256: None,
    });
    c.sources.push(
        serde_json::from_value(json!({
            "id":"take","identity":"recording","projection":"equirectangular",
            "cameraIds":[7,13],"workingDimensions":[128,64],"names":NAMES,"originals":["a.insv"]
        }))
        .unwrap(),
    );
    c
}

fn scene(scale: f64) -> Model {
    let cameras = [7, 13]
        .map(|id| ColmapCamera {
            id,
            model_id: 17,
            model: "EQUIRECTANGULAR".into(),
            width: 128,
            height: 64,
            params: vec![128., 64.],
        })
        .to_vec();
    let sensor = |id, eye: usize, frame: usize, qvec, tvec| ModelImage {
        pose: PosedImage {
            id,
            camera_id: [7, 13][eye],
            name: format!("{}/{}", EYES[eye], NAMES[frame]),
            qvec,
            tvec,
        },
        observations: vec![],
    };
    let [x, y, z] = BASELINE.map(|c| c * scale);
    // The second reference camera rolls 90 degrees. Image IDs and order
    // deliberately disagree with both the track order and the timeline.
    let images = vec![
        sensor(73, 1, 1, [0., S, S, 0.], [4. + x, 5. - y, -6. + z]),
        sensor(42, 0, 0, [1., 0., 0., 0.], [1., 2., 3.]),
        sensor(12, 0, 1, [S, 0., 0., S], [-4., 5., 6.]),
        sensor(3, 1, 0, [0., 0., 1., 0.], [-1. + x, 2. - y, -3. + z]),
    ];
    Model {
        cameras,
        images,
        points: vec![],
    }
}

#[test]
fn logical_samples_require_exactly_one_front_and_one_back_in_any_id_order() {
    let mut model = scene(1.);
    assert_eq!(logical_names(&model, true).unwrap(), NAMES);
    assert_eq!(
        logical_names(&model, false).unwrap()[0],
        "back/b001_000009.jpg"
    );
    assert_eq!(
        physical_names(&NAMES.map(String::from)),
        [
            "front/b001_000001.jpg",
            "back/b001_000001.jpg",
            "front/b001_000009.jpg",
            "back/b001_000009.jpg"
        ]
    );
    let paired = pairs(&model).unwrap();
    assert_eq!(paired[NAMES[0]].map(|p| p.id), [42, 3]);
    assert_eq!(paired[NAMES[1]].map(|p| p.id), [12, 73]);
    let back = model.images.pop().unwrap();
    assert!(logical_names(&model, true).is_err());
    model.images.push(back.clone());
    model.images.push(back);
    assert!(pairs(&model).is_err());
    for invalid in [
        "front/",
        "left/f.jpg",
        "back/../f.jpg",
        "back/f\\x",
        "front/.x",
        "flat.jpg",
    ] {
        assert!(split(invalid).is_err());
    }
}

#[test]
fn only_missing_registrations_allow_pair_fallback() {
    let c = checkpoint();
    let mut model = scene(1.);
    assert!(!incomplete_pairs(&model, &c).unwrap());
    model.images.pop();
    assert!(incomplete_pairs(&model, &c).unwrap());
    model.images.retain(|i| i.pose.name.ends_with(NAMES[1]));
    assert_eq!(model.images.len(), 2);
    assert!(incomplete_pairs(&model, &c).unwrap());

    // Even with too few samples, bad rows must fail closed.
    let mut foreign = scene(1.);
    foreign.images.truncate(1);
    foreign.images[0].pose.name = "back/unknown.jpg".into();
    assert!(incomplete_pairs(&foreign, &c).is_err());
    model.images[0].pose.camera_id = 7;
    assert!(incomplete_pairs(&model, &c).is_err());
    model.images[0].pose.camera_id = 13;
    model.images.push(model.images[0].clone());
    assert!(incomplete_pairs(&model, &c).is_err());

    let mut invalid = scene(1.);
    invalid.images[0].pose.qvec[1] = f64::NAN;
    assert!(validate_model(&invalid, &c).is_err());
}

#[test]
fn configurator_describes_the_camera_transform_not_its_origin() {
    let config = solver::configurator(BASELINE);
    let sensors = config[0]["cameras"].as_array().unwrap();
    assert_eq!(sensors.len(), 2);
    assert_eq!(
        sensors[0],
        json!({"image_prefix":"front/","ref_sensor":true})
    );
    assert_eq!(sensors[1]["image_prefix"], "back/");
    let q = serde_json::from_value(sensors[1]["cam_from_rig_rotation"].clone()).unwrap();
    let t = serde_json::from_value(sensors[1]["cam_from_rig_translation"].clone()).unwrap();
    assert_eq!(q, [0., 0., 1., 0.]);
    close(t, [0.002, 0.001, -0.032]);
    close(mul(rotation(q), BASELINE).map(|v| -v), t);
}

#[test]
fn every_training_face_preserves_its_own_world_centre_and_local_axes() {
    let centre = |p: &PosedImage| mul(transpose(rotation(p.qvec)), p.tvec).map(|v| -v);
    let model = scene(1.);
    for [front, rear] in pairs(&model).unwrap().into_values() {
        let (a, b) = (centre(front), centre(rear));
        close(
            mul(rotation(front.qvec), std::array::from_fn(|i| b[i] - a[i])),
            BASELINE,
        );
        for (lens, p) in [front, rear].into_iter().enumerate() {
            let z = if lens == 0 { 1. } else { -1. };
            for (view, expected) in [
                (RigView::Fisheye, [0., 0., z]),
                (RigView::Pinhole(0), [0., 0., z]),
                (RigView::Pinhole(1), [0., -1., 0.]),
                (RigView::Pinhole(2), [0., 1., 0.]),
                (RigView::Pinhole(3), [-z, 0., 0.]),
                (RigView::Pinhole(4), [z, 0., 0.]),
            ] {
                let pose = dataset::view_pose(lens, view, p, "view.png".into(), 100).unwrap();
                close(centre(&pose), centre(p));
                let forward = mul(transpose(rotation(pose.qvec)), [0., 0., 1.]);
                close(mul(rotation(front.qvec), forward), expected);
                assert_eq!((pose.id, pose.camera_id), (100, lens as u32 + 1));
            }
        }
    }
}

#[test]
fn registered_geometry_requires_consistent_scale_orientation_and_sensor_assignment() {
    let c = checkpoint();
    validate_model(&scene(1.), &c).unwrap();
    validate_model(&scene(2.5), &c).unwrap();
    assert!(validate_model(&scene(-1.), &c).is_err());
    let mut m = scene(1.);
    m.images[0].pose.tvec = scene(2.).images[0].pose.tvec;
    assert!(validate_model(&m, &c).is_err());
    let mut m = scene(1.);
    m.images[0].pose.qvec = [1., 0., 0., 0.];
    assert!(validate_model(&m, &c).is_err());
    let mut m = scene(1.);
    m.images[0].pose.camera_id = 7;
    assert!(validate_model(&m, &c).is_err());
    let mut m = scene(1.);
    m.cameras[0].params[0] += 1.;
    assert!(validate_model(&m, &c).is_err());
    let mut c = c;
    c.sources[0].identity = "different".into();
    assert!(validate_model(&scene(1.), &c).is_err());
}

#[test]
fn lens_scale_transforms_metric_samples_and_counts_each_pair_once() {
    use super::super::insv_scale::lens_ratio;
    use crate::reconstruction::direct_input::{Observation, Point};
    use std::{collections::HashMap, f64::consts::PI};

    const METRES: f64 = 0.5;
    const SIDE: f64 = 1024.;
    // Stable +Z maps to rig +X. Both cameras can see the overlap there.
    let attitude = [[0., 0., 1.], [0., 1., 0.], [-1., 0., 0.]];
    let centres = [-0.5, 0.5].map(|sign| BASELINE.map(|x| x * sign));
    let mut eyes = [0usize, 1].map(|eye| {
        let qvec = if eye == 0 {
            [1., 0., 0., 0.]
        } else {
            [0., 0., 1., 0.]
        };
        let tvec = mul(rotation(qvec), centres[eye]).map(|x| -x / METRES);
        ModelImage {
            pose: PosedImage {
                id: eye as u32 + 1,
                camera_id: eye as u32 + 1,
                name: format!("{}/{}", EYES[eye], NAMES[0]),
                qvec,
                tvec,
            },
            observations: Vec::new(),
        }
    });
    let mut points = Vec::new();
    let mut samples = Vec::new();
    for i in 0..5u32 {
        let (s, c) = ((f64::from(i) - 2.) * 0.4).sin_cos();
        // At these distances using the midpoint in place of the measured
        // optical centre would move the sample beyond the matching radius.
        let depth = 1.6 + 0.2 * f64::from(i);
        let stable = [if i % 2 == 0 { -0.1 } else { 0.1 }, depth * s, depth * c];
        let body = mul(attitude, stable);
        let id = u64::from(i) + 1;
        points.push(Point {
            id,
            xyz: body.map(|x| x / METRES),
            rgb: [1, 2, 3],
            error: 0.2,
            track: vec![(1, i), (2, i), (3, i), (5, i)],
        });
        for (eye, image) in eyes.iter_mut().enumerate() {
            let ray = std::array::from_fn(|k| body[k] - centres[eye][k]);
            if eye == (i % 2) as usize {
                let visible = insta360_stitch::math::normalize(&ray);
                samples.push([mul(transpose(attitude), visible), stable]);
            }
            let [x, y, z] = mul(rotation(image.pose.qvec), ray);
            image.observations.push(Observation {
                x: SIDE + x.atan2(z) * SIDE / PI,
                y: SIDE * 0.5 + y.atan2(x.hypot(z)) * SIDE / PI,
                point: Some(id),
            });
        }
    }
    let by_id: HashMap<_, _> = points.iter().map(|p| (p.id, p)).collect();
    let ratio = |pair: &[ModelImage; 2], observations: &[[[f64; 3]; 2]]| {
        lens_ratio(
            [&pair[0], &pair[1]],
            SIDE,
            attitude,
            BASELINE,
            observations,
            &by_id,
        )
    };
    assert!((ratio(&eyes, &samples).unwrap() - METRES).abs() < 1e-10);
    assert_eq!(ratio(&eyes, &samples[..4]), None);
    let mut duplicate = samples[..4].to_vec();
    duplicate.push(samples[0]);
    assert_eq!(ratio(&eyes, &duplicate), None);
    let pair = [&eyes[0], &eyes[1]];
    assert_eq!(
        lens_ratio(pair, SIDE, transpose(attitude), BASELINE, &samples, &by_id),
        None
    );
    for (length, error) in [(2, 0.2), (4, 2.)] {
        let mut weak = points[0].clone();
        weak.track.truncate(length);
        weak.error = error;
        let mut filtered = by_id.clone();
        filtered.insert(weak.id, &weak);
        assert_eq!(
            lens_ratio(pair, SIDE, attitude, BASELINE, &samples, &filtered),
            None
        );
    }

    // The distance error is small in pixels at these ranges, but contradicts
    // the measured separation. The fixed baseline alone cannot win a vote.
    let mut wrong_depth = samples.clone();
    for sample in &mut wrong_depth {
        sample[1] = sample[1].map(|x| x * 1.25);
    }
    assert_eq!(ratio(&eyes, &wrong_depth), None);
    let mut wrong_separation = eyes.clone();
    wrong_separation[1].pose.tvec = eyes[1].pose.tvec.map(|x| x * 1.5);
    assert_eq!(ratio(&wrong_separation, &samples), None);
    eyes[1].observations.truncate(2);
    assert!((ratio(&eyes, &samples).unwrap() - METRES).abs() < 1e-10);
    eyes[1].observations.truncate(1);
    assert_eq!(ratio(&eyes, &samples), None);
    eyes[1].observations.clear();
    assert_eq!(ratio(&eyes, &samples), None);
}

#[test]
fn recovery_rejects_changed_contents_or_manifest_even_at_the_same_size() {
    let dir = tempfile::tempdir().unwrap();
    let paths = ProjectPaths::existing(uuid::Uuid::new_v4(), dir.path().to_owned());
    let mut rig = checkpoint().insv_rig.unwrap();
    let root = root(&paths, &rig).unwrap();
    let key = "train/erp/front/0/b001_000001.png";
    let file = root.join(key);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"original").unwrap();
    let mut data = project::Manifest {
        review: Default::default(),
        attitudes: Default::default(),
        usable: Default::default(),
        version: 1,
        recording: "recording".into(),
        pinhole: false,
        side: 64,
        frames: BTreeMap::from([(NAMES[0].to_owned(), 1)]),
        files: BTreeMap::from([(key.to_owned(), panorama::fingerprint(&file).unwrap())]),
    };
    let receipt = root.join("manifest.json");
    fs::write(&receipt, serde_json::to_vec(&data).unwrap()).unwrap();
    rig.manifest_sha256 = Some(panorama::fingerprint(&receipt).unwrap());
    let frozen = project::Manifest::open(&paths, &rig).unwrap();
    let cancel = CancellationToken::new();
    assert_eq!(frozen.verify(&root, key, &cancel).unwrap(), file);
    fs::write(&file, b"tampered").unwrap();
    assert!(frozen.verify(&root, key, &cancel).is_err());
    data.frames.insert(NAMES[0].into(), 9);
    let mutated = serde_json::to_vec(&data).unwrap();
    assert_eq!(mutated.len() as u64, fs::metadata(&receipt).unwrap().len());
    fs::write(receipt, mutated).unwrap();
    assert!(project::Manifest::open(&paths, &rig).is_err());
}
