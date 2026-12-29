//! A single project receipt spans all IPC calls of an admitted export.
use super::model_export::ModelFormat;
use crate::{
    desktop::{Operations, Permit},
    error::{Result as ExportResult, SplatError},
    tasks::{Result, ServiceError},
};
use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::{oneshot, Mutex};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) enum ExportKind {
    Model(ModelFormat),
    Html,
    Video,
}

impl ExportKind {
    fn fields(self) -> (&'static str, &'static str, Value) {
        match self {
            Self::Model(format) => {
                let summary = match format {
                    ModelFormat::Ply => "PLY",
                    ModelFormat::CompressedPly => "Compressed PLY",
                    ModelFormat::Spz => "SPZ",
                    ModelFormat::Sog => "SOG",
                    ModelFormat::Png => "PNG",
                };
                ("export", summary, json!(format))
            }
            Self::Html => ("exportHtml", "HTML", json!("html")),
            Self::Video => ("exportVideo", "MP4", json!("mp4")),
        }
    }
}

// Persist only known descriptions. Native and browser errors can contain
// private paths, command lines and payloads. The caller keeps the real error.
pub(crate) enum ExportOutcome {
    Completed(Value),
    Failed,
    Cancelled,
    Interrupted,
}

impl ExportOutcome {
    pub(super) fn completed(output: &impl Serialize) -> Self {
        serde_json::to_value(output)
            .map(Self::Completed)
            .unwrap_or(Self::Failed)
    }

    pub(super) fn from_error(error: &SplatError) -> Self {
        match error {
            SplatError::Cancelled => Self::Cancelled,
            _ => Self::Failed,
        }
    }

    pub(super) fn from_result<T: Serialize>(result: &ExportResult<T>) -> Self {
        match result {
            Ok(output) => Self::completed(output),
            Err(error) => Self::from_error(error),
        }
    }

    pub(super) fn cleanup(failed: Option<bool>, stopped: bool) -> Self {
        if failed == Some(true) && !stopped {
            Self::Failed
        } else {
            Self::Cancelled
        }
    }
}

pub(crate) struct ExportOperation {
    outcome: Mutex<Option<oneshot::Sender<ExportOutcome>>>,
    saved: CancellationToken,
}

impl ExportOperation {
    pub(crate) async fn start(
        operations: Operations,
        permit: &Permit,
        project_id: Uuid,
        kind: ExportKind,
    ) -> Result<Self> {
        let (kind, summary, format) = kind.fields();
        let (started, ready) = oneshot::channel();
        let (send, receive) = oneshot::channel();
        let saved = CancellationToken::new();
        let done = saved.clone().drop_guard();
        let permit = permit.clone();
        // A dropped command or session closes the sender. The writer still
        // owns the lease until the terminal receipt reaches the registry.
        tokio::spawn(async move {
            let _done = done;
            if let Err(error) = operations
                .start_project(&permit, permit.source(), kind, project_id, summary)
                .await
            {
                let _ = started.send(Err(error));
                return;
            }
            let _ = started.send(Ok(()));
            let outcome = receive.await.unwrap_or_else(|_| {
                if permit.token().is_cancelled() {
                    ExportOutcome::Cancelled
                } else {
                    ExportOutcome::Interrupted
                }
            });
            let result = match outcome {
                ExportOutcome::Completed(mut output) => {
                    output["projectId"] = json!(project_id);
                    output["format"] = format;
                    Ok(output)
                }
                ExportOutcome::Cancelled => Err(ServiceError::new("CANCELLED", "Export cancelled")),
                ExportOutcome::Failed => Err(ServiceError::new("EXPORT_FAILED", "Export failed")),
                ExportOutcome::Interrupted => Err(ServiceError::new(
                    "EXPORT_INTERRUPTED",
                    "Export interrupted",
                )),
            };
            // finish returns the original failure after persisting it. A
            // different error is a problem writing the receipt itself.
            let expected = result.as_ref().err().map(|error| error.code.clone());
            if let Err(error) = operations.finish(permit.id(), result).await {
                if expected.as_ref() != Some(&error.code) {
                    tracing::error!(code = %error.code, "Could not save final export receipt");
                }
            }
            drop(permit);
        });
        ready
            .await
            .map_err(|_| ServiceError::new("EXPORT_FAILED", "Could not start export receipt"))??;
        Ok(Self {
            outcome: Mutex::new(Some(send)),
            saved,
        })
    }

    pub(crate) async fn finish(&self, outcome: ExportOutcome) {
        if let Some(send) = self.outcome.lock().await.take() {
            let _ = send.send(outcome);
        }
        self.saved.cancelled().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{commands::GuiSession, tasks::TaskService};
    use std::sync::Arc;

    async fn begin(service: &TaskService, project_id: Uuid, kind: ExportKind) -> Arc<GuiSession> {
        let permit = service
            .control
            .acquire("gui", "export", &Default::default())
            .unwrap();
        let work = GuiSession::new(permit, 1);
        work.start_export(service.operations.clone(), project_id, kind)
            .await
            .unwrap();
        work
    }

    #[tokio::test]
    async fn gui_project_receipt_survives_restart_and_late_cleanup_cannot_replace_publication() {
        for (kind, name, summary, format) in [
            (ExportKind::Model(ModelFormat::Ply), "export", "PLY", "ply"),
            (
                ExportKind::Model(ModelFormat::CompressedPly),
                "export",
                "Compressed PLY",
                "compressedPly",
            ),
            (ExportKind::Model(ModelFormat::Spz), "export", "SPZ", "spz"),
            (ExportKind::Model(ModelFormat::Sog), "export", "SOG", "sog"),
            (ExportKind::Html, "exportHtml", "HTML", "html"),
            (ExportKind::Video, "exportVideo", "MP4", "mp4"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let service = TaskService::at(dir.path().to_owned());
            let project = Uuid::new_v4();
            let work = begin(&service, project, kind).await;
            let id = work.permit.id();
            let active = service.control.snapshot(service.operations.views().await);
            assert_eq!(active["active"], json!(id));
            let rows = active["operations"].as_array().unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["operationId"], json!(id));
            assert_eq!(rows[0]["source"], "gui");
            assert_eq!(rows[0]["projectId"], json!(project));
            assert_eq!(rows[0]["kind"], name);
            assert_eq!(rows[0]["summary"], summary);
            assert_eq!(rows[0]["status"], "running");
            assert!(rows[0]["endedAt"].is_null());
            work.finish_export(ExportOutcome::Completed(
                json!({"path":"published","fileSize":128}),
            ))
            .await;
            work.finish_export(ExportOutcome::Cancelled).await;
            assert!(service.control.busy());
            drop(work);
            assert!(!service.control.busy());

            let restarted = TaskService::at(dir.path().to_owned());
            restarted.operations.load(&restarted).await.unwrap();
            let rows = restarted.operations.views().await;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["operationId"], json!(id));
            assert_eq!(rows[0]["projectId"], json!(project));
            assert_eq!(rows[0]["status"], "completed");
            assert_eq!(rows[0]["output"], "published");
            assert_eq!(rows[0]["format"], format);
            assert_eq!(rows[0]["fileSize"], 128);
            assert!(rows[0]["endedAt"].is_string());
        }
    }

    #[tokio::test]
    async fn cancellation_waits_for_a_claimed_writer_and_browser_failure_is_distinct() {
        for (running, failed, stopped, expected) in [
            (false, None, false, "cancelled"),
            (false, Some(true), false, "failed"),
            (false, Some(true), true, "cancelled"),
            (true, None, false, "cancelled"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let service = TaskService::at(dir.path().to_owned());
            let project = Uuid::new_v4();
            let work = begin(&service, project, ExportKind::Video).await;
            if stopped {
                service
                    .control
                    .cancel(work.permit.id(), work.permit.revision())
                    .unwrap();
            }
            assert_eq!(work.stop_export(running, failed).await, !running);
            assert!(work.cancel.is_cancelled());
            if running {
                assert!(service.control.busy());
                assert_eq!(service.operations.views().await[0]["status"], "running");
                work.finish_export(ExportOutcome::from_error(&SplatError::Cancelled))
                    .await;
            }
            drop(work);
            let restarted = TaskService::at(dir.path().to_owned());
            restarted.operations.load(&restarted).await.unwrap();
            let rows = restarted.operations.views().await;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["projectId"], json!(project));
            assert_eq!(rows[0]["status"], expected);
            assert!(rows[0]["output"].is_null());
        }
    }

    #[tokio::test]
    async fn failed_reservation_keeps_native_error_local_and_dropped_owner_cannot_orphan_a_receipt()
    {
        let dir = tempfile::tempdir().unwrap();
        let service = TaskService::at(dir.path().to_owned());
        let project = Uuid::new_v4();
        let work = begin(&service, project, ExportKind::Html).await;
        let error = SplatError::Process("private-path and private-token".into());
        let result = work.reservation::<()>(Err(error)).await;
        assert!(result.unwrap_err().to_string().contains("private-token"));
        drop(work);
        let rows = service.operations.views().await;
        assert_eq!(rows[0]["status"], "failed");
        assert!(!rows[0].to_string().contains("private-"));

        let work = begin(&service, project, ExportKind::Model(ModelFormat::Sog)).await;
        let id = work.permit.id();
        let saved = work.export.get().unwrap().saved.clone();
        drop(work);
        // The receipt writer is the only lease holder after the caller leaves.
        assert!(service.control.busy());
        tokio::time::timeout(std::time::Duration::from_secs(5), saved.cancelled())
            .await
            .unwrap();
        assert!(!service.control.busy());
        let restarted = TaskService::at(dir.path().to_owned());
        restarted.operations.load(&restarted).await.unwrap();
        let rows = restarted.operations.views().await;
        assert_eq!(rows.len(), 2);
        let row = rows
            .iter()
            .find(|row| row["operationId"] == json!(id))
            .unwrap();
        assert_eq!(row["status"], "interrupted");
        assert_eq!(row["projectId"], json!(project));
        assert!(row["endedAt"].is_string());
    }
}
