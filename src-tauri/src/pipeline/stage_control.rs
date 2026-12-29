//! Invocation decisions are separate from saved artifact proofs. Waiting
//! never promotes work: a continuation must validate what was handed over.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(super) mod candidates;
pub(super) mod correction;
pub(super) mod review;
pub(crate) use candidates::{
    decide_candidate, inspect_candidate, list_candidates, verify_resume_selection, CandidateInfo,
};
pub(crate) use correction::{verify_correction, MaskCorrection};
pub(crate) use review::{delivery_candidate, reconstruction_evidence, review_waiting};
pub(super) use review::{review_enabled, review_mask_snapshot, store_review_masks};

use super::{work_order::CompletedStep, PipelineStage};
use crate::{
    error::{Result, SplatError},
    project::{ImageMatchingStrategy, PipelineStateFile},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct StageOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub training_steps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_resolution: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_splats: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matching: Option<ImageMatchingStrategy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_features: Option<u32>,
}

impl StageOverrides {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub(super) fn merged(self, patch: Self) -> Self {
        Self {
            training_steps: patch.training_steps.or(self.training_steps),
            max_resolution: patch.max_resolution.or(self.max_resolution),
            max_splats: patch.max_splats.or(self.max_splats),
            matching: patch.matching.or(self.matching),
            max_features: patch.max_features.or(self.max_features),
        }
    }

    pub(crate) fn check_request(
        &self,
        request: &super::inputs::GenerationInputs,
        policy: super::generation_policy::GenerationPolicy,
        reshoot: bool,
    ) -> Result<()> {
        self.validate()?;
        if self.is_empty() {
            return Ok(());
        }
        if !policy.uses_joint_splat_budget()
            || ((self.matching.is_some() || self.max_features.is_some())
                && (reshoot || !candidates::photo_request(request)))
        {
            return Err(SplatError::Process("UNSUPPORTED_INPUT".into()));
        }
        Ok(())
    }

    pub(crate) fn validate(&self) -> Result<()> {
        if self
            .training_steps
            .is_some_and(|n| !(1..=1_000_000).contains(&n))
            || self
                .max_resolution
                .is_some_and(|n| !(1..=16_384).contains(&n))
            || self
                .max_splats
                .is_some_and(|n| !(1..=100_000_000).contains(&n))
            || self
                .max_features
                .is_some_and(|n| !(1..=65_536).contains(&n))
        {
            return Err(SplatError::Process("INVALID_ARGUMENT".into()));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StageState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) waiting: Option<WaitingCheckpoint>,
    /// Pairs the durable boundary with its run across the short interval
    /// before the task registry receives StageStopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) waiting_run: Option<Uuid>,
    /// Count from the validated model at a stop before the first Brush
    /// budget exists. Warm starts use the seed PLY instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) waiting_sparse_points: Option<u64>,
    /// Only explicitly delegated projects carry review state. A handoff is
    /// still a normal checkpoint, even when it coincides with a review gate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) review: Option<Box<review::ReviewState>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) mask_generation: Option<Uuid>,
    #[serde(default)]
    pub(super) overrides: StageOverrides,
    /// Capture both sets of prepared photo bytes before a new controlled
    /// project can reuse them across independently selected SfM attempts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) hash_prepared: bool,
    /// The original reconstruction keeps work/colmap. Alternatives have a
    /// typed generation ID, never a saved filesystem path or an engine flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) selected: Option<Uuid>,
    /// A later matching-only attempt can reuse an earlier private preparation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) correction: Option<correction::MaskBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) candidates: Option<candidates::Catalog>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) training_attempt: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) colmap_release: Option<super::run_observation::EngineRelease>,
}

pub(super) fn colmap_dir(
    project: &Path,
    inputs: Option<&super::inputs::InputCheckpoint>,
) -> PathBuf {
    let work = project.join("work");
    match inputs
        .and_then(|i| i.stage_control.as_deref())
        .and_then(|c| c.selected)
    {
        Some(id) => work.join(format!("colmap-{}", id.simple())),
        None => work.join("colmap"),
    }
}

pub(super) fn correction_binding(state: &PipelineStateFile) -> Option<&correction::MaskBinding> {
    state
        .inputs
        .as_ref()?
        .stage_control
        .as_deref()?
        .correction
        .as_ref()
}

/// Always derive the paths from the target snapshot, including when switching
/// from a private preparation back to the original work directory.
pub(super) fn bind_prepared_paths(
    paths: &mut crate::project::ProjectPaths,
    state: &PipelineStateFile,
) {
    let root = match correction_binding(state) {
        Some(binding) => binding.root(paths),
        None => state
            .inputs
            .as_ref()
            .and_then(|i| i.stage_control.as_deref())
            .and_then(|c| c.mask_generation)
            .map_or_else(|| paths.work.clone(), |id| review::mask_root(paths, id)),
    };
    paths.frames = root.join("frames");
    paths.colmap_frames = root.join("colmap_frames");
    paths.masks = root.join("masks");
}

pub(super) fn training_dir_name(state: &PipelineStateFile, attempt: u8) -> String {
    match state
        .inputs
        .as_ref()
        .and_then(|i| i.stage_control.as_deref())
        .and_then(|c| c.training_attempt)
    {
        Some(id) => format!("collection-training-{}-{attempt}", id.simple()),
        None => format!("collection-training-{attempt}"),
    }
}

pub(super) fn overrides(state: &PipelineStateFile) -> StageOverrides {
    state
        .inputs
        .as_ref()
        .and_then(|i| i.stage_control.as_deref())
        .map_or_else(StageOverrides::default, |c| c.overrides)
}

pub(super) fn has_reconstruction_choice(state: &PipelineStateFile) -> bool {
    state
        .inputs
        .as_ref()
        .and_then(|i| i.stage_control.as_deref())
        .is_some_and(|c| c.selected.is_some() || c.candidates.is_some())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct WaitingCheckpoint {
    pub step: CompletedStep,
    identity: String,
}

pub(super) fn invalid_artifact() -> SplatError {
    SplatError::Process("ARTIFACT_INVALID".into())
}

fn waiting(state: &PipelineStateFile) -> Option<&WaitingCheckpoint> {
    state
        .inputs
        .as_ref()?
        .stage_control
        .as_deref()?
        .waiting
        .as_ref()
}

pub(super) fn waiting_step(state: &PipelineStateFile) -> Option<CompletedStep> {
    waiting(state).map(|checkpoint| checkpoint.step)
}

pub(super) fn clear_waiting(state: &mut PipelineStateFile) {
    if let Some(control) = state
        .inputs
        .as_mut()
        .and_then(|inputs| inputs.stage_control.as_deref_mut())
    {
        control.waiting = None;
        control.waiting_run = None;
        control.waiting_sparse_points = None;
        if let Some(review) = control.review.as_deref_mut() {
            review.waiting = None;
        }
    }
}

pub(crate) fn recovered_waiting(
    state: &PipelineStateFile,
    run_id: Uuid,
) -> Option<(PipelineStage, &'static str)> {
    let control = state.inputs.as_ref()?.stage_control.as_deref()?;
    let step = control.waiting.as_ref()?.step;
    let name = review_waiting(state).unwrap_or_else(|| step.name());
    let stage = if name == "delivery" {
        PipelineStage::Exporting
    } else {
        step.stage()
    };
    if control.waiting_run != Some(run_id) || state.stage != stage {
        return None;
    }
    verify_waiting(state).ok()?;
    Some((stage, name))
}

pub(super) fn verify_waiting(state: &PipelineStateFile) -> Result<()> {
    review::verify_checkpoint(state)?;
    if let Some(saved) = waiting(state) {
        if WaitingCheckpoint::from_state(state, saved.step)? != *saved {
            return Err(invalid_artifact());
        }
    }
    Ok(())
}

impl WaitingCheckpoint {
    pub(super) fn from_state(state: &PipelineStateFile, step: CompletedStep) -> Result<Self> {
        use CompletedStep::*;
        let inputs = state.inputs.as_ref().ok_or_else(invalid_artifact)?;
        let manifests = &state.artifact_manifests;
        if !inputs.prepared
            || !state.retry_cache_pending.is_empty()
            || state.database_recovery_pending.is_some()
            || manifests.version != super::artifacts::ARTIFACT_MANIFEST_VERSION
        {
            return Err(invalid_artifact());
        }
        let key = match step {
            Masks
                if inputs
                    .insv_rig
                    .as_ref()
                    .is_none_or(|r| r.manifest_sha256.is_some()) =>
            {
                "prepared"
            }
            Features if state.features_complete => "features",
            Matching if state.matching_complete => "matching",
            Reconstruction
                if state.reconstruction_complete && !inputs.source_adoption.is_empty() =>
            {
                "reconstruction"
            }
            TrainingDataset if inputs.reference_image.is_some() => "trainingDataset",
            Geometry
                if state
                    .brush_training
                    .geometry
                    .as_ref()
                    .is_some_and(|g| g.prepared.is_some()) =>
            {
                "trainingDataset"
            }
            Training if state.brush_complete && state.validated_output.is_some() => {
                "brushCandidate"
            }
            _ => return Err(invalid_artifact()),
        };
        let artifact = manifests
            .entries
            .get(key)
            .filter(|entry| !entry.artifact_identity.is_empty() && !entry.files.is_empty())
            .ok_or_else(invalid_artifact)?;
        Ok(Self {
            step,
            identity: artifact.artifact_identity.clone(),
        })
    }
}

impl CompletedStep {
    pub(super) fn name(self) -> &'static str {
        use CompletedStep::*;
        match self {
            Masks => "masks",
            Features => "features",
            Matching => "matching",
            Reconstruction => "reconstruction",
            TrainingDataset => "trainingDataset",
            Geometry => "geometry",
            Training => "training",
        }
    }

    pub(super) fn stage(self) -> PipelineStage {
        use CompletedStep::*;
        match self {
            Masks => PipelineStage::ExtractingFrames,
            Features => PipelineStage::ExtractingFeatures,
            Matching => PipelineStage::Matching,
            Reconstruction => PipelineStage::ValidatingReconstruction,
            TrainingDataset | Geometry | Training => PipelineStage::TrainingSplats,
        }
    }
}

#[derive(Default)]
pub(super) struct StageControl {
    pub stop_after: Option<String>,
    pub handoff: CancellationToken,
    pub overrides: StageOverrides,
    pub agent_review: bool,
    pub approved_review: Option<String>,
}

impl StageControl {
    pub fn validate(&self) -> Result<()> {
        if !matches!(
            self.stop_after.as_deref(),
            None | Some("masks" | "reconstruction" | "training")
        ) || self.approved_review.as_deref().is_some_and(|name| {
            !self.agent_review || !matches!(name, "masks" | "reconstruction" | "delivery")
        }) {
            return Err(SplatError::Process("INVALID_ARGUMENT".into()));
        }
        self.overrides.validate()
    }

    pub fn reached(&self, step: CompletedStep) -> bool {
        self.handoff.is_cancelled()
            || match self.stop_after.as_deref() {
                Some("masks") => true,
                Some("reconstruction") => step >= CompletedStep::Reconstruction,
                Some("training") => step == CompletedStep::Training,
                _ => false,
            }
    }
}
