use super::*;
use crate::{
    error::SplatError,
    pipeline::ai_mask::{finish, read_selection, Recipe, Stroke},
};
use inference::{Asset, Device, WebGpuBinding};
use std::fs;

fn models(root: &Path) -> MaskModels {
    let asset = |name: &str| Asset {
        path: root.join(name),
        sha256: format!("{:x}", Sha256::digest(b"good")),
    };
    MaskModels {
        encoder: asset("encoder"),
        encoder_data: asset("encoder_data"),
        decoder: asset("decoder"),
        decoder_data: asset("decoder_data"),
        detector: Some(asset("detector")),
        vocabulary: Some(asset("vocabulary")),
    }
}

#[test]
fn only_a_verified_grayscale_output_can_supply_a_blank_selection() {
    use inference::{
        mask::{MaskReceipt, MaskRequest},
        MapFile,
    };
    let dir = tempfile::tempdir().unwrap();
    let recipe = Recipe::from_cli(Some("sky".into()), None, true).unwrap();
    let request = MaskRequest {
        version: 1,
        job_id: "job".into(),
        resource_manifest: dir.path().join("resources.json"),
        resource_sha256: "0".repeat(64),
        device: Device::Cpu,
        expected_adapter: None,
        webgpu_binding: None,
        models: models(dir.path()),
        image: Asset {
            path: dir.path().join("input.png"),
            sha256: "1".repeat(64),
        },
        output_root: dir.path().to_owned(),
        prompt: recipe.prompt(),
    };
    let file = dir.path().join("mask.png");
    let receipt = dir.path().join("receipt.json");
    let publish = |device| {
        let data = MaskReceipt {
            version: 1,
            job_id: request.job_id.clone(),
            device,
            mask: MapFile {
                sha256: inference::sha256(&file).unwrap(),
                width: 3,
                height: 1,
            },
        };
        fs::write(&receipt, serde_json::to_vec(&data).unwrap()).unwrap();
    };
    GrayImage::new(3, 1).save(&file).unwrap();
    assert!(read_selection(&request, (3, 1)).is_err());
    publish(Device::WebGpu { index: 0 });
    assert!(read_selection(&request, (3, 1)).is_err());
    publish(Device::Cpu);
    let mask = read_selection(&request, (3, 1)).unwrap();
    assert!(recipe.check_selection(&mask, true).is_ok());
    assert!(recipe.check_selection(&mask, false).is_err());
    assert!(read_selection(&request, (1, 3)).is_err());
    DynamicImage::new_rgb8(3, 1).save(&file).unwrap();
    assert!(read_selection(&request, (3, 1)).is_err());
    publish(Device::Cpu);
    assert!(read_selection(&request, (3, 1)).is_err());
}

#[test]
fn exact_pixels_color_dimensions_prompt_resources_and_physical_device_are_required() {
    let cancel = CancellationToken::new();
    let models = models(Path::new("models"));
    let resources = Resources {
        manifest: Path::new("runtime/resources.json"),
        sha256: "runtime-1",
        models: &models,
    };
    let gpu = device::Target {
        device: Device::WebGpu { index: 0 },
        expected_adapter: "GPU".into(),
        local_device_id: "board-a".into(),
        luid: 5,
        driver: Some("123".into()),
        binding: WebGpuBinding {
            adapter_index: 0,
            pci_bus_id: "0000:01:00.0".into(),
            vendor_id: 1,
            device_id: 2,
            registry_id: None,
        },
    };
    let image = DynamicImage::new_rgba8(2, 3);
    let recipe = Recipe::from_cli(Some("sky".into()), None, true).unwrap();
    let sky = recipe.prompt();
    let key = |image: &DynamicImage,
               prompt: &MaskPrompt,
               resources: &Resources<'_>,
               gpu: Option<&device::Target>| {
        Key::for_selection(image, prompt, resources, gpu, vec![], &cancel)
            .unwrap()
            .unwrap()
    };
    let cpu = key(&image, &sky, &resources, None);
    let mut edited = recipe.clone();
    edited.inverted = true;
    edited.strokes.push(Stroke {
        frame: 3,
        keep: false,
        radius: 100,
        points: vec![[0, 0]],
    });
    assert_eq!(
        cpu,
        key(&image, &edited.for_frame(3).prompt(), &resources, None)
    );
    let mut changed = image.clone();
    changed.as_mut_rgba8().unwrap().get_pixel_mut(0, 0)[3] = 1;
    for other in [
        changed,
        DynamicImage::new_rgba8(3, 2),
        DynamicImage::ImageLumaA16(image::ImageBuffer::new(2, 3)),
    ] {
        assert_ne!(cpu, key(&other, &sky, &resources, None));
    }
    assert_ne!(
        cpu,
        key(
            &image,
            &MaskPrompt::Text {
                text: "boat".into()
            },
            &resources,
            None
        )
    );
    let runtime = Resources {
        sha256: "runtime-2",
        ..resources
    };
    assert_ne!(cpu, key(&image, &sky, &runtime, None));
    let mut updated = models.clone();
    updated.detector.as_mut().unwrap().sha256 = "a".repeat(64);
    let detector = Resources {
        models: &updated,
        ..resources
    };
    assert_ne!(cpu, key(&image, &sky, &detector, None));
    let accelerated = key(&image, &sky, &resources, Some(&gpu));
    assert_ne!(cpu, accelerated);
    let mut other = gpu.clone();
    other.binding.pci_bus_id = "0000:02:00.0".into();
    assert_ne!(accelerated, key(&image, &sky, &resources, Some(&other)));
    let mut other = gpu.clone();
    other.luid += 1;
    assert_ne!(accelerated, key(&image, &sky, &resources, Some(&other)));
    let mut other = gpu.clone();
    other.local_device_id = "board-b".into();
    assert_ne!(accelerated, key(&image, &sky, &resources, Some(&other)));
    let mut other = gpu.clone();
    other.driver = Some("124".into());
    assert_ne!(accelerated, key(&image, &sky, &resources, Some(&other)));
    let mut other = gpu.clone();
    other.binding.adapter_index = 1;
    other.device = Device::WebGpu { index: 1 };
    assert_ne!(accelerated, key(&image, &sky, &resources, Some(&other)));
    cancel.cancel();
    assert!(matches!(
        Key::for_selection(&image, &sky, &resources, None, vec![], &cancel),
        Err(SplatError::Cancelled)
    ));
}

#[test]
fn lru_refreshes_hits_replaces_entries_and_enforces_both_limits() {
    let key = |n| Key {
        dimensions: (2, 1),
        color: ColorType::Rgb8,
        digest: [n; 32],
        revisions: vec![],
    };
    let mut cache = Cache::new(6, 2);
    cache.insert(key(1), Arc::from(vec![1; 2]));
    cache.insert(key(2), Arc::from(vec![2; 2]));
    assert!(cache.get(&key(1)).is_some());
    cache.insert(key(3), Arc::from(vec![3; 2]));
    assert!(cache.get(&key(2)).is_none());
    assert_eq!(cache.bytes, 4);
    cache.insert(key(1), Arc::from(vec![4; 4]));
    assert_eq!(cache.bytes, 6);
    assert_eq!(cache.get(&key(1)).unwrap().as_ref(), &[4; 4]);
    cache.insert(key(4), Arc::from(vec![5; 5]));
    assert_eq!(cache.bytes, 5);
    assert!(cache.get(&key(1)).is_none());
    assert!(cache.get(&key(3)).is_none());
    cache.insert(key(5), Arc::from(vec![6; 7]));
    assert!(cache.get(&key(5)).is_none());
    assert!(cache.get(&key(4)).is_some());
    assert_eq!(cache.bytes, 5);
}

#[test]
fn previews_replay_only_raw_pixels_and_reject_changed_or_uncertain_files() {
    let dir = tempfile::tempdir().unwrap();
    let models = models(dir.path());
    let manifest = dir.path().join("resources.json");
    fs::write(&manifest, b"runtime").unwrap();
    let sha256 = inference::sha256(&manifest).unwrap();
    let resources = Resources {
        manifest: &manifest,
        sha256: &sha256,
        models: &models,
    };
    let cancel = CancellationToken::new();
    let image = DynamicImage::new_rgb8(3, 1);
    let mut recipe = Recipe::from_cli(Some("sky".into()), None, true).unwrap();
    let prompt = recipe.prompt();
    let key = |mode: Mode| {
        mode.key(&image, &prompt, &resources, None, &cancel)
            .unwrap()
    };
    assert!(key(Mode::Preview).is_none());
    for asset in [
        &models.encoder,
        &models.encoder_data,
        &models.decoder,
        &models.decoder_data,
        models.detector.as_ref().unwrap(),
        models.vocabulary.as_ref().unwrap(),
    ] {
        fs::write(&asset.path, b"good").unwrap();
    }
    assert!(key(Mode::Off).is_none());
    let Some(preview) = key(Mode::Preview) else {
        // A file system without reliable change tracking must miss.
        assert!(resources.revisions().is_none());
        return;
    };
    let raw = GrayImage::from_raw(3, 1, vec![0, 127, 255]).unwrap();
    let aborted = CancellationToken::new();
    aborted.cancel();
    assert!(matches!(
        preview.save(&resources, &raw, &aborted),
        Err(SplatError::Cancelled)
    ));
    assert!(key(Mode::Preview).unwrap().read(&resources).is_none());
    key(Mode::Preview)
        .unwrap()
        .save(&resources, &raw, &cancel)
        .unwrap();
    let replay = key(Mode::ReadOnly).unwrap();
    recipe.strokes.push(Stroke {
        frame: 1,
        keep: false,
        radius: 100,
        points: vec![[0, 0]],
    });
    let edited = finish(replay.read(&resources).unwrap(), &recipe, 1, true, &cancel).unwrap();
    assert_eq!(edited.as_raw(), &[0, 128, 0]);
    assert_eq!(replay.read(&resources).unwrap(), raw);
    let detector = &models.detector.as_ref().unwrap().path;
    fs::rename(detector, dir.path().join("old")).unwrap();
    fs::write(detector, b"bad!").unwrap();
    assert!(replay.read(&resources).is_none());
    assert_ne!(key(Mode::Preview).as_ref(), Some(&replay));
    fs::write(&manifest, b"changed").unwrap();
    assert!(key(Mode::Preview).is_none());
}
