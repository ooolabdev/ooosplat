//! Shared adapter selection only. Do not ask wgpu for a default or fallback device.
use crate::geometry_job::{AdapterBinding, Fallback};
use wgpu as w;

#[cfg(feature = "insv-gpu")]
mod stitch;
#[cfg(feature = "insv-gpu")]
pub use stitch::for_stitch;
// Keep host device types and buffer conversions on the worker's pinned ABI.
#[cfg(feature = "insv-gpu")]
pub use {bytemuck, pollster, wgpu};

fn backend(name: &str) -> Option<(w::Backend, w::Backends)> {
    match name {
        "Vulkan" => Some((w::Backend::Vulkan, w::Backends::VULKAN)),
        "Metal" => Some((w::Backend::Metal, w::Backends::METAL)),
        "Dx12" => Some((w::Backend::Dx12, w::Backends::DX12)),
        _ => None,
    }
}
pub(crate) fn device_matches(info: &w::AdapterInfo, binding: &AdapterBinding) -> bool {
    let kind = match info.device_type {
        w::DeviceType::DiscreteGpu => "DiscreteGpu",
        w::DeviceType::IntegratedGpu => "IntegratedGpu",
        _ => return false,
    };
    let pci = |v: &str| v.trim().to_ascii_lowercase();
    kind == binding.kind
        && info.name == binding.name
        && info.vendor == binding.vendor_id
        && info.device == binding.device_id
        && (binding.registry_id.is_none() || info.backend == w::Backend::Metal)
        && backend(&binding.backend).is_some_and(|(b, _)| info.backend == b)
        && binding.pci_bus_id.as_ref().is_none_or(|expected| {
            !info.device_pci_bus_id.is_empty() && pci(expected) == pci(&info.device_pci_bus_id)
        })
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn native_match(
    adapter: &w::Adapter,
    binding: &AdapterBinding,
    adapters: &[w::Adapter],
) -> Option<()> {
    let target = crate::native_adapter::pci_address(binding.pci_bus_id.as_ref()?)?;
    let inventory = crate::native_adapter::inventory()?;
    let gpu = crate::native_gpu::vulkan(&adapter.get_info(), &inventory)?;
    // A second ICD advertising the same function must not silently win
    // because only one of the driver-specific display names matched.
    (gpu.pci_bus_id == target
        && adapters
            .iter()
            .filter(|a| {
                crate::native_adapter::pci_address(&a.get_info().device_pci_bus_id).as_ref()
                    == Some(&target)
            })
            .count()
            == 1)
        .then_some(())
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn native_match(
    adapter: &w::Adapter,
    binding: &AdapterBinding,
    adapters: &[w::Adapter],
) -> Option<()> {
    if adapters.len() != 1 || binding.pci_bus_id.is_some() {
        return None;
    }
    let inventory = crate::native_adapter::inventory()?;
    let info = adapter.get_info();
    // SAFETY: keep the HAL guard alive for the read-only MTLDevice property
    // access. Neither the raw device nor any resource is retained or released.
    let id: u64 = unsafe {
        let metal = adapter.as_hal::<w::hal::api::Metal>()?;
        objc2::msg_send![metal.raw_device(), registryID]
    };
    (Some(id) == binding.registry_id && crate::native_gpu::metal(&info, id, &inventory))
        .then_some(())
}

#[cfg(not(any(
    windows,
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
)))]
fn native_match(_: &w::Adapter, _: &AdapterBinding, _: &[w::Adapter]) -> Option<()> {
    None
}

pub(crate) fn matched(binding: &AdapterBinding) -> Result<w::Adapter, Fallback> {
    let (_, backends) = backend(&binding.backend).ok_or(Fallback::AdapterUnavailable)?;
    let instance = w::Instance::new(w::InstanceDescriptor {
        backends,
        ..w::InstanceDescriptor::new_without_display_handle()
    });
    let adapters = pollster::block_on(instance.enumerate_adapters(backends));
    let mut matched = adapters
        .iter()
        .filter(|a| device_matches(&a.get_info(), binding));
    let adapter = matched.next().ok_or(Fallback::AdapterUnavailable)?;
    if matched.next().is_some() {
        return Err(Fallback::AdapterUnconfirmed);
    }
    #[cfg(not(windows))]
    native_match(adapter, binding, &adapters).ok_or(Fallback::AdapterUnconfirmed)?;
    Ok(adapter.clone())
}
