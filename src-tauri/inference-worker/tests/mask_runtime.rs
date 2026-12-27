#![cfg(feature = "worker")]
//! Real worker, CPU ORT and synthetic ONNX signatures. This exercises IPC,
//! tensor binding (including zero-length axes) and receipts, not model quality.
use ooo_splat_inference::{
    mask::{MaskModels, MaskPrompt, MaskReceipt, MaskRequest, EMPTY_MASK_EXIT},
    sha256, Asset, Device, Resources,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

// Minimal ONNX protobuf fields. Expand scalar constants to the expected
// dimensions at run time so the fixtures stay a few KB in size.
fn varint(mut n: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    while n >= 128 {
        bytes.push(n as u8 | 128);
        n >>= 7;
    }
    bytes.push(n as u8);
    bytes
}
fn number(field: usize, value: usize) -> Vec<u8> {
    [varint(field << 3), varint(value)].concat()
}
fn bytes(field: usize, data: impl AsRef<[u8]>) -> Vec<u8> {
    let data = data.as_ref();
    [varint(field << 3 | 2), varint(data.len()), data.to_vec()].concat()
}
fn info(name: &str, dtype: usize, dims: &[usize]) -> Vec<u8> {
    let shape: Vec<_> = dims.iter().flat_map(|&n| bytes(1, number(1, n))).collect();
    let tensor = [number(1, dtype), bytes(2, shape)].concat();
    [bytes(1, name), bytes(2, bytes(1, tensor))].concat()
}

fn model(inputs: &[(&str, usize, &[usize])], outputs: &[(&str, &[usize], f32)]) -> Vec<u8> {
    let mut graph = bytes(2, "synthetic");
    for &(name, dtype, dims) in inputs {
        graph.extend(bytes(11, info(name, dtype, dims)));
    }
    for &(name, dims, value) in outputs {
        let data = format!("{name}_value");
        let shape = format!("{name}_shape");
        let sizes: Vec<u8> = dims
            .iter()
            .flat_map(|&v| (v as i64).to_le_bytes())
            .collect();
        graph.extend(bytes(
            5,
            [
                number(1, 1),
                number(2, 1),
                bytes(8, &data),
                bytes(9, value.to_le_bytes()),
            ]
            .concat(),
        ));
        graph.extend(bytes(
            5,
            [
                number(1, dims.len()),
                number(2, 7),
                bytes(8, &shape),
                bytes(9, sizes),
            ]
            .concat(),
        ));
        graph.extend(bytes(
            1,
            [
                bytes(1, data),
                bytes(1, shape),
                bytes(2, name),
                bytes(4, "Expand"),
            ]
            .concat(),
        ));
        graph.extend(bytes(12, info(name, 1, dims)));
    }
    [number(1, 8), bytes(7, graph), bytes(8, number(2, 14))].concat()
}

const EMBEDDINGS: [(&str, &[usize], f32); 3] = [
    ("image_embeddings.0", &[1, 32, 256, 256], 0.),
    ("image_embeddings.1", &[1, 64, 128, 128], 0.),
    ("image_embeddings.2", &[1, 256, 64, 64], 0.),
];
fn decoder(points: usize, boxes: usize, object: f32) -> Vec<u8> {
    let p = [1, 1, points, 2];
    let l = [1, 1, points];
    let b = [1, boxes, 4];
    let mut inputs = EMBEDDINGS.map(|(name, dims, _)| (name, 1, dims)).to_vec();
    inputs.extend([
        ("input_points", 1, p.as_slice()),
        ("input_labels", 7, &l),
        ("input_boxes", 1, &b),
    ]);
    model(
        &inputs,
        &[
            ("iou_scores", &[1, 1, 3], 1.),
            ("pred_masks", &[1, 1, 3, 256, 256], 1.),
            ("object_score_logits", &[1, 1, 1], object),
        ],
    )
}
fn detector(score: f32) -> Vec<u8> {
    model(
        &[
            ("input_ids", 7, &[1, 4]),
            ("token_type_ids", 7, &[1, 4]),
            ("attention_mask", 7, &[1, 4]),
            ("pixel_values", 1, &[1, 3, 800, 800]),
            ("pixel_mask", 9, &[1, 800, 800]),
        ],
        &[
            ("pred_boxes", &[1, 900, 4], 0.5),
            ("logits", &[1, 900, 256], score),
        ],
    )
}

fn asset(path: PathBuf) -> Asset {
    Asset {
        sha256: sha256(&path).unwrap(),
        path,
    }
}

fn execute(worker: &Path, req: &mut MaskRequest, case: &str, status: i32, pixel: u8) {
    let root = worker.parent().unwrap();
    req.output_root = root.join(case);
    req.job_id = case.into();
    let request = root.join(format!("{case}.json"));
    fs::write(&request, serde_json::to_vec(req).unwrap()).unwrap();
    let result = Command::new(worker)
        .current_dir(root)
        .arg("--mask-request")
        .arg(request)
        .output()
        .unwrap();
    assert_eq!(
        result.status.code(),
        Some(status),
        "{case}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let png = req.output_root.join("mask.png");
    let receipt = req.output_root.join("receipt.json");
    if status != 0 {
        assert!(!png.exists() && !receipt.exists());
        return;
    }
    let receipt: MaskReceipt = serde_json::from_slice(&fs::read(receipt).unwrap()).unwrap();
    assert_eq!(receipt.version, 1);
    assert_eq!(receipt.job_id, case);
    assert_eq!(receipt.device, Device::Cpu);
    assert_eq!(receipt.mask.sha256, sha256(&png).unwrap());
    assert_eq!((receipt.mask.width, receipt.mask.height), (7, 5));
    let image = image::open(png).unwrap();
    assert_eq!(image.as_luma8().unwrap().as_raw(), &[pixel; 35]);
}

#[test]
#[ignore = "requires a private copy of the locked ORT 1.24.4 CPU library"]
fn native_mask_worker_synthetic_graphs() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let copy = |from: &Path| {
        assert!(from.is_absolute());
        let leaf = from.file_name().unwrap();
        let to = root.join(leaf);
        fs::copy(from, &to).unwrap();
        Asset {
            path: leaf.into(),
            sha256: sha256(&to).unwrap(),
        }
    };
    let pack = Resources {
        version: 1,
        bundled: true,
        platform: std::env::consts::OS.into(),
        architecture: std::env::consts::ARCH.into(),
        worker: copy(Path::new(env!("CARGO_BIN_EXE_ooo-splat-inference-webgpu"))),
        runtime: copy(Path::new(
            &std::env::var_os("OOOSPLAT_TEST_MASK_ORT").unwrap(),
        )),
        runtime_version: "1.24.4".into(),
        brush_sha256: "0".repeat(64),
        models: Default::default(),
        runtime_libraries: vec![],
        cuda: false,
        directml: false,
        webgpu: None,
        geometry_compute_protocol: None,
    };
    let worker = root.join(&pack.worker.path);
    let file = |name: &str, data: &[u8]| {
        let path = root.join(name);
        fs::write(&path, data).unwrap();
        asset(path)
    };
    let manifest = file("resources.json", &serde_json::to_vec(&pack).unwrap());
    let image = root.join("in.png");
    image::RgbImage::new(7, 5).save(&image).unwrap();
    const DECODER: &str = "prompt_encoder_mask_decoder.onnx";
    let mut req = MaskRequest {
        version: 1,
        job_id: String::new(),
        device: Device::Cpu,
        resource_manifest: manifest.path,
        resource_sha256: manifest.sha256,
        expected_adapter: None,
        webgpu_binding: None,
        image: asset(image),
        output_root: PathBuf::new(),
        models: MaskModels {
            encoder: file(
                "vision_encoder.onnx",
                &model(&[("pixel_values", 1, &[1, 3, 1024, 1024])], &EMBEDDINGS),
            ),
            encoder_data: file("vision_encoder.onnx_data", b"encoder"),
            decoder: file(DECODER, &decoder(2, 0, 1.)),
            decoder_data: file("prompt_encoder_mask_decoder.onnx_data", b"decoder"),
            detector: None,
            vocabulary: None,
        },
        prompt: MaskPrompt::Manual {
            positive: vec![[0.2, 0.7]],
            negative: vec![[0., 0.]],
            bounds: None,
        },
    };
    execute(&worker, &mut req, "click", 0, 255);
    req.models.decoder = file(DECODER, &decoder(2, 0, -1.));
    execute(&worker, &mut req, "no-subject", EMPTY_MASK_EXIT, 0);
    req.prompt = MaskPrompt::Manual {
        positive: vec![],
        negative: vec![],
        bounds: Some([0.1, 0.1, 0.9, 0.9]),
    };
    req.models.decoder = file(DECODER, &decoder(0, 1, 1.));
    execute(&worker, &mut req, "box", 0, 255);

    let mut vocab = vec!["unused"; 1013];
    for (n, word) in [
        (100, "[UNK]"),
        (101, "[CLS]"),
        (102, "[SEP]"),
        (104, "person"),
        (105, "shoe"),
        (1012, "."),
    ] {
        vocab[n] = word;
    }
    req.models.vocabulary = Some(file("vocab.txt", vocab.join("\n").as_bytes()));
    req.models.detector = Some(file("model.onnx", &detector(-10.)));
    req.prompt = MaskPrompt::Text {
        text: "person".into(),
    };
    execute(&worker, &mut req, "no-person", 0, 0);
    // No shadow token yet. Zero people must never run the shadow query.
    req.prompt = MaskPrompt::People {
        panorama: true,
        shadows: true,
    };
    execute(&worker, &mut req, "empty-panorama", 0, 0);
    req.prompt = MaskPrompt::Text {
        text: "shoe".into(),
    };
    execute(&worker, &mut req, "no-shoe", EMPTY_MASK_EXIT, 0);
    req.models.detector = Some(file("model.onnx", &detector(10.)));
    execute(&worker, &mut req, "detected", 0, 255);
    req.prompt = MaskPrompt::People {
        panorama: true,
        shadows: false,
    };
    execute(&worker, &mut req, "person-only", 0, 255);
    req.prompt = MaskPrompt::People {
        panorama: true,
        shadows: true,
    };
    execute(&worker, &mut req, "missing-shadow-token", 1, 0);
    vocab[106] = "shadow";
    req.models.vocabulary = Some(file("vocab.txt", vocab.join("\n").as_bytes()));
    execute(&worker, &mut req, "people-and-shadows", 0, 255);
    req.image.sha256 = "f".repeat(64);
    execute(&worker, &mut req, "wrong-digest", 1, 0);
}
