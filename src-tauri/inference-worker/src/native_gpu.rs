//! Join wgpu's actual adapter to an independent OS inventory. No API's
//! ordinal identifies a device in another API.
#[cfg(any(
    test,
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
use crate::PhysicalAdapter;
use wgpu as w;

pub(crate) fn hardware(info: &w::AdapterInfo) -> bool {
    matches!(
        info.device_type,
        w::DeviceType::DiscreteGpu | w::DeviceType::IntegratedGpu
    ) && crate::valid_adapter_name(&info.name)
        && info.name != "?"
        && [&info.name, &info.driver, &info.driver_info]
            .iter()
            .all(|text| {
                let text = text.to_ascii_lowercase();
                ![
                    "software",
                    "llvmpipe",
                    "lavapipe",
                    "swiftshader",
                    "virtual",
                    "virgl",
                    "vmware",
                    "parallels",
                ]
                .iter()
                .any(|bad| text.contains(bad))
            })
}

#[cfg(any(test, all(target_os = "linux", target_arch = "x86_64")))]
pub(crate) fn vulkan(
    info: &w::AdapterInfo,
    inventory: &[PhysicalAdapter],
) -> Option<PhysicalAdapter> {
    if info.backend != w::Backend::Vulkan || !hardware(info) {
        return None;
    }
    let address = crate::native_adapter::pci_address(&info.device_pci_bus_id)?;
    let mut matches = inventory.iter().filter(|g| g.pci_bus_id == address);
    let gpu = matches.next()?;
    if matches.next().is_some()
        || gpu.registry_id.is_some()
        || info.vendor == 0
        || info.device == 0
        || (info.vendor, info.device) != (gpu.vendor_id, gpu.device_id)
    {
        return None;
    }
    // This is the Vulkan device name, even when sysfs has no product_name.
    Some(PhysicalAdapter {
        name: info.name.clone(),
        ..gpu.clone()
    })
}

#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
pub(crate) fn metal(info: &w::AdapterInfo, registry: u64, inventory: &[PhysicalAdapter]) -> bool {
    let [gpu] = inventory else { return false };
    info.backend == w::Backend::Metal
        && hardware(info)
        && info.device_type == w::DeviceType::IntegratedGpu
        && info.device_pci_bus_id.is_empty()
        && gpu.pci_bus_id.is_empty()
        && registry != 0
        && gpu.registry_id == Some(registry)
        && gpu.name == info.name
        && (gpu.vendor_id, gpu.device_id) == (info.vendor, info.device)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vulkan_matches_bdf_and_both_ids_without_a_sysfs_product_name() {
        let gpu = PhysicalAdapter {
            pci_bus_id: "0001:0a:00.1".into(),
            vendor_id: 0x10de,
            device_id: 123,
            ..Default::default()
        };
        let mut info = w::AdapterInfo::new(w::DeviceType::DiscreteGpu, w::Backend::Vulkan);
        info.name = "NVIDIA test GPU".into();
        info.vendor = gpu.vendor_id;
        info.device = gpu.device_id;
        info.device_pci_bus_id = "00000001:0A:00.1".into();
        let matched = |a: &w::AdapterInfo| vulkan(a, std::slice::from_ref(&gpu));
        assert_eq!(matched(&info).unwrap().name, info.name);
        assert!(vulkan(&info, &[gpu.clone(), gpu.clone()]).is_none());
        for bad in ["0000:0a:00.1", "0001:0a:00.0", ""] {
            info.device_pci_bus_id = bad.into();
            assert!(matched(&info).is_none());
        }
        info.device_pci_bus_id.clone_from(&gpu.pci_bus_id);
        info.device += 1;
        assert!(matched(&info).is_none());
        info.device = gpu.device_id;
        info.vendor += 1;
        assert!(matched(&info).is_none());
        info.vendor = gpu.vendor_id;
        info.driver = "llvmpipe".into();
        assert!(matched(&info).is_none());
        info.driver.clear();
        info.device_type = w::DeviceType::Cpu;
        assert!(matched(&info).is_none());
    }

    #[test]
    fn metal_requires_the_actual_single_integrated_registry_id_even_with_zero_ids() {
        let gpu = PhysicalAdapter {
            name: "Apple M3".into(),
            registry_id: Some(17),
            ..Default::default()
        };
        let mut info = w::AdapterInfo::new(w::DeviceType::IntegratedGpu, w::Backend::Metal);
        info.name.clone_from(&gpu.name);
        let one = std::slice::from_ref(&gpu);
        assert!(metal(&info, 17, one));
        assert!(!metal(&info, 18, one));
        assert!(!metal(&info, 17, &[gpu.clone(), gpu.clone()]));
        info.device_pci_bus_id = "0000:00:02.0".into();
        assert!(!metal(&info, 17, one));
        info.device_pci_bus_id.clear();
        info.device_type = w::DeviceType::VirtualGpu;
        assert!(!metal(&info, 17, one));
    }
}
