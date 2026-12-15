//! Lightweight, model-independent protocol. Linking this library in OOOSplat
//! does not load ONNX Runtime or any accelerator library.
use serde::{Deserialize, Serialize};

#[cfg(all(feature = "metal-check", target_os = "macos"))]
mod metal_kit;

#[cfg(feature = "geometry-core")]
pub mod native_adapter;
#[cfg(all(windows, feature = "geometry-core"))]
pub mod windows_adapter;

/// Local enumeration data only. Ordinals, LUID and registry ID are session scoped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PhysicalAdapter {
    pub pci_bus_id: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub preferred_index: u32,
    pub luid: u64,
    pub registry_id: Option<u64>,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WebGpuBinding {
    pub adapter_index: u32,
    pub pci_bus_id: String,
    pub vendor_id: u32,
    pub device_id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_id: Option<u64>,
}

impl PhysicalAdapter {
    pub fn binding(&self, adapter_index: u32) -> WebGpuBinding {
        WebGpuBinding {
            adapter_index,
            pci_bus_id: self.pci_bus_id.clone(),
            vendor_id: self.vendor_id,
            device_id: self.device_id,
            registry_id: self.registry_id,
        }
    }
}

#[cfg(feature = "geometry-core")]
pub mod geometry_core;
#[cfg(feature = "geometry-gpu")]
pub mod geometry_gpu;
#[cfg(feature = "geometry-core")]
pub mod geometry_job;
#[cfg(feature = "geometry-core")]
pub mod geometry_schedule;
#[cfg(all(
    feature = "geometry-gpu",
    any(
        test,
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    )
))]
mod native_gpu;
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
    /// An installer resource pack is relocatable and may not reference any
    /// model, executable or native library outside its own directory.
    #[serde(default, skip_serializing_if = "is_false")]
    pub bundled: bool,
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
    #[serde(default)]
    pub adapters: BTreeMap<u32, String>,
    /// Release packs never contain a developer machine's Dawn indices.
    /// A device must be qualified in a separate native worker at job time.
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_bind: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dawn_backend: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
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

/// Process-local evidence. A returned call (including an error) closes its
/// interval before any file I/O, cleanup or further native work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NativeStage {
    Provider,
    Device,
    Session,
    MatMul,
    Prediction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NativePhase {
    Enter,
    Returned,
    Failed,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeEvent<'a> {
    pub version: u32,
    pub job_id: &'a str,
    pub event: &'a str,
    pub device: Device,
    pub stage: NativeStage,
    pub phase: NativePhase,
}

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
    /// Only used by installed packs; legacy development bindings remain in
    /// the resource manifest so their saved map identities do not change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_adapter: Option<String>,
    /// Execution-only relocation. Map identity uses the original device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webgpu_binding: Option<WebGpuBinding>,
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

/// Check every component, not just the canonical leaf: an installed DLL or
/// model cannot be substituted with a symlink/junction out of the package.
fn bundled_path(root: &Path, relative: &Path) -> Result<PathBuf> {
    #[cfg(all(feature = "metal-check", target_os = "macos"))]
    if let Some(mapped) = metal_kit::asset(root, relative)? {
        return Ok(mapped);
    }
    checked_asset(root, relative)
}

fn checked_asset(root: &Path, relative: &Path) -> Result<PathBuf> {
    let portable = relative
        .to_str()
        .ok_or_else(|| error("Invalid bundled inference resource path"))?;
    relative_name(portable)?;
    let root = root.canonicalize()?;
    let mut path = root.clone();
    for part in relative.components() {
        path.push(part);
        let metadata = std::fs::symlink_metadata(&path)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x400 != 0 {
                return Err(error("Redirected bundled inference resource"));
            }
        }
        if metadata.file_type().is_symlink() {
            return Err(error("Redirected bundled inference resource"));
        }
    }
    let path = path.canonicalize()?;
    if !path.starts_with(root) || !path.is_file() {
        return Err(error("Bundled inference resource is not an owned file"));
    }
    Ok(path)
}

fn valid_adapter_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 160 && !name.chars().any(char::is_control)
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
                || pack.adapters.len() > 32
                || pack.adapters.values().any(|n| !valid_adapter_name(n))
                || if value.bundled {
                    let native = if cfg!(target_os = "macos") {
                        "Metal"
                    } else if cfg!(windows) {
                        "D3D12"
                    } else {
                        "Vulkan"
                    };
                    !pack.adapters.is_empty() || pack.dawn_backend.as_deref() != Some(native)
                } else {
                    pack.adapters.is_empty() || pack.auto_bind || pack.dawn_backend.is_some()
                }
            {
                return Err(error("Invalid WebGPU resource binding"));
            }
        }
        if value.bundled {
            if value.cuda || value.directml || value.runtime_version != "1.24.4" {
                return Err(error("Invalid bundled inference runtime"));
            }
            let root = path
                .parent()
                .ok_or_else(|| error("Missing resource root"))?;
            for asset in value.assets() {
                bundled_path(root, &asset.path)?;
                if asset.sha256.len() != 64 || !asset.sha256.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return Err(error("Invalid bundled inference resource identity"));
                }
            }
        }
        Ok(value)
    }

    pub fn assets(&self) -> impl Iterator<Item = &Asset> {
        std::iter::once(&self.worker)
            .chain(std::iter::once(&self.runtime))
            .chain(self.runtime_libraries.iter())
            .chain(self.webgpu.iter().map(|provider| &provider.plugin))
            .chain(
                self.models
                    .values()
                    .flat_map(|model| model.graphs.values().chain(model.auxiliary.iter())),
            )
    }

    pub fn verify_asset(&self, root: &Path, asset: &Asset) -> Result<PathBuf> {
        if self.bundled {
            let path = bundled_path(root, &asset.path)?;
            if sha256(&path)? != asset.sha256.to_ascii_lowercase() {
                return Err(error("Inference resource identity mismatch"));
            }
            Ok(path)
        } else {
            verified_asset(root, asset)
        }
    }

    pub fn expected_adapter(&self, request: &Request) -> Result<Option<String>> {
        match request.device {
            Device::WebGpu { index } => {
                let pack = self
                    .webgpu
                    .as_ref()
                    .ok_or_else(|| error("WebGPU not configured"))?;
                let expected = if self.bundled && pack.auto_bind {
                    request
                        .expected_adapter
                        .as_ref()
                        .filter(|n| valid_adapter_name(n))
                } else if !self.bundled && request.expected_adapter.is_none() {
                    pack.adapters.get(&index)
                } else {
                    None
                };
                Ok(Some(
                    expected
                        .ok_or(GpuCompatibility::AdapterUnconfirmed)?
                        .clone(),
                ))
            }
            _ if request.expected_adapter.is_some() => Err(error("Unexpected GPU binding")),
            _ => Ok(None),
        }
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
            self.verify_asset(root, asset)?;
        }
        resources
            .graphs
            .iter()
            .map(|(key, asset)| Ok((key.clone(), self.verify_asset(root, asset)?)))
            .collect()
    }
}

pub fn image_identity(request: &Request, image: &ImageInput, normals: bool) -> Result<String> {
    let legacy = (
        PROTOCOL_VERSION,
        MOGE2_ENCODING_VERSION,
        &request.resource_sha256,
        &request.model_id,
        request.device,
        image,
        normals,
        MOGE2_MAX_EDGE,
        MOGE2_TOKENS,
    );
    // Do not change the hash of existing development/CPU map receipts.
    match &request.expected_adapter {
        Some(name) => identity(&(legacy, name)),
        None => identity(&legacy),
    }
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
    fn windows_bindings_keep_their_exact_wire_format_and_metal_has_an_independent_id() {
        let legacy =
            r#"{"adapterIndex":3,"pciBusId":"0000:01:00.0","vendorId":4318,"deviceId":123}"#;
        let read: WebGpuBinding = serde_json::from_str(legacy).unwrap();
        assert_eq!(read.registry_id, None);
        assert_eq!(serde_json::to_string(&read).unwrap(), legacy);
        let gpu = PhysicalAdapter {
            registry_id: Some(17),
            ..Default::default()
        };
        let binding = serde_json::to_value(gpu.binding(0)).unwrap();
        assert_eq!(binding["registryId"], 17);
        assert_eq!(binding["pciBusId"], "");
        assert_eq!(binding["vendorId"], 0);
        assert_eq!(binding["deviceId"], 0);
    }

    #[test]
    fn bundled_assets_are_relative_and_content_bound() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("native.bin"), b"locked").unwrap();
        let asset = Asset {
            path: "native.bin".into(),
            sha256: sha256(&root.path().join("native.bin")).unwrap(),
        };
        let manifest = root.path().join("resources.json");
        let mut resources = Resources {
            version: PROTOCOL_VERSION,
            bundled: true,
            platform: std::env::consts::OS.into(),
            architecture: std::env::consts::ARCH.into(),
            worker: asset.clone(),
            runtime: asset.clone(),
            runtime_version: "1.24.4".into(),
            brush_sha256: asset.sha256.clone(),
            models: BTreeMap::new(),
            runtime_libraries: vec![],
            cuda: false,
            directml: false,
            webgpu: Some(WebGpuResources {
                plugin: asset.clone(),
                adapters: BTreeMap::new(),
                auto_bind: true,
                dawn_backend: Some(
                    if cfg!(windows) {
                        "D3D12"
                    } else if cfg!(target_os = "macos") {
                        "Metal"
                    } else {
                        "Vulkan"
                    }
                    .into(),
                ),
            }),
            geometry_compute_protocol: Some(3),
        };
        let write = |resources: &Resources| {
            std::fs::write(&manifest, serde_json::to_vec(resources).unwrap()).unwrap()
        };
        write(&resources);
        let valid = Resources::read(&manifest).unwrap();
        assert_eq!(valid, resources);
        assert!(valid.verify_asset(root.path(), &asset).is_ok());
        std::fs::write(root.path().join("native.bin"), b"changed").unwrap();
        assert!(valid.verify_asset(root.path(), &asset).is_err());
        resources.worker.path = root.path().join("native.bin");
        write(&resources);
        assert!(Resources::read(&manifest).is_err());
        resources.worker.path = "../native.bin".into();
        write(&resources);
        assert!(Resources::read(&manifest).is_err());
        resources.worker = asset;
        resources
            .webgpu
            .as_mut()
            .unwrap()
            .adapters
            .insert(0, "developer GPU".into());
        write(&resources);
        assert!(Resources::read(&manifest).is_err());
    }

    #[test]
    fn automatic_adapter_is_part_of_identity_without_rewriting_legacy_receipts() {
        let view = ImageInput {
            name: "a.png".into(),
            sha256: "pixels".into(),
            camera: Pinhole {
                width: 64,
                height: 64,
                fx: 64.,
                fy: 64.,
                cx: 32.,
                cy: 32.,
            },
        };
        let mut request = Request {
            version: PROTOCOL_VERSION,
            job_id: "test".into(),
            resource_manifest: "resources.json".into(),
            resource_sha256: "manifest-hash".into(),
            model_id: MOGE2_MODEL_ID.into(),
            device: Device::WebGpu { index: 0 },
            expected_adapter: None,
            webgpu_binding: None,
            input_root: "images".into(),
            output_root: "maps".into(),
            model: ModelRequest::Moge2 {
                images: vec![view.clone()],
                normals: true,
            },
        };
        let legacy = identity(&(
            PROTOCOL_VERSION,
            MOGE2_ENCODING_VERSION,
            &request.resource_sha256,
            &request.model_id,
            request.device,
            &view,
            true,
            MOGE2_MAX_EDGE,
            MOGE2_TOKENS,
        ))
        .unwrap();
        assert_eq!(image_identity(&request, &view, true).unwrap(), legacy);
        request.expected_adapter = Some("GPU A".into());
        let a = image_identity(&request, &view, true).unwrap();
        request.webgpu_binding = Some(PhysicalAdapter::default().binding(2));
        assert_eq!(image_identity(&request, &view, true).unwrap(), a);
        request.webgpu_binding.as_mut().unwrap().registry_id = Some(123);
        assert_eq!(image_identity(&request, &view, true).unwrap(), a);
        request.expected_adapter = Some("GPU B".into());
        let b = image_identity(&request, &view, true).unwrap();
        assert_ne!(a, legacy);
        assert_ne!(a, b);
    }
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
