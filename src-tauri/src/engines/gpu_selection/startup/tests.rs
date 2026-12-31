use super::*;

fn paths(root: &Path) -> EnginePaths {
    EnginePaths {
        root: root.into(),
        brush: root.join("brush"),
        colmap: root.join("colmap/bin/colmap"),
        ffmpeg: root.join("ffmpeg"),
        ffprobe: root.join("ffprobe"),
    }
}

#[test]
fn brush_empty_unsupported_and_broken_diagnostics_are_distinct() {
    assert!(matches!(
        parse_brush_probe("adapters []"),
        Err(BrushError::Empty)
    ));
    assert!(matches!(
        parse_brush_probe(
            r#"adapters [AdapterInfo { name: "Software", device_type: Cpu, backend: Vulkan }]"#
        ),
        Err(BrushError::Unsupported)
    ));
    for output in [
        "unexpected exit",
        "adapters [AdapterInfo {",
        "adapters [unknown]",
    ] {
        assert!(matches!(
            parse_brush_probe(output),
            Err(BrushError::Failed(_))
        ));
    }
}

#[test]
fn subscribers_share_one_live_generation_per_engine_and_never_replay_a_finished_one() {
    let root = tempfile::tempdir().unwrap();
    let paths = paths(root.path());
    let mut flights = Flights::default();
    let (first, leader) = flights.subscribe(inventory_key(&paths));
    let leader = leader.unwrap();
    let generation = first.borrow().progress.attempt;
    drop(first);
    let (second, next) = flights.subscribe(inventory_key(&paths));
    assert!(next.is_none());
    assert_eq!(second.borrow().progress.attempt, generation);
    leader.send_modify(|r| {
        r.progress
            .record(Source::System, State::Ready, Duration::ZERO)
    });
    assert_eq!(
        second.borrow().progress.stages[&Source::System],
        State::Ready
    );
    leader.send_modify(|r| r.finished = true);
    let (third, fresh) = flights.subscribe(inventory_key(&paths));
    let fresh = fresh.unwrap();
    assert_ne!(third.borrow().progress.attempt, generation);
    std::fs::write(&paths.brush, b"replacement").unwrap();
    let (changed, other) = flights.subscribe(inventory_key(&paths));
    assert!(other.is_some());
    assert_ne!(
        third.borrow().progress.attempt,
        changed.borrow().progress.attempt
    );
    drop(fresh);
    assert!(!changed.borrow().finished);
}

#[tokio::test]
async fn bounded_checks_publish_early_results_and_drop_only_the_stalled_probe() {
    let (tx, rx) = watch::channel(Report::default());
    let checks = Checks {
        sender: &tx,
        deadline: Deadline::now() + Duration::from_millis(25),
        retry: None,
    };
    let (guard, mut dropped) = tokio::sync::oneshot::channel::<()>();
    let stalled = checks.read(Source::Colmap, 0_u32, async move {
        let _guard = guard;
        std::future::pending().await
    });
    let early = async {
        let count = checks.read(Source::Brush, 0, async { Ok(2) }).await;
        assert_eq!(rx.borrow().progress.stages[&Source::Brush], State::Ready);
        assert_eq!(
            rx.borrow().progress.stages[&Source::Colmap],
            State::Checking
        );
        count
    };
    let (slow, ready) = tokio::join!(biased; stalled, early);
    assert_eq!((slow, ready), (0, 2));
    assert!(matches!(
        dropped.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
    ));
    assert_eq!(rx.borrow().progress.stages[&Source::Colmap], State::Timeout);
    assert_eq!(rx.borrow().progress.stages[&Source::Brush], State::Ready);
    assert!(BUDGET <= Duration::from_secs(10));
}

#[tokio::test]
async fn an_expired_queue_budget_does_not_launch_another_process() {
    let (tx, rx) = watch::channel(Report::default());
    let checks = Checks {
        sender: &tx,
        deadline: Deadline::now(),
        retry: None,
    };
    let result = checks
        .read(Source::Brush, 7_u32, async {
            panic!("started after timeout")
        })
        .await;
    assert_eq!(result, 0);
    assert_eq!(rx.borrow().progress.stages[&Source::Brush], State::Timeout);
}

#[tokio::test]
async fn retry_polls_only_the_requested_source_and_keeps_the_other_statuses() {
    let (tx, rx) = watch::channel(Report::default());
    tx.send_modify(|r| {
        r.progress.stages.insert(Source::Brush, State::Ready);
        r.progress.stages.insert(Source::Cuda, State::Timeout);
        r.progress.stages.insert(Source::Nvidia, State::Timeout);
    });
    let checks = Checks {
        sender: &tx,
        deadline: Deadline::now() + Duration::from_secs(1),
        retry: Some(Source::Nvidia),
    };
    let brush = checks
        .read(Source::Brush, 3, async { panic!("reran Brush") })
        .await;
    let cuda = checks
        .read(Source::Cuda, 0, async { panic!("reran CUDA") })
        .await;
    let nvidia = checks.read(Source::Nvidia, 0, async { Ok(4) }).await;
    assert_eq!((brush, cuda, nvidia), (3, 0, 4));
    let stages = &rx.borrow().progress.stages;
    assert_eq!(stages[&Source::Nvidia], State::Ready);
    assert_eq!(stages[&Source::Cuda], State::Timeout);
    assert_eq!(stages[&Source::Brush], State::Ready);
}

#[test]
fn retry_observations_expire_and_cannot_cross_attempts_or_engine_changes() {
    let root = tempfile::tempdir().unwrap();
    let paths = paths(root.path());
    let mut snapshot = RetrySnapshot {
        key: inventory_key(&paths),
        at: Instant::now(),
        attempt: 10,
        stages: [
            (Source::Brush, State::Ready),
            (Source::System, State::Timeout),
        ]
        .into(),
        devices: DeviceSnapshot::default(),
        acceleration: None,
    };
    let request = Retry {
        attempt: 10,
        source: Source::System,
    };
    assert!(snapshot.matches(&inventory_key(&paths), request));
    assert!(!snapshot.matches(
        &inventory_key(&paths),
        Retry {
            attempt: 9,
            ..request
        }
    ));
    assert!(!snapshot.matches(
        &inventory_key(&paths),
        Retry {
            source: Source::Brush,
            ..request
        }
    ));
    std::fs::write(&paths.brush, b"new").unwrap();
    assert!(!snapshot.matches(&inventory_key(&paths), request));
    snapshot.at -= RETRY_TTL + Duration::from_secs(1);
    assert!(!snapshot.matches(&snapshot.key, request));
}

#[test]
fn progress_never_serializes_private_bindings_or_converts_a_timeout_into_zero_devices() {
    let mut inventory = test_inventory();
    inventory.devices[0].physical = Some(PhysicalAdapter {
        pci_bus_id: "0000:aa:bb.0".into(),
        luid: 12345678,
        ..Default::default()
    });
    inventory.devices[0].legacy_ids.push("secret-old-id".into());
    let mut progress = Progress::default();
    progress.show(&inventory, true);
    assert!(progress.cached);
    assert!(progress.partial.is_none());
    progress.show(&inventory, false);
    progress.partial = Some(inventory);
    progress.record(Source::System, State::Ready, Duration::ZERO);
    progress.record(Source::Settings, State::Checking, Duration::ZERO);
    let wire = serde_json::to_string(&progress).unwrap();
    assert!(wire.contains("test-gpu"));
    for private in [
        "0000:aa:bb.0",
        "12345678",
        "secret-old-id",
        "physical",
        "legacyIds",
    ] {
        assert!(!wire.contains(private));
    }
    progress.interrupted(State::Timeout);
    assert_eq!(progress.stages[&Source::System], State::Ready);
    assert_eq!(progress.stages[&Source::Settings], State::Timeout);
    assert_eq!(progress.names, ["Test GPU"]);
    assert!(progress.partial.is_none());
}

#[test]
fn a_display_preview_cannot_claim_acceleration_or_a_missing_windows_adapter() {
    let adapters = parse_adapter_records(
        r#"adapters [AdapterInfo { name: "Board", vendor: 4318, device: 123, device_type: DiscreteGpu, device_pci_bus_id: "0000:01:00.0", backend: Vulkan, driver: "600" }]"#,
    );
    let mut devices = DeviceSnapshot {
        adapters,
        ..Default::default()
    };
    if cfg!(windows) {
        assert!(devices.inventory(None).devices.is_empty());
    }
    devices.system.push(PhysicalAdapter {
        name: "Board".into(),
        vendor_id: 4318,
        device_id: 123,
        pci_bus_id: "0000:01:00.0".into(),
        luid: 1,
        ..Default::default()
    });
    let inventory = devices.inventory(None);
    assert_eq!(inventory.devices.len(), 1);
    let device = &inventory.devices[0];
    assert!(!device.colmap_compatible);
    let missing = GpuSelection {
        local_device_id: "unknown".into(),
        ..device.selection()
    };
    assert!(inventory.find(&missing).is_none());
    let root = tempfile::tempdir().unwrap();
    let key = inventory_key(&paths(root.path()));
    let retry = RetrySnapshot {
        key: key.clone(),
        at: Instant::now(),
        attempt: 1,
        stages: [(Source::Colmap, State::Timeout)].into(),
        devices,
        acceleration: None,
    };
    assert!(retry.same_devices(&key, &inventory));
    let mut changed = inventory.clone();
    changed.devices[0].driver = Some("replacement driver".into());
    assert!(!retry.same_devices(&key, &changed));
    changed.devices[0]
        .driver
        .clone_from(&inventory.devices[0].driver);
    changed.devices[0].local_device_id = "replacement gpu".into();
    assert!(!retry.same_devices(&key, &changed));
}
