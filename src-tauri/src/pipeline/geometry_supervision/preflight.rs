//! Inactivity watchdog for one owned auxiliary operation. Progress affects
//! liveness only; native evidence and file receipts still decide admission.
use super::*;
use crate::auxiliary_log::record;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::{sync::watch, time::Instant as Clock};

const IDLE: Duration = Duration::from_secs(60);
// A production batch can spend minutes validating large inputs, sorting
// votes or sealing outputs between progress reports. No total deadline.
const METAL_IDLE: Duration = Duration::from_secs(300);

pub(in crate::pipeline) enum MetalWork {
    Inference(Arc<inference::Request>),
    Geometry {
        job: String,
        votes: bool,
        views: u64,
        total: u64,
    },
}

impl MetalWork {
    fn observe(&self, progress: &Progress, update: &ProcessUpdate) {
        let ProcessUpdate::Line {
            stream: ProcessStream::Stdout,
            line,
        } = update
        else {
            return;
        };
        match self {
            Self::Inference(request) => {
                let inference::ModelRequest::Moge2 { images, normals } = &request.model;
                let Some(n) = inference_image_progress(line, &request.job_id, images.len() as u64)
                else {
                    return;
                };
                let image = &images[n as usize - 1];
                if let Ok(key) = inference::image_identity(request, image, *normals) {
                    if serde_json::from_str::<serde_json::Value>(line)
                        .is_ok_and(|m| m["mapIdentity"] == key)
                    {
                        progress.advance(1, n, "moge_image");
                    }
                }
            }
            Self::Geometry {
                job,
                votes,
                views,
                total,
            } => {
                if let Some(msg) = GeometryMessage::parse(line).filter(|m| m.job_id == job) {
                    progress.geometry_step(
                        *votes,
                        *views,
                        *total,
                        msg.current,
                        msg.total,
                        msg.stage,
                    );
                }
            }
        }
    }
}

// Box the process before either await or the watchdog takes ownership. Both
// branches contribute to the size of run_worker, even on non-Metal hosts.
fn worker_process<'a>(
    process: &'a ProcessManager,
    spec: ProcessSpec,
    environment: &'a [(std::ffi::OsString, std::ffi::OsString)],
) -> impl std::future::Future<Output = Result<crate::process::ProcessOutput>> + 'a {
    Box::pin(process.run_with_environment(spec, environment))
}

/// None means the owned worker stalled and was reaped. Its output is never
/// eligible for publication, even if it raced the stop and returned success.
pub(in crate::pipeline) async fn run_worker(
    process: &ProcessManager,
    mut spec: ProcessSpec,
    environment: &[(std::ffi::OsString, std::ffi::OsString)],
    metal: Option<MetalWork>,
) -> Result<Option<crate::process::ProcessOutput>> {
    let process = process.clone().with_output_capture_limit(64 * 1024);
    let Some(work) = metal else {
        return worker_process(&process, spec, environment).await.map(Some);
    };
    let child = process.watched_worker();
    let progress = Progress::runtime(match &work {
        MetalWork::Inference(_) => "metal_inference",
        MetalWork::Geometry { votes: false, .. } => "metal_free_space",
        MetalWork::Geometry { votes: true, .. } => "metal_votes",
    });
    let monitor = progress.clone();
    let inner = spec.observer.take();
    spec.observer = Some(Arc::new(move |update| {
        work.observe(&monitor, &update);
        if let Some(inner) = &inner {
            inner(update);
        }
    }));
    progress
        .run_owned(&process, &child, worker_process(&child, spec, environment))
        .await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeometryMessage<'a> {
    version: u32,
    event: &'a str,
    job_id: &'a str,
    current: u64,
    total: u64,
    stage: Option<&'a str>,
}

impl<'a> GeometryMessage<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        if line.len() > 4096 {
            return None;
        }
        let msg: Self = serde_json::from_str(line).ok()?;
        (msg.version == inference::geometry_job::VERSION
            && matches!(
                (msg.event, msg.stage),
                ("geometryActivity", Some(_)) | ("geometryProgress", None)
            ))
        .then_some(msg)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stop {
    Cancelled,
    Stalled,
}

#[derive(Clone, Copy)]
struct Step {
    at: Clock,
    order: (u8, u64),
    stage: &'static str,
}

#[derive(Clone)]
pub(super) struct Progress {
    step: watch::Sender<Step>,
    idle: Duration,
    image: Arc<OnceLock<()>>,
}

impl Progress {
    fn runtime(stage: &'static str) -> Self {
        Self {
            idle: METAL_IDLE,
            ..Self::new(stage)
        }
    }

    async fn run_owned<T>(
        &self,
        parent: &ProcessManager,
        child: &ProcessManager,
        work: impl std::future::Future<Output = Result<T>>,
    ) -> Result<Option<T>> {
        let mut drained = None;
        let stop = self.run(child, async { drained = Some(work.await) }).await;
        // The parent may have been cancelled during a stall's child cleanup.
        geometry::cancelled(&parent.child_token())?;
        match (stop, drained) {
            (Err(Stop::Cancelled), _) => Err(SplatError::Cancelled),
            (Err(Stop::Stalled), None | Some(Err(SplatError::Cancelled))) => Ok(None),
            (_, Some(Err(error))) => Err(error),
            // The last poll itself may cross the deadline before the timer
            // can be polled again. Never consume such a late success.
            (Ok(()), Some(Ok(value))) if self.step.borrow().at.elapsed() < self.idle => {
                Ok(Some(value))
            }
            (_, Some(Ok(_))) => Ok(None),
            (Ok(()), None) => unreachable!("completed worker always has a result"),
        }
    }

    pub(super) fn new(stage: &'static str) -> Self {
        Self {
            step: watch::channel(Step {
                at: Clock::now(),
                order: (0, 0),
                stage,
            })
            .0,
            idle: IDLE,
            image: Arc::default(),
        }
    }

    pub(super) fn advance(&self, phase: u8, current: u64, stage: &'static str) {
        self.step.send_if_modified(|last| {
            let at = Clock::now();
            if (phase, current) <= last.order || at >= last.at + self.idle {
                return false;
            }
            if self.idle == IDLE || phase != last.order.0 {
                record(stage, "advanced", at - last.at);
            }
            *last = Step {
                at,
                order: (phase, current),
                stage,
            };
            true
        });
    }

    pub(super) async fn run<T>(
        &self,
        child: &ProcessManager,
        work: impl std::future::Future<Output = T>,
    ) -> std::result::Result<T, Stop> {
        let cancel = child.child_token();
        if cancel.is_cancelled() {
            record(self.step.borrow().stage, "cancelled", Duration::ZERO);
            return Err(Stop::Cancelled);
        }
        let start = Clock::now();
        let mut steps = self.step.subscribe();
        let operation = steps.borrow().stage;
        let polled = AtomicBool::new(false);
        let work = async {
            polled.store(true, Ordering::Relaxed);
            work.await
        };
        tokio::pin!(work);
        let reason = loop {
            let step = *steps.borrow_and_update();
            if cancel.is_cancelled() {
                break Stop::Cancelled;
            }
            if step.at.elapsed() >= self.idle {
                if steps.has_changed().unwrap_or(false) {
                    continue;
                }
                break Stop::Stalled;
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break Stop::Cancelled,
                _ = steps.changed() => continue,
                _ = tokio::time::sleep_until(step.at + self.idle) => {
                    if steps.has_changed().unwrap_or(false) { continue; }
                    break Stop::Stalled;
                }
                result = &mut work => {
                    if cancel.is_cancelled() {
                        record(operation, "cancelled", start.elapsed());
                        return Err(Stop::Cancelled);
                    }
                    record(operation, "returned", start.elapsed());
                    return Ok(result);
                }
            }
        };
        // ProcessManager owns the process tree and both pipe readers. Never
        // drop its future on a timeout or let a CPU rescue race their cleanup.
        let last = *self.step.borrow();
        record(
            last.stage,
            if reason == Stop::Cancelled {
                "cancelled"
            } else {
                "stalled"
            },
            last.at.elapsed(),
        );
        let reaping = Clock::now();
        child.cancel();
        if polled.load(Ordering::Relaxed) {
            let _ = work.await;
            record(operation, "reaped", reaping.elapsed());
        }
        Err(reason)
    }

    pub(super) fn image_completed(&self) -> bool {
        self.image.get().is_some()
    }

    // Installed as the inner observer of Evidence::observer: a backend event
    // reaches this point only after device, job, and dispatch checks pass.
    pub(super) fn model_observer(&self, job: String, gpu: bool) -> ProcessObserver {
        let progress = self.clone();
        let session = OnceLock::new();
        let prediction = OnceLock::new();
        Arc::new(move |event| {
            let ProcessUpdate::Line { stream, line } = event else {
                return;
            };
            match stream {
                ProcessStream::Stderr => {
                    // A single model is loaded in this isolated child. This
                    // gives no credit towards device or output verification.
                    if let Some(ms) = milliseconds(&line, "moge_session_ms=") {
                        if session.set(()).is_ok() {
                            record("moge_session", "measured", ms);
                            if prediction.get().is_none() && !progress.image_completed() {
                                progress.advance(1, 0, "moge_loaded");
                            }
                        }
                    } else if let Some(ms) = milliseconds(&line, "moge_prediction_ms=") {
                        if prediction.set(()).is_ok() {
                            record("moge_prediction", "measured", ms);
                        }
                    }
                }
                ProcessStream::Stdout => {
                    if gpu
                        && line.len() <= 4096
                        && line.contains("backendVerified")
                        && serde_json::from_str::<serde_json::Value>(&line).is_ok_and(|m| {
                            m["event"] == "backendVerified"
                                && m["jobId"] == job
                                && m["version"] == inference::PROTOCOL_VERSION
                        })
                    {
                        progress.advance(2, 0, "moge_dispatch");
                    } else if inference_image_progress(&line, &job, 1) == Some(1) {
                        // On native platforms the dispatch can still be waiting
                        // for its independent stderr adapter observation.
                        let dispatched = progress.step.borrow().order.0 >= 2;
                        if gpu && !dispatched && NativePlatform::current().is_none() {
                            return;
                        }
                        if progress.image.set(()).is_ok() && (!gpu || dispatched) {
                            progress.advance(3, 1, "moge_image");
                        }
                    }
                }
            }
        })
    }

    pub(super) fn geometry(&self, votes: bool, current: u64, total: u64, stage: Option<&str>) {
        // The isolated fixture has four views and 128 input vertices. Do not
        // extend the timeout for arbitrary worker-supplied counters or names.
        self.geometry_step(votes, 4, 128, current, total, stage);
    }

    fn geometry_step(
        &self,
        votes: bool,
        views: u64,
        vertices: u64,
        current: u64,
        total: u64,
        stage: Option<&str>,
    ) {
        let (phase, expected, label) = match (votes, stage) {
            (false, Some("stage_free_space_views")) => (1, views, "free_space_views"),
            (false, Some("rank_free_space_candidates")) => (2, views, "free_space_candidates"),
            (false, None) => (3, views, "free_space"),
            (true, Some("group_gaussians")) => (4, 1, "vote_groups"),
            (true, Some("stage_vote_views")) => (5, views, "vote_views"),
            (true, None) if current < total => (6, vertices, "votes"),
            (true, Some("verify_omitted_surfaces")) => (7, views, "vote_verification"),
            (true, None) => (8, vertices, "votes_complete"),
            _ => return,
        };
        if total == expected && current <= total && (stage.is_some() || current > 0) {
            self.advance(phase, current, label);
        }
    }

    pub(super) fn geometry_line(&self, line: &str, free: &str, votes: &str) {
        let Some(msg) = GeometryMessage::parse(line) else {
            return;
        };
        if (msg.job_id != free && msg.job_id != votes)
            || (msg.job_id == votes && self.step.borrow().order < (3, 4))
        {
            return;
        }
        self.geometry(msg.job_id == votes, msg.current, msg.total, msg.stage);
    }
}

fn milliseconds(line: &str, prefix: &str) -> Option<Duration> {
    let value = line.strip_prefix(prefix)?;
    if value.len() > 20 || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok().map(Duration::from_millis)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn stdout(line: String) -> ProcessUpdate {
        ProcessUpdate::Line {
            stream: ProcessStream::Stdout,
            line,
        }
    }

    #[test]
    fn worker_watchdog_does_not_embed_the_process_future() {
        use std::mem::size_of_val;
        let process = ProcessManager::new();
        let spec = || ProcessSpec {
            executable: PathBuf::new(),
            args: vec![],
            working_directory: None,
            log_path: None,
            observer: None,
        };
        // Construct the real futures without polling or launching a worker.
        let raw = size_of_val(&process.run_with_environment(spec(), &[]));
        let wrapped = size_of_val(&run_worker(&process, spec(), &[], None));
        assert!(wrapped < raw, "worker {wrapped} bytes, process {raw} bytes");
    }

    #[tokio::test]
    async fn metal_stall_reaps_before_isolation_and_preserves_cancellation_and_io() {
        for race in ["returned", "cancelled", "io", "user_during_cleanup"] {
            let parent = ProcessManager::new();
            let child = parent.watched_worker();
            let token = child.child_token();
            let p = Progress::runtime("metal");
            assert!(p.idle > IDLE);
            let mut reaped = false;
            let work = async {
                // Multiple intervals of useful work have no total deadline.
                for n in 1..=3 {
                    p.step.send_modify(|step| step.at -= METAL_IDLE - IDLE);
                    p.advance(1, n, "moge_image");
                    tokio::task::yield_now().await;
                    assert!(!token.is_cancelled());
                }
                p.step.send_modify(|step| step.at -= METAL_IDLE);
                p.advance(1, 4, "moge_image");
                token.cancelled().await;
                tokio::task::yield_now().await;
                reaped = true;
                if race == "user_during_cleanup" {
                    parent.cancel();
                }
                match race {
                    "returned" => Ok("late output"),
                    "cancelled" => Err(SplatError::Cancelled),
                    _ => Err(SplatError::Io(std::io::ErrorKind::PermissionDenied.into())),
                }
            };
            let result =
                tokio::time::timeout(Duration::from_secs(3), p.run_owned(&parent, &child, work))
                    .await
                    .unwrap();
            assert!(reaped && token.is_cancelled());
            assert_eq!(p.step.borrow().order, (1, 3));
            match race {
                "user_during_cleanup" => assert!(matches!(result, Err(SplatError::Cancelled))),
                "io" => assert!(matches!(result, Err(SplatError::Io(_)))),
                _ => assert_eq!(result.unwrap(), None),
            }
            assert_eq!(
                parent.child_token().is_cancelled(),
                race == "user_during_cleanup"
            );
        }
        let parent = ProcessManager::new();
        let child = parent.watched_worker();
        let p = Progress::runtime("metal");
        assert_eq!(
            p.run_owned(&parent, &child, async { Ok(42) })
                .await
                .unwrap(),
            Some(42)
        );
        p.step.send_modify(|s| s.at -= METAL_IDLE);
        parent.cancel();
        let work = std::future::poll_fn(|_| panic!("already cancelled"));
        assert!(matches!(
            p.run_owned::<()>(&parent, &child, work).await,
            Err(SplatError::Cancelled)
        ));
    }

    #[tokio::test]
    async fn metal_last_poll_deadline_discards_success_but_preserves_io_and_user_stop() {
        for action in ["success", "io", "cancel"] {
            let parent = ProcessManager::new();
            let child = parent.watched_worker();
            let p = Progress::runtime("metal");
            let result = p
                .run_owned(&parent, &child, async {
                    p.step.send_modify(|s| s.at -= METAL_IDLE);
                    if action == "cancel" {
                        parent.cancel();
                    }
                    if action == "success" {
                        Ok("late")
                    } else {
                        Err(SplatError::Io(std::io::ErrorKind::PermissionDenied.into()))
                    }
                })
                .await;
            match action {
                "success" => assert_eq!(result.unwrap(), None),
                "io" => assert!(
                    matches!(result, Err(SplatError::Io(e)) if e.kind() == std::io::ErrorKind::PermissionDenied)
                ),
                _ => assert!(matches!(result, Err(SplatError::Cancelled))),
            }
        }
    }

    #[test]
    fn metal_model_progress_is_bound_to_the_requested_image() {
        use inference::{ImageInput, ModelRequest, Pinhole};
        let image = ImageInput {
            name: "frame.png".into(),
            sha256: "a".repeat(64),
            camera: Pinhole {
                width: 2,
                height: 1,
                fx: 2.,
                fy: 2.,
                cx: 1.,
                cy: 0.5,
            },
        };
        let request = inference::Request {
            version: inference::PROTOCOL_VERSION,
            job_id: "job".into(),
            resource_manifest: "manifest".into(),
            resource_sha256: "b".repeat(64),
            model_id: inference::MOGE2_MODEL_ID.into(),
            device: inference::Device::WebGpu { index: 0 },
            expected_adapter: Some("Apple".into()),
            webgpu_binding: None,
            input_root: "in".into(),
            output_root: "out".into(),
            model: ModelRequest::Moge2 {
                images: vec![image.clone()],
                normals: true,
            },
        };
        let key = inference::image_identity(&request, &image, true).unwrap();
        let work = MetalWork::Inference(Arc::new(request));
        let p = Progress::runtime("model");
        let event = json!({"version":inference::PROTOCOL_VERSION,"event":"imageComplete",
            "jobId":"job","total":1,"current":1,"mapIdentity":key});
        for (k, v) in [
            ("jobId", json!("old")),
            ("current", json!(2)),
            ("total", json!(3)),
            ("mapIdentity", json!("wrong")),
            ("event", json!("heartbeat")),
            ("version", json!(0)),
        ] {
            let mut bad = event.clone();
            bad[k] = v;
            work.observe(&p, &stdout(bad.to_string()));
        }
        work.observe(
            &p,
            &ProcessUpdate::Line {
                stream: ProcessStream::Stderr,
                line: event.to_string(),
            },
        );
        assert_eq!(p.step.borrow().order, (0, 0));
        work.observe(&p, &stdout(event.to_string()));
        assert_eq!(p.step.borrow().order, (1, 1));
        let at = p.step.borrow().at;
        work.observe(&p, &stdout(event.to_string()));
        assert_eq!(at, p.step.borrow().at);
    }

    #[test]
    fn metal_geometry_only_renews_for_forward_steps_of_the_running_operation() {
        let p = Progress::runtime("votes");
        let votes = MetalWork::Geometry {
            job: "id".into(),
            votes: true,
            views: 3,
            total: 4096,
        };
        let free = MetalWork::Geometry {
            job: "id".into(),
            votes: false,
            views: 5,
            total: 5,
        };
        let emit = |work: &MetalWork, id: &str, current, total, stage: Option<&str>| {
            let event = if stage.is_some() {
                "geometryActivity"
            } else {
                "geometryProgress"
            };
            work.observe(
                &p,
                &stdout(
                    json!({"event":event,"version":inference::geometry_job::VERSION,
                "jobId":id,"stage":stage,"current":current,"total":total})
                    .to_string(),
                ),
            );
        };
        emit(&free, "id", 1, 3, None);
        emit(&free, "id", 1, 5, Some("stage_vote_views"));
        emit(&free, "other", 1, 5, None);
        assert_eq!(p.step.borrow().order, (0, 0));
        emit(&free, "id", 1, 5, Some("stage_free_space_views"));
        emit(&free, "id", 5, 5, None);
        assert_eq!(p.step.borrow().order, (3, 5));
        emit(&votes, "id", 3, 5, Some("stage_vote_views"));
        emit(&votes, "id", 4097, 4096, None);
        emit(&votes, "id", 1, 3, Some("heartbeat"));
        assert_eq!(p.step.borrow().order, (3, 5));
        emit(&votes, "id", 3, 3, Some("stage_vote_views"));
        assert_eq!(p.step.borrow().order, (5, 3));
        emit(&votes, "id", 512, 4096, None);
        let at = p.step.borrow().at;
        emit(&votes, "id", 512, 4096, None);
        emit(&votes, "id", 256, 4096, None);
        emit(&votes, "id", 1, 5, Some("verify_omitted_surfaces"));
        assert_eq!(at, p.step.borrow().at);
        emit(&votes, "id", 1, 3, Some("verify_omitted_surfaces"));
        assert_eq!(p.step.borrow().order, (7, 1));
        emit(&votes, "id", 4096, 4096, None);
        assert_eq!(p.step.borrow().order, (8, 4096));
    }

    #[tokio::test]
    async fn slow_progress_has_no_total_deadline_and_a_stall_drains_before_rescue() {
        assert_eq!(IDLE, Duration::from_secs(60));
        let parent = ProcessManager::new();
        let gpu = parent.short_probe();
        let token = gpu.child_token();
        let progress = Progress::new("gpu");
        let mut drained = false;
        let work = async {
            // Age the last observed step, not the process or operating system
            // clock. Three slow phases can take well beyond a minute in total.
            for phase in 1..=3 {
                progress
                    .step
                    .send_modify(|s| s.at -= Duration::from_secs(35));
                tokio::task::yield_now().await;
                progress.advance(phase, 1, "next");
                tokio::task::yield_now().await;
                assert!(!token.is_cancelled());
            }
            progress.step.send_modify(|s| s.at -= IDLE);
            progress.advance(4, 1, "late");
            token.cancelled().await;
            tokio::task::yield_now().await;
            drained = true;
        };
        assert_eq!(progress.run(&gpu, work).await, Err(Stop::Stalled));
        assert!(drained && token.is_cancelled());
        assert_eq!(progress.step.borrow().order, (3, 1));
        assert!(!parent.child_token().is_cancelled());
        let cpu = Progress::new("cpu");
        let rescue = parent.short_probe();
        cpu.step.send_modify(|s| s.at -= Duration::from_secs(40));
        assert_eq!(cpu.run(&rescue, async { 42 }).await, Ok(42));
    }

    #[tokio::test]
    async fn cancellation_drains_the_active_child_and_never_polls_late_work() {
        let parent = ProcessManager::new();
        let child = parent.short_probe();
        let progress = Progress::new("check");
        let mut ended = false;
        let work = async {
            parent.cancel();
            tokio::task::yield_now().await;
            ended = true;
        };
        assert_eq!(progress.run(&child, work).await, Err(Stop::Cancelled));
        assert!(ended);
        assert_eq!(
            progress
                .run::<()>(&parent.short_probe(), async { panic!("late spawn") })
                .await,
            Err(Stop::Cancelled)
        );
    }

    #[test]
    fn only_ordered_native_events_of_the_current_probe_advance() {
        let progress = Progress::new("probe");
        let mut evidence = Evidence::for_probe(true);
        evidence.progress = Some(progress.clone());
        let device = inference::Device::WebGpu { index: 2 };
        let marker =
            |job: &str, stage: &str, phase: &str| {
                stdout(json!({
            "version": inference::PROTOCOL_VERSION, "jobId": job, "event": "probeNative",
            "device": device, "stage": stage, "phase": phase
        }).to_string())
            };
        for (idx, stage) in ["provider", "device", "session", "matMul"]
            .into_iter()
            .enumerate()
        {
            evidence.observe(&marker("mine", stage, "enter"), "mine", device, true);
            assert_eq!(progress.step.borrow().order, ((2 * idx + 1) as u8, 0));
            evidence.observe(&marker("mine", stage, "returned"), "mine", device, true);
            assert_eq!(progress.step.borrow().order, ((2 * idx + 2) as u8, 0));
        }
        for msg in [
            marker("foreign", "provider", "enter"),
            marker("mine", "session", "enter"),
            marker("mine", "provider", "returned"),
            stdout("heartbeat".into()),
        ] {
            let mut evidence = Evidence::for_probe(true);
            let clean = Progress::new("probe");
            evidence.progress = Some(clean.clone());
            evidence.observe(&msg, "mine", device, true);
            assert_eq!(clean.step.borrow().order, (0, 0));
        }
    }

    #[test]
    fn only_one_exact_session_marker_advances_and_prediction_is_diagnostic_only() {
        let p = Progress::new("cpu");
        let observer = p.model_observer("mine".into(), false);
        let stderr = |line: &str| {
            observer(ProcessUpdate::Line {
                stream: ProcessStream::Stderr,
                line: line.into(),
            })
        };
        for line in [
            "x moge_session_ms=1",
            "moge_session_ms=0ms",
            "moge_session_ms=-3",
            "moge_session_ms=+4",
            "moge_session_ms=18446744073709551616",
            "moge_session_ms=",
        ] {
            stderr(line);
        }
        observer(stdout("moge_session_ms=3".into()));
        assert_eq!(p.step.borrow().order, (0, 0));
        stderr("moge_session_ms=21000");
        assert_eq!(p.step.borrow().order, (1, 0));
        let start = p.step.borrow().at;
        stderr("moge_session_ms=22000");
        stderr("moge_prediction_ms=23000");
        stderr("moge_prediction_ms=24000");
        let image = |job: &str, total: u64| {
            stdout(json!({
            "version":inference::PROTOCOL_VERSION, "jobId":job, "event":"imageComplete","current":1,"total":total
        }).to_string())
        };
        observer(image("other", 1));
        observer(image("mine", 2));
        assert_eq!(p.step.borrow().at, start);
        assert!(!p.image_completed());
        observer(image("mine", 1));
        assert!(p.image_completed());
        assert_eq!(p.step.borrow().order, (3, 1));
        let last = p.step.borrow().at;
        observer(image("mine", 1));
        assert_eq!(p.step.borrow().at, last);
        let p = Progress::new("gpu");
        let observer = p.model_observer("mine".into(), true);
        for line in ["moge_prediction_ms=30", "moge_session_ms=31"] {
            observer(ProcessUpdate::Line {
                stream: ProcessStream::Stderr,
                line: line.into(),
            });
        }
        assert_eq!(p.step.borrow().order, (0, 0));
    }

    #[test]
    fn geometry_progress_requires_each_fixture_job_and_bounded_forward_counts() {
        let p = Progress::new("geometry");
        let emit = |job: &str, n: u64, total: u64, stage: Option<&str>| {
            let event = if stage.is_some() {
                "geometryActivity"
            } else {
                "geometryProgress"
            };
            p.geometry_line(
                &json!({"version":inference::geometry_job::VERSION,"jobId":job,"event":event,
                "current":n,"total":total,"stage":stage})
                .to_string(),
                "free",
                "votes",
            );
        };
        emit("other", 1, 4, None);
        emit("free", 1, 999, None);
        emit("free", 5, 4, None);
        emit("free", 1, 4, Some("heartbeat"));
        emit("votes", 128, 128, None);
        assert_eq!(p.step.borrow().order, (0, 0));
        emit("free", 1, 4, Some("stage_free_space_views"));
        emit("free", 2, 4, None);
        let at = p.step.borrow().at;
        emit("free", 2, 4, None);
        emit("free", 1, 4, None);
        emit("free", 3, 4, Some("stage_free_space_views"));
        assert_eq!(p.step.borrow().at, at);
        emit("free", 4, 4, None);
        emit("votes", 0, 1, Some("group_gaussians"));
        assert_eq!(p.step.borrow().order, (4, 0));
        emit("votes", 128, 128, None);
        assert_eq!(p.step.borrow().order, (8, 128));
    }
}
