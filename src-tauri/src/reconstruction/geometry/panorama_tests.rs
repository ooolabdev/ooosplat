use super::*;
use crate::reconstruction::{
    colmap_model::ColmapCamera,
    direct_input::{read_model, ModelImage, Observation, Point},
};
use crate::video::panorama::PosedImage;
use image::{Luma, Rgba};
use std::{fs, path::PathBuf};

fn fixture(root: &Path) -> (Model, Vec<View>, BTreeMap<String, u32>) {
    // Same physical plane, independent raw-depth scales. Two strong cameras
    // see the entire grid. The middle one has just 24 local measurements.
    let mut model = Model {
        cameras: vec![ColmapCamera {
            id: 1,
            model_id: 1,
            model: "PINHOLE".into(),
            width: 256,
            height: 256,
            params: vec![128., 128., 128., 128.],
        }],
        images: Vec::new(),
        points: Vec::new(),
    };
    let mut groups = BTreeMap::new();
    fs::create_dir(root.join("depths")).unwrap();
    for (id, cx, raw) in [(1, -0.2, 20000u16), (2, 0.2, 40000), (3, 0., 30000)] {
        let name = format!("{id}.png");
        groups.insert(name.clone(), id);
        Depth::from_pixel(256, 256, Luma([raw]))
            .save(root.join("depths").join(&name))
            .unwrap();
        model.images.push(ModelImage {
            pose: PosedImage {
                id,
                camera_id: 1,
                name,
                qvec: [1., 0., 0., 0.],
                tvec: [-cx, 0., 0.],
            },
            observations: Vec::new(),
        });
    }
    for j in 0..12 {
        for i in 0..12 {
            let id = 1 + i + j * 12;
            let (x, y) = (18. + 20. * i as f64, 18. + 20. * j as f64);
            let mut track = Vec::new();
            for image in &mut model.images {
                if image.pose.id == 3 && (i + 3 * j) % 6 != 0 {
                    continue;
                }
                track.push((image.pose.id, image.observations.len() as u32));
                image.observations.push(Observation {
                    x: x + 64. * image.pose.tvec[0],
                    y,
                    point: Some(id),
                });
            }
            model.points.push(Point {
                id,
                xyz: [(x - 128.) / 64., (y - 128.) / 64., 2.],
                rgb: [0; 3],
                error: 0.,
                track,
            });
        }
    }
    let views = super::super::views(&model).unwrap();
    (model, views, groups)
}

#[test]
fn only_independent_visible_tracks_can_extend_a_weak_face() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (model, views, mut groups) = fixture(root);
    let token = CancellationToken::new();
    let solve = |g: &BTreeMap<String, u32>| {
        calibrate_panorama(&model, &views, root, None, g, None, &token).unwrap()["images/3.png"]
    };
    let weak = solve(&BTreeMap::new());
    assert!(weak.confidence < RELIABLE_CONFIDENCE);
    let strong = solve(&groups);
    assert!(strong.confidence >= RELIABLE_CONFIDENCE, "{strong:?}");
    assert_eq!(strong.erp_parent, None);
    assert_eq!(strong.points, 48);
    assert!((strong.scale - 2. * 65535. / 30000.).abs() < 1e-9);
    for duplicate in [1, 3] {
        groups.insert("2.png".into(), duplicate);
        assert_eq!(solve(&groups), weak);
    }
    groups.insert("2.png".into(), 2);
    // A nearer, smooth occluder at every projected position except local
    // observations. Counting projected tracks without depth would accept it.
    let mut depth = Depth::from_pixel(256, 256, Luma([10000]));
    for o in &model.images[2].observations {
        depth.put_pixel(o.x as u32, o.y as u32, Luma([30000]));
    }
    depth.save(root.join("depths/3.png")).unwrap();
    assert_eq!(solve(&groups), weak);
    token.cancel();
    assert!(matches!(
        calibrate_panorama(&model, &views, root, None, &groups, None, &token),
        Err(crate::error::SplatError::Cancelled)
    ));
}

#[test]
fn missing_depth_never_redefines_coverage_or_supplies_anchors() {
    let root = tempfile::tempdir().unwrap();
    let (mut model, views, groups) = fixture(root.path());
    let token = CancellationToken::new();
    let raster = Raster {
        view: &views[2],
        depth: Depth::from_fn(128, 128, |x, _| Luma([if x < 64 { 30000 } else { 0 }])),
        area: Area::load(None, &views[2], &token).unwrap(),
    };
    let valid: Vec<_> = model
        .points
        .iter()
        .filter_map(|p| raster.sample(p.xyz, None))
        .collect();
    let cal = raster.score(&valid, Some(9));
    assert_eq!(cal.coverage, 0.5);
    assert_eq!(cal.erp_parent, Some(9));
    // A real trajectory can have an untextured sky face or only one track.
    // Duplicating the same world track cannot turn it into local support.
    let repeated = model.images[2].observations[0].clone();
    model.images[2].observations = vec![repeated; 100];
    let result =
        calibrate_panorama(&model, &views, root.path(), None, &groups, None, &token).unwrap();
    assert_eq!(result["images/3.png"].points, 1);
    assert_eq!(result["images/3.png"].confidence, 0.);
    let legacy = super::super::calibrate(&model, &views, root.path(), None, &token).unwrap();
    let ordinary = calibrate_panorama(
        &model,
        &views,
        root.path(),
        None,
        &BTreeMap::new(),
        None,
        &token,
    )
    .unwrap();
    assert_eq!(legacy, ordinary);
}

#[test]
fn coverage_uses_alpha_only_and_rejects_small_or_collinear_support() {
    let root = tempfile::tempdir().unwrap();
    let (_, views, _) = fixture(root.path());
    let view = &views[0];
    let token = CancellationToken::new();
    let path = root.path().join(&view.name);
    image::RgbImage::new(128, 128).save(&path).unwrap();
    let samples = (0..128)
        .map(|i| {
            let u = (f64::from(i % 8) + 0.5) / 16.;
            let v = (f64::from(i / 8) + 0.5) / 16.;
            Sample {
                world: [0.; 3],
                xy: [u * 256., v * 256.],
                uv: [u, v],
                z: 2.,
                raw: 20000,
            }
        })
        .collect::<Vec<_>>();
    let read = || Area::load(Some(root.path()), view, &token).unwrap();
    assert_eq!(read().coverage(&samples), 0.5);
    let half = |width| {
        image::RgbaImage::from_fn(128, 128, |x, _| {
            Rgba([0, 0, 0, if x < width { 255 } else { 0 }])
        })
        .save(&path)
        .unwrap()
    };
    half(64);
    let area = read();
    assert_eq!(area.coverage(&samples), 1.);
    assert!(!area.visible([0.5, 0.1]));
    let mut diagonal = samples.clone();
    for s in &mut diagonal {
        s.uv[0] = s.uv[1] / 2.;
    }
    assert_eq!(area.coverage(&diagonal), 0.);
    half(10);
    assert_eq!(read().coverage(&samples), 0.);
}

#[test]
#[ignore = "read-only frozen rig dataset, sanitized inputs and fresh evidence directory"]
fn frozen_rig_calibration_replay() {
    let path = |key: &str| PathBuf::from(std::env::var_os(key).unwrap());
    let dataset = path("OOOSPLAT_RIG_CAL_DATASET");
    let validity = path("OOOSPLAT_RIG_CAL_MASKS");
    let output = path("OOOSPLAT_RIG_CAL_OUTPUT");
    let model = read_model(&dataset.join("sparse/0")).unwrap();
    let views = super::super::views(&model).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_reader(fs::File::open(dataset.join("inputs-dataset.json")).unwrap())
            .unwrap();
    let mut ids = BTreeMap::new();
    let mut rig = BTreeMap::new();
    for v in &views {
        let parent = manifest[1]["mask_training"]["views"][&v.name]
            .as_str()
            .unwrap();
        let index = ids.len() as u32;
        rig.insert(v.name.clone(), *ids.entry(parent).or_insert(index));
    }
    let token = CancellationToken::new();
    let old: BTreeMap<String, Calibration> =
        serde_json::from_reader(fs::File::open(dataset.join("depth-calibration.json")).unwrap())
            .unwrap();
    let baseline = super::super::calibrate(&model, &views, &dataset, None, &token).unwrap();
    assert_eq!(baseline, old);
    let scene = Scene {
        model: &model,
        views: &views,
        dataset: &dataset,
        erp: None,
        rig: &rig,
        validity: Some(&validity),
        points: model.points.iter().map(|p| (p.id, p.xyz)).collect(),
        cancel: &token,
    };
    let (first, faces) = scene.first_pass().unwrap();
    let mut final_cal = first.clone();
    scene.complete(&faces, &mut final_cal).unwrap();
    fs::create_dir(&output).unwrap();
    for (name, rows) in [("baseline", &old), ("area", &first), ("final", &final_cal)] {
        let reliable = rows
            .values()
            .filter(|c| c.confidence >= RELIABLE_CONFIDENCE)
            .count();
        eprintln!(
            "{name} {reliable}/{} across {} capture times",
            rows.len(),
            ids.len()
        );
        serde_json::to_writer(
            fs::File::create_new(output.join(format!("{name}.json"))).unwrap(),
            rows,
        )
        .unwrap();
    }
}
