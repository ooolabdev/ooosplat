//! Query this isolated process, not system-wide GPU activity. Refuse unknown
//! or ambiguous hardware rather than trusting another API's enumeration order.
#[cfg(any(test, not(windows)))]
mod native;
use crate::{PhysicalAdapter, WebGpuBinding};
#[cfg(not(windows))]
pub(in crate::worker) use native::{Snapshot, Target};

#[cfg(windows)]
#[derive(Clone, Copy, Default)]
struct Node {
    time: i64,
    commands: u32,
}

#[cfg(windows)]
fn counters(id: u64) -> Option<Vec<Node>> {
    use windows::{
        Wdk::Graphics::Direct3D::*,
        Win32::{Foundation::LUID, System::Threading::GetCurrentProcess},
    };
    let luid = LUID {
        LowPart: id as u32,
        HighPart: (id >> 32) as i32,
    };
    // KMT writes QueryResult for the requested discriminator, despite the
    // const pointer in the SDK. The pseudo process handle is not owned.
    unsafe {
        let mut query = D3DKMT_QUERYSTATISTICS {
            Type: D3DKMT_QUERYSTATISTICS_ADAPTER,
            AdapterLuid: luid,
            ..Default::default()
        };
        D3DKMTQueryStatistics(std::ptr::from_mut(&mut query))
            .ok()
            .ok()?;
        let count = query.QueryResult.AdapterInformation.NodeCount;
        if !(1..=256).contains(&count) {
            return None;
        }
        (0..count)
            .map(|node| {
                let mut query = D3DKMT_QUERYSTATISTICS {
                    Type: D3DKMT_QUERYSTATISTICS_PROCESS_NODE,
                    AdapterLuid: luid,
                    hProcess: GetCurrentProcess(),
                    Anonymous: D3DKMT_QUERYSTATISTICS_0 {
                        QueryProcessNode: D3DKMT_QUERYSTATISTICS_QUERY_NODE { NodeId: node },
                    },
                    ..Default::default()
                };
                D3DKMTQueryStatistics(std::ptr::from_mut(&mut query))
                    .ok()
                    .ok()?;
                let info = query.QueryResult.ProcessNodeInformation;
                (info.RunningTime >= 0).then_some(Node {
                    time: info.RunningTime,
                    // Exclude fences, flips and software packets.
                    commands: info.PacketStatistics.QueuePacket
                        [D3DKMT_RenderCommandBuffer.0 as usize]
                        .PacketCompleted,
                })
            })
            .collect()
    }
}

#[cfg(windows)]
pub(in crate::worker) struct Snapshot(Vec<(PhysicalAdapter, Option<Vec<Node>>)>);

#[cfg(windows)]
impl Snapshot {
    pub(in crate::worker) fn capture() -> Option<Self> {
        Some(Self(
            crate::windows_adapter::enumerate()?
                .into_iter()
                .map(|gpu| {
                    let values = counters(gpu.luid);
                    (gpu, values)
                })
                .collect(),
        ))
    }

    pub(super) fn observed(
        &self,
        after: &Self,
        expected: &str,
        binding: Option<&WebGpuBinding>,
    ) -> Option<PhysicalAdapter> {
        if self.0.len() != after.0.len() {
            return None;
        }
        let mut observed = None;
        let mut targets = 0;
        for ((gpu, old), (current, new)) in self.0.iter().zip(&after.0) {
            if gpu != current {
                return None;
            }
            let target = match binding {
                Some(b) => gpu.pci_bus_id.eq_ignore_ascii_case(&b.pci_bus_id),
                None => same_model(&gpu.name, expected),
            };
            targets += usize::from(target);
            if target
                && (gpu.pci_bus_id.is_empty()
                    || !same_model(&gpu.name, expected)
                    || binding.is_some_and(|b| {
                        gpu.vendor_id != b.vendor_id || gpu.device_id != b.device_id
                    }))
            {
                return None;
            }
            let (Some(old), Some(new)) = (old, new) else {
                // No activity can ever be inferred from a missing reading.
                if target || old.is_some() != new.is_some() {
                    eprintln!("webgpu_probe: process node counters unavailable");
                    return None;
                }
                continue;
            };
            if old.len() != new.len() {
                return None;
            }
            for (a, b) in old.iter().zip(new) {
                if b.time < a.time || b.commands < a.commands {
                    return None;
                }
                if b.time > a.time || b.commands > a.commands {
                    if !target {
                        eprintln!("webgpu_probe: activity outside target");
                        return None;
                    }
                    observed = Some(gpu.clone());
                }
            }
        }
        if targets != 1 || observed.is_none() {
            eprintln!("webgpu_probe: no unique positive process node evidence");
            return None;
        }
        observed
    }
}

#[cfg(all(windows, test))]
#[test]
fn only_unique_target_work_proves_dispatch() {
    let gpu = |n| PhysicalAdapter {
        name: "Twin".into(),
        pci_bus_id: format!("0000:0{n}:00.0"),
        luid: n,
        ..Default::default()
    };
    let snapshot = |a: Option<i64>, b: Option<i64>| {
        Snapshot(
            [a, b]
                .into_iter()
                .enumerate()
                .map(|(i, t)| {
                    (
                        gpu(i as u64 + 1),
                        t.map(|time| vec![Node { time, commands: 0 }]),
                    )
                })
                .collect(),
        )
    };
    let before = snapshot(Some(1), Some(2));
    let check = |a, b| before.observed(&snapshot(a, b), "Twin", Some(&gpu(2).binding(0)));
    assert_eq!(check(Some(1), Some(3)), Some(gpu(2)));
    assert!(check(Some(1), Some(2)).is_none());
    assert!(check(Some(2), Some(3)).is_none());
    assert!(check(Some(2), Some(2)).is_none());
    assert!(check(None, Some(2)).is_none());
    assert!(check(Some(1), None).is_none());
    assert!(before
        .observed(&snapshot(Some(1), Some(3)), "Twin", None)
        .is_none());
    let mut unresolved = snapshot(None, Some(2));
    let mut after = snapshot(None, Some(3));
    unresolved.0[0].0.pci_bus_id.clear();
    after.0[0].0.pci_bus_id.clear();
    assert!(unresolved.observed(&after, "Twin", None).is_none());
    assert_eq!(
        unresolved.observed(&after, "Twin", Some(&gpu(2).binding(0))),
        Some(gpu(2))
    );
    after.0[1].0.luid = 42;
    assert!(unresolved
        .observed(&after, "Twin", Some(&gpu(2).binding(0)))
        .is_none());
}

#[cfg(windows)]
fn same_model(left: &str, right: &str) -> bool {
    let key = |name: &str| {
        name.to_ascii_lowercase()
            .replace("(r)", "")
            .replace("(tm)", "")
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>()
    };
    !left.is_empty() && key(left) == key(right)
}
