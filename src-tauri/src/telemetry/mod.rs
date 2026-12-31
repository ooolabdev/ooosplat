mod event;
mod service;

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex, OnceLock,
    },
    time::Instant,
};

use crate::{
    error::SplatError,
    pipeline::{
        effectiveness::{
            PlannerEffectivenessTracker, PLANNER_EFFECTIVENESS_SCHEMA_VERSION, PLANNER_VERSION_V1,
        },
        EventKind, PipelineEvent, PipelineStage,
    },
    presets::Quality,
};

pub use event::{
    DurationBucket, FrameCountBucket, PlannerGeometryAssistance, TelemetryErrorCode,
    TelemetryEvent, TelemetryInputType, TelemetryPlannerOutcome, TelemetryQuality,
    TelemetryRunKind, TelemetryStage,
};
pub use service::{TelemetryDeliveryStatus, TelemetryPreferences, TelemetryService};

#[derive(Debug)]
struct StageTiming {
    active: Option<(PipelineStage, Instant)>,
    last_stage: Option<TelemetryStage>,
}

#[cfg(test)]
mod wire_tests;
#[cfg(test)]
pub(crate) use wire_tests::drain as drain_recording;

#[cfg(test)]
mod failure_stage_tests {
    use super::*;

    pub(super) fn mixed_failure(service: TelemetryService) {
        use crate::pipeline::inputs::{GenerationInputs, InputSource};
        let inputs = |sources: Vec<InputSource>| GenerationInputs::Materials {
            items: sources
                .into_iter()
                .enumerate()
                .map(|(index, source)| crate::pipeline::inputs::MaterialInput {
                    masks: None,
                    id: format!("input-{index}"),
                    source,
                    identity: None,
                    projection: Default::default(),
                    image_matching_strategy: Default::default(),
                    camera_relation: None,
                    confirmed_small_images: false,
                    confirmed_image_order: false,
                    frame_removal_fps: None,
                })
                .collect(),
        };
        let video = || InputSource::Video {
            path: "unused.mp4".into(),
        };
        let images = || InputSource::ImageFolder {
            path: "unused-images".into(),
        };
        assert_eq!(
            material_input_type(&inputs(vec![video(), video()])),
            Some(TelemetryInputType::Video)
        );
        assert_eq!(
            material_input_type(&inputs(vec![images(), images()])),
            Some(TelemetryInputType::Images)
        );
        let mixed = inputs(vec![video(), images()]);
        assert_eq!(material_input_type(&mixed), Some(TelemetryInputType::Mixed));
        let failed = PipelineTelemetrySession::new_with_planner_evaluation(
            service,
            Quality::Balanced,
            material_input_type(&mixed),
            TelemetryRunKind::New,
            true,
            Default::default(),
        );
        failed.generation_started();
        failed.generation_started();
        for progress in [0.0, 1.0] {
            failed.observe(&PipelineEvent::mapped(
                PipelineStage::ExtractingFeatures,
                progress,
                "fixture",
            ));
        }
        failed.observe(&PipelineEvent::mapped(
            PipelineStage::Matching,
            0.0,
            "fixture",
        ));
        failed.generation_failed(&SplatError::Process("PRIVATE mixed engine output".into()));
        failed.generation_failed(&SplatError::Process("duplicate".into()));
    }

    #[tokio::test]
    async fn mixed_inputs_report_started_and_terminal_events_without_a_fabricated_frame_plan() {
        let root = tempfile::tempdir().unwrap();
        let (service, captured) = TelemetryService::recording(root.path().join("telemetry.json"));
        service.enable_for_test().await;
        mixed_failure(service.clone());
        let completed = PipelineTelemetrySession::new_with_planner_evaluation(
            service,
            Quality::Balanced,
            None,
            TelemetryRunKind::Resume,
            true,
            Default::default(),
        );
        completed.generation_started();
        completed.generation_completed(100, 60, None);
        drop(completed);
        let events = wire_tests::drain(captured).await;
        assert_eq!(
            events
                .iter()
                .filter(|e| e["event"] == "generation_completed")
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|value| value["event"] == "generation_failed")
                .count(),
            1
        );
        let starts: Vec<_> = events
            .iter()
            .filter(|value| value["event"] == "generation_started")
            .collect();
        assert_eq!(starts.len(), 1);
        assert_eq!(starts[0]["properties"]["inputType"], "mixed");
        let outcomes: Vec<_> = events
            .iter()
            .filter(|value| value["event"] == "planner_evaluation")
            .map(|value| &value["properties"])
            .collect();
        assert_eq!(outcomes.len(), 2);
        let failed = outcomes.iter().find(|p| p["outcome"] == "failed").unwrap();
        assert_eq!(failed["inputType"], "mixed");
        assert_eq!(failed["failureStage"], "matching");
        assert!(failed["stageDurations"]["matchingMs"].is_number());
        let stages: Vec<_> = events
            .iter()
            .filter(|e| e["event"] == "pipeline_stage_completed")
            .map(|e| e["properties"]["stage"].as_str().unwrap())
            .collect();
        assert_eq!(stages, ["extracting_features"]);
        let resumed = outcomes
            .iter()
            .find(|p| p["outcome"] == "completed")
            .unwrap();
        assert!(resumed.get("inputType").is_none());
        assert_eq!(resumed["runKind"], "resume");
        assert!(outcomes.iter().all(|p| p["framePlan"].is_null()));
    }

    #[tokio::test]
    async fn completed_stage_does_not_erase_the_failure_location() {
        let root = tempfile::tempdir().unwrap();
        let (service, _) = TelemetryService::recording(root.path().join("telemetry.json"));
        service.preferences().await.unwrap();
        let session =
            PipelineTelemetrySession::new(service, Quality::High, TelemetryInputType::Images);
        session.observe(&PipelineEvent::mapped(
            PipelineStage::TrainingSplats,
            0.0,
            "start",
        ));
        session.observe(&PipelineEvent::mapped(
            PipelineStage::TrainingSplats,
            1.0,
            "done",
        ));
        assert!(session.timing.lock().unwrap().active.is_none());
        let mut log = PipelineEvent::mapped(PipelineStage::Matching, 0.0, "late log");
        log.kind = EventKind::Log;
        session.observe(&log);
        session.observe(&PipelineEvent::mapped(PipelineStage::Failed, 1.0, "failed"));
        assert_eq!(
            session.current_stage(),
            Some(TelemetryStage::TrainingSplats)
        );
    }
}

struct PlannerTelemetryRun {
    run_id: uuid::Uuid,
    run_kind: TelemetryRunKind,
    planner_enabled: bool,
    tracker: PlannerEffectivenessTracker,
    geometry_assistance: Mutex<Option<PlannerGeometryAssistance>>,
    emitted: AtomicBool,
}

/// Side-channel observer for one generation run. It consumes the existing public stage events
/// and never influences pipeline control flow or results.
pub struct PipelineTelemetrySession {
    service: TelemetryService,
    quality: TelemetryQuality,
    input_type: Option<TelemetryInputType>,
    started: Instant,
    timing: Mutex<StageTiming>,
    entered_execution: OnceLock<Instant>,
    execution_end: OnceLock<Instant>,
    finished: AtomicBool,
    planner_run: Option<PlannerTelemetryRun>,
}

impl PipelineTelemetrySession {
    pub fn new(
        service: TelemetryService,
        quality: Quality,
        input_type: TelemetryInputType,
    ) -> Self {
        Self::new_for_input(service, quality, Some(input_type))
    }

    /// Basic events do not require scalar frame-plan metrics.
    pub(crate) fn new_for_input(
        service: TelemetryService,
        quality: Quality,
        input_type: Option<TelemetryInputType>,
    ) -> Self {
        Self {
            service,
            quality: quality.into(),
            input_type,
            started: Instant::now(),
            timing: Mutex::new(StageTiming {
                active: None,
                last_stage: None,
            }),
            entered_execution: OnceLock::new(),
            execution_end: OnceLock::new(),
            finished: AtomicBool::new(false),
            planner_run: None,
        }
    }

    pub fn new_with_planner_evaluation(
        service: TelemetryService,
        quality: Quality,
        input_type: impl Into<Option<TelemetryInputType>>,
        run_kind: TelemetryRunKind,
        planner_enabled: bool,
        tracker: PlannerEffectivenessTracker,
    ) -> Self {
        Self {
            service,
            quality: quality.into(),
            input_type: input_type.into(),
            started: Instant::now(),
            timing: Mutex::new(StageTiming {
                active: None,
                last_stage: None,
            }),
            entered_execution: OnceLock::new(),
            execution_end: OnceLock::new(),
            finished: AtomicBool::new(false),
            planner_run: Some(PlannerTelemetryRun {
                run_id: uuid::Uuid::new_v4(),
                run_kind,
                planner_enabled,
                tracker,
                geometry_assistance: Mutex::new(None),
                emitted: AtomicBool::new(false),
            }),
        }
    }

    pub fn generation_started(&self) {
        self.enter_execution(false);
    }

    /// A checkpoint continuation does real work but belongs to an already
    /// counted generation attempt. Admission failures after entry still count.
    pub(crate) fn enter_execution(&self, after_wait: bool) {
        if self.entered_execution.set(Instant::now()).is_err() || after_wait {
            return;
        }
        let Some(input_type) = self.input_type else {
            return;
        };
        self.service.track(TelemetryEvent::GenerationStarted {
            quality_preset: self.quality,
            input_type,
        });
    }

    /// Stop measuring at worker exit, before diagnostics and durable wait
    /// recovery decide whether this run really ended the generation.
    pub(crate) fn end_execution(&self) {
        self.execution_end.get_or_init(Instant::now);
    }

    /// Capture only the terminal, run-matched observation. A run with no
    /// observations yet can still truthfully report that training was not reached.
    pub(crate) fn observe_run_geometry(
        &self,
        observations: Option<&crate::pipeline::run_observation::RunObservations>,
    ) {
        if let Some(run) = &self.planner_run {
            let summary = observations
                .map(PlannerGeometryAssistance::from)
                .unwrap_or_else(|| {
                    PlannerGeometryAssistance::from(
                        &crate::pipeline::run_observation::RunObservations::default(),
                    )
                });
            *run.geometry_assistance
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = Some(summary);
        }
    }

    pub fn observe(&self, event: &PipelineEvent) {
        if self.finished.load(Ordering::Acquire) || event.kind != EventKind::Stage {
            return;
        }
        let Some(stage) = TelemetryStage::from_pipeline(event.stage) else {
            return;
        };
        let now = Instant::now();
        let mut timing = self
            .timing
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        timing.last_stage = Some(stage);

        if timing
            .active
            .as_ref()
            .is_some_and(|(active, _)| *active != event.stage)
        {
            self.finish_stage(timing.active.take(), true);
        }

        // A standalone 100% checkpoint or a repeated endpoint has no
        // measured work in this run. Only an earlier progress event starts it.
        if !event
            .stage_progress
            .is_some_and(|progress| progress >= 99.999)
        {
            timing.active.get_or_insert((event.stage, now));
        } else if !matches!(
            event.substage.as_deref(),
            Some("panoramaTrainingPreparation" | "panoramaTrainingValidation")
        ) {
            self.finish_stage(timing.active.take(), true);
        }
    }

    pub fn generation_completed(
        &self,
        total_duration_ms: u64,
        frame_count: u64,
        source_duration_seconds: Option<f64>,
    ) {
        if self.finished.swap(true, Ordering::AcqRel) {
            return;
        }
        self.flush_active_stage(true);
        self.service.track(TelemetryEvent::GenerationCompleted {
            quality_preset: self.quality,
            total_duration_ms,
            frame_count_bucket: FrameCountBucket::from_count(frame_count),
            duration_bucket: source_duration_seconds.map(DurationBucket::from_seconds),
        });
        self.emit_planner_evaluation(TelemetryPlannerOutcome::Completed, None, None);
    }

    pub fn generation_failed(&self, error: &SplatError) {
        if self.finished.swap(true, Ordering::AcqRel) {
            return;
        }
        // An unsupported new selection never started a generation attempt.
        // Do not turn its UI/MCP admission rejection into a failed-task event.
        if matches!(error, SplatError::Cancelled | SplatError::StageStopped(_))
            || (self.entered_execution.get().is_none()
                && matches!(
                    error,
                    SplatError::InputAdmission(_) | SplatError::GeometryUnavailable { .. }
                ))
        {
            return;
        }
        let stage = self.current_stage();
        self.flush_active_stage(false);
        let error_code = safe_error_code(error, stage);
        self.service
            .track(TelemetryEvent::GenerationFailed { stage, error_code });
        self.emit_planner_evaluation(TelemetryPlannerOutcome::Failed, stage, Some(error_code));
    }

    pub fn elapsed_ms(&self) -> u64 {
        self.measured_ms(*self.entered_execution.get().unwrap_or(&self.started))
    }

    fn measured_ms(&self, since: Instant) -> u64 {
        self.execution_end
            .get()
            .copied()
            .unwrap_or_else(Instant::now)
            .saturating_duration_since(since)
            .as_millis() as u64
    }

    fn current_stage(&self) -> Option<TelemetryStage> {
        self.timing
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last_stage
    }

    fn finish_stage(&self, active: Option<(PipelineStage, Instant)>, completed: bool) {
        let Some((stage, started)) = active else {
            return;
        };
        let duration_ms = self.measured_ms(started);
        if let Some(run) = &self.planner_run {
            run.tracker.record_stage_duration(stage, duration_ms);
        }
        if completed {
            if let Some(stage) = TelemetryStage::from_pipeline(stage) {
                self.service
                    .track(TelemetryEvent::PipelineStageCompleted { stage, duration_ms });
            }
        }
    }

    fn flush_active_stage(&self, completed: bool) {
        let active = self
            .timing
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .active
            .take();
        self.finish_stage(active, completed);
    }

    fn emit_planner_evaluation(
        &self,
        outcome: TelemetryPlannerOutcome,
        failure_stage: Option<TelemetryStage>,
        error_code: Option<TelemetryErrorCode>,
    ) {
        let Some(run) = &self.planner_run else {
            return;
        };
        if run
            .emitted
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        self.service.track(TelemetryEvent::PlannerEvaluation {
            planner_schema_version: PLANNER_EFFECTIVENESS_SCHEMA_VERSION,
            run_id: run.run_id,
            run_kind: run.run_kind,
            outcome,
            planner_enabled: run.planner_enabled,
            planner_version: run.planner_enabled.then_some(PLANNER_VERSION_V1),
            quality_preset: self.quality,
            input_type: self.input_type,
            total_duration_ms: self.elapsed_ms(),
            failure_stage,
            error_code,
            snapshot: Box::new(run.tracker.snapshot()),
            geometry_assistance: run
                .geometry_assistance
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone(),
        });
    }
}

pub(crate) fn material_input_type(
    inputs: &crate::pipeline::inputs::GenerationInputs,
) -> Option<TelemetryInputType> {
    use crate::pipeline::inputs::{GenerationInputs, InputSource};
    let items = match inputs {
        // An imported reconstruction supplies registered photographs. The
        // existing image bucket requires neither a video nor a frame plan.
        GenerationInputs::Colmap { .. } => return Some(TelemetryInputType::Images),
        GenerationInputs::Materials { items } => items,
    };
    if items.is_empty() {
        return None;
    }
    if items
        .iter()
        .all(|item| matches!(item.source, InputSource::Video { .. }))
    {
        Some(TelemetryInputType::Video)
    } else if items
        .iter()
        .all(|item| !matches!(item.source, InputSource::Video { .. }))
    {
        Some(TelemetryInputType::Images)
    } else {
        Some(TelemetryInputType::Mixed)
    }
}

fn geometry_operation_code(detail: &str) -> Option<TelemetryErrorCode> {
    match detail {
        crate::error::GEOMETRY_INFERENCE_FAILURE => Some(TelemetryErrorCode::MogeInferenceFailed),
        crate::error::GEOMETRY_COMPUTE_FAILURE => Some(TelemetryErrorCode::GeometryComputeFailed),
        _ => None,
    }
}

fn geometry_error_code(
    error: &SplatError,
    operation: Option<TelemetryErrorCode>,
) -> TelemetryErrorCode {
    match error {
        SplatError::Diagnostic { source, detail } => {
            geometry_error_code(source, geometry_operation_code(detail).or(operation))
        }
        SplatError::MapperInitializationEvidence { source, .. } => {
            geometry_error_code(source, operation)
        }
        // The inference protocol uses InvalidData without an OS code for
        // semantic/receipt validation. It is not a disk or permissions error.
        SplatError::Io(e)
            if e.raw_os_error().is_none() && e.kind() == std::io::ErrorKind::InvalidData =>
        {
            operation.unwrap_or(TelemetryErrorCode::Unknown)
        }
        SplatError::Io(_)
        | SplatError::EngineMissing(_)
        | SplatError::GeometryUnavailable { .. }
        | SplatError::UnsupportedEngine(_)
        | SplatError::EngineStart { .. }
        | SplatError::InputAdmission(_)
        | SplatError::InvalidVideo(_)
        | SplatError::InvalidPath(_) => safe_error_code(error, None),
        // A worker message can contain the word OOM. It is never Brush evidence.
        SplatError::Process(message)
            if {
                let msg = message.to_ascii_lowercase();
                msg.contains("no space left on device") || msg.contains("disk full")
            } =>
        {
            TelemetryErrorCode::DiskSpaceLow
        }
        // Only explicitly identified auxiliary operations get a new code.
        // Broad preparation/publication contexts remain unknown.
        _ => operation.unwrap_or(TelemetryErrorCode::Unknown),
    }
}

fn safe_error_code(error: &SplatError, stage: Option<TelemetryStage>) -> TelemetryErrorCode {
    match error {
        // Geometry shares the training timeline, not the Brush process. A CPU
        // or WebGPU worker failure must never inflate the Brush/OOM bucket.
        SplatError::Diagnostic { source, detail } if crate::error::geometry_operation(detail) => {
            geometry_error_code(source, geometry_operation_code(detail))
        }
        SplatError::Diagnostic { source, .. }
        | SplatError::MapperInitializationEvidence { source, .. } => safe_error_code(source, stage),
        SplatError::EngineMissing(_)
        | SplatError::EngineStart { .. }
        | SplatError::GeometryUnavailable { .. }
        | SplatError::UnsupportedEngine(_) => TelemetryErrorCode::EngineUnavailable,
        SplatError::ProjectNotFound
        | SplatError::SmallImageSet { .. }
        | SplatError::LockedStage { .. }
        | SplatError::InputAdmission(_)
        | SplatError::InvalidVideo(_)
        | SplatError::InvalidPath(_) => TelemetryErrorCode::InvalidInput,
        SplatError::Io(io_error) => {
            if io_error.raw_os_error() == Some(112)
                || io_error.kind() == std::io::ErrorKind::StorageFull
            {
                TelemetryErrorCode::DiskSpaceLow
            } else {
                TelemetryErrorCode::IoFailed
            }
        }
        SplatError::Json(_) => TelemetryErrorCode::Unknown,
        SplatError::Cancelled | SplatError::StageStopped(_) => TelemetryErrorCode::Unknown,
        SplatError::BrushOutOfMemory(_) => TelemetryErrorCode::BrushOutOfMemory,
        SplatError::BrushDeviceLost(_) => TelemetryErrorCode::BrushDeviceLost,
        SplatError::EngineProcess(failure)
            if matches!(
                failure.brush_failure_reason,
                Some(crate::failure::BrushFailureReason::FinalExport { .. })
            ) =>
        {
            match failure.brush_failure_reason {
                Some(crate::failure::BrushFailureReason::FinalExport {
                    reported_os_error: Some(112),
                    ..
                }) => TelemetryErrorCode::DiskSpaceLow,
                Some(crate::failure::BrushFailureReason::FinalExport {
                    reported_os_error: Some(_),
                    ..
                }) => TelemetryErrorCode::IoFailed,
                _ => TelemetryErrorCode::BrushFailed,
            }
        }
        SplatError::EngineProcess(failure) => match failure.classification.kind {
            Some("brush_out_of_memory") => TelemetryErrorCode::BrushOutOfMemory,
            Some("brush_device_lost") => TelemetryErrorCode::BrushDeviceLost,
            Some("mapper_storage")
                if failure.detail.to_ascii_lowercase().contains("disk full")
                    || failure
                        .detail
                        .to_ascii_lowercase()
                        .contains("no space left") =>
            {
                TelemetryErrorCode::DiskSpaceLow
            }
            _ if failure.engine == crate::pipeline::PipelineEngine::Brush => {
                TelemetryErrorCode::BrushFailed
            }
            _ if failure.engine == crate::pipeline::PipelineEngine::Colmap => {
                match failure.operation.as_str() {
                    "feature_extractor" => TelemetryErrorCode::ColmapFeatureFailed,
                    "sequential_matcher" | "exhaustive_matcher" | "matches_importer" => {
                        TelemetryErrorCode::ColmapMatchingFailed
                    }
                    _ => TelemetryErrorCode::ColmapMapperFailed,
                }
            }
            _ => TelemetryErrorCode::Unknown,
        },
        SplatError::Process(detail) => {
            let normalized = detail.to_ascii_lowercase();
            if stage == Some(TelemetryStage::TrainingSplats) && crate::failure::gpu_oom(detail) {
                return TelemetryErrorCode::BrushOutOfMemory;
            }
            if normalized.contains("no space")
                || normalized.contains("disk full")
                || detail.contains("磁盘空间")
            {
                return TelemetryErrorCode::DiskSpaceLow;
            }
            if detail.contains("低于 50%") || detail.contains("注册率过低") {
                return TelemetryErrorCode::LowRegisteredImages;
            }
            match stage {
                Some(TelemetryStage::ProbingVideo) => TelemetryErrorCode::FfprobeFailed,
                Some(TelemetryStage::ExtractingFrames) => TelemetryErrorCode::FfmpegFailed,
                Some(TelemetryStage::ExtractingFeatures) => TelemetryErrorCode::ColmapFeatureFailed,
                Some(TelemetryStage::Matching) => TelemetryErrorCode::ColmapMatchingFailed,
                Some(TelemetryStage::Reconstructing | TelemetryStage::ValidatingReconstruction) => {
                    TelemetryErrorCode::ColmapMapperFailed
                }
                Some(TelemetryStage::TrainingSplats) => TelemetryErrorCode::BrushFailed,
                Some(TelemetryStage::Exporting | TelemetryStage::Unknown) | None => {
                    TelemetryErrorCode::Unknown
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::{EventLevel, PipelineEngine};

    #[tokio::test]
    async fn input_admission_does_not_emit_generation_failure_or_planner_summary() {
        let root = tempfile::tempdir().unwrap();
        let (service, events) = TelemetryService::recording(root.path().join("telemetry.json"));
        service.enable_for_test().await;
        for reason in [
            crate::error::InputAdmissionReason::ColmapDisabled,
            crate::error::InputAdmissionReason::UnsupportedInput,
            crate::error::InputAdmissionReason::InsufficientImages,
        ] {
            let session = PipelineTelemetrySession::new_with_planner_evaluation(
                service.clone(),
                Quality::Balanced,
                TelemetryInputType::Images,
                TelemetryRunKind::New,
                true,
                PlannerEffectivenessTracker::default(),
            );
            let error = SplatError::InputAdmission(reason);
            assert_eq!(
                safe_error_code(&error, None),
                TelemetryErrorCode::InvalidInput
            );
            session.generation_failed(&error);
            assert!(session.finished.load(Ordering::Acquire));
            assert!(!session
                .planner_run
                .as_ref()
                .unwrap()
                .emitted
                .load(Ordering::Acquire));
            session.generation_failed(&SplatError::Process("late failure".into()));
            session.generation_completed(1, 30, None);
        }
        tokio::task::yield_now().await;
        assert!(events.lock().unwrap().is_empty());
    }

    #[test]
    fn engine_failure_telemetry_keeps_existing_codes_without_cross_engine_oom_guesses() {
        for (engine, text, expected) in [
            (
                PipelineEngine::Brush,
                "wgpu error: Out of Memory\nAn IO error happened",
                TelemetryErrorCode::BrushOutOfMemory,
            ),
            (
                PipelineEngine::Brush,
                "BufferTooBig(2290420416)",
                TelemetryErrorCode::BrushFailed,
            ),
            (
                PipelineEngine::Brush,
                "VK_ERROR_DEVICE_LOST",
                TelemetryErrorCode::BrushDeviceLost,
            ),
            (
                PipelineEngine::Colmap,
                "wgpu error: Out of Memory",
                TelemetryErrorCode::ColmapMapperFailed,
            ),
        ] {
            let output = crate::process::ProcessOutput {
                success: false,
                exit_code: Some(101),
                termination: Default::default(),
                stdout: String::new(),
                stderr: text.into(),
            };
            let failure =
                crate::failure::EngineProcessFailure::from_output(engine, "mapper", &output);
            let error = SplatError::EngineProcess(Box::new(failure));
            assert_eq!(
                safe_error_code(&error, Some(TelemetryStage::TrainingSplats)),
                expected
            );
        }
    }

    #[tokio::test]
    async fn geometry_execution_uses_existing_anonymous_codes_without_sending_run_facts() {
        let root = tempfile::tempdir().unwrap();
        let (service, wire) = TelemetryService::recording(root.path().join("preferences.json"));
        service.enable_for_test().await;
        let make_session = || {
            PipelineTelemetrySession::new_with_planner_evaluation(
                service.clone(),
                Quality::Fast,
                TelemetryInputType::Images,
                TelemetryRunKind::New,
                true,
                Default::default(),
            )
        };
        make_session().generation_failed(&SplatError::GeometryUnavailable {
            detail: "admission".into(),
        });
        for (error, expected) in [
            (
                SplatError::Process("MoGe worker VK_ERROR_OUT_OF_DEVICE_MEMORY".into()),
                TelemetryErrorCode::Unknown,
            ),
            (
                SplatError::Io(std::io::Error::from_raw_os_error(112)),
                TelemetryErrorCode::DiskSpaceLow,
            ),
            (
                SplatError::Io(std::io::Error::from_raw_os_error(5)),
                TelemetryErrorCode::IoFailed,
            ),
            (
                SplatError::GeometryUnavailable {
                    detail: "missing model resource".into(),
                },
                TelemetryErrorCode::EngineUnavailable,
            ),
        ] {
            let session = make_session();
            let e = error.in_geometry_operation(crate::error::GEOMETRY_PREPARATION);
            assert_eq!(
                safe_error_code(&e, Some(TelemetryStage::TrainingSplats)),
                expected
            );
            let report = crate::failure::classify(Some(PipelineStage::TrainingSplats), &e);
            assert_eq!(report.engine, Some(PipelineEngine::System));
            session.observe(&stage_event(PipelineStage::TrainingSplats, 0.));
            session.generation_failed(&e);
            session.generation_failed(&e);
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                {
                    let events = wire.lock().unwrap();
                    if ["planner_evaluation", "generation_failed"]
                        .iter()
                        .all(|kind| events.iter().filter(|e| e["event"] == *kind).count() == 4)
                    {
                        break;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let events = wire.lock().unwrap();
        for kind in ["planner_evaluation", "generation_failed"] {
            let mut codes: Vec<_> = events
                .iter()
                .filter(|e| e["event"] == kind)
                .map(|e| e["properties"]["errorCode"].as_str().unwrap())
                .collect();
            codes.sort();
            assert_eq!(
                codes,
                [
                    "disk_space_low",
                    "engine_unavailable",
                    "io_failed",
                    "unknown"
                ]
            );
        }
        let bytes = serde_json::to_string(&*events).unwrap();
        for forbidden in [
            "MoGe",
            "geometry",
            "run_observations",
            "freeSpace",
            "confirmedFailureSplats",
            "webgpu",
        ] {
            assert!(!bytes.contains(forbidden), "{forbidden}");
        }
    }

    #[tokio::test]
    async fn geometry_terminal_failures_and_successful_fallback_use_only_approved_codes() {
        use crate::error::{
            GEOMETRY_COMPUTE_FAILURE, GEOMETRY_INFERENCE_FAILURE, GEOMETRY_PREPARATION,
        };
        use crate::pipeline::{
            geometry_supervision::MogeFailureKind,
            run_observation::{Fact, GeometryMode, RunObservations},
        };
        let root = tempfile::tempdir().unwrap();
        let (service, wire) = TelemetryService::recording(root.path().join("preferences.json"));
        service.enable_for_test().await;
        let session = || {
            PipelineTelemetrySession::new_with_planner_evaluation(
                service.clone(),
                Quality::Fast,
                TelemetryInputType::Images,
                TelemetryRunKind::New,
                true,
                Default::default(),
            )
        };

        // An entry rejection is not an accepted run.
        session().generation_failed(&SplatError::GeometryUnavailable {
            detail: "private resource detail".into(),
        });
        let cases = [
            (
                SplatError::Process("private inference OOM detail".into())
                    .in_geometry_operation(GEOMETRY_INFERENCE_FAILURE),
                TelemetryErrorCode::MogeInferenceFailed,
                "moge_inference_failed",
            ),
            (
                SplatError::Process("private vote failure detail".into())
                    .in_geometry_operation(GEOMETRY_COMPUTE_FAILURE),
                TelemetryErrorCode::GeometryComputeFailed,
                "geometry_compute_failed",
            ),
            (
                SplatError::Io(std::io::Error::from_raw_os_error(112))
                    .in_geometry_operation(GEOMETRY_INFERENCE_FAILURE),
                TelemetryErrorCode::DiskSpaceLow,
                "disk_space_low",
            ),
            (
                SplatError::Io(std::io::Error::from_raw_os_error(5))
                    .in_geometry_operation(GEOMETRY_COMPUTE_FAILURE),
                TelemetryErrorCode::IoFailed,
                "io_failed",
            ),
            (
                SplatError::GeometryUnavailable {
                    detail: "private resource detail".into(),
                },
                TelemetryErrorCode::EngineUnavailable,
                "engine_unavailable",
            ),
        ];
        let expected_wire: Vec<_> = cases.iter().map(|(_, _, code)| *code).collect();
        for (error, expected, _) in cases {
            // Also exercise unwrapped GeometryUnavailable after admission.
            let error = if matches!(error, SplatError::GeometryUnavailable { .. }) {
                error
            } else {
                error.in_geometry_operation(GEOMETRY_PREPARATION)
            };
            assert_eq!(
                safe_error_code(&error, Some(TelemetryStage::TrainingSplats)),
                expected
            );
            let s = session();
            s.generation_started();
            s.observe_run_geometry(None);
            s.generation_failed(&error);
            s.generation_failed(&error);
        }
        let cancelled = session();
        cancelled.generation_started();
        cancelled.generation_failed(&SplatError::Cancelled);

        let mut observations = RunObservations::default();
        observations.apply(Fact::Requested(true));
        observations.apply(Fact::GeometryRgbFallback(
            MogeFailureKind::GeometryComputeFailed,
        ));
        observations.apply(Fact::BrushStarted {
            oom_retry: false,
            cap: None,
            geometry_mode: Some(GeometryMode::Off),
        });
        let success = session();
        success.generation_started();
        success.observe_run_geometry(Some(&observations));
        success.generation_completed(100, 20, None);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let ready = {
                    let events = wire.lock().unwrap();
                    events
                        .iter()
                        .filter(|e| e["event"] == "planner_evaluation")
                        .count()
                        == expected_wire.len() + 1
                        && events
                            .iter()
                            .filter(|e| e["event"] == "generation_failed")
                            .count()
                            == expected_wire.len()
                        && events.iter().any(|e| e["event"] == "generation_completed")
                };
                if ready {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let events = wire.lock().unwrap();
        let expected: std::collections::BTreeSet<_> = expected_wire.into_iter().collect();
        for kind in ["planner_evaluation", "generation_failed"] {
            let actual: std::collections::BTreeSet<_> = events
                .iter()
                .filter(|e| e["event"] == kind)
                .filter_map(|e| e["properties"]["errorCode"].as_str())
                .collect();
            assert_eq!(actual, expected);
        }
        let completed = events
            .iter()
            .find(|e| {
                e["event"] == "planner_evaluation" && e["properties"]["outcome"] == "completed"
            })
            .unwrap();
        assert!(completed["properties"]["errorCode"].is_null());
        let geometry = &completed["properties"]["geometryAssistance"];
        assert_eq!(geometry["requested"], true);
        assert_eq!(geometry["mode"], "off");
        assert_eq!(geometry["rgbFallbackReason"], "geometry_compute_failed");
        assert!(!serde_json::to_string(&*events).unwrap().contains("private"));
    }

    #[test]
    fn final_export_io_keeps_existing_codes_and_real_success_exit_status() {
        for (code, expected) in [
            (112, TelemetryErrorCode::DiskSpaceLow),
            (5, TelemetryErrorCode::IoFailed),
        ] {
            let output = crate::process::ProcessOutput {
                success: true,
                exit_code: Some(0),
                termination: crate::process::ProcessTermination {
                    exit_code: Some(0),
                    ..Default::default()
                },
                stdout: String::new(),
                stderr: String::new(),
            };
            let mut failure = crate::failure::EngineProcessFailure::from_output(
                PipelineEngine::Brush,
                "train",
                &output,
            );
            failure.brush_failure_reason = Some(crate::failure::BrushFailureReason::FinalExport {
                iteration: 8000,
                reported_os_error: Some(code),
            });
            assert_eq!(failure.termination.exit_code, Some(0));
            let error = SplatError::EngineProcess(Box::new(failure));
            assert_eq!(
                safe_error_code(&error, Some(TelemetryStage::TrainingSplats)),
                expected
            );
            assert!(!error.is_brush_oom());
        }
    }

    fn stage_event(stage: PipelineStage, stage_progress: f32) -> PipelineEvent {
        PipelineEvent {
            operation: None,
            task_id: None,
            run_id: None,
            revision: 0,
            sequence: 1,
            timestamp: chrono::Utc::now(),
            kind: EventKind::Stage,
            level: EventLevel::Info,
            stage,
            engine: Some(PipelineEngine::System),
            substage: None,
            progress: stage_progress,
            stage_progress: Some(stage_progress),
            indeterminate: false,
            message: "local-only UI message".into(),
            current: None,
            total: None,
            unit: None,
            elapsed_ms: 0,
            acceleration: None,
            runtime: None,
        }
    }

    #[test]
    fn safe_error_mapping_never_returns_raw_details() {
        let error =
            SplatError::Process(r#"COLMAP failed for C:\Users\someone\private\video.mp4"#.into());
        assert_eq!(
            safe_error_code(&error, Some(TelemetryStage::ExtractingFeatures)),
            TelemetryErrorCode::ColmapFeatureFailed
        );
    }

    #[test]
    fn retry_preparation_context_preserves_io_telemetry_codes() {
        let denied = SplatError::Io(std::io::Error::from_raw_os_error(5))
            .with_io_diagnostic("retry_preparation_operation=archive_retry_cache");
        assert_eq!(safe_error_code(&denied, None), TelemetryErrorCode::IoFailed);

        let full = SplatError::Io(std::io::Error::from_raw_os_error(112))
            .with_io_diagnostic("retry_preparation_operation=write_retry_archive_progress");
        assert_eq!(
            safe_error_code(&full, None),
            TelemetryErrorCode::DiskSpaceLow
        );
    }

    #[test]
    fn cancellation_is_not_a_failure_code() {
        assert_eq!(
            safe_error_code(&SplatError::Cancelled, None),
            TelemetryErrorCode::Unknown
        );
    }

    #[test]
    fn panorama_preparation_does_not_complete_the_training_telemetry_stage() {
        let directory = tempfile::tempdir().unwrap();
        let (service, _) = TelemetryService::recording(directory.path().join("telemetry.json"));
        let session =
            PipelineTelemetrySession::new(service, Quality::Fast, TelemetryInputType::Video);
        let mut event = stage_event(PipelineStage::TrainingSplats, 0.0);
        event.substage = Some("panoramaTrainingPreparation".into());
        session.observe(&event);
        event.stage_progress = Some(100.0);
        event.substage = Some("panoramaTrainingValidation".into());
        session.observe(&event);
        assert!(session.timing.lock().unwrap().active.is_some());
        event.substage = Some("training".into());
        event.stage_progress = Some(0.0);
        session.observe(&event);
        assert!(session.timing.lock().unwrap().active.is_some());
        event.stage_progress = Some(100.0);
        session.observe(&event);
        assert!(session.timing.lock().unwrap().active.is_none());
    }

    #[test]
    fn brush_device_loss_has_a_dedicated_privacy_safe_code() {
        assert_eq!(
            safe_error_code(
                &SplatError::BrushDeviceLost("private driver detail".into()),
                Some(TelemetryStage::TrainingSplats),
            ),
            TelemetryErrorCode::BrushDeviceLost
        );
        assert_eq!(
            serde_json::to_value(TelemetryErrorCode::BrushDeviceLost).unwrap(),
            "brush_device_lost"
        );
    }

    #[tokio::test]
    async fn pipeline_observer_emits_structured_stage_duration_without_message() {
        let directory = tempfile::tempdir().unwrap();
        let (service, events) =
            TelemetryService::recording(directory.path().join("telemetry.json"));
        service.enable_for_test().await;
        let session =
            PipelineTelemetrySession::new(service, Quality::Balanced, TelemetryInputType::Video);
        session.observe(&stage_event(PipelineStage::ExtractingFrames, 0.0));
        session.observe(&stage_event(PipelineStage::ExtractingFrames, 100.0));
        for _ in 0..50 {
            if events
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .iter()
                .any(|value| value["event"] == "pipeline_stage_completed")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        let recorded = events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let stage = recorded
            .iter()
            .find(|value| value["event"] == "pipeline_stage_completed")
            .unwrap();
        assert_eq!(stage["properties"]["stage"], "extracting_frames");
        assert!(stage.get("message").is_none());
        assert!(stage.get("path").is_none());
    }

    #[tokio::test]
    async fn planner_evaluation_is_terminal_idempotent_and_cancellation_is_excluded() {
        let directory = tempfile::tempdir().unwrap();
        let (service, events) =
            TelemetryService::recording(directory.path().join("telemetry.json"));
        service.enable_for_test().await;
        let session = PipelineTelemetrySession::new_with_planner_evaluation(
            service,
            Quality::High,
            TelemetryInputType::Images,
            TelemetryRunKind::Resume,
            true,
            PlannerEffectivenessTracker::default(),
        );
        session.generation_completed(100, 30, None);
        session.generation_completed(100, 30, None);
        session.generation_failed(&SplatError::Process("late failure".into()));

        for _ in 0..50 {
            if events
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .iter()
                .any(|value| value["event"] == "planner_evaluation")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        {
            let recorded = events
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let evaluations = recorded
                .iter()
                .filter(|value| value["event"] == "planner_evaluation")
                .collect::<Vec<_>>();
            assert_eq!(evaluations.len(), 1);
            assert_eq!(evaluations[0]["properties"]["runKind"], "resume");
            assert_eq!(evaluations[0]["properties"]["outcome"], "completed");
            assert_eq!(
                recorded
                    .iter()
                    .filter(|event| event["event"] == "generation_completed")
                    .count(),
                1
            );
            assert!(!recorded
                .iter()
                .any(|event| event["event"] == "generation_failed"));
        }

        let cancelled = PipelineTelemetrySession::new_with_planner_evaluation(
            session.service.clone(),
            Quality::High,
            TelemetryInputType::Images,
            TelemetryRunKind::New,
            true,
            PlannerEffectivenessTracker::default(),
        );
        cancelled.generation_failed(&SplatError::Cancelled);
        cancelled.generation_completed(100, 30, None);
        assert!(cancelled.finished.load(Ordering::Acquire));

        let failed = PipelineTelemetrySession::new_with_planner_evaluation(
            session.service.clone(),
            Quality::High,
            TelemetryInputType::Images,
            TelemetryRunKind::New,
            true,
            PlannerEffectivenessTracker::default(),
        );
        failed.generation_failed(&SplatError::BrushDeviceLost("fixture".into()));
        failed.generation_failed(&SplatError::BrushDeviceLost("duplicate".into()));
        failed.generation_completed(100, 30, None);
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let ready = {
                    let events = events.lock().unwrap();
                    events
                        .iter()
                        .filter(|event| event["event"] == "planner_evaluation")
                        .count()
                        == 2
                        && events
                            .iter()
                            .filter(|event| event["event"] == "generation_failed")
                            .count()
                            == 1
                };
                if ready {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let recorded = events.lock().unwrap();
        assert_eq!(
            recorded
                .iter()
                .filter(|event| event["event"] == "generation_completed")
                .count(),
            1
        );
        assert_eq!(
            recorded
                .iter()
                .filter(|event| event["event"] == "generation_failed")
                .count(),
            1
        );
    }

    #[test]
    fn resume_checkpoint_events_do_not_invent_stage_duration() {
        let directory = tempfile::tempdir().unwrap();
        let (service, _) = TelemetryService::recording(directory.path().join("telemetry.json"));
        let tracker = PlannerEffectivenessTracker::default();
        let session = PipelineTelemetrySession::new_with_planner_evaluation(
            service,
            Quality::Balanced,
            TelemetryInputType::Video,
            TelemetryRunKind::Resume,
            true,
            tracker.clone(),
        );
        session.observe(&stage_event(PipelineStage::ExtractingFeatures, 100.0));

        assert_eq!(
            tracker.snapshot().stage_durations.extracting_features_ms,
            None
        );
    }

    #[tokio::test]
    async fn stage_recording_excludes_cached_endpoints_and_keeps_failed_work_in_planner_only() {
        use std::time::Duration;
        for (kind, progress, failed, completions) in [
            (TelemetryRunKind::New, &[0., 100.][..], false, 1),
            (TelemetryRunKind::Resume, &[100., 100.][..], false, 0),
            (
                TelemetryRunKind::Resume,
                &[100., 0., 90., 100., 100.][..],
                false,
                1,
            ),
            (
                TelemetryRunKind::Resume,
                &[0., 60., 0., 100., 100.][..],
                false,
                1,
            ),
            (TelemetryRunKind::Resume, &[0., 40.][..], true, 0),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (service, recorded) =
                TelemetryService::recording(dir.path().join("telemetry.json"));
            service.enable_for_test().await;
            let session = PipelineTelemetrySession::new_with_planner_evaluation(
                service,
                Quality::Fast,
                TelemetryInputType::Video,
                kind,
                true,
                Default::default(),
            );
            session.generation_started();
            session.observe(&stage_event(PipelineStage::ExtractingFeatures, 100.));
            for &p in progress {
                session.observe(&stage_event(PipelineStage::TrainingSplats, p));
            }
            if failed {
                tokio::time::sleep(Duration::from_millis(2)).await;
                session.generation_failed(&SplatError::Process("PRIVATE".into()));
            }
            session.generation_completed(90_000, 20, None);
            session.generation_completed(90_000, 20, None);
            drop(session);
            let events = wire_tests::drain(recorded).await;
            assert_eq!(events.len(), 3 + completions);
            let stages: Vec<_> = events
                .iter()
                .filter(|e| e["event"] == "pipeline_stage_completed")
                .collect();
            assert_eq!(stages.len(), completions);
            assert!(stages
                .iter()
                .all(|e| e["properties"]["stage"] == "training_splats"));
            let planner = &events
                .iter()
                .find(|e| e["event"] == "planner_evaluation")
                .unwrap()["properties"];
            assert_eq!(planner["runKind"], serde_json::to_value(kind).unwrap());
            assert!(planner["stageDurations"]["extractingFeaturesMs"].is_null());
            let measured = &planner["stageDurations"]["trainingSplatsMs"];
            if failed {
                assert_eq!(planner["failureStage"], "training_splats");
                assert!(measured.as_u64().is_some_and(|ms| ms > 0));
                assert!(events.iter().any(|e| e["event"] == "generation_failed"
                    && e["properties"]["stage"] == "training_splats"));
                assert!(!events.iter().any(|e| e["event"] == "generation_completed"));
            } else {
                assert_eq!(measured.is_number(), completions == 1);
                assert!(events.iter().any(|e| e["event"] == "generation_completed"
                    && e["properties"]["durationMs"] == 90_000));
            }
        }
    }
}
