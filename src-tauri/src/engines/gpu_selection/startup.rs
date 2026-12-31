//! The desktop may show confirmed names while acceleration is still pending.
//! Only a complete, fresh observation can populate the execution inventory.
use super::*;
use crate::engines::health::{self, ProbeError};
use std::{
    collections::BTreeMap,
    future::Future,
    sync::atomic::{AtomicU64, Ordering},
};
use tokio::{sync::watch, time::Instant as Deadline};

#[cfg(test)]
mod tests;

pub(crate) const BUDGET: Duration = Duration::from_millis(9_700);
const RETRY_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    Queue,
    Brush,
    System,
    Cuda,
    Nvidia,
    Colmap,
    Preview,
    Settings,
}

impl Source {
    fn log(self, result: &'static str, elapsed: Duration) {
        let stage = match self {
            Self::Queue => "gpu-queue",
            Self::Brush => "gpu-brush",
            Self::System => "gpu-system",
            Self::Cuda => "gpu-cuda",
            Self::Nvidia => "gpu-nvidia",
            Self::Colmap => "gpu-colmap",
            Self::Preview => "gpu-preview",
            Self::Settings => "gpu-settings",
        };
        crate::auxiliary_log::record(stage, result, elapsed);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Checking,
    Ready,
    Empty,
    Unsupported,
    Unconfirmed,
    Failed,
    Timeout,
    Skipped,
}

impl State {
    fn log_name(self) -> &'static str {
        match self {
            Self::Checking => "checking",
            Self::Ready => "ready",
            Self::Empty => "empty",
            Self::Unsupported => "unsupported",
            Self::Unconfirmed => "unconfirmed",
            Self::Failed => "failed",
            Self::Timeout => "timeout",
            Self::Skipped => "skipped",
        }
    }

    fn retryable(self) -> bool {
        matches!(self, Self::Timeout | Self::Failed)
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Retry {
    attempt: u64,
    source: Source,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub attempt: u64,
    pub stages: BTreeMap<Source, State>,
    pub cached: bool,
    pub names: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partial: Option<GpuInventory>,
}

impl Progress {
    pub(crate) fn record(&mut self, source: Source, state: State, elapsed: Duration) {
        source.log(state.log_name(), elapsed);
        self.stages.insert(source, state);
    }

    fn show(&mut self, inventory: &GpuInventory, cached: bool) {
        self.cached = cached;
        self.names = inventory.devices.iter().map(|d| d.name.clone()).collect();
    }

    fn interrupted(&mut self, reason: State) {
        let mut marked = false;
        for (source, state) in &mut self.stages {
            if *state == State::Checking {
                source.log(reason.log_name(), BUDGET);
                *state = reason;
                marked = true;
            }
        }
        if !marked {
            self.record(Source::Queue, reason, BUDGET);
        }
        self.partial = None;
    }
}

#[derive(Clone, Default)]
pub(crate) struct Report {
    pub progress: Progress,
    pub inventory: Option<GpuInventory>,
    pub accelerations: BTreeMap<String, ColmapAccelerationStatus>,
    finished: bool,
}

pub(super) struct RetrySnapshot {
    key: InventoryKey,
    at: Instant,
    attempt: u64,
    stages: BTreeMap<Source, State>,
    devices: DeviceSnapshot,
    acceleration: Option<ColmapAccelerationStatus>,
}

impl RetrySnapshot {
    pub(super) fn same_devices(&self, key: &InventoryKey, current: &GpuInventory) -> bool {
        if self.key != *key || self.at.elapsed() > RETRY_TTL {
            return false;
        }
        let previous = self.devices.inventory(None);
        previous.devices.len() == current.devices.len()
            && previous.devices.iter().zip(&current.devices).all(|(a, b)| {
                a.selection() == b.selection()
                    && a.driver == b.driver
                    && a.adapter_index == b.adapter_index
                    && a.colmap_gpu_index == b.colmap_gpu_index
                    && a.physical == b.physical
            })
    }

    fn matches(&self, key: &InventoryKey, retry: Retry) -> bool {
        self.at.elapsed() <= RETRY_TTL
            && self.key == *key
            && self.attempt == retry.attempt
            && (retry.source == Source::Settings
                || self
                    .stages
                    .get(&retry.source)
                    .is_some_and(|s| s.retryable()))
    }
}

#[derive(Default)]
struct Flights(Vec<(InventoryKey, watch::Receiver<Report>)>);

impl Flights {
    fn subscribe(
        &mut self,
        key: InventoryKey,
    ) -> (watch::Receiver<Report>, Option<watch::Sender<Report>>) {
        self.0
            .retain(|(_, receiver)| receiver.has_changed().is_ok() && !receiver.borrow().finished);
        if let Some((_, receiver)) = self.0.iter().find(|(active_key, _)| *active_key == key) {
            Source::Queue.log("joined", Duration::ZERO);
            return (receiver.clone(), None);
        }
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut first = Report::default();
        first.progress.attempt = NEXT.fetch_add(1, Ordering::Relaxed);
        first
            .progress
            .record(Source::Queue, State::Checking, Duration::ZERO);
        let (sender, receiver) = watch::channel(first);
        self.0.push((key, receiver.clone()));
        (receiver, Some(sender))
    }
}

/// One producer per environment. Each IPC has its own receiver, so closing
/// one window cannot cancel the other window's process or extend its deadline.
pub(crate) async fn probe(
    paths: &EnginePaths,
    refresh: bool,
    retry: Option<Retry>,
    deadline: Deadline,
    notify: impl Fn(&Progress),
) -> Result<Report> {
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() {
        let inventory = crate::testing::inventory()?;
        return Ok(Report {
            accelerations: accelerations_for_inventory(
                &inventory,
                &crate::testing::acceleration()?,
            ),
            inventory: Some(inventory),
            finished: true,
            ..Default::default()
        });
    }
    static FLIGHTS: std::sync::Mutex<Flights> = std::sync::Mutex::new(Flights(Vec::new()));
    let key = inventory_key(paths);
    let (mut receiver, leader) = FLIGHTS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .subscribe(key.clone());
    if let Some(sender) = leader {
        let paths = paths.clone();
        tokio::spawn(async move {
            let scan = scan(&paths, key, refresh, retry, deadline, &sender);
            if tokio::time::timeout_at(deadline, scan).await.is_err() {
                sender.send_modify(|report| report.progress.interrupted(State::Timeout));
            }
            sender.send_modify(|report| report.finished = true);
        });
    }
    loop {
        let mut report = receiver.borrow_and_update().clone();
        if report.finished {
            return Ok(report);
        }
        notify(&report.progress);
        let reason = match tokio::time::timeout_at(deadline, receiver.changed()).await {
            Ok(Ok(())) => continue,
            Ok(Err(_)) => State::Failed,
            Err(_) => State::Timeout,
        };
        report = receiver.borrow().clone();
        if !report.finished {
            report.progress.interrupted(reason);
        }
        return Ok(report);
    }
}

struct Checks<'a> {
    sender: &'a watch::Sender<Report>,
    deadline: Deadline,
    retry: Option<Source>,
}

impl Checks<'_> {
    async fn read<T: Default>(
        &self,
        source: Source,
        previous: T,
        check: impl Future<Output = std::result::Result<T, State>>,
    ) -> T {
        if self.retry.is_some_and(|target| source != target) {
            source.log("reused", Duration::ZERO);
            return previous;
        }
        let started = Instant::now();
        self.sender.send_modify(|report| {
            report
                .progress
                .record(source, State::Checking, Duration::ZERO)
        });
        // timeout_at polls its inner future first. Do not launch an already
        // expired command, or accept a late result after a blocked OS call.
        let result = if Deadline::now() >= self.deadline {
            Err(State::Timeout)
        } else {
            match tokio::time::timeout_at(self.deadline, check).await {
                Ok(result) if Deadline::now() < self.deadline => result,
                _ => Err(State::Timeout),
            }
        };
        let state = result.as_ref().err().copied().unwrap_or(State::Ready);
        self.sender
            .send_modify(|report| report.progress.record(source, state, started.elapsed()));
        result.unwrap_or_default()
    }

    async fn devices(&self, paths: &EnginePaths, previous: DeviceSnapshot) -> DeviceSnapshot {
        let identity = async {
            let (adapters, system) = tokio::join!(
                self.read(Source::Brush, previous.adapters, async {
                    probe_brush_adapters(&paths.brush)
                        .await
                        .map_err(|error| match error {
                            BrushError::Empty => State::Empty,
                            BrushError::Unsupported => State::Unsupported,
                            BrushError::Timeout => State::Timeout,
                            BrushError::Failed(_) => State::Failed,
                        })
                }),
                self.read(Source::System, previous.system, async {
                    match native::system_devices().await {
                        Ok(devices) if devices.is_empty() => Err(State::Empty),
                        Ok(devices) => Ok(devices),
                        Err(native::DriverError::Timeout) => Err(State::Timeout),
                        Err(native::DriverError::Unavailable) => Err(State::Failed),
                    }
                }),
            );
            let devices = DeviceSnapshot {
                adapters,
                system,
                ..Default::default()
            };
            // The NVIDIA UUID may still change the selection id. Only expose
            // the names that already passed the Brush/native identity join.
            let confirmed = devices.inventory(None);
            self.sender
                .send_modify(|report| report.progress.show(&confirmed, false));
            devices
        };
        let (mut devices, nvidia, cuda) = tokio::join!(
            identity,
            self.read(Source::Nvidia, previous.nvidia, async {
                health::probe_gpu_inventory()
                    .await
                    .map_err(|error| match error {
                        ProbeError::NotFound | ProbeError::NoGpu => State::Empty,
                        ProbeError::Timeout => State::Timeout,
                        _ => State::Failed,
                    })
            }),
            self.read(Source::Cuda, previous.cuda, async {
                match native::cuda_inventory().await {
                    Ok(devices) if devices.is_empty() => Err(State::Skipped),
                    Ok(devices) => Ok(devices),
                    Err(native::DriverError::Timeout) => Err(State::Timeout),
                    Err(native::DriverError::Unavailable) => Err(State::Skipped),
                }
            }),
        );
        devices.nvidia = nvidia;
        devices.cuda = cuda;
        let partial = devices.inventory(None);
        if !partial.devices.is_empty() {
            self.sender
                .send_modify(|report| report.progress.partial = Some(partial));
        }
        devices
    }
}

async fn scan(
    paths: &EnginePaths,
    key: InventoryKey,
    refresh: bool,
    retry: Option<Retry>,
    deadline: Deadline,
    sender: &watch::Sender<Report>,
) {
    let queued = Instant::now();
    // Reserve time to join successful sources and read the user's settings.
    let source_deadline = deadline - Duration::from_millis(500);
    let cache = INVENTORY_CACHE.get_or_init(Default::default);
    let mut cache = match tokio::time::timeout_at(source_deadline, cache.lock()).await {
        Ok(cache) if Deadline::now() < source_deadline => cache,
        _ => {
            sender.send_modify(|report| {
                report
                    .progress
                    .record(Source::Queue, State::Timeout, queued.elapsed())
            });
            return;
        }
    };
    let saved = cache
        .retry
        .take()
        .filter(|s| retry.is_some_and(|r| s.matches(&key, r)));
    let checks = Checks {
        sender,
        deadline: source_deadline,
        retry: saved.as_ref().and(retry).map(|r| r.source),
    };
    sender.send_modify(|report| {
        if let Some(previous) = &saved {
            report.progress.stages.clone_from(&previous.stages);
            report.progress.stages.remove(&Source::Preview);
            report.progress.stages.remove(&Source::Settings);
        }
        report
            .progress
            .record(Source::Queue, State::Ready, queued.elapsed());
        if let Some(inventory) = cache.fresh(&key) {
            report.progress.show(&inventory, true);
            Source::Queue.log("cached", queued.elapsed());
        }
    });
    if let Some(source) = checks.retry {
        source.log("retry", Duration::ZERO);
    }
    // A refresh always invalidates the previous positive cache before waiting.
    // Preserve the original Apple bindings until they can be compared.
    let _ = cache.begin(&key, InventoryQuery::Refresh);
    // Repeated retries cannot extend the lifetime of earlier observations.
    let observed = saved.as_ref().map_or_else(Instant::now, |s| s.at);
    let (previous, acceleration) = saved
        .map(|s| (s.devices, s.acceleration))
        .unwrap_or_default();
    let (devices, automatic) = tokio::join!(
        checks.devices(paths, previous),
        checks.read(Source::Colmap, acceleration, async {
            let status = health::inventory_acceleration(paths, refresh || retry.is_some()).await;
            match status.reason_code {
                AccelerationReasonCode::ProbeTimeout => Err(State::Timeout),
                AccelerationReasonCode::ColmapUnavailable
                | AccelerationReasonCode::ProbeFailed
                | AccelerationReasonCode::RequirementsUnavailable => Err(State::Failed),
                _ if status.detection_state == GpuDetectionState::TemporarilyUnavailable => {
                    Err(State::Failed)
                }
                _ => Ok(Some(status)),
            }
        }),
    );
    let started = Instant::now();
    sender.send_modify(|report| {
        report
            .progress
            .record(Source::Preview, State::Checking, Duration::ZERO)
    });
    let inventory = devices.inventory(automatic.as_ref());
    let mut progress = sender.borrow().progress.clone();
    progress.partial = None;
    if key != inventory_key(paths) || Deadline::now() >= deadline {
        let state = if Deadline::now() >= deadline {
            State::Timeout
        } else {
            State::Failed
        };
        progress.record(Source::Preview, state, started.elapsed());
        progress.names.clear();
        cache.ready = None;
        sender.send_modify(|report| report.progress = progress);
        return;
    }
    let state = if inventory.devices.is_empty() {
        if progress.stages.get(&Source::Brush) == Some(&State::Ready)
            && !progress
                .stages
                .get(&Source::System)
                .is_some_and(|s| s.retryable())
        {
            State::Unconfirmed
        } else {
            State::Skipped
        }
    } else if automatic.is_none() {
        State::Skipped
    } else {
        State::Ready
    };
    let mut accelerations = automatic
        .as_ref()
        .map(|status| accelerations_for_inventory(&inventory, status))
        .unwrap_or_default();
    if [Source::Nvidia, Source::Cuda].iter().any(|source| {
        progress
            .stages
            .get(source)
            .is_some_and(|state| state.retryable())
    }) {
        // Missing CUDA evidence is not a confirmed CPU-only device.
        for device in inventory.devices.iter().filter(|d| d.vendor == "NVIDIA") {
            accelerations.remove(&device.local_device_id);
        }
    }
    progress.record(Source::Preview, state, started.elapsed());
    cache.invalidate_changed_bindings(&inventory);
    // Apple keeps the old binding through the comparison above. Do not
    // leave it usable after an empty or unconfirmed replacement inventory.
    cache.ready = None;
    if checks.retry.is_none() && !progress.stages.values().any(|s| s.retryable()) {
        if cache
            .finish(paths, key.clone(), Ok(inventory.clone()))
            .is_err()
            && !inventory.devices.is_empty()
        {
            progress.record(Source::Preview, State::Failed, started.elapsed());
            progress.names.clear();
            sender.send_modify(|report| report.progress = progress);
            return;
        }
    }
    cache.retry = Some(RetrySnapshot {
        key,
        at: observed,
        attempt: progress.attempt,
        stages: progress.stages.clone(),
        devices,
        acceleration: automatic,
    });
    sender.send_modify(|report| {
        report.progress = progress;
        report.inventory = (!inventory.devices.is_empty()).then_some(inventory);
        report.accelerations = accelerations;
    });
}
