//! Review decisions belong to one exact artifact generation. A caller can
//! consume a gate only while the corresponding ordinary checkpoint is valid.
use super::*;
use crate::{
    pipeline::{
        artifacts::{self, ArtifactManifest, ArtifactRecorder},
        inputs::{GenerationInputs, InputCheckpoint, InsvRig, SourceCheckpoint},
        publication::{PublicationIdentity, PublicationTransaction},
        runner::{insv_rig, review_model},
    },
    project::{ProjectOutput, ProjectPaths},
    reconstruction::{direct_input::Model, gps::center, ply::inspect_gaussian_ply},
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(in crate::pipeline) enum Gate {
    Masks,
    Reconstruction,
    Delivery,
}

impl Gate {
    pub(in crate::pipeline) fn name(self) -> &'static str {
        match self {
            Self::Masks => "masks",
            Self::Reconstruction => "reconstruction",
            Self::Delivery => "delivery",
        }
    }

    fn checkpoint(self) -> CompletedStep {
        match self {
            Self::Masks => CompletedStep::Masks,
            Self::Reconstruction => CompletedStep::Reconstruction,
            // Keep all existing Brush dependencies and override checks.
            Self::Delivery => CompletedStep::Training,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::pipeline) struct ReviewState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::pipeline) waiting: Option<Gate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    masks: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reconstruction: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    supplemental: Option<Box<Supplemental>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delivery: Option<Box<Delivery>>,
}

/// The initial reconstruction and its database remain untouched until the
/// private Bridge attempt is accepted. Its masks own a separate generation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Supplemental {
    base: String,
    generation: Uuid,
    sources: Vec<SourceCheckpoint>,
    rig: Option<InsvRig>,
    prepared: ArtifactManifest,
    approved: bool,
}

fn review(state: &PipelineStateFile) -> Option<&ReviewState> {
    state
        .inputs
        .as_ref()?
        .stage_control
        .as_deref()?
        .review
        .as_deref()
}

fn review_mut(state: &mut PipelineStateFile) -> Result<&mut ReviewState> {
    state
        .inputs
        .as_mut()
        .and_then(|i| i.stage_control.as_deref_mut())
        .and_then(|c| c.review.as_deref_mut())
        .ok_or_else(invalid_artifact)
}

pub(in crate::pipeline) fn review_enabled(state: &PipelineStateFile) -> bool {
    review(state).is_some()
}

pub(crate) fn review_waiting(state: &PipelineStateFile) -> Option<&'static str> {
    review(state)?.waiting.map(Gate::name)
}

fn digest(value: &impl Serialize) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

pub(in crate::pipeline) fn verify_checkpoint(state: &PipelineStateFile) -> Result<()> {
    let Some(saved) = review(state) else {
        return Ok(());
    };
    if let Some(gate) = saved.waiting {
        if waiting_step(state) != Some(gate.checkpoint())
            || (gate == Gate::Delivery && saved.delivery.as_deref().is_none_or(|d| d.approved))
            || (gate == Gate::Masks && saved.supplemental.as_deref().is_some_and(|s| s.approved))
            || (gate == Gate::Masks
                && !has_ai(state.inputs.as_ref().ok_or_else(invalid_artifact)?, false))
        {
            return Err(invalid_artifact());
        }
    }
    if let Some(extra) = saved.supplemental.as_deref() {
        if state.bridge_backfill.status != crate::planner::BridgeBackfillStatus::Running
            || extra.base != reconstruction_base(state)?
            || extra.prepared.artifact_identity.is_empty()
            || extra.prepared.files.is_empty()
            || saved.delivery.is_some()
        {
            return Err(invalid_artifact());
        }
    }
    if let Some(delivery) = saved.delivery.as_deref() {
        delivery.verify(state)?;
    }
    Ok(())
}

/// This runs before any publication reconciliation, override or cache repair.
/// In particular, a normal resume cannot turn delegation off after a crash.
pub(in crate::pipeline) fn check_invocation(
    state: &PipelineStateFile,
    control: &StageControl,
) -> Result<()> {
    if review_enabled(state) != control.agent_review
        || review_waiting(state) != control.approved_review.as_deref()
    {
        return Err(SplatError::Process("INVALID_STAGE".into()));
    }
    Ok(())
}

/// Record approval only after normal artifact and recipe validation. A later
/// masks gate in this same invocation must never inherit this approval.
pub(in crate::pipeline) fn consume_waiting(
    state: &mut PipelineStateFile,
    control: &StageControl,
) -> Result<()> {
    if review_waiting(state).is_some() {
        check_invocation(state, control)?;
        verify_waiting(state)?;
    }
    match review(state).and_then(|r| r.waiting) {
        Some(Gate::Masks) => {
            if let Some(extra) = review_mut(state)?.supplemental.as_deref_mut() {
                extra.approved = true;
            } else {
                let identity = mask_identity(state.inputs.as_ref().ok_or_else(invalid_artifact)?)?;
                review_mut(state)?.masks = Some(identity);
            }
        }
        Some(Gate::Reconstruction) => {
            let identity = reconstruction_identity(state)?;
            review_mut(state)?.reconstruction = Some(identity);
        }
        Some(Gate::Delivery) => {
            review_mut(state)?
                .delivery
                .as_deref_mut()
                .ok_or_else(invalid_artifact)?
                .approved = true;
        }
        None => {}
    }
    clear_waiting(state);
    Ok(())
}

pub(in crate::pipeline) fn has_ai(inputs: &InputCheckpoint, additions_only: bool) -> bool {
    let ai = crate::pipeline::material_masks::MaterialMasks::uses_ai;
    match &inputs.request {
        GenerationInputs::Materials { items } => items.iter().any(|item| {
            item.masks.as_deref().is_some_and(ai)
                && (!additions_only
                    || inputs
                        .sources
                        .iter()
                        .any(|s| s.id == item.id && !s.bridge_frames.is_empty()))
        }),
        GenerationInputs::Colmap { input } => {
            !additions_only && input.masks.as_deref().is_some_and(ai)
        }
    }
}

fn mask_identity(inputs: &InputCheckpoint) -> Result<String> {
    let views = inputs
        .sources
        .iter()
        .filter_map(|s| s.mask_preparation.as_ref().map(|m| (&s.id, &s.names, m)))
        .collect::<Vec<_>>();
    if views.is_empty() {
        return Err(invalid_artifact());
    }
    digest(&(
        "agent-masks-v1",
        &inputs.mask_bindings,
        &inputs.insv_rig,
        views,
    ))
}

pub(in crate::pipeline) fn needs_masks(state: &PipelineStateFile) -> Result<bool> {
    let Some(review) = review(state) else {
        return Ok(false);
    };
    if let Some(extra) = review.supplemental.as_deref() {
        return Ok(!extra.approved);
    }
    let inputs = state.inputs.as_ref().ok_or_else(invalid_artifact)?;
    Ok(has_ai(inputs, false) && review.masks.as_ref() != Some(&mask_identity(inputs)?))
}

pub(in crate::pipeline) fn mask_root(paths: &ProjectPaths, id: Uuid) -> PathBuf {
    paths
        .project
        .join("work/mask-revisions-v1")
        .join(id.simple().to_string())
}

pub(in crate::pipeline) fn bind_mask_paths(
    paths: &mut ProjectPaths,
    state: &PipelineStateFile,
) -> Result<()> {
    if state
        .inputs
        .as_ref()
        .and_then(|i| i.stage_control.as_deref())
        .and_then(|c| c.mask_generation)
        .is_some()
    {
        bind_prepared_paths(paths, state);
        for path in [
            &paths.frames,
            &paths.colmap_frames,
            &paths.masks,
            &paths.foreground_masks(),
        ] {
            // A foreground directory is optional. Reject redirected parents
            // even if the final path has not yet been created.
            crate::pipeline::runner::owned_path(&paths.project, path)?;
        }
    }
    Ok(())
}

pub(in crate::pipeline) fn has_supplemental(state: &PipelineStateFile) -> bool {
    review(state).is_some_and(|r| r.supplemental.is_some())
}

fn reconstruction_base(state: &PipelineStateFile) -> Result<String> {
    state
        .artifact_manifests
        .entries
        .get("reconstruction")
        .filter(|entry| state.reconstruction_complete && !entry.artifact_identity.is_empty())
        .map(|entry| entry.artifact_identity.clone())
        .ok_or_else(invalid_artifact)
}

fn mask_only(state: &PipelineStateFile, inputs: Option<InputCheckpoint>) -> PipelineStateFile {
    let mut snapshot = state.clone();
    if let Some(inputs) = inputs {
        snapshot.inputs = Some(inputs);
    }
    snapshot.stage = PipelineStage::ExtractingFrames;
    snapshot.features_complete = false;
    snapshot.matching_complete = false;
    snapshot.reconstruction_complete = false;
    snapshot.brush_complete = false;
    snapshot.validated_output = None;
    snapshot.actual_transparency = None;
    snapshot.gps = None;
    if let Some(inputs) = snapshot.inputs.as_mut() {
        inputs.source_adoption.clear();
        inputs.unused.clear();
        inputs.gps_assistance = None;
        inputs.reference_image = None;
        inputs.insv_scale = None;
    }
    snapshot
        .artifact_manifests
        .entries
        .retain(|name, _| name == "prepared");
    snapshot
}

/// Both the evidence reader and the correction writer use this same view.
/// Never expose the seed model as if it had been computed from new masks.
pub(in crate::pipeline) fn review_mask_snapshot(
    paths: &mut ProjectPaths,
    state: &PipelineStateFile,
) -> Result<PipelineStateFile> {
    verify_waiting(state)?;
    if review_waiting(state) != Some("masks") {
        return Err(SplatError::Process("INVALID_STAGE".into()));
    }
    let mut snapshot = mask_only(state, None);
    if let Some(extra) = review_mut(&mut snapshot)?.supplemental.take() {
        let inputs = snapshot.inputs.as_mut().ok_or_else(invalid_artifact)?;
        inputs.sources = extra.sources;
        inputs.insv_rig = extra.rig;
        inputs
            .stage_control
            .as_deref_mut()
            .ok_or_else(invalid_artifact)?
            .mask_generation = Some(extra.generation);
        snapshot
            .artifact_manifests
            .entries
            .insert("prepared".into(), extra.prepared);
        let receipt = WaitingCheckpoint::from_state(&snapshot, CompletedStep::Masks)?;
        snapshot
            .inputs
            .as_mut()
            .and_then(|i| i.stage_control.as_deref_mut())
            .ok_or_else(invalid_artifact)?
            .waiting = Some(receipt);
    }
    bind_prepared_paths(paths, &snapshot);
    bind_mask_paths(paths, &snapshot)?;
    verify_waiting(&snapshot)?;
    Ok(snapshot)
}

pub(in crate::pipeline) fn store_review_masks(
    state: &mut PipelineStateFile,
    mut corrected: PipelineStateFile,
) -> Result<()> {
    verify_waiting(state)?;
    verify_waiting(&corrected)?;
    if review_waiting(state) != Some("masks") || review_waiting(&corrected) != Some("masks") {
        return Err(SplatError::Process("INVALID_STAGE".into()));
    }
    let mut updated = corrected.inputs.take().ok_or_else(invalid_artifact)?;
    let generation = updated
        .stage_control
        .as_deref()
        .and_then(|c| c.mask_generation)
        .ok_or_else(invalid_artifact)?;
    let prepared = corrected
        .artifact_manifests
        .entries
        .remove("prepared")
        .ok_or_else(invalid_artifact)?;
    let inputs = state.inputs.as_mut().ok_or_else(invalid_artifact)?;
    let control = inputs
        .stage_control
        .as_deref_mut()
        .ok_or_else(invalid_artifact)?;
    let saved = control.review.as_deref_mut().ok_or_else(invalid_artifact)?;
    if inputs.request != updated.request || inputs.mask_bindings != updated.mask_bindings {
        return Err(invalid_artifact());
    }
    if let Some(extra) = saved.supplemental.as_deref_mut() {
        extra.sources = updated.sources;
        extra.rig = updated.insv_rig;
        extra.generation = generation;
        extra.prepared = prepared;
        extra.approved = false;
    } else {
        saved.masks = None;
        control.mask_generation = Some(generation);
        control.waiting = updated.stage_control.take().and_then(|c| c.waiting);
        inputs.sources = updated.sources;
        inputs.insv_rig = updated.insv_rig;
        state
            .artifact_manifests
            .entries
            .insert("prepared".into(), prepared);
    }
    verify_waiting(state)
}

pub(in crate::pipeline) async fn seal_supplemental(
    paths: &ProjectPaths,
    state: &mut PipelineStateFile,
    updated: &InputCheckpoint,
    run_id: Option<Uuid>,
    cancel: &CancellationToken,
) -> Result<()> {
    if has_supplemental(state) || !has_ai(updated, true) {
        return Err(invalid_artifact());
    }
    let generation = updated
        .stage_control
        .as_deref()
        .and_then(|c| c.mask_generation)
        .ok_or_else(invalid_artifact)?;
    let mut snapshot = Box::new(mask_only(state, Some(updated.clone())));
    let mut prepared_paths = paths.clone();
    bind_mask_paths(&mut prepared_paths, &snapshot)?;
    ArtifactRecorder::default()
        .record(&prepared_paths, &mut snapshot, run_id, cancel)
        .await?;
    let extra = Supplemental {
        base: reconstruction_base(state)?,
        generation,
        sources: updated.sources.clone(),
        rig: updated.insv_rig.clone(),
        prepared: snapshot
            .artifact_manifests
            .entries
            .remove("prepared")
            .ok_or_else(invalid_artifact)?,
        approved: false,
    };
    review_mut(state)?.supplemental = Some(Box::new(extra));
    Ok(())
}

/// Derive both the intended generation and its approval from the seed state,
/// never from an uncommitted joint-bridge/publication.json.
pub(in crate::pipeline) fn approved_supplemental(
    seed: &InputCheckpoint,
) -> Result<Option<InputCheckpoint>> {
    let Some(saved) = seed
        .stage_control
        .as_deref()
        .and_then(|c| c.review.as_deref())
    else {
        return Ok(None);
    };
    let Some(extra) = saved.supplemental.as_deref() else {
        return if has_ai(seed, true) {
            Err(invalid_artifact())
        } else {
            Ok(None)
        };
    };
    if !extra.approved || saved.waiting.is_some() {
        return Err(invalid_artifact());
    }
    let mut active = seed.clone();
    active.sources.clone_from(&extra.sources);
    active.insv_rig.clone_from(&extra.rig);
    let masks = mask_identity(&active)?;
    let control = active
        .stage_control
        .as_deref_mut()
        .ok_or_else(invalid_artifact)?;
    control.mask_generation = Some(extra.generation);
    let review = control.review.as_deref_mut().ok_or_else(invalid_artifact)?;
    review.supplemental = None;
    review.masks = Some(masks);
    Ok(Some(active))
}

pub(in crate::pipeline) async fn verify_supplemental(
    paths: &ProjectPaths,
    state: &PipelineStateFile,
    cancel: &CancellationToken,
) -> Result<InputCheckpoint> {
    verify_checkpoint(state)?;
    let inputs = state.inputs.as_ref().ok_or_else(invalid_artifact)?;
    let active = approved_supplemental(inputs)?.ok_or_else(invalid_artifact)?;
    let extra = review(state)
        .and_then(|r| r.supplemental.as_deref())
        .ok_or_else(invalid_artifact)?;
    let mut snapshot = Box::new(mask_only(state, Some(active.clone())));
    let mut prepared_paths = paths.clone();
    bind_mask_paths(&mut prepared_paths, &snapshot)?;
    ArtifactRecorder::default()
        .record(&prepared_paths, &mut snapshot, None, cancel)
        .await?;
    if snapshot
        .artifact_manifests
        .entries
        .get("prepared")
        .map(|m| &m.artifact_identity)
        != Some(&extra.prepared.artifact_identity)
    {
        return Err(invalid_artifact());
    }
    if active.insv_rig.is_some() {
        let token = cancel.clone();
        crate::presets::spawn_pipeline_blocking(move || {
            insv_rig::verify_mask_handoff(
                &prepared_paths,
                snapshot.inputs.as_ref().ok_or_else(invalid_artifact)?,
                &token,
            )
        })
        .await
        .map_err(|e| SplatError::Process(e.to_string()))??;
    }
    Ok(active)
}

pub(in crate::pipeline) fn discard_supplemental(inputs: &mut InputCheckpoint) {
    if let Some(review) = inputs
        .stage_control
        .as_deref_mut()
        .and_then(|c| c.review.as_deref_mut())
    {
        review.supplemental = None;
    }
}

/// The Brush receipt remains intact for a possible parameter retry. This
/// additional receipt is for the exact bytes after optional geometry culling.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::pipeline) struct Delivery {
    training: WaitingCheckpoint,
    recipe: String,
    relative_path: PathBuf,
    pub(in crate::pipeline) sha256: String,
    pub(in crate::pipeline) output: ProjectOutput,
    pub(in crate::pipeline) identity: PublicationIdentity,
    pub(in crate::pipeline) approved: bool,
}

pub(in crate::pipeline) fn delivery(state: &PipelineStateFile) -> Option<&Delivery> {
    review(state)?.delivery.as_deref()
}

pub(in crate::pipeline) fn retire_delivery(state: &mut PipelineStateFile) -> Result<()> {
    if review_enabled(state) {
        let saved = review_mut(state)?;
        saved.delivery = None;
        saved.waiting = None;
        state.stage = PipelineStage::TrainingSplats;
    }
    Ok(())
}

impl Delivery {
    fn verify(&self, state: &PipelineStateFile) -> Result<()> {
        if self.training != WaitingCheckpoint::from_state(state, CompletedStep::Training)?
            || self.recipe != artifacts::candidate_recipe_identity(state)?
            || self.sha256.len() != 64
            || !self.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            || !self.relative_path.starts_with("work")
            || self.output.file_size == 0
            || self.output.splat_count == 0
        {
            return Err(invalid_artifact());
        }
        let manifest = artifacts::review_training_receipt(state)?;
        let [file] = manifest.files.as_slice() else {
            return Err(invalid_artifact());
        };
        if manifest.semantic_identity.as_ref() != Some(&self.recipe) {
            return Err(invalid_artifact());
        }
        let raw = state
            .brush_training
            .geometry
            .as_ref()
            .and_then(|g| g.raw.as_ref());
        let (expected_path, expected_hash) = if let Some(raw) = raw {
            if raw.recipe_identity != self.recipe
                || manifest.expected_count != raw.output.splat_count
                || file.file_size != raw.output.file_size
                || file.sha256.as_ref() != Some(&raw.sha256)
                || self.output.splat_count > raw.output.splat_count
            {
                return Err(invalid_artifact());
            }
            if let Some(geometry) = &self.identity.geometry {
                if geometry.raw_path != raw.relative_path
                    || geometry.raw_sha256 != raw.sha256
                    || geometry.raw_count != raw.output.splat_count
                    || geometry.raw_size != raw.output.file_size
                    || geometry.filtered_sha256 != self.sha256
                    || self.identity.geometry_skip_receipt.is_some()
                    || self.relative_path.parent() != raw.relative_path.parent()
                    || !self
                        .relative_path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .is_some_and(|name| {
                            name.strip_prefix("filtered-")
                                .and_then(|s| s.strip_suffix(".ply"))
                                .is_some_and(|id| Uuid::parse_str(id).is_ok())
                        })
                {
                    return Err(invalid_artifact());
                }
                return Ok(());
            }
            (raw.relative_path.as_path(), raw.sha256.as_str())
        } else {
            if self.identity.geometry.is_some()
                || self.identity.geometry_skip_receipt.is_some()
                || manifest.expected_count != self.output.splat_count
                || file.file_size != self.output.file_size
            {
                return Err(invalid_artifact());
            }
            (
                Path::new(&file.relative_path),
                file.sha256.as_deref().ok_or_else(invalid_artifact)?,
            )
        };
        if expected_path != self.relative_path || expected_hash != self.sha256 {
            return Err(invalid_artifact());
        }
        Ok(())
    }

    pub(in crate::pipeline) async fn checked_path(
        &self,
        paths: &ProjectPaths,
        state: &PipelineStateFile,
        cancel: &CancellationToken,
    ) -> Result<PathBuf> {
        self.verify(state)?;
        let root = paths.project.clone();
        let path = root.join(&self.relative_path);
        let (size, count) = (self.output.file_size, self.output.splat_count);
        let expected = self.sha256.clone();
        let cancel = cancel.clone();
        crate::presets::spawn_pipeline_blocking(move || {
            crate::pipeline::runner::owned_path(&root, &path)?;
            artifacts::validate_recovery_path(&root, &path)?;
            let info = inspect_gaussian_ply(&path)?;
            if info.file_size != size
                || info.splat_count != count
                || crate::video::panorama::fingerprint_cancellable(&path, &cancel)? != expected
            {
                return Err(invalid_artifact());
            }
            Ok(path)
        })
        .await
        .map_err(|e| SplatError::Process(e.to_string()))?
        .map_err(|e| match e {
            SplatError::Cancelled => e,
            _ => invalid_artifact(),
        })
    }
}

pub(in crate::pipeline) async fn seal_delivery(
    paths: &ProjectPaths,
    state: &mut PipelineStateFile,
    candidate: &Path,
    output: ProjectOutput,
    identity: PublicationIdentity,
    cancel: &CancellationToken,
) -> Result<()> {
    // Derive the expected bytes from the artifact that actually produced
    // them. Never establish a new baseline by hashing an arbitrary path.
    let sha256 = identity
        .geometry
        .as_ref()
        .map(|g| &g.filtered_sha256)
        .or_else(|| {
            state
                .brush_training
                .geometry
                .as_ref()?
                .raw
                .as_ref()
                .map(|raw| &raw.sha256)
        })
        .or_else(|| {
            state
                .artifact_manifests
                .entries
                .get("brushCandidate")?
                .files
                .first()?
                .sha256
                .as_ref()
        })
        .ok_or_else(invalid_artifact)?
        .clone();
    let receipt = Box::new(Delivery {
        training: WaitingCheckpoint::from_state(state, CompletedStep::Training)?,
        recipe: artifacts::candidate_recipe_identity(state)?,
        relative_path: candidate
            .strip_prefix(&paths.project)
            .map_err(|_| invalid_artifact())?
            .to_owned(),
        sha256,
        output,
        identity,
        approved: false,
    });
    receipt.checked_path(paths, state, cancel).await?;
    review_mut(state)?.delivery = Some(receipt);
    Ok(())
}

pub(crate) async fn delivery_candidate(project: &Path) -> Result<(PathBuf, String)> {
    let workspace = candidates::Workspace::open(project).await?;
    let state = &workspace.state;
    verify_waiting(state)?;
    if review_waiting(state) != Some("delivery") || state.stage != PipelineStage::Exporting {
        return Err(SplatError::Process("INVALID_STAGE".into()));
    }
    let saved = delivery(state).ok_or_else(invalid_artifact)?;
    let path = saved
        .checked_path(&workspace.paths, state, &CancellationToken::new())
        .await?;
    Ok((path, saved.sha256.clone()))
}

pub(in crate::pipeline) fn verify_transaction(
    state: &PipelineStateFile,
    transaction: &PublicationTransaction,
) -> Result<()> {
    if !review_enabled(state) {
        return Ok(());
    }
    let saved = delivery(state)
        .filter(|d| d.approved)
        .ok_or_else(invalid_artifact)?;
    if transaction.candidate_sha256 != saved.sha256
        || transaction
            .output_sha256
            .as_ref()
            .is_some_and(|sha| sha != &saved.sha256)
        || transaction.candidate_relative_path != saved.relative_path
        || transaction.destination_relative_path != Path::new("final.ply")
        || transaction.identity.attempt_id != saved.identity.attempt_id
        || transaction.identity.source_identity != saved.identity.source_identity
        || transaction.identity.configuration_identity != saved.identity.configuration_identity
        || transaction.identity.rgb_fallback != saved.identity.rgb_fallback
        || transaction.identity.geometry != saved.identity.geometry
        || transaction.identity.geometry_skip_receipt != saved.identity.geometry_skip_receipt
        || transaction.output.file_size != saved.output.file_size
        || transaction.output.splat_count != saved.output.splat_count
        || transaction.output.input_images != saved.output.input_images
        || transaction.output.registered_images != saved.output.registered_images
        || (transaction.output.registered_ratio - saved.output.registered_ratio).abs() > 1e-12
        || transaction.output.points_3d != saved.output.points_3d
    {
        return Err(invalid_artifact());
    }
    Ok(())
}

fn registration_threshold(state: &PipelineStateFile) -> f64 {
    state.configuration.as_ref().map_or_else(
        crate::reconstruction::validator::good_registered_ratio,
        |c| c.shared.good_registration_ratio,
    )
}

// Keep the mapping from prepared names to original frame numbers in the
// receipt. Database IDs and the order in images.bin are not a timeline.
fn reconstruction_identity(state: &PipelineStateFile) -> Result<String> {
    let inputs = state.inputs.as_ref().ok_or_else(invalid_artifact)?;
    let mapping = inputs
        .sources
        .iter()
        .map(|source| {
            let records = source
                .panorama_records
                .iter()
                .map(|r| (&r.prepared_name, r.source_index))
                .collect::<Vec<_>>();
            (&source.id, &source.names, records)
        })
        .collect::<Vec<_>>();
    digest(&(
        "agent-reconstruction-v1",
        reconstruction_base(state)?,
        state.gps.as_ref().map(|g| (&g.status, &g.output_identity)),
        &inputs.insv_scale,
        &inputs.insv_rig,
        mapping,
        registration_threshold(state),
    ))
}

pub(in crate::pipeline) async fn needs_reconstruction(
    paths: &ProjectPaths,
    state: &mut PipelineStateFile,
    cancel: CancellationToken,
) -> Result<bool> {
    let identity = reconstruction_identity(state)?;
    if review(state).and_then(|r| r.reconstruction.as_ref()) == Some(&identity) {
        return Ok(false);
    }
    let evidence = inspect_reconstruction(paths, state, cancel).await?;
    if evidence["reasons"]
        .as_array()
        .ok_or_else(invalid_artifact)?
        .is_empty()
    {
        review_mut(state)?.reconstruction = Some(identity);
        Ok(false)
    } else {
        if state.reshoot.is_none() {
            state
                .inputs
                .as_mut()
                .and_then(|i| i.stage_control.as_deref_mut())
                .ok_or_else(invalid_artifact)?
                .waiting_sparse_points = evidence["points3D"].as_u64();
        }
        Ok(true)
    }
}

pub(crate) async fn reconstruction_evidence(project: &Path) -> Result<Value> {
    let workspace = candidates::Workspace::open(project).await?;
    verify_waiting(&workspace.state)?;
    let mut evidence =
        inspect_reconstruction(&workspace.paths, &workspace.state, CancellationToken::new())
            .await?;
    let (active, revision) = workspace.selection_version();
    evidence["candidateId"] = json!(active);
    evidence["candidateRevision"] = json!(revision);
    Ok(evidence)
}

async fn inspect_reconstruction(
    paths: &ProjectPaths,
    state: &PipelineStateFile,
    cancel: CancellationToken,
) -> Result<Value> {
    WaitingCheckpoint::from_state(state, CompletedStep::Reconstruction)?;
    let paths = paths.clone();
    let state = Box::new(state.clone());
    crate::presets::spawn_pipeline_blocking(move || {
        artifacts::verify_review_authority(&paths, &state, &cancel)?;
        let model = review_model(&paths, &state)?;
        assess_reconstruction(&state, &model, &cancel)
    })
    .await
    .map_err(|e| SplatError::Process(e.to_string()))?
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1]).hypot(a[2] - b[2])
}

fn percentile(sorted: &[f64], percent: usize) -> f64 {
    if sorted.is_empty() {
        return 0.;
    }
    sorted[(sorted.len() * percent).div_ceil(100).saturating_sub(1)]
}

fn assess_reconstruction(
    state: &PipelineStateFile,
    model: &Model,
    cancel: &CancellationToken,
) -> Result<Value> {
    let inputs = state.inputs.as_ref().ok_or_else(invalid_artifact)?;
    let adoption = inputs
        .source_adoption
        .iter()
        .map(|a| (a.source_id.as_str(), a))
        .collect::<BTreeMap<_, _>>();
    if adoption.len() != inputs.source_adoption.len()
        || adoption.len() != inputs.sources.iter().filter(|s| s.id != "__source").count()
    {
        return Err(invalid_artifact());
    }
    let rig = inputs.insv_rig.is_some();
    let registered = if rig {
        insv_rig::logical_names(model, true)?.len()
    } else {
        model.images.len()
    };
    let mut camera_counts = BTreeMap::<u32, usize>::new();
    let mut poses = BTreeMap::new();
    for image in &model.images {
        *camera_counts.entry(image.pose.camera_id).or_default() += 1;
        let name = image.pose.name.as_str();
        let key = if rig {
            let Some(name) = name.strip_prefix("front/") else {
                continue;
            };
            name
        } else {
            name
        };
        let position = center(&image.pose);
        if position.iter().any(|x| !x.is_finite())
            || poses
                .insert(key, (image.pose.camera_id, position))
                .is_some()
        {
            return Err(invalid_artifact());
        }
    }
    if poses.len() != registered || registered == 0 || model.points.is_empty() {
        return Err(invalid_artifact());
    }

    let threshold = registration_threshold(state);
    let mut sources = Vec::new();
    let mut seen = BTreeSet::new();
    let mut unregistered = Vec::new();
    let mut missing_frames = Vec::new();
    let mut trajectory = Vec::new();
    let mut reasons = BTreeSet::new();
    let mut longest = 0usize;
    let mut low = [f64::INFINITY; 3];
    let mut high = [f64::NEG_INFINITY; 3];
    for source in &inputs.sources {
        let numbers = source
            .panorama_records
            .iter()
            .map(|r| (r.prepared_name.as_str(), r.source_index))
            .collect::<BTreeMap<_, _>>();
        if source.id != "__source"
            && (source.video.is_some() || !numbers.is_empty())
            && (numbers.len() != source.names.len()
                || numbers.len() != source.panorama_records.len()
                || source
                    .panorama_records
                    .iter()
                    .any(|r| r.batch_id != source.id))
        {
            return Err(invalid_artifact());
        }
        let mut ordered = Vec::with_capacity(source.names.len());
        for (offset, name) in source.names.iter().enumerate() {
            let index = match numbers.get(name.as_str()) {
                Some(&index) => index,
                None if source.video.is_none()
                    && (numbers.is_empty() || source.id == "__source") =>
                {
                    offset as u64
                }
                None => return Err(invalid_artifact()),
            };
            if !seen.insert(name) {
                return Err(invalid_artifact());
            }
            ordered.push((index, name));
        }
        ordered.sort_unstable_by_key(|row| row.0);
        if ordered.is_empty()
            || (source.video.is_some() && ordered.windows(2).any(|w| w[0].0 == w[1].0))
        {
            return Err(invalid_artifact());
        }
        let sequential = source.video.is_some()
            || matches!(&inputs.request,
            GenerationInputs::Materials { items } if items.iter().any(|item| item.id == source.id
                && overrides(state).matching.unwrap_or(item.image_matching_strategy) == ImageMatchingStrategy::Sequential));
        let mut source_registered = 0usize;
        let mut ranges = Vec::new();
        let mut missing = 0usize;
        let mut source_longest = 0usize;
        let mut speeds = Vec::new();
        let mut fastest: Option<(u64, u64, f64)> = None;
        let mut previous = None;
        for (offset, &(index, name)) in ordered.iter().enumerate() {
            if cancel.is_cancelled() {
                return Err(SplatError::Cancelled);
            }
            let pose = poses.remove(name.as_str());
            if let Some((camera, position)) = pose {
                source_registered += 1;
                for axis in 0..3 {
                    low[axis] = low[axis].min(position[axis]);
                    high[axis] = high[axis].max(position[axis]);
                }
                if let Some((last_index, last_position)) = previous {
                    if sequential && index > last_index {
                        // Sampling density can change during Bridge. Compare
                        // displacement per original frame, never per row.
                        let speed = distance(position, last_position) / (index - last_index) as f64;
                        if !speed.is_finite() {
                            return Err(invalid_artifact());
                        }
                        if fastest.is_none_or(|(_, _, peak)| speed > peak) {
                            fastest = Some((last_index, index, speed));
                        }
                        speeds.push(speed);
                    }
                }
                previous = Some((index, position));
                trajectory.push(json!({"sourceId":source.id, "sourceIndex":index,
                    "name":name, "cameraId":camera, "center":position}));
            } else {
                missing += 1;
                unregistered.push(name);
                missing_frames.push(json!({"sourceId":source.id,"sourceIndex":index,"name":name}));
                if offset + 1 < ordered.len() {
                    continue;
                }
            }
            if missing > 0 {
                // Count missing *prepared* views. Unsampled original frames
                // are never counted as missing registrations.
                let end = offset + usize::from(pose.is_none());
                ranges.push(json!({"firstSourceIndex":ordered[end-missing].0,
                    "lastSourceIndex":ordered[end-1].0, "count":missing}));
                source_longest = source_longest.max(missing);
                missing = 0;
            }
        }
        if source_registered as u64 != source.adopted
            || (source.id != "__source"
                && adoption.get(source.id.as_str()).is_none_or(|a| {
                    a.registered_frames != source.adopted
                        || a.prepared_frames != ordered.len() as u64
                        || a.adopted != (source_registered > 0)
                }))
        {
            return Err(invalid_artifact());
        }
        let ratio = source_registered as f64 / ordered.len() as f64;
        if source_registered == 0 {
            reasons.insert("unregistered_source");
        }
        if ratio < threshold {
            reasons.insert("low_registration");
        }
        longest = longest.max(source_longest);
        speeds.sort_unstable_by(f64::total_cmp);
        let median = percentile(&speeds, 50);
        let maximum = speeds.last().copied().unwrap_or(0.);
        if speeds.len() >= 4 && maximum > 8. * median {
            reasons.insert("trajectory_jump");
        }
        sources.push(json!({"sourceId":source.id, "inputImages":ordered.len(),
            "registeredImages":source_registered, "registeredRatio":ratio,
            "missingRanges":ranges, "longestMissingRun":source_longest,
            "maxStepSourceIndices":fastest.map(|(from, to, _)| [from, to]),
            "medianDisplacementPerFrame":median, "maxDisplacementPerFrame":maximum}));
    }
    if !poses.is_empty() || seen.len() != registered + unregistered.len() {
        return Err(invalid_artifact());
    }

    let mut errors = Vec::with_capacity(model.points.len());
    let mut sum = 0.;
    for (index, point) in model.points.iter().enumerate() {
        if index % 4096 == 0 && cancel.is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        if !point.error.is_finite() || point.error < 0. {
            return Err(invalid_artifact());
        }
        sum += point.error;
        errors.push(point.error);
    }
    let mean = sum / errors.len() as f64;
    let rank = (errors.len() * 95).div_ceil(100) - 1;
    let p95 = *errors.select_nth_unstable_by(rank, f64::total_cmp).1;
    let spread = distance(low, high);
    if !mean.is_finite() || !spread.is_finite() {
        return Err(invalid_artifact());
    }
    // These conservative flags request a decision; none of them reject a
    // model that the ordinary reconstruction validator can otherwise use.
    let minimum_points = 64usize.max(registered.saturating_mul(8));
    if registered < 2 || spread <= f64::EPSILON {
        reasons.insert("degenerate_trajectory");
    }
    if longest >= 3 {
        reasons.insert("consecutive_unregistered");
    }
    if errors.len() < minimum_points {
        reasons.insert("sparse_points");
    }
    if mean > 2. || p95 > 4. {
        reasons.insert("high_reprojection_error");
    }
    Ok(json!({
        "identity":reconstruction_identity(state)?, "reasons":reasons,
        "inputImages":seen.len(), "registeredImages":registered,
        "registeredRatio":registered as f64 / seen.len() as f64,
        "physicalRegisteredImages":model.images.len(), "registeredByCamera":camera_counts,
        "points3D":errors.len(), "meanReprojectionError":mean, "p95ReprojectionError":p95,
        "longestMissingRun":longest, "sources":sources,
        "trajectory":trajectory, "cameraBounds":{"min":low, "max":high, "diagonal":spread},
        "unregistered":unregistered, "unregisteredFrames":missing_frames,
        "thresholds":{"minimumRegisteredRatio":threshold, "minimumPoints3D":minimum_points,
            "missingRun":3, "maxMeanError":2., "maxP95Error":4., "maxStepToMedian":8.}
    }))
}
