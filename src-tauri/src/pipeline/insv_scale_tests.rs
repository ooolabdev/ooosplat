use super::*;
use crate::{
    reconstruction::{colmap_model::ColmapCamera, direct_input::Observation},
    video::panorama::PosedImage,
};

fn scene() -> (Model, Vec<Stereo>) {
    scene_with_spacing(0.3)
}

fn scene_with_spacing(spacing: f64) -> (Model, Vec<Stereo>) {
    let mut points = Vec::new();
    let mut observations = Vec::new();
    let mut samples = Vec::new();
    for i in 0..5u32 {
        let angle = (f64::from(i) - 2.) * spacing;
        let ray = [angle.sin(), 0., angle.cos()];
        let depth = 2.0 + f64::from(i);
        let id = u64::from(i) + 1;
        points.push(Point {
            id,
            xyz: [1. + depth * ray[0], 0., depth * ray[2]],
            rgb: [1, 2, 3],
            error: 0.2,
            track: (1..=6).map(|image| (image, i)).collect(),
        });
        observations.push(Observation {
            x: (angle / std::f64::consts::TAU + 0.5) * 2048.,
            y: 512.,
            point: Some(id),
        });
        samples.push([ray, ray.map(|v| v * depth * 0.5)]);
    }
    let images = (1..=6)
        .map(|id| ModelImage {
            pose: PosedImage {
                id,
                camera_id: 1,
                name: format!("view{id}.jpg"),
                qvec: [1., 0., 0., 0.],
                tvec: [-1., 0., 0.],
            },
            observations: observations.clone(),
        })
        .collect();
    let cameras = vec![ColmapCamera {
        id: 1,
        model_id: 17,
        model: "EQUIRECTANGULAR".into(),
        width: 2048,
        height: 1024,
        params: vec![1024., 512.],
    }];
    (
        Model {
            cameras,
            images,
            points,
        },
        samples,
    )
}

#[test]
fn co_axial_registered_depth_requires_unique_observations_and_points() {
    let (mut model, samples) = scene();
    let points = model.points.iter().map(|p| (p.id, p)).collect();
    let view = &mut model.images[0];
    let ratio =
        |view: &ModelImage, samples: &[Stereo]| frame_ratio(view, [2048., 1024.], samples, &points);
    assert!((ratio(view, &samples).unwrap() - 0.5).abs() < 1e-9);
    assert_eq!(ratio(view, &[samples[0]; 8]), None);
    let mut alias = view.observations[0].clone();
    alias.point = Some(2);
    view.observations.push(alias);
    assert_eq!(ratio(view, &samples), None);
    view.observations.pop();
    view.pose.qvec = [0., 1., 0., 0.];
    assert_eq!(ratio(view, &samples), None);
    let (cluster, samples) = scene_with_spacing(0.02);
    let points = cluster.points.iter().map(|p| (p.id, p)).collect();
    assert_eq!(
        frame_ratio(&cluster.images[0], [2048., 1024.], &samples, &points),
        None
    );
}

#[test]
fn scale_needs_agreement_with_independent_frames() {
    assert_eq!(across_frames(&[0.25; 6]), Some(0.25));
    assert_eq!(across_frames(&[0.25; 5]), None);
    assert_eq!(across_frames(&[1., 1., 2., 1., 1., 2.]), None);
    assert_eq!(across_frames(&[1., 1., 1., 2., 2., 2.]), None);
    assert_eq!(across_frames(&[0., -1., f64::NAN, 0., 1., 1.]), None);
}

#[test]
fn resolve_freezes_relative_or_rescales_points_and_camera_centres_once() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = ProjectPaths::existing(uuid::Uuid::nil(), tmp.path().to_owned());
    std::fs::create_dir_all(&paths.colmap).unwrap();
    let visual = paths.colmap.join("authoritative");
    let (model, samples) = scene();
    model.validate().unwrap();
    model.write(&visual).unwrap();
    let identity = super::super::gps_runner::model_identity(&visual).unwrap();
    let sidecar = paths.work.join("insv-stereo.json");
    let names: Vec<_> = model
        .images
        .iter()
        .map(|v| (v.pose.name.clone(), u64::from(v.pose.id)))
        .collect();
    let batch = |key: &str| vec![(sidecar.clone(), key.to_string(), names.clone())];
    let cancel = CancellationToken::new();
    let run = |key: &str| resolve(&visual, &paths, batch(key), &cancel).unwrap();
    assert_eq!(run("first"), None);
    let relative = InsvScale {
        key: binding_key(&visual, &batch("first")).unwrap(),
        output: None,
    };
    let bound = |source: &str, stamp: &InsvScale| {
        check_binding(&paths.project, &visual, &batch(source), stamp)
    };
    assert_eq!(bound("first", &relative).unwrap(), visual);
    let write = |key: &str| {
        let frames: BTreeMap<_, _> = (1..=6).map(|i| (i, &samples)).collect();
        let data = serde_json::json!({"version":1,"identity":key,"samples":frames});
        std::fs::write(&sidecar, serde_json::to_vec(&data).unwrap()).unwrap();
    };
    write("first");
    assert_eq!(run("first"), None);
    assert_eq!(run("mismatch"), None);
    write("second");
    let scaled = run("second").unwrap();
    assert_ne!(scaled, visual);
    assert_eq!(run("second"), Some(scaled.clone()));
    let binding = InsvScale {
        key: binding_key(&visual, &batch("second")).unwrap(),
        output: Some(super::super::gps_runner::model_identity(&scaled).unwrap()),
    };
    assert_eq!(bound("second", &binding).unwrap(), scaled);
    assert!(bound("changed", &binding).is_err());
    let mut wrong = binding.clone();
    wrong.key = relative.key.clone();
    assert!(bound("second", &wrong).is_err());
    wrong.key = binding.key.clone();
    wrong.output = Some(identity.clone());
    assert!(bound("second", &wrong).is_err());
    wrong.output = None;
    assert!(bound("second", &wrong).is_err());
    let output = read_model(&scaled).unwrap();
    assert_eq!(output.cameras, model.cameras);
    for (a, b) in output.images.iter().zip(&model.images) {
        assert_eq!(a.pose.qvec, b.pose.qvec);
        assert!((gps::center(&a.pose)[0] - 0.5).abs() < 1e-9);
    }
    for (a, b) in output.points.iter().zip(&model.points) {
        for i in 0..3 {
            assert!((a.xyz[i] - b.xyz[i] * 0.5).abs() < 1e-9);
        }
    }
    assert_eq!(
        super::super::gps_runner::model_identity(&visual).unwrap(),
        identity
    );
    std::fs::write(scaled.join("points3D.bin"), b"corrupt").unwrap();
    assert!(bound("second", &binding).is_err());
    assert!(resolve(&visual, &paths, batch("second"), &cancel).is_err());
}

fn checkpoint_fixture(paths: &ProjectPaths) -> (InputCheckpoint, PathBuf) {
    let visual = paths.colmap.join("authoritative");
    let (model, samples) = scene();
    model.write(&visual).unwrap();
    let request = GenerationInputs::Materials {
        items: vec![serde_json::from_value(serde_json::json!({
            "id":"a", "source":{"kind":"video","path":"a.insv"}
        }))
        .unwrap()],
    };
    let mut checkpoint = InputCheckpoint::new(request);
    let records: Vec<_> = model
        .images
        .iter()
        .map(|v| {
            serde_json::json!({
                "preparedName":v.pose.name, "sourceIndex":v.pose.id,
                "batchId":"a","sourceName":"a.insv"
            })
        })
        .collect();
    checkpoint.sources.push(
        serde_json::from_value(serde_json::json!({
            "id":"a", "identity":"original", "projection":"equirectangular",
            "names":[], "originals":[], "panoramaRecords":records
        }))
        .unwrap(),
    );
    let rows = batches(&paths.work, &checkpoint);
    let sidecar = &rows[0].0;
    std::fs::create_dir_all(sidecar.parent().unwrap()).unwrap();
    let by_frame: BTreeMap<_, _> = (1..=6).map(|i| (i, &samples)).collect();
    let data = serde_json::json!({"version":1,"identity":"original","samples":by_frame});
    std::fs::write(sidecar, serde_json::to_vec(&data).unwrap()).unwrap();
    let receipt = stereo_receipt(&paths.project, sidecar).unwrap();
    checkpoint.insv_stereo.insert("original".into(), receipt);
    (checkpoint, sidecar.clone())
}

#[tokio::test]
async fn changed_sidecar_freezes_relative_and_restart_requires_its_exact_stamp() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = ProjectPaths::existing(uuid::Uuid::nil(), tmp.path().to_owned());
    let visual = paths.colmap.join("authoritative");
    let (mut checkpoint, sidecar) = checkpoint_fixture(&paths);
    let legacy = checkpoint.clone();
    let original = std::fs::read(&sidecar).unwrap();
    // Equally valid data with different bytes is no longer the frozen receipt.
    let mut changed = original.clone();
    changed.push(b' ');
    std::fs::write(&sidecar, changed).unwrap();
    assert_eq!(
        effective_model(&paths, &mut checkpoint, &visual, CancellationToken::new())
            .await
            .unwrap(),
        None
    );
    let mut reloaded: InputCheckpoint =
        serde_json::from_slice(&serde_json::to_vec(&checkpoint).unwrap()).unwrap();
    let binding = reloaded.insv_scale.as_ref().unwrap();
    assert_eq!(binding.output, None);
    let stamp = paths
        .colmap
        .join(format!("insv-v1-{}", binding.key))
        .join("identity");
    assert_eq!(std::fs::read_to_string(&stamp).unwrap(), "relative");
    std::fs::write(&sidecar, original).unwrap();
    assert_eq!(recorded_model(&paths.project, &reloaded).unwrap(), visual);
    assert_eq!(
        effective_model(&paths, &mut reloaded, &visual, CancellationToken::new())
            .await
            .unwrap(),
        None
    );
    std::fs::write(&stamp, b"relative\n").unwrap();
    assert!(recorded_model(&paths.project, &reloaded).is_err());
    std::fs::rename(&stamp, stamp.with_extension("old")).unwrap();
    assert!(recorded_model(&paths.project, &reloaded).is_err());
    assert!(
        effective_model(&paths, &mut reloaded, &visual, CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(recorded_model(&paths.project, &legacy).unwrap(), visual);
}

#[tokio::test]
async fn recorded_model_keeps_scale_across_restart_without_the_disposable_sidecar() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = ProjectPaths::existing(uuid::Uuid::nil(), tmp.path().to_owned());
    let visual = paths.colmap.join("authoritative");
    let (mut checkpoint, sidecar) = checkpoint_fixture(&paths);
    let recorded = |c: &InputCheckpoint| recorded_model(&paths.project, c);
    assert_eq!(recorded(&checkpoint).unwrap(), visual);
    let scaled = effective_model(&paths, &mut checkpoint, &visual, CancellationToken::new())
        .await
        .unwrap()
        .unwrap();
    assert_ne!(scaled, visual);
    let reloaded: InputCheckpoint =
        serde_json::from_slice(&serde_json::to_vec(&checkpoint).unwrap()).unwrap();
    std::fs::rename(&sidecar, sidecar.with_extension("old")).unwrap();
    assert_eq!(recorded(&reloaded).unwrap(), scaled);
    let mut changed = reloaded.clone();
    changed.sources[0].identity.push('!');
    assert!(recorded(&changed).is_err());
    let mut changed = reloaded.clone();
    changed.sources[0].panorama_records[0].source_index += 1;
    assert!(recorded(&changed).is_err());
    let mut changed = reloaded.clone();
    changed.sources[0].panorama_records[0].prepared_name = "other.jpg".into();
    assert!(recorded(&changed).is_err());
    std::fs::write(visual.join("images.bin"), b"changed").unwrap();
    assert!(recorded(&reloaded).is_err());
}
