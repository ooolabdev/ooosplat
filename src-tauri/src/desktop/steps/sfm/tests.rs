//! Temp-only fixtures. No engine, GPU inventory, component store or network.
use super::*;
use crate::{
    presets::Quality,
    reconstruction::{
        colmap_model::ColmapCamera,
        direct_input::{Model, ModelImage, Observation, Point},
        ReconstructionReport,
    },
    video::panorama::PosedImage,
};
use tempfile::TempDir;

fn args(root: &Path, engine: Option<&str>) -> SfmArgs {
    serde_json::from_value(json!({
        "input": root.join("source"), "output": root.join("result"), "engine": engine,
        "acceptSmallImageWarning": true
    }))
    .unwrap()
}

#[test]
fn optional_engines_are_whole_stage_and_never_ignore_unsupported_options() {
    let root = Path::new("fixture");
    for id in [None, Some("colmap")] {
        let mut a = args(root, id);
        a.step = Some(SfmStep::Features);
        a.quality = Some(Quality::Balanced);
        assert_eq!(Component::requested(&a).unwrap(), None);
        a.engine_args = Some("--max-features 8192".into());
        assert_eq!(
            Component::requested(&a).unwrap_err().code,
            "INVALID_ARGUMENT"
        );
    }
    for id in ["", "instantgs", "FlashSfM"] {
        assert!(Component::requested(&args(root, Some(id))).is_err());
    }
    for (id, component) in [
        ("flashsfm", Component::Flash),
        ("vggt-mu", Component::VggtMu),
    ] {
        let mut a = args(root, Some(id));
        a.engine_args = Some(
            if component == Component::Flash {
                "--max-features 8192"
            } else {
                "--image-size 256"
            }
            .into(),
        );
        assert_eq!(Component::requested(&a).unwrap(), Some(component));
        for step in [SfmStep::Features, SfmStep::Match, SfmStep::Map] {
            a.step = Some(step);
            assert!(Component::requested(&a).is_err());
        }
        a.step = None;
        a.quality = Some(Quality::Balanced);
        assert!(Component::requested(&a).is_err());
        a.quality = None;
        a.matching = Some(Matching::Sequential);
        assert!(Component::requested(&a).is_err());
        a.matching = Some(Matching::Exhaustive);
        assert_eq!(
            Component::requested(&a).is_ok(),
            component == Component::VggtMu
        );
    }
}

fn missing_engines(root: &Path) -> EnginePaths {
    let missing = root.join("missing-engine");
    EnginePaths {
        root: root.to_owned(),
        ffprobe: missing.clone(),
        ffmpeg: missing.clone(),
        colmap: missing.clone(),
        brush: missing,
    }
}

#[tokio::test]
async fn both_entry_points_reject_invalid_requests_before_any_work() {
    let dir = tempfile::tempdir().unwrap();
    let engines = missing_engines(dir.path());
    for id in ["flashsfm", "vggt-mu"] {
        let mut a = args(dir.path(), Some(id));
        a.step = Some(SfmStep::Map);
        assert_eq!(
            preflight_sfm(&engines, &a).await.unwrap_err().code,
            "INVALID_ARGUMENT"
        );
        assert_eq!(
            sfm(&engines, &ProcessManager::new(), a)
                .await
                .unwrap_err()
                .code,
            "INVALID_ARGUMENT"
        );
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[tokio::test]
async fn only_vggt_mu_preflight_requires_a_colmap_executable() {
    let dir = crate::project::test_workspace();
    let engines = missing_engines(dir.path());
    let mut a = args(dir.path(), Some("flashsfm"));
    fs::create_dir(&a.input).unwrap();
    for index in 1..=3 {
        image::RgbImage::new(64, 48)
            .save(a.input.join(format!("{index}.png")))
            .unwrap();
    }
    // An unknown option stops the component parser before any hardware
    // inspection. It must be reached even when COLMAP is absent.
    a.engine_args = Some("--not-an-option".into());
    assert_eq!(
        preflight_sfm(&engines, &a).await.unwrap_err().code,
        "INVALID_ARGUMENT"
    );
    a.engine = Some("vggt-mu".into());
    a.engine_args = None;
    assert!(preflight_sfm(&engines, &a)
        .await
        .unwrap_err()
        .message
        .contains("missing-engine"));
    assert!(!a.output.exists());
}

#[test]
fn admission_and_private_copy_follow_each_recipe_without_changing_sources() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = args(dir.path(), Some("flashsfm"));
    let cancel = CancellationToken::new();
    let inspect = |a: &SfmArgs| Photos::inspect(a, Component::requested(a)?, &cancel);
    let images = a.input.join("images");
    fs::create_dir_all(&images).unwrap();
    let photo = images.join("1.png");
    image::RgbImage::new(64, 48).save(&photo).unwrap();
    let bytes = fs::read(&photo).unwrap();
    fs::write(images.join("2.png"), &bytes).unwrap();
    assert_eq!(inspect(&a).unwrap_err().code, "INSUFFICIENT_IMAGES");
    fs::write(images.join("3.png"), &bytes).unwrap();
    a.accept_small_image_warning = false;
    assert_eq!(inspect(&a).unwrap_err().code, "CONFIRMATION_REQUIRED");
    a.accept_small_image_warning = true;
    fs::write(images.join("extract.log"), "log").unwrap();
    let photos = inspect(&a).unwrap();
    assert!(!a.output.exists());
    fs::create_dir(&a.output).unwrap();
    photos.copy_images(&a.output, &cancel).unwrap();
    assert!(!a.output.join("images/extract.log").exists());
    fs::write(a.output.join("images/1.png"), "changed copy").unwrap();
    assert_eq!(fs::read(&photo).unwrap(), bytes);

    image::GrayImage::new(64, 48).save(&photo).unwrap();
    assert_eq!(inspect(&a).unwrap_err().code, "UNSUPPORTED_INPUT");
    image::RgbaImage::new(64, 48).save(&photo).unwrap();
    assert_eq!(inspect(&a).unwrap_err().code, "UNSUPPORTED_INPUT");
    fs::write(&photo, &bytes).unwrap();
    for i in 4..=32 {
        fs::write(images.join(format!("{i}.png")), &bytes).unwrap();
    }
    a.engine = Some("vggt-mu".into());
    assert_eq!(inspect(&a).unwrap().names.len(), 32);
    fs::write(images.join("33.png"), &bytes).unwrap();
    assert_eq!(inspect(&a).unwrap_err().code, "UNSUPPORTED_INPUT");
    a.engine = Some("flashsfm".into());
    assert_eq!(inspect(&a).unwrap().names.len(), 33);
    fs::create_dir(a.input.join("sparse")).unwrap();
    assert!(inspect(&a).is_err());
}

fn fixture(ids: &[u32], tracks: &[&[u32]]) -> (TempDir, Photos, Model) {
    let dir = tempfile::tempdir().unwrap();
    let directory = dir.path().join("images");
    fs::create_dir(&directory).unwrap();
    fs::create_dir(dir.path().join("adapter")).unwrap();
    fs::write(dir.path().join("adapter/result.json"), b"{}").unwrap();
    let mut images: Vec<_> = ids
        .iter()
        .map(|&id| {
            let name = format!("{id}.png");
            image::RgbImage::new(64, 48)
                .save(directory.join(&name))
                .unwrap();
            ModelImage {
                pose: PosedImage {
                    id,
                    name,
                    camera_id: 7,
                    qvec: [1., 0., 0., 0.],
                    tvec: [id as f64, 2., 3.],
                },
                observations: vec![],
            }
        })
        .collect();
    let points = tracks
        .iter()
        .enumerate()
        .map(|(i, views)| {
            let id = 100 + i as u64;
            let track = views
                .iter()
                .map(|&view| {
                    let image = images
                        .iter_mut()
                        .find(|image| image.pose.id == view)
                        .unwrap();
                    let index = image.observations.len() as u32;
                    image.observations.push(Observation {
                        x: index as f64,
                        y: 0.,
                        point: Some(id),
                    });
                    (view, index)
                })
                .collect();
            Point {
                id,
                xyz: [0., 0., 5.],
                rgb: [100; 3],
                error: 0.5,
                track,
            }
        })
        .collect();
    let photos = Photos {
        directory,
        names: images.iter().map(|i| i.pose.name.clone()).collect(),
        width: 64,
        height: 48,
    };
    let cameras = vec![ColmapCamera {
        id: 7,
        model: "PINHOLE".into(),
        model_id: PINHOLE,
        width: 64,
        height: 48,
        params: vec![50., 50., 32., 24.],
    }];
    (
        dir,
        photos,
        Model {
            cameras,
            images,
            points,
        },
    )
}

fn publish(root: &Path, photos: &Photos, model: &Model, db: Option<&Database>) -> Result<Value> {
    let output = root.join("adapter");
    model.write(&output.join(dataset::MODEL))?;
    selection::publish(root, &output, photos, db, &CancellationToken::new())
}

fn registration(root: &Path) -> Value {
    serde_json::from_slice(&fs::read(root.join("registration.json")).unwrap()).unwrap()
}

#[test]
fn largest_transitive_component_wins_and_singletons_leave_stable_feature_slots() {
    let (dir, photos, mut model) = fixture(
        &[90, 41, 77, 1, 2, 20, 30, 40],
        &[
            &[90],
            &[41, 90],
            &[77, 41],
            &[1, 2],
            &[1, 2],
            &[1, 2],
            &[20],
        ],
    );
    model.images.pop(); // No pose at all for 40. View 30 has only a pose.
    let mut other = model.cameras[0].clone();
    other.id = 8;
    model.cameras.push(other);
    for image in &mut model.images[3..] {
        image.pose.camera_id = 8;
    }
    let root = dir.path();
    let result = publish(root, &photos, &model, None).unwrap();
    let report: ReconstructionReport = serde_json::from_value(result["report"].clone()).unwrap();
    assert_eq!(
        (
            report.input_images,
            report.registered_images,
            report.points_3d
        ),
        (8, 3, 2)
    );
    assert_eq!(report.registered_ratio, 3. / 8.);
    let selected = direct_input::read_model(&root.join(dataset::MODEL)).unwrap();
    assert_eq!(selected.cameras.len(), 1);
    assert_eq!(selected.cameras[0].id, 7);
    assert_eq!(selected.images[0].observations[0].point, None);
    assert_eq!(selected.images[0].observations[1].point, Some(101));
    assert_eq!(selected.points[0].track, vec![(41, 0), (90, 1)]);
    assert_eq!(fs::read_dir(root.join(dataset::MODEL)).unwrap().count(), 3);
    let raw = direct_input::read_model(&root.join("adapter/sparse/0")).unwrap();
    assert_eq!((raw.images.len(), raw.points.len()), (7, 7));
    assert_eq!(raw.images[0].observations[0].point, Some(100));

    let receipt = registration(root);
    assert_eq!(receipt["report"], result["report"]);
    assert_eq!(receipt["selection"]["removedSingletonPoints"], 2);
    assert_eq!(
        receipt["selection"]["components"].as_array().unwrap().len(),
        4
    );
    assert_eq!(receipt["registered"][0]["center"], json!([-90., -2., -3.]));
    assert_eq!(
        receipt["unregistered"],
        json!([
            {"name":"1.png","imageId":1,"reason":"disconnectedComponent"},
            {"name":"2.png","imageId":2,"reason":"disconnectedComponent"},
            {"name":"20.png","imageId":20,"reason":"noMultiViewTracks"},
            {"name":"30.png","imageId":30,"reason":"noMultiViewTracks"},
            {"name":"40.png","imageId":null,"reason":"notRegisteredByEngine"}
        ])
    );
}

#[test]
fn ties_use_point_count_then_smallest_image_id_independent_of_record_order() {
    for reverse in [false, true] {
        let (dir, photos, mut model) = fixture(
            &[90, 80, 3, 4, 1, 2],
            &[&[90, 80], &[80, 90], &[4, 3], &[4, 3], &[1, 2]],
        );
        if reverse {
            model.images.reverse();
            model.points.reverse();
        }
        publish(dir.path(), &photos, &model, None).unwrap();
        let checked = dataset::inspect(dir.path(), &CancellationToken::new()).unwrap();
        assert_eq!(
            checked.views,
            BTreeMap::from([("3.png".into(), 3), ("4.png".into(), 4)])
        );
    }
}

#[test]
fn never_publish_pose_only_or_single_view_evidence() {
    let (dir, photos, model) = fixture(&[1, 2, 3], &[&[1], &[3]]);
    let error = publish(dir.path(), &photos, &model, None).unwrap_err();
    assert_eq!(error.code, "RECONSTRUCTION_FAILED");
    assert_eq!(
        error.details.unwrap()["unregistered"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert!(!dir.path().join("sparse").exists());
    let (dir, photos, model) = fixture(&[1, 2, 3], &[&[1, 2], &[3, 3]]);
    assert!(publish(dir.path(), &photos, &model, None).is_err());
}

#[test]
fn invalid_tracks_or_untrusted_records_cannot_hide_in_a_discarded_component() {
    let corruptions: [fn(&mut Model); 7] = [
        |m| m.images[2].observations[0].point = None,
        |m| m.points[1].track[0].1 = 9,
        |m| m.points[1].track.push((3, 0)),
        |m| {
            m.images[2].observations.clear();
            m.points[1].track.clear();
        },
        |m| m.images[2].pose.name = "unexpected.png".into(),
        |m| m.images[2].pose.qvec = [0.; 4],
        |m| m.points[1].xyz[0] = f64::NAN,
    ];
    for corrupt in corruptions {
        let (dir, photos, mut model) = fixture(&[1, 2, 3], &[&[1, 2], &[3]]);
        corrupt(&mut model);
        assert!(publish(dir.path(), &photos, &model, None).is_err());
        assert!(!dir.path().join("sparse").exists());
        assert!(!dir.path().join("registration.json").exists());
    }
}

#[test]
fn reject_ambiguous_or_trailing_binary_data_and_cancellation() {
    use std::io::Write;
    for extra in [
        "sparse/1",
        "sparse/0/rigs.bin",
        "sparse/0/images.txt",
        "sparse/0/cameras.bin",
    ] {
        let (dir, photos, model) = fixture(&[1, 2], &[&[1, 2]]);
        let root = dir.path();
        let output = root.join("adapter");
        model.write(&output.join(dataset::MODEL)).unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert_eq!(
            selection::publish(root, &output, &photos, None, &cancel)
                .unwrap_err()
                .code,
            "CANCELLED"
        );
        if extra == "sparse/1" {
            fs::create_dir(output.join(extra)).unwrap();
        } else {
            fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(output.join(extra))
                .unwrap()
                .write_all(&[1])
                .unwrap();
        }
        assert!(
            selection::publish(root, &output, &photos, None, &CancellationToken::new()).is_err()
        );
        assert!(!root.join("registration.json").exists());
    }
}

#[test]
fn vggt_mu_uses_the_pinned_shared_pinhole_gpu_recipe() {
    use std::ffi::OsString;
    let args = component::feature_args(Path::new("my database.db"), Path::new("my images"), 4);
    let expected = [
        "feature_extractor",
        "--database_path",
        "my database.db",
        "--image_path",
        "my images",
        "--ImageReader.single_camera",
        "1",
        "--ImageReader.camera_model",
        "PINHOLE",
        "--FeatureExtraction.use_gpu",
        "1",
        "--FeatureExtraction.gpu_index",
        "4",
    ];
    assert_eq!(args, expected.map(OsString::from));
}

fn matched_database(root: &Path, photos: &Photos) -> Database {
    let path = root.join(DATABASE);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE cameras(camera_id INTEGER PRIMARY KEY,model INTEGER,width INTEGER,height INTEGER,params BLOB);
         CREATE TABLE images(image_id INTEGER PRIMARY KEY,name TEXT,camera_id INTEGER);
         CREATE TABLE keypoints(image_id INTEGER PRIMARY KEY,rows INTEGER,cols INTEGER,data BLOB);
         CREATE TABLE descriptors(image_id INTEGER PRIMARY KEY,rows INTEGER,cols INTEGER,data BLOB);
         CREATE TABLE matches(pair_id INTEGER PRIMARY KEY,rows INTEGER,cols INTEGER,data BLOB);
         CREATE TABLE two_view_geometries(pair_id INTEGER PRIMARY KEY,rows INTEGER,cols INTEGER,data BLOB,config INTEGER);
         INSERT INTO images VALUES(1,'1.png',7),(2,'2.png',7),(3,'3.png',7),(4,'4.png',7);
         INSERT INTO keypoints VALUES(1,1,2,zeroblob(8)),(2,1,2,zeroblob(8)),(3,0,2,NULL),(4,1,2,zeroblob(8));
         INSERT INTO descriptors VALUES(1,1,128,zeroblob(128)),(2,1,128,zeroblob(128)),(3,0,128,NULL),(4,1,128,zeroblob(128));
         INSERT INTO matches VALUES(2147483649,1,2,zeroblob(8));
         INSERT INTO two_view_geometries VALUES(2147483649,1,2,zeroblob(8),2);"
    ).unwrap();
    let camera = |fy: f64| {
        [50., fy, 32., 24.]
            .into_iter()
            .flat_map(f64::to_le_bytes)
            .collect::<Vec<_>>()
    };
    db.execute("INSERT INTO cameras VALUES(7,1,64,48,?1)", [camera(0.)])
        .unwrap();
    let read = |model| {
        Database::read(
            direct_input::open_immutable_database(&path).unwrap(),
            photos,
            true,
            model,
            &CancellationToken::new(),
        )
    };
    assert!(read(PINHOLE).is_err());
    db.execute("UPDATE cameras SET params=?1", [camera(50.)])
        .unwrap();
    drop(db);
    assert!(read(SIMPLE_RADIAL).is_err());
    read(PINHOLE).unwrap()
}

#[test]
fn vggt_mu_checks_original_feature_slots_ids_and_explains_missing_images() {
    let (dir, photos, mut model) = fixture(&[1, 2, 3, 4], &[&[1, 2]]);
    model.images.truncate(2);
    let root = dir.path();
    let db = matched_database(root, &photos);
    let before = fs::read(root.join(DATABASE)).unwrap();
    model.images[0].observations[0].x = 10.;
    assert!(publish(root, &photos, &model, Some(&db)).is_err());
    model.images[0].observations[0].x = 0.;
    model.images[0].pose.name = "4.png".into();
    assert!(publish(root, &photos, &model, Some(&db)).is_err());
    model.images[0].pose.name = "1.png".into();
    model.cameras[0].model_id = SIMPLE_RADIAL;
    assert!(publish(root, &photos, &model, Some(&db)).is_err());
    model.cameras[0].model_id = PINHOLE;
    let mut disconnected = model.images[1].clone();
    disconnected.pose.id = 4;
    disconnected.pose.name = "4.png".into();
    model.points[0].track[1].0 = 4;
    std::mem::swap(&mut disconnected, &mut model.images[1]);
    assert!(publish(root, &photos, &model, Some(&db)).is_err());
    model.images[1] = disconnected;
    model.points[0].track[1].0 = 2;
    assert!(!root.join("sparse").exists());
    // A predicted pose without feature rows is not a registered camera,
    // even when the database had features for that image.
    let mut predicted = model.images[0].clone();
    predicted.pose.id = 4;
    predicted.pose.name = "4.png".into();
    predicted.observations.clear();
    model.images.push(predicted);
    publish(root, &photos, &model, Some(&db)).unwrap();
    assert_eq!(
        registration(root)["unregistered"],
        json!([
            {"name":"3.png","imageId":3,"reason":"noFeatures"},
            {"name":"4.png","imageId":4,"reason":"noVerifiedMatches"}
        ])
    );
    assert_eq!(before, fs::read(root.join(DATABASE)).unwrap());
}
