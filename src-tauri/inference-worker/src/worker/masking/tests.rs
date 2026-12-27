use super::*;
use crate::{mask::MaskModels, WebGpuBinding};

fn request() -> MaskRequest {
    let path = std::env::temp_dir().join("image.png");
    let file = Asset {
        path: path.clone(),
        sha256: "a".repeat(64),
    };
    MaskRequest {
        version: 1,
        job_id: "mask-1".into(),
        device: Device::Cpu,
        resource_manifest: path.clone(),
        resource_sha256: "b".repeat(64),
        expected_adapter: None,
        webgpu_binding: None,
        image: file.clone(),
        output_root: path,
        models: MaskModels {
            encoder: file.clone(),
            encoder_data: file.clone(),
            decoder: file.clone(),
            decoder_data: file,
            detector: None,
            vocabulary: None,
        },
        prompt: MaskPrompt::Manual {
            positive: vec![[0.25, 0.5]],
            negative: vec![],
            bounds: None,
        },
    }
}

#[test]
fn protocol_preserves_prompts_and_rejects_unvalidated_bindings() {
    let mut r = request();
    let mut json = serde_json::to_value(&r).unwrap();
    assert_eq!(json["prompt"]["kind"], "manual");
    assert!(json["models"]["decoderData"]["path"].is_string());
    validate(&serde_json::from_value(json.clone()).unwrap()).unwrap();
    json["prompt"]["typo"] = true.into();
    assert!(serde_json::from_value::<MaskRequest>(json).is_err());
    r.device = Device::Cuda { index: 0 };
    assert!(validate(&r).is_err());
    r.device = Device::WebGpu { index: 0 };
    r.expected_adapter = Some("test".into());
    assert!(validate(&r).is_err());
    r.webgpu_binding = Some(WebGpuBinding {
        adapter_index: 1,
        pci_bus_id: "0000:01:00.0".into(),
        vendor_id: 123,
        device_id: 10,
        registry_id: None,
    });
    assert!(validate(&r).is_err());
    r.device = Device::Cpu;
    assert!(validate(&r).is_err());
}

#[test]
fn prompts_require_positive_evidence_and_valid_geometry() {
    let mut r = request();
    for (positive, bounds) in [
        (vec![], None),
        (vec![[f32::NAN, 0.]], None),
        (vec![[1.01, 0.]], None),
        (vec![], Some([0., 0., 0., 1.])),
        (vec![], Some([0., 1., 1., 0.])),
        (vec![[0., 0.]; 64], None),
    ] {
        r.prompt = MaskPrompt::Manual {
            positive,
            negative: vec![[0., 0.]],
            bounds,
        };
        assert!(validate(&r).is_err());
    }
    r.prompt = MaskPrompt::Manual {
        positive: vec![],
        negative: vec![],
        bounds: Some([0., 0., 1., 1.]),
    };
    validate(&r).unwrap();
    for text in ["".into(), " person".into(), "a".repeat(129)] {
        r.prompt = MaskPrompt::Text { text };
        assert!(validate(&r).is_err());
    }
}

#[test]
fn verifies_graph_data_and_its_actual_sibling_not_a_matching_file_elsewhere() {
    let t = tempfile::tempdir().unwrap();
    let file = |name: &str| {
        let path = t.path().join(name);
        fs::write(&path, name).unwrap();
        Asset {
            sha256: sha256(&path).unwrap(),
            path,
        }
    };
    let mut models = MaskModels {
        encoder: file(SAM_ENCODER),
        encoder_data: file("vision_encoder.onnx_data"),
        decoder: file(SAM_DECODER),
        decoder_data: file("prompt_encoder_mask_decoder.onnx_data"),
        detector: None,
        vocabulary: None,
    };
    Graphs::verify(&models, false).unwrap();
    assert!(Graphs::verify(&models, true).is_err());
    let alt = t.path().join("alt");
    fs::create_dir(&alt).unwrap();
    let copy = alt.join("vision_encoder.onnx_data");
    fs::copy(&models.encoder_data.path, &copy).unwrap();
    let old = std::mem::replace(&mut models.encoder_data.path, copy);
    assert!(Graphs::verify(&models, false).is_err());
    models.encoder_data.path = old;
    fs::write(&models.decoder_data.path, b"corrupt").unwrap();
    assert!(Graphs::verify(&models, false).is_err());
}

#[test]
fn receipt_is_last_and_never_replaces_an_existing_mask() {
    let tmp = tempfile::tempdir().unwrap();
    let mut r = request();
    r.output_root = tmp.path().to_owned();
    let mask = GrayImage::from_raw(2, 1, vec![0, 255]).unwrap();
    fs::write(tmp.path().join("mask.png"), b"old").unwrap();
    assert!(publish(&r, &mask).is_err());
    assert!(!tmp.path().join("receipt.json").exists());
    assert_eq!(fs::read(tmp.path().join("mask.png")).unwrap(), b"old");
}
