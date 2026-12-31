//! Session-local hardware join. Management row numbers do not identify
//! devices in a CUDA process, especially with CUDA_VISIBLE_DEVICES set.
use super::*;
use ooo_splat_inference::PhysicalAdapter;
use tokio::{sync::watch, time::Instant as Deadline};

#[derive(Debug, Clone)]
pub(super) struct CudaDevice {
    pub ordinal: u32,
    pub pci: String,
    pub uuid: uuid::Uuid,
    pub luid: Option<u64>,
}

#[derive(Clone, Default)]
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
            // Keep unresolved twins in the count. A missing device ID is
            // not evidence that a second renderer of this model is different.
            None => {
                (p.vendor_id == adapter.vendor_id && p.device_id == adapter.device_id)
                    || ((p.vendor_id == 0 || p.device_id == 0)
                        && same_model(&p.name, &adapter.name))
            }
        }))?;
        (ooo_splat_inference::native_adapter::pci_address(&gpu.pci_bus_id).is_some()
            && gpu.vendor_id == adapter.vendor_id
            && gpu.device_id == adapter.device_id
            && gpu.luid != 0
            && self.display.iter().filter(|d| d.luid == gpu.luid).count() == 1
            && self
                .display
                .iter()
                .filter(|d| same_pci(&d.pci_bus_id, &gpu.pci_bus_id))
                .count()
                == 1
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

// A driver call cannot safely be interrupted in-process. Keep an unconsumed
// receiver for the lifetime of that call: cancelling a preview only removes
// its own waiter, and a new card check inherits the original deadline.
type Flight<T> = (Deadline, watch::Receiver<Vec<T>>);
struct DriverProbe<T>(std::sync::Mutex<Option<Flight<T>>>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DriverError {
    Timeout,
    Unavailable,
}

impl<T: Clone + Send + Sync + 'static> DriverProbe<T> {
    const fn new() -> Self {
        Self(std::sync::Mutex::new(None))
    }

    fn subscribe(&self, probe: fn() -> Option<Vec<T>>) -> Option<Flight<T>> {
        let mut active = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(flight) = active.as_ref().filter(|(_, rx)| rx.has_changed().is_ok()) {
            return Some(flight.clone());
        }
        let (tx, rx) = watch::channel(Vec::new());
        let flight = (Deadline::now() + Duration::from_millis(1800), rx);
        std::thread::Builder::new()
            .name("gpu-identity".into())
            .spawn(move || {
                if let Some(devices) = probe() {
                    let _ = tx.send(devices);
                }
            })
            .ok()?;
        *active = Some(flight.clone());
        Some(flight)
    }

    async fn bounded(
        &self,
        probe: fn() -> Option<Vec<T>>,
    ) -> std::result::Result<Vec<T>, DriverError> {
        let (deadline, mut rx) = self.subscribe(probe).ok_or(DriverError::Unavailable)?;
        if deadline <= Deadline::now() {
            return Err(DriverError::Timeout);
        }
        match tokio::time::timeout_at(deadline, rx.changed()).await {
            Ok(Ok(())) => Ok(rx.borrow().clone()),
            Ok(Err(_)) => Err(DriverError::Unavailable),
            Err(_) => Err(DriverError::Timeout),
        }
    }
}

#[cfg(not(windows))]
pub(super) async fn system_devices() -> std::result::Result<Vec<PhysicalAdapter>, DriverError> {
    static AUXILIARY: DriverProbe<PhysicalAdapter> = DriverProbe::new();
    if NativePlatform::current().is_some() {
        AUXILIARY
            .bounded(ooo_splat_inference::native_adapter::inventory)
            .await
    } else {
        Ok(Vec::new())
    }
}

#[cfg(windows)]
pub(super) async fn system_devices() -> std::result::Result<Vec<PhysicalAdapter>, DriverError> {
    static DISPLAY: DriverProbe<PhysicalAdapter> = DriverProbe::new();
    DISPLAY
        .bounded(ooo_splat_inference::windows_adapter::enumerate_for_selection)
        .await
}

#[cfg(windows)]
pub(super) async fn cuda_inventory() -> std::result::Result<Vec<CudaDevice>, DriverError> {
    static CUDA: DriverProbe<CudaDevice> = DriverProbe::new();
    CUDA.bounded(cuda_devices).await
}

#[cfg(not(windows))]
pub(super) async fn cuda_inventory() -> std::result::Result<Vec<CudaDevice>, DriverError> {
    Ok(Vec::new())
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

    #[tokio::test]
    async fn a_cancelled_waiter_does_not_restart_or_shorten_an_inflight_driver_probe() {
        use std::sync::{mpsc, Mutex};
        static RELEASE: Mutex<Option<mpsc::Receiver<()>>> = Mutex::new(None);
        fn controlled() -> Option<Vec<u32>> {
            let rx = RELEASE.lock().unwrap().take().unwrap();
            rx.recv_timeout(Duration::from_secs(5)).ok()?;
            Some(vec![17])
        }
        let probe = DriverProbe::<u32>::new();
        let (release, wait) = mpsc::channel();
        *RELEASE.lock().unwrap() = Some(wait);
        let (first, cancelled) = probe.subscribe(controlled).unwrap();
        drop(cancelled);
        let (second, mut remaining) = probe.subscribe(|| Some(vec![33])).unwrap();
        assert_eq!(first, second);
        let (third, mut parallel) = probe.subscribe(|| Some(vec![44])).unwrap();
        assert_eq!(first, third);
        release.send(()).unwrap();
        remaining.changed().await.unwrap();
        parallel.changed().await.unwrap();
        assert_eq!(&*remaining.borrow(), &[17]);
        assert_eq!(&*parallel.borrow(), &[17]);
        // Wait for the real sender to close before requesting a new generation.
        assert!(remaining.changed().await.is_err());
        assert_eq!(probe.bounded(|| Some(vec![55])).await, Ok(vec![55]));
    }

    #[tokio::test]
    async fn distinguishes_absence_from_a_failed_or_expired_driver_call() {
        let probe = DriverProbe::<u32>::new();
        assert_eq!(probe.bounded(|| None).await, Err(DriverError::Unavailable));
        assert_eq!(probe.bounded(|| Some(vec![])).await, Ok(vec![]));
        let (sender, receiver) = watch::channel(vec![]);
        *probe.0.lock().unwrap() = Some((Deadline::now(), receiver));
        assert_eq!(
            probe.bounded(|| Some(vec![9])).await,
            Err(DriverError::Timeout)
        );
        drop(sender);
        assert_eq!(probe.bounded(|| Some(vec![7])).await, Ok(vec![7]));
    }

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
