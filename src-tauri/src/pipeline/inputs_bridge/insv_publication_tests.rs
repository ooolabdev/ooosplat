use super::*;
use crate::{
    pipeline::inputs::InsvRig,
    reconstruction::{
        colmap_model::ColmapCamera,
        direct_input::{Model, ModelImage, Observation, Point},
    },
    video::panorama::PosedImage,
};
use serde_json::json;
use std::{fs, path::Path};

const CENTRE: [f64; 3] = [0.002, -0.001, -0.032];
const NAMES: [&str; 3] = ["first.png", "second.png", "unregistered.png"];

fn bytes(values: &[f64]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn fixture(root: &Path) -> (ColmapInput, InputCheckpoint) {
    let mut checkpoint = InputCheckpoint::new(
        serde_json::from_value(json!({"mode":"materials","items":[{
            "id":"take","identity":"clip","source":{"kind":"video","path":"a.insv"}
        }]}))
        .unwrap(),
    );
    checkpoint.insv_rig = Some(InsvRig {
        version: 1,
        pinhole: false,
        rear_center_m: CENTRE,
        generation: uuid::Uuid::new_v4(),
        manifest_sha256: None,
    });
    checkpoint.sources.push(
        serde_json::from_value(json!({
            "id":"take","identity":"clip","projection":"equirectangular",
            "cameraIds":[19,3],"workingDimensions":[128,64],"names":NAMES,"originals":["a.insv"]
        }))
        .unwrap(),
    );
    let input = ColmapInput {
        model: root.join("model"),
        images: root.join("images"),
        database: Some(root.join("database.db")),
        identity: None,
        masks: None,
    };
    let db = Connection::open(input.database.as_ref().unwrap()).unwrap();
    db.execute_batch(
        "CREATE TABLE cameras(camera_id INTEGER PRIMARY KEY,model INTEGER,width INTEGER,height INTEGER,params BLOB,prior_focal_length INTEGER);
         CREATE TABLE rigs(rig_id INTEGER PRIMARY KEY,ref_sensor_id INTEGER,ref_sensor_type INTEGER);
         CREATE TABLE rig_sensors(rig_id INTEGER,sensor_id INTEGER,sensor_type INTEGER,sensor_from_rig BLOB);
         CREATE TABLE frames(frame_id INTEGER PRIMARY KEY,rig_id INTEGER);
         CREATE TABLE frame_data(frame_id INTEGER,data_id INTEGER,sensor_id INTEGER,sensor_type INTEGER,UNIQUE(data_id,sensor_type));
         CREATE TABLE images(image_id INTEGER PRIMARY KEY,name TEXT UNIQUE,camera_id INTEGER);
         CREATE TABLE keypoints(image_id INTEGER PRIMARY KEY,rows INTEGER,cols INTEGER,data BLOB);
         CREATE TABLE descriptors(image_id INTEGER PRIMARY KEY,type INTEGER,rows INTEGER,cols INTEGER,data BLOB);
         INSERT INTO rigs VALUES(27,19,0);",
    )
    .unwrap();
    let [x, y, z] = CENTRE;
    db.execute(
        "INSERT INTO rig_sensors VALUES(27,3,0,?1)",
        [bytes(&[0., 0., 1., 0., x, -y, z])],
    )
    .unwrap();
    let mut model = Model {
        cameras: vec![],
        images: vec![],
        points: vec![Point {
            id: 100,
            xyz: [0., 0., 5.],
            rgb: [128; 3],
            error: 0.,
            track: vec![],
        }],
    };
    for (lens, camera) in [("front", 19), ("back", 3)] {
        fs::create_dir_all(input.images.join(lens)).unwrap();
        let params = vec![128., 64.];
        db.execute(
            "INSERT INTO cameras VALUES(?1,17,128,64,?2,1)",
            params![camera, bytes(&params)],
        )
        .unwrap();
        model.cameras.push(ColmapCamera {
            id: camera,
            model_id: 17,
            model: "EQUIRECTANGULAR".into(),
            width: 128,
            height: 64,
            params,
        });
    }
    // Nonconsecutive, out-of-order image and frame IDs. Only the first
    // two complete samples register, at twice the calibration's scale.
    for (index, (frame, front, back)) in [(77, 42, 5), (61, 8, 31), (80, 11, 9)]
        .into_iter()
        .enumerate()
    {
        db.execute("INSERT INTO frames VALUES(?1,27)", [frame])
            .unwrap();
        let tx = index as f64;
        for (lens, camera, id, qvec, tvec) in [
            (
                "back",
                3,
                back,
                [0., 0., 1., 0.],
                [-tx + 2. * x, -2. * y, 2. * z],
            ),
            ("front", 19, front, [1., 0., 0., 0.], [tx, 0., 0.]),
        ] {
            let name = format!("{lens}/{}", NAMES[index]);
            image::RgbImage::new(128, 64)
                .save(input.images.join(&name))
                .unwrap();
            db.execute(
                "INSERT INTO images VALUES(?1,?2,?3)",
                params![id, name, camera],
            )
            .unwrap();
            db.execute(
                "INSERT INTO frame_data VALUES(?1,?2,?3,0)",
                params![frame, id, camera],
            )
            .unwrap();
            let xy = [id as f32, 23., 1., 0., 0., 1., 7., 8., 1., 0., 0., 1.]
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<_>>();
            db.execute("INSERT INTO keypoints VALUES(?1,2,6,?2)", params![id, xy])
                .unwrap();
            db.execute(
                "INSERT INTO descriptors VALUES(?1,0,2,128,zeroblob(256))",
                [id],
            )
            .unwrap();
            if index < 2 {
                model.points[0].track.push((id, 0));
                model.images.push(ModelImage {
                    pose: PosedImage {
                        id,
                        camera_id: camera,
                        name,
                        qvec,
                        tvec,
                    },
                    observations: vec![
                        Observation {
                            x: id as f64,
                            y: 23.,
                            point: Some(100),
                        },
                        Observation {
                            x: 7.,
                            y: 8.,
                            point: None,
                        },
                    ],
                });
            }
        }
    }
    model.write(&input.model).unwrap();
    (input, checkpoint)
}

fn check(input: &ColmapInput, checkpoint: &InputCheckpoint) -> Result<()> {
    validate(input, checkpoint, &CancellationToken::new())
}

#[test]
fn insv_bridge_publication_accepts_real_pairs_without_enabling_flat_reshoot() {
    let root = tempfile::tempdir().unwrap();
    let (input, checkpoint) = fixture(root.path());
    check(&input, &checkpoint).unwrap();
    assert!(!direct_input::inspect(&input).unwrap().reshoot_eligible);
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(matches!(
        validate(&input, &checkpoint, &cancel),
        Err(SplatError::Cancelled)
    ));
    // The input stamp must cover the database during the paired proof.
    let result = direct_input::validate_rig_publication(&input, |path, _| {
        fs::write(path, b"changed during validation")?;
        Ok(())
    });
    assert!(matches!(result, Err(SplatError::Process(message)) if message == "INPUT_CHANGED"));
}

#[test]
fn insv_bridge_publication_rejects_incomplete_or_renumbered_sparse_pairs() {
    let root = tempfile::tempdir().unwrap();
    let (input, checkpoint) = fixture(root.path());
    let mut model = direct_input::read_model(&input.model).unwrap();
    let image = model.images.remove(0);
    let track = model.points[0].track.remove(0);
    model.validate().unwrap();
    model.write(&input.model).unwrap();
    assert!(check(&input, &checkpoint).is_err());

    let mut renumbered = image;
    renumbered.pose.id = 99;
    model.images.push(renumbered);
    model.points[0].track.push((99, track.1));
    model.validate().unwrap();
    model.write(&input.model).unwrap();
    assert!(check(&input, &checkpoint).is_err());
}

#[test]
fn insv_bridge_publication_requires_one_rig_and_same_name_frame_membership() {
    reject_changes(&[
        "UPDATE rigs SET ref_sensor_id=3",
        "UPDATE rigs SET ref_sensor_type=1",
        "UPDATE rig_sensors SET sensor_id=19",
        "UPDATE rig_sensors SET sensor_type=1",
        "UPDATE rig_sensors SET rig_id=9",
        "INSERT INTO rig_sensors VALUES(27,90,0,zeroblob(56))",
        "UPDATE frames SET rig_id=9 WHERE frame_id=61",
        "UPDATE frame_data SET sensor_id=19 WHERE data_id=5",
        "UPDATE frame_data SET sensor_type=1 WHERE data_id=5",
        "UPDATE frame_data SET frame_id=CASE data_id WHEN 5 THEN 61 ELSE 77 END WHERE data_id IN(5,31)",
        "UPDATE frame_data SET frame_id=77 WHERE frame_id=80",
        "DELETE FROM frame_data WHERE data_id=9",
        "INSERT INTO frame_data VALUES(77,100,3,0)",
        "UPDATE images SET camera_id=3 WHERE image_id=11",
        "UPDATE images SET name='back/unknown.png' WHERE image_id=9",
        "UPDATE cameras SET params=zeroblob(16) WHERE camera_id=3",
    ]);
}

#[test]
fn insv_bridge_publication_checks_calibrated_extrinsics_and_relative_poses() {
    reject_changes(&[
        "UPDATE rig_sensors SET sensor_from_rig=NULL",
        "UPDATE rig_sensors SET sensor_from_rig=zeroblob(48)",
        "UPDATE rig_sensors SET sensor_from_rig=zeroblob(56)",
    ]);
    let root = tempfile::tempdir().unwrap();
    let (input, checkpoint) = fixture(root.path());
    let [x, y, z] = CENTRE;
    for pose in [
        [0., 1., 0., 0., x, -y, z],
        [0., 0., 1., 0., x, y, z],
        [0., 0., 1., 0., 2. * x, -2. * y, 2. * z],
        [0., 0., 1., 0., f64::NAN, -y, z],
    ] {
        Connection::open(input.database.as_ref().unwrap())
            .unwrap()
            .execute("UPDATE rig_sensors SET sensor_from_rig=?1", [bytes(&pose)])
            .unwrap();
        assert!(check(&input, &checkpoint).is_err(), "{pose:?}");
    }
    Connection::open(input.database.as_ref().unwrap())
        .unwrap()
        .execute(
            "UPDATE rig_sensors SET sensor_from_rig=?1",
            [bytes(&[0., 0., -1., 0., x, -y, z])],
        )
        .unwrap();
    check(&input, &checkpoint).unwrap();
    let mut model = direct_input::read_model(&input.model).unwrap();
    model.images[0].pose.tvec[0] += 0.01;
    model.write(&input.model).unwrap();
    assert!(check(&input, &checkpoint).is_err());
}

#[test]
fn insv_bridge_publication_checks_features_and_sparse_observation_indices() {
    reject_changes(&[
        "DELETE FROM descriptors WHERE image_id=5",
        "UPDATE descriptors SET type=1 WHERE image_id=5",
        "UPDATE descriptors SET rows=1, data=zeroblob(128) WHERE image_id=5",
        "UPDATE descriptors SET data=zeroblob(255) WHERE image_id=5",
        "UPDATE descriptors SET cols=64 WHERE image_id=9",
        "DELETE FROM keypoints WHERE image_id=9",
        "UPDATE keypoints SET cols=3, data=zeroblob(24) WHERE image_id=9",
        "UPDATE keypoints SET data=zeroblob(47) WHERE image_id=5",
        "UPDATE keypoints SET data=zeroblob(48) WHERE image_id=5",
        "UPDATE keypoints SET data=CAST(substr(data,1,24)||zeroblob(24) AS BLOB) WHERE image_id=42",
        "UPDATE keypoints SET rows=1,data=substr(data,1,24) WHERE image_id=42;
         UPDATE descriptors SET rows=1,data=zeroblob(128) WHERE image_id=42",
    ]);
    let root = tempfile::tempdir().unwrap();
    let (input, checkpoint) = fixture(root.path());
    let mut model = direct_input::read_model(&input.model).unwrap();
    model.images[0].observations[0].point = None;
    model.write(&input.model).unwrap();
    assert!(check(&input, &checkpoint).is_err());
}

fn reject_changes(changes: &[&str]) {
    let root = tempfile::tempdir().unwrap();
    let (input, checkpoint) = fixture(root.path());
    check(&input, &checkpoint).unwrap();
    let path = input.database.as_ref().unwrap();
    let pristine = fs::read(path).unwrap();
    for change in changes {
        fs::write(path, &pristine).unwrap();
        Connection::open(path)
            .unwrap()
            .execute_batch(change)
            .unwrap();
        assert!(check(&input, &checkpoint).is_err(), "{change}");
    }
}
