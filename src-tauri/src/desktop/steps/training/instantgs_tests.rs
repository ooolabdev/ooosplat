//! Local, non-executable reconstruction and adapter fixtures.
use super::*;
use crate::{presets::Quality, reconstruction::direct_input};
use std::{num::NonZeroU32, sync::Arc};

fn args(root: &Path) -> TrainArgs {
    serde_json::from_value(json!({
        "engine": ID, "input": root.join("重建 数据"), "output": root.join("train")
    }))
    .unwrap()
}

fn engines(root: &Path) -> EnginePaths {
    EnginePaths {
        root: root.to_owned(),
        brush: root.join("missing-brush"),
        colmap: root.join("missing-colmap"),
        ffmpeg: root.join("missing-ffmpeg"),
        ffprobe: root.join("missing-ffprobe"),
    }
}

fn rgb(root: &Path, value: u8) {
    image::RgbImage::from_pixel(64, 48, image::Rgb([value; 3]))
        .save(root.join("images/normal.png"))
        .unwrap();
}

fn reconstruction(input: &Path) -> direct_input::Model {
    let fixture = direct_input::tests::fixture(input, false);
    let model = direct_input::read_model(&fixture.model).unwrap();
    model.write(&input.join(dataset::MODEL)).unwrap();
    rgb(input, 25);
    model
}

#[test]
fn engine_selection_never_ignores_arguments_or_falls_back() {
    let temp = tempfile::tempdir().unwrap();
    let mut a = args(temp.path());
    assert!(requested(&a).unwrap());
    a.engine_args = Some("--iterations 1250".into());
    assert!(requested(&a).unwrap());
    a.steps = NonZeroU32::new(1250);
    assert_eq!(requested(&a).unwrap_err().code, "INVALID_ARGUMENT");
    a.steps = None;
    a.quality = Some(Quality::Balanced);
    assert_eq!(requested(&a).unwrap_err().code, "INVALID_ARGUMENT");
    a.quality = None;
    for id in [None, Some("brush")] {
        a.engine = id.map(str::to_owned);
        a.engine_args = Some("--iterations 1250".into());
        assert_eq!(requested(&a).unwrap_err().code, "INVALID_ARGUMENT");
        a.engine_args = None;
        assert!(!requested(&a).unwrap());
    }
    a.engine = Some("unlisted".into());
    assert_eq!(requested(&a).unwrap_err().code, "INVALID_ARGUMENT");
}

#[tokio::test]
async fn preflight_and_execution_reject_conflicts_before_engine_access() {
    let temp = tempfile::tempdir().unwrap();
    let engines = engines(temp.path());
    let mut a = args(temp.path());
    a.quality = Some(Quality::Balanced);
    let process = ProcessManager::new();
    let observer: ProcessObserver = Arc::new(|_| panic!("engine must not start"));
    let preflight = super::super::preflight_train(&engines, &a)
        .await
        .unwrap_err();
    assert_eq!(preflight.code, "INVALID_ARGUMENT");
    let execution = super::super::train(&engines, &process, a.clone(), observer.clone())
        .await
        .unwrap_err();
    assert_eq!(execution.message, preflight.message);
    a.quality = None;
    a.gpu = Some(" ".into());
    assert_eq!(
        super::super::preflight_train(&engines, &a)
            .await
            .unwrap_err()
            .code,
        "INVALID_ARGUMENT"
    );
    a.gpu = None;
    process.cancel();
    assert_eq!(
        super::super::train(&engines, &process, a.clone(), observer)
            .await
            .unwrap_err()
            .code,
        "CANCELLED"
    );
    assert!(!a.output.exists());
}

#[test]
fn only_flat_ordinary_rgb_reconstructions_are_accepted() {
    let temp = tempfile::tempdir().unwrap();
    let input = args(temp.path()).input;
    let token = CancellationToken::new();
    let mut model = reconstruction(&input);
    assert!(inspect_rgb(&input, &token).unwrap().pinhole());
    for marker in [GEOMETRY, "masks", "foreground_masks", "init.ply"]
        .into_iter()
        .chain(GEOMETRY_FILES)
    {
        let file = input.join(marker);
        fs::write(&file, b"must not be ignored").unwrap();
        assert_eq!(
            inspect_rgb(&input, &token).unwrap_err().code,
            "UNSUPPORTED_INPUT"
        );
        fs::remove_file(file).unwrap();
    }
    let image = input.join("images/normal.png");
    image::RgbaImage::new(64, 48).save(&image).unwrap();
    assert_eq!(
        inspect_rgb(&input, &token).unwrap_err().code,
        "UNSUPPORTED_INPUT"
    );
    image::GrayImage::new(64, 48).save(&image).unwrap();
    assert_eq!(
        inspect_rgb(&input, &token).unwrap_err().code,
        "UNSUPPORTED_INPUT"
    );
    rgb(&input, 17);
    fs::create_dir(input.join("images/group")).unwrap();
    fs::copy(image, input.join("images/group/normal.png")).unwrap();
    assert_eq!(
        inspect_rgb(&input, &token).unwrap_err().code,
        "UNSUPPORTED_INPUT"
    );
    model.images[0].pose.name = "group/normal.png".into();
    model.write(&input.join(dataset::MODEL)).unwrap();
    assert_eq!(
        inspect_rgb(&input, &token).unwrap_err().code,
        "UNSUPPORTED_INPUT"
    );
}

#[tokio::test]
async fn simple_radial_requires_undistortion_but_simple_pinhole_does_not() {
    let temp = crate::project::test_workspace();
    let a = args(temp.path());
    let token = CancellationToken::new();
    let mut model = reconstruction(&a.input);
    model.cameras[0].model_id = 2;
    model.cameras[0].params = vec![50., 32., 24., 0.01];
    model.write(&a.input.join(dataset::MODEL)).unwrap();
    assert!(!inspect_rgb(&a.input, &token).unwrap().pinhole());
    let error = super::super::preflight_train(&engines(temp.path()), &a)
        .await
        .unwrap_err();
    assert!(error.message.contains("missing-colmap"));
    assert!(!a.output.exists());
    model.cameras[0].model_id = 0;
    model.cameras[0].params.truncate(3);
    model.write(&a.input.join(dataset::MODEL)).unwrap();
    assert!(inspect_rgb(&a.input, &token).unwrap().pinhole());
}

fn gaussian() -> Vec<u8> {
    // The adapter expands InstantGS's 45 signed SH coefficients to float32.
    let mut fields = Vec::from(["x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2"].map(str::to_owned));
    fields.extend((0..45).map(|n| format!("f_rest_{n}")));
    fields.extend(
        [
            "opacity", "scale_0", "scale_1", "scale_2", "rot_0", "rot_1", "rot_2", "rot_3",
        ]
        .map(str::to_owned),
    );
    let mut bytes = b"ply\nformat binary_little_endian 1.0\nelement vertex 1\n".to_vec();
    for field in &fields {
        bytes.extend(format!("property float {field}\n").as_bytes());
    }
    bytes.extend(b"end_header\n");
    for field in fields {
        let value = if field == "rot_0" { 1_f32 } else { 0_f32 };
        bytes.extend(value.to_le_bytes());
    }
    bytes
}

async fn staged(a: &TrainArgs) -> Prepared {
    reconstruction(&a.input);
    fs::copy(
        a.input.join("images/normal.png"),
        a.input.join("images/unregistered.png"),
    )
    .unwrap();
    fs::create_dir(&a.output).unwrap();
    let token = CancellationToken::new();
    let data = inspect_rgb(&a.input, &token).unwrap();
    stage(&engines(&a.input), &ProcessManager::new(), a, data, &token)
        .await
        .unwrap()
}

fn result(a: &TrainArgs) -> (Value, Value, TempDir) {
    let output = tempfile::tempdir_in(&a.output).unwrap();
    let parameters = json!({"iterations": 1250, "whiteBackground": true, "skipLpips": true});
    let mut receipt = json!({"version": 1, "engine": ID, "actualParameters": parameters});
    fs::write(
        output.path().join("result.json"),
        serde_json::to_vec(&receipt).unwrap(),
    )
    .unwrap();
    fs::write(output.path().join("final.ply"), gaussian()).unwrap();
    receipt["device"] = json!({"id": "test"});
    (parameters, receipt, output)
}

#[test]
fn undistortion_retains_only_verified_training_data_and_records_both_identities() {
    let temp = tempfile::tempdir().unwrap();
    let a = args(temp.path());
    let token = CancellationToken::new();
    let mut model = reconstruction(&a.input);
    fs::create_dir(&a.output).unwrap();
    let scratch = tempfile::tempdir_in(&a.output).unwrap();
    let scratch_path = scratch.path().to_owned();
    fs::create_dir(scratch_path.join("logs")).unwrap();
    fs::write(scratch_path.join("logs/undistort.log"), b"log").unwrap();
    fs::create_dir(scratch_path.join("converted")).unwrap();

    // Stand in for the two private datasets immediately after undistortion.
    let pinhole = inspect_rgb(&a.input, &token).unwrap();
    pinhole
        .stage(&a.input, &scratch_path.join(DATASET), &token)
        .unwrap();
    model.cameras[0].model_id = 2;
    model.cameras[0].params = vec![50., 32., 24., 0.01];
    model.write(&a.input.join(dataset::MODEL)).unwrap();
    let source = inspect_rgb(&a.input, &token).unwrap();
    source
        .stage(&a.input, &scratch_path.join("source"), &token)
        .unwrap();
    let source_sha256 = source.identity(&a.input, &token).unwrap();
    let dataset_sha256 =
        keep_undistorted(scratch, &a.output, pinhole, &source_sha256, &token).unwrap();
    assert_ne!(source_sha256, dataset_sha256);
    assert!(!scratch_path.exists());
    assert!(a.output.join("logs/undistort.log").is_file());
    assert!(inspect_rgb(&a.output.join(DATASET), &token)
        .unwrap()
        .pinhole());
    assert!(!inspect_rgb(&a.input, &token).unwrap().pinhole());
    let prepared = Prepared {
        source_sha256: source_sha256.clone(),
        dataset_sha256: dataset_sha256.clone(),
        undistort: true,
    };
    let (parameters, receipt, output) = result(&a);
    let value = finish(&a, prepared, parameters, receipt, output, &token).unwrap();
    assert_eq!(value["sourceDatasetSha256"], source_sha256);
    assert_eq!(value["datasetSha256"], dataset_sha256);
    assert_eq!(value["actualParameters"]["undistort"], true);
}

#[tokio::test]
async fn published_receipt_binds_private_rgb_copy_steps_and_final_bytes() {
    use sha2::{Digest, Sha256};
    let temp = tempfile::tempdir().unwrap();
    let a = args(temp.path());
    let prepared = staged(&a).await;
    let token = CancellationToken::new();
    let identity = prepared.source_sha256.clone();
    assert!(!a.output.join("dataset/images/unregistered.png").exists());
    let (parameters, receipt, output) = result(&a);
    let value = finish(&a, prepared, parameters, receipt, output, &token).unwrap();
    assert_eq!(value["step"], "train");
    assert_eq!(value["engine"], ID);
    assert_eq!(value["actualParameters"]["steps"], 1250);
    assert_eq!(value["actualParameters"]["whiteBackground"], true);
    assert_eq!(value["actualParameters"]["undistort"], false);
    assert_eq!(value["device"]["id"], "test");
    assert_eq!(value["datasetSha256"], identity);
    assert_eq!(value["sourceDatasetSha256"], identity);
    assert_eq!(value["splatCount"], 1);
    assert_eq!(value["shDegree"], 3);
    let path = a.output.join("final.ply");
    assert_eq!(value["finalPly"], json!(path));
    let bytes = fs::read(path).unwrap();
    assert_eq!(bytes, gaussian());
    assert_eq!(value["fileSize"], bytes.len() as u64);
    assert_eq!(value["sha256"], format!("{:x}", Sha256::digest(bytes)));
}

#[tokio::test]
async fn changes_to_either_copy_with_the_same_dimensions_block_publication() {
    for upstream in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let a = args(temp.path());
        let prepared = staged(&a).await;
        let copy = a.output.join(DATASET);
        rgb(if upstream { &a.input } else { &copy }, 150);
        assert_ne!(
            fs::read(a.input.join("images/normal.png")).unwrap(),
            fs::read(copy.join("images/normal.png")).unwrap()
        );
        let (parameters, receipt, output) = result(&a);
        let error = finish(
            &a,
            prepared,
            parameters,
            receipt,
            output,
            &CancellationToken::new(),
        )
        .unwrap_err();
        assert_eq!(error.code, "INPUT_CHANGED");
        assert!(!a.output.join("final.ply").exists());
    }
}

#[tokio::test]
async fn unexpected_files_and_mismatched_component_receipts_block_publication() {
    let temp = tempfile::tempdir().unwrap();
    let a = args(temp.path());
    let prepared = staged(&a).await;
    let token = CancellationToken::new();
    let copy = a.output.join(DATASET);
    for name in ["cache", "images/extra.png", "sparse/0/points3D.ply"] {
        let extra = copy.join(name);
        fs::write(&extra, b"unexpected").unwrap();
        assert_eq!(
            verify_copy(&copy, &prepared.dataset_sha256, &token)
                .unwrap_err()
                .code,
            "INPUT_CHANGED"
        );
        fs::remove_file(extra).unwrap();
    }
    let (parameters, mut receipt, output) = result(&a);
    receipt["actualParameters"]["iterations"] = json!(3000);
    let error = finish(&a, prepared, parameters, receipt, output, &token).unwrap_err();
    assert_eq!(error.code, "INVALID_OUTPUT");
    assert!(!a.output.join("final.ply").exists());
}

#[tokio::test]
async fn extra_engine_outputs_are_not_delivered() {
    let temp = tempfile::tempdir().unwrap();
    let a = args(temp.path());
    let prepared = staged(&a).await;
    let (parameters, receipt, output) = result(&a);
    fs::write(output.path().join("other.ply"), gaussian()).unwrap();
    let error = finish(
        &a,
        prepared,
        parameters,
        receipt,
        output,
        &CancellationToken::new(),
    )
    .unwrap_err();
    assert_eq!(error.code, "INVALID_OUTPUT");
    assert!(!a.output.join("final.ply").exists());
}

#[test]
fn malformed_or_cancelled_output_is_never_promoted() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let candidate = root.join("candidate.ply");
    let token = CancellationToken::new();
    let valid = gaussian();
    let mut nan = valid.clone();
    nan[valid.len() - 4..].copy_from_slice(&f32::NAN.to_le_bytes());
    let mut packed = valid.clone();
    let property = b"float f_rest_0";
    let start = packed
        .windows(property.len())
        .position(|w| w == property)
        .unwrap();
    packed[start..start + 5].copy_from_slice(b"char ");
    for bytes in [&valid[..valid.len() - 1], nan.as_slice(), packed.as_slice()] {
        fs::write(&candidate, bytes).unwrap();
        assert!(publish_training_ply(root, &candidate, None, &token).is_err());
        assert!(!root.join("final.ply").exists());
    }
    fs::write(&candidate, valid).unwrap();
    assert!(publish_training_ply(root, &candidate, Some(0), &token).is_err());
    fs::write(root.join("final.ply"), b"preserve").unwrap();
    assert_eq!(
        publish_training_ply(root, &candidate, None, &token)
            .unwrap_err()
            .code,
        "OUTPUT_NOT_EMPTY"
    );
    assert_eq!(fs::read(root.join("final.ply")).unwrap(), b"preserve");
    fs::remove_file(root.join("final.ply")).unwrap();
    token.cancel();
    assert_eq!(
        publish_training_ply(root, &candidate, None, &token)
            .unwrap_err()
            .code,
        "CANCELLED"
    );
    assert!(!root.join("final.ply").exists());
}
