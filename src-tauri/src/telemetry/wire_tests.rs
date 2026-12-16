//! Offline receiver fixtures. Only the test recorder sees these synthetic sessions.
use super::*;
use crate::{
    engines::ColmapBackend,
    pipeline::{
        effectiveness::{
            PlannerBridgeMetrics, PlannerBridgeStatus, PlannerFinalResultMetrics,
            PlannerFramePlanMetrics, PlannerGpuVendor, PlannerInitialReconstructionMetrics,
        },
        geometry_supervision::MogeFailureKind,
        run_observation::{Backend, Fact, FallbackReason, GeometryMode, RunObservations, Work},
    },
    presets::{
        BrushDensificationPreset, BrushTrainingPreset, BrushTrainingProfile,
        ResolvedBrushTrainingPreset,
    },
};
use serde_json::{json, Value};
use std::{fs, path::Path, sync::Arc, time::Duration};
use uuid::Uuid;

// Every spawned delivery owns a clone of this recorder. Once the session and
// all senders are gone, even a missing, duplicate or late event is observable.
pub(super) async fn drain(recorded: Arc<Mutex<Vec<Value>>>) -> Vec<Value> {
    tokio::time::timeout(Duration::from_secs(5), async {
        while Arc::strong_count(&recorded) != 1 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("test telemetry deliveries did not finish");
    Arc::try_unwrap(recorded).unwrap().into_inner().unwrap()
}

#[derive(Clone, Copy)]
enum Case {
    Cpu(&'static str, &'static str),
    Publication,
    ReusedMaps,
    Retry,
    Rgb,
    InferenceFailure,
    Cancelled,
}

fn brush_attempt(
    tracker: &PlannerEffectivenessTracker,
    run: &mut RunObservations,
    mode: GeometryMode,
    retry: bool,
) {
    let initial = ResolvedBrushTrainingPreset {
        profile: BrushTrainingProfile::Balanced,
        detected_total_memory_mb: Some(8192),
        configured_max_splats: Some(800_000),
        panorama: None,
        preset: BrushTrainingPreset {
            total_steps: 12_000,
            max_resolution: 1024,
            refine_every: 100,
            max_splats: Some(800_000),
            densification: Some(BrushDensificationPreset {
                growth_grad_threshold: 0.0002,
                growth_select_fraction: 0.1,
                growth_stop_iter: 9_000,
            }),
        },
    };
    let mut actual = initial;
    if retry {
        run.apply(Fact::Oom {
            cap: initial.preset.max_splats,
            confirmed: Some(759_123),
        });
        actual.preset.max_splats = Some(600_000);
        run.apply(Fact::RetryBudget(actual.preset.max_splats));
    }
    tracker.prepare_brush(Some(initial), Some(actual), retry);
    tracker.brush_started();
    run.apply(Fact::BrushStarted {
        oom_retry: retry,
        cap: actual.preset.max_splats,
        geometry_mode: Some(mode),
    });
}

async fn generation(service: TelemetryService, case: Case) {
    let tracker = PlannerEffectivenessTracker::default();
    let resume = matches!(case, Case::Publication | Case::ReusedMaps);
    let session = PipelineTelemetrySession::new_with_planner_evaluation(
        service,
        Quality::Balanced,
        TelemetryInputType::Images,
        if resume {
            TelemetryRunKind::Resume
        } else {
            TelemetryRunKind::New
        },
        !matches!(case, Case::Publication),
        tracker.clone(),
    );
    let mut run = RunObservations::default();
    run.apply(Fact::Requested(!matches!(case, Case::Retry)));
    session.generation_started();
    session.generation_started();
    let task_id = Uuid::new_v4();
    let stage = |progress| {
        let mut event = PipelineEvent::mapped(
            PipelineStage::TrainingSplats,
            progress,
            r"PRIVATE:\source\image.jpg alias=PRIVATE device=PRIVATE",
        );
        event.task_id = Some(task_id);
        session.observe(&event);
    };
    if resume {
        stage(1.);
        stage(1.);
    }
    if matches!(case, Case::Publication) {
        run.apply(Fact::PublicationReused);
    } else {
        stage(0.);
        tokio::time::sleep(Duration::from_millis(3)).await;
        match case {
            Case::Cpu(code, _) => {
                tracker.record_gpu_vendor(PlannerGpuVendor::Nvidia);
                tracker.record_frame_plan(PlannerFramePlanMetrics::images(1920, 1080, 60));
                tracker.record_initial_reconstruction(PlannerInitialReconstructionMetrics {
                    input_images: 60,
                    registered_images: 59,
                    points_3d: 2400,
                    backend: ColmapBackend::Gpu,
                    allow_two_view_tracks: true,
                });
                tracker.record_bridge(PlannerBridgeMetrics {
                    status: PlannerBridgeStatus::NotNeeded,
                    trigger_ratio: 0.8,
                    initial_input_images: 60,
                    initial_registered_images: 59,
                    initial_points_3d: 2400,
                    final_input_images: 60,
                    final_registered_images: 59,
                    final_points_3d: 2400,
                    ..Default::default()
                });
                run.apply(Fact::Fallback(
                    Work::Inference,
                    FallbackReason::from_code(code).unwrap(),
                ));
                for (work, backend) in [
                    (Work::Inference, Backend::Cpu),
                    (Work::FreeSpace, Backend::WebGpu),
                ] {
                    run.apply(Fact::WorkStarted(work));
                    run.apply(Fact::Verified(work, backend));
                    run.apply(Fact::WorkTime(work, 1));
                }
                tracker.record_final_result(PlannerFinalResultMetrics {
                    input_images: 60,
                    registered_images: 59,
                    points_3d: 2400,
                    splat_count: 150_000,
                    ply_size_bytes: 35_401_024,
                });
            }
            Case::ReusedMaps => {
                run.apply(Fact::Reused(Work::Inference));
                run.apply(Fact::Reused(Work::FreeSpace));
            }
            Case::Rgb => run.apply(Fact::GeometryRgbFallback(MogeFailureKind::InferenceFailed)),
            Case::InferenceFailure => {
                run.apply(Fact::WorkStarted(Work::Inference));
                run.apply(Fact::WorkTime(Work::Inference, 1));
            }
            Case::Retry | Case::Cancelled => {}
            Case::Publication => unreachable!(),
        }
        if !matches!(case, Case::InferenceFailure | Case::Cancelled) {
            let mode = if matches!(case, Case::Rgb | Case::Retry) {
                GeometryMode::Off
            } else {
                GeometryMode::Full
            };
            brush_attempt(&tracker, &mut run, mode, false);
            if matches!(case, Case::Retry) {
                stage(0.4);
                stage(0.);
                brush_attempt(&tracker, &mut run, mode, true);
            }
            stage(1.);
            stage(1.);
        }
    }
    session.observe_run_geometry(Some(&run));
    let cumulative = session.elapsed_ms() + if resume { 90_000 } else { 0 };
    match case {
        Case::Cancelled => session.generation_failed(&SplatError::Cancelled),
        Case::InferenceFailure => session.generation_failed(
            &SplatError::Process("PRIVATE worker OOM".into())
                .in_geometry_operation(crate::error::GEOMETRY_INFERENCE_FAILURE),
        ),
        _ => session.generation_completed(cumulative, 60, None),
    }
    session.generation_completed(cumulative, 60, None);
    session.generation_failed(&SplatError::Process("PRIVATE late failure".into()));
}

fn properties<'a>(events: &'a [Value], name: &str) -> &'a Value {
    let mut found = events.iter().filter(|e| e["event"] == name);
    let event = found.next().unwrap_or_else(|| panic!("missing {name}"));
    assert!(found.next().is_none(), "duplicate {name}");
    &event["properties"]
}

fn check_generation(events: &[Value], case: Case) {
    properties(events, "generation_started");
    if matches!(case, Case::Cancelled) {
        assert_eq!(events.len(), 1);
        return;
    }
    let planner = properties(events, "planner_evaluation");
    let geometry = &planner["geometryAssistance"];
    let work = &geometry["inference"];
    let training = &planner["stageDurations"]["trainingSplatsMs"];
    if matches!(case, Case::InferenceFailure) {
        assert_eq!(events.len(), 3);
        let failure = properties(events, "generation_failed");
        assert_eq!(failure["stage"], "training_splats");
        assert_eq!(failure["errorCode"], "moge_inference_failed");
        assert_eq!(planner["outcome"], "failed");
        assert_eq!(planner["failureStage"], failure["stage"]);
        assert_eq!(planner["errorCode"], failure["errorCode"]);
        assert!(training.as_u64().unwrap() > 0);
        assert_eq!(geometry["mode"], "not_reached");
        assert!(work["backend"].is_null());
        return;
    }
    let completed = properties(events, "generation_completed");
    assert_eq!(planner["outcome"], "completed");
    assert!(planner["errorCode"].is_null() && planner["failureStage"].is_null());
    if matches!(case, Case::Publication) {
        assert_eq!(events.len(), 3);
        assert_eq!(planner["runKind"], "resume");
        assert_eq!(planner["plannerEnabled"], false);
        assert_eq!(planner.get("plannerVersion"), Some(&Value::Null));
        assert!(completed["durationMs"].as_u64().unwrap() >= 90_000);
        assert!(
            planner["totalDurationMs"].as_u64().unwrap()
                < completed["durationMs"].as_u64().unwrap()
        );
        assert!(planner["stageDurations"]
            .as_object()
            .unwrap()
            .values()
            .all(Value::is_null));
        assert_eq!(geometry["mode"], "publication_only");
        assert!(work.is_null() && geometry["freeSpace"].is_null());
        return;
    }
    assert_eq!(events.len(), 4);
    let stage = properties(events, "pipeline_stage_completed");
    assert_eq!(stage["stage"], "training_splats");
    assert_eq!(stage["durationMs"], *training);
    match case {
        Case::Cpu(_, category) => {
            assert_eq!(
                *work,
                json!({"backend":"cpu","elapsedMs":1,"cacheOnly":false,"fallbackReason":category})
            );
            assert_eq!(geometry["freeSpace"]["backend"], "webgpu");
            for field in [
                "framePlan",
                "initialReconstruction",
                "bridge",
                "brush",
                "finalResult",
            ] {
                assert!(planner[field].is_object());
            }
        }
        Case::ReusedMaps => {
            assert_eq!(planner["runKind"], "resume");
            for key in ["inference", "freeSpace"] {
                assert_eq!(
                    geometry[key],
                    json!({"backend":null,"elapsedMs":null,"cacheOnly":true,"fallbackReason":null})
                );
            }
        }
        Case::Retry => {
            assert_eq!(geometry["requested"], false);
            assert_eq!(geometry["mode"], "off");
            assert!(geometry["rgbFallbackReason"].is_null());
            assert_eq!(planner["brush"]["oomRetryUsed"], true);
            assert_eq!(planner["brush"]["maxSplats"], 600_000);
        }
        Case::Rgb => {
            assert_eq!(geometry["requested"], true);
            assert_eq!(geometry["mode"], "off");
            assert_eq!(geometry["rgbFallbackReason"], "moge_inference_failed");
        }
        _ => unreachable!(),
    }
}

fn export(cases: &[(&str, Vec<Value>)]) {
    // An explicit v4 nonce, never an arbitrary destination. Ordinary tests
    // only check the in-memory recordings and leave no evidence files.
    let Some(id) = std::env::var_os("OOOSPLAT_TEST_TELEMETRY_EXPORT") else {
        return;
    };
    let id = Uuid::parse_str(id.to_str().unwrap()).expect("expected a fresh UUID");
    assert_eq!(id.get_version_num(), 4);
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .canonicalize()
        .unwrap();
    let parent = workspace.join(".cache").join("ooosplat-092-review");
    assert_eq!(parent.canonicalize().unwrap(), parent);
    let dir = parent.join(format!("p017b-rust-{id}"));
    fs::create_dir(&dir).expect("telemetry export requires an unused directory");
    for (name, events) in cases {
        let file = fs::File::create_new(dir.join(format!("{name}.json"))).unwrap();
        serde_json::to_writer_pretty(file, events).unwrap();
    }
}

#[tokio::test]
async fn synthetic_recordings_match_the_receiver_envelopes() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("telemetry.json");
    let (service, recorded) = TelemetryService::recording(path.clone());
    assert!(service.initialize().await.unwrap().analytics_enabled);
    drop(service);
    let daily = drain(recorded).await;
    assert_eq!(daily.len(), 1);
    assert_eq!(properties(&daily, "daily_active"), &json!({}));
    let mut cases = vec![("daily_active", daily)];
    for (name, case) in [
        (
            "gpu_timeout_cpu",
            Case::Cpu("webgpu_preflight_timeout", "probe_failed"),
        ),
        (
            "resource_exhausted_cpu",
            Case::Cpu("webgpu_preflight_capacity", "probe_resource_exhausted"),
        ),
        ("resume_cache", Case::Publication),
        ("resume_geometry_cache", Case::ReusedMaps),
        ("oom_retry", Case::Retry),
        ("rgb_fallback", Case::Rgb),
        ("moge_failed", Case::InferenceFailure),
        ("cancelled", Case::Cancelled),
    ] {
        let (service, recorded) = TelemetryService::recording(path.clone());
        generation(service, case).await;
        let events = drain(recorded).await;
        check_generation(&events, case);
        cases.push((name, events));
    }
    let (service, recorded) = TelemetryService::recording(path);
    failure_stage_tests::mixed_failure(service);
    let mixed = drain(recorded).await;
    let planner = properties(&mixed, "planner_evaluation");
    assert_eq!(planner["inputType"], "mixed");
    assert!(planner["framePlan"].is_null());
    assert!(planner.get("geometryAssistance").is_none());
    assert_eq!(planner["errorCode"], "colmap_matching_failed");
    assert_eq!(
        properties(&mixed, "pipeline_stage_completed")["stage"],
        "extracting_features"
    );
    assert_eq!(mixed.len(), 4);
    cases.push(("mixed_failed", mixed));

    let install = &cases[0].1[0]["installId"];
    let mut runs = std::collections::HashSet::new();
    for (_, events) in &cases {
        for event in events {
            assert!(event::validate_privacy(event));
            assert_eq!(event["installId"], *install);
            assert_eq!(event["appVersion"], env!("CARGO_PKG_VERSION"));
            if event["event"] == "planner_evaluation" {
                let id = Uuid::parse_str(event["properties"]["runId"].as_str().unwrap()).unwrap();
                assert_eq!(id.get_version_num(), 4);
                assert!(runs.insert(id));
            }
            let wire = event.to_string();
            for forbidden in [
                "PRIVATE",
                "unused.mp4",
                "unused-images",
                "taskId",
                "registryId",
                "confirmedFailureSplats",
                ":759123",
                "webgpu_preflight",
                "quant16-m8",
            ] {
                assert!(!wire.contains(forbidden), "{forbidden}");
            }
        }
    }
    assert_eq!(
        Uuid::parse_str(install.as_str().unwrap())
            .unwrap()
            .get_version_num(),
        4
    );
    assert_eq!(runs.len(), 8);
    export(&cases);
}
