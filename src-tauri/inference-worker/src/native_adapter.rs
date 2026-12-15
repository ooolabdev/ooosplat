//! Session-local OS identities. The host can enumerate these with geometry-core
//! alone, without loading wgpu, the inference runtime or a compute driver.
use crate::PhysicalAdapter;

/// Linux sysfs and Vulkan use dddd:bb:dd.f. Accept an 8-digit domain from
/// management tools only if it denotes the same 16-bit domain.
pub fn pci_address(value: &str) -> Option<String> {
    let value = value.trim();
    let value = if value.len() == 16 {
        value.strip_prefix("0000")?
    } else {
        value
    };
    let (domain, rest) = value.split_once(':')?;
    let (bus, rest) = rest.split_once(':')?;
    let (slot, function) = rest.split_once('.')?;
    if [domain.len(), bus.len(), slot.len(), function.len()] != [4, 2, 2, 1]
        || ![domain, bus, slot, function]
            .iter()
            .all(|s| s.bytes().all(|c| c.is_ascii_hexdigit()))
        || u8::from_str_radix(slot, 16).ok()? > 31
        || function.parse::<u8>().ok()? > 7
        || value == "0000:00:00.0"
    {
        return None;
    }
    Some(value.to_ascii_lowercase())
}

#[cfg(any(test, all(target_os = "linux", target_arch = "x86_64")))]
pub(crate) fn graphics_driver(vendor: u32, device: u32, driver: &str) -> bool {
    (1..0xffff).contains(&device)
        && matches!(
            (vendor, driver),
            (0x1002, "amdgpu" | "radeon")
                | (0x8086, "xe" | "i915")
                | (0x10de, "nvidia" | "nouveau")
        )
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub fn inventory() -> Option<Vec<PhysicalAdapter>> {
    use std::fs;
    use std::path::Path;
    fn hex(path: &Path, field: &str) -> Option<u32> {
        let value = fs::read_to_string(path.join(field)).ok()?;
        u32::from_str_radix(value.trim().strip_prefix("0x")?, 16).ok()
    }
    // Count PCI functions, not the many card and render nodes a driver
    // can expose for one device. Include NVIDIA without a DRM render node.
    let mut devices = Vec::new();
    for entry in fs::read_dir("/sys/bus/pci/devices").ok()? {
        let entry = entry.ok()?;
        let path = entry.path();
        if hex(&path, "class")? >> 16 != 0x03 || !path.join("driver").try_exists().ok()? {
            continue;
        }
        let pci_bus_id = pci_address(entry.file_name().to_str()?)?;
        let vendor_id = hex(&path, "vendor")?;
        let device_id = hex(&path, "device")?;
        let driver = fs::read_link(path.join("driver")).ok()?;
        if !graphics_driver(vendor_id, device_id, driver.file_name()?.to_str()?)
            || path.join("physfn").try_exists().ok()?
        {
            continue;
        }
        // Product strings are optional and can be board marketing names.
        // Only PCI address + numeric IDs join this row to a Vulkan adapter.
        let name = fs::read_to_string(path.join("product_name"))
            .ok()
            .or_else(|| {
                let info = fs::read_to_string(format!(
                    "/proc/driver/nvidia/gpus/{pci_bus_id}/information"
                ))
                .ok()?;
                info.lines()
                    .find_map(|s| s.strip_prefix("Model:").map(str::to_owned))
            })
            .unwrap_or_default();
        devices.push(PhysicalAdapter {
            pci_bus_id,
            vendor_id,
            device_id,
            name: name.trim().to_owned(),
            ..Default::default()
        });
    }
    devices.sort_by(|a, b| a.pci_bus_id.cmp(&b.pci_bus_id));
    Some(devices)
}

#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
fn apple_gpu(name: String, id: u64, unified: bool, removable: bool) -> Option<PhysicalAdapter> {
    // Exclude paravirtual and external devices. This path is only for the
    // integrated Apple Silicon GPU, which has no PCI vendor/device pair.
    let chip = name.strip_prefix("Apple ")?.strip_prefix(['M', 'A'])?;
    if id == 0
        || !unified
        || removable
        || !chip.starts_with(|c: char| c.is_ascii_digit())
        || !crate::valid_adapter_name(&name)
        || name.to_ascii_lowercase().contains("virtual")
    {
        return None;
    }
    Some(PhysicalAdapter {
        name,
        registry_id: Some(id),
        ..Default::default()
    })
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(crate) fn metal_snapshot() -> Option<(PhysicalAdapter, u64)> {
    use objc2::{
        msg_send,
        rc::{autoreleasepool, Retained},
        runtime::AnyObject,
    };
    use objc2_foundation::{NSArray, NSString};
    #[link(name = "Metal", kind = "framework")]
    extern "C" {
        fn MTLCopyAllDevices() -> *mut NSArray<AnyObject>;
    }
    // SAFETY: the Copy function returns an owned array of MTLDevice objects.
    // Read documented, non-mutating properties while holding a strong reference.
    autoreleasepool(|_| unsafe {
        let devices = Retained::from_raw(MTLCopyAllDevices())?;
        if devices.count() != 1 {
            return None;
        }
        let device = devices.objectAtIndex(0);
        let name: Retained<NSString> = msg_send![&*device, name];
        let id: u64 = msg_send![&*device, registryID];
        let unified: bool = msg_send![&*device, hasUnifiedMemory];
        let removable: bool = msg_send![&*device, isRemovable];
        let usage: usize = msg_send![&*device, currentAllocatedSize];
        Some((
            apple_gpu(name.to_string(), id, unified, removable)?,
            usage as u64,
        ))
    })
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub fn inventory() -> Option<Vec<PhysicalAdapter>> {
    Some(vec![metal_snapshot()?.0])
}

#[cfg(not(any(
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
)))]
pub fn inventory() -> Option<Vec<PhysicalAdapter>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pci_addresses_cannot_alias_other_domains_or_invalid_functions() {
        assert_eq!(
            pci_address("00000001:AB:1F.7").as_deref(),
            Some("0001:ab:1f.7")
        );
        assert_ne!(pci_address("0001:ab:1f.7"), pci_address("0000:ab:1f.7"));
        for bad in [
            "",
            "0000:00:00.0",
            "01:00.0",
            "0000:00:20.0",
            "0000:00:02.8",
            "0000:xx:02.0",
            "00010000:01:00.0",
        ] {
            assert_eq!(pci_address(bad), None);
        }
        assert!(graphics_driver(0x8086, 1, "xe"));
        assert!(graphics_driver(0x10de, 1, "nvidia"));
        assert!(!graphics_driver(0x1002, 1, "virtio_gpu"));
        assert!(!graphics_driver(0x10de, 0, "nvidia"));
    }

    #[test]
    fn apple_silicon_uses_only_a_real_registry_id() {
        let native = |id| apple_gpu("Apple M4 Max".into(), id, true, false);
        let gpu = native(9).unwrap();
        assert_eq!(gpu.registry_id, Some(9));
        assert_eq!((gpu.vendor_id, gpu.device_id), (0, 0));
        assert!(gpu.pci_bus_id.is_empty());
        assert!(native(0).is_none());
        assert!(apple_gpu("Apple Paravirtual device".into(), 2, true, false).is_none());
        assert!(apple_gpu("Apple M3 Virtual GPU".into(), 2, true, false).is_none());
        assert!(apple_gpu("Apple M3".into(), 3, false, false).is_none());
        assert!(apple_gpu("Apple M3".into(), 3, true, true).is_none());
    }
}
