use super::{invalid, Scenario};
use crate::{
    engines::gpu_selection::{BrushDeviceKind, GpuDeviceOption, SelectionConfidence},
    error::Result,
};
use ooo_splat_inference::{geometry_job::AdapterBinding, PhysicalAdapter};
use serde::Deserialize;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Adapter {
    id: String,
    pub(super) name: String,
    pub(super) vendor_id: u32,
    pub(super) device_id: u32,
    pub(super) pci_bus_id: Option<String>,
    luid: Option<u64>,
    kind: Option<BrushDeviceKind>,
    brush_index: Option<usize>,
    pub(super) cuda_index: Option<u32>,
    driver: Option<String>,
    compute_capability: Option<String>,
    pub(super) dawn_index: Option<u32>,
    // The worker can observe a different PCI identity than the host inventory.
    dawn_pci_bus_id: Option<String>,
    preferred_dawn_index: Option<u32>,
    pub(super) probe_failure: Option<String>,
    #[serde(default)]
    recommended: bool,
}

impl Adapter {
    pub(super) fn dawn_pci_bus_id(&self) -> Option<&str> {
        self.dawn_pci_bus_id
            .as_deref()
            .or(self.pci_bus_id.as_deref())
    }

    pub(super) fn device_kind(&self) -> &'static str {
        match self.kind {
            Some(BrushDeviceKind::DiscreteGpu) => "DiscreteGpu",
            Some(BrushDeviceKind::IntegratedGpu) => "IntegratedGpu",
            None => "Other",
        }
    }

    pub(super) fn cubecl_device(&self) -> Option<String> {
        Some(self.kind?.cubecl_name(self.brush_index?))
    }

    pub(super) fn geometry_binding(&self) -> AdapterBinding {
        AdapterBinding {
            name: self.name.clone(),
            vendor_id: self.vendor_id,
            device_id: self.device_id,
            kind: self.device_kind().into(),
            backend: "Vulkan".into(),
            pci_bus_id: self.pci_bus_id.clone(),
            registry_id: None,
        }
    }

    pub(super) fn inventory_device(&self, scenario: &Scenario) -> Option<GpuDeviceOption> {
        let kind = self.kind?;
        let index = self.brush_index?;
        let explicit = scenario.gpu_adapters.is_some();
        let physical = self.pci_bus_id.as_ref().map(|pci| PhysicalAdapter {
            pci_bus_id: pci.clone(),
            luid: self.luid.unwrap_or_default(),
            vendor_id: self.vendor_id,
            device_id: self.device_id,
            preferred_index: self.preferred_dawn_index.unwrap_or(0),
            name: self.name.clone(),
            ..Default::default()
        });
        let vendor = match self.vendor_id {
            0x10de => "NVIDIA",
            0x8086 => "Intel",
            0x1002 => "AMD",
            _ => "Other",
        };
        Some(GpuDeviceOption {
            local_device_id: self.id.clone(),
            name: self.name.clone(),
            vendor: vendor.into(),
            device_kind: kind,
            adapter_index: index,
            total_memory_mb: scenario
                .gpu_memory_mib
                .as_ref()
                .and_then(|memory| memory.get(index).copied())
                .unwrap_or(Some(8192)),
            driver: Some(self.driver.clone().unwrap_or_else(|| "600.00".into())),
            compute_capability: Some(
                self.compute_capability
                    .clone()
                    .unwrap_or_else(|| "8.6".into()),
            ),
            colmap_compatible: self.cuda_index.is_some(),
            colmap_gpu_index: self.cuda_index,
            recommended: self.recommended,
            selection_confidence: if explicit {
                SelectionConfidence::PciIdentity
            } else if scenario.geometry_webgpu
                || scenario.geometry_bundled
                || scenario.gpu_memory_mib.is_some()
            {
                SelectionConfidence::UniqueModel
            } else {
                SelectionConfidence::Ordered
            },
            duplicate_model: false,
            geometry_adapter: scenario.geometry_compute.then(|| self.geometry_binding()),
            physical,
            legacy_ids: vec![],
        })
    }
}

pub(super) fn adapters(scenario: &Scenario, resumed: bool) -> Result<Vec<Adapter>> {
    if let Some(selected) = scenario
        .gpu_adapters_after_restart
        .as_ref()
        .filter(|_| resumed)
        .or(scenario.gpu_adapters.as_ref())
    {
        let choices: Vec<_> = selected.iter().filter(|a| a.kind.is_some()).collect();
        let ids: BTreeSet<_> = selected.iter().map(|a| &a.id).collect();
        let physical: BTreeSet<_> = choices
            .iter()
            .filter_map(|a| a.pci_bus_id.as_ref())
            .collect();
        let brush: BTreeSet<_> = choices.iter().filter_map(|a| a.cubecl_device()).collect();
        let dawn: Vec<_> = selected.iter().filter_map(|a| a.dawn_index).collect();
        let dawn_set: BTreeSet<_> = dawn.iter().copied().collect();
        let luids: Vec<_> = selected.iter().filter_map(|a| a.luid).collect();
        let cuda: Vec<_> = choices.iter().filter_map(|a| a.cuda_index).collect();
        if choices.is_empty()
            || selected.len() > 8
            || ids.len() != selected.len()
            || physical.len() != choices.len()
            || brush.len() != choices.len()
            || choices.iter().filter(|a| a.recommended).count() != 1
            || dawn_set.len() != dawn.len()
            || !dawn_set.iter().copied().eq(0..dawn.len() as u32)
            || selected.iter().any(|a| {
                a.dawn_pci_bus_id
                    .as_deref()
                    .is_some_and(|pci| pci.is_empty() || a.dawn_index.is_none())
            })
            || luids.contains(&0)
            || luids.iter().collect::<BTreeSet<_>>().len() != luids.len()
            || cuda.iter().collect::<BTreeSet<_>>().len() != cuda.len()
        {
            return Err(invalid("inconsistent simulated GPU inventory"));
        }
        return Ok(selected.clone());
    }
    Ok((0..if scenario.multiple_gpus { 2 } else { 1 })
        .map(|index| Adapter {
            id: format!("e2e-gpu-{index}"),
            name: format!("E2E GPU {index}"),
            vendor_id: if scenario.cpu_colmap { 0x8086 } else { 0x10de },
            device_id: 1,
            pci_bus_id: Some(format!("0000:{:02x}:00.0", index + 1)),
            luid: None,
            kind: Some(BrushDeviceKind::DiscreteGpu),
            brush_index: Some(index),
            cuda_index: (!scenario.cpu_colmap).then_some(index as u32),
            driver: None,
            compute_capability: None,
            dawn_index: if scenario.geometry_bundled {
                Some(index as u32)
            } else if scenario.geometry_webgpu && index == 0 {
                Some(3)
            } else {
                None
            },
            dawn_pci_bus_id: None,
            preferred_dawn_index: Some(0),
            probe_failure: None,
            recommended: index == 0,
        })
        .collect())
}
