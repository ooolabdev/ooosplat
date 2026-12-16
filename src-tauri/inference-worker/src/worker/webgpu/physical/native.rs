//! A Dawn index is only a selector. Resolve the requested hardware independently
//! and measure this process across the dispatch, after session construction.
use super::{PhysicalAdapter, WebGpuBinding};

#[cfg(any(test, all(target_os = "linux", target_arch = "x86_64")))]
mod drm;

#[cfg(not(windows))]
pub(in crate::worker) struct Target {
    pub(in crate::worker) gpu: PhysicalAdapter,
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    only_vulkan: bool,
}

#[cfg(any(
    test,
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
))]
fn select(
    devices: Vec<PhysicalAdapter>,
    expected: &str,
    binding: Option<&WebGpuBinding>,
) -> Option<PhysicalAdapter> {
    // A packager's name-only smoke request may identify a single physical
    // adapter. Production bindings must match every supplied identity field.
    let mut selected = devices.into_iter().filter(|gpu| {
        gpu.name == expected
            && binding.is_none_or(|b| {
                b.registry_id == gpu.registry_id
                    && b.pci_bus_id.eq_ignore_ascii_case(&gpu.pci_bus_id)
                    && (b.vendor_id, b.device_id) == (gpu.vendor_id, gpu.device_id)
            })
    });
    let gpu = selected.next()?;
    selected.next().is_none().then_some(gpu)
}

#[cfg(not(windows))]
impl Target {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub(in crate::worker) fn resolve(
        expected: &str,
        binding: Option<&WebGpuBinding>,
    ) -> Option<Self> {
        use wgpu as w;
        let inventory = crate::native_adapter::inventory()?;
        let backends = w::Backends::VULKAN;
        let instance = w::Instance::new(w::InstanceDescriptor {
            backends,
            ..w::InstanceDescriptor::new_without_display_handle()
        });
        // Never enumerate through wgpu inside the measured intervals. This
        // instance owns no queue and is gone before ORT registers its EP.
        let adapters = pollster::block_on(instance.enumerate_adapters(backends));
        let devices = adapters
            .iter()
            .filter_map(|a| crate::native_gpu::vulkan(&a.get_info(), &inventory))
            .collect();
        let gpu = select(devices, expected, binding)?;
        let matches = adapters
            .iter()
            .filter(|a| {
                crate::native_adapter::pci_address(&a.get_info().device_pci_bus_id).as_ref()
                    == Some(&gpu.pci_bus_id)
            })
            .count();
        (matches == 1).then_some(Self {
            gpu,
            only_vulkan: inventory.len() == 1 && adapters.len() == 1,
        })
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub(in crate::worker) fn resolve(
        expected: &str,
        binding: Option<&WebGpuBinding>,
    ) -> Option<Self> {
        Some(Self {
            gpu: select(crate::native_adapter::inventory()?, expected, binding)?,
        })
    }

    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    )))]
    pub(in crate::worker) fn resolve(_: &str, _: Option<&WebGpuBinding>) -> Option<Self> {
        None
    }
}

#[cfg(not(windows))]
pub(in crate::worker) struct Snapshot {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    inventory: Vec<PhysicalAdapter>,
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    clients: drm::Clients,
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    metal: (PhysicalAdapter, u64),
}

#[cfg(not(windows))]
impl Snapshot {
    pub(in crate::worker) fn capture() -> Option<Self> {
        Some(Self {
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            inventory: crate::native_adapter::inventory()?,
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            clients: drm::capture()?,
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            metal: crate::native_adapter::metal_snapshot()?,
        })
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub(in crate::worker) fn evidence(
        &self,
        after: &Self,
        target: &Target,
        dawn_count: u32,
    ) -> Option<&'static str> {
        if self.inventory != after.inventory {
            return None;
        }
        drm::evidence(
            &self.clients,
            &after.clients,
            &self.inventory,
            &target.gpu,
            target.only_vulkan,
            dawn_count,
        )
    }

    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    pub(in crate::worker) fn evidence(
        &self,
        after: &Self,
        target: &Target,
        dawn_count: u32,
    ) -> Option<&'static str> {
        metal_evidence(&self.metal, &after.metal, &target.gpu, dawn_count)
    }

    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    )))]
    pub(in crate::worker) fn evidence(&self, _: &Self, _: &Target, _: u32) -> Option<&'static str> {
        None
    }
}

#[cfg(any(test, all(target_os = "macos", target_arch = "aarch64")))]
fn metal_evidence(
    before: &(PhysicalAdapter, u64),
    after: &(PhysicalAdapter, u64),
    gpu: &PhysicalAdapter,
    dawn_count: u32,
) -> Option<&'static str> {
    (dawn_count == 1
        && gpu.registry_id.is_some_and(|id| id != 0)
        && &before.0 == gpu
        && &after.0 == gpu
        && after.1 > before.1)
        .then_some("metalAllocation")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoke_and_explicit_bindings_cannot_substitute_a_same_name_device() {
        let gpu = |address: &str| PhysicalAdapter {
            name: "GPU (TM) A".into(),
            pci_bus_id: address.into(),
            vendor_id: 0x1002,
            device_id: 1,
            ..Default::default()
        };
        let a = gpu("0000:01:00.0");
        let b = gpu("0000:02:00.0");
        let pick =
            |binding: Option<&WebGpuBinding>| select(vec![b.clone(), a.clone()], &a.name, binding);
        assert_eq!(select(vec![a.clone()], &a.name, None), Some(a.clone()));
        assert!(select(vec![a.clone()], "GPU A", Some(&a.binding(0))).is_none());
        assert!(pick(None).is_none());
        assert_eq!(pick(Some(&a.binding(0))), Some(a.clone()));
        let mut binding = a.binding(0);
        binding.vendor_id += 1;
        assert!(pick(Some(&binding)).is_none());
        binding = a.binding(0);
        binding.registry_id = Some(123);
        assert!(pick(Some(&binding)).is_none());
        assert!(select(vec![a.clone()], "Other", Some(&a.binding(0))).is_none());
    }

    #[test]
    fn metal_requires_the_same_single_registry_device_and_new_work_each_time() {
        let gpu = PhysicalAdapter {
            registry_id: Some(100),
            name: "Apple M4".into(),
            ..Default::default()
        };
        let read = |usage| (gpu.clone(), usage);
        assert_eq!(
            metal_evidence(&read(10), &read(20), &gpu, 1),
            Some("metalAllocation")
        );
        assert!(metal_evidence(&read(20), &read(20), &gpu, 1).is_none());
        assert!(metal_evidence(&read(20), &read(19), &gpu, 1).is_none());
        assert!(metal_evidence(&read(10), &read(20), &gpu, 2).is_none());
        let mut other = gpu.clone();
        other.registry_id = Some(200);
        assert!(metal_evidence(&read(10), &(other.clone(), 20), &gpu, 1).is_none());
        assert!(select(vec![gpu.clone()], &gpu.name, Some(&other.binding(0))).is_none());
    }
}
