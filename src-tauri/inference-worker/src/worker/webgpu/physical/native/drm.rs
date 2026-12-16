//! Linux DRM fdinfo counters are per client, not per descriptor. Duplicating
//! an fd must never create activity, and a new client has no known baseline.
use crate::{
    native_adapter::{graphics_driver, pci_address},
    PhysicalAdapter,
};
use std::collections::BTreeMap;

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Client {
    driver: String,
    engines: BTreeMap<String, u64>,
    bytes: BTreeMap<String, u64>,
}

pub(super) type Clients = BTreeMap<(String, u64), Client>;

fn quantity(value: &str, units: &[(&str, u64)]) -> Option<u64> {
    let mut words = value.split_whitespace();
    let number = words.next()?.parse::<u64>().ok()?;
    let unit = words.next().unwrap_or_default();
    let scale = units.iter().find(|(name, _)| *name == unit)?.1;
    if words.next().is_some() {
        return None;
    }
    number.checked_mul(scale)
}

fn insert(clients: &mut Clients, text: &str) -> Option<()> {
    let mut fields = BTreeMap::new();
    for line in text.lines().filter(|l| l.starts_with("drm-")) {
        let (key, value) = line.split_once(':')?;
        if fields.insert(key, value.trim()).is_some() {
            return None;
        }
    }
    if fields.is_empty() {
        return Some(());
    }
    let bus = pci_address(fields.get("drm-pdev")?)?;
    let id = fields.get("drm-client-id")?.parse::<u64>().ok()?;
    let mut client = Client {
        driver: fields.get("drm-driver")?.to_string(),
        ..Default::default()
    };
    for (key, value) in fields {
        if key.starts_with("drm-engine-capacity-") || key.starts_with("drm-total-cycles-") {
            continue;
        }
        if key.starts_with("drm-engine-") {
            client
                .engines
                .insert(key.to_owned(), quantity(value, &[("ns", 1)])?);
        } else if key.starts_with("drm-cycles-") {
            client
                .engines
                .insert(key.to_owned(), quantity(value, &[("", 1)])?);
        } else if ["drm-memory-", "drm-total-", "drm-resident-"]
            .iter()
            .any(|p| key.starts_with(p))
        {
            let bytes = quantity(
                value,
                &[
                    ("", 1),
                    ("B", 1),
                    ("bytes", 1),
                    ("KiB", 1024),
                    ("MiB", 1 << 20),
                    ("GiB", 1 << 30),
                ],
            )?;
            client.bytes.insert(key.to_owned(), bytes);
        }
    }
    if let Some(prior) = clients.get(&(bus.clone(), id)) {
        return (prior == &client).then_some(());
    }
    clients.insert((bus, id), client);
    Some(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) fn capture() -> Option<Clients> {
    use std::fs;
    let mut clients = Clients::new();
    for entry in fs::read_dir("/proc/self/fdinfo").ok()? {
        let path = entry.ok()?.path();
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        insert(&mut clients, &text)?;
    }
    Some(clients)
}

fn compute_engine(key: &str) -> bool {
    let engine = key
        .strip_prefix("drm-engine-")
        .or_else(|| key.strip_prefix("drm-cycles-"))
        .unwrap_or_default();
    matches!(
        engine.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.'),
        "render" | "compute" | "gfx" | "graphics" | "rcs" | "ccs"
    ) || engine == "3d"
}

pub(super) fn evidence(
    before: &Clients,
    after: &Clients,
    inventory: &[PhysicalAdapter],
    target: &PhysicalAdapter,
    only_vulkan: bool,
    dawn_count: u32,
) -> Option<&'static str> {
    if dawn_count == 0 || before.keys().ne(after.keys()) {
        return None;
    }
    let mut dispatched = false;
    let mut has_engines = false;
    let mut allocated = false;
    for (key, old) in before {
        let new = &after[key];
        let mut devices = inventory.iter().filter(|gpu| gpu.pci_bus_id == key.0);
        let gpu = devices.next()?;
        if devices.next().is_some()
            || old.driver != new.driver
            || !graphics_driver(
                gpu.vendor_id,
                gpu.device_id,
                old.driver.trim_end_matches("-drm"),
            )
            || old.engines.keys().ne(new.engines.keys())
        {
            return None;
        }
        let selected = target.pci_bus_id == gpu.pci_bus_id;
        if selected && (gpu.vendor_id, gpu.device_id) != (target.vendor_id, target.device_id) {
            return None;
        }
        for (engine, previous) in &old.engines {
            let delta = new.engines[engine].checked_sub(*previous)?;
            if !selected && delta > 0 {
                return None;
            }
            has_engines |= selected;
            dispatched |= selected && delta > 0 && compute_engine(engine);
        }
        for (region, bytes) in &new.bytes {
            if !selected && *bytes > old.bytes.get(region).copied().unwrap_or(0) {
                return None;
            }
            allocated |= selected && old.bytes.get(region).is_some_and(|prior| bytes > prior);
        }
    }
    if dispatched {
        Some("drmEngine")
    } else if !has_engines && allocated && inventory.len() == 1 && only_vulkan && dawn_count == 1 {
        // Only drivers without per-client time/cycle counters can take this
        // route. The caller additionally verifies the session's ORT profile.
        Some("drmAllocation")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "0000:01:00.0";
    const B: &str = "0000:02:00.0";

    fn gpu(bus: &str) -> PhysicalAdapter {
        PhysicalAdapter {
            pci_bus_id: bus.into(),
            vendor_id: 0x1002,
            device_id: 1234,
            ..Default::default()
        }
    }
    fn fd(bus: &str, id: u32, counters: &str) -> String {
        format!(
            "pos:\t0\ndrm-driver:\tamdgpu\ndrm-pdev:\t{bus}\ndrm-client-id:\t{id}\n{counters}\n"
        )
    }
    fn read(counters: &str) -> Clients {
        let mut clients = Clients::new();
        insert(&mut clients, &fd(A, 1, counters)).unwrap();
        clients
    }

    #[test]
    fn descriptors_are_deduplicated_and_bad_or_partial_samples_are_rejected() {
        let mut clients = read("drm-engine-gfx: 10 ns");
        insert(&mut clients, &fd(A, 1, "drm-engine-gfx: 10 ns")).unwrap();
        insert(&mut clients, "pos:\t0\nflags: 0").unwrap();
        assert_eq!(clients.len(), 1);
        assert!(insert(&mut clients, &fd(A, 1, "drm-engine-gfx: 11 ns")).is_none());
        for invalid in [
            "drm-engine-render: 11 ms",
            "drm-memory-vram: 11 kB",
            "drm-engine-compute: 1 ns\ndrm-engine-compute: 2 ns",
            "drm-total-gtt: 18446744073709551615 GiB",
        ] {
            assert!(insert(&mut clients, &fd(B, 2, invalid)).is_none());
        }
        assert!(insert(&mut clients, "drm-engine-gfx: 99 ns").is_none());
        assert!(insert(&mut clients, &fd("xx", 2, "")).is_none());
    }

    #[test]
    fn only_selected_compute_work_counts_even_on_twin_gpus() {
        let sample = |a, b| {
            let mut clients = read(&format!("drm-engine-gfx: {a} ns"));
            insert(&mut clients, &fd(B, 1, &format!("drm-cycles-compute: {b}"))).unwrap();
            clients
        };
        let before = sample(5, 7);
        let check = |after: &Clients, target: &PhysicalAdapter| {
            evidence(&before, after, &[gpu(B), gpu(A)], target, false, 2)
        };
        assert_eq!(check(&sample(6, 7), &gpu(A)), Some("drmEngine"));
        assert_eq!(check(&sample(5, 8), &gpu(B)), Some("drmEngine"));
        for after in [
            sample(5, 7),
            sample(4, 7),
            sample(6, 6),
            sample(5, 8),
            sample(6, 8),
            read("drm-engine-gfx: 7 ns"),
        ] {
            assert!(check(&after, &gpu(A)).is_none());
        }
        let mut wrong = gpu(A);
        wrong.device_id += 1;
        assert!(check(&sample(6, 7), &wrong).is_none());
    }

    #[test]
    fn no_copy_or_idle_engine_can_be_promoted_by_growth() {
        for (key, unit) in [
            ("drm-engine-copy", "ns"),
            ("drm-engine-sdma", "ns"),
            ("drm-cycles-video", ""),
        ] {
            let old = read(&format!("{key}: 3 {unit}\ndrm-resident-local: 7 KiB"));
            let new = read(&format!("{key}: 4 {unit}\ndrm-resident-local: 8 KiB"));
            assert!(evidence(&old, &new, &[gpu(A)], &gpu(A), true, 1).is_none());
        }
        let old = read("drm-engine-render: 0 ns\ndrm-total-vram: 200 B");
        let new = read("drm-engine-render: 0 ns\ndrm-total-vram: 400 B");
        assert!(evidence(&old, &new, &[gpu(A)], &gpu(A), true, 1).is_none());
    }

    #[test]
    fn allocation_needs_one_client_delta_on_a_unique_native_vulkan_and_dawn_device() {
        let old = read("drm-memory-vram: 1024 KiB");
        let new = read("drm-memory-vram: 2 MiB");
        assert_eq!(
            evidence(&old, &new, &[gpu(A)], &gpu(A), true, 1),
            Some("drmAllocation")
        );
        assert!(evidence(&old, &new, &[gpu(A)], &gpu(A), false, 1).is_none());
        assert!(evidence(&old, &new, &[gpu(A)], &gpu(A), true, 2).is_none());
        assert!(evidence(&old, &new, &[gpu(A), gpu(B)], &gpu(A), true, 1).is_none());
        assert!(evidence(&old, &old, &[gpu(A)], &gpu(A), true, 1).is_none());
        assert!(evidence(&old, &new, &[gpu(A)], &gpu(B), true, 1).is_none());
        assert!(evidence(&Clients::new(), &new, &[gpu(A)], &gpu(A), true, 1).is_none());
    }
}
