//! Keep output validation evidence separate from SplatError. In particular,
//! retry policy, UI messages, telemetry and native termination stay unchanged.
use super::*;
use crate::diagnostics::{
    colmap::{observe, Summary},
    logs::FailureEvidence,
};

impl PipelineRunner {
    pub(super) async fn checked_reshoot_model(
        &self,
        frames: &Path,
        sparse: &Path,
        output: &mut ColmapOutput,
    ) -> Result<(PathBuf, ReconstructionReport)> {
        let frames = frames.to_owned();
        let sparse = sparse.to_owned();
        // An input-directory failure is not a rejection of the Mapper output.
        let selection = crate::presets::spawn_pipeline_blocking(move || {
            sparse_input_count(&frames).map(|count| colmap::select_with_summary(&sparse, count))
        })
        .await
        .map_err(|error| SplatError::Process(format!("稀疏模型校验任务失败：{error}")))??;
        self.require_colmap_model(output, selection, NO_RESHOOT_MODEL)
    }

    pub(super) fn diagnostic_operation(
        &self,
    ) -> Option<(uuid::Uuid, super::super::event::PipelineOperation)> {
        let context = self.events.context.lock().ok()?;
        let op = context.current.as_ref()?;
        (op.source_id == context.source_id).then_some((self.execution_run_id?, op.clone()))
    }

    // Box before constructing any wrapper future: otherwise a debug worker
    // moves the entire Mapper / Bridge state through each nested async scope.
    pub(super) fn colmap_call<'a, T: 'a>(
        &'a self,
        step: ColmapStep,
        call: impl std::future::Future<Output = Result<T>> + 'a,
    ) -> impl std::future::Future<Output = Result<(T, ColmapOutput)>> + 'a {
        let call = Box::pin(call);
        async move {
            let (result, rejection, mut output) = observe(step, call).await;
            if !self
                .diagnostic_operation()
                .is_some_and(|(run, op)| output.matches(run, &op))
            {
                output = ColmapOutput::default();
            }
            match result {
                Ok(value) => Ok((value, output)),
                Err(error) => {
                    // A process failure already owns its native log. Only an
                    // explicitly marked rejection can use a successful log.
                    if rejection.is_none() {
                        output = ColmapOutput::default();
                    }
                    self.reject_colmap(rejection.unwrap_or(step), output, &error);
                    Err(error)
                }
            }
        }
    }

    pub(super) fn reject_colmap(
        &self,
        step: ColmapStep,
        mut output: ColmapOutput,
        error: &SplatError,
    ) {
        if matches!(error, SplatError::Cancelled | SplatError::EngineProcess(_)) {
            return;
        }
        let Some((run, operation)) = self.diagnostic_operation() else {
            return;
        };
        if !output.matches(run, &operation) {
            output.log = None;
            output.exit_code = None;
        }
        let summary = Summary::validation(step, error, &output);
        if let Ok(mut logs) = self.diagnostic_logs.lock() {
            logs.reject(
                run,
                operation,
                error,
                FailureEvidence {
                    log: output.log,
                    colmap: Some(summary),
                },
            );
        }
    }

    pub(super) fn colmap_rejection(&self, error: &SplatError) -> Option<FailureEvidence> {
        let (run, operation) = self.diagnostic_operation()?;
        self.diagnostic_logs
            .lock()
            .ok()?
            .rejection(run, &operation, error)
    }

    /// An empty, fully checked result and a damaged model are different
    /// failures. Counts never come from a partially read header or progress.
    pub(super) fn require_colmap_model(
        &self,
        output: &mut ColmapOutput,
        result: Result<colmap::Selection>,
        missing: &'static str,
    ) -> Result<(PathBuf, ReconstructionReport)> {
        let result = result.and_then(|selection| {
            if let Some((path, report)) = selection.model {
                output.counts = Some((report.registered_images, report.points_3d));
                Ok((path, report))
            } else {
                output.no_model = true;
                output.counts = selection.unusable_counts;
                Err(SplatError::Process(missing.into()))
            }
        });
        result.inspect_err(|error| {
            self.reject_colmap(ColmapStep::SubmodelCheck, std::mem::take(output), error);
        })
    }

    pub(crate) fn failure_evidence(
        &self,
        error: &SplatError,
        engine: Option<PipelineEngine>,
    ) -> FailureEvidence {
        if matches!(error, SplatError::Cancelled) {
            return FailureEvidence::default();
        }
        let colmap = if engine == Some(PipelineEngine::Colmap) {
            Summary::failure(error)
                .or_else(|| self.colmap_rejection(error)?.colmap)
                .or_else(|| {
                    Some(Summary::validation(
                        ColmapStep::Unknown,
                        error,
                        &ColmapOutput::default(),
                    ))
                })
        } else {
            None
        };
        if let Some(summary) = &colmap {
            tracing::warn!("{}", summary.detail());
        }
        FailureEvidence {
            log: self.freeze_failure_log(error, engine),
            colmap,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::colmap as diagnostic;
    use crate::process::{ProcessOutput, ProcessTermination};
    use std::io::Write;
    use uuid::Uuid;

    const ENGINE: Option<PipelineEngine> = Some(PipelineEngine::Colmap);

    #[test]
    fn diagnostic_scope_does_not_embed_the_mapper_future() {
        let runner = PipelineRunner::new(default_engine_paths(None), |_| {});
        let payload = [0u8; 16 * 1024];
        let call = async move {
            std::future::pending::<()>().await;
            Ok(std::hint::black_box(payload)[0])
        };
        let original = std::mem::size_of_val(&call);
        let wrapped = runner.colmap_call(ColmapStep::MapperInitialization, call);
        assert!(std::mem::size_of_val(&wrapped) < original);
    }

    fn fixture(root: &Path) -> (PipelineRunner, PathBuf, ProcessObserver) {
        let runner = PipelineRunner::new(default_engine_paths(None), |_| {})
            .with_execution_run_id(Some(Uuid::new_v4()));
        let paths = ProjectPaths::existing(Uuid::new_v4(), root.join("project"));
        std::fs::create_dir_all(&paths.logs).unwrap();
        *runner.active_project.lock().unwrap() = Some(ActiveProjectContext {
            project_id: paths.id,
            workspace_task_id: None,
            project_path: paths.project,
            logs_directory: paths.logs.clone(),
        });
        runner.events.source(Some("photos"));
        runner
            .events
            .stage(PipelineStage::Reconstructing, 0., "test");
        let observer = runner.process_observer(
            PipelineStage::Reconstructing,
            PipelineEngine::Colmap,
            None,
            ObserverMode::Mapper,
        );
        (runner, paths.logs.join("colmap.log"), observer)
    }

    fn invocation(observer: &ProcessObserver, path: &Path, process_id: u32, text: &str) {
        diagnostic::invoking("mapper");
        observer(ProcessUpdate::Started { process_id });
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        observer(ProcessUpdate::LogOpened {
            path: path.into(),
            offset: file.metadata().unwrap().len(),
        });
        writeln!(file, "{text}").unwrap();
        let termination = ProcessTermination {
            exit_code: Some(0),
            ..Default::default()
        };
        observer(ProcessUpdate::LogClosed {
            path: path.into(),
            end: file.metadata().unwrap().len(),
            success: true,
            termination: termination.clone(),
        });
        diagnostic::succeeded(&termination);
    }

    #[tokio::test]
    async fn validation_handoff_freezes_only_the_producing_invocation_and_keeps_private_data_local()
    {
        let root = tempfile::tempdir().unwrap();
        let (runner, path, observer) = fixture(root.path());
        let (_, mut output) = runner
            .colmap_call(ColmapStep::MapperInitialization, async {
                invocation(&observer, &path, 18, "earlier initialization");
                invocation(
                    &observer,
                    &path,
                    19,
                    &format!(
                        "{}current mapper\nprivate-photo.jpg",
                        "a line\n".repeat(300)
                    ),
                );
                Ok(())
            })
            .await
            .unwrap();
        std::fs::write(&path, "another task overwrote the log").unwrap();
        runner
            .events
            .stage(PipelineStage::ValidatingReconstruction, 0., "test");
        let (run, validation) = runner.diagnostic_operation().unwrap();
        output.handoff(run, validation);
        let selection = colmap::Selection {
            model: None,
            unusable_counts: Some((3, 0)),
        };
        let error = runner
            .require_colmap_model(&mut output, Ok(selection), NO_SPARSE_MODEL)
            .unwrap_err();
        assert!(matches!(&error, SplatError::Process(message) if message == NO_SPARSE_MODEL));
        let evidence = runner.failure_evidence(&error, ENGINE);
        let diagnostics = crate::diagnostics::DiagnosticService::default();
        let id = diagnostics
            .capture_with_execution_log(
                Some(PipelineStage::ValidatingReconstruction),
                ENGINE,
                None,
                &"root cause ".repeat(2_000),
                None,
                &[],
                &[],
                None,
                evidence,
                None,
                None,
            )
            .await;
        let report = diagnostics.captured_report_for_test(id).unwrap();
        assert!(report.detail.starts_with("root cause "));
        assert!(report.detail.contains("COLMAP step=submodel_check outcome=no_usable_model exit_code=0 registered_images=3 points_3d=0"));
        assert!(report.detail.len() <= 16 * 1024 && report.logs_truncated);
        assert!(report.log_tail.contains("current mapper"));
        for private in ["earlier initialization", "another task", "private-photo"] {
            assert!(!report.log_tail.contains(private));
        }
        assert!(runner
            .freeze_failure_log(&SplatError::Process("unrelated".into()), ENGINE)
            .is_none());
        runner.events.source(Some("another"));
        assert!(runner.freeze_failure_log(&error, ENGINE).is_none());
        let runner = runner.with_execution_run_id(Some(Uuid::new_v4()));
        runner.events.source(Some("photos"));
        assert!(runner.freeze_failure_log(&error, ENGINE).is_none());
    }

    #[tokio::test]
    async fn initialization_rejection_preserves_io_classification_and_never_reuses_a_previous_tail()
    {
        for detach in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let (runner, path, observer) = fixture(root.path());
            let error = runner
                .colmap_call(ColmapStep::MapperInitialization, async {
                    invocation(&observer, &path, 11, "direct attempt");
                    if detach {
                        diagnostic::detach();
                    }
                    diagnostic::rejected(ColmapStep::SubmodelCheck);
                    Err::<(), _>(SplatError::Io(std::io::Error::from_raw_os_error(5)))
                })
                .await
                .unwrap_err();
            assert_eq!(error.io_error().unwrap().raw_os_error(), Some(5));
            assert_eq!(
                crate::failure::classify(Some(PipelineStage::Reconstructing), &error).kind,
                Some("mapper_storage")
            );
            let evidence = runner.failure_evidence(&error, ENGINE);
            let detail = evidence.colmap.unwrap().detail();
            assert!(detail.contains("step=submodel_check outcome=io_error"));
            assert!(detail.contains("registered_images=unknown points_3d=unknown"));
            assert_eq!(detail.contains("exit_code=0"), !detach);
            assert_eq!(evidence.log.is_some(), !detach);
            assert!(runner
                .freeze_failure_log(&SplatError::Cancelled, ENGINE)
                .is_none());
        }
    }

    #[tokio::test]
    async fn successful_validation_and_restored_or_intervening_operations_have_no_native_log() {
        let root = tempfile::tempdir().unwrap();
        let (runner, path, observer) = fixture(root.path());
        let (_, output) = runner
            .colmap_call(ColmapStep::MapperInitialization, async {
                invocation(&observer, &path, 11, "completed");
                Ok(())
            })
            .await
            .unwrap();
        let error = SplatError::Process("rejected cached model".into());
        assert!(runner.freeze_failure_log(&error, ENGINE).is_none());
        runner
            .events
            .begin_application(PipelineStage::Reconstructing);
        runner.reject_colmap(ColmapStep::ModelAdoption, output, &error);
        let evidence = runner.failure_evidence(&error, ENGINE);
        assert!(evidence.log.is_none());
        assert!(evidence
            .colmap
            .unwrap()
            .detail()
            .contains("exit_code=unknown"));
        invocation(&observer, &path, 12, "later attempt");
        let mut restored = ColmapOutput::default();
        let error = runner
            .require_colmap_model(
                &mut restored,
                Ok(colmap::Selection {
                    model: None,
                    unusable_counts: None,
                }),
                NO_RESHOOT_MODEL,
            )
            .unwrap_err();
        let evidence = runner.failure_evidence(&error, ENGINE);
        assert!(evidence.log.is_none());
        assert!(evidence.colmap.unwrap().detail().contains(
            "outcome=no_usable_model exit_code=unknown registered_images=unknown points_3d=unknown"
        ));
    }

    #[test]
    fn process_summaries_use_native_operation_and_only_explicit_geometry_evidence() {
        for (command, code, marker, summary) in [
            (
                "mapper",
                1,
                "Failed to create any sparse model",
                "mapper_execution outcome=geometry_failure",
            ),
            (
                "mapper",
                1,
                "No good initial image pair found",
                "mapper_execution outcome=process_failure",
            ),
            (
                "feature_extractor",
                7,
                "crash",
                "feature_extraction outcome=process_failure",
            ),
            (
                "matches_importer",
                3,
                "unavailable",
                "matching outcome=process_failure",
            ),
        ] {
            let output = ProcessOutput {
                success: false,
                exit_code: Some(code),
                termination: ProcessTermination {
                    exit_code: Some(code),
                    ..Default::default()
                },
                stdout: String::new(),
                stderr: marker.into(),
            };
            let error = SplatError::EngineProcess(Box::new(
                crate::failure::EngineProcessFailure::from_output(
                    PipelineEngine::Colmap,
                    command,
                    &output,
                ),
            ));
            let detail = Summary::failure(&error).unwrap().detail();
            assert!(detail.contains(&format!("{summary} exit_code={code}")));
            assert!(detail.contains("registered_images=unknown points_3d=unknown"));
        }
    }
}
