//! A renderer may only borrow the physical device admitted by the host.
//! Vendor/model/ordinal alone are never sufficient, even on a single-GPU PC.
use crate::{geometry_job::AdapterBinding, native_adapter::pci_address, PhysicalAdapter};
use wgpu as w;

fn consistent(binding: &AdapterBinding, gpu: &PhysicalAdapter) -> bool {
    if binding.name.is_empty()
        || binding.name != gpu.name
        || (binding.vendor_id, binding.device_id, binding.registry_id)
            != (gpu.vendor_id, gpu.device_id, gpu.registry_id)
    {
        return false;
    }
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        return binding.backend == "Metal"
            && binding.kind == "IntegratedGpu"
            && binding.pci_bus_id.is_none()
            && gpu.pci_bus_id.is_empty()
            && gpu.registry_id.is_some_and(|id| id != 0);
    }
    let Some(pci) = pci_address(&gpu.pci_bus_id) else {
        return false;
    };
    gpu.registry_id.is_none()
        && gpu.vendor_id != 0
        && gpu.device_id != 0
        && (binding.backend == "Vulkan" || (cfg!(windows) && binding.backend == "Dx12"))
        && (!cfg!(windows) || gpu.luid != 0)
        && match binding.pci_bus_id.as_deref() {
            Some(bus) => pci_address(bus) == Some(pci),
            None => cfg!(windows),
        }
}

#[cfg(windows)]
fn native_luid(adapter: &w::Adapter, backend: w::Backend) -> Option<u64> {
    // SAFETY: the adapter guard keeps the DXGI/Vulkan handles alive. Only
    // read immutable properties of that same physical device. Do not open
    // a second device or use a separately enumerated adapter by ordinal.
    unsafe {
        match backend {
            w::Backend::Dx12 => {
                let hal = adapter.as_hal::<w::hal::api::Dx12>()?;
                let id = hal.raw_adapter().GetDesc1().ok()?.AdapterLuid;
                Some((id.HighPart as u64) << 32 | u64::from(id.LowPart))
            }
            w::Backend::Vulkan => {
                use ash::vk;
                let hal = adapter.as_hal::<w::hal::api::Vulkan>()?;
                let instance = hal.shared_instance();
                if instance.instance_api_version() < vk::API_VERSION_1_1 {
                    return None;
                }
                let mut id = vk::PhysicalDeviceIDProperties::default();
                let mut props = vk::PhysicalDeviceProperties2::default().push_next(&mut id);
                instance
                    .raw_instance()
                    .get_physical_device_properties2(hal.raw_physical_device(), &mut props);
                (id.device_luid_valid != 0).then(|| u64::from_le_bytes(id.device_luid))
            }
            _ => None,
        }
    }
}

#[cfg(windows)]
fn windows_match(
    gpu: &PhysicalAdapter,
    inventory: &[PhysicalAdapter],
    info: &w::AdapterInfo,
    luid: Option<u64>,
) -> bool {
    let Some(bus) = pci_address(&gpu.pci_bus_id) else {
        return false;
    };
    let mut candidates = inventory
        .iter()
        .filter(|g| g.luid == gpu.luid || pci_address(&g.pci_bus_id).as_ref() == Some(&bus));
    let Some(live) = candidates.next() else {
        return false;
    };
    if candidates.next().is_some()
        || gpu.luid == 0
        || live.luid != gpu.luid
        || live.pci_bus_id != bus
        || (live.vendor_id, live.device_id, &live.name) != (gpu.vendor_id, gpu.device_id, &gpu.name)
        || luid.is_some_and(|id| id != gpu.luid)
        || (!info.device_pci_bus_id.is_empty() && pci_address(&info.device_pci_bus_id) != Some(bus))
    {
        return false;
    }
    // DX12's PCI string can be a model lookup. Require its actual DXGI LUID.
    luid.is_some() || (info.backend == w::Backend::Vulkan && !info.device_pci_bus_id.is_empty())
}

/// Return the actual enumerated handle, with all checks done before request_device.
pub fn for_stitch(binding: &AdapterBinding, gpu: &PhysicalAdapter) -> Option<w::Adapter> {
    if !consistent(binding, gpu) {
        return None;
    }
    let adapter = super::matched(binding).ok()?;
    let info = adapter.get_info();
    if !crate::native_gpu::hardware(&info) {
        return None;
    }
    #[cfg(windows)]
    if !windows_match(
        gpu,
        &crate::windows_adapter::enumerate()?,
        &info,
        native_luid(&adapter, info.backend),
    ) {
        return None;
    }
    Some(adapter)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn physical_proof_rejects_aliases_missing_or_conflicting_addresses() {
        let gpu = PhysicalAdapter {
            name: "GPU".into(),
            vendor_id: 4318,
            device_id: 123,
            luid: 41,
            pci_bus_id: "0000:01:00.0".into(),
            ..Default::default()
        };
        let mut info = w::AdapterInfo::new(w::DeviceType::DiscreteGpu, w::Backend::Vulkan);
        let live = std::slice::from_ref(&gpu);
        assert!(!windows_match(&gpu, live, &info, None));
        assert!(windows_match(&gpu, live, &info, Some(41)));
        info.device_pci_bus_id.clone_from(&gpu.pci_bus_id);
        assert!(windows_match(&gpu, live, &info, None));
        assert!(!windows_match(&gpu, live, &info, Some(42)));
        let mut other = gpu.clone();
        other.luid = 42;
        assert!(!windows_match(
            &gpu,
            &[other.clone(), gpu.clone()],
            &info,
            Some(41)
        ));
        other.pci_bus_id = "0000:02:00.0".into();
        assert!(windows_match(
            &gpu,
            &[other.clone(), gpu.clone()],
            &info,
            Some(41)
        ));
        other.luid = gpu.luid;
        assert!(!windows_match(&gpu, &[other, gpu.clone()], &info, Some(41)));
        info.backend = w::Backend::Dx12;
        assert!(!windows_match(&gpu, live, &info, None));
        info.device_pci_bus_id = "0000:02:00.0".into();
        assert!(!windows_match(&gpu, live, &info, Some(41)));
    }
}
