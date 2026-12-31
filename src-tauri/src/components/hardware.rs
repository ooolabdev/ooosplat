//! Local component admission. Reading the catalogue must not start Brush, CUDA,
//! nvidia-smi or a worker. Explicit refresh and execution use the same bounded,
//! physical-device inventory as the rest of the pipeline.
mod cuda;
mod disk;
#[cfg(test)]
mod tests;

use crate::{
    engines::{
        gpu_selection::{self, GpuInventory},
        EnginePaths,
    },
    tasks::{self, ServiceError},
};
pub(crate) use disk::disk;
use serde::Serialize;
use serde_json::{json, Value};
use std::{sync::OnceLock, time::Duration};

const WINDOWS: &str = "windows-x86_64";
const PLATFORMS: &[&str] = &[WINDOWS, "linux-x86_64", "macos-aarch64"];
const PROBE_LIMIT: Duration = Duration::from_secs(12);

#[derive(Debug, Clone)]
pub(crate) struct Snapshot {
    platform: &'static str,
    ram_bytes: Option<u64>,
    inventory: Option<GpuInventory>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Compatibility {
    pub state: String,
    pub reason: Option<String>,
    pub compatible_gpus: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    detected_gpus: Vec<cuda::DetectedGpu>,
    pub requirements: Value,
    pub physical_ram_bytes: Option<u64>,
    // Process-local. Never round-trip an ordinal through the UI or a saved job.
    #[serde(skip)]
    pub cuda_ordinal: Option<u32>,
}

#[derive(Clone, Copy, Debug)]
struct Denied {
    state: &'static str,
    code: &'static str,
}

fn unknown(code: &'static str) -> Denied {
    Denied {
        state: "unknown",
        code,
    }
}

fn unsupported(code: &'static str) -> Denied {
    Denied {
        state: "unsupported",
        code,
    }
}

impl Compatibility {
    fn deny(mut self, issue: Denied) -> Self {
        self.state = issue.state.into();
        self.reason = Some(issue.code.into());
        self.cuda_ordinal = None;
        self
    }

    pub(crate) fn allowed(&self) -> bool {
        matches!(self.state.as_str(), "supported" | "limited")
    }

    pub(crate) fn require(&self) -> tasks::Result<()> {
        if self.allowed() {
            return Ok(());
        }
        let code = self.reason.as_deref().unwrap_or("COMPONENT_UNKNOWN");
        Err(ServiceError::new(code, "当前设备未通过组件兼容性检查"))
    }

    /// Installation may proceed if any card qualifies. A multi-card launch
    /// must check the task's specific local ID against a refreshed inventory.
    pub(crate) fn require_cuda_ordinal(&self) -> tasks::Result<u32> {
        self.require()?;
        self.cuda_ordinal
            .ok_or_else(|| ServiceError::new("GPU_SELECTION_REQUIRED", "请选择能运行此组件的显卡"))
    }
}

fn physical_ram() -> Option<u64> {
    static RAM: OnceLock<u64> = OnceLock::new();
    if let Some(bytes) = RAM.get() {
        return Some(*bytes);
    }
    let mut system = sysinfo::System::new();
    system.refresh_memory_specifics(sysinfo::MemoryRefreshKind::nothing().with_ram());
    let bytes = system.total_memory();
    if bytes == 0 {
        return None;
    }
    Some(*RAM.get_or_init(|| bytes))
}

pub(crate) async fn inspect(engines: &EnginePaths, refresh: bool) -> Snapshot {
    let mut snapshot = Snapshot::host();
    if !PLATFORMS.contains(&snapshot.platform) {
        return snapshot;
    }
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() {
        snapshot.inventory = crate::testing::inventory().ok();
        return snapshot;
    }
    snapshot.inventory = if refresh {
        // Never fall back to the last good list on timeout, cancellation or
        // driver failure. CUDA ordinals can change between tasks.
        tokio::time::timeout(PROBE_LIMIT, gpu_selection::inventory(engines, true))
            .await
            .ok()
            .and_then(Result::ok)
    } else {
        gpu_selection::cached_inventory(engines)
    };
    snapshot
}

fn moge_bytes() -> u64 {
    static SIZE: OnceLock<u64> = OnceLock::new();
    *SIZE.get_or_init(|| {
        let lock: Value =
            serde_json::from_str(include_str!("../../../engines/inference-runtime.json"))
                .expect("compiled inference catalogue");
        lock["model"]["size"].as_u64().expect("locked MoGe size")
    })
}

/// The caller passes the size of the model resolved from the compiled lock.
/// Use exactly the same CPU eligibility policy as the component catalogue.
pub(crate) fn admit_model(bytes: u64) -> Result<(), &'static str> {
    Snapshot::host().model_admission(bytes).map_err(|e| e.code)
}

// gpu_selection supplies legacy IDs only for proven physical identities.
// A raw local ID carries no device kind, so require uniqueness across kinds.
fn canonical_id<'a>(inventory: &'a GpuInventory, id: &str) -> Option<&'a str> {
    if id.is_empty() {
        return None;
    }
    let mut matches = inventory
        .devices
        .iter()
        .filter(|d| d.local_device_id == id || d.legacy_ids.iter().any(|alias| alias == id));
    let device = matches.next()?;
    matches
        .next()
        .is_none()
        .then_some(device.local_device_id.as_str())
}

impl Snapshot {
    pub(super) fn selected_hardware(&self, gpu: Option<&str>) -> Option<Value> {
        let inventory = self.inventory.as_ref()?;
        let id = canonical_id(inventory, gpu?)?;
        let device = inventory.devices.iter().find(|d| d.local_device_id == id)?;
        Some(json!({"deviceName":device.name,"selection":device.selection()}))
    }

    fn host() -> Self {
        Self {
            platform: match (std::env::consts::OS, std::env::consts::ARCH) {
                ("windows", "x86_64") => WINDOWS,
                ("linux", "x86_64") => "linux-x86_64",
                ("macos", "aarch64") => "macos-aarch64",
                _ => "other",
            },
            ram_bytes: physical_ram(),
            inventory: None,
        }
    }

    fn report(&self, requirements: Value) -> Compatibility {
        Compatibility {
            state: "supported".into(),
            reason: None,
            compatible_gpus: vec![],
            detected_gpus: vec![],
            requirements,
            physical_ram_bytes: self.ram_bytes,
            cuda_ordinal: None,
        }
    }

    fn model_admission(&self, bytes: u64) -> Result<(), Denied> {
        if !PLATFORMS.contains(&self.platform) {
            return Err(unsupported("COMPONENT_UNSUPPORTED_PLATFORM"));
        }
        // No measured peak or published RAM minimum. Use one locked model
        // payload as a screening estimate. Do not require a GPU, add the
        // sizes of sequential sessions, or gate on fluctuating free RAM.
        match self.ram_bytes {
            None | Some(0) => Err(unknown("COMPONENT_RAM_UNKNOWN")),
            Some(total) if total < bytes => Err(unsupported("COMPONENT_RAM_INSUFFICIENT")),
            Some(_) => Ok(()),
        }
    }

    pub(crate) fn check(&self, id: &str, gpu: Option<&str>) -> Compatibility {
        match id {
            "gpu-runtime" | "flashsfm" | "instantgs" | "vggt-mu" => self.cuda(gpu, id == "vggt-mu"),
            "ffmpeg" | "colmap" | "brush" => self.core(id, gpu),
            "sam" | "dino" | "moge" => {
                let bytes = if id == "moge" {
                    moge_bytes()
                } else {
                    crate::mask_models::model_bytes(id).expect("compiled mask model")
                };
                let report = self.report(json!({
                    "platforms": PLATFORMS, "cpuSupported": true,
                    "ramEstimateBytes": bytes, "ramEstimateBasis": "modelFiles",
                    "minimumRamBytes": null,
                }));
                match self.model_admission(bytes) {
                    Ok(()) => report,
                    Err(issue) => report.deny(issue),
                }
            }
            _ => self
                .report(json!({}))
                .deny(unsupported("COMPONENT_UNKNOWN")),
        }
    }

    fn core(&self, id: &str, gpu: Option<&str>) -> Compatibility {
        let mut report = self.report(json!({
            "platforms": PLATFORMS, "cpuSupported": id != "brush",
        }));
        if !PLATFORMS.contains(&self.platform) {
            return report.deny(unsupported("COMPONENT_UNSUPPORTED_PLATFORM"));
        }
        if id == "ffmpeg" {
            return report;
        }
        let Some(inventory) = self.inventory.as_ref() else {
            return if id == "brush" {
                report.deny(unknown("COMPONENT_GPU_UNKNOWN"))
            } else {
                report
            };
        };
        report.compatible_gpus = inventory
            .devices
            .iter()
            .filter(|d| id == "brush" || d.colmap_compatible)
            .map(|d| d.local_device_id.clone())
            .collect();
        let unavailable = gpu.is_some_and(|id| {
            canonical_id(inventory, id)
                .is_none_or(|current| !report.compatible_gpus.iter().any(|v| v == current))
        });
        if report.compatible_gpus.is_empty() || unavailable {
            if id == "brush" {
                return report.deny(unsupported("GPU_SELECTION_UNAVAILABLE"));
            }
            report.state = "limited".into();
            report.reason = Some("COMPONENT_CPU_FALLBACK".into());
        }
        report
    }
}
