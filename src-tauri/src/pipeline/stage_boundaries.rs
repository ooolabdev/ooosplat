//! Controlled stops are successful checkpoints, independent of process
//! cancellation. TaskService translates StageStopped into its Waiting state.
use super::*;
use stage_control::review::{self, Gate};
use tokio_util::sync::CancellationToken;

impl PipelineRunner {
    pub(crate) fn with_agent_review(mut self, enabled: bool, approved: Option<String>) -> Self {
        self.stage_control.agent_review = enabled;
        self.stage_control.approved_review = approved;
        self
    }

    pub fn with_stage_control(
        mut self,
        stop_after: Option<String>,
        handoff: CancellationToken,
    ) -> Self {
        self.stage_control.stop_after = stop_after;
        self.stage_control.handoff = handoff;
        self
    }

    pub(crate) fn with_stage_overrides(mut self, overrides: StageOverrides) -> Self {
        self.stage_control.overrides = overrides;
        self
    }

    /// Shared by CLI preflight, task admission and the actual continuation.
    /// No files or state are changed until the same checks pass at execution.
    pub(crate) fn checked_stage_changes(
        state: &PipelineStateFile,
        patch: StageOverrides,
    ) -> Result<Option<(StageOverrides, bool)>> {
        let invalid = || SplatError::Process("INVALID_STAGE".into());
        let previous = stage_control::overrides(state);
        let next = previous.merged(patch);
        if !patch.is_empty() && stage_control::review_waiting(state) == Some("delivery") {
            let recipe = state.brush_training.resolved.ok_or_else(invalid)?.preset;
            if !patch
                .training_steps
                .is_some_and(|v| v as usize != recipe.total_steps)
                && !patch
                    .max_resolution
                    .is_some_and(|v| v != recipe.max_resolution)
                && !patch
                    .max_splats
                    .is_some_and(|v| Some(v) != recipe.max_splats)
            {
                return Err(invalid());
            }
        }
        if previous == next {
            if !patch.is_empty() && stage_control::review_waiting(state) == Some("delivery") {
                return Err(invalid());
            }
            return Ok(None);
        }
        let waiting = stage_control::waiting_step(state).ok_or_else(invalid)?;
        let inputs = state.inputs.as_ref().ok_or_else(invalid)?;
        next.check_request(
            &inputs.request,
            state.generation_policy.ok_or_else(invalid)?,
            state.reshoot.is_some(),
        )?;
        if (state.features_complete && next.max_features != previous.max_features)
            || (state.matching_complete && next.matching != previous.matching)
        {
            // A different reconstruction has to be built and adopted separately.
            let mut conflicts = Vec::new();
            let mut allowed = Vec::new();
            for (name, complete, changed) in [
                (
                    "--max-features",
                    state.features_complete,
                    next.max_features != previous.max_features,
                ),
                (
                    "--matching",
                    state.matching_complete,
                    next.matching != previous.matching,
                ),
            ] {
                if complete && changed {
                    conflicts.push(name);
                }
                if !complete {
                    allowed.push(name);
                }
            }
            if state.brush_training.resolved.is_none() || state.reshoot.is_none() {
                allowed.push("--steps");
                if !state.brush_training.oom_retry_used
                    && !state.brush_training.geometry.as_ref().is_some_and(|g| {
                        g.active() || g.rgb_fallback.is_some() || g.bundle_upgrade.is_some()
                    })
                {
                    allowed.extend(["--max-resolution", "--max-splats"]);
                }
            }
            return Err(SplatError::LockedStage {
                stage: waiting.name(),
                conflicts,
                allowed,
                can_derive: waiting == CompletedStep::Reconstruction
                    && stage_control::candidates::supports_alternatives(state),
            });
        }
        let change_budget = next.max_resolution != previous.max_resolution
            || next.max_splats != previous.max_splats;
        let known_initial = state
            .brush_training
            .fine_splat_budget
            .and_then(|budget| budget.current)
            .and_then(|budget| budget.protection)
            .map(|proof| proof.initial_points)
            .or_else(|| inputs.stage_control.as_ref()?.waiting_sparse_points);
        if let (Some(limit), Some(initial)) = (next.max_splats, known_initial) {
            // A lower bound is already known. Do not retire a validated
            // training candidate for a recipe that can never be launched.
            if u64::from(limit) < initial {
                return Err(SplatError::Process("INVALID_ARGUMENT".into()));
            }
        }
        if state.brush_training.resolved.is_some() {
            validate_work_order_recipe(state, state.preset)?;
            if state.reshoot.is_some()
                || (change_budget
                    && (state.brush_training.oom_retry_used
                        || state.brush_training.geometry.as_ref().is_some_and(|g| {
                            g.active() || g.rgb_fallback.is_some() || g.bundle_upgrade.is_some()
                        })))
            {
                return Err(invalid());
            }
        }
        if state.brush_complete
            && (waiting != CompletedStep::Training || state.brush_training.resolved.is_none())
        {
            return Err(invalid());
        }
        Ok(Some((next, change_budget)))
    }

    /// Reusing a task number never grants permission to rewrite an already
    /// consumed dependency. Only a waiting project can change its next step.
    pub(super) async fn apply_waiting_overrides(
        &self,
        paths: &ProjectPaths,
        state: &mut PipelineStateFile,
    ) -> Result<()> {
        let invalid = || SplatError::Process("INVALID_STAGE".into());
        let Some((next, change_budget)) =
            Self::checked_stage_changes(state, self.stage_control.overrides)?
        else {
            return Ok(());
        };
        if state.brush_complete {
            let cancel = self.process_manager.child_token();
            if let Some(delivery) = review::delivery(state) {
                delivery.checked_path(paths, state, &cancel).await?;
            }
            crate::pipeline::artifacts::recover_collection_candidate(paths, state, &cancel)
                .await?
                .ok_or_else(stage_control::invalid_artifact)?;
            // Preserve the prior recipe and its immutable PLY. A new training
            // attempt owns a different directory, even if Brush fails early.
            let attempt = uuid::Uuid::new_v4();
            crate::pipeline::artifacts::validate_recovery_path(&paths.project, &paths.work)?;
            let history = paths
                .work
                .join(format!("before-training-{}.json", attempt.simple()));
            crate::project::manager::atomic_write_json(&history, state).await?;
            let dataset = WaitingCheckpoint::from_state(state, CompletedStep::TrainingDataset)?;
            let control = state
                .inputs
                .as_mut()
                .and_then(|i| i.stage_control.as_deref_mut())
                .ok_or_else(invalid)?;
            control.waiting = Some(dataset);
            control.training_attempt = Some(attempt);
            review::retire_delivery(state)?;
            state.brush_complete = false;
            state.validated_output = None;
            state.artifact_manifests.entries.remove("brushCandidate");
            if let Some(geometry) = state.brush_training.geometry.as_mut() {
                geometry.raw = None;
            }
        }
        let train = &mut state.brush_training;
        if change_budget {
            // The pixel measurement depends on resolution. Keep the prepared
            // dataset, device and retry ledger and measure only that budget.
            train.initial_resolved = None;
            train.resolved = None;
            train.fine_splat_budget = None;
        } else if let Some(steps) = next.training_steps {
            for recipe in [&mut train.initial_resolved, &mut train.resolved]
                .into_iter()
                .flatten()
            {
                recipe.preset.total_steps = steps as usize;
            }
        }
        state
            .inputs
            .as_mut()
            .and_then(|i| i.stage_control.as_deref_mut())
            .ok_or_else(invalid)?
            .overrides = next;
        Ok(())
    }

    pub(super) async fn stage_boundary(
        &self,
        manager: &ProjectManager,
        paths: &ProjectPaths,
        metadata: &mut ProjectMetadata,
        state: &mut PipelineStateFile,
        step: CompletedStep,
    ) -> Result<()> {
        let gate = if self.stage_control.reached(step) {
            None
        } else if self.stage_control.agent_review {
            match step {
                CompletedStep::Masks if review::needs_masks(state)? => Some(Gate::Masks),
                CompletedStep::Reconstruction | CompletedStep::TrainingDataset => {
                    if Box::pin(review::needs_reconstruction(
                        paths,
                        state,
                        self.process_manager.child_token(),
                    ))
                    .await?
                    {
                        Some(Gate::Reconstruction)
                    } else if self.stage_control.reached(step) {
                        None
                    } else {
                        return Ok(());
                    }
                }
                _ => return Ok(()),
            }
        } else {
            return Ok(());
        };
        // A handoff may have arrived while reading the sparse model.
        let gate = gate.filter(|_| !self.stage_control.reached(step));
        let step = if gate == Some(Gate::Reconstruction) {
            CompletedStep::Reconstruction
        } else {
            step
        };
        self.stop_at_checkpoint(manager, paths, metadata, state, step, gate)
            .await
    }

    pub(super) async fn stop_at_checkpoint(
        &self,
        manager: &ProjectManager,
        paths: &ProjectPaths,
        metadata: &mut ProjectMetadata,
        state: &mut PipelineStateFile,
        step: CompletedStep,
        gate: Option<Gate>,
    ) -> Result<()> {
        let cancel = self.process_manager.child_token();
        if cancel.is_cancelled() {
            return Err(SplatError::Cancelled);
        }

        if step == CompletedStep::Masks && !review::has_supplemental(state) {
            if let Some(inputs) = state.inputs.as_mut().filter(|i| i.insv_rig.is_some()) {
                // The paired sensor cache normally lives until feature
                // extraction. Before returning the worker, freeze both
                // sensor projections and masks while that cache is alive.
                // On resume render_rig only verifies the sealed generation.
                Box::pin(self.render_rig(paths, inputs)).await?;
                self.record_collection_artifacts(paths, state).await?;
            }
        }
        let gate = gate.filter(|_| !self.stage_control.reached(step));
        if state.inputs.is_some() {
            let receipt = WaitingCheckpoint::from_state(state, step)?;
            let inputs = state
                .inputs
                .as_mut()
                .ok_or_else(stage_control::invalid_artifact)?;
            let control = inputs.stage_control.get_or_insert_with(Default::default);
            control.waiting = Some(receipt);
            control.waiting_run = self.execution_run_id;
            if let Some(review) = control.review.as_deref_mut() {
                review.waiting = gate;
            } else if gate.is_some() {
                return Err(stage_control::invalid_artifact());
            }
            if step == CompletedStep::Reconstruction && control.colmap_release.is_none() {
                control.colmap_release =
                    crate::engines::health::observed_colmap_release(&self.engines.colmap);
            }
        }
        state.stage = if gate == Some(Gate::Delivery) {
            PipelineStage::Exporting
        } else {
            step.stage()
        };
        stage_control::verify_waiting(state)?;
        manager.write_state(&paths.state, state).await?;
        if cancel.is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        // ProjectStatus has no 'waiting' variant. The project remains
        // resumable and the active interval stops here, even after restart.
        let elapsed = metadata
            .started_at
            .map(|start| (Utc::now() - start).num_milliseconds().max(0) as u64)
            .unwrap_or_default();
        metadata.status = ProjectStatus::Interrupted;
        metadata.completed_at = None;
        metadata.failure_message = None;
        metadata.duration_ms = Some(
            metadata
                .duration_ms
                .unwrap_or_default()
                .saturating_add(elapsed),
        );
        manager.write_metadata(&paths.metadata, metadata).await?;
        #[cfg(feature = "e2e")]
        crate::testing::lifecycle::run(self.execution_run_id, "stageWait", "written").await?;
        if cancel.is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        Err(SplatError::StageStopped(
            gate.map_or_else(|| step.name(), Gate::name).into(),
        ))
    }
}
