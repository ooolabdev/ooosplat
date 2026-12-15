//! Query this isolated process, not system-wide GPU activity. Refuse unknown
//! or ambiguous hardware rather than trusting another API's enumeration order.
pub(super) type Inventory = std::collections::BTreeMap<String, (String, u64)>;

pub(super) fn confirmed(before: &Inventory, after: &Inventory, expected: &str) -> bool {
    let same = |name: &str| name.trim().eq_ignore_ascii_case(expected.trim());
    if before.len() != after.len()
        || before.keys().ne(after.keys())
        || after.values().filter(|(name, _)| same(name)).count() != 1
    {
        return false;
    }
    let mut active = after
        .iter()
        .filter(|(key, (_, bytes))| before[*key].1 < *bytes);
    active.next().is_some_and(|(_, (name, _))| same(name)) && active.next().is_none()
}

pub(super) fn expected_active(before: &Inventory, after: &Inventory, expected: &str) -> bool {
    let same = |name: &str| name.trim().eq_ignore_ascii_case(expected.trim());
    if before.len() != after.len()
        || before.keys().ne(after.keys())
        || after.values().filter(|(name, _)| same(name)).count() != 1
    {
        return false;
    }
    after
        .iter()
        .any(|(key, (name, bytes))| same(name) && before[key].1 < *bytes)
}

#[cfg(windows)]
pub(super) fn inventory() -> Option<Inventory> {
    use windows::{core::Interface, Win32::Graphics::Dxgi::*};
    let mut result = Inventory::new();
    // DXGI CurrentUsage is for the calling process. LUIDs never leave it.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        for index in 0..64 {
            let adapter = match factory.EnumAdapters1(index) {
                Ok(adapter) => adapter,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => return Some(result),
                Err(_) => return None,
            };
            let desc = adapter.GetDesc1().ok()?;
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            let a: IDXGIAdapter3 = adapter.cast().ok()?;
            let mut usage = 0u64;
            for segment in [
                DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
                DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL,
            ] {
                let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                a.QueryVideoMemoryInfo(0, segment, &mut info).ok()?;
                usage = usage.checked_add(info.CurrentUsage)?;
            }
            let name = String::from_utf16(
                &desc.Description[..desc.Description.iter().position(|c| *c == 0)?],
            )
            .ok()?;
            let key = physical_key(desc.AdapterLuid).unwrap_or_else(|| {
                format!(
                    "luid:{}:{}",
                    desc.AdapterLuid.HighPart, desc.AdapterLuid.LowPart
                )
            });
            let record = result.entry(key).or_insert((name.clone(), 0));
            if record.0 != name {
                return None;
            }
            record.1 = record.1.max(usage);
        }
    }
    None
}

#[cfg(windows)]
fn physical_key(luid: windows::Win32::Foundation::LUID) -> Option<String> {
    use windows::{core::PWSTR, Wdk::Graphics::Direct3D::*};
    unsafe {
        let mut a = D3DKMT_OPENADAPTERFROMLUID {
            AdapterLuid: luid,
            ..Default::default()
        };
        D3DKMTOpenAdapterFromLuid(&mut a).ok().ok()?;
        let mut data = [0u16; 1024];
        let mut len = data.len() as u32;
        let mut p = D3DKMT_QUERY_PHYSICAL_ADAPTER_PNP_KEY {
            PhysicalAdapterIndex: 0,
            PnPKeyType: D3DKMT_PNP_KEY_HARDWARE,
            pDest: PWSTR(data.as_mut_ptr()),
            pCchDest: &mut len,
        };
        let mut req = D3DKMT_QUERYADAPTERINFO {
            hAdapter: a.hAdapter,
            Type: KMTQAITYPE_PHYSICALADAPTERPNPKEY,
            pPrivateDriverData: std::ptr::from_mut(&mut p).cast(),
            PrivateDriverDataSize: std::mem::size_of_val(&p) as u32,
        };
        let status = D3DKMTQueryAdapterInfo(&mut req);
        let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER {
            hAdapter: a.hAdapter,
        });
        status.ok().ok()?;
        let s = String::from_utf16(&data[..data.iter().position(|v| *v == 0)?])
            .ok()?
            .to_ascii_lowercase();
        // Only a full PnP hardware instance key, not a class/vendor registry key.
        (s.contains("pci#ven_") || s.contains("pci\\ven_")).then_some(s)
    }
}

#[cfg(target_os = "macos")]
pub(super) fn inventory() -> Option<Inventory> {
    use objc2::{msg_send, rc::Retained, runtime::AnyObject};
    use objc2_foundation::{NSArray, NSString};
    #[link(name = "Metal", kind = "framework")]
    extern "C" {
        fn MTLCopyAllDevices() -> *mut NSArray<AnyObject>;
    }
    let mut result = Inventory::new();
    unsafe {
        let devices = Retained::from_raw(MTLCopyAllDevices())?;
        for i in 0..devices.count() {
            let d = devices.objectAtIndex(i);
            let name: Retained<NSString> = msg_send![&*d, name];
            let id: u64 = msg_send![&*d, registryID];
            let usage: usize = msg_send![&*d, currentAllocatedSize];
            result.insert(id.to_string(), (name.to_string(), usage as u64));
        }
    }
    Some(result)
}

#[cfg(target_os = "linux")]
pub(super) fn inventory() -> Option<Inventory> {
    use std::fs;
    let mut result = Inventory::new();
    for entry in fs::read_dir("/sys/class/drm").ok()? {
        let entry = entry.ok()?;
        if !entry.file_name().to_str()?.starts_with("renderD") {
            continue;
        }
        let dev = entry.path().join("device").canonicalize().ok()?;
        let bdf = dev.file_name()?.to_str()?.to_owned();
        let name = fs::read_to_string(dev.join("product_name"))
            .ok()
            .map(|s| s.trim().to_owned())
            .or_else(|| {
                fs::read_to_string(format!("/proc/driver/nvidia/gpus/{bdf}/information"))
                    .ok()
                    .and_then(|s| {
                        s.lines()
                            .find_map(|l| l.strip_prefix("Model:").map(|s| s.trim().to_owned()))
                    })
            })
            .unwrap_or_default();
        result.insert(bdf, (name, 0u64));
    }
    // DRM fdinfo identifies the PCI device used by this process. Unrelated
    // fds and duplicate descriptors do not count as evidence of GPU allocation.
    for fd in fs::read_dir("/proc/self/fdinfo").ok()? {
        let Ok(info) = fs::read_to_string(fd.ok()?.path()) else {
            continue;
        };
        let Some(bdf) = info.lines().find_map(|l| l.strip_prefix("drm-pdev:")) else {
            continue;
        };
        if let Some((_, usage)) = result.get_mut(bdf.trim()) {
            let bytes = info
                .lines()
                .filter(|l| l.starts_with("drm-memory-") || l.starts_with("drm-resident-"))
                .filter_map(|l| {
                    l.split_once(':')?
                        .1
                        .split_whitespace()
                        .next()?
                        .parse::<u64>()
                        .ok()
                })
                .max()
                .unwrap_or(0);
            *usage = (*usage).max(bytes);
        }
    }
    Some(result)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(super) fn inventory() -> Option<Inventory> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_unique_named_and_active_physical_adapter_can_be_claimed() {
        let snapshot = |second: &str, a, b| {
            Inventory::from([
                ("a".into(), ("GPU A".into(), a)),
                ("b".into(), (second.to_owned(), b)),
            ])
        };
        let before = snapshot("GPU B", 14, 30);
        assert!(confirmed(&before, &snapshot("GPU B", 15, 30), "GPU A"));
        assert!(!confirmed(&before, &snapshot("GPU B", 14, 31), "GPU A"));
        assert!(!confirmed(&before, &snapshot("GPU B", 15, 31), "GPU A"));
        assert!(!confirmed(&before, &before, "GPU A"));
        assert!(!confirmed(
            &snapshot("GPU A", 0, 0),
            &snapshot("GPU A", 0, 10),
            "GPU A"
        ));
        assert!(!confirmed(&Inventory::new(), &before, "GPU A"));
    }

    #[test]
    fn dual_gpu_enumeration_noise_defers_exclusivity_until_execution() {
        let snapshot = |nvidia: u64, intel: u64| {
            Inventory::from([
                ("pci#ven_10de".into(), ("NVIDIA GeForce RTX 4070 Ti SUPER".into(), nvidia)),
                ("pci#ven_8086".into(), ("Intel(R) UHD Graphics 770".into(), intel)),
            ])
        };
        let initial = snapshot(0, 0);
        // Dawn D3D12 session initialization touches Intel UHD 770 (+192 KiB) while loading on NVIDIA.
        let after_session = snapshot(55_173_120, 196_608);
        assert!(!confirmed(&initial, &after_session, "NVIDIA GeForce RTX 4070 Ti SUPER"));
        assert!(expected_active(&initial, &after_session, "NVIDIA GeForce RTX 4070 Ti SUPER"));
        // Subsequent execution allocates exclusively on NVIDIA.
        let after_run = snapshot(60_899_328, 196_608);
        assert!(confirmed(&after_session, &after_run, "NVIDIA GeForce RTX 4070 Ti SUPER"));
        // WARP / software adapter run leaves both hardware GPUs unchanged.
        let warp_session = snapshot(18_219_008, 196_608);
        assert!(!confirmed(&warp_session, &warp_session, "NVIDIA GeForce RTX 4070 Ti SUPER"));
    }
}
