use super::*;
use serde_json::json;

fn cli_actor(service: &TaskService, agent: bool) -> TaskService {
    let snapshot = service.control.snapshot(Vec::new());
    let mut revision = snapshot["revision"].as_u64().unwrap();
    if snapshot["agent"].as_bool().unwrap() != agent {
        service
            .control
            .transfer(agent, revision, false, None, None)
            .unwrap();
        revision += 1;
    }
    let mut authority = crate::desktop::Authority::manual(Some(revision));
    if agent {
        let session = service.control.connect("cli", revision).unwrap()["session"].clone();
        authority.session = Some(serde_json::from_value(session).unwrap());
    }
    service.as_actor("cli", authority)
}

#[tokio::test]
async fn same_transport_preserves_the_actual_operator_of_each_run_across_restart() {
    for first_agent in [true, false] {
        let (_root, service, fixture) = fixture().await;
        *service.executor.lock().unwrap() = Some(Arc::new(|_, _| {
            Box::pin(async { Err(crate::error::SplatError::Cancelled) })
        }));
        let creator = cli_actor(&service, first_agent);
        let task = creator
            .create(
                None,
                fixture.input_path,
                Quality::Balanced,
                fixture.projects_root,
                true,
                "cli",
                None,
                None,
            )
            .await
            .unwrap();
        let first = creator
            .start(task.task_id, default_engine_paths(None), None)
            .await
            .unwrap();
        service.wait(task.task_id).await.unwrap();
        let next = cli_actor(&service, !first_agent);
        let second = next
            .continue_identified(
                task.task_id,
                first.run_id.unwrap(),
                default_engine_paths(None),
                None,
            )
            .await
            .unwrap();
        service.wait(task.task_id).await.unwrap();
        let restarted = TaskService::at(service.root.clone());
        let saved = restarted.get(task.task_id).await.unwrap();
        assert_eq!(saved.agent_created, Some(first_agent));
        let view = TaskView::snapshot(&saved);
        assert_eq!(view.runs.len(), 2);
        for (row, id, agent) in [
            (&view.runs[0], first.run_id, first_agent),
            (&view.runs[1], second.run_id, !first_agent),
        ] {
            assert_eq!(Some(row.run_id), id);
            assert_eq!(row.agent_created, Some(agent));
            assert_eq!(row.source.as_deref(), Some("cli"));
            assert_eq!(row.status, Some(TaskStatus::Cancelled));
        }
        let live = TaskView::from(&saved);
        assert_eq!(live.runs.len(), 1);
        assert_eq!(live.runs[0].agent_created, Some(!first_agent));
    }
}

#[tokio::test]
async fn observed_stages_survive_log_eviction_without_writes_per_event_or_poll() {
    use crate::pipeline::EventKind;
    let (_root, service, task) = fixture().await;
    let path = service.root.join("tasks.json");
    let before = std::fs::read(&path).unwrap();
    let first = notification_run(&service, task.task_id);
    let emit = |run, sequence, stage, progress, kind| {
        let mut event = PipelineEvent::mapped(stage, progress, "activity");
        event.sequence = sequence;
        event.kind = kind;
        service.on_event(task.task_id, run, event);
    };
    // Neither a reused endpoint nor a sample from an unrelated stage is
    // evidence that this execution actually ran that stage.
    emit(
        first,
        1,
        PipelineStage::ExtractingFrames,
        1.0,
        EventKind::Stage,
    );
    emit(
        first,
        2,
        PipelineStage::ExtractingFeatures,
        0.0,
        EventKind::Stage,
    );
    emit(first, 3, PipelineStage::Matching, 0.0, EventKind::Stage);
    emit(
        first,
        4,
        PipelineStage::ExtractingFeatures,
        0.2,
        EventKind::Stage,
    );
    emit(first, 3, PipelineStage::ProbingVideo, 0.0, EventKind::Stage);
    emit(
        first,
        5,
        PipelineStage::Reconstructing,
        0.0,
        EventKind::Heartbeat,
    );
    emit(
        first,
        6,
        PipelineStage::TrainingSplats,
        0.0,
        EventKind::Stage,
    );
    for sequence in 7..520 {
        emit(
            first,
            sequence,
            PipelineStage::TrainingSplats,
            0.5,
            EventKind::Log,
        );
    }
    let expected = vec![
        PipelineStage::ExtractingFeatures,
        PipelineStage::Matching,
        PipelineStage::TrainingSplats,
    ];
    let current = service.desktop_views().await.unwrap().pop().unwrap();
    assert!(current
        .recent_events
        .iter()
        .all(|event| event.kind == EventKind::Log));
    assert_eq!(current.runs[0].stages, expected);
    let starts = &current.runs[0].step_history;
    assert_eq!(
        starts
            .iter()
            .map(|step| (step.stage, step.sequence))
            .collect::<Vec<_>>(),
        [
            (PipelineStage::ExtractingFeatures, 2),
            (PipelineStage::Matching, 3),
            (PipelineStage::ExtractingFeatures, 4),
            (PipelineStage::TrainingSplats, 6),
        ]
    );
    let next = notification_run(&service, task.task_id);
    let mut foreign = PipelineEvent::mapped(PipelineStage::Matching, 0.0, "previous run");
    foreign.run_id = Some(first);
    service.on_event(task.task_id, next, foreign);
    emit(
        first,
        520,
        PipelineStage::Reconstructing,
        0.0,
        EventKind::Stage,
    );
    emit(
        next,
        1,
        PipelineStage::TrainingSplats,
        1.0,
        EventKind::Stage,
    );
    emit(next, 2, PipelineStage::Exporting, 0.0, EventKind::Stage);
    emit(next, 3, PipelineStage::Completed, 1.0, EventKind::Stage);
    let _ = service.desktop_views().await.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), before);
    service.persist().await.unwrap();
    let restored = TaskService::at(service.root.clone())
        .get(task.task_id)
        .await
        .unwrap();
    let snapshot = TaskView::snapshot(&restored);
    assert_eq!(snapshot.runs[0].stages, expected);
    assert_eq!(snapshot.runs[1].stages, [PipelineStage::Exporting]);
    assert_eq!(&snapshot.runs[0].step_history, starts);
    assert_eq!(snapshot.runs[1].step_history.len(), 1);
    let export = snapshot.runs[1].step_history[0];
    assert_eq!(
        (export.stage, export.sequence),
        (PipelineStage::Exporting, 2)
    );
    assert_eq!(export.attempt, None);
    let live = TaskView::from(&restored);
    assert_eq!(live.runs.len(), 1);
    assert_eq!(live.runs[0].stages, [PipelineStage::Exporting]);
    assert_eq!(live.runs[0].step_history, snapshot.runs[1].step_history);
    let mut legacy = serde_json::to_value(&restored).unwrap();
    for run in legacy["runs"].as_array_mut().unwrap() {
        run.as_object_mut().unwrap().remove("step_history");
    }
    legacy["runs"][0].as_object_mut().unwrap().remove("stages");
    let legacy: TaskRecord = serde_json::from_value(legacy).unwrap();
    let snapshot = serde_json::to_value(TaskView::snapshot(&legacy)).unwrap();
    assert!(snapshot["runs"][0].get("stages").is_none());
    assert_eq!(snapshot["runs"][1]["stages"], json!(["exporting"]));
    for run in snapshot["runs"].as_array().unwrap() {
        assert!(run.get("step_history").is_none());
    }
}

#[tokio::test]
async fn continuation_persists_separate_step_ranges_when_sequences_restart() {
    use crate::pipeline::EventKind;
    let (_root, service, task) = fixture().await;
    let finish = Arc::new(tokio::sync::Notify::new());
    let worker = finish.clone();
    *service.executor.lock().unwrap() = Some(Arc::new(move |_, _| {
        let worker = worker.clone();
        Box::pin(async move {
            worker.notified().await;
            Err(crate::error::SplatError::Cancelled)
        })
    }));
    let mut previous = None;
    for sequence in [12, 1] {
        let engines = default_engine_paths(None);
        let receipt = match previous {
            Some(run) => {
                service
                    .continue_identified(task.task_id, run, engines, None)
                    .await
            }
            None => service.start(task.task_id, engines, None).await,
        }
        .unwrap();
        let run = receipt.run_id.unwrap();
        service.on_event(
            task.task_id,
            run,
            notification_event(sequence, EventKind::Stage),
        );
        finish.notify_one();
        service.wait(task.task_id).await.unwrap();
        previous = Some(run);
    }
    let saved = TaskService::at(service.root.clone())
        .get(task.task_id)
        .await
        .unwrap();
    let view = TaskView::snapshot(&saved);
    assert_eq!(view.runs.len(), 2);
    assert_eq!(view.runs[1].kind, "continue");
    for (run, sequence) in view.runs.iter().zip([12, 1]) {
        assert_eq!(run.step_history.len(), 1);
        assert_eq!(run.step_history[0].sequence, sequence);
        assert_eq!(run.step_history[0].stage, PipelineStage::Reconstructing);
    }
}

#[tokio::test]
async fn training_steps_keep_preparation_and_split_at_the_actual_brush_retry() {
    use crate::pipeline::{event::PipelineOperation, PipelineEngine::*};
    let (_root, service, task) = fixture().await;
    let run = notification_run(&service, task.task_id);
    let timestamp = |sequence: u64| task.created_at + chrono::Duration::seconds(sequence as i64);
    for (sequence, substage, engine, attempt) in [
        (1, "trainingPreparation", System, 0),
        (2, "trainingPreparation", Colmap, 1),
        (3, "trainingPreparation", Colmap, 2),
        (4, "trainingValidation", System, 0),
        (5, "trainingCheckpoint", System, 0),
        (6, "training", Brush, 1),
        (7, "training", System, 0),
        (8, "training", Brush, 2),
        (9, "training", Brush, 2),
    ] {
        let mut event = PipelineEvent::mapped(PipelineStage::TrainingSplats, 0., "private.log");
        event.sequence = sequence;
        event.timestamp = timestamp(sequence);
        event.engine = Some(engine);
        event.substage = Some(substage.into());
        event.indeterminate = true;
        event.stage_progress = None;
        event.operation = Some(PipelineOperation {
            id: sequence,
            source_id: Some("private-material".into()),
            attempt,
        });
        service.on_event(task.task_id, run, event);
    }
    let task = service.get(task.task_id).await.unwrap();
    assert_eq!(task.runs[0].stages, [PipelineStage::TrainingSplats]);
    let expected = json!([
        {"stage":"trainingSplats","sequence":1,"timestamp":timestamp(1),"attempt":1},
        {"stage":"trainingSplats","sequence":8,"timestamp":timestamp(8),"attempt":2}
    ]);
    for value in [
        serde_json::to_value(&task).unwrap(),
        serde_json::to_value(TaskView::from(&task)).unwrap(),
    ] {
        assert_eq!(value["runs"][0]["step_history"], expected);
    }
}

#[tokio::test]
async fn step_percent_and_launch_totals_survive_retry_interrupt_and_sequence_restart() {
    use crate::pipeline::{event::PipelineOperation, EventKind, PipelineEngine};
    let (_root, service, task) = fixture().await;
    let first = notification_run(&service, task.task_id);
    let mut event = PipelineEvent::mapped(PipelineStage::TrainingSplats, 0., "private input");
    event.engine = Some(PipelineEngine::Brush);
    event.substage = Some("training".into());
    event.progress = 98.5;
    let send = |run, event: &PipelineEvent| service.on_event(task.task_id, run, event.clone());
    for (attempt, sequence, total, percent) in [(1, 1, 30_000, 72.25), (2, 5, 18_000, 8.5)] {
        event.operation = Some(PipelineOperation {
            id: u64::from(attempt),
            attempt,
            source_id: Some("private source".into()),
        });
        event.kind = EventKind::Stage;
        event.sequence = sequence;
        event.total = Some(total);
        event.indeterminate = true;
        event.stage_progress = None;
        send(first, &event);
        let current = service.get(task.task_id).await.unwrap();
        assert_eq!(
            current.runs[0].step_history.back().unwrap().stage_progress,
            None
        );
        event.sequence += 1;
        event.kind = EventKind::Progress;
        event.indeterminate = false;
        event.stage_progress = Some(percent);
        send(first, &event);
        event.sequence += 1;
        event.indeterminate = true;
        event.stage_progress = Some(99.);
        send(first, &event);
        event.sequence += 1;
        event.kind = EventKind::Log;
        event.indeterminate = false;
        send(first, &event);
    }
    let mut stale = event.clone();
    stale.sequence = 9;
    stale.kind = EventKind::Progress;
    stale.operation.as_mut().unwrap().id = 1;
    send(first, &stale);
    let mut cached = event.clone();
    cached.kind = EventKind::Stage;
    cached.sequence = 10;
    cached.stage_progress = Some(100.);
    cached.operation.as_mut().unwrap().id = 3;
    cached.operation.as_mut().unwrap().attempt = 3;
    send(first, &cached);
    // A continuation gets a fresh journal and operation counter.
    let next = notification_run(&service, task.task_id);
    {
        let mut records = service.records();
        let record = records.tasks.get_mut(&task.task_id).unwrap();
        record.operation = None;
        record.runs[0].status = Some(TaskStatus::Failed);
    }
    event.sequence = 1;
    event.kind = EventKind::Stage;
    event.total = Some(9_000);
    event.operation.as_mut().unwrap().id = 1;
    event.operation.as_mut().unwrap().attempt = 1;
    event.stage_progress = Some(0.);
    send(next, &event);
    send(first, &stale);
    service.persist().await.unwrap();
    let restored = TaskService::at(service.root.clone())
        .get(task.task_id)
        .await
        .unwrap();
    let view = TaskView::snapshot(&restored);
    assert_eq!(view.status, TaskStatus::Interrupted);
    assert_eq!(view.runs[0].status, Some(TaskStatus::Failed));
    assert_eq!(view.runs[0].step_history.len(), 2);
    let report = serde_json::to_value(&view.runs).unwrap();
    for (run, index, total, percent) in [
        (0, 0, 30_000, 72.25),
        (0, 1, 18_000, 8.5),
        (1, 0, 9_000, 0.),
    ] {
        let step = &report[run]["step_history"][index];
        assert_eq!(step["parameters"], json!({"training_steps":total}));
        assert_eq!(step["stage_progress"], percent);
    }
    assert!(!report.to_string().contains("private"));
    let old: RunStep = serde_json::from_value(json!({
        "stage":"trainingSplats", "sequence":12, "timestamp":task.created_at, "attempt":1
    }))
    .unwrap();
    assert_eq!((old.stage_progress, old.parameters), (None, None));
}

#[tokio::test]
async fn feature_and_matching_parameters_belong_to_their_own_calls() {
    use crate::pipeline::{event::PipelineOperation, PipelineEngine};
    let (_root, service, task) = fixture().await;
    let run = notification_run(&service, task.task_id);
    for (sequence, stage, overrides) in [
        (
            1,
            PipelineStage::ExtractingFeatures,
            json!({"maxFeatures":5200}),
        ),
        (2, PipelineStage::Matching, json!({"matching":"sequential"})),
        (
            3,
            PipelineStage::ExtractingFeatures,
            json!({"maxFeatures":8300}),
        ),
        (4, PipelineStage::Matching, json!({"matching":"exhaustive"})),
    ] {
        service.on_runner_update(
            task.task_id,
            run,
            RunnerUpdate::Configuration(json!({
                "inputs":{"stageControl":{"overrides":overrides}}
            })),
        );
        let mut event = PipelineEvent::mapped(stage, 0., "private path");
        event.sequence = sequence;
        event.engine = Some(PipelineEngine::Colmap);
        event.operation = Some(PipelineOperation {
            id: sequence,
            attempt: 1,
            source_id: None,
        });
        service.on_event(task.task_id, run, event);
    }
    let saved = service.get(task.task_id).await.unwrap();
    let view = TaskView::from(&saved);
    let steps = serde_json::to_value(&view.runs[0].step_history).unwrap();
    assert_eq!(steps[0]["parameters"], json!({"max_features":5200}));
    assert_eq!(steps[1]["parameters"], json!({"matching":"sequential"}));
    assert_eq!(steps[2]["parameters"], json!({"max_features":8300}));
    assert_eq!(steps[3]["parameters"], json!({"matching":"exhaustive"}));
    assert!(saved.runs[0].training_changes.is_none());
    assert!(!view.custom_training);
}

#[tokio::test]
async fn custom_training_tracks_who_changed_effective_steps_across_continuations() {
    let (_root, service, task) = fixture().await;
    let mut recipe =
        crate::presets::resolve_brush_training_preset(task.quality, true, None, 3840, 1000);
    let preset = task
        .configuration
        .brush_profiles
        .get(recipe.profile)
        .total_steps;
    for (agent, steps, custom) in [
        (false, preset + 1, false),
        (true, preset + 1, false),
        (true, preset + 2, true),
        (false, preset + 2, true),
        (true, preset, false),
        (false, preset + 3, false),
    ] {
        let run = notification_run(&service, task.task_id);
        {
            let mut records = service.records();
            let current = records
                .tasks
                .get_mut(&task.task_id)
                .unwrap()
                .runs
                .last_mut()
                .unwrap();
            current.source = Some("cli".into());
            current.agent_created = Some(agent);
        }
        recipe.preset.total_steps = steps;
        let actual = json!({
            "inputs":{"stageControl":{"overrides":{"trainingSteps":steps}}},
            "brush_training":{"resolved":recipe}
        });
        for _ in 0..2 {
            service.on_runner_update(
                task.task_id,
                run,
                RunnerUpdate::Configuration(actual.clone()),
            );
        }
        let saved = service.get(task.task_id).await.unwrap();
        let restored: TaskRecord =
            serde_json::from_value(serde_json::to_value(&saved).unwrap()).unwrap();
        for view in [TaskView::from(&restored), TaskView::snapshot(&restored)] {
            assert_eq!(view.quality, task.quality);
            assert_eq!(view.custom_training, custom);
            let encoded = serde_json::to_value(&view).unwrap();
            assert_eq!(
                encoded.get("custom_training"),
                custom.then_some(&Value::Bool(true))
            );
            assert!(!encoded.to_string().contains("training_changes"));
        }
    }
}

#[tokio::test]
async fn only_binding_agent_limits_change_the_quality_label() {
    let (_root, service, task) = fixture().await;
    notification_run(&service, task.task_id);
    let mut task = service.get(task.task_id).await.unwrap();
    task.runs[0].agent_created = Some(true);
    let mut recipe =
        crate::presets::resolve_brush_training_preset(task.quality, true, None, 3840, 1000);
    let plan =
        crate::presets::resolve_planner_resolution_plan(task.quality, None, 3840, 2160, false);
    let edge = plan
        .working_long_edge()
        .min(plan.brush_initial_max_resolution);
    for (limit, expected) in [(edge, false), (edge + 1, false), (edge - 1, true)] {
        recipe.preset.max_resolution = limit.min(edge);
        task.observe_configuration(json!({
            "inputs":{"stageControl":{"overrides":{"maxResolution":limit}}},
            "resolution_plan":plan, "brush_training":{"resolved":recipe}
        }));
        assert_eq!(task.custom_training(), expected);
    }
    recipe.configured_max_splats = Some(3_000_000);
    for (limit, hardware, expected) in [
        (3_000_000, None, false),
        (2_000_000, Some(2_000_000), false),
        (1_000_000, Some(2_000_000), true),
    ] {
        recipe.preset.max_splats = Some(limit);
        let mut retry = recipe;
        retry.preset.max_splats = Some(800_000);
        task.observe_configuration(json!({
            "inputs":{"stageControl":{"overrides":{"maxSplats":limit}}},
            "brush_training":{
                "initialResolved":recipe, "resolved":retry, "oomRetryStarted":true,
                "fineSplatBudget":{"current":{"protection":{
                    "initialPoints":1000, "hardwareCap":hardware, "userMaxSplats":limit,
                    "effectiveMaxSplats":800_000, "retryMaxSplats":800_000
                }}}
            }
        }));
        assert_eq!(task.custom_training(), expected);
    }
    task.observe_configuration(
        json!({"brush_training":{"resolved":recipe,"oomRetryStarted":true}}),
    );
    assert!(!task.custom_training());
}

#[tokio::test]
async fn step_history_ignores_non_work_and_coalesces_independent_material_groups() {
    use crate::pipeline::{event::PipelineOperation, EventKind, PipelineStage::*};
    let (_root, service, task) = fixture().await;
    let run = notification_run(&service, task.task_id);
    for (index, (stage, kind)) in [
        (Created, EventKind::Stage),
        (ProbingVideo, EventKind::Progress),
        (PlanningFrames, EventKind::Log),
        (ExtractingFrames, EventKind::Heartbeat),
        (Matching, EventKind::Runtime),
        (Reconstructing, EventKind::Capability),
        (Completed, EventKind::Stage),
        (Cancelled, EventKind::Stage),
        (Failed, EventKind::Stage),
    ]
    .into_iter()
    .enumerate()
    {
        let mut event = notification_event(index as u64 + 1, kind);
        event.stage = stage;
        service.on_event(task.task_id, run, event);
    }
    let view = service.desktop_views().await.unwrap().pop().unwrap();
    assert!(view.runs[0].step_history.is_empty());
    for sequence in 10..100 {
        let mut event = notification_event(sequence, EventKind::Stage);
        event.stage = ExtractingFeatures;
        event.stage_progress = Some(sequence as f32);
        event.operation = Some(PipelineOperation {
            id: sequence,
            source_id: Some(format!("material-{}", sequence / 10)),
            attempt: 1,
        });
        service.on_event(task.task_id, run, event);
    }
    let mut stale = notification_event(100, EventKind::Stage);
    stale.operation = Some(PipelineOperation {
        id: 80,
        source_id: None,
        attempt: 2,
    });
    service.on_event(task.task_id, run, stale);
    let view = service.desktop_views().await.unwrap().pop().unwrap();
    assert_eq!(view.runs[0].step_history.len(), 1);
    let step = view.runs[0].step_history[0];
    assert_eq!(
        (step.stage, step.sequence, step.attempt),
        (ExtractingFeatures, 10, Some(1))
    );
}

#[tokio::test]
async fn returning_to_matching_keeps_its_new_preparation_and_process_together() {
    use crate::pipeline::{event::PipelineOperation, EventKind, PipelineStage::*};
    let (_root, service, task) = fixture().await;
    let run = notification_run(&service, task.task_id);
    // Attempt counters span the run. The second visit already has a new
    // boundary before its first process (attempt 2) starts.
    for (sequence, stage, attempt) in [
        (1, Matching, 1),
        (2, Reconstructing, 1),
        (3, Matching, 0),
        (4, Matching, 2),
        (5, Matching, 3),
    ] {
        let mut event = notification_event(sequence, EventKind::Stage);
        event.stage = stage;
        event.operation = Some(PipelineOperation {
            id: sequence,
            source_id: None,
            attempt,
        });
        service.on_event(task.task_id, run, event);
    }
    let view = service.desktop_views().await.unwrap().pop().unwrap();
    let starts = view.runs[0]
        .step_history
        .iter()
        .map(|step| (step.stage, step.sequence, step.attempt))
        .collect::<Vec<_>>();
    assert_eq!(
        starts,
        [
            (Matching, 1, Some(1)),
            (Reconstructing, 2, Some(1)),
            (Matching, 3, Some(2)),
            (Matching, 5, Some(3)),
        ]
    );
}

#[tokio::test]
async fn step_history_keeps_contiguous_ranges_when_many_materials_revisit_stages() {
    use crate::pipeline::{EventKind, PipelineStage::*};
    let (_root, service, task) = fixture().await;
    let run = notification_run(&service, task.task_id);
    let cycle = [
        ProbingVideo,
        PlanningFrames,
        ExtractingFrames,
        Reconstructing,
        ValidatingReconstruction,
    ];
    let limit = step_history::MAX_RUN_STEPS;
    for index in 0..limit + 13 {
        let mut event = notification_event(index as u64 + 1, EventKind::Stage);
        event.stage = cycle[index % cycle.len()];
        service.on_event(task.task_id, run, event);
    }
    let view = service.desktop_views().await.unwrap().pop().unwrap();
    let steps = &view.runs[0].step_history;
    assert_eq!(view.runs[0].stages, cycle);
    assert_eq!(steps.len(), limit);
    for (offset, step) in steps.iter().enumerate() {
        let index = offset + 13;
        assert_eq!(step.sequence, index as u64 + 1);
        assert_eq!(step.stage, cycle[index % cycle.len()]);
    }
    let value = serde_json::to_value(steps).unwrap();
    assert!(value[0].get("attempt").is_none());
}

#[tokio::test]
async fn historical_summary_redacts_errors_and_never_borrows_attribution_or_stage_details() {
    use crate::pipeline::run_observation::{GeometryMode, RunObservations};
    let (root, service, task) = fixture().await;
    let old_id = notification_run(&service, task.task_id);
    let current_id = notification_run(&service, task.task_id);
    let mut task = service.get(task.task_id).await.unwrap();
    task.agent_created = Some(true);
    task.status = TaskStatus::Failed;
    task.error = Some(
        serde_json::from_value(json!({"code":"pipeline_failed", "message":"current error"}))
            .unwrap(),
    );
    task.runs[1].agent_created = Some(false);
    let old = &mut task.runs[0];
    old.source = Some("cli".into());
    old.status = Some(TaskStatus::Failed);
    old.error = Some(
        serde_json::from_value(json!({
            "code":"pipeline_failed",
            "message":format!("original failure input.mp4\nTOKEN=private-key\nC:\\private\\photo.jpg\n{}", "内容".repeat(512)),
            "failed_stage":"trainingSplats","engine":"brush","exit_code":101,
            "classification":"brush_dataset","classification_is_heuristic":true,
            "log_sources":["private-source"]
        }))
        .unwrap(),
    );
    old.run_observations = Some(Box::new(RunObservations {
        geometry_mode: Some(GeometryMode::NormalsOnly),
        ..Default::default()
    }));
    let journal = root.path().join(format!("activity-{old_id}.log"));
    std::fs::write(&journal, b"").unwrap();
    let mut log = logs::register(root.path(), &journal, 0).unwrap();
    log.activity = true;
    old.logs.insert(log.source.clone(), log);
    let encoded = serde_json::to_value(&task).unwrap();
    assert!(encoded["runs"][0].get("agent_created").is_none());
    let mut task: TaskRecord = serde_json::from_value(encoded).unwrap();
    let view = TaskView::snapshot(&task);
    let old = &view.runs[0];
    assert_eq!(old.run_id, old_id);
    assert_eq!(old.agent_created, None);
    assert!(old.has_activity);
    assert_eq!(
        old.run_observations.as_ref().unwrap().geometry_mode,
        Some(GeometryMode::NormalsOnly)
    );
    let error = old.error.as_ref().unwrap();
    assert!(error.message.contains("original failure"));
    assert!(error.message.chars().count() <= 513);
    assert_eq!(error.failed_stage, Some(PipelineStage::TrainingSplats));
    assert_eq!(error.classification.as_deref(), Some("brush_dataset"));
    assert_eq!(error.classification_version, None);
    let encoded = serde_json::to_string(old).unwrap();
    for private in [
        "private-key",
        "photo.jpg",
        "input.mp4",
        "private-source",
        "current error",
        "agent_created",
    ] {
        assert!(!encoded.contains(private));
    }
    let current = &view.runs[1];
    assert_eq!(current.run_id, current_id);
    assert_eq!(current.agent_created, Some(false));
    assert_eq!(current.error.as_ref().unwrap().message, "current error");
    assert!(!current.has_activity);
    assert!(current.run_observations.is_none());
    assert!(task.runs[0]
        .error
        .as_ref()
        .unwrap()
        .message
        .contains("private-key"));
    task.error = Some(artifact_unavailable(&task, None));
    task.status = TaskStatus::Interrupted;
    task.runs[1].status = Some(TaskStatus::Completed);
    let view = TaskView::snapshot(&task);
    assert_eq!(view.runs[1].status, Some(TaskStatus::Completed));
    assert!(view.runs[1].error.is_none());
    task.runs.pop();
    task.run_id = None;
    let view = TaskView::snapshot(&task);
    assert_eq!(view.runs.len(), 1);
    assert_eq!(view.runs[0].run_id, old_id);
}

fn select_independent_model(metadata: &mut ProjectMetadata) {
    let version = Uuid::new_v4();
    metadata.model = format!("model-{version}/final.ply");
    metadata.output_path = Some(metadata.project_path.join(&metadata.model));
    metadata.steps = Some(
        serde_json::from_value(json!({
            "standalone": false,
            "current": {
                "artifactId": Uuid::new_v4(),
                "versionId": version,
                "sha256": "a".repeat(64),
                "fileSize": 1234,
                "splatCount": 123,
                "completedAt": Utc::now()
            }
        }))
        .unwrap(),
    );
}

#[tokio::test]
async fn adopted_model_detaches_publication_and_stale_catalog_warnings_from_history() {
    let f = committed_task_fixture().await;
    let task_id = f.task.task_id;
    let project_path = f.project.join("project.json");
    let state_path = f.project.join("state.json");
    let mut metadata: ProjectMetadata =
        serde_json::from_slice(&std::fs::read(&project_path).unwrap()).unwrap();
    let mut stale = catalog::summarize_project_metadata(&f.project, metadata.clone())
        .await
        .unwrap();
    stale.status = ProjectStatus::Interrupted;
    select_independent_model(&mut metadata);
    atomic_write_json(&project_path, &metadata).await.unwrap();
    // The adopted version isn't available either. Neither artifact should
    // replace the actual result recorded when this generation finished.
    let adopted = catalog::summarize_project_metadata(&f.project, metadata)
        .await
        .unwrap();
    assert!(adopted.adopted_artifact_id.is_some());
    assert_eq!(adopted.status, ProjectStatus::Interrupted);
    std::fs::write(&state_path, b"unreadable old generation state").unwrap();
    let transaction = crate::pipeline::publication::load_transaction(&f.project, &f.transaction)
        .await
        .unwrap()
        .unwrap();
    let run_id = notification_run(&f.service, task_id);
    {
        let mut registry = f.service.records();
        let task = registry.tasks.get_mut(&task_id).unwrap();
        task.status = TaskStatus::Completed;
        task.stage = Some(PipelineStage::Completed);
        task.result = Some(json!({"finalPly":f.final_ply,"splatCount":5}));
        let run = task.runs.last_mut().unwrap();
        run.agent_created = Some(true);
        run.status = Some(TaskStatus::Completed);
        run.ended_at = Some(Utc::now());
    }
    f.service.persist().await.unwrap();
    let registry_path = f.service.root.join("tasks.json");
    let registry_before = std::fs::read(&registry_path).unwrap();
    let metadata_before = std::fs::read(&project_path).unwrap();
    for damage in ["none", "missing", "invalid_transaction"] {
        match damage {
            "missing" => std::fs::remove_file(&f.final_ply).unwrap(),
            "invalid_transaction" => std::fs::write(&f.transaction, b"{").unwrap(),
            _ => {}
        }
        let transaction_before = std::fs::read(&f.transaction).unwrap();
        let restarted = TaskService::at(f.service.root.clone());
        let task = restarted.get(task_id).await.unwrap();
        assert_eq!(task.run_id, Some(run_id));
        assert_eq!(task.status, TaskStatus::Completed);
        assert_eq!(task.runs[0].agent_created, Some(true));
        assert_eq!(task.result.as_ref().unwrap()["splatCount"], 5);
        TaskService::finalize_task_publication(&task, transaction.transaction_id)
            .await
            .unwrap();
        restarted
            .reconcile_projects(&[adopted.clone(), stale.clone()])
            .await
            .unwrap();
        assert_eq!(
            restarted.get(task_id).await.unwrap().status,
            TaskStatus::Completed
        );
        assert_eq!(std::fs::read(&registry_path).unwrap(), registry_before);
        assert_eq!(std::fs::read(&project_path).unwrap(), metadata_before);
        assert_eq!(
            std::fs::read(&state_path).unwrap(),
            b"unreadable old generation state"
        );
        assert_eq!(std::fs::read(&f.transaction).unwrap(), transaction_before);
    }
}

#[tokio::test]
async fn independent_projects_have_no_legacy_backfill_resumption_or_reshoot_parent() {
    for standalone in [true, false] {
        let (root, mut service, task) = fixture().await;
        let id = Uuid::new_v4();
        let path = root.path().join(format!("steps-{id}"));
        let mut metadata = ProjectMetadata {
            id,
            app_id: crate::project::PROJECT_APP_ID.into(),
            project_path: path.clone(),
            status: ProjectStatus::Completed,
            ..Default::default()
        };
        register_fixture_project(&mut service, &metadata).await;
        let stale = catalog::summarize_project_metadata(&path, metadata.clone())
            .await
            .unwrap();
        // Exercise a request admitted before the model was switched.
        service.mark_reshoot(task.task_id, id).await.unwrap();
        if standalone {
            metadata.steps = Some(serde_json::from_value(json!({"standalone":true})).unwrap());
        } else {
            select_independent_model(&mut metadata);
        }
        atomic_write_json(&path.join("project.json"), &metadata)
            .await
            .unwrap();
        let selected = catalog::summarize_project_metadata(&path, metadata)
            .await
            .unwrap();
        let metadata_before = std::fs::read(path.join("project.json")).unwrap();
        let before = std::fs::read(service.root.join("tasks.json")).unwrap();
        let error = service
            .resume(id, default_engine_paths(None), None)
            .await
            .unwrap_err();
        assert_eq!(error.code, "TASK_NOT_RESUMABLE");
        assert!(!path.join("state.json").exists());
        // Even a valid legacy checkpoint and a stale summary cannot invent
        // a generation for a steps-only or explicitly switched project.
        atomic_write_json(
            &path.join("state.json"),
            &crate::project::PipelineStateFile::created(Quality::High),
        )
        .await
        .unwrap();
        service
            .import_project_summaries(vec![stale, selected])
            .await
            .unwrap();
        assert_eq!(service.all().await.unwrap().len(), 1);
        let error = service.mark_reshoot(task.task_id, id).await.unwrap_err();
        assert_eq!(error.code, "UNSUPPORTED_INPUT");
        let error = service
            .start(task.task_id, default_engine_paths(None), None)
            .await
            .unwrap_err();
        assert_eq!(error.code, "UNSUPPORTED_INPUT");
        let error = service
            .create(
                None,
                task.input_path.clone(),
                task.quality,
                task.projects_root.clone(),
                true,
                "gui",
                None,
                Some(json!({"source_project_id": id, "reshootOptions": null})),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, "UNSUPPORTED_INPUT");
        assert_eq!(
            std::fs::read(path.join("project.json")).unwrap(),
            metadata_before
        );
        assert_eq!(
            std::fs::read(service.root.join("tasks.json")).unwrap(),
            before
        );
    }
}

#[tokio::test]
async fn crash_with_adopted_project_stops_only_the_execution_and_refuses_old_continuation() {
    let (root, service, task) = fixture().await;
    let run = notification_run(&service, task.task_id);
    let project = root.path().join("switched");
    std::fs::create_dir_all(&project).unwrap();
    let mut metadata = ProjectMetadata {
        id: Uuid::new_v4(),
        app_id: crate::project::PROJECT_APP_ID.into(),
        workspace_task_id: Some(task.task_id),
        project_path: project.clone(),
        status: ProjectStatus::Completed,
        ..Default::default()
    };
    select_independent_model(&mut metadata);
    atomic_write_json(&project.join("project.json"), &metadata)
        .await
        .unwrap();
    let before = std::fs::read(project.join("project.json")).unwrap();
    {
        let mut registry = service.records();
        let task = registry.tasks.get_mut(&task.task_id).unwrap();
        task.project_id = Some(metadata.id);
        task.project_path = Some(project.clone());
    }
    service.persist().await.unwrap();
    let restarted = TaskService::at(service.root.clone());
    let history = restarted.get(task.task_id).await.unwrap();
    assert_eq!(history.status, TaskStatus::Interrupted);
    assert!(history.result.is_none());
    assert!(history.error.is_none());
    let error = restarted
        .continue_identified(task.task_id, run, default_engine_paths(None), None)
        .await
        .unwrap_err();
    assert_eq!(error.code, "TASK_NOT_RESUMABLE");
    assert_eq!(restarted.get(task.task_id).await.unwrap().runs.len(), 1);
    assert_eq!(std::fs::read(project.join("project.json")).unwrap(), before);
    assert!(!project.join("state.json").exists());
}

#[tokio::test]
async fn deletion_retires_every_project_binding_without_rewriting_runs_or_project_files() {
    let f = committed_task_fixture().await;
    let first = f.task.task_id;
    let second = f.other.task_id;
    let run = notification_run(&f.service, first);
    let project = {
        let mut records = f.service.records();
        let original = records.tasks.get_mut(&first).unwrap();
        original.status = TaskStatus::Completed;
        original.runs.last_mut().unwrap().status = Some(TaskStatus::Completed);
        let project = original.project_id.unwrap();
        let other = records.tasks.get_mut(&second).unwrap();
        other.project_id = Some(project);
        other.project_path = Some(f.project.clone());
        other.status = TaskStatus::Cancelled;
        project
    };
    let before = std::fs::read(&f.transaction).unwrap();
    f.service.mark_project_deleted(project).await.unwrap();
    let restarted = TaskService::at(f.service.root.clone());
    for id in [first, second] {
        let task = restarted.get(id).await.unwrap();
        assert!(task.project_deleted);
        assert!(task.project_path.is_none());
    }
    assert_eq!(restarted.get(first).await.unwrap().runs[0].run_id, run);
    assert_eq!(
        restarted.get(second).await.unwrap().status,
        TaskStatus::Cancelled
    );
    assert!(restarted.project_statuses().await.unwrap().is_empty());
    assert_eq!(std::fs::read(&f.transaction).unwrap(), before);
    assert!(!f.project.join("state.json").exists());
}
