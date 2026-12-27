//! Isolated, single-image SAM 2.1 Small segmentation, with optional
//! Grounding DINO Tiny detection. Model installation belongs to the host.
use super::{finish, probe, webgpu, Runtime};
use crate::{
    error,
    mask::{MaskModels, MaskPrompt, MaskReceipt, MaskRequest},
    sha256, Asset, Device, GpuCompatibility, MapFile, ModelRequest, Request, Resources, Result,
    MOGE2_MODEL_ID, PROTOCOL_VERSION,
};
use image::{imageops::FilterType, GrayImage, ImageFormat, RgbImage};
use ort::{session::Session, value::Tensor};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

mod detector;
mod people;
mod sam;
mod subject;
#[cfg(test)]
mod tests;

#[derive(Debug)]
pub struct EmptyMask;
impl std::fmt::Display for EmptyMask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("empty_mask")
    }
}
impl std::error::Error for EmptyMask {}

const SAM_ENCODER: &str = "vision_encoder.onnx";
const SAM_DECODER: &str = "prompt_encoder_mask_decoder.onnx";

fn checked_file(asset: &Asset, name: Option<&str>) -> Result<PathBuf> {
    let path = &asset.path;
    let leaf = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| error("Invalid asset path"))?;
    if !path.is_absolute() || name.is_some_and(|n| n != leaf) || asset.sha256.len() != 64 {
        return Err(error("Invalid mask asset"));
    }
    let root = path.parent().ok_or_else(|| error("Invalid asset root"))?;
    let file = crate::bundled_path(root, Path::new(leaf))?;
    if sha256(&file)? != asset.sha256 {
        return Err(error("Mask asset digest mismatch"));
    }
    Ok(file)
}

struct Graphs {
    encoder: PathBuf,
    decoder: PathBuf,
    detection: Option<(PathBuf, PathBuf)>,
}

impl Graphs {
    fn verify(models: &MaskModels, text: bool) -> Result<Self> {
        let encoder = checked_file(&models.encoder, Some(SAM_ENCODER))?;
        let decoder = checked_file(&models.decoder, Some(SAM_DECODER))?;
        for (graph, asset) in [
            (&encoder, &models.encoder_data),
            (&decoder, &models.decoder_data),
        ] {
            let data = graph.with_extension("onnx_data");
            if graph.parent() != encoder.parent()
                || checked_file(asset, data.file_name().and_then(|v| v.to_str()))? != data
            {
                return Err(error("Mismatched SAM external data"));
            }
        }
        let detection = match (&models.detector, &models.vocabulary, text) {
            (None, None, false) => None,
            (Some(d), Some(v), true) => {
                let graph = checked_file(d, Some("model.onnx"))?;
                let vocab = checked_file(v, Some("vocab.txt"))?;
                if graph.parent() != vocab.parent() || vocab.metadata()?.len() > 1024 * 1024 {
                    return Err(error("Invalid detector resources"));
                }
                Some((graph, vocab))
            }
            _ => return Err(error("Incomplete mask model request")),
        };
        Ok(Self {
            encoder,
            decoder,
            detection,
        })
    }
}

fn validate(req: &MaskRequest) -> Result<()> {
    if req.version != PROTOCOL_VERSION
        || req.job_id.is_empty()
        || req.job_id.len() > 128
        || req.job_id.chars().any(char::is_control)
        || !req.output_root.is_absolute()
        || !req.resource_manifest.is_absolute()
        || !req.image.path.is_absolute()
    {
        return Err(error("Invalid mask request"));
    }
    match (req.device, &req.expected_adapter, &req.webgpu_binding) {
        (Device::Cpu, None, None) => {}
        (Device::WebGpu { index }, Some(name), Some(binding))
            if index < 16
                && index == binding.adapter_index
                && !name.trim().is_empty()
                && if cfg!(target_os = "macos") {
                    binding.registry_id.is_some_and(|v| v != 0)
                } else {
                    !binding.pci_bus_id.is_empty()
                        && binding.vendor_id != 0
                        && binding.registry_id.is_none()
                } => {}
        _ => return Err(error("Unqualified mask device")),
    }
    match &req.prompt {
        MaskPrompt::Manual {
            positive,
            negative,
            bounds,
        } => {
            let valid = |v: &f32| (0.0..=1.).contains(v);
            if (positive.is_empty() && bounds.is_none())
                || positive.len() + negative.len() > 64
                || !positive.iter().chain(negative).flatten().all(valid)
                || bounds.is_some_and(|b| !b.iter().all(valid) || b[0] >= b[2] || b[1] >= b[3])
            {
                return Err(error("Invalid SAM prompt"));
            }
        }
        MaskPrompt::Text { text }
            if text.is_empty()
                || text.trim() != text
                || text.len() > 128
                || text.chars().any(char::is_control) =>
        {
            return Err(error("Invalid mask text"));
        }
        _ => {}
    }
    Ok(())
}

fn read_image(path: &Path) -> Result<RgbImage> {
    let reader = image::ImageReader::open(path)?.with_guessed_format()?;
    let (w, h) = reader.into_dimensions()?;
    if w == 0 || h == 0 || w.max(h) > 32768 || u64::from(w) * u64::from(h) > 100_000_000 {
        return Err(error("Invalid mask image dimensions"));
    }
    let mut reader = image::ImageReader::open(path)?.with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(w);
    limits.max_image_height = Some(h);
    reader.limits(limits);
    let rgb = reader.decode()?.into_rgb8();
    if rgb.dimensions() != (w, h) {
        return Err(error("Mask input changed"));
    }
    Ok(rgb)
}

// Both locked processors resize to a square, rescale RGB and use ImageNet
// statistics. Keep the full input dimensions for restoring mask logits.
fn pixels(image: &RgbImage, side: u32) -> Result<Tensor<f32>> {
    let scaled = image::imageops::resize(image, side, side, FilterType::Triangle);
    let size = side as usize;
    let area = size * size;
    let mut values = vec![0.; 3 * area];
    for (i, p) in scaled.pixels().enumerate() {
        for c in 0..3 {
            values[c * area + i] =
                (f32::from(p[c]) / 255. - [0.485, 0.456, 0.406][c]) / [0.229, 0.224, 0.225][c];
        }
    }
    Ok(Tensor::from_array(([1, 3, size, size], values))?)
}

fn graph<T>(
    runtime: &Runtime,
    path: &Path,
    run: impl FnOnce(&mut Session) -> Result<T>,
) -> Result<T> {
    let mut session = runtime.session(path)?;
    let before = runtime
        .webgpu
        .as_ref()
        .map(|b| b.before_model())
        .transpose()?
        .flatten();
    let output = run(&mut session).map_err(|e| webgpu::execution_error(runtime.device, e))?;
    if let Some(backend) = &runtime.webgpu {
        backend.verify_graph(&mut session, &runtime.trace.job, before)?;
    }
    Ok(output)
}

fn infer(
    runtime: &Runtime,
    graphs: &Graphs,
    image: &RgbImage,
    prompt: &MaskPrompt,
) -> Result<GrayImage> {
    let prompts = match prompt {
        MaskPrompt::Subject => return subject::segment(runtime, graphs, image),
        MaskPrompt::Manual {
            positive,
            negative,
            bounds,
        } => vec![sam::Prompt::new(positive, negative, *bounds)],
        MaskPrompt::People { panorama, shadows } => {
            return people::segment(runtime, graphs, image, *panorama, *shadows);
        }
        MaskPrompt::Text { text } => {
            let boxes = detector::with_image(runtime, graphs, image, |det| det.detect(text))?;
            if boxes.is_empty() {
                if text == "person" {
                    return Ok(GrayImage::new(image.width(), image.height()));
                }
                return Err(EmptyMask.into());
            }
            boxes
                .into_iter()
                .map(|b| sam::Prompt::new(&[], &[], Some(b)))
                .collect()
        }
    };
    sam::segment(runtime, graphs, image, &prompts)
}

// Only isolated mask requests may retry an exhausted WebGPU device on CPU.
// Never reinterpret host allocations, model/data faults or teardown errors
// as evidence about the adapter.
fn mask_error(
    device: Device,
    err: Box<dyn std::error::Error + Send + Sync>,
) -> Box<dyn std::error::Error + Send + Sync> {
    if !matches!(device, Device::WebGpu { .. }) || !err.is::<ort::Error>() {
        return err;
    }
    let message = err.to_string().to_ascii_lowercase();
    let has = |terms: &[&str]| terms.iter().any(|term| message.contains(*term));
    if has(&[
        "invalid graph",
        "invalid model",
        "invalid protobuf",
        "external data",
        "no such file",
        "permission denied",
        "access denied",
        "disk full",
        "no space left",
        "i/o error",
        "cpuallocator",
        "cpu arena",
        "bad_alloc",
        "out_of_host_memory",
    ]) {
        return err;
    }
    let gpu = has(&[
        "webgpu",
        "dawn",
        "d3d12",
        "gpu buffer",
        "gpubuffer",
        "gpu memory",
        "gpu device",
        "mtlbuffer",
        "metal device",
    ]);
    if has(&[
        "vk_error_out_of_device_memory",
        "vk_error_device_lost",
        "dxgi_error_device_removed",
        "dxgi_error_device_hung",
        "mtlcommandbuffererroroutofmemory",
    ]) || (gpu
        && has(&[
            "out of memory",
            "out of device memory",
            "out_of_memory",
            "outofmemory",
            "insufficient memory",
            "allocation failed",
            "failed to allocate",
            "device lost",
            "device was lost",
            "device_lost",
            "device removed",
        ]))
    {
        return Box::new(GpuCompatibility::AdapterUnavailable);
    }
    if gpu
        && has(&[
            "unsupported operator",
            "unsupported shader",
            "unsupported feature",
            "maxstoragebufferbindingsize",
            "exceeds maxbuffersize",
        ])
    {
        return Box::new(GpuCompatibility::UnsupportedOperator);
    }
    err
}

fn publish(req: &MaskRequest, mask: &GrayImage) -> Result<()> {
    let root = &req.output_root;
    let mut png = tempfile::NamedTempFile::new_in(root)?;
    mask.write_to(png.as_file_mut(), ImageFormat::Png)?;
    png.as_file().sync_all()?;
    let receipt = MaskReceipt {
        version: PROTOCOL_VERSION,
        job_id: req.job_id.clone(),
        device: req.device,
        mask: MapFile {
            sha256: sha256(png.path())?,
            width: mask.width(),
            height: mask.height(),
        },
    };
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    serde_json::to_writer(&mut file, &receipt)?;
    file.flush()?;
    file.as_file().sync_all()?;
    png.persist_noclobber(root.join("mask.png"))?;
    file.persist_noclobber(root.join("receipt.json"))?;
    Ok(())
}

pub fn run(path: &Path) -> Result<()> {
    if path.metadata()?.len() > 64 * 1024 {
        return Err(error("Oversized mask request"));
    }
    let req: MaskRequest = serde_json::from_reader(fs::File::open(path)?)?;
    validate(&req)?;
    if sha256(&req.resource_manifest)? != req.resource_sha256 {
        return Err(error("Mask runtime identity mismatch"));
    }
    let resources = Resources::read(&req.resource_manifest)?;
    if !resources.bundled {
        return Err(error("Mask inference requires the bundled runtime"));
    }
    if req.webgpu_binding.is_some() && !resources.webgpu.as_ref().is_some_and(|v| v.auto_bind) {
        return Err(GpuCompatibility::AdapterUnconfirmed.into());
    }
    let graphs = Graphs::verify(
        &req.models,
        matches!(
            req.prompt,
            MaskPrompt::People { .. } | MaskPrompt::Text { .. }
        ),
    )?;
    let source = checked_file(&req.image, None)?;
    let image = read_image(&source)?;
    let root = &req.output_root;
    if !root.try_exists()? {
        fs::create_dir(root)?;
    }
    let metadata = root.symlink_metadata()?;
    #[cfg(windows)]
    if std::os::windows::fs::MetadataExt::file_attributes(&metadata) & 0x400 != 0 {
        return Err(error("Redirected mask output directory"));
    }
    if !metadata.is_dir() || root.read_dir()?.next().is_some() {
        return Err(error("Mask output directory is not empty"));
    }

    // Use the existing empty adapter-probe request solely to initialize ORT
    // and qualify the requested physical device. No MoGe graph is opened.
    let probe_request = Request {
        version: req.version,
        job_id: req.job_id.clone(),
        resource_manifest: req.resource_manifest.clone(),
        resource_sha256: req.resource_sha256.clone(),
        model_id: MOGE2_MODEL_ID.into(),
        device: req.device,
        expected_adapter: req.expected_adapter.clone(),
        webgpu_binding: req.webgpu_binding.clone(),
        input_root: source
            .parent()
            .ok_or_else(|| error("Missing input root"))?
            .to_owned(),
        output_root: root.clone(),
        model: ModelRequest::Moge2 {
            images: vec![],
            normals: false,
        },
    };
    let runtime =
        Runtime::new(&probe_request, &resources, false).map_err(|e| mask_error(req.device, e))?;
    let output = (|| {
        if runtime.webgpu.is_some() {
            probe::run(&probe_request, &runtime)?;
        }
        infer(&runtime, &graphs, &image, &req.prompt)
    })();
    let mask = finish(runtime, output.map_err(|e| mask_error(req.device, e)))?;
    if sha256(&source)? != req.image.sha256 {
        return Err(error("Mask source changed"));
    }
    publish(&req, &mask)
}
