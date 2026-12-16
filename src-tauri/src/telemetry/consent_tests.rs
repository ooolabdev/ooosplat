//! One-shot stops on a single recording service. No global hooks or timed races.
use super::*;
use crate::telemetry::{TelemetryInputType, TelemetryQuality};
use std::{
    fs,
    path::Path,
    task::{Context, Waker},
};
use tokio::{sync::oneshot, time::timeout};

const DEADLINE: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Point {
    AfterClose,
    BeforeOpen,
    BeforeDispatch,
    DailyDelivered,
}

type Resume = oneshot::Sender<()>;

#[derive(Default)]
pub(super) struct Hooks {
    stop: std::sync::Mutex<Option<(Point, oneshot::Sender<Resume>)>>,
    pub(super) day: std::sync::OnceLock<NaiveDate>,
}

impl Hooks {
    fn arm(&self, point: Point) -> impl Future<Output = Resume> {
        let (entered, waiting) = oneshot::channel();
        assert!(self
            .stop
            .lock()
            .unwrap()
            .replace((point, entered))
            .is_none());
        async move { timeout(DEADLINE, waiting).await.unwrap().unwrap() }
    }

    pub(super) async fn reach(&self, point: Point) {
        let signal = self
            .stop
            .lock()
            .unwrap()
            .take_if(|(target, _)| *target == point);
        if let Some((_, entered)) = signal {
            let (resume, paused) = oneshot::channel();
            entered.send(resume).unwrap();
            timeout(DEADLINE, paused).await.unwrap().unwrap();
        }
    }
}

fn setting(
    service: &TelemetryService,
    enabled: bool,
) -> tokio::task::JoinHandle<TelemetryPreferences> {
    let service = service.clone();
    tokio::spawn(async move { service.set_consent(enabled).await.unwrap() })
}

// Each detached track/heartbeat owns a service clone until its final write.
// Keep the explicitly paused calls alive while draining all the others.
async fn drain_except(service: &TelemetryService, paused: usize) {
    timeout(DEADLINE, async {
        while Arc::strong_count(&service.state) > 1 + paused {
            tokio::task::yield_now().await;
        }
        assert_eq!(Arc::strong_count(&service.state), 1 + paused);
    })
    .await
    .unwrap();
}

fn event() -> TelemetryEvent {
    TelemetryEvent::GenerationStarted {
        quality_preset: TelemetryQuality::Balanced,
        input_type: TelemetryInputType::Video,
    }
}

fn saved(path: &Path) -> TelemetryConfig {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

async fn check_reload(path: &Path, enabled: bool) {
    let config = saved(path);
    assert_eq!(config.analytics_enabled, enabled);
    let (reloaded, events) = TelemetryService::recording(path.to_owned());
    let preferences = reloaded.preferences().await.unwrap();
    assert_eq!(preferences.analytics_enabled, enabled);
    assert!(preferences.settings_error.is_none());
    let day = config
        .last_heartbeat_date
        .unwrap_or_else(|| Local::now().date_naive());
    reloaded.daily_active_on(day.succ_opt().unwrap()).await;
    assert_eq!(events.lock().unwrap().len(), usize::from(enabled));
    assert_eq!(saved(path).install_id, config.install_id);
}

#[tokio::test]
async fn ordered_enable_then_disable_stays_disabled_after_reload() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("telemetry.json");
    let (service, events) = TelemetryService::recording(path.clone());
    assert!(service.set_consent(true).await.unwrap().analytics_enabled);
    drain_except(&service, 0).await;
    assert_eq!(events.lock().unwrap().len(), 1);
    assert!(!service.set_consent(false).await.unwrap().analytics_enabled);
    assert!(!service.preferences().await.unwrap().analytics_enabled);
    assert!(service.consent_gate.open_epoch().is_none());
    check_reload(&path, false).await;
}

async fn late_setting(newer_enabled: bool) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("telemetry.json");
    let (service, events) = TelemetryService::recording(path.clone());
    if newer_enabled {
        service.set_consent(false).await.unwrap();
    }
    let stopped = service.hooks.arm(Point::AfterClose);
    let older = setting(&service, !newer_enabled);
    let resume = stopped.await;
    let newer = service.set_consent(newer_enabled).await.unwrap();
    assert_eq!(newer.analytics_enabled, newer_enabled);
    assert!(newer.settings_error.is_none());
    drain_except(&service, 1).await;
    let committed = fs::read(&path).unwrap();
    resume.send(()).unwrap();
    let late = older.await.unwrap();
    assert_eq!(late.analytics_enabled, newer_enabled);
    assert!(late.settings_error.is_none());
    drain_except(&service, 0).await;
    assert_eq!(
        service.preferences().await.unwrap().analytics_enabled,
        newer_enabled
    );
    assert_eq!(service.consent_gate.open_epoch().is_some(), newer_enabled);
    assert_eq!(events.lock().unwrap().len(), usize::from(newer_enabled));
    assert_eq!(fs::read(&path).unwrap(), committed);
    check_reload(&path, newer_enabled).await;
}

#[tokio::test]
async fn late_enable_cannot_overwrite_a_committed_disable() {
    late_setting(false).await;
}

#[tokio::test]
async fn late_disable_cannot_overwrite_a_committed_enable() {
    late_setting(true).await;
}

#[tokio::test]
async fn newer_save_failure_supersedes_late_settings_until_explicit_recovery() {
    for enabling in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("telemetry.json");
        let (service, events) = TelemetryService::recording(path.clone());
        service.preferences().await.unwrap();
        if enabling {
            service.set_consent(false).await.unwrap();
        }
        let original = fs::read(&path).unwrap();
        let id = saved(&path).install_id;
        let stopped = service.hooks.arm(Point::AfterClose);
        let older = setting(&service, !enabling);
        let resume = stopped.await;

        // The cached config can be read, but the actual atomic save must fail.
        let backup = directory.path().join("backup");
        fs::rename(&path, &backup).unwrap();
        fs::create_dir(&path).unwrap();
        fs::write(path.join("keep"), b"occupied").unwrap();
        let failed = service.set_consent(enabling).await.unwrap();
        assert!(!failed.analytics_enabled);
        assert!(failed.settings_error.is_some());
        fs::rename(&path, directory.path().join("blocked")).unwrap();
        fs::rename(&backup, &path).unwrap();

        // Restoring the path must not let the stale action clear this error.
        resume.send(()).unwrap();
        let late = older.await.unwrap();
        assert!(!late.analytics_enabled);
        assert_eq!(late.settings_error, failed.settings_error);
        assert_eq!(
            service.preferences().await.unwrap().settings_error,
            failed.settings_error
        );
        service.track(event());
        service.spawn_daily_active();
        drain_except(&service, 0).await;
        assert!(events.lock().unwrap().is_empty());
        assert_eq!(fs::read(&path).unwrap(), original);

        let enabled = service.set_consent(true).await.unwrap();
        assert!(enabled.analytics_enabled && enabled.settings_error.is_none());
        drain_except(&service, 0).await;
        assert_eq!(events.lock().unwrap().len(), 1);
        assert_eq!(saved(&path).install_id, id);
        check_reload(&path, true).await;
    }
}

#[tokio::test]
async fn revoke_before_open_keeps_dispatch_closed_while_waiting_for_the_lock() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("telemetry.json");
    let (service, events) = TelemetryService::recording(path.clone());
    let saved_enable = service.hooks.arm(Point::BeforeOpen);
    let enable = setting(&service, true);
    let finish_enable = saved_enable.await;
    let closed = service.hooks.arm(Point::AfterClose);
    let disable = setting(&service, false);
    let finish_disable = closed.await;
    finish_enable.send(()).unwrap();
    assert!(!enable.await.unwrap().analytics_enabled);
    assert!(service.consent_gate.open_epoch().is_none());
    assert!(!service.preferences().await.unwrap().analytics_enabled);
    service.track(event());
    service.spawn_daily_active();
    drain_except(&service, 1).await;
    assert!(events.lock().unwrap().is_empty());
    finish_disable.send(()).unwrap();
    assert!(!disable.await.unwrap().analytics_enabled);
    assert!(saved(&path).last_heartbeat_date.is_none());
    check_reload(&path, false).await;
}

#[tokio::test]
async fn pending_enable_cannot_admit_events_or_heartbeats_from_its_closed_interval() {
    let directory = tempfile::tempdir().unwrap();
    let (service, events) = TelemetryService::recording(directory.path().join("telemetry.json"));
    let stopped = service.hooks.arm(Point::BeforeOpen);
    let enable = setting(&service, true);
    let resume = stopped.await;
    // Both calls must be rejected synchronously. Queued work could otherwise
    // wait on the held settings lock and see this very same epoch open.
    assert!(service.consent_gate.open_epoch().is_none());
    service.track(event());
    service.spawn_daily_active();
    assert_eq!(Arc::strong_count(&service.state), 2);
    resume.send(()).unwrap();
    assert!(enable.await.unwrap().analytics_enabled);
    drain_except(&service, 0).await;
    let recorded = events.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0]["event"], "daily_active");
}

#[tokio::test]
async fn prepared_track_is_rejected_after_revoke_and_reenable() {
    let directory = tempfile::tempdir().unwrap();
    let (service, events) = TelemetryService::recording(directory.path().join("telemetry.json"));
    let stopped = service.hooks.arm(Point::BeforeDispatch);
    service.track(event());
    let resume = stopped.await;
    // The config and epoch checks have already accepted this payload. Only
    // the final check at the recording sink can still reject it.
    assert!(events.lock().unwrap().is_empty());
    assert!(!service.set_consent(false).await.unwrap().analytics_enabled);
    assert!(service.set_consent(true).await.unwrap().analytics_enabled);
    drain_except(&service, 1).await;
    resume.send(()).unwrap();
    drain_except(&service, 0).await;
    assert_eq!(events.lock().unwrap().len(), 1);
    assert_eq!(events.lock().unwrap()[0]["event"], "daily_active");
    service.track(event());
    drain_except(&service, 0).await;
    assert_eq!(events.lock().unwrap()[1]["event"], "generation_started");
}

#[test]
fn http_handoff_guards_the_first_poll_and_releases_before_the_response() {
    let gate = ConsentGate::default();
    let epoch = gate.open_epoch().unwrap();
    let mut first = true;
    // Poll the actual handoff with a pending client substitute, without I/O.
    let request = poll_fn(|_| {
        if std::mem::take(&mut first) {
            assert!(matches!(
                gate.handoff.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            ));
            assert!(gate.accepts(epoch));
            Poll::Pending
        } else {
            assert!(gate.handoff.try_lock().is_ok());
            assert!(!gate.accepts(epoch));
            Poll::Ready(true)
        }
    });
    let mut sending = std::pin::pin!(gate.start_http(epoch, request));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(sending.as_mut().poll(&mut cx).is_pending());
    assert!(gate.handoff.try_lock().is_ok());
    gate.close();
    // The client already took this request. Its response may still arrive.
    assert_eq!(sending.as_mut().poll(&mut cx), Poll::Ready(true));
}

#[tokio::test]
async fn reauthorization_does_not_start_a_stale_http_or_debug_delivery() {
    let gate = ConsentGate::default();
    let old = gate.open_epoch().unwrap();
    gate.close();
    let newer = gate.close();
    gate.open_if_current(newer);
    assert!(gate.accepts(newer));
    assert!(
        !gate
            .start_http(old, async { panic!("the stale request was polled") })
            .await
    );
    assert!(
        !Delivery::Debug
            .deliver(serde_json::Value::Null, &gate, old)
            .await
    );
}

async fn late_heartbeat(point: Point, delivered: usize) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("telemetry.json");
    let (service, events) = TelemetryService::recording(path.clone());
    let day = NaiveDate::from_ymd_opt(2026, 12, 16).unwrap();
    service.hooks.day.set(day).unwrap();
    let stopped = service.hooks.arm(point);
    service.spawn_daily_active();
    let resume = stopped.await;
    assert_eq!(events.lock().unwrap().len(), delivered);
    assert!(!service.set_consent(false).await.unwrap().analytics_enabled);
    assert!(service.set_consent(true).await.unwrap().analytics_enabled);
    // The automatic heartbeat sees the previous one still in flight.
    drain_except(&service, 1).await;
    let committed = fs::read(&path).unwrap();
    resume.send(()).unwrap();
    drain_except(&service, 0).await;
    assert_eq!(events.lock().unwrap().len(), delivered);
    assert_eq!(fs::read(&path).unwrap(), committed);
    assert!(saved(&path).last_heartbeat_date.is_none());
    assert!(saved(&path).last_heartbeat_app_version.is_none());
    assert!(!service.state.lock().await.heartbeat_in_flight);
    // A successful late delivery still occupies today's slot in memory.
    // An unsent event leaves the slot available to the new grant.
    service.spawn_daily_active();
    drain_except(&service, 0).await;
    assert_eq!(events.lock().unwrap().len(), 1);
    if delivered == 1 {
        assert_eq!(fs::read(&path).unwrap(), committed);
    }
    assert!(!service.set_consent(false).await.unwrap().analytics_enabled);
    assert!(service.set_consent(true).await.unwrap().analytics_enabled);
    drain_except(&service, 0).await;
    assert_eq!(events.lock().unwrap().len(), 1);
    assert_eq!(
        saved(&path).last_heartbeat_date,
        (delivered == 0).then_some(day)
    );
    let tomorrow = day.succ_opt().unwrap();
    service.daily_active_on(tomorrow).await;
    service.daily_active_on(tomorrow).await;
    assert_eq!(events.lock().unwrap().len(), 2);
    assert_eq!(saved(&path).last_heartbeat_date, Some(tomorrow));
}

#[tokio::test]
async fn prepared_daily_active_is_rejected_after_revoke_and_reenable() {
    late_heartbeat(Point::BeforeDispatch, 0).await;
}

#[tokio::test]
async fn delivered_daily_active_cannot_write_a_late_receipt_after_reauthorization() {
    late_heartbeat(Point::DailyDelivered, 1).await;
}

#[tokio::test]
async fn failed_daily_active_does_not_consume_the_day() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("telemetry.json");
    let (service, events) = TelemetryService::recording(path.clone());
    let mut offline = service.clone();
    offline.delivery = Delivery::Disabled;
    let day = NaiveDate::from_ymd_opt(2026, 12, 16).unwrap();
    offline.daily_active_on(day).await;
    assert!(saved(&path).last_heartbeat_date.is_none());
    assert!(service.state.lock().await.last_delivered_day.is_none());
    service.daily_active_on(day).await;
    service.daily_active_on(day).await;
    assert_eq!(events.lock().unwrap().len(), 1);
    assert_eq!(saved(&path).last_heartbeat_date, Some(day));
}
