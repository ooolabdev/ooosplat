//! Join WDDM and PCI within a single Windows session. No identifiers here
//! belong in a public device option or a persisted worker receipt.
use crate::PhysicalAdapter;
use windows::{
    core::Interface,
    Wdk::Graphics::Direct3D::*,
    Win32::{Foundation::LUID, Graphics::Dxgi::*},
};

fn hardware_renderer(flags: u32) -> bool {
    // D3DKMT_ADAPTERTYPE in d3dkmthk.h: RenderSupported, SoftwareDevice,
    // IndirectDisplayDevice, Paravirtualized and ComputeOnly respectively.
    flags & 1 != 0 && flags & ((1 << 2) | (1 << 6) | (1 << 7) | (1 << 11)) == 0
}

/// An indirect display can mirror its render adapter's process counters
/// under another LUID (even with the same vendor, model and device ID).
/// Drop a proven non-renderer. Keep an unresolved renderer for ambiguity
/// checks, but never assign it the render partner's address.
fn render_address(
    flags: Option<u32>,
    count: Option<u32>,
    pci: Option<D3DKMT_ADAPTERADDRESS>,
) -> Option<String> {
    if flags.is_some_and(|f| !hardware_renderer(f)) {
        return None;
    }
    let Some(pci) = pci.filter(|a| {
        flags.is_some()
            && count == Some(1)
            && a.BusNumber <= 255
            && a.DeviceNumber <= 31
            && a.FunctionNumber <= 7
    }) else {
        return Some(String::new());
    };
    Some(format!(
        "0000:{:02x}:{:02x}.{}",
        pci.BusNumber, pci.DeviceNumber, pci.FunctionNumber
    ))
}

fn address(luid: LUID) -> Option<String> {
    unsafe fn query<T: Default>(handle: u32, kind: KMTQUERYADAPTERINFOTYPE) -> Option<T> {
        let mut value = T::default();
        let mut query = D3DKMT_QUERYADAPTERINFO {
            hAdapter: handle,
            Type: kind,
            pPrivateDriverData: std::ptr::from_mut(&mut value).cast(),
            PrivateDriverDataSize: std::mem::size_of::<T>() as u32,
        };
        let status = unsafe { D3DKMTQueryAdapterInfo(&mut query) };
        #[cfg(test)]
        if status.is_err() {
            eprintln!("query={} status={:#010x}", kind.0, status.0);
        }
        status.ok().ok()?;
        Some(value)
    }
    // The adapter handle is always released, including failed queries.
    unsafe {
        let mut open = D3DKMT_OPENADAPTERFROMLUID {
            AdapterLuid: luid,
            ..Default::default()
        };
        if D3DKMTOpenAdapterFromLuid(&mut open).is_err() {
            return Some(String::new());
        }
        let kind = query::<D3DKMT_ADAPTERTYPE>(open.hAdapter, KMTQAITYPE_ADAPTERTYPE);
        let count =
            query::<D3DKMT_PHYSICAL_ADAPTER_COUNT>(open.hAdapter, KMTQAITYPE_PHYSICALADAPTERCOUNT);
        let pci = query::<D3DKMT_ADAPTERADDRESS>(open.hAdapter, KMTQAITYPE_ADAPTERADDRESS);
        #[cfg(test)]
        {
            let render = query::<D3DKMT_ADAPTERTYPE>(open.hAdapter, KMTQAITYPE_ADAPTERTYPE_RENDER);
            let address =
                query::<D3DKMT_ADAPTERADDRESS>(open.hAdapter, KMTQAITYPE_ADAPTERADDRESS_RENDER);
            let parts = |a: D3DKMT_ADAPTERADDRESS| (a.BusNumber, a.DeviceNumber, a.FunctionNumber);
            eprintln!(
                "KMT type={:x?} render_type={:x?} count={:?} address={:?} render_address={:?}",
                kind.map(|a| a.Anonymous.Value),
                render.map(|a| a.Anonymous.Value),
                count.map(|a| a.Count),
                pci.map(parts),
                address.map(parts)
            );
        }
        let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER {
            hAdapter: open.hAdapter,
        });
        render_address(kind.map(|k| k.Anonymous.Value), count.map(|n| n.Count), pci)
    }
}

pub fn inventory() -> Option<Vec<PhysicalAdapter>> {
    Some(
        enumerate()?
            .into_iter()
            .filter(|gpu| !gpu.pci_bus_id.is_empty())
            .collect(),
    )
}

/// Preserve unresolved hardware for ambiguity checks. An empty address is
/// never a selectable device or a source of positive binding evidence.
pub fn enumerate() -> Option<Vec<PhysicalAdapter>> {
    enumerate_renderers(false)
}

/// Host selection must see even an unresolved twin. Keep the worker's
/// counter queries restricted to known vendors and nonzero LUIDs.
pub fn enumerate_for_selection() -> Option<Vec<PhysicalAdapter>> {
    enumerate_renderers(true)
}

fn renderer_pci(
    pci: Option<String>,
    vendor: u32,
    luid: u64,
    for_selection: bool,
) -> Option<String> {
    let pci = pci?; // A proven non-renderer is excluded in both views.
    if vendor == 0 || luid == 0 {
        return for_selection.then(String::new);
    }
    Some(pci)
}

fn enumerate_renderers(for_selection: bool) -> Option<Vec<PhysicalAdapter>> {
    let mut devices = Vec::new();
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let preferred = factory.cast::<IDXGIFactory6>().ok();
        for index in 0..64 {
            let result = match preferred.as_ref() {
                Some(f) => f.EnumAdapterByGpuPreference::<IDXGIAdapter1>(
                    index,
                    DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
                ),
                None => factory.EnumAdapters1(index),
            };
            let adapter = match result {
                Ok(value) => value,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => return Some(devices),
                Err(_) => return None,
            };
            let d = adapter.GetDesc1().ok()?;
            #[cfg(test)]
            eprintln!(
                "DXGI index={index} flags={:#x} vendor={:#x} device={:#x} name={}",
                d.Flags,
                d.VendorId,
                d.DeviceId,
                String::from_utf16_lossy(&d.Description).trim_end_matches('\0')
            );
            if d.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 | DXGI_ADAPTER_FLAG_REMOTE.0) as u32 != 0
                || matches!(d.VendorId, 0x1414 | 0x15ad | 0x80ee | 0x1af4)
                || (d.VendorId == 0 && !for_selection)
            {
                continue;
            }
            let luid = (d.AdapterLuid.HighPart as u64) << 32 | u64::from(d.AdapterLuid.LowPart);
            let Some(pci_bus_id) =
                renderer_pci(address(d.AdapterLuid), d.VendorId, luid, for_selection)
            else {
                continue;
            };
            let name = String::from_utf16_lossy(
                &d.Description[..d
                    .Description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(d.Description.len())],
            );
            devices.push(PhysicalAdapter {
                pci_bus_id,
                vendor_id: d.VendorId,
                device_id: d.DeviceId,
                preferred_index: index,
                luid,
                registry_id: None,
                name,
            });
        }
    }
    None
}

#[cfg(test)]
#[test]
#[ignore = "Read-only diagnostic for the local Windows hardware inventory"]
fn local_wddm_inventory() {
    for gpu in enumerate().unwrap() {
        eprintln!(
            "index={} pci={} name={}",
            gpu.preferred_index, gpu.pci_bus_id, gpu.name
        );
    }
}

#[cfg(test)]
#[test]
fn unresolved_identity_only_blocks_ambiguous_host_selection_and_never_reaches_counters() {
    let pci = Some("0000:00:02.0".to_owned());
    for (vendor, luid) in [(0x8086, 0), (0, 17)] {
        assert_eq!(
            renderer_pci(pci.clone(), vendor, luid, true).as_deref(),
            Some("")
        );
        assert_eq!(renderer_pci(pci.clone(), vendor, luid, false), None);
        assert_eq!(renderer_pci(None, vendor, luid, true), None);
    }
    for for_selection in [true, false] {
        assert_eq!(renderer_pci(pci.clone(), 0x8086, 17, for_selection), pci);
    }
}

#[cfg(test)]
#[test]
fn wddm_only_accepts_hardware_renderers() {
    assert!(hardware_renderer(1 | 2 | 32));
    for flags in [0, 2, 5, 65, 129, 2049] {
        assert!(!hardware_renderer(flags));
    }
}

#[cfg(test)]
#[test]
fn same_name_indirect_display_is_excluded_but_unresolved_renderer_is_ambiguous() {
    let address = D3DKMT_ADAPTERADDRESS {
        BusNumber: 1,
        DeviceNumber: 0,
        FunctionNumber: 0,
    };
    let real = render_address(Some(0x231b), Some(1), Some(address));
    let indirect = render_address(Some(0x142), Some(1), None);
    let missing = render_address(Some(0x231b), Some(1), None);
    let names = |rows: [Option<String>; 2]| rows.into_iter().flatten().count();
    assert_eq!(real.as_deref(), Some("0000:01:00.0"));
    assert_eq!(names([real.clone(), indirect]), 1);
    assert_eq!(names([real, missing]), 2);
    assert_eq!(
        render_address(None, Some(1), Some(address)).as_deref(),
        Some("")
    );
}
