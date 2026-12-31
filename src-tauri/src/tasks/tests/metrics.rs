use super::*;

#[tokio::test]
async fn checkpoint_time_follows_waits_not_idle_time_or_failed_attempts() {
    let (_root, service, task) = fixture().await;
    let now = Utc::now();
    for (hours_ago, seconds, from) in [
        (4, 90, None),
        (3, 12, Some(TaskStatus::Failed)),
        (1, 15, Some(TaskStatus::Waiting)),
    ] {
        notification_run(&service, task.task_id);
        let mut registry = service.records();
        let task = registry.tasks.get_mut(&task.task_id).unwrap();
        let last = task.runs.last_mut().unwrap();
        last.continued_from_status = from;
        last.started_at = now - chrono::Duration::hours(hours_ago);
        last.ended_at = Some(last.started_at + chrono::Duration::seconds(seconds));
        last.status = Some(if from.is_none() {
            TaskStatus::Failed
        } else {
            TaskStatus::Waiting
        });
        task.status = last.status.unwrap();
        task.elapsed_ms += seconds as u64 * 1000;
    }
    let mut saved = service.get(task.task_id).await.unwrap();
    assert_eq!(saved.waiting_execution_ms(), 27_000);
    saved.status = TaskStatus::Interrupted;
    assert_eq!(saved.waiting_execution_ms(), 0);
    saved.status = TaskStatus::Waiting;
    saved.elapsed_ms = 21_000;
    assert_eq!(saved.waiting_execution_ms(), 21_000);
    saved.runs.last_mut().unwrap().ended_at = None;
    assert_eq!(saved.waiting_execution_ms(), 0);
}

#[tokio::test]
async fn checkpoint_publication_keeps_active_time_across_restart_and_respects_opt_out() {
    for enabled in [true, false] {
        let (root, service, task) = fixture().await;
        let engines = default_engine_paths(Some(root.path().join("absent-engines")));
        let (telemetry, recorded) = TelemetryService::recording(root.path().join("telemetry.json"));
        if enabled {
            telemetry.enable_for_test().await;
        } else {
            telemetry.set_consent(false).await.unwrap();
        }
        *service.executor.lock().unwrap() = Some(Arc::new(|_, _| {
            Box::pin(async { Err(crate::error::SplatError::StageStopped("training".into())) })
        }));
        let receipt = service
            .start(task.task_id, engines.clone(), Some(telemetry.clone()))
            .await
            .unwrap();
        let waiting = service.wait(task.task_id).await.unwrap();
        assert_eq!(waiting.status, TaskStatus::Waiting);
        // A 12-second run followed by a long approval delay, without sleeps.
        {
            let mut registry = service.records();
            let saved = registry.tasks.get_mut(&task.task_id).unwrap();
            let run = saved.runs.last_mut().unwrap();
            run.started_at = Utc::now() - chrono::Duration::hours(2);
            run.ended_at = Some(run.started_at + chrono::Duration::seconds(12));
            saved.elapsed_ms = 12_000;
        }
        service.persist().await.unwrap();
        let reopened = TaskService::at(service.root.clone());
        *reopened.executor.lock().unwrap() = Some(Arc::new(|task, _| {
            Box::pin(async move {
                Ok(PipelineResult {
                    project_id: Uuid::new_v4().to_string(),
                    project_path: task.projects_root.clone(),
                    final_ply: task.projects_root.join("final.ply"),
                    file_size: 1024,
                    splat_count: 42,
                    input_images: 60,
                    registered_images: 60,
                    registered_ratio: 1.0,
                    points_3d: 30,
                    duration_ms: 90_000,
                    completed_at: Utc::now(),
                    warning: None,
                    logs_directory: task.projects_root.join("logs"),
                    source_duration_seconds: Some(10.0),
                })
            })
        }));
        reopened
            .continue_identified(
                task.task_id,
                receipt.run_id.unwrap(),
                engines,
                Some(telemetry),
            )
            .await
            .unwrap();
        let finished = reopened.wait(task.task_id).await.unwrap();
        assert_eq!(finished.status, TaskStatus::Completed);
        assert_eq!(finished.result.unwrap()["durationMs"], 90_000);
        let events = crate::telemetry::drain_recording(recorded).await;
        if !enabled {
            assert!(events.is_empty());
            continue;
        }
        assert_eq!(events.len(), 3);
        let properties =
            |name: &str| &events.iter().find(|e| e["event"] == name).unwrap()["properties"];
        assert_eq!(properties("generation_started")["inputType"], "video");
        let planner = properties("planner_evaluation");
        assert_eq!(planner["runKind"], "resume");
        assert_eq!(planner["outcome"], "completed");
        assert_eq!(
            properties("generation_completed")["durationMs"],
            12_000 + planner["totalDurationMs"].as_u64().unwrap()
        );
    }
}
