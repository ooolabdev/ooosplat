//! Bind native auxiliary work to the actual Brush adapter without changing
//! the selection ID, CUDA ordinal or memory policy of a training recipe.
use super::*;
use ooo_splat_inference::{
    geometry_job::AdapterBinding, native_adapter::pci_address, PhysicalAdapter,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NativePlatform {
    Linux,
    Apple,
}

impl GpuDeviceOption {
    pub(crate) fn matches_metal_plan(&self, plan: &ResolvedHardwarePlan) -> bool {
        !plan.selection.local_device_id.is_empty()
            && self.selection() == plan.selection
            && self.name == plan.device_name
            && self.vendor == plan.device_vendor
            && self.cubecl_device() == plan.brush_device
            && self.selection_confidence == plan.selection_confidence
    }
}

impl NativePlatform {
    pub(crate) const fn current() -> Option<Self> {
        if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            Some(Self::Linux)
        } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            Some(Self::Apple)
        } else {
            None
        }
    }

    pub(crate) fn backend(self) -> &'static str {
        match self {
            Self::Linux => "Vulkan",
            Self::Apple => "Metal",
        }
    }

    pub(crate) fn bundle_target(self) -> &'static str {
        match self {
            Self::Linux => "linux-x86_64",
            Self::Apple => "macos-aarch64",
        }
    }

    pub(crate) fn matches_physical(self, gpu: &PhysicalAdapter) -> bool {
        match self {
            Self::Linux => {
                gpu.registry_id.is_none()
                    && gpu.vendor_id != 0
                    && gpu.device_id != 0
                    && pci_address(&gpu.pci_bus_id).as_ref() == Some(&gpu.pci_bus_id)
            }
            Self::Apple => {
                gpu.registry_id.is_some_and(|id| id != 0)
                    && gpu.pci_bus_id.is_empty()
                    && gpu.vendor_id == 0
                    && gpu.device_id == 0
            }
        }
    }

    pub(crate) fn target(
        self,
        selected: &GpuDeviceOption,
    ) -> Option<(&PhysicalAdapter, &AdapterBinding)> {
        let gpu = selected.physical.as_ref()?;
        let adapter = selected.geometry_adapter.as_ref()?;
        (self.matches_physical(gpu)
            && !selected.name.trim().is_empty()
            && selected.name == gpu.name
            && selected.name == adapter.name
            && adapter.kind == format!("{:?}", selected.device_kind)
            && adapter.backend == self.backend()
            && adapter.vendor_id == gpu.vendor_id
            && adapter.device_id == gpu.device_id
            && adapter.registry_id == gpu.registry_id
            && match self {
                Self::Linux => adapter.pci_bus_id.as_ref() == Some(&gpu.pci_bus_id),
                Self::Apple => {
                    adapter.pci_bus_id.is_none()
                        && selected.device_kind == BrushDeviceKind::IntegratedGpu
                        && !selected.duplicate_model
                }
            })
        .then_some((gpu, adapter))
    }

    // Only a unique, unchanged Brush Metal record with a missing native
    // observation can lose auxiliary qualification without losing Brush.
    pub(crate) fn missing_registry(self, selected: &GpuDeviceOption) -> bool {
        self == Self::Apple
            && selected.physical.is_none()
            && !selected.duplicate_model
            && selected.device_kind == BrushDeviceKind::IntegratedGpu
            && !selected.name.trim().is_empty()
            && selected.geometry_adapter.as_ref().is_some_and(|a| {
                a.backend == self.backend()
                    && a.name == selected.name
                    && a.kind == "IntegratedGpu"
                    && a.registry_id.is_none()
                    && a.pci_bus_id.is_none()
                    && a.vendor_id == 0
                    && a.device_id == 0
            })
    }

    pub(super) fn bind_inventory(self, inventory: &mut GpuInventory, devices: &[PhysicalAdapter]) {
        let mut claims = HashMap::<String, usize>::new();
        for gpu in &inventory.devices {
            if let Some(bus) = gpu
                .geometry_adapter
                .as_ref()
                .and_then(|a| a.pci_bus_id.as_deref())
                .and_then(pci_address)
            {
                *claims.entry(bus).or_default() += 1;
            }
        }
        let single = inventory.devices.len() == 1;
        for selected in &mut inventory.devices {
            selected.physical = None;
            let Some(adapter) = &mut selected.geometry_adapter else {
                continue;
            };
            let mut gpu = match self {
                Self::Linux => {
                    let Some(bus) = adapter.pci_bus_id.as_deref().and_then(pci_address) else {
                        continue;
                    };
                    let mut same_bus = devices.iter().filter(|d| d.pci_bus_id == bus);
                    let Some(gpu) = same_bus.next() else { continue };
                    if claims.get(&bus) != Some(&1) || same_bus.next().is_some() {
                        continue;
                    }
                    // sysfs product_name can be missing or contain a board
                    // label. Vulkan's independently reported name is required.
                    adapter.pci_bus_id = Some(bus);
                    PhysicalAdapter {
                        name: selected.name.clone(),
                        ..gpu.clone()
                    }
                }
                Self::Apple => {
                    if !single || devices.len() > 1 {
                        selected.geometry_adapter = None;
                        continue;
                    }
                    let [gpu] = devices else { continue };
                    adapter.registry_id = gpu.registry_id;
                    gpu.clone()
                }
            };
            // Neither a sorted PCI inventory nor a CubeCL ordinal is a Dawn hint.
            gpu.preferred_index = 0;
            selected.physical = Some(gpu);
            if self.target(selected).is_none() {
                selected.physical = None;
                selected.geometry_adapter = None;
            }
        }
    }
}
