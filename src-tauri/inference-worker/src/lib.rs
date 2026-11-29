//! Lightweight, model-independent protocol. Linking this library in OOOSplat
//! does not load ONNX Runtime or any accelerator library.
use serde::{Deserialize, Serialize};

#[cfg(feature = "geometry-core")]
pub mod geometry_core;
#[cfg(feature = "geometry-gpu")]
pub mod geometry_gpu;
#[cfg(feature = "geometry-core")]
pub mod geometry_job;
#[cfg(feature = "geometry-core")]
pub mod geometry_schedule;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

pub const PROTOCOL_VERSION: u32 = 1;
pub const MOGE2_MODEL_ID: &str = "moge2-vitb-normal";
pub const MOGE2_SHA256: &str = "bbf14e07a30f11e69d36ab861590123f5598ababcbc8946a063eb4a966f35a21";
pub const MOGE2_ENCODING_VERSION: u32 = 1;
pub const MOGE2_MAX_EDGE: u32 = 1064;
pub const MOGE2_TOKENS: i64 = 1200;
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Asset {
    pub path: PathBuf,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Resources {
    pub version: u32,
    pub platform: String,
    pub architecture: String,
    pub worker: Asset,
    pub runtime: Asset,
    pub runtime_version: String,
    pub brush_sha256: String,
    pub models: BTreeMap<String, ModelResources>,
    #[serde(default)]
    pub runtime_libraries: Vec<Asset>,
    /// Local development manifests may enable a provider after a real probe.
    /// Device identity must still be resolved by the host for each job.
    #[serde(default)]
    pub cuda: bool,
    #[serde(default)]
    pub directml: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webgpu: Option<WebGpuResources>,
    /// The isolated executable can also compute geometry without loading ORT.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry_compute_protocol: Option<u32>,
}

/// Dawn indices (never CUDA/CubeCL ordinals), qualified by a real model probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WebGpuResources {
    pub plugin: Asset,
    pub adapters: BTreeMap<u32, String>,
}

pub const GPU_INCOMPATIBLE_EXIT: i32 = 78;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuCompatibility {
    AdapterUnavailable,
    AdapterUnconfirmed,
    UnsupportedOperator,
    NoGpuCompute,
}
impl std::fmt::Display for GpuCompatibility {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::AdapterUnavailable => "adapter_unavailable",
            Self::AdapterUnconfirmed => "adapter_unconfirmed",
            Self::UnsupportedOperator => "unsupported_operator",
            Self::NoGpuCompute => "no_gpu_compute",
        })
    }
}
impl std::error::Error for GpuCompatibility {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelResources {
    pub graphs: BTreeMap<String, Asset>,
    #[serde(default)]
    pub auxiliary: Vec<Asset>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Device {
    Cpu,
    Cuda {
        index: u32,
    },
    DirectMl {
        index: u32,
    },
    #[serde(rename = "webgpu")]
    WebGpu {
        index: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pinhole {
    pub width: u32,
    pub height: u32,
    #[serde(with = "exact_f64")]
    pub fx: f64,
    #[serde(with = "exact_f64")]
    pub fy: f64,
    #[serde(with = "exact_f64")]
    pub cx: f64,
    #[serde(with = "exact_f64")]
    pub cy: f64,
}

/// JSON's fast float parser may change the last bit on a round trip. Protocol
/// identities must be identical in the host and worker, without altering the
/// application's JSON parsing or historical recipe identities.
mod exact_f64 {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(
        value: &f64,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&format!("{:016x}", value.to_bits()))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<f64, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Value {
            Bits(String),
            Number(f64),
        }
        match Value::deserialize(deserializer)? {
            Value::Bits(bits) if bits.len() == 16 => u64::from_str_radix(&bits, 16)
                .map(f64::from_bits)
                .map_err(serde::de::Error::custom),
            // Development sample requests may still be built from numeric COLMAP
            // camera parameters. The worker hashes their canonical bit form.
            Value::Number(value) => Ok(value),
            _ => Err(serde::de::Error::custom("Invalid exact camera parameter")),
        }
    }
}

impl Pinhole {
    pub fn valid(self) -> bool {
        self.width > 0
            && self.height > 0
            && self.fx > 0.0
            && self.fy > 0.0
            && [self.fx, self.fy, self.cx, self.cy]
                .into_iter()
                .all(f64::is_finite)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageInput {
    /// Safe relative name in the immutable input directory.
    pub name: String,
    pub sha256: String,
    pub camera: Pinhole,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "parameters", rename_all = "camelCase")]
pub enum ModelRequest {
    Moge2 {
        images: Vec<ImageInput>,
        normals: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    pub version: u32,
    pub job_id: String,
    pub resource_manifest: PathBuf,
    pub resource_sha256: String,
    pub model_id: String,
    pub device: Device,
    pub input_root: PathBuf,
    pub output_root: PathBuf,
    pub model: ModelRequest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapFile {
    pub sha256: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageReceipt {
    pub version: u32,
    pub input_identity: String,
    pub depth: MapFile,
    pub normal: Option<MapFile>,
}

pub fn error(message: impl Into<String>) -> Box<dyn std::error::Error + Send + Sync> {
    io::Error::new(io::ErrorKind::InvalidData, message.into()).into()
}

pub fn sha256(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut bytes = vec![0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut bytes)?;
        if n == 0 {
            break;
        }
        hash.update(&bytes[..n]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

pub fn identity(value: &impl Serialize) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

pub fn relative_name(name: &str) -> Result<PathBuf> {
    let path = Path::new(name);
    if name.is_empty()
        || name.contains(['\\', ':', '\0', '\n', '\r'])
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(error("Invalid inference image name"));
    }
    Ok(path.to_owned())
}

pub fn verified_asset(root: &Path, asset: &Asset) -> Result<PathBuf> {
    let path = if asset.path.is_absolute() {
        asset.path.clone()
    } else {
        if asset
            .path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
        {
            return Err(error("Invalid inference resource path"));
        }
        root.join(&asset.path)
    };
    let canonical = path.canonicalize()?;
    if !canonical.is_file() || sha256(&canonical)? != asset.sha256.to_ascii_lowercase() {
        return Err(error("Inference resource identity mismatch"));
    }
    Ok(canonical)
}

impl Resources {
    pub fn read(path: &Path) -> Result<Self> {
        if path.metadata()?.len() > 1024 * 1024 {
            return Err(error("Inference resource manifest too large"));
        }
        let value: Self = serde_json::from_reader(File::open(path)?)?;
        if value.version != PROTOCOL_VERSION
            || value.platform != std::env::consts::OS
            || value.architecture != std::env::consts::ARCH
            || !value.runtime_version.starts_with("1.24.")
        {
            return Err(error("Unsupported inference resource manifest"));
        }
        if let Some(pack) = &value.webgpu {
            if value.cuda
                || value.directml
                || value.runtime_version != "1.24.4"
                || pack.adapters.is_empty()
                || pack.adapters.len() > 32
                || pack.adapters.values().any(|n| {
                    n.trim().is_empty() || n.len() > 160 || n.chars().any(char::is_control)
                })
            {
                return Err(error("Invalid WebGPU resource binding"));
            }
        }
        Ok(value)
    }

    pub fn verify_model(&self, root: &Path, model: &str) -> Result<BTreeMap<String, PathBuf>> {
        let resources = self
            .models
            .get(model)
            .ok_or_else(|| error("Unknown inference model"))?;
        if model == MOGE2_MODEL_ID
            && (resources.graphs.len() != 1
                || resources
                    .graphs
                    .get("geometry")
                    .is_none_or(|asset| asset.sha256 != MOGE2_SHA256))
        {
            return Err(error("Unexpected MoGe-2 graph identity"));
        }
        for asset in &resources.auxiliary {
            verified_asset(root, asset)?;
        }
        resources
            .graphs
            .iter()
            .map(|(key, asset)| Ok((key.clone(), verified_asset(root, asset)?)))
            .collect()
    }
}

pub fn image_identity(request: &Request, image: &ImageInput, normals: bool) -> Result<String> {
    identity(&(
        PROTOCOL_VERSION,
        MOGE2_ENCODING_VERSION,
        &request.resource_sha256,
        &request.model_id,
        request.device,
        image,
        normals,
        MOGE2_MAX_EDGE,
        MOGE2_TOKENS,
    ))
}

pub fn receipt_dir(request: &Request, image: &ImageInput, normals: bool) -> Result<PathBuf> {
    Ok(request
        .output_root
        .join(image_identity(request, image, normals)?))
}

pub fn read_receipt(
    request: &Request,
    image: &ImageInput,
    normals: bool,
) -> Result<Option<ImageReceipt>> {
    let dir = receipt_dir(request, image, normals)?;
    let path = dir.join("receipt.json");
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if file.metadata()?.len() > 4096 {
        return Err(error("Oversized inference receipt"));
    }
    let receipt: ImageReceipt = serde_json::from_reader(file)?;
    if receipt.version != PROTOCOL_VERSION
        || receipt.input_identity != image_identity(request, image, normals)?
        || receipt.normal.is_some() != normals
        || receipt.depth.width == 0
        || receipt.depth.height == 0
        || receipt.depth.width.max(receipt.depth.height) > MOGE2_MAX_EDGE
        || sha256(&dir.join("depth.png"))? != receipt.depth.sha256
        || receipt
            .normal
            .as_ref()
            .is_some_and(|n| n.width != receipt.depth.width || n.height != receipt.depth.height)
    {
        return Err(error("Invalid inference receipt"));
    }
    if let Some(normal) = &receipt.normal {
        if sha256(&dir.join("normal.png"))? != normal.sha256 {
            return Err(error("Invalid normal map identity"));
        }
    }
    Ok(Some(receipt))
}

#[cfg(feature = "worker")]
pub mod worker;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn portable_names_do_not_allow_escape() {
        assert!(relative_name("camera/a.jpg").is_ok());
        for value in ["../a.jpg", "a/../../b", "C:/a.png", "a\\b", "/a", ""] {
            assert!(relative_name(value).is_err(), "{value}");
        }
    }

    #[test]
    fn camera_identity_survives_cross_process_json_roundtrip() {
        for offset in 0..256 {
            let f = f64::from_bits(1200.123456789_f64.to_bits() + offset);
            let view = ImageInput {
                name: "a.jpg".into(),
                sha256: "image".into(),
                camera: Pinhole {
                    width: 1200,
                    height: 1600,
                    fx: f,
                    fy: f + 0.12345,
                    cx: 600.,
                    cy: 800.,
                },
            };
            let wire = serde_json::to_vec(&view).unwrap();
            let read: ImageInput = serde_json::from_slice(&wire).unwrap();
            assert_eq!(view, read);
            assert_eq!(identity(&view).unwrap(), identity(&read).unwrap());
        }
    }
}
