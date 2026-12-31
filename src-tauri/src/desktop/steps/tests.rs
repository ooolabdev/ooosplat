//! Temp-only fixtures. These tests do not need a GPU, processes, or downloads.
use super::*;
use crate::{
    engines::EnginePaths,
    pipeline::geometry_supervision::{self, PreparedGeometry},
    reconstruction::{direct_input, geometry::ALGORITHM_VERSION},
};
use clap::{Parser, Subcommand};
use serde_json::json;
use std::{collections::BTreeMap, fs};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Parser)]
struct TestCli {
    #[arg(long, global = true)]
    from_artifact: Option<String>,
    #[command(subcommand)]
    command: TestCommand,
}

#[derive(Debug, Subcommand)]
enum TestCommand {
    Sfm(SfmArgs),
    Train(TrainArgs),
    Geometry(GeometryArgs),
}

fn engines(root: &Path) -> EnginePaths {
    let stub = root.join("non-executable.fixture");
    fs::write(&stub, b"preflight never executes this file").unwrap();
    EnginePaths {
        root: root.to_owned(),
        ffmpeg: root.join("no-ffmpeg"),
        ffprobe: root.join("no-ffprobe"),
        colmap: stub.clone(),
        brush: stub,
    }
}

fn sfm_args(root: &Path, step: Option<SfmStep>) -> SfmArgs {
    SfmArgs {
        engine: None,
        engine_args: None,
        project: Default::default(),
        input: root.join("照片 输入"),
        output: root.join("new output"),
        step,
        max_features: None,
        max_image_size: None,
        matching: None,
        gpu: None,
        quality: None,
        accept_small_image_warning: false,
    }
}

fn photos(dir: &Path, names: &[&str]) {
    fs::create_dir_all(dir).unwrap();
    for name in names {
        image::RgbImage::from_fn(64, 48, |x, y| image::Rgb([x as u8, y as u8, 120]))
            .save(dir.join(name))
            .unwrap();
    }
}

fn features(root: &Path) -> PathBuf {
    photos(&root.join("images"), &["a.png", "b.png"]);
    let database = root.join("database.db");
    let db = rusqlite::Connection::open(&database).unwrap();
    db.execute_batch(
        "CREATE TABLE cameras(camera_id INTEGER PRIMARY KEY,model INTEGER,width INTEGER,height INTEGER,params BLOB);
         CREATE TABLE images(image_id INTEGER PRIMARY KEY,name TEXT,camera_id INTEGER);
         CREATE TABLE keypoints(image_id INTEGER PRIMARY KEY,rows INTEGER,cols INTEGER,data BLOB);
         CREATE TABLE descriptors(image_id INTEGER PRIMARY KEY,rows INTEGER,cols INTEGER,data BLOB);
         CREATE TABLE matches(pair_id INTEGER PRIMARY KEY,rows INTEGER,cols INTEGER,data BLOB);
         CREATE TABLE two_view_geometries(pair_id INTEGER PRIMARY KEY,rows INTEGER,cols INTEGER,data BLOB,config INTEGER);
         INSERT INTO images VALUES(1,'a.png',1),(2,'b.png',1);
         INSERT INTO keypoints VALUES(1,1,2,zeroblob(8)),(2,1,2,zeroblob(8));
         INSERT INTO descriptors VALUES(1,1,128,zeroblob(128)),(2,1,128,zeroblob(128));"
    ).unwrap();
    let parameters = [50., 32., 24., 0.]
        .into_iter()
        .flat_map(f64::to_le_bytes)
        .collect::<Vec<_>>();
    db.execute("INSERT INTO cameras VALUES(1,2,64,48,?1)", [parameters])
        .unwrap();
    database
}

fn reconstruction(root: &Path, panorama: bool) {
    let input = direct_input::tests::fixture(root, panorama);
    dataset::copy_model(
        &input.model,
        &root.join("sparse/0"),
        &CancellationToken::new(),
    )
    .unwrap();
}

#[test]
fn stage_names_arguments_and_artifact_sentinel_round_trip() {
    let temp = crate::project::test_workspace();
    for stage in ["sfm", "features", "match", "map"] {
        let mut argv = vec!["test", "sfm"];
        if stage != "sfm" {
            argv.push(stage);
        }
        argv.extend(["--input", "中文 照片", "--output", "结果"]);
        let TestCommand::Sfm(mut args) = TestCli::try_parse_from(argv).unwrap().command else {
            panic!()
        };
        args.absolutize(temp.path());
        let decoded: SfmArgs =
            serde_json::from_value(serde_json::to_value(&args).unwrap()).unwrap();
        assert_eq!(decoded.stage(), stage);
        assert_eq!(decoded.input, temp.path().join("中文 照片"));
        assert_eq!(decoded.output, temp.path().join("结果"));
    }
    for command in ["sfm", "geometry", "train"] {
        let cli = TestCli::try_parse_from([
            "test",
            command,
            "--output",
            "result",
            "--from-artifact",
            "upstream",
        ])
        .unwrap();
        let input = match cli.command {
            TestCommand::Sfm(mut args) => {
                args.absolutize(temp.path());
                args.input
            }
            TestCommand::Train(mut args) => {
                args.absolutize(temp.path());
                args.input
            }
            TestCommand::Geometry(mut args) => {
                args.absolutize(temp.path());
                args.input
            }
        };
        assert!(input.as_os_str().is_empty());
        assert!(workspace::check_paths(&input, &temp.path().join("out"), true).is_err());
    }
}

#[test]
fn closed_cli_and_wire_contract_reject_engine_arguments_and_invalid_iterations() {
    for extra in [
        ["--steps", "0"],
        ["--steps", "1000001"],
        ["--steps", "4294967296"],
        ["--exec", "unknown"],
        ["--alpha-mode", "masked"],
    ] {
        let mut argv = vec!["test", "train", "--input", "a", "--output", "b"];
        argv.extend(extra);
        assert!(TestCli::try_parse_from(argv).is_err());
    }
    assert!(
        serde_json::from_value::<TrainArgs>(json!({"input":"a", "output":"b", "steps":0})).is_err()
    );
    assert!(serde_json::from_value::<SfmArgs>(
        json!({"input":"a","output":"b","engineArgs":["--help"]})
    )
    .is_err());
    assert!(serde_json::from_value::<GeometryArgs>(
        json!({"input":"a","output":"b","worker":"other"})
    )
    .is_err());
}

#[tokio::test]
async fn sfm_preflight_enforces_existing_photo_admission_without_writes() {
    let temp = crate::project::test_workspace();
    let engines = engines(temp.path());
    let mut args = sfm_args(temp.path(), None);
    photos(&args.input, &["one.png"]);
    assert_eq!(
        preflight_sfm(&engines, &args).await.unwrap_err().code,
        "INSUFFICIENT_IMAGES"
    );
    photos(&args.input, &["two.png"]);
    assert_eq!(
        preflight_sfm(&engines, &args).await.unwrap_err().code,
        "CONFIRMATION_REQUIRED"
    );
    args.accept_small_image_warning = true;
    assert_eq!(
        preflight_sfm(&engines, &args).await.unwrap()["compute"],
        json!(["features", "match", "map"])
    );
    args.step = Some(SfmStep::Features);
    assert_eq!(
        preflight_sfm(&engines, &args).await.unwrap()["compute"],
        json!(["features"])
    );
    args.matching = Some(Matching::Sequential);
    assert_eq!(
        preflight_sfm(&engines, &args).await.unwrap_err().code,
        "INVALID_ARGUMENT"
    );
    assert!(!args.output.exists());
    assert_eq!(fs::read_dir(args.input).unwrap().count(), 2);
}

#[tokio::test]
async fn immutable_feature_and_match_artifacts_have_distinct_prerequisites() {
    let temp = crate::project::test_workspace();
    let engines = engines(temp.path());
    let mut args = sfm_args(temp.path(), Some(SfmStep::Match));
    photos(&args.input.join("images"), &["a.png", "b.png"]);
    assert_eq!(
        preflight_sfm(&engines, &args).await.unwrap_err().code,
        "MISSING_UPSTREAM"
    );
    let db = features(&args.input);
    let before = fs::read(&db).unwrap();
    assert_eq!(
        preflight_sfm(&engines, &args).await.unwrap()["compute"],
        json!(["match"])
    );
    args.step = Some(SfmStep::Map);
    assert_eq!(
        preflight_sfm(&engines, &args).await.unwrap_err().code,
        "MISSING_UPSTREAM"
    );
    assert_eq!(before, fs::read(&db).unwrap());
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "INSERT INTO matches VALUES(2147483649,1,2,zeroblob(8));
         INSERT INTO two_view_geometries VALUES(2147483649,1,2,zeroblob(8),2);",
        )
        .unwrap();
    let matched = fs::read(&db).unwrap();
    assert_eq!(
        preflight_sfm(&engines, &args).await.unwrap()["compute"],
        json!(["map"])
    );
    args.step = Some(SfmStep::Match);
    assert_eq!(
        preflight_sfm(&engines, &args).await.unwrap_err().code,
        "UNSUPPORTED_INPUT"
    );
    assert_eq!(matched, fs::read(&db).unwrap());
    assert_eq!(fs::read_dir(&args.input).unwrap().count(), 2);
    assert!(!args.output.exists());
}

#[tokio::test]
async fn reject_invalid_camera_calibration_before_matching() {
    let temp = crate::project::test_workspace();
    let engines = engines(temp.path());
    let args = sfm_args(temp.path(), Some(SfmStep::Match));
    let db = features(&args.input);
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch("UPDATE cameras SET params=zeroblob(32)")
        .unwrap();
    let before = fs::read(&db).unwrap();
    assert_eq!(
        preflight_sfm(&engines, &args).await.unwrap_err().code,
        "UNSUPPORTED_INPUT"
    );
    assert_eq!(before, fs::read(db).unwrap());
    assert!(!args.output.exists());
}

#[tokio::test]
async fn standalone_engine_seals_persist_and_committed_wal_before_reuse() {
    for mode in ["PERSIST", "WAL"] {
        let temp = crate::project::test_workspace();
        let engines = engines(temp.path());
        let args = sfm_args(temp.path(), Some(SfmStep::Map));
        photos(&args.input.join("images"), &["a.png", "b.png"]);
        let scratch = tempfile::tempdir_in(&args.input).unwrap();
        let seed = temp.path().join("seed");
        let db = features(&seed);
        let writer = rusqlite::Connection::open(&db).unwrap();
        writer
            .execute_batch(&format!(
                "PRAGMA journal_mode={mode}; PRAGMA wal_autocheckpoint=0;
             BEGIN;
             INSERT INTO matches VALUES(2147483649,1,2,zeroblob(8));
             INSERT INTO two_view_geometries VALUES(2147483649,1,2,zeroblob(8),2);
             COMMIT;"
            ))
            .unwrap();
        // Freeze the committed family before the writer's final checkpoint.
        let path = scratch.path().join("database.db");
        let journal = if mode == "WAL" {
            "database.db-wal"
        } else {
            "database.db-journal"
        };
        fs::copy(&db, &path).unwrap();
        assert!(fs::copy(seed.join(journal), scratch.path().join(journal)).unwrap() > 0);
        drop(writer);
        let token = CancellationToken::new();
        let session =
            crate::pipeline::sqlite_recovery::settle_owned(&args.input, &path, &token).unwrap();
        assert_eq!(
            session
                .query_row("SELECT count(*) FROM matches", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        drop(session);
        sfm::publish_database(&args.input, scratch, &token).unwrap();
        assert_eq!(fs::read_dir(&args.input).unwrap().count(), 2);
        assert_eq!(
            preflight_sfm(&engines, &args).await.unwrap()["compute"],
            json!(["map"])
        );
    }
}

#[tokio::test]
async fn reject_incomplete_database_and_active_sqlite_family_without_repair() {
    let temp = crate::project::test_workspace();
    let engines = engines(temp.path());
    let args = sfm_args(temp.path(), Some(SfmStep::Match));
    let db = features(&args.input);
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch("UPDATE descriptors SET data=zeroblob(1) WHERE image_id=1")
        .unwrap();
    let before = fs::read(&db).unwrap();
    assert!(preflight_sfm(&engines, &args).await.is_err());
    let wal = args.input.join("database.db-wal");
    fs::write(&wal, b"preserve").unwrap();
    assert_eq!(
        preflight_sfm(&engines, &args).await.unwrap_err().code,
        "INPUT_CHANGED"
    );
    assert_eq!(fs::read(wal).unwrap(), b"preserve");
    assert_eq!(before, fs::read(db).unwrap());
    assert!(!args.output.exists());
}

#[test]
fn staging_copies_only_registered_views_and_never_aliases_the_originals() {
    let temp = crate::project::test_workspace();
    let input = temp.path().join("source");
    reconstruction(&input, false);
    photos(&input.join("images"), &["extra.png"]);
    let cancel = CancellationToken::new();
    let metadata = dataset::inspect(&input, &cancel).unwrap();
    let target = temp.path().join("training");
    metadata.stage(&input, &target, &cancel).unwrap();
    assert_eq!(
        metadata.identity(&input, &cancel).unwrap(),
        metadata.identity(&target, &cancel).unwrap()
    );
    assert!(!target.join("images/extra.png").exists());
    for relative in ["images/normal.png", "sparse/0/images.bin"] {
        let before = fs::read(input.join(relative)).unwrap();
        fs::write(target.join(relative), b"private change").unwrap();
        assert_eq!(fs::read(input.join(relative)).unwrap(), before);
    }
    assert!(dataset::inspect(&target, &cancel).is_err());
}

#[tokio::test]
async fn train_and_geometry_never_infer_missing_reconstruction_or_ignore_broken_maps() {
    let temp = crate::project::test_workspace();
    let engines = engines(temp.path());
    let input = temp.path().join("input");
    let output = temp.path().join("untouched");
    photos(&input, &["a.png", "b.png"]);
    let train = TrainArgs {
        engine: None,
        engine_args: None,
        project: Default::default(),
        input: input.clone(),
        output: output.clone(),
        quality: None,
        gpu: None,
        steps: NonZeroU32::new(41),
        max_splats: None,
        max_resolution: None,
    };
    let geometry = GeometryArgs {
        project: Default::default(),
        input: input.clone(),
        output: output.clone(),
        quality: Quality::Balanced,
        normals_only: false,
        gpu: None,
    };
    assert_eq!(
        preflight_train(&engines, &train).await.unwrap_err().code,
        "MISSING_UPSTREAM"
    );
    assert_eq!(
        preflight_geometry(&engines, &geometry)
            .await
            .unwrap_err()
            .code,
        "MISSING_UPSTREAM"
    );
    reconstruction(&input, false);
    let result = preflight_train(&engines, &train).await.unwrap();
    assert_eq!(result["compute"], json!(["train"]));
    assert_eq!(result["steps"], 41);
    let out_of_range = TrainArgs {
        steps: NonZeroU32::new(1_000_001),
        ..train.clone()
    };
    assert_eq!(
        preflight_train(&engines, &out_of_range)
            .await
            .unwrap_err()
            .code,
        "INVALID_ARGUMENT"
    );
    fs::write(input.join("geometry.json"), b"{}").unwrap();
    assert!(preflight_train(&engines, &train).await.is_err());
    assert!(!output.exists());
}

#[tokio::test]
async fn prepared_geometry_is_content_and_resolution_bound_without_running_moge() {
    let temp = crate::project::test_workspace();
    let engines = engines(temp.path());
    let input = temp.path().join("geometry");
    let dataset = input.join("dataset");
    reconstruction(&dataset, false);
    let cancel = CancellationToken::new();
    let data = dataset::inspect(&dataset, &cancel).unwrap();
    let mut files = BTreeMap::new();
    for folder in ["images", "depths", "normals"] {
        let dir = dataset.join(folder);
        if folder != "images" {
            photos(&dir, &["normal.png", "second.png"]);
        }
        for name in data.views.keys() {
            let path = dir.join(name);
            files.insert(
                path.strip_prefix(&input).unwrap().to_owned(),
                geometry_supervision::hash(&path, &cancel).await.unwrap(),
            );
        }
    }
    for path in crate::reconstruction::colmap_model::required_model_files(&dataset.join("sparse/0"))
    {
        files.insert(
            path.strip_prefix(&input).unwrap().to_owned(),
            geometry_supervision::hash(&path, &cancel).await.unwrap(),
        );
    }
    let quality = Quality::Balanced;
    let prepared = PreparedGeometry {
        version: ALGORITHM_VERSION,
        dataset_relative: "dataset".into(),
        base_identity: data.identity(&dataset, &cancel).unwrap(),
        max_resolution: data.resolution(quality, None).unwrap().1,
        files,
        view_policy: None,
        candidate_identity: None,
    };
    let recipe = geometry_supervision::assistance_config(
        crate::presets::pipeline_optimization_config().geometry,
    )
    .unwrap()
    .normals_only();
    let manifest = json!({
        "quality": quality, "effective": recipe, "prepared": prepared,
        "brushSha256": geometry_supervision::hash(&engines.brush, &cancel).await.unwrap(), "resourceSha256": "1".repeat(64),
    });
    fs::write(
        input.join("geometry.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let mut args = TrainArgs {
        engine: None,
        engine_args: None,
        project: Default::default(),
        input,
        output: temp.path().join("train"),
        quality: None,
        gpu: None,
        steps: None,
        max_splats: None,
        max_resolution: None,
    };
    assert_eq!(
        preflight_train(&engines, &args).await.unwrap()["reuse"],
        json!(["sfm", "geometry"])
    );
    args.quality = Some(Quality::High);
    assert_eq!(
        preflight_train(&engines, &args).await.unwrap_err().code,
        "INVALID_ARGUMENT"
    );
    args.quality = None;
    fs::write(dataset.join("normals/normal.png"), b"changed").unwrap();
    assert!(preflight_train(&engines, &args).await.is_err());
    assert!(!args.output.exists());
}

#[test]
fn unsupported_cameras_or_masks_are_never_silently_stripped() {
    let temp = crate::project::test_workspace();
    let cancel = CancellationToken::new();
    let panorama = temp.path().join("panorama");
    reconstruction(&panorama, true);
    assert_eq!(
        dataset::inspect(&panorama, &cancel).unwrap_err().code,
        "UNSUPPORTED_INPUT"
    );
    let masked = temp.path().join("masked");
    reconstruction(&masked, false);
    fs::create_dir(masked.join("masks")).unwrap();
    assert_eq!(
        dataset::inspect(&masked, &cancel).unwrap_err().code,
        "UNSUPPORTED_INPUT"
    );
}

#[test]
fn reject_reused_nested_or_unallocated_outputs_and_preserve_files_on_cancellation() {
    let temp = crate::project::test_workspace();
    let source = temp.path().join("source");
    let target = temp.path().join("target");
    photos(&source, &["a.png", "b.png"]);
    assert!(workspace::check_paths(&source, &target, true).is_ok());
    assert!(workspace::check_paths(&source, &target, false).is_err());
    assert!(workspace::check_paths(&source, &source.join("not-created"), true).is_err());
    // Path::join normalizes ".." on verbatim Windows paths. Keep the input
    // exactly as supplied so the preflight itself has to reject the traversal.
    let sep = std::path::MAIN_SEPARATOR;
    let mut traversal = source.as_os_str().to_owned();
    traversal.push(format!("{sep}..{sep}elsewhere"));
    let traversal = Path::new(&traversal);
    assert!(traversal
        .components()
        .any(|c| c == std::path::Component::ParentDir));
    assert!(workspace::check_paths(&source, traversal, true).is_err());
    assert!(workspace::check_paths(&source, &target.join("not-created"), true).is_err());
    fs::create_dir(&target).unwrap();
    assert_eq!(
        workspace::check_paths(&source, &target, true)
            .unwrap_err()
            .code,
        "OUTPUT_EXISTS"
    );
    assert!(workspace::check_paths(&source, &target, false).is_ok());
    let sentinel = target.join("keep");
    fs::write(&sentinel, b"keep").unwrap();
    assert_eq!(
        workspace::check_paths(&source, &target, false)
            .unwrap_err()
            .code,
        "OUTPUT_NOT_EMPTY"
    );
    let cancel = CancellationToken::new();
    assert!(workspace::copy_new(&source.join("a.png"), &sentinel, &cancel).is_err());
    cancel.cancel();
    assert!(
        workspace::copy_new(&source.join("a.png"), &target.join("cancelled"), &cancel).is_err()
    );
    assert_eq!(fs::read(sentinel).unwrap(), b"keep");
    assert!(!target.join("cancelled").exists());
}

#[cfg(unix)]
#[test]
fn redirected_input_members_cannot_leave_the_authorized_directory() {
    let temp = crate::project::test_workspace();
    let source = temp.path().join("source");
    fs::create_dir(&source).unwrap();
    std::os::unix::fs::symlink(temp.path(), source.join("images")).unwrap();
    assert_eq!(
        workspace::child(&source, "images/a.png").unwrap_err().code,
        "PATH_NOT_AUTHORIZED"
    );
    assert_eq!(
        workspace::check_paths(&source, &source.join("images/result"), true)
            .unwrap_err()
            .code,
        "PATH_NOT_AUTHORIZED"
    );
}
