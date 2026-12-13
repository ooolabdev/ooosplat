//! Session-local hardware join. Management row numbers do not identify
//! devices in a CUDA process, especially with CUDA_VISIBLE_DEVICES set.
use super::*;
use ooo_splat_inference::PhysicalAdapter;

#[derive(Debug)]
pub(super) struct CudaDevice {
    pub ordinal: u32,
    pub pci: String,
    pub uuid: uuid::Uuid,
    pub luid: Option<u64>,
}

#[derive(Default)]
pub(super) struct Topology {
    pub display: Vec<PhysicalAdapter>,
    pub cuda: Vec<CudaDevice>,
}

fn unique<T>(mut matches: impl Iterator<Item = T>) -> Option<T> {
    let item = matches.next()?;
    matches.next().is_none().then_some(item)
}

impl Topology {
    pub fn find(&self, adapter: &AdapterRecord) -> Option<&PhysicalAdapter> {
        let gpu = unique(self.display.iter().filter(|p| match &adapter.pci_bus_id {
            Some(bus) => same_pci(&p.pci_bus_id, bus),
            None => p.vendor_id == adapter.vendor_id && p.device_id == adapter.device_id,
        }))?;
        (!gpu.pci_bus_id.is_empty()
            && gpu.vendor_id == adapter.vendor_id
            && gpu.device_id == adapter.device_id
            && gpu.luid != 0
            && self.display.iter().filter(|d| d.luid == gpu.luid).count() == 1
            && same_model(&gpu.name, &adapter.name))
        .then_some(gpu)
    }

    pub fn ordinal(&self, gpu: &PhysicalAdapter, row: &LocalGpuIdentity) -> Option<u32> {
        if gpu.vendor_id != 0x10de || !same_pci(&gpu.pci_bus_id, row.pci_bus_id.as_deref()?) {
            return None;
        }
        let uuid = row
            .uuid
            .as_deref()
            .map(|s| uuid::Uuid::parse_str(s.strip_prefix("GPU-").unwrap_or(s)))
            .transpose()
            .ok()?;
        let device = unique(self.cuda.iter().filter(|d| {
            uuid == Some(d.uuid) || same_pci(&gpu.pci_bus_id, &d.pci) || d.luid == Some(gpu.luid)
        }))?;
        (same_pci(&gpu.pci_bus_id, &device.pci)
            && uuid.is_none_or(|v| v == device.uuid)
            && device.luid.is_none_or(|id| id == gpu.luid)
            && self
                .cuda
                .iter()
                .filter(|other| other.ordinal == device.ordinal || other.uuid == device.uuid)
                .count()
                == 1)
            .then_some(device.ordinal)
    }
}

#[cfg(windows)]
pub(super) async fn detect() -> Option<Topology> {
    use std::sync::atomic::{AtomicBool, Ordering};
    // A stuck driver call cannot safely be interrupted in-process. Detached
    // threads do not block runtime shutdown. Keep the guard until real return,
    // including after the async deadline or cancellation of the caller.
    async fn bounded<T: Send + 'static>(
        busy: &'static AtomicBool,
        probe: fn() -> Option<Vec<T>>,
    ) -> Vec<T> {
        struct Reset(&'static AtomicBool);
        impl Drop for Reset {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        if busy.swap(true, Ordering::AcqRel) {
            return vec![];
        }
        let guard = Reset(busy);
        let (tx, rx) = tokio::sync::oneshot::channel();
        if std::thread::Builder::new()
            .name("gpu-identity".into())
            .spawn(move || {
                let result = probe();
                drop(guard);
                let _ = tx.send(result);
            })
            .is_err()
        {
            return vec![];
        }
        tokio::time::timeout(Duration::from_millis(1800), rx)
            .await
            .ok()
            .and_then(std::result::Result::ok)
            .flatten()
            .unwrap_or_default()
    }
    static DISPLAY: AtomicBool = AtomicBool::new(false);
    static CUDA: AtomicBool = AtomicBool::new(false);
    let (display, cuda) = tokio::join!(
        bounded(&DISPLAY, ooo_splat_inference::windows_adapter::enumerate),
        bounded(&CUDA, cuda_devices)
    );
    Some(Topology { display, cuda })
}

#[cfg(windows)]
fn cuda_devices() -> Option<Vec<CudaDevice>> {
    use windows_sys::Win32::{
        Foundation::{FreeLibrary, HMODULE},
        System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32},
    };
    struct Driver(HMODULE);
    impl Drop for Driver {
        fn drop(&mut self) {
            unsafe {
                FreeLibrary(self.0);
            }
        }
    }
    type Init = unsafe extern "system" fn(u32) -> i32;
    type Count = unsafe extern "system" fn(*mut i32) -> i32;
    type Get = unsafe extern "system" fn(*mut i32, i32) -> i32;
    type Pci = unsafe extern "system" fn(*mut i8, i32, i32) -> i32;
    type Id = unsafe extern "system" fn(*mut [u8; 16], i32) -> i32;
    type Luid = unsafe extern "system" fn(*mut [u8; 8], *mut u32, i32) -> i32;
    // Resolve the documented driver ABI from System32 only. No context is
    // created, and COLMAP inherits exactly this process's visibility/order.
    unsafe {
        let handle = LoadLibraryExW(
            windows_sys::w!("nvcuda.dll"),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if handle.is_null() {
            return None;
        }
        let lib = Driver(handle);
        macro_rules! entry {
            ($name:literal,$ty:ty) => {
                GetProcAddress(lib.0, concat!($name, "\0").as_ptr())
                    .map(|p| std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(p))
            };
        }
        let init = entry!("cuInit", Init)?;
        let count = entry!("cuDeviceGetCount", Count)?;
        let get = entry!("cuDeviceGet", Get)?;
        let pci = entry!("cuDeviceGetPCIBusId", Pci)?;
        let uuid = entry!("cuDeviceGetUuid_v2", Id).or_else(|| entry!("cuDeviceGetUuid", Id))?;
        let luid = entry!("cuDeviceGetLuid", Luid);
        let mut n = 0;
        if init(0) != 0 || count(&mut n) != 0 || !(0..=128).contains(&n) {
            return None;
        }
        let mut devices = vec![];
        for ordinal in 0..n {
            let mut device = 0;
            let mut address = [0i8; 32];
            let mut bytes = [0; 16];
            if get(&mut device, ordinal) != 0
                || pci(address.as_mut_ptr(), address.len() as i32, device) != 0
                || uuid(&mut bytes, device) != 0
                || bytes == [0; 16]
            {
                continue;
            }
            let address = address.map(|v| v as u8);
            let pci = std::ffi::CStr::from_bytes_until_nul(&address)
                .ok()?
                .to_str()
                .ok()?
                .to_string();
            let mut id = [0; 8];
            let mut mask = 0;
            let luid = if luid.is_some_and(|f| f(&mut id, &mut mask, device) == 0) {
                if mask.count_ones() != 1 || id == [0; 8] {
                    continue;
                }
                Some(u64::from_le_bytes(id))
            } else {
                None
            };
            devices.push(CudaDevice {
                ordinal: ordinal as u32,
                pci,
                uuid: uuid::Uuid::from_bytes(bytes),
                luid,
            });
        }
        Some(devices)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cuda_order_is_independent_of_management_and_ambiguous_claims_fail() {
        let gpu = PhysicalAdapter {
            pci_bus_id: "0000:01:00.0".into(),
            vendor_id: 0x10de,
            luid: 7,
            ..Default::default()
        };
        let id = uuid::Uuid::from_u128(42);
        let row = LocalGpuIdentity {
            index: 5,
            name: "Twin".into(),
            pci_bus_id: Some("00000000:01:00.0".into()),
            uuid: Some(format!("GPU-{id}")),
        };
        let mut topology = Topology::default();
        topology.cuda.push(CudaDevice {
            ordinal: 1,
            pci: gpu.pci_bus_id.clone(),
            uuid: id,
            luid: Some(7),
        });
        assert_eq!(topology.ordinal(&gpu, &row), Some(1));
        topology.cuda[0].luid = Some(8);
        assert_eq!(topology.ordinal(&gpu, &row), None);
        topology.cuda[0].luid = None;
        topology.cuda.push(CudaDevice {
            ordinal: 0,
            pci: "0000:02:00.0".into(),
            uuid: id,
            luid: Some(9),
        });
        assert_eq!(topology.ordinal(&gpu, &row), None);
        topology.cuda.clear();
        assert_eq!(topology.ordinal(&gpu, &row), None);
    }
}
