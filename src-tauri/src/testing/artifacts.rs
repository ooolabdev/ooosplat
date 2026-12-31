use super::*;
use crate::reconstruction::{
    colmap_model::ColmapCamera,
    direct_input::{Model, ModelImage, Observation, Point},
};
use crate::video::panorama::PosedImage;
use rusqlite::{params, Connection};
use std::{collections::BTreeMap, io::Write};

const POINTS: usize = 32;

fn fixture_points() -> usize {
    if host().is_ok_and(|h| h.scenario.review_fixture) {
        256
    } else {
        POINTS
    }
}

pub(super) fn geometry_compute(h: &Harness, args: &[String]) -> Result<String> {
    use ooo_splat_inference::geometry_job as job;
    let path = safe_path(
        &h.root,
        Path::new(super::engine::argument(args, "--geometry-request")?),
    )?;
    let request = job::Request::read(&path).map_err(invalid)?;
    safe_path(&h.root, &request.project_root)?;
    safe_path(&h.root, &request.directory().map_err(invalid)?)?;
    if !h.scenario.geometry_compute {
        return Err(invalid("undeclared geometry compute worker"));
    }
    let device = h
        .adapters
        .iter()
        .filter(|adapter| adapter.cubecl_device().is_some())
        .map(gpu::Adapter::geometry_binding)
        .find(|binding| *binding == request.device)
        .ok_or_else(|| invalid("unknown simulated Vulkan binding"))?;
    let mut messages = String::new();
    let mut stats = job::Stats::default();
    let output=job::execute_reference_observed(&request,&tokio_util::sync::CancellationToken::new(),|a,b| {
        messages.push_str(&format!("{}\n",json!({"version":job::VERSION,"event":"geometryProgress","jobId":request.job_id,"current":a,"total":b})));
    }, &mut stats).map_err(invalid)?;
    request
        .seal(
            device.name.clone(),
            output,
            job::Stats {
                // External GPU execution is simulated, but the actual
                // reference scheduler must have traversed a nonempty domain.
                // Bind the simulated dispatch evidence to those real links,
                // rather than claiming work for a no-op capability fixture.
                dispatches: u64::from(stats.candidate_links > 0),
                pairs: stats.candidate_links,
                ..stats
            },
        )
        .map_err(invalid)?;
    messages.push_str(&format!(
        "{}\n",
        json!({"event":"geometryAdapterObserved","jobId":request.job_id,"adapter":device.name,
            "backend":device.backend,"adapterPciBusId":device.pci_bus_id,"vendorId":device.vendor_id,
            "deviceId":device.device_id})
    ));
    Ok(messages)
}
pub(super) const BRUSH_FIXTURE: &[u8] = b"E2E placeholder, never executable";
pub(super) const RESOURCE_FIXTURE: &[u8] = b"E2E simulated resource, never loaded";

pub(super) fn prepare_inputs(h: &Harness) -> Result<()> {
    std::fs::create_dir_all(h.root.join("fixtures"))?;
    let preserve_missing_videos = std::env::var_os("OOOSPLAT_E2E_KEEP_MISSING_VIDEOS")
        .is_some_and(|value| value == "1")
        && !h.calls.lock().unwrap().is_empty();
    let paths = crate::engines::EnginePaths::from_root(h.root.join("engines"));
    for path in [&paths.ffmpeg, &paths.ffprobe, &paths.colmap, &paths.brush] {
        std::fs::create_dir_all(path.parent().unwrap())?;
        if !path.exists() {
            if h.scenario.geometry_bundled && path == &paths.brush {
                std::fs::copy(
                    Path::new(env!("CARGO_MANIFEST_DIR")).join("../engines/brush/brush_app.exe"),
                    path,
                )?;
            } else {
                std::fs::write(path, BRUSH_FIXTURE)?;
            }
        }
    }
    if h.scenario.geometry_bundled {
        // The simulated process boundary still uses the real admission checks,
        // build-time resource lock, Dawn binding request and asset hashes.
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../engines/inference/bundle");
        let manifest = source.join("resources.json");
        let resources = ooo_splat_inference::Resources::read(&manifest).map_err(invalid)?;
        let dir = h.root.join("engines/geometry");
        for asset in resources.assets() {
            let file = dir.join(&asset.path);
            if !file.try_exists()? {
                std::fs::create_dir_all(file.parent().unwrap())?;
                std::fs::copy(source.join(&asset.path), file)?;
            }
        }
        if !dir.join("resources.json").try_exists()? {
            std::fs::copy(manifest, dir.join("resources.json"))?;
        }
    } else if h.scenario.geometry {
        use ooo_splat_inference as inference;
        // The native test process supplies external facts only. No ONNX DLL,
        // executable or model weights are opened by any real engine in E2E.
        let dir = h.root.join("engines/geometry");
        std::fs::create_dir_all(&dir)?;
        let placeholder = |name: &str| -> Result<inference::Asset> {
            let path = dir.join(name);
            if !path.exists() {
                std::fs::write(&path, RESOURCE_FIXTURE)?;
            }
            Ok(inference::Asset {
                sha256: inference::sha256(&path).map_err(invalid)?,
                path,
            })
        };
        let resources = inference::Resources {
            version: inference::PROTOCOL_VERSION,
            bundled: false,
            platform: std::env::consts::OS.into(),
            architecture: std::env::consts::ARCH.into(),
            worker: placeholder("ooo-splat-inference.exe")?,
            runtime: placeholder("onnxruntime.dll")?,
            runtime_version: if h.scenario.geometry_webgpu {
                "1.24.4"
            } else {
                "1.24.fixture"
            }
            .into(),
            brush_sha256: inference::sha256(&paths.brush).map_err(invalid)?,
            models: BTreeMap::from([(
                inference::MOGE2_MODEL_ID.into(),
                inference::ModelResources {
                    graphs: BTreeMap::from([("geometry".into(), placeholder("model.onnx")?)]),
                    auxiliary: vec![],
                },
            )]),
            runtime_libraries: vec![],
            cuda: false,
            webgpu: if h.scenario.geometry_webgpu {
                Some(inference::WebGpuResources {
                    plugin: placeholder("test-webgpu.dll")?,
                    adapters: BTreeMap::from([(3, "E2E GPU 0".into())]),
                    auto_bind: false,
                    dawn_backend: None,
                })
            } else {
                None
            },
            directml: false,
            geometry_compute_protocol: h
                .scenario
                .geometry_compute
                .then_some(inference::geometry_job::ERP_PARENT_CAPABILITY),
        };
        save_evidence(&dir.join("resources.json"), &resources)?;
    }
    std::fs::write(
        h.root.join("engines/vocabulary.bin"),
        b"E2E vocabulary fixture",
    )?;
    for i in &h.scenario.inputs {
        // A three-frame ERP fixture above 4096 pixels is needed to distinguish
        // native Detailed faces from the historical 1024 cap. Do not lift the
        // general small-fixture limit or allow this size for long videos.
        let short_large_erp = i.erp
            && i.kind == "video"
            && i.width <= 4608
            && i.height.checked_mul(2) == Some(i.width)
            && i.duration * i.fps <= 3.;
        if i.count < 1
            || i.count > 200
            || i.width < 8
            || i.height < 8
            || ((i.width > 2048 || i.height > 2048) && !short_large_erp)
            || !i.fps.is_finite()
            || i.fps <= 0.
            || !i.duration.is_finite()
            || i.duration <= 0.
            || i.duration * i.fps > 500.
        {
            return Err(invalid(
                "fixture size or timing exceeds the small-test budget",
            ));
        }
        if !i.timestamps.is_empty()
            && (i.timestamps.len() != (i.fps * i.duration).round() as usize
                || i.timestamps.iter().any(|v| !v.is_finite())
                || i.timestamps.windows(2).any(|p| p[1] <= p[0]))
        {
            return Err(invalid("invalid fixture timestamps"));
        }
        let path = safe_path(&h.root, &h.root.join("fixtures").join(&i.name))?;
        std::fs::create_dir_all(path.parent().ok_or_else(|| invalid("fixture parent"))?)?;
        if i.kind == "video" {
            if !preserve_missing_videos && !path.exists() {
                std::fs::write(
                    path,
                    b"OOOSplat E2E video identity; metadata supplied by process adapter",
                )?;
            }
        } else if i.kind == "images" {
            std::fs::create_dir_all(&path)?;
            for n in 0..i.count {
                let (mut w, h) = if i.portrait && n % 2 == 1 {
                    (i.height, i.width)
                } else {
                    (i.width, i.height)
                };
                if i.mismatched_dimensions && n == i.count - 1 {
                    w += 1;
                }
                let p = path.join(format!(
                    "image-{n:04}.{}",
                    if i.jpeg { "jpg" } else { "png" }
                ));
                if !p.exists() {
                    write_image_tagged(
                        &p,
                        w,
                        h,
                        i.alpha,
                        i.transparent,
                        i.name.bytes().fold(n as u8, u8::wrapping_add),
                    )?;
                    if let Some(focal) = i.focal_mm {
                        tag_camera(&p, focal)?;
                    }
                }
            }
        } else {
            return Err(invalid("unknown fixture kind"));
        }
    }
    Ok(())
}
fn tag_camera(path: &Path, focal: u16) -> Result<()> {
    use exif::{Field, In, Rational, Tag, Value};
    use image::ImageEncoder;
    let mut tags = exif::experimental::Writer::new();
    let model = Field {
        tag: Tag::Model,
        ifd_num: In::PRIMARY,
        value: Value::Ascii(vec![b"Fixture lens".to_vec()]),
    };
    let lens = Field {
        tag: Tag::FocalLength,
        ifd_num: In::PRIMARY,
        value: Value::Rational(vec![Rational {
            num: focal as u32,
            denom: 1,
        }]),
    };
    tags.push_field(&model);
    tags.push_field(&lens);
    let mut tiff = std::io::Cursor::new(Vec::new());
    tags.write(&mut tiff, true).map_err(invalid)?;
    let img = image::open(path).map_err(invalid)?;
    let file = std::fs::File::create(path)?;
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("jpg"))
    {
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(file, 95);
        encoder
            .set_exif_metadata(tiff.into_inner())
            .map_err(invalid)?;
        return encoder.encode_image(&img).map_err(invalid);
    }
    let mut encoder = image::codecs::png::PngEncoder::new(file);
    encoder
        .set_exif_metadata(tiff.into_inner())
        .map_err(invalid)?;
    encoder
        .write_image(
            img.as_bytes(),
            img.width(),
            img.height(),
            img.color().into(),
        )
        .map_err(invalid)
}

pub(super) fn write_image(
    path: &Path,
    width: u32,
    height: u32,
    alpha: bool,
    transparent: bool,
) -> Result<()> {
    write_image_tagged(path, width, height, alpha, transparent, 100)
}
pub(super) fn write_image_tagged(
    path: &Path,
    width: u32,
    height: u32,
    alpha: bool,
    transparent: bool,
    tag: u8,
) -> Result<()> {
    std::fs::create_dir_all(
        path.parent()
            .ok_or_else(|| invalid("image without parent"))?,
    )?;
    let img = image::RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba([
            (x % 255) as u8,
            (y % 255) as u8,
            tag,
            if transparent && x < width / 4 { 0 } else { 255 },
        ])
    });
    let dynamic = if alpha {
        image::DynamicImage::ImageRgba8(img)
    } else {
        image::DynamicImage::ImageRgb8(image::DynamicImage::ImageRgba8(img).to_rgb8())
    };
    dynamic.save(path).map_err(invalid)
}
fn sql<T>(value: rusqlite::Result<T>) -> Result<T> {
    value.map_err(invalid)
}
fn schema(db: &Connection) -> Result<()> {
    sql(db.execute_batch("CREATE TABLE IF NOT EXISTS rigs(rig_id INTEGER PRIMARY KEY,ref_sensor_type INTEGER NOT NULL,ref_sensor_id INTEGER NOT NULL); CREATE TABLE IF NOT EXISTS rig_sensors(rig_id INTEGER,sensor_type INTEGER,sensor_id INTEGER); CREATE TABLE IF NOT EXISTS frames(frame_id INTEGER PRIMARY KEY,rig_id INTEGER NOT NULL); CREATE TABLE IF NOT EXISTS frame_data(frame_id INTEGER NOT NULL,sensor_id INTEGER NOT NULL,sensor_type INTEGER NOT NULL,data_id INTEGER PRIMARY KEY);"))?;
    sql(db.execute_batch("CREATE TABLE IF NOT EXISTS cameras(camera_id INTEGER PRIMARY KEY,model INTEGER NOT NULL,width INTEGER NOT NULL,height INTEGER NOT NULL,params BLOB NOT NULL,prior_focal_length INTEGER NOT NULL); CREATE TABLE IF NOT EXISTS images(image_id INTEGER PRIMARY KEY,name TEXT NOT NULL UNIQUE,camera_id INTEGER NOT NULL); CREATE TABLE IF NOT EXISTS keypoints(image_id INTEGER PRIMARY KEY,rows INTEGER NOT NULL,cols INTEGER NOT NULL,data BLOB); CREATE TABLE IF NOT EXISTS descriptors(image_id INTEGER PRIMARY KEY,type INTEGER DEFAULT 0,rows INTEGER NOT NULL,cols INTEGER NOT NULL,data BLOB); CREATE TABLE IF NOT EXISTS matches(pair_id INTEGER PRIMARY KEY,rows INTEGER,cols INTEGER,data BLOB); CREATE TABLE IF NOT EXISTS two_view_geometries(pair_id INTEGER PRIMARY KEY,rows INTEGER,cols INTEGER,data BLOB,config INTEGER DEFAULT 2);"))?;
    Ok(())
}
fn xy(n: usize) -> (f64, f64) {
    if host().is_ok_and(|h| h.scenario.review_fixture) {
        return (32.0 + (n % 16) as f64, 8.0 + (n / 16) as f64);
    }
    if host().is_ok_and(|h| h.scenario.geometry) {
        // Two samples in every 4x4 coverage tile of the 256x256 fixture.
        return (
            16. + (n % 4) as f64 * 64. + (n / 16) as f64 * 12.,
            16. + (n / 4 % 4) as f64 * 64.,
        );
    }
    (8. + (n % 8) as f64, 8. + (n / 8) as f64)
}

pub(super) fn undistort(args: &[String]) -> Result<String> {
    let input = PathBuf::from(engine::argument(args, "--input_path")?);
    let images = PathBuf::from(engine::argument(args, "--image_path")?);
    let output = PathBuf::from(engine::argument(args, "--output_path")?);
    let mut model = crate::reconstruction::direct_input::read_model(&input)?;
    // The fixture's radial coefficient is zero: this exact pinhole conversion
    // needs no resampling. Refuse to simulate nonzero distortion by relabeling.
    for camera in &mut model.cameras {
        if camera.model_id != 2 || camera.params.len() != 4 || camera.params[3] != 0.0 {
            return Err(invalid("unexpected undistortion fixture"));
        }
        let [f, cx, cy, _] = camera.params.as_slice() else {
            unreachable!()
        };
        camera.params = vec![*f, *f, *cx, *cy];
        camera.model_id = 1;
        camera.model = "PINHOLE".into();
    }
    for view in &model.images {
        let dest = output.join("images").join(&view.pose.name);
        std::fs::create_dir_all(dest.parent().unwrap())?;
        std::fs::copy(images.join(&view.pose.name), dest)?;
    }
    model.write(&output.join("sparse"))?;
    Ok("Undistortion fixture complete\n".into())
}

fn dawn_device<'a>(
    h: &'a Harness,
    request: &ooo_splat_inference::Request,
) -> Option<(u32, &'a gpu::Adapter)> {
    let ooo_splat_inference::Device::WebGpu { index } = request.device else {
        return None;
    };
    // The saved recipe may retain an older Dawn index. The bound execution
    // index addresses the adapter in this run's independent inventory.
    let index = request
        .webgpu_binding
        .as_ref()
        .map_or(index, |binding| binding.adapter_index);
    h.adapters
        .iter()
        .find(|adapter| adapter.dawn_index == Some(index))
        .map(|adapter| (index, adapter))
}

pub(super) fn matches_fixture_gpu(h: &Harness, request: &ooo_splat_inference::Request) -> bool {
    let Some((_, adapter)) = dawn_device(h, request) else {
        return false;
    };
    if let Some(binding) = &request.webgpu_binding {
        return adapter.dawn_pci_bus_id() == Some(binding.pci_bus_id.as_str())
            && adapter.vendor_id == binding.vendor_id
            && adapter.device_id == binding.device_id
            && request.expected_adapter.as_deref() == Some(adapter.name.as_str());
    }
    if h.scenario.geometry_bundled {
        request.expected_adapter.as_deref() == Some(adapter.name.as_str())
    } else {
        h.scenario.geometry_webgpu && request.expected_adapter.is_none()
    }
}

pub(super) fn probe_adapter(
    h: &Harness,
    args: &[String],
    outcome: &str,
) -> Result<(i32, String, String)> {
    use ooo_splat_inference as inference;
    let path = safe_path(
        &h.root,
        Path::new(engine::argument(args, "--probe-webgpu")?),
    )?;
    let request: inference::Request = serde_json::from_slice(&std::fs::read(path)?)?;
    let manifest = safe_path(&h.root, &request.resource_manifest)?;
    let resources = inference::Resources::read(&manifest).map_err(invalid)?;
    let inference::Device::WebGpu { .. } = request.device else {
        return Err(invalid("invalid probe device"));
    };
    resources
        .expected_adapter(&request)
        .map_err(invalid)?
        .ok_or_else(|| invalid("missing probe target"))?;
    if !h.scenario.geometry_bundled
        || !resources.bundled
        || request.version != inference::PROTOCOL_VERSION
        || request.model_id != inference::MOGE2_MODEL_ID
        || request.job_id.is_empty()
        || !matches!(&request.model, inference::ModelRequest::Moge2{ images, .. } if images.is_empty())
        || inference::sha256(&manifest).map_err(invalid)? != request.resource_sha256
    {
        return Err(invalid("invalid bundled adapter probe request"));
    }
    let event = |stage, phase| {
        format!(
            "{}\n",
            json!({"version":1,"jobId":request.job_id,"event":"probeNative","device":request.device,"stage":stage,"phase":phase})
        )
    };
    let mut stdout = event("provider", "enter")
        + &event("provider", "returned")
        + &event("device", "enter")
        + &event("device", "returned")
        + &event("session", "enter");
    let count = h.adapters.iter().filter(|a| a.dawn_index.is_some()).count();
    let Some((index, actual)) = dawn_device(h, &request) else {
        return Ok((
            inference::GPU_INCOMPATIBLE_EXIT,
            stdout + &event("session", "failed"),
            format!(
                "WebGPU adapter index is out of range; Dawn enumerated {count} adapter(s)\n{}",
                r#"{"event":"webgpuIncompatible","reason":"adapter_unavailable"}"#
            ),
        ));
    };
    let selection = format!("WebGPU EP selected physical adapter index {index} of {count}\n");
    let outcome = if outcome == "success" {
        actual.probe_failure.as_deref().unwrap_or(outcome)
    } else {
        outcome
    };
    if outcome == "success" && !matches_fixture_gpu(h, &request) {
        return Ok((
            inference::GPU_INCOMPATIBLE_EXIT,
            stdout + &event("session", "returned"),
            selection + r#"{"event":"webgpuIncompatible","reason":"adapter_unconfirmed"}"#,
        ));
    }
    let (code, stderr) = match outcome {
        "dxc" => {
            stdout += &event("session", "failed");
            (1, "DXC compile failed with E_FAIL")
        }
        "queue_oom" => (
            0xc0000409u32 as i32,
            "D3D12 CreateCommandQueue failed with E_OUTOFMEMORY",
        ),
        "fail_fast" => (0xc0000409u32 as i32, "native fail-fast"),
        "crash" => (0xc0000005u32 as i32, "native access violation"),
        "success" => {
            stdout += &event("session", "returned");
            stdout += &event("matMul", "enter");
            stdout += &event("matMul", "returned");
            stdout += &format!(
                "{}\n",
                json!({"version":1,"jobId":request.job_id,"event":"adapterQualified","adapter":actual.name,"index":index,
                    "adapterPciBusId":actual.dawn_pci_bus_id(),"bindingEvidence":"processNode","gpuComputeNodes":1,"provider":"WebGPU"})
            );
            (0, "")
        }
        _ => return Err(invalid("unexpected probe scenario or physical adapter")),
    };
    Ok((code, stdout, selection + stderr))
}

pub(super) fn geometry_maps(h: &Harness, args: &[String]) -> Result<(i32, String, String)> {
    use ooo_splat_inference as inference;
    let request: inference::Request =
        serde_json::from_reader(std::fs::File::open(engine::argument(args, "--request")?)?)?;
    for path in [
        &request.input_root,
        &request.output_root,
        &request.resource_manifest,
    ] {
        safe_path(&h.root, path)?;
    }
    if !h.scenario.geometry
        || request.model_id != inference::MOGE2_MODEL_ID
        || request.version != inference::PROTOCOL_VERSION
        || inference::sha256(&request.resource_manifest).map_err(invalid)?
            != request.resource_sha256
    {
        return Err(invalid("invalid geometry request"));
    }
    if !(request.device == inference::Device::Cpu && request.expected_adapter.is_none())
        && !matches_fixture_gpu(h, &request)
    {
        // The direct request can be the first native check of a hinted Dawn
        // index. A well-formed binding can still find a different adapter.
        if !h.scenario.geometry_bundled
            || !matches!(request.device, inference::Device::WebGpu { .. })
            || request.webgpu_binding.is_none()
            || request.expected_adapter.is_none()
        {
            return Err(invalid("invalid geometry device request"));
        }
        let observed = dawn_device(h, &request);
        let reason = if observed.is_some() {
            "adapter_unconfirmed"
        } else {
            "adapter_unavailable"
        };
        let mut stderr = String::new();
        if let Some((index, _)) = observed {
            let count = h.adapters.iter().filter(|a| a.dawn_index.is_some()).count();
            stderr = format!("WebGPU EP selected physical adapter index {index} of {count}\n");
        }
        stderr.push_str(&format!(
            "{}\n",
            json!({"event":"webgpuIncompatible","reason":reason})
        ));
        return Ok((inference::GPU_INCOMPATIBLE_EXIT, String::new(), stderr));
    }
    let inference::ModelRequest::Moge2 { images, normals } = &request.model;
    if super::engine::is_capability_path(&request.input_root) {
        if images.len() != 1
            || images[0].name != "sample.png"
            || (images[0].camera.width, images[0].camera.height) != (320, 240)
            || !*normals
        {
            return Err(invalid("invalid isolated inference capability fixture"));
        }
    } else {
        let parent = request
            .input_root
            .parent()
            .ok_or_else(|| invalid("missing inference image parent"))?;
        let masked = parent
            .file_name()
            .is_some_and(|name| name == "moge-mask-inputs");
        let dataset = if masked {
            let dataset = parent
                .parent()
                .ok_or_else(|| invalid("missing masked dataset"))?
                .join("dataset");
            safe_path(&h.root, &dataset)?;
            let signature = dataset.join("inputs-dataset.json");
            let hash = inference::sha256(&signature).map_err(invalid)?;
            let key = request
                .input_root
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| invalid("invalid masked input identity"))?;
            let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&signature)?)?;
            if !key
                .strip_prefix(&format!("{hash}-"))
                .and_then(|max| max.parse::<u32>().ok())
                .is_some_and(|max| max > 0)
                || !value[1]["mask_training"].is_object()
            {
                return Err(invalid(
                    "masked inference identity is not bound to its dataset",
                ));
            }
            dataset
        } else {
            parent.to_owned()
        };
        let model = crate::reconstruction::direct_input::read_model(&dataset.join("sparse/0"))?;
        if images.len() != model.images.len() {
            return Err(invalid("inference was not scoped to registered views"));
        }
        if masked {
            let names: std::collections::BTreeSet<_> = model
                .images
                .iter()
                .map(|view| view.pose.name.as_str())
                .collect();
            if images
                .iter()
                .map(|view| view.name.as_str())
                .collect::<std::collections::BTreeSet<_>>()
                != names
            {
                return Err(invalid("masked inference view membership mismatch"));
            }
            for input in images {
                let view = model
                    .images
                    .iter()
                    .find(|view| view.pose.name == input.name)
                    .ok_or_else(|| invalid("unknown masked view"))?;
                let camera = model
                    .cameras
                    .iter()
                    .find(|cam| cam.id == view.pose.camera_id)
                    .ok_or_else(|| invalid("missing masked camera"))?;
                let (fx, fy, cx, cy) = match (camera.model_id, camera.params.as_slice()) {
                    (0, [f, cx, cy]) => (*f, *f, *cx, *cy),
                    (1, [fx, fy, cx, cy]) => (*fx, *fy, *cx, *cy),
                    _ => return Err(invalid("non-pinhole masked inference")),
                };
                let sx = f64::from(input.camera.width) / camera.width as f64;
                let sy = f64::from(input.camera.height) / camera.height as f64;
                if sx > 1.0
                    || sy > 1.0
                    || [
                        (input.camera.fx, fx * sx),
                        (input.camera.fy, fy * sy),
                        (input.camera.cx, cx * sx),
                        (input.camera.cy, cy * sy),
                    ]
                    .iter()
                    .any(|(a, b)| (a - b).abs() > 1e-8)
                {
                    return Err(invalid("masked inference camera scaling mismatch"));
                }
            }
        }
    }
    for input in images {
        let source = request
            .input_root
            .join(inference::relative_name(&input.name).map_err(invalid)?);
        safe_path(&h.root, &source)?;
        if inference::sha256(&source).map_err(invalid)? != input.sha256
            || !input.camera.valid()
            || image::image_dimensions(&source).map_err(invalid)?
                != (input.camera.width, input.camera.height)
        {
            return Err(invalid("inference image identity mismatch"));
        }
        let dir = inference::receipt_dir(&request, input, *normals).map_err(invalid)?;
        safe_path(&h.root, &dir)?;
        if inference::read_receipt(&request, input, *normals)
            .map_err(invalid)?
            .is_some()
        {
            continue;
        }
        std::fs::create_dir_all(&dir)?;
        // Real MoGe receipts are capped independently of Brush's raster.
        // Keep the mock within that protocol for large-image scenarios;
        // never derive the output from the expected training recipe.
        let scale = (inference::MOGE2_MAX_EDGE as f64
            / input.camera.width.max(input.camera.height) as f64)
            .min(1.0);
        let width = (input.camera.width as f64 * scale).round().max(1.0) as u32;
        let height = (input.camera.height as f64 * scale).round().max(1.0) as u32;
        let depth = dir.join("depth.png");
        image::ImageBuffer::from_pixel(width, height, image::Luma([32767u16]))
            .save(&depth)
            .map_err(invalid)?;
        let normal = if *normals {
            let p = dir.join("normal.png");
            image::RgbImage::from_pixel(width, height, image::Rgb([128, 128, 0]))
                .save(&p)
                .map_err(invalid)?;
            Some(inference::MapFile {
                sha256: inference::sha256(&p).map_err(invalid)?,
                width,
                height,
            })
        } else {
            None
        };
        save_evidence(
            &dir.join("receipt.json"),
            &inference::ImageReceipt {
                version: inference::PROTOCOL_VERSION,
                input_identity: inference::image_identity(&request, input, *normals)
                    .map_err(invalid)?,
                depth: inference::MapFile {
                    sha256: inference::sha256(&depth).map_err(invalid)?,
                    width,
                    height,
                },
                normal,
            },
        )?;
    }
    let backend = dawn_device(h, &request).map(|(index, actual)| {
        format!(
            "{}\n",
            json!({"version":1,"jobId":request.job_id,"event":"backendVerified","provider":"WebGPU",
                "gpuComputeNodes":1,"adapter":actual.name,"index":index,"adapterPciBusId":actual.dawn_pci_bus_id(),
                "bindingEvidence":"processNode"})
        )
    });
    let stdout = backend
        .into_iter()
        .chain((1..=images.len()).map(|current| {
            format!(
                "{}\n",
                serde_json::json!({
                    "version": inference::PROTOCOL_VERSION,
                    "event": "imageComplete",
                    "jobId": request.job_id,
                    "current": current,
                    "total": images.len(),
                })
            )
        }))
        .collect();
    Ok((0, stdout, String::new()))
}
pub(super) fn features(args: &[String]) -> Result<String> {
    let database = engine::argument(args, "--database_path")?;
    let images = PathBuf::from(engine::argument(args, "--image_path")?);
    let db = sql(Connection::open(database))?;
    schema(&db)?;
    let names = if let Ok(list) = engine::argument(args, "--image_list_path") {
        std::fs::read_to_string(list)?
            .lines()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>()
    } else {
        crate::video::list_images(&images)?
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    };
    let mut camera = engine::argument(args, "--ImageReader.existing_camera_id")
        .ok()
        .and_then(|n| n.parse::<u32>().ok());
    for name in &names {
        if sql(
            db.query_row("SELECT COUNT(*) FROM images WHERE name=?1", [name], |r| {
                r.get::<_, u32>(0)
            }),
        )? > 0
        {
            continue;
        }
        let (w, h) = image::image_dimensions(images.join(name)).map_err(invalid)?;
        let model = engine::argument(args, "--ImageReader.camera_model").unwrap_or("SIMPLE_RADIAL");
        if !matches!(model, "SPHERICAL" | "EQUIRECTANGULAR" | "SIMPLE_RADIAL") {
            return Err(invalid(
                "fixture adapter does not support this camera model",
            ));
        }
        let params = if let Ok(parameters) = engine::argument(args, "--ImageReader.camera_params") {
            parameters
                .split(',')
                .map(str::parse::<f64>)
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(invalid)?
        } else if model == "SPHERICAL" || model == "EQUIRECTANGULAR" {
            vec![w as f64, h as f64]
        } else {
            vec![w.max(h) as f64 * 0.8, w as f64 / 2., h as f64 / 2., 0.]
        };
        if camera.is_none() {
            let id = sql(db.query_row(
                "SELECT COALESCE(MAX(camera_id),0)+1 FROM cameras",
                [],
                |r| r.get::<_, u32>(0),
            ))?;
            let bytes = params
                .into_iter()
                .flat_map(f64::to_le_bytes)
                .collect::<Vec<_>>();
            sql(db.execute(
                "INSERT INTO cameras VALUES(?1,?2,?3,?4,?5,1)",
                params![
                    id,
                    if model == "SPHERICAL" || model == "EQUIRECTANGULAR" {
                        17
                    } else {
                        2
                    },
                    w,
                    h,
                    bytes
                ],
            ))?;
            camera = Some(id);
        }
        let id = sql(
            db.query_row("SELECT COALESCE(MAX(image_id),0)+1 FROM images", [], |r| {
                r.get::<_, u32>(0)
            }),
        )?;
        sql(db.execute(
            "INSERT INTO images VALUES(?1,?2,?3)",
            params![id, name, camera],
        ))?;
        sql(db.execute("INSERT OR IGNORE INTO rigs VALUES(?1,0,?1)", [camera]))?;
        sql(db.execute("INSERT INTO frames VALUES(?1,?2)", params![id, camera]))?;
        sql(db.execute(
            "INSERT INTO frame_data VALUES(?1,?2,0,?1)",
            params![id, camera],
        ))?;
        let keypoints = (0..fixture_points())
            .flat_map(|n| {
                let (x, y) = xy(n);
                [x as f32, y as f32]
            })
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>();
        sql(db.execute(
            "INSERT INTO keypoints VALUES(?1,?2,2,?3)",
            params![id, fixture_points(), keypoints],
        ))?;
        sql(db.execute(
            "INSERT INTO descriptors(image_id,rows,cols,data) VALUES(?1,?2,128,?3)",
            params![id, fixture_points(), vec![0_u8; fixture_points() * 128]],
        ))?;
        lifecycle::partial(
            Path::new(database),
            "features",
            names.iter().position(|n| n == name).unwrap() + 1,
            names.len(),
        )?;
    }
    Ok(names
        .iter()
        .enumerate()
        .map(|(n, _)| format!("Processed file [{}/{}]\n", n + 1, names.len()))
        .collect())
}
pub(super) fn matches(args: &[String]) -> Result<String> {
    let database = PathBuf::from(engine::argument(args, "--database_path")?);
    let db = sql(Connection::open(&database))?;
    let mut q = sql(db.prepare("SELECT image_id,name FROM images ORDER BY image_id"))?;
    let rows = sql(q.query_map([], |r| Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?))))?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(invalid)?;
    let lookup = rows
        .iter()
        .map(|(id, name)| (name.as_str(), *id))
        .collect::<BTreeMap<_, _>>();
    let mut pairs = std::collections::BTreeSet::new();
    if args.first().is_some_and(|op| op == "matches_importer") {
        let text = std::fs::read_to_string(engine::argument(args, "--match_list_path")?)?;
        for line in text.lines().filter(|l| !l.is_empty()) {
            let names = line.split_whitespace().collect::<Vec<_>>();
            if names.len() != 2 || names[0] == names[1] {
                return Err(invalid("invalid requested match pair"));
            }
            let a = *lookup
                .get(names[0])
                .ok_or_else(|| invalid("unknown pair image"))?;
            let b = *lookup
                .get(names[1])
                .ok_or_else(|| invalid("unknown pair image"))?;
            pairs.insert((a.min(b), a.max(b)));
        }
    } else if args.first().is_some_and(|op| op == "sequential_matcher") {
        let mut ordered = rows.iter().collect::<Vec<_>>();
        ordered.sort_by_key(|(_, name)| name);
        for (index, (a, _)) in ordered.iter().enumerate() {
            for exponent in 0..10 {
                if let Some((b, _)) = ordered.get(index + (1 << exponent)) {
                    pairs.insert(((*a).min(*b), (*a).max(*b)));
                }
            }
        }
    } else {
        for (index, (a, _)) in rows.iter().enumerate() {
            for (b, _) in rows.iter().skip(index + 1) {
                pairs.insert(((*a).min(*b), (*a).max(*b)));
            }
        }
    }
    let total = pairs.len();
    let mut transaction = false;
    let mut observed = std::collections::BTreeSet::new();
    for (index, (a, b)) in pairs.into_iter().enumerate() {
        if !transaction {
            sql(db.execute_batch("BEGIN"))?;
            transaction = true;
        }
        let pair_id = a as u64 * 2_147_483_647 + b as u64;
        let bytes = (0..fixture_points() as u32)
            .flat_map(|n| [n, n])
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        sql(db.execute(
            "INSERT OR REPLACE INTO matches VALUES(?1,?2,2,?3)",
            params![pair_id, fixture_points(), bytes],
        ))?;
        sql(db.execute("INSERT OR REPLACE INTO two_view_geometries(pair_id,rows,cols,data,config) VALUES(?1,?2,2,?3,2)",params![pair_id,fixture_points(),bytes]))?;
        let first = rows.iter().find(|r| r.0 == a).unwrap().1.as_str();
        let second = rows.iter().find(|r| r.0 == b).unwrap().1.as_str();
        let batch = |name: &str| {
            name.find("_s")
                .map(|n| name[..(n + 7).min(name.len())].to_owned())
        };
        let op = if batch(first) == batch(second) {
            "matchingIntra"
        } else {
            "matchingCross"
        };
        if observed.insert(op) || index % 64 == 63 || index + 1 == total {
            sql(db.execute_batch("COMMIT"))?;
            transaction = false;
            lifecycle::partial(&database, op, index + 1, total)?;
        }
    }
    Ok(format!("Matching block [1/1] ({total} requested pairs)\n"))
}

/// The ordinary matcher still records every attempted raw pair, but geometric
/// verification rejects every cross-cluster edge for this test fixture.
pub(super) fn disconnected_matches(args: &[String]) -> Result<String> {
    let log = matches(args)?;
    let database = PathBuf::from(engine::argument(args, "--database_path")?);
    let db = sql(Connection::open(&database))?;
    sql(db.execute("UPDATE two_view_geometries SET rows=0, data=x'', config=0 WHERE (pair_id/2147483647-1)/3 != (pair_id%2147483647-1)/3", []))?;
    Ok(log)
}

/// Simulate an exit-zero producer with a single truncated matrix row. The
/// database itself remains readable so the application's validator must run.
pub(super) fn truncated_matrix(args: &[String], earlier_group: bool) -> Result<String> {
    let (log, statement) = match (args.first().map(String::as_str), earlier_group) {
        (Some("feature_extractor"), false) => (
            features(args)?,
            "UPDATE descriptors SET data=x'00' WHERE image_id=(SELECT MAX(image_id) FROM descriptors)",
        ),
        // Damage a previous group's row after its own postcheck passed. Only
        // the later whole-database validation can detect this inconsistency.
        (Some("feature_extractor"), true) => (
            features(args)?,
            "UPDATE descriptors SET data=x'00' WHERE image_id=(SELECT MIN(image_id) FROM descriptors)",
        ),
        (Some("exhaustive_matcher"), false) => (
            matches(args)?,
            "UPDATE matches SET data=x'00' WHERE pair_id=(SELECT MIN(pair_id) FROM matches)",
        ),
        _ => return Err(invalid("unsupported matrix fixture")),
    };
    let db = sql(Connection::open(engine::argument(args, "--database_path")?))?;
    if sql(db.execute(statement, []))? != 1 {
        return Err(invalid("missing matrix fixture row"));
    }
    Ok(format!("{log}E2E truncated matrix fixture\n"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MapperOutput {
    Normal,
    RejectedIntrinsics,
    EmptyThenValid,
    EmptyOnly,
    DanglingEmpty,
    BrokenNonempty,
}

#[cfg(test)]
pub(super) fn mapper(args: &[String], registered: Option<usize>) -> Result<String> {
    mapper_impl(
        args,
        registered,
        &std::collections::BTreeMap::new(),
        &lifecycle::Scope::default(),
        MapperOutput::Normal,
    )
}
pub(super) fn mapper_scoped(
    args: &[String],
    fault: Option<&Fault>,
    scope: &lifecycle::Scope,
) -> Result<String> {
    mapper_impl(
        args,
        fault.and_then(|f| f.registered),
        &fault
            .map(|f| f.registered_by_source.clone())
            .unwrap_or_default(),
        scope,
        MapperOutput::Normal,
    )
}
pub(super) fn mapper_fixture(
    args: &[String],
    scope: &lifecycle::Scope,
    output: MapperOutput,
) -> Result<String> {
    let registered = (output == MapperOutput::RejectedIntrinsics).then_some(2);
    mapper_impl(args, registered, &BTreeMap::new(), scope, output)
}
fn mapper_impl(
    args: &[String],
    registered: Option<usize>,
    limits: &BTreeMap<String, usize>,
    scope: &lifecycle::Scope,
    output: MapperOutput,
) -> Result<String> {
    let db = sql(Connection::open(engine::argument(args, "--database_path")?))?;
    let mut q = sql(db.prepare("SELECT image_id,name,camera_id FROM images ORDER BY image_id"))?;
    let mut rows = sql(q.query_map([], |r| {
        Ok((
            r.get::<_, u32>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, u32>(2)?,
        ))
    }))?
    .collect::<rusqlite::Result<Vec<_>>>()
    .map_err(invalid)?;
    if let Some(count) = registered {
        rows.truncate(count);
    }
    for (name, members) in lifecycle::source_members(scope) {
        if let Some(&limit) = limits.get(&name) {
            let mut seen = 0;
            let prefix = members
                .first()
                .and_then(|n| n.find("_s").map(|i| &n[..(i + 7).min(n.len())]));
            rows.retain(|(_, n, _)| {
                if members.contains(n) || prefix.is_some_and(|p| n.starts_with(p)) {
                    seen += 1;
                    seen <= limit
                } else {
                    true
                }
            });
        }
    }
    let mut cameras = BTreeMap::new();
    for (_, _, id) in &rows {
        let (model, w, h, bytes) = sql(db.query_row(
            "SELECT model,width,height,params FROM cameras WHERE camera_id=?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, i32>(0)?,
                    r.get::<_, u64>(1)?,
                    r.get::<_, u64>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
                ))
            },
        ))?;
        cameras.insert(
            *id,
            ColmapCamera {
                id: *id,
                model_id: model,
                model: if model == 17 {
                    "EQUIRECTANGULAR"
                } else {
                    "SIMPLE_RADIAL"
                }
                .into(),
                width: w,
                height: h,
                params: bytes
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|c| f64::from_le_bytes(*c))
                    .collect(),
            },
        );
    }
    let mut model = Model {
        cameras: cameras.into_values().collect(),
        images: rows
            .iter()
            .enumerate()
            .map(|(n, (id, name, camera))| ModelImage {
                pose: PosedImage {
                    id: *id,
                    camera_id: *camera,
                    name: name.clone(),
                    qvec: [1., 0., 0., 0.],
                    tvec: [n as f64 * 0.1, 0., 0.],
                },
                observations: (0..fixture_points())
                    .map(|i| {
                        let (x, y) = xy(i);
                        Observation {
                            x,
                            y,
                            point: Some(i as u64 + 1),
                        }
                    })
                    .collect(),
            })
            .collect(),
        points: (0..fixture_points())
            .map(|i| Point {
                id: i as u64 + 1,
                xyz: [i as f64 * 0.01, 0.2, 3.],
                rgb: [128; 3],
                error: 0.,
                track: rows.iter().map(|(id, _, _)| (*id, i as u32)).collect(),
            })
            .collect(),
    };
    if let Ok(input) = engine::argument(args, "--input_path") {
        let fixed = crate::reconstruction::direct_input::read_model(Path::new(input))?;
        for image in &mut model.images {
            if let Some(saved) = fixed
                .images
                .iter()
                .find(|i| i.pose.id == image.pose.id && i.pose.name == image.pose.name)
            {
                image.pose = saved.pose.clone();
            }
        }
        for camera in &mut model.cameras {
            if let Some(saved) = fixed.cameras.iter().find(|c| c.id == camera.id) {
                *camera = saved.clone();
            }
        }
    }
    if output == MapperOutput::RejectedIntrinsics {
        for camera in &mut model.cameras {
            if camera.model_id != 2 || camera.params.len() != 4 {
                return Err(invalid(
                    "expected SIMPLE_RADIAL for rejected-success fixture",
                ));
            }
            camera.params[3] = 1.9898736274790227;
        }
    }
    model.validate()?;
    let out = PathBuf::from(engine::argument(args, "--output_path")?);
    if matches!(
        output,
        MapperOutput::Normal | MapperOutput::RejectedIntrinsics
    ) {
        model.write(&out.join("0"))?;
    } else {
        // A real successful invocation can leave multiple numbered outputs.
        // Keep a healthy sibling even when the first model must be rejected.
        if output != MapperOutput::EmptyOnly {
            model.write(&out.join("1"))?;
        }
        if output != MapperOutput::BrokenNonempty {
            model.images.truncate(3);
            model.points.clear();
            for image in &mut model.images {
                for observation in &mut image.observations {
                    observation.point = None;
                }
            }
        }
        if matches!(
            output,
            MapperOutput::DanglingEmpty | MapperOutput::BrokenNonempty
        ) {
            let observation = model
                .images
                .first_mut()
                .and_then(|image| image.observations.first_mut())
                .ok_or_else(|| invalid("missing observation in broken Mapper fixture"))?;
            observation.point = Some(fixture_points() as u64 + 1);
        }
        model.write(&out.join("0"))?;
    }
    if output == MapperOutput::RejectedIntrinsics {
        return Ok("Registering initial image pair #1 and #2\nGlobal bundle adjustment\nDiscarding reconstruction due to bad initial pair\nFinding good initial image pair\nNo good initial image pair found.\n".into());
    }
    Ok(format!(
        "Registering initial image pair #1 and #2\nRegistering image #{} (num_reg_frames={})\n",
        rows.len(),
        rows.len()
    ))
}
pub(super) fn gaussian(path: &Path, count: usize) -> Result<()> {
    gaussian_tagged(path, count, 0)
}
pub(super) fn gaussian_tagged(path: &Path, count: usize, tag: u32) -> Result<()> {
    std::fs::create_dir_all(path.parent().ok_or_else(|| invalid("PLY parent"))?)?;
    let sh3 = host().is_ok_and(|h| h.scenario.sog_sh3_fixture);
    let mut file = std::fs::File::create(path)?;
    write!(
        file,
        "ply\nformat binary_little_endian 1.0\nelement vertex {count}\n"
    )?;
    for name in [
        "x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2", "opacity", "scale_0", "scale_1", "scale_2",
        "rot_0", "rot_1", "rot_2", "rot_3",
    ] {
        writeln!(file, "property float {name}")?;
    }
    if sh3 {
        for i in 0..45 {
            writeln!(file, "property float f_rest_{i}")?;
        }
    }
    writeln!(file, "end_header")?;
    let geometry = host().is_ok_and(|h| h.scenario.geometry);
    for n in 0..count {
        for v in [
            n as f32 * if geometry { 0.005 } else { 0.01 } + tag as f32 * 0.00001,
            0.,
            if geometry && n >= count / 2 { 3. } else { 1. },
            0.5,
            0.5,
            0.5,
            0.,
            if geometry { -4. } else { -2. },
            if geometry { -4. } else { -2. },
            if geometry { -4. } else { -2. },
            1.,
            0.,
            0.,
            0.,
        ] {
            file.write_all(&v.to_le_bytes())?;
        }
        if sh3 {
            for i in 0..45 {
                let coefficient = ((n * 13 + i * 17) % 97) as f32 / 97.0 - 0.5;
                file.write_all(&coefficient.to_le_bytes())?;
            }
        }
        if n == count / 2 {
            file.flush()?;
            file.sync_all()?;
            lifecycle::partial(path, "training", n + 1, count)?;
        }
    }
    file.flush()?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_specific_gaussians_are_deterministic_distinct_and_valid() {
        let directory = tempfile::tempdir().unwrap();
        let a = directory.path().join("a.ply");
        let b = directory.path().join("b.ply");
        let again = directory.path().join("again.ply");
        gaussian_tagged(&a, 64, 1001).unwrap();
        gaussian_tagged(&b, 64, 2001).unwrap();
        gaussian_tagged(&again, 64, 1001).unwrap();
        assert_ne!(std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
        assert_eq!(std::fs::read(&a).unwrap(), std::fs::read(&again).unwrap());
        for file in [a, b] {
            assert_eq!(
                crate::reconstruction::ply::inspect_gaussian_ply(&file)
                    .unwrap()
                    .splat_count,
                64
            );
        }
    }
    #[test]
    fn generated_results_pass_production_model_and_ply_validation() {
        let dir = tempfile::tempdir().unwrap();
        let frames = dir.path().join("frames");
        std::fs::create_dir(&frames).unwrap();
        for n in 0..3 {
            write_image(&frames.join(format!("{n}.png")), 96, 64, true, true).unwrap();
        }
        let db = dir.path().join("database.db");
        let args = vec![
            "--database_path".into(),
            db.display().to_string(),
            "--image_path".into(),
            frames.display().to_string(),
            "--ImageReader.camera_model".into(),
            "SIMPLE_RADIAL".into(),
        ];
        features(&args).unwrap();
        matches(&args).unwrap();
        let output = dir.path().join("sparse");
        let mut mapping = args;
        mapping.extend(["--output_path".into(), output.display().to_string()]);
        mapper(&mapping, None).unwrap();
        let model = crate::reconstruction::direct_input::read_model(&output.join("0")).unwrap();
        assert_eq!(model.images.len(), 3);
        assert_eq!(model.points.len(), POINTS);
        assert_eq!(model.cameras.len(), 1);
        let inspection =
            crate::reconstruction::direct_input::inspect(&crate::pipeline::inputs::ColmapInput {
                masks: None,
                model: output.join("0"),
                images: frames,
                database: Some(db),
                identity: None,
            })
            .unwrap();
        assert!(
            inspection.reshoot_eligible,
            "Simulated COLMAP output must pass the real rig/feature/model binding validator"
        );
        let ply = dir.path().join("final.ply");
        gaussian(&ply, 64).unwrap();
        assert_eq!(
            crate::reconstruction::ply::inspect_gaussian_ply(&ply)
                .unwrap()
                .splat_count,
            64
        );
    }
}
