use super::*;
use crate::{
    reconstruction::{
        colmap_model::ColmapCamera,
        direct_input::{Model, ModelImage, Observation},
        geometry::GeometryConfig,
    },
    video::{
        insv::RigView,
        panorama::{self, PosedImage},
    },
};
use image::Rgb;
use std::collections::BTreeMap;

/// Replay an existing INSV integration fixture. Never launch the original
/// generation job, open the source recording, or publish into its project.
#[tokio::test]
#[ignore = "requires a retained isolated INSV full-generation fixture"]
async fn replay_completed_rig_for_delivery_review() {
    let project = PathBuf::from(std::env::var_os("OOOSPLAT_INSV_RIG_PROJECT").unwrap());
    assert!(project.is_absolute());
    let root = project.parent().unwrap().parent().unwrap();
    let receipt: Value =
        serde_json::from_slice(&fs::read(root.join("validation.json")).unwrap()).unwrap();
    let candidate = project.join("final.ply");
    let expected = receipt["sha256"].as_str().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let report = evidence(
        &project,
        &candidate,
        expected,
        tmp.path(),
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(report["splatCount"], receipt["ply"]["splatCount"]);
    assert_eq!(report["sha256"], expected);
    assert_eq!(report["shDegree"], receipt["shDegree"]);
    assert_eq!(report["registeredViews"], 480);
    let images = report["images"].as_array().unwrap();
    assert_eq!(images.len(), VIEW_COUNT);
    let mut cameras = std::collections::HashSet::new();
    for image in images {
        assert!(cameras.insert(image["imageId"].as_u64().unwrap()));
        let bytes = fs::read(tmp.path().join(image["file"].as_str().unwrap())).unwrap();
        assert_eq!(format!("{:x}", Sha256::digest(&bytes)), image["sha256"]);
        let rgb = image::load_from_memory(&bytes).unwrap().into_rgb8();
        assert_eq!(rgb.dimensions(), (1024, 512));
        assert!(image["projectedSplats"].as_u64().unwrap() > 0);
        assert!(image["coveredPixels"].as_u64().unwrap() > 0);
        eprintln!(
            "rig review: view={} projected={} covered={}",
            image["view"], image["projectedSplats"], image["coveredPixels"]
        );
    }
}

struct Fixture {
    temp: tempfile::TempDir,
    project: PathBuf,
    dataset: PathBuf,
    ply: PathBuf,
    hash: String,
    output: PathBuf,
}

fn camera() -> ColmapCamera {
    ColmapCamera {
        id: 1,
        model_id: 1,
        model: "PINHOLE".into(),
        width: 65,
        height: 49,
        params: vec![32., 32., 32.5, 24.5],
    }
}

fn pose(i: u32) -> PosedImage {
    PosedImage {
        id: i + 1,
        camera_id: 1,
        name: format!("frame {i}.png"),
        qvec: [1., 0., 0., 0.],
        tvec: [f64::from(i) * 0.25, 0., 0.],
    }
}

fn write_dataset(dataset: &Path, cameras: Vec<ColmapCamera>, poses: Vec<PosedImage>) {
    let mut images = Vec::new();
    for pose in poses {
        let path = dataset.join("images").join(&pose.name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let c = cameras.iter().find(|c| c.id == pose.camera_id).unwrap();
        RgbImage::from_pixel(
            c.width as u32,
            c.height as u32,
            Rgb([pose.id as u8, 70, 120]),
        )
        .save(&path)
        .unwrap();
        images.push(ModelImage {
            pose,
            observations: vec![Observation {
                x: 1.,
                y: 2.,
                point: None,
            }],
        });
    }
    Model {
        cameras,
        images,
        points: vec![],
    }
    .write(&dataset.join("sparse/0"))
    .unwrap();
}

fn gaussian() -> [f32; 14] {
    [
        0.,
        0.,
        2.,
        0.,
        0.,
        0.,
        0.,
        0.25_f32.ln(),
        0.05_f32.ln(),
        0.02_f32.ln(),
        1.,
        0.,
        0.,
        0.,
    ]
}

// Deliberately shuffle all mandatory properties and reverse the SH channel
// blocks on disk. A fixed stride or positional PLY parser cannot pass.
fn ply(path: &Path, rows: &[[f32; 14]], rest: &[f32]) -> String {
    let names = [
        "x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2", "opacity", "scale_0", "scale_1", "scale_2",
        "rot_0", "rot_1", "rot_2", "rot_3",
    ];
    let order = [3, 10, 6, 0, 7, 13, 4, 1, 2, 9, 5, 8, 11, 12];
    let mut data = format!(
        "ply\nformat binary_little_endian 1.0\nelement vertex {}\n",
        rows.len()
    )
    .into_bytes();
    for i in order {
        writeln!(data, "property float {}", names[i]).unwrap();
    }
    for i in (0..rest.len()).rev() {
        writeln!(data, "property float f_rest_{i}").unwrap();
    }
    writeln!(data, "end_header").unwrap();
    for row in rows {
        for i in order {
            data.extend_from_slice(&row[i].to_le_bytes());
        }
        for value in rest.iter().rev() {
            data.extend_from_slice(&value.to_le_bytes());
        }
    }
    fs::write(path, &data).unwrap();
    format!("{:x}", Sha256::digest(data))
}

impl Fixture {
    fn new(count: u32) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let dataset = project.join("work/brush/dataset");
        write_dataset(&dataset, vec![camera()], (0..count).map(pose).collect());
        let candidate = project.join("work/candidate.ply.tmp");
        let hash = ply(&candidate, &[gaussian()], &[]);
        let output = temp.path().join("review");
        fs::write(
            project.join("state.json"),
            br#"{"inputs":{"referenceImage":"frame 0.png"}}"#,
        )
        .unwrap();
        Self {
            temp,
            project,
            dataset,
            ply: candidate,
            hash,
            output,
        }
    }

    fn review(&self) -> Result<Value> {
        review(
            &self.project,
            &self.ply,
            &self.hash,
            &self.output,
            &CancellationToken::new(),
        )
    }

    fn render(&self, rows: &[[f32; 14]], rest: &[f32]) -> RgbImage {
        let sha = ply(&self.ply, rows, rest);
        let view = cameras::View::new(pose(0), &camera()).unwrap();
        splats::render(&self.ply, &sha, &view, &CancellationToken::new())
            .unwrap()
            .unwrap()
            .image
    }
}

#[tokio::test]
async fn ordinary_views_are_registered_diverse_and_source_aligned() {
    let f = Fixture::new(5);
    fs::create_dir(&f.output).unwrap();
    let result = evidence(
        &f.project,
        &f.ply,
        &f.hash,
        &f.output,
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(result["sha256"], f.hash);
    assert_eq!(result["shDegree"], 0);
    let views = result["images"].as_array().unwrap();
    assert_eq!(views.len(), 3);
    for (entry, i) in views.iter().zip([0_u32, 4, 2]) {
        assert_eq!(entry["view"], pose(i).name);
        assert_eq!(
            entry["sourceSha256"],
            panorama::fingerprint(&f.dataset.join("images").join(pose(i).name)).unwrap()
        );
        let file = Path::new(entry["file"].as_str().unwrap());
        assert_eq!(file.components().count(), 1);
        let file = f.output.join(file);
        assert_eq!(entry["sha256"], panorama::fingerprint(&file).unwrap());
        let image = image::open(file).unwrap().into_rgb8();
        assert_eq!(image.dimensions(), (130, 49));
        assert_eq!(image.get_pixel(32, 24).0, [i as u8 + 1, 70, 120]);
        // At the Gaussian mean sigmoid(0) * (0.5 + SH0*0) = 0.25.
        assert_eq!(image.get_pixel(65 + 32 + 4 * i, 24).0, [64; 3]);
        assert_eq!(entry["projectedSplats"], 1);
        assert!(entry["coveredPixels"].as_u64().unwrap() > 20);
    }
    assert_eq!(panorama::fingerprint(&f.ply).unwrap(), f.hash);
    assert_eq!(fs::read_dir(&f.output).unwrap().count(), 3);
}

#[test]
fn two_lenses_five_faces_use_the_actual_prepared_training_set() {
    let mut f = Fixture::new(3);
    let relative = "work/brush/geometry/dataset";
    let root = f.project.join(relative);
    let mut poses = Vec::new();
    let mut cameras = Vec::new();
    for (eye, name) in ["front", "back"].into_iter().enumerate() {
        let id = eye as u32 + 1;
        cameras.push(ColmapCamera {
            id,
            width: 64,
            height: 64,
            params: RigView::Pinhole(0).intrinsics(64).unwrap().to_vec(),
            ..camera()
        });
        for face in 0..5 {
            let rotation = panorama::transpose(RigView::Pinhole(face).to_rig(eye).unwrap());
            for sample in 0..3 {
                poses.push(PosedImage {
                    id: poses.len() as u32 + 1,
                    camera_id: id,
                    name: format!("erp/{name}/{face}/b{sample}.png"),
                    qvec: panorama::quaternion(rotation),
                    tvec: panorama::mul(rotation, [sample as f64 * 0.1, 0., eye as f64 * 0.03]),
                });
            }
        }
    }
    let files = poses
        .iter()
        .map(|p| format!("images/{}", p.name))
        .chain(
            [
                "sparse/0/cameras.bin",
                "sparse/0/images.bin",
                "sparse/0/points3D.bin",
            ]
            .map(str::to_owned),
        )
        .collect::<Vec<_>>();
    write_dataset(&root, cameras, poses);
    let hashes: BTreeMap<_, _> = files
        .iter()
        .map(|p| {
            (
                format!("{relative}/{p}"),
                panorama::fingerprint(&root.join(p)).unwrap(),
            )
        })
        .collect();
    let state = json!({
        "inputs":{"referenceImage":"erp/front/0/b0.png"}, "videoProjection":"equirectangular",
        "brushTraining":{"geometry":{
            "effective":GeometryConfig::default(), "device":{"kind":"cpu"},
            "prepared":{"datasetRelative":relative, "version":1, "maxResolution":64, "baseIdentity":"test", "files":hashes}
        }}
    });
    fs::write(
        f.project.join("state.json"),
        serde_json::to_vec(&state).unwrap(),
    )
    .unwrap();
    let mut points = Vec::new();
    for axis in 0..3 {
        for sign in [-2., 2.] {
            let mut g = gaussian();
            g[..3].fill(0.);
            g[axis] = sign;
            points.push(g);
        }
    }
    f.hash = ply(&f.ply, &points, &[]);
    let result = f.review().unwrap();
    assert_eq!(result["registeredViews"], 30);
    let views = result["images"].as_array().unwrap();
    assert_eq!(views[0]["view"], "erp/front/0/b0.png");
    assert!(views[1]["view"]
        .as_str()
        .unwrap()
        .starts_with("erp/back/0/"));
    assert!(!views[2]["view"].as_str().unwrap().contains("/0/"));
    for view in views {
        let image = image::open(f.output.join(view["file"].as_str().unwrap()))
            .unwrap()
            .into_rgb8();
        assert_eq!(
            image.get_pixel(0, 0).0[0],
            view["imageId"].as_u64().unwrap() as u8
        );
        assert!(view["coveredPixels"].as_u64().unwrap() > 0);
    }
    // A still-valid base dataset must not hide damaged geometry inputs.
    fs::copy(
        root.join("images/erp/front/0/b1.png"),
        root.join("images/erp/front/0/b0.png"),
    )
    .unwrap();
    f.output = f.temp.path().join("second");
    assert!(f.review().is_err());
    assert!(!f.output.exists());
}

#[test]
fn rotation_and_depth_order_determine_footprints_and_occlusion() {
    let f = Fixture::new(3);
    let mut g = gaussian();
    let horizontal = f.render(&[g], &[]);
    assert!(horizontal.get_pixel(36, 24).0[0] > 30);
    assert_eq!(horizontal.get_pixel(32, 28).0, [0; 3]);
    let q = std::f32::consts::FRAC_1_SQRT_2;
    g[10..14].copy_from_slice(&[q, 0., 0., q]);
    let vertical = f.render(&[g], &[]);
    assert!(vertical.get_pixel(32, 28).0[0] > 30);
    assert_eq!(vertical.get_pixel(36, 24).0, [0; 3]);

    let mut near = gaussian();
    let mut far = gaussian();
    near[3..6].copy_from_slice(&[1.772454, -1.772454, -1.772454]);
    far[3..6].copy_from_slice(&[-1.772454, -1.772454, 1.772454]);
    far[2] = 4.;
    let image = f.render(&[far, near], &[]);
    assert_eq!(image, f.render(&[near, far], &[]));
    let [red, green, blue] = image.get_pixel(32, 24).0;
    assert!(red.abs_diff(128) <= 1 && green == 0 && blue == 64);
}

#[test]
fn all_sh_degrees_use_world_direction_and_channel_major_layout() {
    let f = Fixture::new(3);
    for (n, term, expected) in [(3, 1, 126_u8), (8, 5, 144), (15, 11, 159)] {
        let mut rest = vec![0.; 3 * n];
        rest[n + term] = 1.;
        let image = f.render(&[gaussian()], &rest);
        let [r, g, b] = image.get_pixel(32, 24).0;
        assert_eq!((r, b), (64, 64));
        assert!(g.abs_diff(expected) <= 1);
    }
    let mut rotated = pose(0);
    let q = std::f64::consts::FRAC_1_SQRT_2;
    rotated.qvec = [q, 0., q, 0.];
    let view = cameras::View::new(rotated, &camera()).unwrap();
    let mut g = gaussian();
    g[..3].copy_from_slice(&[-2., 0., 0.]);
    let mut rest = [0.; 9];
    rest[2] = 1.; // -C1*x in the red channel, camera looks along world -X.
    let sha = ply(&f.ply, &[g], &rest);
    let render = splats::render(&f.ply, &sha, &view, &CancellationToken::new())
        .unwrap()
        .unwrap();
    assert_eq!(render.image.get_pixel(32, 24).0, [126, 64, 64]);
}

#[test]
fn last_record_and_offscreen_ellipses_contribute_without_sampling() {
    let f = Fixture::new(3);
    let mut hidden = gaussian();
    hidden[2] = -1.;
    let mut rows = vec![hidden; 20_000]; // More than one buffered PLY chunk.
    let mut g = gaussian();
    g[0] = -2.125; // Center at -1.5 px, two pixels left of the first sample.
    rows.push(g);
    let image = f.render(&rows, &[]);
    assert!(image.get_pixel(0, 24).0[0] > 40);
    assert_eq!(image.get_pixel(32, 24).0, [0; 3]);
}

#[test]
fn empty_extreme_gets_another_real_view_without_reusing_an_image() {
    let f = Fixture::new(7);
    let mut poses = (0..7).map(pose).collect::<Vec<_>>();
    poses[6].tvec = [100., 0., 0.];
    write_dataset(&f.dataset, vec![camera()], poses);
    let result = f.review().unwrap();
    assert_eq!(result["skippedEmptyViews"], 1);
    let views = result["images"].as_array().unwrap();
    assert_eq!(views.len(), 3);
    assert!(views.iter().all(|v| v["imageId"] != 7));
}

#[test]
fn raw_source_alpha_is_composited_before_resizing_and_mismatches_fail() {
    let f = Fixture::new(3);
    let path = f.dataset.join("images/frame 0.png");
    image::RgbaImage::from_pixel(65, 49, image::Rgba([200, 0, 100, 128]))
        .save(&path)
        .unwrap();
    let token = CancellationToken::new();
    let dataset = dataset::Dataset::load(&f.project, &token).unwrap();
    let (source, _) = dataset.source(&dataset.views[0], &token).unwrap();
    assert_eq!(source.get_pixel(0, 0).0, [100, 0, 50]);
    RgbImage::new(49, 65).save(&path).unwrap();
    assert!(f.review().is_err());
    assert!(!f.output.exists());
}

#[test]
fn full_opencv_jacobian_matches_numerical_projection_with_a_rotated_pose() {
    let mut camera = camera();
    camera.model_id = 6;
    camera.params = vec![
        36., 35., 28.5, 22.5, 0.1, -0.01, 0.02, -0.03, 0.015, 0.01, -0.02, 0.025,
    ];
    let mut image = pose(1);
    let q = std::f64::consts::FRAC_1_SQRT_2;
    image.qvec = [q, 0., q, 0.];
    let view = cameras::View::new(image, &camera).unwrap();
    let world = [-2., 0.25, 0.1];
    let (pixel, jacobian) = view.project(view.pose.camera_point(world)).unwrap();
    assert!(pixel[0] > 28.5 && pixel[1] > 22.5);
    for axis in 0..3 {
        let mut offset = world;
        offset[axis] += 1e-6;
        let (other, _) = view.project(view.pose.camera_point(offset)).unwrap();
        for row in 0..2 {
            assert!(((other[row] - pixel[row]) / 1e-6 - jacobian[row][axis]).abs() < 0.0001);
        }
    }
}

#[test]
fn jpeg_uses_scaled_intrinsics_and_the_ordinary_camera_receipt() {
    let f = Fixture::new(3);
    let mut poses = (0..3).map(pose).collect::<Vec<_>>();
    poses[0].name = "photo.jpg".into();
    let camera = ColmapCamera {
        width: 1301,
        height: 65,
        params: vec![1000., 995., 633.25, 32.6],
        ..camera()
    };
    write_dataset(&f.dataset, vec![camera.clone()], poses.clone());
    let mut files = Vec::new();
    for path in [
        "sparse/0/cameras.bin",
        "sparse/0/images.bin",
        "images/photo.jpg",
        "images/frame 1.png",
        "images/frame 2.png",
    ] {
        let file = f.dataset.join(path);
        let meta = file.metadata().unwrap();
        files.push(json!({
            "relativePath":format!("work/brush/dataset/{path}"), "fileSize":meta.len(),
            "modifiedNanos":meta.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos(),
            "sha256":path.starts_with("sparse/").then(|| panorama::fingerprint(&file).unwrap())
        }));
    }
    let state = json!({"inputs":{"referenceImage":"photo.jpg"},
    "artifactManifests":{"version":1,"entries":{"trainingDataset":{
        "upstreamIdentity":"registered", "expectedCount":3, "files":files
    }}}});
    fs::write(
        f.project.join("state.json"),
        serde_json::to_vec(&state).unwrap(),
    )
    .unwrap();
    let token = CancellationToken::new();
    let mut data = dataset::Dataset::load(&f.project, &token).unwrap();
    let first = data.next_view(&[], 0, &token).unwrap().unwrap();
    assert_eq!(first.pose.name, "photo.jpg");
    let (rgb, _) = data.source(&first, &token).unwrap();
    assert_eq!(rgb.dimensions(), (1280, 64));
    let c = first.pose.camera;
    assert!((c.fx - 1000. * 1280. / 1301.).abs() < 1e-10);
    assert!((c.cy - 32.6 * 64. / 65.).abs() < 1e-10);

    // Same file size, valid camera records, different extrinsics.
    poses[0].tvec = [10., 0., 0.];
    write_dataset(&f.dataset, vec![camera], poses);
    assert!(matches!(dataset::Dataset::load(&f.project, &token),
        Err(SplatError::Process(s)) if s.starts_with("ARTIFACT_INVALID")));
}

#[test]
fn text_colmap_accepts_nested_relative_names_and_skips_observations() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("work/brush/dataset");
    let model = root.join("sparse/0");
    fs::create_dir_all(&model).unwrap();
    fs::create_dir_all(root.join("images/group")).unwrap();
    fs::write(
        model.join("cameras.txt"),
        "1 SIMPLE_RADIAL 65 49 32 32.5 24.5 0.1\n",
    )
    .unwrap();
    let mut poses = String::new();
    for i in 1..=3 {
        poses.push_str(&format!(
            "{i} 1 0 0 0 0.{i} 0 0 1 group/a {i}.png\n0 0 -1\n"
        ));
        RgbImage::from_pixel(65, 49, Rgb([i, 1, 0]))
            .save(root.join(format!("images/group/a {i}.png")))
            .unwrap();
    }
    fs::write(model.join("images.txt"), poses).unwrap();
    let token = CancellationToken::new();
    let dataset = dataset::Dataset::load(temp.path(), &token).unwrap();
    assert_eq!(dataset.views.len(), 3);
    assert_eq!(dataset.views[0].pose.name, "group/a 1.png");
    assert_eq!(
        dataset
            .source(&dataset.views[2], &token)
            .unwrap()
            .0
            .get_pixel(0, 0)
            .0,
        [3, 1, 0]
    );
}

#[test]
fn repeated_pixels_or_repeated_poses_cannot_supply_extra_evidence() {
    let f = Fixture::new(2);
    assert!(matches!(f.review(), Err(SplatError::Process(s)) if s == TOO_FEW));
    let f = Fixture::new(3);
    let images = f.dataset.join("images");
    fs::copy(images.join("frame 1.png"), images.join("frame 2.png")).unwrap();
    assert!(matches!(f.review(), Err(SplatError::Process(s)) if s == TOO_FEW));
    let mut poses: Vec<_> = (0..3).map(pose).collect();
    poses[1].tvec = poses[0].tvec;
    poses[1].qvec = [-1., 0., 0., 0.]; // Same rotation with the opposite quaternion sign.
    write_dataset(&f.dataset, vec![camera()], poses);
    assert!(matches!(f.review(), Err(SplatError::Process(s)) if s == TOO_FEW));
    assert!(!f.output.exists());
}

#[test]
fn behind_camera_or_transparent_only_is_not_a_successful_render() {
    let mut f = Fixture::new(3);
    let mut hidden = gaussian();
    hidden[2] = -2.;
    let mut transparent = gaussian();
    transparent[6] = -100.;
    f.hash = ply(&f.ply, &[hidden, transparent], &[]);
    assert!(matches!(f.review(), Err(SplatError::Process(s)) if s == TOO_FEW));
    assert!(!f.output.exists());
}

#[test]
fn wrong_hash_corrupt_payload_and_replaced_file_fail_before_any_output() {
    let f = Fixture::new(3);
    let token = CancellationToken::new();
    for bad in ["", "not a digest", &"a".repeat(64)] {
        assert!(matches!(review(&f.project, &f.ply, bad, &f.output, &token),
            Err(SplatError::Process(s)) if s == BAD_PLY));
    }
    let mut changed = gaussian();
    changed[3] = 1.;
    ply(&f.ply, &[changed], &[]);
    let view = cameras::View::new(pose(0), &camera()).unwrap();
    assert!(matches!(splats::render(&f.ply, &f.hash, &view, &token),
        Err(SplatError::Process(s)) if s == BAD_PLY));
    changed[10] = 0.;
    let hash = ply(&f.ply, &[changed], &[]);
    assert!(review(&f.project, &f.ply, &hash, &f.output, &token).is_err());
    changed[10] = 1.;
    changed[0] = f32::NAN;
    let hash = ply(&f.ply, &[changed], &[]);
    assert!(review(&f.project, &f.ply, &hash, &f.output, &token).is_err());
    let bytes = fs::read(&f.ply).unwrap();
    fs::write(&f.ply, &bytes[..bytes.len() - 1]).unwrap();
    assert!(f.review().is_err());
    assert!(!f.output.exists());
}

#[tokio::test]
async fn cancelled_review_and_uncontrolled_output_never_overwrite_files() {
    let f = Fixture::new(3);
    let token = CancellationToken::new();
    token.cancel();
    assert!(matches!(
        evidence(&f.project, &f.ply, &f.hash, &f.output, token).await,
        Err(SplatError::Cancelled)
    ));
    assert!(!f.output.exists());
    let token = CancellationToken::new();
    let inside = f.project.join("work/review");
    assert!(review(&f.project, &f.ply, &f.hash, &inside, &token).is_err());
    assert!(!inside.exists());
    fs::create_dir(&f.output).unwrap();
    let existing = f.output.join("review-01.png");
    fs::write(&existing, b"preserve this").unwrap();
    assert!(f.review().is_err());
    assert_eq!(fs::read(existing).unwrap(), b"preserve this");
    assert_eq!(fs::read_dir(&f.output).unwrap().count(), 1);
}

#[test]
fn rejects_escaping_names_and_truncated_observation_lists() {
    for name in [
        "../outside.png",
        "frame/../outside.png",
        "/absolute.png",
        "D:/x.png",
        r"..\outside.png",
    ] {
        let mut p = pose(0);
        p.name = name.into();
        assert!(cameras::View::new(p, &camera()).is_err());
    }
    let f = Fixture::new(3);
    let path = f.dataset.join("sparse/0/images.bin");
    let bytes = fs::read(&path).unwrap();
    fs::write(path, &bytes[..bytes.len() - 1]).unwrap();
    assert!(f.review().is_err());
    assert!(!f.output.exists());
}

#[cfg(unix)]
#[test]
fn redirected_input_or_output_is_rejected_even_within_the_same_volume() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new(3);
    let dest = f.temp.path().join("existing");
    fs::create_dir(&dest).unwrap();
    symlink(&dest, &f.output).unwrap();
    assert!(f.review().is_err());
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
    fs::remove_file(&f.output).unwrap();
    let path = f.dataset.join("images/frame 0.png");
    let original = f.project.join("other.png");
    fs::rename(&path, &original).unwrap();
    symlink(&original, path).unwrap();
    assert!(f.review().is_err());
    assert!(!f.output.exists());
}
