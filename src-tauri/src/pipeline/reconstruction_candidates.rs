//! A project-scoped SfM attempt shares only verified prepared pixels. The
//! database, matcher files, model, checkpoints and logs are attempt-local.
use super::*;
use crate::pipeline::stage_control::{candidates::Workspace, CandidateInfo};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

impl PipelineRunner {
    pub(crate) async fn create_reconstruction_candidate(
        &self,
        project: &Path,
        overrides: StageOverrides,
        correction: Option<stage_control::MaskCorrection>,
    ) -> Result<CandidateInfo> {
        overrides.validate()?;
        if overrides.training_steps.is_some()
            || overrides.max_splats.is_some()
            || overrides.max_resolution.is_some()
        {
            return Err(SplatError::Process("INVALID_ARGUMENT".into()));
        }
        let workspace = Workspace::open(project).await?;
        workspace.require_waiting()?;
        overrides.check_request(
            &workspace
                .state
                .inputs
                .as_ref()
                .ok_or_else(stage_control::invalid_artifact)?
                .request,
            workspace
                .state
                .generation_policy
                .ok_or_else(stage_control::invalid_artifact)?,
            false,
        )?;
        validate_work_order_recipe(&workspace.state, workspace.metadata.quality)?;
        let config = workspace
            .state
            .configuration
            .clone()
            .ok_or_else(stage_control::invalid_artifact)?;
        config.ensure_executable()?;
        crate::presets::with_pipeline_config(
            config,
            Box::pin(self.build_reconstruction_candidate(workspace, overrides, correction)),
        )
        .await
    }

    async fn build_reconstruction_candidate(
        &self,
        workspace: Workspace,
        requested: StageOverrides,
        correction: Option<stage_control::MaskCorrection>,
    ) -> Result<CandidateInfo> {
        let cancel = self.process_manager.child_token();
        let previous = workspace.verified_active(&cancel).await?;
        // Reject an invalid view, pixel mismatch or ineffective mask before
        // probing an engine or creating an attempt directory.
        let (workspace, previous, correction) = if let Some(correction) = correction {
            let token = cancel.clone();
            crate::presets::spawn_pipeline_blocking(move || {
                let checked = stage_control::correction::validate(
                    &workspace.paths,
                    &workspace.state,
                    &previous,
                    correction,
                    &token,
                )?;
                Ok::<_, SplatError>((workspace, previous, Some(checked)))
            })
            .await
            .map_err(|e| SplatError::Process(e.to_string()))??
        } else {
            (workspace, previous, None)
        };
        let mut state = workspace.state.clone();
        if let (Some(bound), Some(requested)) = (&state.gpu_selection, &self.gpu_selection) {
            if !crate::engines::gpu_selection::equivalent(&self.engines, bound, requested).await? {
                return Err(SplatError::Process("GPU_SELECTION_CHANGED".into()));
            }
        }
        self.artifact_recorder.invalidate();
        let acceleration = self
            .verify_engines_for_selection(
                state.gpu_selection.as_ref().or(self.gpu_selection.as_ref()),
            )
            .await?;
        if state.resolved_hardware.as_ref().is_some_and(|saved| {
            !self
                .resolved_hardware()
                .is_some_and(|current| saved.same_execution_device(&current))
        }) {
            return Err(SplatError::Process("GPU_SELECTION_CHANGED".into()));
        }
        if cancel.is_cancelled() {
            return Err(SplatError::Cancelled);
        }

        let id = Uuid::new_v4();
        let changes_pixels = correction.is_some();
        let reuse_features = !changes_pixels
            && (requested.max_features.is_none()
                || requested.max_features == previous.overrides.max_features);
        let reuse_matches = reuse_features
            && (requested.matching.is_none() || requested.matching == previous.overrides.matching);
        let inputs = state
            .inputs
            .as_mut()
            .ok_or_else(stage_control::invalid_artifact)?;
        let control = inputs
            .stage_control
            .as_deref_mut()
            .ok_or_else(stage_control::invalid_artifact)?;
        control.selected = Some(id);
        control.candidates = None;
        control.waiting = None;
        control.colmap_release =
            crate::engines::health::observed_colmap_release(&self.engines.colmap);
        control.overrides.max_features = requested.max_features.or(control.overrides.max_features);
        control.overrides.matching = requested.matching.or(control.overrides.matching);
        inputs.source_adoption.clear();
        inputs.unused.clear();
        inputs.gps_assistance = None;
        inputs.telemetry = None;
        if !reuse_matches {
            inputs.expanded_matching = false;
        }
        for source in &mut inputs.sources {
            source.adopted = 0;
            if !reuse_features {
                source.camera_ids.clear();
                source.camera_assignment = None;
            }
        }
        state.reconstruction_complete = false;
        state.features_complete = reuse_features;
        state.matching_complete = reuse_matches;
        state.stage = if !reuse_features {
            PipelineStage::ExtractingFeatures
        } else if !reuse_matches {
            PipelineStage::Matching
        } else {
            PipelineStage::Reconstructing
        };

        let mut paths = workspace.paths.clone();
        paths.colmap = stage_control::colmap_dir(&paths.project, state.inputs.as_ref());
        paths.logs = paths.colmap.join("logs");
        paths.state = paths.colmap.join("work-order.json");
        paths.metadata = paths.colmap.join("attempt.json");
        crate::pipeline::artifacts::validate_recovery_path(&paths.project, &paths.work)?;
        tokio::fs::create_dir(&paths.colmap).await?;
        tokio::fs::create_dir(&paths.logs).await?;
        if let Some(correction) = correction {
            let old_paths = workspace.paths.clone();
            let active = previous.clone();
            let token = cancel.clone();
            (paths, state) = crate::presets::spawn_pipeline_blocking(move || {
                stage_control::correction::prepare(
                    &old_paths, &mut paths, &mut state, &active, correction, &token,
                )?;
                Ok::<_, SplatError>((paths, state))
            })
            .await
            .map_err(|e| SplatError::Process(e.to_string()))??;
        }
        if reuse_features {
            let source = workspace.paths.colmap.join("database.db");
            let target = paths.colmap.join("database.db");
            let expected = state
                .artifact_manifests
                .entries
                .get("features")
                .and_then(|entry| entry.files.first())
                .and_then(|file| file.sha256.clone())
                .ok_or_else(stage_control::invalid_artifact)?;
            let token = cancel.clone();
            crate::presets::spawn_pipeline_blocking(move || {
                copy_features(&source, &target, &expected, reuse_matches, &token)
            })
            .await
            .map_err(|e| SplatError::Process(e.to_string()))??;
        }
        self.record_collection_artifacts(&paths, &mut state).await?;
        // A matcher may only discard pair data. The candidate cannot
        // silently establish a new baseline for missing or altered features.
        let copied = |key: &str| {
            let saved = workspace.state.artifact_manifests.entries.get(key);
            let actual = state.artifact_manifests.entries.get(key);
            saved.zip(actual).is_some_and(|(a, b)| {
                a.semantic_identity.is_some()
                    && a.semantic_identity == b.semantic_identity
                    && a.expected_count == b.expected_count
            })
        };
        if state
            .artifact_manifests
            .entries
            .get("prepared")
            .is_none_or(|entry| {
                (entry.artifact_identity != previous.prepared_identity) != changes_pixels
            })
            || (reuse_features && !copied("features"))
            || (reuse_matches && !copied("matching"))
        {
            return Err(stage_control::invalid_artifact());
        }
        let manager = ProjectManager::for_diagnostics(paths.project.clone());
        let mut metadata = workspace.metadata.clone();
        metadata.started_at = Some(Utc::now());
        self.bind_project_context(&paths, &metadata);
        self.events.acceleration(acceleration.clone());
        let result = Box::pin(self.run_inputs_with_reconstruction(
            &manager,
            &paths,
            &mut metadata,
            *state,
            &acceleration,
            None,
            None,
            true,
        ))
        .await;
        match result {
            Err(SplatError::StageStopped(step)) if step == CompletedStep::Reconstruction.name() => {
            }
            Err(error) => return Err(error),
            Ok(_) => return Err(stage_control::invalid_artifact()),
        }
        let mut verified = Box::new(manager.read_state(&paths.state).await?);
        let receipt = WaitingCheckpoint::from_state(&verified, CompletedStep::Reconstruction)?;
        let control = verified
            .inputs
            .as_mut()
            .and_then(|i| i.stage_control.as_deref_mut())
            .ok_or_else(stage_control::invalid_artifact)?;
        control.waiting = Some(receipt);
        workspace.append(previous, &verified, id, &cancel).await
    }
}

/// A matcher mutates its database. Copy bytes to a fresh private file and
/// compare the complete digest before touching even one row in that copy.
pub(super) fn copy_features(
    source: &Path,
    target: &Path,
    expected: &str,
    keep_matches: bool,
    cancel: &CancellationToken,
) -> Result<()> {
    use std::io::{Read, Write};
    let mut reader = std::fs::File::open(source)?;
    let mut writer = std::fs::File::create_new(target)?;
    let mut page = vec![0; 256 * 1024];
    loop {
        colmap::sfm_identity::check(cancel)?;
        let size = reader.read(&mut page)?;
        if size == 0 {
            break;
        }
        writer.write_all(&page[..size])?;
    }
    writer.sync_all()?;
    drop(writer);
    drop(reader);
    if colmap::sfm_identity::file_hash(target, cancel)? != expected {
        return Err(stage_control::invalid_artifact());
    }
    if !keep_matches {
        let db = rusqlite::Connection::open_with_flags(
            target,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )
        .map_err(colmap::sfm_identity::sql)?;
        db.execute_batch(
            "PRAGMA trusted_schema=OFF;
             BEGIN IMMEDIATE;
             DELETE FROM matches;
             DELETE FROM two_view_geometries;
             COMMIT;",
        )
        .map_err(colmap::sfm_identity::sql)?;
        db.close().map_err(|(_, e)| colmap::sfm_identity::sql(e))?;
    }
    colmap::sfm_identity::check(cancel)
}
