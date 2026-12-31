use std::{
    collections::HashMap,
    ffi::OsString,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{Duration, Instant},
};

use ooo_splat_inference::PhysicalAdapter;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use crate::error::{Result, SplatError};

use super::{
    health::{
        check_colmap_acceleration, check_colmap_acceleration_cached, colmap_health_key,
        file_probe_stamp, gpu_inventory_snapshot, ColmapHealthKey, FileProbeStamp,
        LocalGpuIdentity,
    },
    AccelerationReasonCode, ColmapAccelerationStatus, ColmapBackend, EnginePaths,
    GpuDetectionState, GpuDeviceInfo,
};

mod auxiliary;
mod native;
pub(crate) mod startup;
pub(crate) use auxiliary::NativePlatform;

const INVENTORY_TTL: Duration = Duration::from_secs(10 * 60);
const PROBE_TIMEOUT: Duration = Duration::from_secs(8);
const PROBE_DEVICE: &str = "DiscreteGpu(4294967295)";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BrushDeviceKind {
    DiscreteGpu,
    IntegratedGpu,
}

impl BrushDeviceKind {
    pub fn cubecl_name(self, index: usize) -> String {
        match self {
            Self::DiscreteGpu => format!("DiscreteGpu({index})"),
            Self::IntegratedGpu => format!("IntegratedGpu({index})"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SelectionConfidence {
    PciIdentity,
    UniqueModel,
    Ordered,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuSelection {
    pub local_device_id: String,
    pub device_kind: BrushDeviceKind,
    pub selection_confidence: SelectionConfidence,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuDeviceOption {
    pub local_device_id: String,
    pub name: String,
    pub vendor: String,
    pub device_kind: BrushDeviceKind,
    pub adapter_index: usize,
    pub total_memory_mb: Option<u64>,
    pub driver: Option<String>,
    #[serde(skip_serializing)]
    pub compute_capability: Option<String>,
    pub colmap_compatible: bool,
    pub colmap_gpu_index: Option<u32>,
    pub recommended: bool,
    pub selection_confidence: SelectionConfidence,
    pub duplicate_model: bool,
    // Session-only identity for matching the worker or INSV stitcher to Brush.
    #[serde(skip)]
    pub(crate) geometry_adapter: Option<ooo_splat_inference::geometry_job::AdapterBinding>,
    #[serde(skip)]
    pub(crate) physical: Option<ooo_splat_inference::PhysicalAdapter>,
    // Prior releases hashed the same board without UUID (twins) or
    // without PCI (some Vulkan drivers). Never alias a model/order hash.
    #[serde(skip)]
    pub(crate) legacy_ids: Vec<String>,
}

impl GpuDeviceOption {
    pub fn matches_selection(&self, saved: &GpuSelection) -> bool {
        self.device_kind == saved.device_kind
            && (self.local_device_id == saved.local_device_id
                || self.legacy_ids.contains(&saved.local_device_id))
    }
    pub fn selection(&self) -> GpuSelection {
        GpuSelection {
            local_device_id: self.local_device_id.clone(),
            device_kind: self.device_kind,
            selection_confidence: self.selection_confidence,
        }
    }

    pub fn cubecl_device(&self) -> String {
        self.device_kind.cubecl_name(self.adapter_index)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuInventory {
    pub devices: Vec<GpuDeviceOption>,
    pub recommended_device_id: Option<String>,
    // Count before joining Brush and DXGI. An unmatched or unresolved board
    // must not turn a multi-board system into a single-adapter fast path.
    #[serde(skip)]
    pub(crate) single_render_device: bool,
}

impl GpuInventory {
    pub(crate) fn single_physical(&self, selected: &GpuDeviceOption) -> bool {
        cfg!(windows)
            && self.single_render_device
            && matches!(self.devices.as_slice(), [only] if only == selected)
            && selected.selection_confidence == SelectionConfidence::PciIdentity
            && !selected.duplicate_model
            && selected.physical.as_ref().is_some_and(|gpu| {
                gpu.luid != 0
                    && !gpu.pci_bus_id.is_empty()
                    && gpu.vendor_id != 0
                    && gpu.device_id != 0
            })
    }

    pub(crate) fn find(&self, selection: &GpuSelection) -> Option<&GpuDeviceOption> {
        let mut matches = self
            .devices
            .iter()
            .filter(|d| d.matches_selection(selection));
        let device = matches.next()?;
        matches.next().is_none().then_some(device)
    }

    pub(crate) fn same_physical(&self, saved: &GpuSelection, requested: &GpuSelection) -> bool {
        self.find(saved)
            .zip(self.find(requested))
            .is_some_and(|(a, b)| std::ptr::eq(a, b) && a.physical.is_some())
    }

    pub(crate) fn first_selection(
        &self,
        settings: &crate::project::catalog::HardwareSettings,
    ) -> Option<GpuSelection> {
        if let Some(default) = &settings.default_gpu {
            let selected = self.find(default)?;
            return (!settings.ask_on_multiple_gpus || self.devices.len() == 1)
                .then(|| selected.selection());
        }
        match self.devices.as_slice() {
            [single] => Some(single.selection()),
            _ => None,
        }
    }

    pub(crate) async fn configured_selection(&self) -> Result<Option<GpuSelection>> {
        #[cfg(test)]
        if let [only] = self.devices.as_slice() {
            if only.local_device_id == "test-gpu" {
                return Ok(Some(only.selection()));
            }
        }
        if !cfg!(windows) && self.devices.len() == 1 {
            return Ok(Some(self.devices[0].selection()));
        }
        let settings = crate::project::catalog::hardware_settings_for_inventory(self).await?;
        Ok(self.first_selection(&settings))
    }
}

pub(crate) async fn equivalent(
    paths: &EnginePaths,
    bound: &GpuSelection,
    requested: &GpuSelection,
) -> Result<bool> {
    if bound == requested {
        return Ok(true);
    }
    Ok(cfg!(windows)
        && inventory(paths, true)
            .await?
            .same_physical(bound, requested))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BaBackendPlan {
    Ceres,
    CasparEligible,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedHardwarePlan {
    pub selection: GpuSelection,
    pub device_name: String,
    pub device_vendor: String,
    pub brush_device: String,
    pub brush_total_memory_mb: Option<u64>,
    pub colmap_backend: ColmapBackend,
    pub colmap_gpu_index: Option<u32>,
    pub ba_backend: BaBackendPlan,
    pub device_summary: String,
    pub selection_confidence: SelectionConfidence,
}

impl ResolvedHardwarePlan {
    /// Display summaries can change independently of the selected adapter.
    pub(crate) fn same_execution_device(&self, now: &Self) -> bool {
        self.same_training_device(now)
            && ((self.brush_device == now.brush_device
                && self.colmap_gpu_index == now.colmap_gpu_index)
                || (cfg!(windows)
                    && now.selection_confidence == SelectionConfidence::PciIdentity
                    && self.colmap_gpu_index.is_some() == now.colmap_gpu_index.is_some()))
            && self.colmap_backend == now.colmap_backend
            && self.ba_backend == now.ba_backend
    }

    pub(crate) fn same_training_device(&self, now: &Self) -> bool {
        !self.selection.local_device_id.is_empty()
            && self.selection == now.selection
            && self.device_name == now.device_name
            && self.device_vendor == now.device_vendor
            && self.brush_total_memory_mb == now.brush_total_memory_mb
            // resolve() retains the frozen selection only after a unique
            // physical match. A newly proven PCI address can upgrade a
            // previous UniqueModel classification even after reordering.
            && ((self.selection_confidence == now.selection_confidence
                && (self.brush_device == now.brush_device || now.selection_confidence==SelectionConfidence::PciIdentity))
                || (cfg!(windows) && now.selection_confidence==SelectionConfidence::PciIdentity))
    }

    pub fn brush_environment(&self) -> (OsString, OsString) {
        (
            OsString::from("CUBECL_WGPU_DEFAULT_DEVICE"),
            OsString::from(&self.brush_device),
        )
    }
}

#[derive(Debug, Clone)]
struct AdapterRecord {
    name: String,
    vendor_id: u32,
    device_id: u32,
    kind: BrushDeviceKind,
    index: usize,
    pci_bus_id: Option<String>,
    driver: Option<String>,
    backend: Option<String>,
    // Only an explicitly empty PCI field is evidence for folding duplicate
    // rows. Compare the full diagnostic, including driver-specific fields.
    empty_pci_record: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
struct InventoryKey {
    brush: PathBuf,
    brush_stamp: Option<FileProbeStamp>,
    colmap: ColmapHealthKey,
    cuda_visibility: Option<OsString>,
    cuda_order: Option<OsString>,
    #[cfg(windows)]
    driver: Option<FileProbeStamp>,
}

fn inventory_key(paths: &EnginePaths) -> InventoryKey {
    InventoryKey {
        brush: paths.brush.clone(),
        brush_stamp: file_probe_stamp(&paths.brush),
        colmap: colmap_health_key(&paths.colmap, &paths.root),
        cuda_visibility: std::env::var_os("CUDA_VISIBLE_DEVICES"),
        cuda_order: std::env::var_os("CUDA_DEVICE_ORDER"),
        #[cfg(windows)]
        driver: std::env::var_os("SystemRoot")
            .and_then(|root| file_probe_stamp(&PathBuf::from(root).join("System32/nvcuda.dll"))),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InventoryQuery {
    Cached,
    Refresh,
    #[cfg(windows)]
    Status,
}

#[derive(Default)]
struct InventoryCache {
    ready: Option<(Instant, InventoryKey, GpuInventory)>,
    // Raw observations are short-lived and only used to retry a failed
    // display probe. No execution or discovery path reads this snapshot.
    retry: Option<startup::RetrySnapshot>,
    // A transient failure throttles status polling only. An explicit
    // refresh or a real task must always get a fresh attempt.
    #[cfg(windows)]
    failed: Option<(Instant, InventoryKey)>,
}

#[cfg(windows)]
const STATUS_RETRY: Duration = Duration::from_secs(60);

impl InventoryCache {
    fn fresh(&self, key: &InventoryKey) -> Option<GpuInventory> {
        let (recorded, saved_key, value) = self.ready.as_ref()?;
        (saved_key == key && recorded.elapsed() <= INVENTORY_TTL).then(|| value.clone())
    }

    fn begin(&mut self, key: &InventoryKey, query: InventoryQuery) -> Result<Option<GpuInventory>> {
        if query != InventoryQuery::Refresh {
            if let Some(value) = self.fresh(key) {
                return Ok(Some(value));
            }
        }
        if query == InventoryQuery::Refresh {
            self.retry = None;
        }
        #[cfg(windows)]
        {
            if query == InventoryQuery::Status
                && self
                    .failed
                    .as_ref()
                    .is_some_and(|(time, saved)| saved == key && time.elapsed() < STATUS_RETRY)
            {
                return Err(SplatError::Process("GPU_SELECTION_UNAVAILABLE".into()));
            }
            // Invalidate before awaiting the probe, including cancellation.
            self.ready = None;
            self.failed = None;
        }
        Ok(None)
    }

    fn finish(
        &mut self,
        paths: &EnginePaths,
        key: InventoryKey,
        detected: Result<GpuInventory>,
    ) -> Result<GpuInventory> {
        let value = detected.and_then(|value| {
            if value.devices.is_empty() {
                Err(SplatError::Process("GPU_SELECTION_UNAVAILABLE".into()))
            } else {
                Ok(value)
            }
        });
        // A read-only verifier can run while the user is looking at a failed
        // display check. Never join its replacement board to the old snapshot.
        if self.retry.as_ref().is_some_and(|previous| {
            !value
                .as_ref()
                .is_ok_and(|actual| previous.same_devices(&key, actual))
        }) {
            self.retry = None;
        }
        #[cfg(windows)]
        if value.is_err() {
            self.failed = Some((Instant::now(), key));
            return value;
        }
        let value = value?;
        if key == inventory_key(paths) {
            self.ready = Some((Instant::now(), key, value.clone()));
        } else if cfg!(windows) {
            return Err(SplatError::Process("GPU_SELECTION_UNAVAILABLE".into()));
        }
        Ok(value)
    }
}

static INVENTORY_CACHE: OnceLock<Mutex<InventoryCache>> = OnceLock::new();

/// Discovery must neither wait for a running probe nor start one on a cache miss.
pub(crate) fn cached_inventory(paths: &EnginePaths) -> Option<GpuInventory> {
    INVENTORY_CACHE
        .get()?
        .try_lock()
        .ok()?
        .fresh(&inventory_key(paths))
}

pub async fn inventory(paths: &EnginePaths, refresh: bool) -> Result<GpuInventory> {
    let query = if refresh {
        InventoryQuery::Refresh
    } else {
        InventoryQuery::Cached
    };
    inventory_with_verified_acceleration(paths, query, None).await
}

#[cfg(windows)]
pub(crate) async fn inventory_for_status(paths: &EnginePaths) -> Result<GpuInventory> {
    inventory_with_verified_acceleration(paths, InventoryQuery::Status, None).await
}

async fn inventory_with_verified_acceleration(
    paths: &EnginePaths,
    query: InventoryQuery,
    verified: Option<&ColmapAccelerationStatus>,
) -> Result<GpuInventory> {
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() {
        return crate::testing::inventory();
    }
    // Pipeline/MCP unit tests intentionally construct engine roots without
    // bundled native binaries. Keep their admission tests independent from
    // host GPU hardware; production builds always probe the pinned Brush.
    #[cfg(test)]
    if !paths.brush.is_file() {
        return Ok(test_inventory());
    }
    let cache = INVENTORY_CACHE.get_or_init(Default::default);
    let mut guard = cache.lock().await;
    let key = inventory_key(paths);
    if let Some(value) = guard.begin(&key, query)? {
        return Ok(value);
    }
    let (adapters, nvidia, system, cuda, automatic) = tokio::join!(
        probe_brush_adapters(&paths.brush),
        gpu_inventory_snapshot(),
        native::system_devices(),
        native::cuda_inventory(),
        async {
            match verified {
                Some(status) => status.clone(),
                None if query == InventoryQuery::Refresh => check_colmap_acceleration(paths).await,
                None => check_colmap_acceleration_cached(paths).await,
            }
        }
    );
    let adapters = match adapters {
        Ok(adapters) => adapters,
        Err(error) => return guard.finish(paths, key, Err(error.into())),
    };
    let devices = DeviceSnapshot {
        adapters,
        nvidia,
        system: system.unwrap_or_default(),
        cuda: cuda.unwrap_or_default(),
    };
    let value = devices.inventory(Some(&automatic));
    guard.invalidate_changed_bindings(&value);
    guard.finish(paths, key, Ok(value))
}

#[derive(Clone, Default)]
struct DeviceSnapshot {
    adapters: Vec<AdapterRecord>,
    system: Vec<PhysicalAdapter>,
    cuda: Vec<native::CudaDevice>,
    nvidia: (Vec<GpuDeviceInfo>, Vec<LocalGpuIdentity>),
}

impl DeviceSnapshot {
    fn inventory(&self, acceleration: Option<&ColmapAccelerationStatus>) -> GpuInventory {
        // Always require the Windows join, even when the driver call failed.
        // Absence of evidence cannot turn this into the non-Windows path.
        let topology = cfg!(windows).then(|| native::Topology {
            display: self.system.clone(),
            cuda: self.cuda.clone(),
        });
        let mut inventory = join_observations(
            self.adapters.clone(),
            self.nvidia.0.clone(),
            self.nvidia.1.clone(),
            acceleration,
            topology.as_ref(),
        );
        if let Some(platform) = NativePlatform::current() {
            platform.bind_inventory(&mut inventory, &self.system);
        }
        inventory
    }
}

impl InventoryCache {
    fn invalidate_changed_bindings(&self, value: &GpuInventory) {
        if NativePlatform::current() != Some(NativePlatform::Apple) {
            return;
        }
        if let Some((_, _, previous)) = self.ready.as_ref() {
            for old in &previous.devices {
                let current = value.find(&old.selection());
                if current.and_then(|d| d.physical.as_ref()) != old.physical.as_ref() {
                    crate::pipeline::geometry_supervision::capability::cancel_preview();
                    crate::pipeline::geometry_supervision::capability::invalidate(&old.selection());
                }
            }
        }
    }
}

#[cfg(test)]
fn test_inventory() -> GpuInventory {
    let device = GpuDeviceOption {
        local_device_id: "test-gpu".into(),
        name: "Test GPU".into(),
        vendor: "NVIDIA".into(),
        device_kind: BrushDeviceKind::DiscreteGpu,
        adapter_index: 0,
        total_memory_mb: Some(8 * 1024),
        driver: Some("test".into()),
        compute_capability: Some("9.0".into()),
        colmap_compatible: true,
        colmap_gpu_index: Some(0),
        recommended: true,
        selection_confidence: SelectionConfidence::UniqueModel,
        duplicate_model: false,
        geometry_adapter: None,
        physical: None,
        legacy_ids: vec![],
    };
    GpuInventory {
        recommended_device_id: Some(device.local_device_id.clone()),
        devices: vec![device],
        single_render_device: false,
    }
}

pub(crate) async fn resolve(
    paths: &EnginePaths,
    selection: Option<&GpuSelection>,
    automatic: ColmapAccelerationStatus,
) -> Result<(ResolvedHardwarePlan, ColmapAccelerationStatus)> {
    // Task admission already performed a fresh COLMAP capability and device
    // check. Do not run all six help commands again to resolve this selection.
    let inventory =
        inventory_with_verified_acceleration(paths, InventoryQuery::Refresh, Some(&automatic))
            .await?;
    let first;
    let selection = if let Some(selection) = selection {
        selection
    } else {
        first = inventory
            .configured_selection()
            .await?
            .ok_or_else(|| SplatError::Process("GPU_SELECTION_REQUIRED".into()))?;
        &first
    };
    let selected = inventory
        .find(selection)
        .ok_or_else(|| SplatError::Process("GPU_SELECTION_UNAVAILABLE".into()))?;
    let (mut plan, status) = selected_hardware(selected, &automatic);
    plan.selection = selection.clone();
    Ok((plan, status))
}

/// Standalone masks may borrow an explicit choice, never select a different
/// adapter or change the user's default to make a preview faster.
pub(crate) async fn mask_plan(
    paths: &EnginePaths,
    selection: &GpuSelection,
) -> Option<ResolvedHardwarePlan> {
    let inventory = inventory(paths, false).await.ok()?;
    let selected = inventory.find(selection)?;
    Some(plan_for_selection(selected))
}

pub(crate) async fn preview_accelerations(
    paths: &EnginePaths,
    inventory: &GpuInventory,
) -> std::collections::BTreeMap<String, ColmapAccelerationStatus> {
    let automatic = check_colmap_acceleration_cached(paths).await;
    accelerations_for_inventory(inventory, &automatic)
}

fn accelerations_for_inventory(
    inventory: &GpuInventory,
    automatic: &ColmapAccelerationStatus,
) -> std::collections::BTreeMap<String, ColmapAccelerationStatus> {
    inventory
        .devices
        .iter()
        .map(|selected| {
            (
                selected.local_device_id.clone(),
                selected_hardware(selected, automatic).1,
            )
        })
        .collect()
}

fn selected_hardware(
    selected: &GpuDeviceOption,
    automatic: &ColmapAccelerationStatus,
) -> (ResolvedHardwarePlan, ColmapAccelerationStatus) {
    let colmap_backend = if selected.colmap_compatible {
        ColmapBackend::Gpu
    } else {
        ColmapBackend::Cpu
    };
    let acceleration = if automatic.reason_code == AccelerationReasonCode::MacOsCpuOnly
        && !selected.colmap_compatible
    {
        automatic.clone()
    } else {
        ColmapAccelerationStatus {
            backend: colmap_backend,
            detection_state: GpuDetectionState::Ready,
            reason_code: if selected.colmap_compatible {
                AccelerationReasonCode::GpuReady
            } else {
                AccelerationReasonCode::NoNvidiaGpu
            },
            reason: if selected.colmap_compatible {
                format!(
                    "已启用 {}（驱动 {}，Compute Capability {}）",
                    selected.name,
                    selected.driver.as_deref().unwrap_or_default(),
                    selected.compute_capability.as_deref().unwrap_or_default(),
                )
            } else {
                format!("{} is used for training; COLMAP uses CPU", selected.name)
            },
            device: selected.colmap_gpu_index.map(|index| GpuDeviceInfo {
                index,
                name: selected.name.clone(),
                driver_version: selected.driver.clone().unwrap_or_default(),
                compute_capability: selected.compute_capability.clone().unwrap_or_default(),
                total_memory_mb: selected.total_memory_mb,
            }),
            requirements: automatic.requirements.clone(),
            detected_nvidia_device_count: automatic.detected_nvidia_device_count,
        }
    };
    (plan_for_selection(selected), acceleration)
}

fn plan_for_selection(selected: &GpuDeviceOption) -> ResolvedHardwarePlan {
    let colmap_backend = if selected.colmap_compatible {
        ColmapBackend::Gpu
    } else {
        ColmapBackend::Cpu
    };
    ResolvedHardwarePlan {
        selection: selected.selection(),
        device_name: selected.name.clone(),
        device_vendor: selected.vendor.clone(),
        brush_device: selected.cubecl_device(),
        brush_total_memory_mb: selected.total_memory_mb,
        colmap_backend,
        colmap_gpu_index: selected
            .colmap_gpu_index
            .filter(|_| selected.colmap_compatible),
        ba_backend: if selected.colmap_compatible {
            BaBackendPlan::CasparEligible
        } else {
            BaBackendPlan::Ceres
        },
        device_summary: format!(
            "{} · {} · {}",
            selected.name,
            selected.vendor,
            selected.cubecl_device()
        ),
        selection_confidence: selected.selection_confidence,
    }
}

#[derive(Debug)]
enum BrushError {
    Empty,
    Unsupported,
    Timeout,
    Failed(SplatError),
}

impl From<BrushError> for SplatError {
    fn from(error: BrushError) -> Self {
        match error {
            BrushError::Failed(error) => error,
            BrushError::Timeout => SplatError::Process("GPU adapter detection timed out".into()),
            BrushError::Empty | BrushError::Unsupported => SplatError::Process(
                "No Brush-compatible hardware graphics device was detected".into(),
            ),
        }
    }
}

async fn probe_brush_adapters(
    executable: &Path,
) -> std::result::Result<Vec<AdapterRecord>, BrushError> {
    use crate::process::{ProcessManager, ProcessSpec};
    if !executable.is_file() {
        return Err(BrushError::Failed(SplatError::EngineMissing(
            executable.display().to_string(),
        )));
    }
    let missing = std::env::temp_dir().join(format!(
        "ooosplat-gpu-probe-missing-{}",
        uuid::Uuid::new_v4()
    ));
    let manager = ProcessManager::new().short_probe();
    let environment = [
        ("CUBECL_WGPU_DEFAULT_DEVICE".into(), PROBE_DEVICE.into()),
        (
            "RUST_LOG".into(),
            "brush_cli=info,brush_process=info,cubecl_wgpu=info,burn_wgpu=info".into(),
        ),
        ("RUST_BACKTRACE".into(), "0".into()),
    ];
    let run = manager.run_with_environment(
        ProcessSpec {
            executable: executable.to_owned(),
            args: vec![missing.into_os_string()],
            working_directory: None,
            log_path: None,
            observer: None,
        },
        &environment,
    );
    tokio::pin!(run);
    let output = match tokio::time::timeout(PROBE_TIMEOUT, &mut run).await {
        Ok(output) => output.map_err(BrushError::Failed)?,
        Err(_) => {
            manager.cancel();
            // Job/group guards also close inherited pipes if the direct
            // child has already exited or ignores the cancellation signal.
            let _ = tokio::time::timeout(Duration::from_millis(400), run).await;
            return Err(BrushError::Timeout);
        }
    };
    parse_brush_probe(&format!("{}{}", output.stdout, output.stderr))
}

fn parse_brush_probe(text: &str) -> std::result::Result<Vec<AdapterRecord>, BrushError> {
    let adapters = parse_adapter_records(text);
    if adapters.is_empty() {
        return Err(match text.split_once("adapters [") {
            Some((_, list)) if list.trim_start().starts_with(']') => BrushError::Empty,
            Some((_, list)) if list.contains("AdapterInfo {") && list.contains(']') => {
                BrushError::Unsupported
            }
            _ => BrushError::Failed(SplatError::Process("GPU adapter detection failed".into())),
        });
    }
    Ok(adapters)
}

fn parse_adapter_records(text: &str) -> Vec<AdapterRecord> {
    let mut records = Vec::new();
    // The deliberate invalid-device probe prints the complete adapter list in
    // one diagnostic. Restrict parsing to that list so a logger repeating the
    // same diagnostic cannot manufacture duplicate devices. Allocate CubeCL
    // ordinals inside that list before any physical identity checks.
    let Some((_, adapter_list)) = text.split_once("adapters [") else {
        return records;
    };
    let mut rest = adapter_list;
    while let Some(start) = rest.find("AdapterInfo {") {
        if cfg!(windows) {
            let prefix = rest[..start].trim();
            if prefix.starts_with(']') {
                break;
            }
            if !matches!(prefix, "" | ",") {
                return Vec::new();
            }
        }
        rest = &rest[start + "AdapterInfo {".len()..];
        let Some(end) = rest.find('}') else { break };
        let body = &rest[..end];
        rest = &rest[end + 1..];
        let name = match quoted(body, "name: \"") {
            Some(name) => name,
            // An unidentifiable adapter still occupies its CubeCL ordinal.
            None if cfg!(windows) => "",
            None => continue,
        };
        let Some(device_type) = scalar(body, "device_type: ") else {
            continue;
        };
        let kind = match device_type {
            "DiscreteGpu" => BrushDeviceKind::DiscreteGpu,
            "IntegratedGpu" => BrushDeviceKind::IntegratedGpu,
            _ => continue,
        };
        let vendor_id = scalar(body, "vendor: ")
            .and_then(|value| value.parse().ok())
            .unwrap_or_default();
        let device_id = scalar(body, "device: ")
            .and_then(|value| value.parse().ok())
            .unwrap_or_default();
        let pci = quoted(body, "device_pci_bus_id: \"");
        let pci_bus_id = pci
            .filter(|value| !value.is_empty() && *value != "0000:00:00.0")
            .map(str::to_owned);
        let driver = quoted(body, "driver: \"").map(str::to_owned);
        let backend = scalar(body, "backend: ")
            .filter(|backend| {
                *backend != "Metal"
                    || (scalar(body, "vendor: ") == Some("0")
                        && scalar(body, "device: ") == Some("0")
                        && quoted(body, "device_pci_bus_id: \"") == Some(""))
            })
            .map(str::to_owned);
        let index = records.iter().filter(|record| record.kind == kind).count();
        records.push(AdapterRecord {
            name: name.to_owned(),
            vendor_id,
            device_id,
            kind,
            index,
            pci_bus_id,
            driver,
            backend,
            empty_pci_record: (pci == Some("")).then(|| body.trim().to_owned()),
        });
    }
    if cfg!(windows) && !rest.trim_start().starts_with(']') {
        return Vec::new();
    }
    records
}

fn quoted<'a>(body: &'a str, marker: &str) -> Option<&'a str> {
    let value = body.split_once(marker)?.1;
    value.split_once('"').map(|(value, _)| value)
}

fn scalar<'a>(body: &'a str, marker: &str) -> Option<&'a str> {
    let value = body.split_once(marker)?.1;
    Some(value.split(',').next()?.trim())
}

#[cfg(test)]
fn build_inventory(
    adapters: Vec<AdapterRecord>,
    nvidia: Vec<GpuDeviceInfo>,
    nvidia_identities: Vec<LocalGpuIdentity>,
    automatic: &ColmapAccelerationStatus,
) -> GpuInventory {
    join_inventory(adapters, nvidia, nvidia_identities, automatic, None)
}

fn redundant_windows_row(
    adapter: &AdapterRecord,
    adapters: &[AdapterRecord],
    topology: &native::Topology,
) -> bool {
    let Some(record) = &adapter.empty_pci_record else {
        return false;
    };
    if adapter.backend.as_deref() != Some("Vulkan")
        || adapter.vendor_id == 0
        || adapter.device_id == 0
    {
        return false;
    }
    let mut group = adapters.iter().filter(|other| {
        other.vendor_id == adapter.vendor_id && other.device_id == adapter.device_id
    });
    let Some(first) = group.next() else {
        return false;
    };
    first.index < adapter.index
        && first.empty_pci_record.as_ref() == Some(record)
        && group.all(|other| other.empty_pci_record.as_ref() == Some(record))
        && topology.find(adapter).is_some()
}

#[cfg(test)]
fn join_inventory(
    adapters: Vec<AdapterRecord>,
    nvidia: Vec<GpuDeviceInfo>,
    nvidia_identities: Vec<LocalGpuIdentity>,
    automatic: &ColmapAccelerationStatus,
    topology: Option<&native::Topology>,
) -> GpuInventory {
    join_observations(
        adapters,
        nvidia,
        nvidia_identities,
        Some(automatic),
        topology,
    )
}

fn join_observations(
    adapters: Vec<AdapterRecord>,
    nvidia: Vec<GpuDeviceInfo>,
    nvidia_identities: Vec<LocalGpuIdentity>,
    acceleration: Option<&ColmapAccelerationStatus>,
    topology: Option<&native::Topology>,
) -> GpuInventory {
    // Only remove proven aliases. Unmatched/ambiguous rows must continue
    // to count against missing-PCI receipts and auxiliary bindings.
    let adapters: Vec<_> = adapters
        .iter()
        .filter(|a| !topology.is_some_and(|t| redundant_windows_row(a, &adapters, t)))
        .collect();
    let mut model_counts = HashMap::<String, usize>::new();
    for adapter in &adapters {
        *model_counts
            .entry(normalize_name(&adapter.name))
            .or_default() += 1;
    }
    let mut nvidia_ordinals = HashMap::<String, usize>::new();
    let mut devices = Vec::with_capacity(adapters.len());
    let mut preferred = None;
    let adapters = adapters.iter().copied().filter(|adapter| {
        topology.is_none()
            || (adapter.backend.as_deref() == Some("Vulkan")
                && adapter.vendor_id != 0
                && adapter.device_id != 0
                && adapters
                    .iter()
                    .filter(|other| match (&adapter.pci_bus_id, &other.pci_bus_id) {
                        (Some(left), Some(right)) => same_pci(left, right),
                        (Some(_), None) => false,
                        (None, _) => {
                            adapter.vendor_id == other.vendor_id
                                && adapter.device_id == other.device_id
                        }
                    })
                    .count()
                    == 1)
    });
    for adapter in adapters.cloned() {
        // Preserve the original CubeCL ordinal even when a virtual or
        // unidentifiable board was excluded earlier in the list.
        let physical = match topology {
            Some(t) => match t.find(&adapter) {
                Some(gpu) => Some(gpu.clone()),
                None => continue,
            },
            None => None,
        };
        let normalized = normalize_name(&adapter.name);
        let duplicate_model = model_counts.get(&normalized).copied().unwrap_or(0) > 1;
        if topology.is_some() && duplicate_model && adapter.pci_bus_id.is_none() {
            // This row could not pass the missing-PCI launch check.
            continue;
        }
        let pci_identity = adapter
            .pci_bus_id
            .as_deref()
            .or_else(|| physical.as_ref().map(|p| p.pci_bus_id.as_str()))
            .and_then(|pci| {
                let mut matches = nvidia_identities.iter().filter(|identity| {
                    identity
                        .pci_bus_id
                        .as_deref()
                        .is_some_and(|candidate| same_pci(candidate, pci))
                });
                let row = matches.next()?;
                (matches.next().is_none()
                    && (topology.is_none()
                        || (adapter.vendor_id == 0x10de
                            && nvidia_identities
                                .iter()
                                .filter(|other| {
                                    other.index == row.index
                                        || row
                                            .uuid
                                            .as_ref()
                                            .is_some_and(|uuid| other.uuid.as_ref() == Some(uuid))
                                })
                                .count()
                                == 1)))
                    .then_some(row)
            });
        let ordinal = nvidia_ordinals.entry(normalized.clone()).or_default();
        let model_ordinal = *ordinal;
        let mapped_identity = pci_identity.or_else(|| {
            if topology.is_some() {
                return None;
            }
            nvidia_identities
                .iter()
                .filter(|identity| normalize_name(&identity.name) == normalized)
                .nth(model_ordinal)
        });
        let mapped_nvidia = mapped_identity
            .and_then(|identity| nvidia.iter().find(|device| device.index == identity.index))
            .cloned()
            .or_else(|| {
                if topology.is_some() {
                    return None;
                }
                nvidia
                    .iter()
                    .filter(|device| normalize_name(&device.name) == normalized)
                    .nth(model_ordinal)
                    .cloned()
            });
        if pci_identity.is_none() && mapped_nvidia.is_some() {
            *ordinal += 1;
        }
        let cuda_index = match topology {
            Some(t) => physical
                .as_ref()
                .zip(pci_identity)
                .and_then(|(gpu, row)| t.ordinal(gpu, row)),
            None => mapped_nvidia.as_ref().map(|device| device.index),
        };
        let compatible = acceleration.is_some_and(|automatic| {
            cuda_index.is_some()
                && (topology.is_none()
                    || !matches!(
                        automatic.reason_code,
                        AccelerationReasonCode::ColmapUnavailable
                            | AccelerationReasonCode::ColmapCudaUnavailable
                            | AccelerationReasonCode::RequirementsUnavailable
                    ))
                && mapped_nvidia.as_ref().is_some_and(|device| {
                    version_at_least(
                        &device.driver_version,
                        &automatic.requirements.minimum_driver_version,
                    ) && version_at_least(
                        &device.compute_capability,
                        &automatic.requirements.minimum_compute_capability,
                    )
                })
        });
        let confidence = if physical.is_some()
            || (adapter.pci_bus_id.is_some() && pci_identity.is_some() && mapped_nvidia.is_some())
        {
            SelectionConfidence::PciIdentity
        } else if duplicate_model {
            SelectionConfidence::Ordered
        } else {
            SelectionConfidence::UniqueModel
        };
        let stable_uuid = if duplicate_model && topology.is_none() {
            None
        } else {
            mapped_identity.and_then(|identity| identity.uuid.as_deref())
        };
        let mut identity = adapter.clone();
        let mut legacy_ids = Vec::new();
        if let Some(native) = &physical {
            // KMT can prove a slot even when Vulkan omits it. Keep the
            // original Vulkan observation intact for Brush and free space.
            identity
                .pci_bus_id
                .get_or_insert_with(|| native.pci_bus_id.clone());
            if let Some(uuid) = stable_uuid {
                legacy_ids.push(local_device_id(&identity, None));
                let uuid_only = AdapterRecord {
                    pci_bus_id: None,
                    ..identity.clone()
                };
                legacy_ids.push(local_device_id(&uuid_only, Some(uuid)));
            }
        }
        let local_device_id = local_device_id(&identity, stable_uuid);
        if compatible
            && adapter.kind == BrushDeviceKind::DiscreteGpu
            && acceleration
                .and_then(|automatic| automatic.device.as_ref())
                .zip(mapped_nvidia.as_ref())
                .is_some_and(|(a, b)| a.index == b.index)
        {
            preferred = Some(local_device_id.clone());
        }
        let geometry_adapter = adapter
            .backend
            .as_ref()
            .filter(|b| {
                (matches!(b.as_str(), "Vulkan" | "Dx12" | "Metal")
                    && adapter.vendor_id != 0
                    && adapter.device_id != 0
                    && (!duplicate_model || adapter.pci_bus_id.is_some()))
                    || (b.as_str() == "Metal"
                        && adapter.vendor_id == 0
                        && adapter.device_id == 0
                        && adapter.pci_bus_id.is_none()
                        && !duplicate_model)
            })
            .map(
                |backend| ooo_splat_inference::geometry_job::AdapterBinding {
                    name: adapter.name.clone(),
                    vendor_id: adapter.vendor_id,
                    device_id: adapter.device_id,
                    kind: format!("{:?}", adapter.kind),
                    backend: backend.clone(),
                    pci_bus_id: adapter.pci_bus_id.clone(),
                    registry_id: None,
                },
            );
        devices.push(GpuDeviceOption {
            local_device_id,
            name: adapter.name,
            vendor: vendor_name(adapter.vendor_id).to_owned(),
            device_kind: adapter.kind,
            adapter_index: adapter.index,
            total_memory_mb: mapped_nvidia
                .as_ref()
                .and_then(|device| device.total_memory_mb),
            driver: mapped_nvidia
                .as_ref()
                .map(|device| device.driver_version.clone())
                .or(adapter.driver),
            compute_capability: mapped_nvidia
                .as_ref()
                .map(|device| device.compute_capability.clone()),
            colmap_compatible: compatible,
            colmap_gpu_index: cuda_index,
            recommended: false,
            selection_confidence: confidence,
            duplicate_model,
            geometry_adapter,
            physical,
            legacy_ids,
        });
    }
    let recommended = preferred
        .as_ref()
        .and_then(|id| devices.iter().find(|d| &d.local_device_id == id))
        .or_else(|| {
            devices
                .iter()
                .find(|d| d.device_kind == BrushDeviceKind::DiscreteGpu && d.colmap_compatible)
        })
        .or_else(|| {
            devices
                .iter()
                .find(|device| device.device_kind == BrushDeviceKind::DiscreteGpu)
        })
        .or_else(|| devices.first())
        .map(|device| device.local_device_id.clone());
    for device in &mut devices {
        device.recommended = recommended.as_deref() == Some(device.local_device_id.as_str());
    }
    GpuInventory {
        devices,
        recommended_device_id: recommended,
        single_render_device: topology.is_some_and(|t| t.display.len() == 1),
    }
}

/// Do not launch another Brush probe between training and geometry phases.
/// Admission has already populated this inventory for the actual hardware plan.
/// Missing or changed identity means the compute worker cannot be used safely.
pub(crate) async fn selected_device(
    paths: &EnginePaths,
    plan: &ResolvedHardwarePlan,
) -> Option<GpuDeviceOption> {
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() {
        return crate::testing::inventory()
            .ok()?
            .devices
            .into_iter()
            .find(|d| {
                d.matches_selection(&plan.selection)
                    && d.name == plan.device_name
                    && d.cubecl_device() == plan.brush_device
            });
    }
    let cached = INVENTORY_CACHE.get()?.lock().await;
    let (_, key, inventory) = cached.ready.as_ref()?;
    if *key != inventory_key(paths) {
        return None;
    }
    inventory
        .devices
        .iter()
        .find(|d| {
            d.matches_selection(&plan.selection)
                && d.name == plan.device_name
                && d.cubecl_device() == plan.brush_device
        })
        .cloned()
}

pub(super) fn brush_matches(
    line: &str,
    expected: &ooo_splat_inference::PhysicalAdapter,
    cubecl: &str,
    allow_missing_pci: bool,
) -> bool {
    let Some((_, details)) = line.split_once("Created wgpu compute server on device AdapterInfo {")
    else {
        return false;
    };
    let Some((body, _)) = details.split_once('}') else {
        return false;
    };
    let Some((kind, _)) = cubecl.split_once('(') else {
        return false;
    };
    if expected.registry_id.is_some() {
        return NativePlatform::Apple.matches_physical(expected)
            && quoted(body, "name: \"") == Some(expected.name.as_str())
            && scalar(body, "vendor: ") == Some("0")
            && scalar(body, "device: ") == Some("0")
            && scalar(body, "device_type: ") == Some(kind)
            && scalar(body, "backend: ") == Some("Metal")
            && quoted(body, "device_pci_bus_id: \"") == Some("");
    }
    quoted(body, "name: \"").is_some_and(|name| same_model(name, &expected.name))
        && scalar(body, "vendor: ").and_then(|v| v.parse::<u32>().ok()) == Some(expected.vendor_id)
        && scalar(body, "device: ").and_then(|v| v.parse::<u32>().ok()) == Some(expected.device_id)
        && scalar(body, "device_type: ") == Some(kind)
        && scalar(body, "backend: ") == Some("Vulkan")
        && quoted(body, "device_pci_bus_id: \"").is_some_and(|v| {
            if NativePlatform::current() == Some(NativePlatform::Linux) && expected.luid == 0 {
                return ooo_splat_inference::native_adapter::pci_address(v).as_ref()
                    == Some(&expected.pci_bus_id);
            }
            (!v.is_empty() && same_pci(v, &expected.pci_bus_id))
                || (allow_missing_pci && matches!(v, "" | "0000:00:00.0"))
        })
}

fn local_device_id(adapter: &AdapterRecord, stable_uuid: Option<&str>) -> String {
    let mut hash = Sha256::new();
    hash.update(adapter.vendor_id.to_le_bytes());
    hash.update(adapter.device_id.to_le_bytes());
    hash.update(adapter.name.as_bytes());
    hash.update(adapter.pci_bus_id.as_deref().unwrap_or_default().as_bytes());
    hash.update(stable_uuid.unwrap_or_default().as_bytes());
    hash.update([adapter.kind as u8]);
    // A hardware PCI identity survives WGPU adapter-order changes. Platforms
    // that do not expose one deliberately fall back to the system order.
    if adapter.pci_bus_id.is_none() && stable_uuid.is_none() {
        hash.update(adapter.index.to_le_bytes());
    }
    format!("gpu-{}", &format!("{:x}", hash.finalize())[..16])
}

fn same_pci(left: &str, right: &str) -> bool {
    let normalize = |value: &str| {
        value
            .trim()
            .trim_start_matches("00000000:")
            .trim_start_matches("0000:")
            .to_ascii_lowercase()
    };
    normalize(left) == normalize(right)
}

pub(crate) fn same_model(left: &str, right: &str) -> bool {
    let model = |name: &str| {
        normalize_name(
            &name
                .to_ascii_lowercase()
                .replace("(r)", "")
                .replace("(tm)", ""),
        )
    };
    !left.trim().is_empty() && model(left) == model(right)
}

fn normalize_name(value: &str) -> String {
    value
        .chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .flat_map(|character| character.to_lowercase())
        .collect()
}

fn version_at_least(actual: &str, minimum: &str) -> bool {
    let parse = |value: &str| {
        value
            .split('.')
            .map(|part| part.parse::<u64>().unwrap_or_default())
            .collect::<Vec<_>>()
    };
    let mut actual = parse(actual);
    let mut minimum = parse(minimum);
    let length = actual.len().max(minimum.len());
    actual.resize(length, 0);
    minimum.resize(length, 0);
    actual >= minimum
}

fn vendor_name(vendor: u32) -> &'static str {
    match vendor {
        0x10de => "NVIDIA",
        0x1002 | 0x1022 => "AMD",
        0x8086 => "Intel",
        0x106b => "Apple",
        _ => "Other",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pinned_brush_adapter_output_and_filters_software_devices() {
        let text = r#"No Discrete GPU device found, adapters [AdapterInfo { name: "NVIDIA RTX", vendor: 4318, device: 123, device_type: DiscreteGpu, device_pci_bus_id: "0000:01:00.0", driver: "NVIDIA", driver_info: "1", backend: Vulkan }, AdapterInfo { name: "Intel UHD", vendor: 32902, device: 456, device_type: IntegratedGpu, device_pci_bus_id: "0000:00:02.0", driver: "Intel", driver_info: "2", backend: Vulkan }, AdapterInfo { name: "llvmpipe", vendor: 0, device: 0, device_type: Cpu, device_pci_bus_id: "", driver: "", driver_info: "", backend: Vulkan }]"#;
        let parsed = parse_adapter_records(text);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].index, 0);
        assert_eq!(parsed[1].kind, BrushDeviceKind::IntegratedGpu);
        assert_eq!(parsed[0].backend.as_deref(), Some("Vulkan"));
    }

    #[test]
    fn duplicate_models_keep_distinct_local_ids_and_ordered_confidence() {
        let adapter = |bus: &str, index| AdapterRecord {
            name: "NVIDIA RTX".into(),
            vendor_id: 0x10de,
            device_id: 1,
            kind: BrushDeviceKind::DiscreteGpu,
            index,
            pci_bus_id: Some(bus.into()),
            driver: None,
            backend: Some("Vulkan".into()),
            empty_pci_record: None,
        };
        let automatic = ColmapAccelerationStatus {
            backend: ColmapBackend::Cpu,
            detection_state: GpuDetectionState::Ready,
            reason_code: AccelerationReasonCode::NoNvidiaGpu,
            reason: String::new(),
            device: None,
            requirements: super::super::AccelerationRequirements {
                minimum_driver_version: "1".into(),
                minimum_compute_capability: "1".into(),
            },
            detected_nvidia_device_count: 0,
        };
        let inventory = build_inventory(
            vec![adapter("1", 0), adapter("2", 1)],
            vec![],
            vec![],
            &automatic,
        );
        assert_ne!(
            inventory.devices[0].local_device_id,
            inventory.devices[1].local_device_id
        );
        assert!(inventory
            .devices
            .iter()
            .all(|device| device.duplicate_model));
        assert!(inventory
            .devices
            .iter()
            .all(|device| device.selection_confidence == SelectionConfidence::Ordered));
        // Even without a CUDA mapping, a known native PCI identity can bind
        // geometry; without PCI, identical model ordinals cannot.
        assert!(inventory
            .devices
            .iter()
            .all(|d| d.geometry_adapter.is_some()));
        let mut first = adapter("1", 0);
        first.pci_bus_id = None;
        let mut second = adapter("2", 1);
        second.pci_bus_id = None;
        let inventory = build_inventory(vec![first, second], vec![], vec![], &automatic);
        assert!(inventory
            .devices
            .iter()
            .all(|d| d.geometry_adapter.is_none()));
        let serialized = serde_json::to_string(&inventory).unwrap();
        assert!(!serialized.contains("geometryAdapter") && !serialized.contains("pciBusId"));
    }

    #[test]
    fn pci_identity_maps_cuda_and_survives_adapter_reordering() {
        let adapter = |index| AdapterRecord {
            name: "NVIDIA RTX".into(),
            vendor_id: 0x10de,
            device_id: 1,
            kind: BrushDeviceKind::DiscreteGpu,
            index,
            pci_bus_id: Some("0000:01:00.0".into()),
            driver: None,
            backend: Some("Vulkan".into()),
            empty_pci_record: None,
        };
        assert_eq!(
            local_device_id(&adapter(0), None),
            local_device_id(&adapter(1), None)
        );
        assert!(same_pci("00000000:01:00.0", "0000:01:00.0"));
    }

    fn sample_adapter(vendor_id: u32, slot: u32, index: usize) -> AdapterRecord {
        AdapterRecord {
            name: format!("GPU {vendor_id}"),
            vendor_id,
            device_id: 11,
            kind: BrushDeviceKind::DiscreteGpu,
            index,
            pci_bus_id: (slot > 0).then(|| format!("0000:{slot:02x}:00.0")),
            driver: None,
            backend: Some("Vulkan".into()),
            empty_pci_record: None,
        }
    }

    fn board(vendor_id: u32, slot: u32) -> ooo_splat_inference::PhysicalAdapter {
        let a = sample_adapter(vendor_id, slot, 0);
        ooo_splat_inference::PhysicalAdapter {
            name: a.name,
            vendor_id,
            device_id: a.device_id,
            pci_bus_id: a.pci_bus_id.unwrap(),
            luid: slot.into(),
            preferred_index: slot - 1,
            registry_id: None,
        }
    }

    fn management(index: u32) -> GpuDeviceInfo {
        GpuDeviceInfo {
            index,
            name: "GPU 4318".into(),
            driver_version: "600".into(),
            compute_capability: "8.6".into(),
            total_memory_mb: Some(8192),
        }
    }

    fn automatic() -> ColmapAccelerationStatus {
        ColmapAccelerationStatus {
            backend: ColmapBackend::Gpu,
            detection_state: GpuDetectionState::Ready,
            reason_code: AccelerationReasonCode::GpuReady,
            reason: String::new(),
            device: Some(management(0)),
            requirements: super::super::AccelerationRequirements {
                minimum_driver_version: "500".into(),
                minimum_compute_capability: "7.0".into(),
            },
            detected_nvidia_device_count: 2,
        }
    }

    // The two Brush records are from #108. The report did not include a
    // Windows topology, so the DXGI/KMT identity here is synthetic.
    const UHD: &str = r#"AdapterInfo { name: "Intel(R) UHD Graphics 770", vendor: 32902, device: 42880, device_type: IntegratedGpu, device_pci_bus_id: "", driver: "Intel Corporation", driver_info: "101.5590", backend: Vulkan, subgroup_min_size: 8, subgroup_max_size: 32, ... }"#;

    fn uhd_board() -> ooo_splat_inference::PhysicalAdapter {
        ooo_splat_inference::PhysicalAdapter {
            name: "Intel(R) UHD Graphics 770".into(),
            vendor_id: 0x8086,
            device_id: 0xa780,
            pci_bus_id: "0000:00:02.0".into(),
            luid: 17,
            ..Default::default()
        }
    }

    #[test]
    fn repeated_empty_pci_vulkan_rows_bind_one_proven_board_and_verify_brush() {
        let rows = parse_adapter_records(&format!(
            "No Discrete GPU device found, adapters [{UHD}, {UHD}]"
        ));
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].index, rows[1].index), (0, 1));
        let gpu = uhd_board();
        let topology = native::Topology {
            display: vec![gpu.clone()],
            cuda: vec![],
        };
        let inventory = join_inventory(rows, vec![], vec![], &automatic(), Some(&topology));
        assert_eq!(inventory.devices.len(), 1);
        let selected = &inventory.devices[0];
        assert_eq!(selected.physical.as_ref(), Some(&gpu));
        assert_eq!(
            selected.selection_confidence,
            SelectionConfidence::PciIdentity
        );
        assert!(!selected.duplicate_model);
        assert_eq!(selected.geometry_adapter.as_ref().unwrap().pci_bus_id, None);
        let (plan, status) = selected_hardware(selected, &automatic());
        assert_eq!(plan.brush_device, "IntegratedGpu(0)");
        assert_eq!(status.backend, ColmapBackend::Cpu);
        let line = format!("Created wgpu compute server on device {UHD}");
        assert!(brush_matches(&line, &gpu, &plan.brush_device, true));
        assert!(!brush_matches(&line, &gpu, &plan.brush_device, false));
        for wrong in [
            line.replace("\"\"", "\"0000:00:03.0\""),
            line.replace("42880", "42881"),
            line.replace("IntegratedGpu", "DiscreteGpu"),
            line.replace("Vulkan", "Dx12"),
        ] {
            assert!(!brush_matches(&wrong, &gpu, &plan.brush_device, true));
        }
    }

    #[cfg(windows)]
    #[test]
    fn repeated_diagnostic_is_one_list_and_folding_preserves_original_kind_ordinals() {
        let skipped = UHD
            .replace("Intel(R) UHD Graphics 770", "Unsupported")
            .replace("42880", "1")
            .replace("Vulkan", "Dx12");
        let later = UHD
            .replace("Graphics 770", "Graphics 780")
            .replace("42880", "42881");
        let discrete = r#"AdapterInfo { name: "GPU 4318", vendor: 4318, device: 11, device_type: DiscreteGpu, device_pci_bus_id: "0000:01:00.0", backend: Vulkan }"#;
        let log = format!("adapters [{skipped}, {UHD}, {discrete}, {UHD}, {later}]");
        let records = parse_adapter_records(&format!("{log}\n{log}"));
        assert_eq!(records.len(), 5);
        assert!(parse_adapter_records(&format!("adapters [{UHD}, ")).is_empty());
        let mut other = uhd_board();
        other.device_id += 1;
        other.name = "Intel(R) UHD Graphics 780".into();
        other.pci_bus_id = "0000:00:03.0".into();
        other.luid += 1;
        let mut topology = native::Topology {
            display: vec![other, board(0x10de, 1), uhd_board()],
            cuda: vec![],
        };
        let joined = join_inventory(
            records.clone(),
            vec![],
            vec![],
            &automatic(),
            Some(&topology),
        );
        assert_eq!(
            joined
                .devices
                .iter()
                .map(GpuDeviceOption::cubecl_device)
                .collect::<Vec<_>>(),
            ["IntegratedGpu(1)", "DiscreteGpu(0)", "IntegratedGpu(3)"]
        );
        let intel = &joined.devices[0];
        assert!(!joined.single_physical(intel));
        assert!(joined.devices[1].recommended);
        assert!(joined.first_selection(&Default::default()).is_none());
        let reordered = join_inventory(
            parse_adapter_records(&format!("adapters [{UHD}]")),
            vec![],
            vec![],
            &automatic(),
            Some(&topology),
        );
        assert_eq!(
            reordered.find(&intel.selection()).unwrap().cubecl_device(),
            "IntegratedGpu(0)"
        );
        topology.display.pop();
        let removed = join_inventory(records, vec![], vec![], &automatic(), Some(&topology));
        assert!(removed.find(&intel.selection()).is_none());
        assert_eq!(removed.devices.len(), 2);
    }

    #[test]
    fn empty_pci_aliases_require_complete_unique_topology_and_identical_vulkan_evidence() {
        let join = |second: &str, display| {
            let adapters = parse_adapter_records(&format!("adapters [{UHD}, {second}]"));
            assert_eq!(adapters.len(), 2);
            join_inventory(
                adapters,
                vec![],
                vec![],
                &automatic(),
                Some(&native::Topology {
                    display,
                    cuda: vec![],
                }),
            )
        };
        let one = uhd_board();
        for different in [
            UHD.replace("Vulkan", "Dx12"),
            UHD.replace("IntegratedGpu", "DiscreteGpu"),
            UHD.replace("770", "780"),
            UHD.replace("101.5590", "101.5591"),
            UHD.replace("42880", "42881"),
            UHD.replace("device_pci_bus_id: \"\", ", ""),
        ] {
            assert!(
                join(&different, vec![one.clone()]).devices.is_empty(),
                "{different}"
            );
        }
        assert!(join(UHD, vec![]).devices.is_empty());
        for (bus, luid) in [
            ("", 17),
            ("0000:00:00.0", 17),
            ("0000:00:20.0", 17),
            ("0000:00:02.0", 0),
        ] {
            let mut invalid = one.clone();
            invalid.pci_bus_id = bus.into();
            invalid.luid = luid;
            assert!(join(UHD, vec![invalid]).devices.is_empty());
        }
        let mut twin = one.clone();
        twin.luid += 1;
        twin.pci_bus_id = "0000:00:03.0".into();
        let mut no_pci = twin.clone();
        no_pci.pci_bus_id.clear();
        let mut unknown = no_pci.clone();
        unknown.vendor_id = 0;
        let mut conflict = board(0x10de, 1);
        conflict.luid = one.luid;
        let mut same_bus = board(0x10de, 1);
        same_bus.pci_bus_id.clone_from(&one.pci_bus_id);
        for unresolved in [twin, no_pci, unknown, conflict, same_bus] {
            assert!(join(UHD, vec![one.clone(), unresolved]).devices.is_empty());
        }
    }

    #[test]
    fn explicit_pci_twins_win_over_empty_rows_and_require_matching_receipts() {
        let first = uhd_board();
        let mut second = first.clone();
        second.pci_bus_id = "0000:00:03.0".into();
        second.luid += 1;
        let row = |gpu: &ooo_splat_inference::PhysicalAdapter| {
            UHD.replace("\"\"", &format!("\"{}\"", gpu.pci_bus_id))
        };
        let text = format!("adapters [{UHD}, {}, {UHD}, {}]", row(&first), row(&second));
        let topology = native::Topology {
            display: vec![second.clone(), first.clone()],
            cuda: vec![],
        };
        let inventory = join_inventory(
            parse_adapter_records(&text),
            vec![],
            vec![],
            &automatic(),
            Some(&topology),
        );
        assert_eq!(inventory.devices.len(), 2);
        let [a, b] = inventory.devices.as_slice() else {
            unreachable!()
        };
        assert_eq!((a.adapter_index, b.adapter_index), (1, 3));
        assert_ne!(a.local_device_id, b.local_device_id);
        assert!(a.duplicate_model && b.duplicate_model);
        assert_eq!(
            a.geometry_adapter.as_ref().unwrap().pci_bus_id,
            Some(first.pci_bus_id.clone())
        );
        let line = |info: &str| format!("Created wgpu compute server on device {info}");
        assert!(brush_matches(
            &line(&row(&first)),
            &first,
            &a.cubecl_device(),
            false
        ));
        assert!(!brush_matches(
            &line(&row(&second)),
            &first,
            &a.cubecl_device(),
            false
        ));
        assert!(!brush_matches(
            &line(UHD),
            &first,
            &a.cubecl_device(),
            false
        ));
    }

    #[test]
    fn discovery_only_reads_fresh_inventory_for_the_same_engine_identity() {
        let root = tempfile::tempdir().unwrap();
        let paths = EnginePaths {
            root: root.path().into(),
            brush: root.path().join("brush"),
            colmap: root.path().join("colmap"),
            ffmpeg: root.path().join("ffmpeg"),
            ffprobe: root.path().join("ffprobe"),
        };
        let mut cache = InventoryCache::default();
        let key = inventory_key(&paths);
        assert!(cache.fresh(&key).is_none());
        cache
            .finish(&paths, inventory_key(&paths), Ok(test_inventory()))
            .unwrap();
        assert_eq!(
            cache.fresh(&key).unwrap().devices[0].local_device_id,
            "test-gpu"
        );
        std::fs::File::create_new(&paths.brush).unwrap();
        assert!(cache.fresh(&inventory_key(&paths)).is_none());
        cache.ready.as_mut().unwrap().0 -= INVENTORY_TTL + Duration::from_secs(1);
        assert!(cache.fresh(&key).is_none());
        assert!(cache.ready.is_some());
    }

    #[cfg(windows)]
    #[test]
    fn failed_inventory_refresh_invalidates_success_and_only_throttles_status() {
        let root = tempfile::tempdir().unwrap();
        let paths = EnginePaths {
            root: root.path().into(),
            brush: root.path().join("brush"),
            colmap: root.path().join("colmap/bin/colmap"),
            ffmpeg: root.path().join("ffmpeg"),
            ffprobe: root.path().join("ffprobe"),
        };
        let key = || inventory_key(&paths);
        let mut cache = InventoryCache::default();
        use InventoryQuery::*;
        for failure in [
            Err(SplatError::Process("probe".into())),
            Ok(GpuInventory {
                devices: vec![],
                ..test_inventory()
            }),
        ] {
            assert!(cache.begin(&key(), Refresh).unwrap().is_none());
            cache.finish(&paths, key(), Ok(test_inventory())).unwrap();
            assert!(cache.begin(&key(), Status).unwrap().is_some());
            assert!(cache.begin(&key(), Refresh).unwrap().is_none());
            assert!(cache.ready.is_none());
            assert!(cache.finish(&paths, key(), failure).is_err());
            assert!(cache.begin(&key(), Status).is_err());
            assert!(cache.begin(&key(), Cached).unwrap().is_none());
        }
        assert!(cache
            .finish(&paths, key(), Err(SplatError::Cancelled))
            .is_err());
        cache.failed.as_mut().unwrap().0 -= STATUS_RETRY;
        assert!(cache.begin(&key(), Status).unwrap().is_none());
        cache.finish(&paths, key(), Ok(test_inventory())).unwrap();
        assert!(cache.begin(&key(), Status).unwrap().is_some());
        let previous = key();
        std::fs::File::create_new(&paths.brush).unwrap();
        assert!(cache.begin(&key(), Status).unwrap().is_none());
        assert!(cache
            .finish(&paths, previous, Ok(test_inventory()))
            .is_err());
        assert!(cache.ready.is_none());
    }

    #[test]
    fn a_single_brush_row_does_not_prove_a_single_physical_render_device() {
        let join = |display| {
            join_inventory(
                vec![sample_adapter(0x1002, 1, 0)],
                vec![],
                vec![],
                &automatic(),
                Some(&native::Topology {
                    display,
                    cuda: vec![],
                }),
            )
        };
        let one = board(0x1002, 1);
        let inventory = join(vec![one.clone()]);
        let selected = &inventory.devices[0];
        assert_eq!(inventory.single_physical(selected), cfg!(windows));
        let mut wrong = selected.clone();
        wrong.physical.as_mut().unwrap().luid = 0;
        assert!(!inventory.single_physical(&wrong));
        let mut unknown = board(0x8086, 2);
        unknown.pci_bus_id.clear();
        let extra = join(vec![one, unknown]);
        assert_eq!(extra.devices.len(), 1);
        assert!(!extra.single_physical(&extra.devices[0]));
    }

    #[test]
    fn linux_auxiliary_joins_reordered_twins_by_full_pci_and_uses_brush_names() {
        let platform = NativePlatform::Linux;
        let mut first = board(0x1002, 1);
        first.name.clear();
        let mut second = board(0x1002, 2);
        second.name = "different board label".into();
        let brush = vec![sample_adapter(0x1002, 2, 0), sample_adapter(0x1002, 1, 1)];
        let join = |brush, physical: &[ooo_splat_inference::PhysicalAdapter]| {
            let mut inventory = build_inventory(brush, vec![], vec![], &automatic());
            platform.bind_inventory(&mut inventory, physical);
            inventory
        };
        let physical = [first.clone(), second.clone()];
        let joined = join(brush.clone(), &physical);
        let (target, adapter) = platform.target(&joined.devices[0]).unwrap();
        assert_eq!(target.pci_bus_id, second.pci_bus_id);
        assert_eq!(adapter.name, "GPU 4098");
        assert_eq!(target.name, adapter.name);
        assert_eq!(target.preferred_index, 0);
        assert_eq!(
            platform.target(&joined.devices[1]).unwrap().0.pci_bus_id,
            first.pci_bus_id
        );
        let line = r#"Created wgpu compute server on device AdapterInfo { name: "GPU 4098", vendor: 4098, device: 11, device_type: DiscreteGpu, device_pci_bus_id: "0000:02:00.0", backend: Vulkan }"#;
        assert!(brush_matches(line, target, "DiscreteGpu(0)", false));
        assert!(!brush_matches(
            &line.replace("Vulkan", "Metal"),
            target,
            "DiscreteGpu(0)",
            false
        ));
        let mut conflict = second.clone();
        conflict.device_id += 1;
        for invalid in [vec![], vec![conflict], vec![second.clone(), second.clone()]] {
            assert!(platform
                .target(&join(brush.clone(), &invalid).devices[0])
                .is_none());
        }
        for bus in [
            None,
            Some("02:00.0"),
            Some("0001:02:00.0"),
            Some("0000:01:00.0"),
        ] {
            let mut ambiguous = brush.clone();
            ambiguous[0].pci_bus_id = bus.map(str::to_owned);
            assert!(platform
                .target(&join(ambiguous, &physical).devices[0])
                .is_none());
        }
    }

    #[test]
    fn metal_uses_one_real_zero_id_adapter_not_a_pci_or_permanent_registry_id() {
        let platform = NativePlatform::Apple;
        let info = r#"AdapterInfo { name: "Apple M4", vendor: 0, device: 0, device_type: IntegratedGpu, device_pci_bus_id: "", backend: Metal }"#;
        let line = format!("Created wgpu compute server on device {info}");
        let physical = |id| ooo_splat_inference::PhysicalAdapter {
            name: "Apple M4".into(),
            registry_id: id,
            ..Default::default()
        };
        let bind = |info: &str, physical: &[ooo_splat_inference::PhysicalAdapter]| {
            let mut inventory = build_inventory(
                parse_adapter_records(&format!("adapters [{info}]")),
                vec![],
                vec![],
                &automatic(),
            );
            platform.bind_inventory(&mut inventory, physical);
            inventory.devices.remove(0)
        };
        let one = physical(Some(987654321));
        let device = bind(info, std::slice::from_ref(&one));
        let (gpu, adapter) = platform.target(&device).unwrap();
        assert_eq!(adapter.registry_id, one.registry_id);
        assert!(adapter.pci_bus_id.is_none());
        assert_eq!(
            device.selection(),
            bind(info, &[physical(Some(9))]).selection()
        );
        let json = serde_json::to_string(&device).unwrap();
        assert!(!json.contains("987654321") && !json.contains("registryId"));
        assert!(brush_matches(&line, gpu, "IntegratedGpu(0)", false));
        for wrong in [
            line.replace("Metal", "Vulkan"),
            line.replace("M4", "M5"),
            line.replace("IntegratedGpu", "DiscreteGpu"),
            line.replace("vendor: 0", "vendor: 1"),
            line.replace("\"\"", "\"0000:01:00.0\""),
        ] {
            assert!(!brush_matches(&wrong, gpu, "IntegratedGpu(0)", true));
        }
        for invalid in [
            vec![],
            vec![physical(None)],
            vec![physical(Some(0))],
            vec![one.clone(), one.clone()],
        ] {
            assert!(platform.target(&bind(info, &invalid)).is_none());
        }
        assert!(platform
            .target(&bind(&format!("{info}, {info}"), &[one]))
            .is_none());
        let mut mac = automatic();
        mac.backend = ColmapBackend::Cpu;
        mac.reason_code = AccelerationReasonCode::MacOsCpuOnly;
        mac.reason = "Metal".into();
        mac.device = None;
        let (plan, acceleration) = selected_hardware(&device, &mac);
        assert_eq!(acceleration, mac);
        assert!(plan.brush_total_memory_mb.is_none());
        let absent = bind(info, &[]);
        assert!(absent.matches_metal_plan(&plan));
        assert!(platform.missing_registry(&absent));
        assert!(!platform.missing_registry(&device));
        assert!(!platform.missing_registry(&bind(info, &[physical(Some(0))])));
        assert!(!platform.missing_registry(&bind(info, &[physical(Some(1)), physical(Some(2))])));
        assert!(!platform.missing_registry(&bind(
            info,
            &[ooo_splat_inference::PhysicalAdapter {
                name: "Other".into(),
                ..physical(Some(3))
            }]
        )));
        let mut wrong = plan.clone();
        wrong.selection.local_device_id.clear();
        assert!(!absent.matches_metal_plan(&wrong));
        wrong = plan.clone();
        wrong.device_name = "Other".into();
        assert!(!absent.matches_metal_plan(&wrong));
        wrong = plan;
        wrong.brush_device = "IntegratedGpu(1)".into();
        assert!(!absent.matches_metal_plan(&wrong));
    }

    #[test]
    fn native_pci_pins_a_unique_vulkan_adapter_even_when_brush_has_no_pci() {
        let adapter = sample_adapter(0x1002, 0, 0);
        let inventory = |display| {
            join_inventory(
                vec![adapter.clone()],
                vec![],
                vec![],
                &automatic(),
                Some(&native::Topology {
                    display,
                    cuda: vec![],
                }),
            )
        };
        let one = board(0x1002, 1);
        let two = board(0x1002, 2);
        let first = inventory(vec![one.clone()]);
        let selected = &first.devices[0];
        assert_eq!(selected.geometry_adapter.as_ref().unwrap().pci_bus_id, None);
        assert_eq!(
            selected.selection_confidence,
            SelectionConfidence::PciIdentity
        );
        let weak = GpuSelection {
            local_device_id: local_device_id(&adapter, None),
            ..selected.selection()
        };
        assert!(first.find(&weak).is_none());
        assert!(inventory(vec![two.clone()])
            .find(&selected.selection())
            .is_none());
        assert!(inventory(vec![one.clone(), two.clone()]).devices.is_empty());
        let mut unknown = two;
        unknown.pci_bus_id.clear();
        assert!(inventory(vec![one.clone(), unknown]).devices.is_empty());
        let line = r#"Created wgpu compute server on device AdapterInfo { name: "GPU 4098", vendor: 4098, device: 11, device_type: DiscreteGpu, device_pci_bus_id: "", backend: Vulkan }"#;
        assert!(brush_matches(line, &one, "DiscreteGpu(0)", true));
        assert!(!brush_matches(line, &one, "DiscreteGpu(0)", false));
        assert!(!brush_matches(
            &line.replace("\"\"", "\"0000:02:00.0\""),
            &one,
            "DiscreteGpu(0)",
            true
        ));
        assert!(!brush_matches(
            &line.replace("Vulkan", "Dx12"),
            &one,
            "DiscreteGpu(0)",
            true
        ));
    }

    #[cfg(windows)]
    #[test]
    fn proven_old_pci_selection_survives_confidence_and_cubecl_reordering() {
        let original = sample_adapter(0x1002, 1, 0);
        let mut frozen = selected_hardware(
            &build_inventory(vec![original.clone()], vec![], vec![], &automatic()).devices[0],
            &automatic(),
        )
        .0;
        assert_eq!(
            frozen.selection_confidence,
            SelectionConfidence::UniqueModel
        );
        let topology = native::Topology {
            display: vec![board(0x1002, 1)],
            cuda: vec![],
        };
        let live = join_inventory(
            vec![sample_adapter(0x1002, 1, 2)],
            vec![],
            vec![],
            &automatic(),
            Some(&topology),
        );
        let actual = live.find(&frozen.selection).unwrap();
        let mut plan = selected_hardware(actual, &automatic()).0;
        plan.selection = frozen.selection.clone();
        assert!(frozen.same_execution_device(&plan));
        frozen.selection.local_device_id = local_device_id(&sample_adapter(0x1002, 2, 0), None);
        assert!(!frozen.same_training_device(&plan));
        assert!(live.find(&frozen.selection).is_none());
    }

    #[tokio::test]
    async fn native_twin_mapping_preserves_cubecl_and_uses_cuda_ordinals_for_sift_and_ba() {
        let adapters = vec![sample_adapter(0x10de, 1, 1), sample_adapter(0x10de, 2, 2)];
        let ids = [uuid::Uuid::from_u128(11), uuid::Uuid::from_u128(22)];
        let mut topology = native::Topology {
            display: vec![board(0x10de, 2), board(0x10de, 1), board(0x8086, 3)],
            cuda: vec![],
        };
        for (i, id) in ids.iter().enumerate() {
            topology.cuda.push(native::CudaDevice {
                ordinal: 1 - i as u32,
                pci: adapters[i].pci_bus_id.clone().unwrap(),
                uuid: *id,
                luid: Some(i as u64 + 1),
            });
        }
        let joined = |topology: &native::Topology| {
            let mut integrated = sample_adapter(0x8086, 3, 0);
            integrated.kind = BrushDeviceKind::IntegratedGpu;
            let mut all = vec![sample_adapter(42, 4, 0), integrated];
            all.extend(adapters.clone());
            let records = adapters
                .iter()
                .enumerate()
                .map(|(i, a)| LocalGpuIdentity {
                    index: i as u32,
                    name: a.name.clone(),
                    pci_bus_id: a.pci_bus_id.clone(),
                    uuid: Some(format!("GPU-{}", ids[i])),
                })
                .collect();
            join_inventory(
                all,
                vec![management(0), management(1)],
                records,
                &automatic(),
                Some(topology),
            )
        };
        let inventory = joined(&topology);
        assert_eq!(inventory.devices.len(), 3);
        let first = &inventory.devices[1];
        let second = &inventory.devices[2];
        assert!(first.recommended);
        let legacy = GpuSelection {
            local_device_id: local_device_id(&adapters[0], None),
            ..first.selection()
        };
        assert_ne!(legacy, first.selection());
        assert!(inventory.same_physical(&legacy, &first.selection()));
        assert!(!inventory.same_physical(&legacy, &second.selection()));
        let mut settings = crate::project::catalog::HardwareSettings::default();
        assert_eq!(inventory.first_selection(&settings), None);
        settings.default_gpu = Some(legacy.clone());
        assert_eq!(inventory.first_selection(&settings), None);
        settings.ask_on_multiple_gpus = false;
        assert_eq!(
            inventory.first_selection(&settings),
            Some(first.selection())
        );
        assert_eq!(inventory.find(&second.selection()), Some(second));
        let (plan, status) = selected_hardware(first, &automatic());
        assert_eq!(plan.brush_device, "DiscreteGpu(1)");
        assert_eq!(status.gpu_index(), Some(1));
        assert_eq!(second.colmap_gpu_index, Some(0));
        let (igpu, cpu) = selected_hardware(&inventory.devices[0], &automatic());
        assert_eq!(igpu.ba_backend, BaBackendPlan::Ceres);
        assert_eq!(cpu.gpu_index(), None);
        let root = tempfile::tempdir().unwrap();
        let exe = root.path().join("not-an-executable");
        let database = super::super::colmap_ba::compatible_database_for_test(root.path());
        super::super::colmap_ba::cache_success_for_test(&exe, 1).await;
        if !cfg!(target_os = "macos") {
            assert_eq!(
                super::super::colmap_ba::select_for_mapper(
                    &exe,
                    &database,
                    status.gpu_index(),
                    true
                )
                .await
                .gpu_index,
                Some(1)
            );
        }
        assert_eq!(
            super::super::colmap_ba::select_for_mapper(&exe, &database, cpu.gpu_index(), true)
                .await
                .gpu_index,
            None
        );
        let public = serde_json::to_string(&inventory).unwrap();
        assert!(
            !public.contains("0000:01:00.0")
                && !public.contains("GPU-00000000")
                && !public.contains(&legacy.local_device_id)
        );
        topology.cuda[0].ordinal = 0;
        assert!(joined(&topology)
            .devices
            .iter()
            .all(|d| !d.colmap_compatible));
        topology.cuda[0].ordinal = 1;
        topology.cuda[0].luid = Some(2);
        assert!(!joined(&topology).devices[1].colmap_compatible);
        topology.display.remove(1);
        let removed = joined(&topology);
        assert!(removed.find(&legacy).is_none());
        assert!(removed.first_selection(&settings).is_none());
    }

    #[test]
    fn recommendation_follows_existing_colmap_choice_through_pci_mapping() {
        let adapters = ["0000:01:00.0", "0000:02:00.0"]
            .into_iter()
            .enumerate()
            .map(|(index, bus)| AdapterRecord {
                name: "NVIDIA RTX".into(),
                vendor_id: 0x10de,
                device_id: 1,
                kind: BrushDeviceKind::DiscreteGpu,
                index,
                pci_bus_id: Some(bus.into()),
                driver: None,
                backend: Some("Vulkan".into()),
                empty_pci_record: None,
            })
            .collect();
        let device = |index| GpuDeviceInfo {
            index,
            name: "NVIDIA RTX".into(),
            driver_version: "600".into(),
            compute_capability: "9.0".into(),
            total_memory_mb: Some(8192),
        };
        let identities = vec![
            LocalGpuIdentity {
                index: 0,
                name: "NVIDIA RTX".into(),
                pci_bus_id: Some("00000000:02:00.0".into()),
                uuid: Some("second".into()),
            },
            LocalGpuIdentity {
                index: 1,
                name: "NVIDIA RTX".into(),
                pci_bus_id: Some("00000000:01:00.0".into()),
                uuid: Some("first".into()),
            },
        ];
        let automatic = ColmapAccelerationStatus {
            backend: ColmapBackend::Gpu,
            detection_state: GpuDetectionState::Ready,
            reason_code: AccelerationReasonCode::GpuReady,
            reason: String::new(),
            device: Some(device(1)),
            requirements: super::super::AccelerationRequirements {
                minimum_driver_version: "1".into(),
                minimum_compute_capability: "1".into(),
            },
            detected_nvidia_device_count: 2,
        };
        let inventory =
            build_inventory(adapters, vec![device(0), device(1)], identities, &automatic);
        assert_eq!(inventory.devices[0].colmap_gpu_index, Some(1));
        assert_eq!(inventory.devices[1].colmap_gpu_index, Some(0));
        assert!(inventory.devices[0].recommended);
        assert!(inventory
            .devices
            .iter()
            .all(|device| device.selection_confidence == SelectionConfidence::PciIdentity));
    }
}
