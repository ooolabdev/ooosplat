use super::*;
use crate::{
    pipeline::runner::default_engine_paths, tasks::TaskStatus, telemetry::drain_recording,
};
use std::sync::Arc;

#[tokio::test]
async fn cli_resume_counts_the_attempt_not_each_wait_or_replayed_request() {
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("PRIVATE-material.mp4");
    std::fs::write(&input, b"fixture").unwrap();
    let service = TaskService::at(root.path().join("registry"));
    let task = service
        .create(
            None,
            input,
            Quality::Fast,
            root.path().join("projects"),
            true,
            "gui",
            None,
            None,
        )
        .await
        .unwrap();
    *service.executor.lock().unwrap() = Some(Arc::new(|task, _| {
        Box::pin(async move {
            Err(match task.runs.len() {
                0 => SplatError::StageStopped("reconstruction".into()),
                1 => SplatError::StageStopped("training".into()),
                2 => SplatError::BrushOutOfMemory("PRIVATE-runtime".into()),
                _ => SplatError::Cancelled,
            })
        })
    }));
    let (telemetry, recorded) = TelemetryService::recording(root.path().join("telemetry.json"));
    telemetry.enable_for_test().await;
    let first = service
        .start(
            task.task_id,
            default_engine_paths(None),
            Some(telemetry.clone()),
        )
        .await
        .unwrap();
    assert_eq!(
        service.wait(task.task_id).await.unwrap().status,
        TaskStatus::Waiting
    );
    let previous = first.run_id.unwrap();
    let mut run = previous;
    let cli = service.as_actor("cli", Authority::default());
    let resume = |run: Uuid| {
        Cli::try_parse_from([
            "ooosplat",
            "task",
            "resume",
            &task.task_id.to_string(),
            "--run-id",
            &run.to_string(),
        ])
        .unwrap()
    };
    for status in [
        TaskStatus::Waiting,
        TaskStatus::Failed,
        TaskStatus::Cancelled,
    ] {
        let receipt = Box::pin(work::generate(
            &cli,
            default_engine_paths(None),
            resume(run),
            root.path(),
            telemetry.clone(),
        ))
        .await
        .unwrap();
        assert!(receipt.accepted);
        run = receipt.run_id.unwrap();
        assert_eq!(service.wait(task.task_id).await.unwrap().status, status);
    }
    let stale = Box::pin(work::generate(
        &cli,
        default_engine_paths(None),
        resume(previous),
        root.path(),
        telemetry,
    ))
    .await
    .unwrap_err();
    assert_eq!(stale.code, "STALE_RUN_ID");
    let events = drain_recording(recorded).await;
    let count = |name: &str| events.iter().filter(|e| e["event"] == name).count();
    assert_eq!(count("generation_started"), 2);
    assert_eq!(count("generation_failed"), 1);
    assert_eq!(count("generation_completed"), 0);
    assert_eq!(count("planner_evaluation"), 1);
    let p = &events
        .iter()
        .find(|e| e["event"] == "planner_evaluation")
        .unwrap()["properties"];
    assert_eq!(p["outcome"], "failed");
    assert_eq!(p["runKind"], "resume");
    assert_eq!(p["errorCode"], "brush_out_of_memory");
    let wire = serde_json::to_string(&events).unwrap();
    for forbidden in [
        "PRIVATE",
        &task.task_id.to_string(),
        &previous.to_string(),
        &run.to_string(),
    ] {
        assert!(!wire.contains(forbidden));
    }
}
