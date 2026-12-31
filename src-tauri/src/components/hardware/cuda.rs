use super::{canonical_id, unknown, unsupported, Compatibility, Denied, Snapshot, WINDOWS};
use crate::engines::gpu_selection::GpuDeviceOption;
use serde::Serialize;
use serde_json::json;

// Product thresholds, not the upstream engines' physical minima. Only admit
// architectures covered by the shipped runtime and the selected native build.
const VALIDATED_DRIVER: (u32, u32) = (616, 92);
const VALIDATED_VRAM_MIB: u64 = 8 * 1024;
const COMMON: &[&str] = &["7.5", "8.0", "8.6", "8.9", "9.0", "10.0", "12.0"];
// The first sm_86 cubins also run on Ada (same major, higher minor).
const ORIGINAL: &[&str] = &["8.6", "8.9"];

pub(super) fn architectures(id: &str, original: bool) -> &'static [&'static str] {
    match id {
        "flashsfm" | "instantgs" if original => ORIGINAL,
        // Warp reductions in the training kernels require Ampere or later.
        "instantgs" => &COMMON[1..],
        "gpu-runtime" | "vggt-mu" | "flashsfm" => COMMON,
        _ => &[],
    }
}

// Desktop diagnostics only. Join by the opaque local ID, never an ordinal,
// adapter name, PCI address or UUID. Never echo an unparsed probe response.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DetectedGpu {
    local_device_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    compute_capability: Option<String>,
    driver: Option<String>,
    #[serde(rename = "vramMiB")]
    vram_mib: Option<u64>,
    reason: Option<&'static str>,
}

fn version(s: &str) -> Option<(u32, u32)> {
    let (major, minor) = s.split_once('.')?;
    if !major
        .bytes()
        .chain(minor.bytes())
        .all(|c| c.is_ascii_digit())
    {
        return None;
    }
    Some((major.parse().ok()?, minor.parse().ok()?))
}

fn compute_capability(device: &GpuDeviceOption) -> Option<&str> {
    device
        .compute_capability
        .as_deref()
        .filter(|s| version(s).is_some())
}

fn driver_version(device: &GpuDeviceOption) -> Option<(u32, u32)> {
    device
        .driver
        .as_deref()
        .filter(|s| s.split_once('.').is_some_and(|(_, minor)| minor.len() == 2))
        .and_then(version)
}

impl DetectedGpu {
    fn new(device: &GpuDeviceOption, issue: Option<Denied>) -> Self {
        // Collect the other readings even when an earlier check failed.
        Self {
            local_device_id: device.local_device_id.clone(),
            name: device
                .name
                .strip_prefix("NVIDIA ")
                .filter(|name| {
                    !name.is_empty()
                        && name.len() <= 96
                        && name
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b" .()_-+".contains(&c))
                })
                .map(|name| name.trim_start_matches("GeForce ").to_owned()),
            // Two decimal u32 fields plus the dot. Bound leading zeroes too.
            compute_capability: compute_capability(device)
                .filter(|s| device.vendor == "NVIDIA" && s.len() <= 21)
                .map(str::to_owned),
            driver: driver_version(device).map(|(major, minor)| format!("{major}.{minor:02}")),
            vram_mib: device.total_memory_mb.filter(|&mib| mib > 0),
            reason: issue.map(|e| e.code),
        }
    }
}

fn ordinal(
    device: &GpuDeviceOption,
    devices: &[GpuDeviceOption],
    allowed: &[&str],
) -> Result<u32, Denied> {
    if device.vendor != "NVIDIA" {
        return Err(unsupported("COMPONENT_NVIDIA_REQUIRED"));
    }
    let capability =
        compute_capability(device).ok_or_else(|| unknown("COMPONENT_COMPUTE_UNKNOWN"))?;
    if !allowed.contains(&capability) {
        return Err(unsupported("COMPONENT_COMPUTE_UNSUPPORTED"));
    }
    let driver = driver_version(device).ok_or_else(|| unknown("COMPONENT_DRIVER_UNKNOWN"))?;
    if driver < VALIDATED_DRIVER {
        return Err(unsupported("COMPONENT_DRIVER_UNVALIDATED"));
    }
    match device.total_memory_mb {
        None | Some(0) => return Err(unknown("COMPONENT_VRAM_UNKNOWN")),
        Some(mib) if mib < VALIDATED_VRAM_MIB => {
            return Err(unsupported("COMPONENT_VRAM_UNVALIDATED"));
        }
        Some(_) => {}
    }

    // On Windows this is the CUDA driver ordinal joined to a physical board
    // via PCI/UUID by gpu_selection::native. The Brush index, management row,
    // model name, and COLMAP acceleration eligibility are not CUDA bindings.
    let index = device
        .colmap_gpu_index
        .ok_or_else(|| unknown("COMPONENT_CUDA_BINDING_UNKNOWN"))?;
    if !device.physical.as_ref().is_some_and(|p| {
        p.vendor_id == 0x10de
            && ooo_splat_inference::native_adapter::pci_address(&p.pci_bus_id).is_some()
    }) || device.local_device_id.is_empty()
        || devices
            .iter()
            .filter(|d| {
                d.local_device_id == device.local_device_id || d.colmap_gpu_index == Some(index)
            })
            .count()
            != 1
    {
        return Err(unknown("COMPONENT_CUDA_BINDING_UNKNOWN"));
    }
    Ok(index)
}

impl Snapshot {
    pub(in crate::components) fn turing(&self, ordinal: u32) -> bool {
        self.inventory
            .iter()
            .flat_map(|inventory| &inventory.devices)
            .any(|device| {
                device.colmap_gpu_index == Some(ordinal)
                    && compute_capability(device) == Some("7.5")
            })
    }

    pub(in crate::components) fn cuda(
        &self,
        gpu: Option<&str>,
        id: &str,
        original: bool,
    ) -> Compatibility {
        let require_colmap = id == "vggt-mu";
        let capabilities = architectures(id, original);
        let (major, minor) = VALIDATED_DRIVER;
        let mut report = self.report(json!({
            "platforms": [WINDOWS], "cpuSupported": false, "vendor": "NVIDIA",
            "computeCapabilities": capabilities,
            "cudaArchitectures": capabilities.iter().map(|c| format!("sm_{}", c.replace('.', ""))).collect::<Vec<_>>(),
            "requiresColmapGpu":require_colmap,
            "validatedProfile": {
                "driver": format!("{major}.{minor:02}"), "vramMiB": VALIDATED_VRAM_MIB,
            },
            "driverPolicy": "atLeastValidated", "vramPolicy": "atLeastValidated",
            "minimumDriver": null, "minimumVramMiB": null, "minimumRamBytes": null,
        }));
        if self.platform != WINDOWS {
            return report.deny(unsupported("COMPONENT_UNSUPPORTED_PLATFORM"));
        }
        if matches!(self.ram_bytes, None | Some(0)) {
            return report.deny(unknown("COMPONENT_RAM_UNKNOWN"));
        }
        let Some(inventory) = &self.inventory else {
            return report.deny(unknown("COMPONENT_GPU_UNKNOWN"));
        };

        let target = gpu.and_then(|id| canonical_id(inventory, id));
        let mut selected = None;
        let mut failure = unsupported("COMPONENT_NVIDIA_REQUIRED");
        for d in &inventory.devices {
            let result = ordinal(d, &inventory.devices, capabilities).and_then(|index| {
                if require_colmap && !d.colmap_compatible {
                    Err(unsupported("COMPONENT_COLMAP_GPU_REQUIRED"))
                } else {
                    Ok(index)
                }
            });
            report.detected_gpus.push(DetectedGpu::new(d, result.err()));
            match result {
                Ok(_) => report.compatible_gpus.push(d.local_device_id.clone()),
                // A missing measurement on any NVIDIA card can change an
                // aggregate negative answer. A selected card stands alone.
                Err(e) if d.vendor == "NVIDIA" && failure.state != "unknown" => failure = e,
                Err(_) => {}
            }
            if target == Some(d.local_device_id.as_str())
                || (gpu.is_none() && inventory.devices.len() == 1)
            {
                selected = Some(result);
            }
        }
        // A mixed inventory can allow installation while the selected card
        // is blocked. Only omit the details if every card passed.
        if report.compatible_gpus.len() == inventory.devices.len() {
            report.detected_gpus.clear();
        }
        match selected {
            Some(Ok(index)) => report.cuda_ordinal = Some(index),
            Some(Err(issue)) => return report.deny(issue),
            None if gpu.is_some() => return report.deny(unsupported("GPU_SELECTION_UNAVAILABLE")),
            None if report.compatible_gpus.is_empty() => return report.deny(failure),
            None => {}
        }
        report
    }
}
