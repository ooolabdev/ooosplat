//! Borrow a qualified inference route or the single-board direct probe.
//! Masking never searches Dawn slots or starts geometry preflight.
use crate::{
    engines::{
        gpu_selection::{
            self, GpuDeviceOption, NativePlatform, ResolvedHardwarePlan, SelectionConfidence,
        },
        EnginePaths,
    },
    pipeline::geometry_supervision as supervision,
};
use ooo_splat_inference::{native_adapter::pci_address, Device, WebGpuBinding};
use std::path::Path;

#[derive(Clone)]
pub(crate) struct Target {
    pub(crate) device: Device,
    pub(crate) expected_adapter: String,
    pub(crate) binding: WebGpuBinding,
    // Host-only identity for reuse within this process. The worker binding
    // deliberately omits the session LUID, local device ID and driver.
    pub(super) local_device_id: String,
    pub(super) luid: u64,
    pub(super) driver: Option<String>,
}

pub(crate) async fn target(
    engines: &EnginePaths,
    plan: Option<ResolvedHardwarePlan>,
) -> Option<Target> {
    let plan = plan?;
    let selected = gpu_selection::selected_device(engines, &plan).await?;
    if plan.selection.local_device_id.is_empty()
        || selected.vendor != plan.device_vendor
        || selected.selection_confidence != plan.selection_confidence
        || selected.selection_confidence == SelectionConfidence::Ordered
        || selected.name.trim().is_empty()
        || selected.name.len() > 160
        || selected.name.chars().any(char::is_control)
        || !supervision::bundled_resources(&engines.brush)
    {
        return None;
    }
    let single = if cfg!(windows) {
        let inventory = gpu_selection::inventory(engines, false).await.ok()?;
        if inventory.find(&plan.selection)? != &selected {
            return None;
        }
        inventory.single_physical(&selected)
    } else {
        false
    };
    let manifest = supervision::local_manifest(&engines.brush)?;
    crate::presets::spawn_pipeline_blocking(move || qualified(&manifest, &selected, single))
        .await
        .ok()?
}

fn qualified(manifest: &Path, selected: &GpuDeviceOption, single: bool) -> Option<Target> {
    let resources = supervision::read_resource_manifest(manifest).ok()?;
    let sha = ooo_splat_inference::sha256(manifest).ok()?;
    let locked = supervision::native_gpu_locked(manifest, &resources, &sha);
    if !resources.bundled || !locked {
        return None;
    }
    // The direct slot is only a hint. Even on a cache hit the worker must
    // observe MatMul on this board before it opens the first mask graph.
    let index = supervision::capability::qualified_index(selected, &sha)
        .or_else(|| supervision::capability::direct_index(single, locked, &resources, selected))?;
    if index >= supervision::PROBE_ADAPTER_LIMIT {
        return None;
    }
    let physical = if cfg!(windows) {
        let provider = resources.webgpu.as_ref()?;
        let gpu = selected.physical.as_ref()?;
        if !provider.auto_bind
            || !provider.adapters.is_empty()
            || provider.dawn_backend.as_deref() != Some("D3D12")
            || selected.selection_confidence != SelectionConfidence::PciIdentity
            || gpu.luid == 0
            || gpu.vendor_id == 0
            || gpu.device_id == 0
            || gpu.registry_id.is_some()
            || pci_address(&gpu.pci_bus_id).is_none()
            || !gpu_selection::same_model(&selected.name, &gpu.name)
        {
            return None;
        }
        gpu
    } else {
        let platform = NativePlatform::current()?;
        if !supervision::native_provider(platform, &resources) {
            return None;
        }
        platform.target(selected)?.0
    };
    Some(Target {
        device: Device::WebGpu { index },
        expected_adapter: selected.name.clone(),
        binding: physical.binding(index),
        local_device_id: selected.local_device_id.clone(),
        luid: physical.luid,
        driver: selected.driver.clone(),
    })
}
