//! Reconstruction choices belong to the project. Each revision points to
//! immutable, verified state snapshots. A single atomic state.json replacement
//! changes the selection, its dependencies and the expected revision together.
use std::collections::{BTreeMap, BTreeSet};

use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use super::*;
use crate::{
    pipeline::{
        artifacts::{self, validate_recovery_path},
        inputs::{GenerationInputs, InputCheckpoint, InputSource},
        run_observation::EngineRelease,
    },
    project::{
        catalog,
        manager::{atomic_write_json, read_durable_json_bytes},
        ProjectMetadata, ProjectPaths, ProjectStatus,
    },
    reconstruction::{direct_input::read_model, gps::center, validator::ReconstructionValidator},
    video::panorama::VideoProjection,
};

// The host owns admission. Also serialize the short compare-and-write section
// so two in-process callers can never both commit the same expected revision.
static COMMIT: Mutex<()> = Mutex::const_new(());

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CandidateList {
    pub revision: u64,
    pub active: Uuid,
    pub candidates: Vec<CandidateInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CandidateInfo {
    pub id: Uuid,
    pub revision: u64,
    pub status: String,
    pub overrides: StageOverrides,
    pub input_images: u64,
    pub registered_images: u64,
    #[serde(rename = "points3D")]
    pub points_3d: u64,
    pub artifact_identity: String,
    pub prepared_identity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correction: Option<correction::MaskBinding>,
    /// Digests of the actual rows. A private copy and a new matcher both
    /// change the database file identity, even if all features were reused.
    pub features_identity: String,
    pub matching_identity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub colmap_release: Option<EngineRelease>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub registered: Vec<RegisteredView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unregistered: Vec<String>,
    /// Display only; prepared names remain the sole stable keys. Never
    /// persist source paths or allow display hints to affect validation.
    #[serde(
        default,
        skip_deserializing,
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub source_names: BTreeMap<String, String>,
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RegisteredView {
    pub name: String,
    pub camera_id: u32,
    pub center: [f64; 3],
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(in crate::pipeline) struct Catalog {
    revision: u64,
    entries: Vec<Record>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    info: CandidateInfo,
    receipt: Uuid,
    sha256: String,
    rejected: bool,
}

impl Record {
    fn verify_details(&self, inspected: &CandidateInfo) -> Result<()> {
        // The receipt, rather than mutable catalog display fields, is the
        // authority for the camera count and the actual mapper settings.
        if self.info.id != inspected.id
            || self.info.input_images != inspected.input_images
            || self.info.registered_images != inspected.registered_images
            || self.info.points_3d != inspected.points_3d
            || self.info.overrides != inspected.overrides
            || self
                .info
                .colmap_release
                .as_ref()
                .map(std::mem::discriminant)
                != inspected
                    .colmap_release
                    .as_ref()
                    .map(std::mem::discriminant)
        {
            return Err(invalid_artifact());
        }
        Ok(())
    }

    fn summary(&self, revision: u64, active: Uuid) -> CandidateInfo {
        let mut info = self.info.clone();
        info.revision = revision;
        info.status = if self.rejected {
            "rejected"
        } else if info.id == active {
            "active"
        } else {
            "candidate"
        }
        .into();
        info
    }
}

impl Catalog {
    /// A prepared generation may be shared across SfM attempts, but only
    /// within the same project and the same immutable correction lineage.
    fn verify_lineage(&self, original: Uuid, info: &CandidateInfo) -> Result<()> {
        let find = |id| {
            self.entries
                .iter()
                .find(|r| r.info.id == id)
                .map(|r| &r.info)
                .ok_or_else(invalid_artifact)
        };
        let first = find(original)?;
        if first.correction.is_some() {
            return Err(invalid_artifact());
        }
        if let Some(binding) = &info.correction {
            let base = find(binding.base_id)?;
            let owner = find(binding.generation)?;
            if base.correction.is_some()
                || base.prepared_identity != first.prepared_identity
                || binding.base_prepared_identity != base.prepared_identity
                || owner.correction != info.correction
                || owner.prepared_identity != info.prepared_identity
                || info.prepared_identity == base.prepared_identity
            {
                return Err(invalid_artifact());
            }
        } else if info.prepared_identity != first.prepared_identity {
            return Err(invalid_artifact());
        }
        Ok(())
    }
}

fn original_name<'a>(state: &'a PipelineStateFile, name: &'a str) -> &'a str {
    correction_binding(state)
        .filter(|b| b.prepared_view == name)
        .map_or(name, |b| b.view.as_str())
}

fn same_source_views(live: &PipelineStateFile, choice: &PipelineStateFile) -> bool {
    let (Some(a), Some(b)) = (&live.inputs, &choice.inputs) else {
        return false;
    };
    a.request == b.request
        && a.sources.len() == b.sources.len()
        && a.sources.iter().zip(&b.sources).all(|(a, b)| {
            a.id == b.id
                && a.identity == b.identity
                && a.projection == b.projection
                && a.originals == b.originals
                && a.dimensions == b.dimensions
                && a.names
                    .iter()
                    .map(|s| original_name(live, s))
                    .eq(b.names.iter().map(|s| original_name(choice, s)))
        })
}

fn error(code: &str) -> SplatError {
    SplatError::Process(code.into())
}

fn control(state: &PipelineStateFile) -> Option<&StageState> {
    state.inputs.as_ref()?.stage_control.as_deref()
}

fn active_id(state: &PipelineStateFile, original: Uuid) -> Uuid {
    control(state).and_then(|c| c.selected).unwrap_or(original)
}

pub(in crate::pipeline) fn bind_selected_paths(
    paths: &mut ProjectPaths,
    state: &PipelineStateFile,
) -> Result<()> {
    verify_selection(paths.id, state)?;
    if control(state).is_some_and(|c| c.selected.is_some()) {
        paths.colmap = colmap_dir(&paths.project, state.inputs.as_ref());
        validate_recovery_path(&paths.project, &paths.colmap)?;
        bind_prepared_paths(paths, state);
        if correction_binding(state).is_some() {
            for path in [
                &paths.frames,
                &paths.colmap_frames,
                &paths.masks,
                &paths.foreground_masks(),
            ] {
                validate_recovery_path(&paths.project, path)?;
            }
        }
    }
    Ok(())
}

/// Recovery is allowed to rebuild disposable training data. It may never
/// replace a reviewed alternative (including a re-selected original) with
/// whatever a fresh mapper invocation happens to produce.
pub(in crate::pipeline) fn verify_selection(
    original: Uuid,
    state: &PipelineStateFile,
) -> Result<()> {
    let Some(control) = control(state) else {
        return Ok(());
    };
    let Some(catalog) = &control.candidates else {
        return if control.selected.is_none() && control.correction.is_none() {
            Ok(())
        } else {
            Err(invalid_artifact())
        };
    };
    let id = control.selected.unwrap_or(original);
    let mut ids = BTreeSet::new();
    if control.selected == Some(original)
        || catalog.revision == 0
        || !catalog.entries.iter().all(|r| ids.insert(r.info.id))
        || !ids.contains(&original)
        || !state.reconstruction_complete
    {
        return Err(invalid_artifact());
    }
    let record = catalog
        .entries
        .iter()
        .find(|r| r.info.id == id && !r.rejected)
        .ok_or_else(invalid_artifact)?;
    catalog.verify_lineage(original, &record.info)?;
    if record.info.correction != control.correction
        || record.info.artifact_identity != identity(state, "reconstruction")?
        || record.info.prepared_identity != identity(state, "prepared")?
        || record.info.features_identity != row_identity(state, "features")?
        || record.info.matching_identity != row_identity(state, "matching")?
    {
        return Err(invalid_artifact());
    }
    Ok(())
}

fn identity<'a>(state: &'a PipelineStateFile, key: &str) -> Result<&'a str> {
    state
        .artifact_manifests
        .entries
        .get(key)
        .map(|m| m.artifact_identity.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(invalid_artifact)
}

fn row_identity<'a>(state: &'a PipelineStateFile, key: &str) -> Result<&'a str> {
    state
        .artifact_manifests
        .entries
        .get(key)
        .and_then(|m| m.semantic_identity.as_deref())
        .filter(|s| !s.is_empty())
        .ok_or_else(invalid_artifact)
}

pub(in crate::pipeline) struct Workspace {
    pub paths: ProjectPaths,
    pub metadata: ProjectMetadata,
    pub state: Box<PipelineStateFile>,
    digest: String,
}

impl Workspace {
    pub(in crate::pipeline) async fn open(project: &Path) -> Result<Self> {
        let metadata_path = project.join("project.json");
        let state_path = project.join("state.json");
        validate_recovery_path(project, &metadata_path)?;
        validate_recovery_path(project, &state_path)?;
        let id = serde_json::from_slice::<ProjectMetadata>(
            &read_durable_json_bytes(&metadata_path).await?,
        )?
        .id;
        let metadata = catalog::read_project_metadata_at(project, id).await?;
        let bytes = read_durable_json_bytes(&state_path).await?;
        let state: Box<PipelineStateFile> = serde_json::from_slice(&bytes)?;
        let mut paths = ProjectPaths::existing(id, project.to_owned());
        // A damaged active attempt must not prevent switching back to a
        // separately verified receipt. Check disk paths when inspecting the
        // actual target, or when binding a resumed pipeline invocation.
        verify_selection(id, &state)?;
        paths.colmap = colmap_dir(project, state.inputs.as_ref());
        bind_prepared_paths(&mut paths, &state);
        Ok(Self {
            paths,
            metadata,
            state,
            digest: format!("{:x}", Sha256::digest(bytes)),
        })
    }

    fn active(&self) -> Uuid {
        active_id(&self.state, self.paths.id)
    }

    pub(super) fn selection_version(&self) -> (Uuid, u64) {
        (
            self.active(),
            self.catalog().map_or(0, |catalog| catalog.revision),
        )
    }

    fn catalog(&self) -> Option<&Catalog> {
        control(&self.state)?.candidates.as_ref()
    }

    pub(in crate::pipeline) fn require_waiting(&self) -> Result<()> {
        let state = &self.state;
        if self.metadata.status != ProjectStatus::Interrupted
            || self.metadata.completed_at.is_some()
            || self.metadata.output.is_some()
            || self.metadata.imported.is_some()
            || state.preset != self.metadata.quality
            || waiting_step(state) != Some(CompletedStep::Reconstruction)
            || state.brush_complete
            || state.brush_training.resolved.is_some()
            || state.brush_training.dataset_identity.is_some()
            || state.validated_output.is_some()
            || state
                .artifact_manifests
                .entries
                .contains_key("trainingDataset")
        {
            return Err(error("INVALID_STAGE"));
        }
        verify_waiting(state)?;
        state.inputs.as_ref().ok_or_else(invalid_artifact)?;
        if self.metadata.reshoot.is_some() || !supports_alternatives(state) {
            return Err(error("UNSUPPORTED_INPUT"));
        }
        Ok(())
    }

    pub(in crate::pipeline) async fn verified_active(
        &self,
        cancel: &CancellationToken,
    ) -> Result<CandidateInfo> {
        inspect_state(&self.paths, &self.state, self.active(), cancel).await
    }

    async fn candidate(&self, id: Uuid, record: &Record) -> Result<Box<PipelineStateFile>> {
        self.catalog()
            .ok_or_else(invalid_artifact)?
            .verify_lineage(self.paths.id, &record.info)?;
        let path = receipt_path(&self.paths, record.receipt);
        validate_recovery_path(&self.paths.project, &path)?;
        let bytes = read_durable_json_bytes(path).await?;
        if format!("{:x}", Sha256::digest(&bytes)) != record.sha256 {
            return Err(invalid_artifact());
        }
        let snapshot: Box<PipelineStateFile> = serde_json::from_slice(&bytes)?;
        if active_id(&snapshot, self.paths.id) != id
            || correction_binding(&snapshot) != record.info.correction.as_ref()
            || identity(&snapshot, "reconstruction")? != record.info.artifact_identity
            || identity(&snapshot, "prepared")? != record.info.prepared_identity
            || row_identity(&snapshot, "features")? != record.info.features_identity
            || row_identity(&snapshot, "matching")? != record.info.matching_identity
            || !same_source_views(&self.state, &snapshot)
            || waiting_step(&snapshot) != Some(CompletedStep::Reconstruction)
            || snapshot.preset != self.state.preset
            || snapshot.gpu_selection != self.state.gpu_selection
            || snapshot.resolved_hardware != self.state.resolved_hardware
            || snapshot.generation_policy != self.state.generation_policy
            || snapshot.brush_complete
            || snapshot.brush_training.resolved.is_some()
        {
            return Err(invalid_artifact());
        }
        verify_waiting(&snapshot)?;
        Ok(snapshot)
    }

    /// A receipt is evidence for the selected reconstruction only. In
    /// particular it cannot roll back a training decision, hardware binding,
    /// retry allowance or project creation metadata.
    fn select(
        &self,
        snapshot: &mut PipelineStateFile,
        points_3d: u64,
    ) -> Result<Box<PipelineStateFile>> {
        if !same_source_views(&self.state, snapshot) {
            return Err(invalid_artifact());
        }
        let mut live = self.state.clone();
        let inputs = live.inputs.as_mut().ok_or_else(invalid_artifact)?;
        let mut chosen = snapshot.inputs.take().ok_or_else(invalid_artifact)?;
        if !ordinary_photos(&chosen) || inputs.sources.len() != chosen.sources.len() {
            return Err(invalid_artifact());
        }
        for (source, choice) in inputs.sources.iter_mut().zip(chosen.sources) {
            source.names = choice.names;
            source.panorama_records = choice.panorama_records;
            source.mask_preparation = choice.mask_preparation;
            source.feature_mask_names = choice.feature_mask_names;
            source.ordinary_image_preparation_version = choice.ordinary_image_preparation_version;
            source.adopted = choice.adopted;
            source.camera_ids = choice.camera_ids;
            source.camera_assignment = choice.camera_assignment;
        }
        inputs.mask_bindings = chosen.mask_bindings;
        inputs.reshoot_eligible = chosen.reshoot_eligible;
        inputs.source_adoption = chosen.source_adoption;
        inputs.unused = chosen.unused;
        inputs.expanded_matching = chosen.expanded_matching;
        inputs.gps_assistance = chosen.gps_assistance;
        inputs.telemetry = chosen.telemetry;
        let control = inputs
            .stage_control
            .as_deref_mut()
            .ok_or_else(invalid_artifact)?;
        let choice = chosen.stage_control.take().ok_or_else(invalid_artifact)?;
        control.waiting = choice.waiting;
        control.waiting_sparse_points = Some(points_3d);
        control.selected = choice.selected;
        control.correction = choice.correction;
        control.hash_prepared = choice.hash_prepared;
        control.colmap_release = choice.colmap_release;
        control.overrides.matching = choice.overrides.matching;
        control.overrides.max_features = choice.overrides.max_features;
        live.actual_transparency = snapshot.actual_transparency;
        for key in ["prepared", "features", "matching", "reconstruction"] {
            let entry = snapshot
                .artifact_manifests
                .entries
                .remove(key)
                .ok_or_else(invalid_artifact)?;
            live.artifact_manifests.entries.insert(key.into(), entry);
        }
        verify_waiting(&live)?;
        verify_selection(self.paths.id, &live)?;
        Ok(live)
    }

    async fn commit(&self, updated: &PipelineStateFile, cancel: &CancellationToken) -> Result<()> {
        let _guard = COMMIT.lock().await;
        let current = read_durable_json_bytes(&self.paths.state).await?;
        if format!("{:x}", Sha256::digest(current)) != self.digest {
            return Err(error("STALE_REVISION"));
        }
        if cancel.is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        atomic_write_json(&self.paths.state, updated).await
    }

    pub(in crate::pipeline) async fn append(
        &self,
        previous: CandidateInfo,
        candidate: &PipelineStateFile,
        id: Uuid,
        cancel: &CancellationToken,
    ) -> Result<CandidateInfo> {
        self.require_waiting()?;
        let changed_preparation = correction_binding(candidate) != correction_binding(&self.state);
        if changed_preparation {
            let binding = correction_binding(candidate).ok_or_else(invalid_artifact)?;
            if binding.generation != id
                || binding.base_id != previous.id
                || binding.base_prepared_identity != identity(&self.state, "prepared")?
                || correction_binding(&self.state).is_some()
                || !self
                    .verified_active(cancel)
                    .await?
                    .registered
                    .iter()
                    .any(|v| v.name == binding.view)
            {
                return Err(invalid_artifact());
            }
        }
        if id == self.paths.id
            || previous.id != self.active()
            || previous.artifact_identity != identity(&self.state, "reconstruction")?
            || self
                .catalog()
                .is_some_and(|catalog| catalog.entries.iter().any(|r| r.info.id == id))
            || !same_source_views(&self.state, candidate)
            || (identity(candidate, "prepared")? != identity(&self.state, "prepared")?)
                != changed_preparation
            || active_id(candidate, self.paths.id) != id
            || waiting_step(candidate) != Some(CompletedStep::Reconstruction)
        {
            return Err(invalid_artifact());
        }
        let mut info = inspect_state(&self.paths, candidate, id, cancel).await?;
        let mut catalog = self.catalog().cloned().unwrap_or_default();
        if catalog.entries.is_empty() {
            catalog
                .entries
                .push(save_receipt(&self.paths, &self.state, previous).await?);
        }
        catalog.revision = catalog
            .revision
            .checked_add(1)
            .ok_or_else(invalid_artifact)?;
        info.revision = catalog.revision;
        info.status = "candidate".into();
        catalog
            .entries
            .push(save_receipt(&self.paths, candidate, info.clone()).await?);
        catalog.verify_lineage(self.paths.id, &info)?;
        let mut updated = self.state.clone();
        set_catalog(&mut updated, catalog)?;
        verify_selection(self.paths.id, &updated)?;
        self.commit(&updated, cancel).await?;
        Ok(info)
    }
}

pub(in crate::pipeline) fn photo_request(request: &GenerationInputs) -> bool {
    matches!(request, GenerationInputs::Materials { items }
        if !items.is_empty() && items.iter().all(|i| !matches!(&i.source, InputSource::Video { .. })
            && i.projection == VideoProjection::Perspective))
}

/// Keep the recovery hint and the actual admission check in sync.
pub(in crate::pipeline) fn supports_alternatives(state: &PipelineStateFile) -> bool {
    state.reshoot.is_none()
        && state.gps.as_ref().is_none_or(|g| g.status == "absent")
        && state.inputs.as_ref().is_some_and(|inputs| {
            !inputs.imported_reconstruction
                && inputs.insv_rig.is_none()
                && inputs.insv_scale.is_none()
                && !inputs.sources.is_empty()
                && inputs.reference_image.is_none()
                && ordinary_photos(inputs)
        })
}

pub(in crate::pipeline) fn ordinary_photos(inputs: &InputCheckpoint) -> bool {
    photo_request(&inputs.request)
        && inputs
            .sources
            .iter()
            .all(|s| s.video.is_none() && s.projection == VideoProjection::Perspective)
}

fn set_catalog(state: &mut PipelineStateFile, catalog: Catalog) -> Result<()> {
    let saved = state
        .inputs
        .as_mut()
        .and_then(|i| i.stage_control.as_deref_mut())
        .ok_or_else(invalid_artifact)?;
    saved.candidates = Some(catalog);
    Ok(())
}

fn receipt_path(paths: &ProjectPaths, id: Uuid) -> PathBuf {
    paths.work.join(format!("sfm-receipt-{}.json", id.simple()))
}

async fn save_receipt(
    paths: &ProjectPaths,
    state: &PipelineStateFile,
    mut info: CandidateInfo,
) -> Result<Record> {
    let receipt = Uuid::new_v4();
    let path = receipt_path(paths, receipt);
    validate_recovery_path(&paths.project, &paths.work)?;
    atomic_write_json(&path, state).await?;
    let sha256 = format!(
        "{:x}",
        Sha256::digest(read_durable_json_bytes(&path).await?)
    );
    // Inspection reads the selected model itself. Do not duplicate all view
    // names and camera positions into every later work-order checkpoint.
    info.registered = Vec::new();
    info.unregistered = Vec::new();
    info.source_names.clear();
    Ok(Record {
        info,
        receipt,
        sha256,
        rejected: false,
    })
}

async fn inspect_state(
    project: &ProjectPaths,
    state: &PipelineStateFile,
    id: Uuid,
    cancel: &CancellationToken,
) -> Result<CandidateInfo> {
    let mut paths = project.clone();
    paths.colmap = colmap_dir(&paths.project, state.inputs.as_ref());
    bind_prepared_paths(&mut paths, state);
    if correction_binding(state).is_some() {
        for dir in [&paths.masks, &paths.foreground_masks()] {
            validate_recovery_path(&paths.project, dir)?;
        }
    }
    for path in [
        &paths.frames,
        &paths.colmap_frames,
        &paths.colmap.join("authoritative/cameras.bin"),
        &paths.colmap.join("authoritative/images.bin"),
        &paths.colmap.join("authoritative/points3D.bin"),
        &paths.colmap.join("database.db"),
    ] {
        validate_recovery_path(&paths.project, path)?;
    }
    overrides(state).validate()?;
    let mut verified = Box::new(state.clone());
    artifacts::normalize_collection_cancellable(&paths, &mut verified, None, cancel).await?;
    if !verified.reconstruction_complete
        || !verified.features_complete
        || !verified.matching_complete
        || !verified.retry_cache_pending.is_empty()
        || verified.database_recovery_pending.is_some()
    {
        return Err(invalid_artifact());
    }
    verify_waiting(&verified)?;
    let cancel = cancel.clone();
    crate::presets::spawn_pipeline_blocking(move || {
        let inputs = verified.inputs.as_ref().ok_or_else(invalid_artifact)?;
        let registered_names = inputs
            .sources
            .iter()
            .flat_map(|s| s.names.iter().cloned())
            .collect::<BTreeSet<_>>();
        let input_images = registered_names.len() as u64;
        let mut unregistered = registered_names;
        let authority = paths.colmap.join("authoritative");
        let report = ReconstructionValidator::validate_with_input_images(input_images, &authority)?;
        let model = read_model(&authority)?;
        let mut registered = Vec::with_capacity(model.images.len());
        for image in &model.images {
            if cancel.is_cancelled() {
                return Err(SplatError::Cancelled);
            }
            let camera = center(&image.pose);
            let name = image.pose.name.clone();
            if !unregistered.remove(&name) || !camera.iter().all(|v| v.is_finite()) {
                return Err(invalid_artifact());
            }
            registered.push(RegisteredView {
                name,
                camera_id: image.pose.camera_id,
                center: camera,
            });
        }
        if correction_binding(&verified).is_some_and(|b| unregistered.contains(&b.prepared_view))
            || registered.len() as u64 != report.registered_images
            || model.points.len() as u64 != report.points_3d
            || inputs.sources.iter().any(|source| {
                source.adopted
                    != source
                        .names
                        .iter()
                        .filter(|name| !unregistered.contains(*name))
                        .count() as u64
            })
        {
            return Err(invalid_artifact());
        }
        artifacts::ArtifactRecorder::default().verify_reviewed_model(
            &paths,
            &verified,
            registered.iter().map(|view| view.name.clone()),
            &cancel,
        )?;
        let mut effective = overrides(&verified);
        if let GenerationInputs::Materials { items } = &inputs.request {
            if let Some(item) = items.first().filter(|first| {
                items
                    .iter()
                    .all(|item| item.image_matching_strategy == first.image_matching_strategy)
            }) {
                effective
                    .matching
                    .get_or_insert(item.image_matching_strategy);
            }
        }
        if let Some(config) = &verified.configuration {
            effective.max_features.get_or_insert(
                config
                    .qualities
                    .get(verified.preset)
                    .automatic_optimization_on
                    .sfm_max_features,
            );
        }
        let mut source_names = BTreeMap::new();
        for source in &inputs.sources {
            if source.video.is_some() || source.names.len() != source.originals.len() {
                continue;
            }
            for (name, file) in source.names.iter().zip(&source.originals) {
                if let Some(base) = file
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|n| !n.contains(['/', '\\', ':']) && !n.chars().any(char::is_control))
                {
                    source_names.insert(name.clone(), base.to_owned());
                }
            }
        }
        Ok(CandidateInfo {
            id,
            revision: 0,
            status: "active".into(),
            overrides: effective,
            input_images,
            registered_images: registered.len() as u64,
            points_3d: model.points.len() as u64,
            artifact_identity: identity(&verified, "reconstruction")?.into(),
            prepared_identity: identity(&verified, "prepared")?.into(),
            correction: correction_binding(&verified).cloned(),
            features_identity: row_identity(&verified, "features")?.into(),
            matching_identity: row_identity(&verified, "matching")?.into(),
            colmap_release: control(&verified).and_then(|c| c.colmap_release),
            registered,
            unregistered: unregistered.into_iter().collect(),
            source_names,
            unavailable_reason: None,
        })
    })
    .await
    .map_err(|e| SplatError::Process(e.to_string()))?
}

/// Inspect the live selection while the stopped run still owns its identity.
/// If B is damaged, the user must remain able to select A without resuming B.
pub(crate) async fn verify_resume_selection(
    project: &Path,
    state: &PipelineStateFile,
    cancel: &CancellationToken,
) -> Result<()> {
    if waiting_step(state) != Some(CompletedStep::Reconstruction)
        || !has_reconstruction_choice(state)
    {
        return Ok(());
    }
    let workspace = Workspace::open(project).await?;
    workspace.require_waiting()?;
    if workspace.active() != active_id(state, workspace.paths.id) {
        return Err(error("STALE_REVISION"));
    }
    if correction_binding(state).is_some_and(|b| b.missing_foreground(&workspace.paths)) {
        return Err(error("ARTIFACT_INVALID: foregroundMaskMissing"));
    }
    let details = workspace
        .verified_active(cancel)
        .await
        .map_err(|e| match e {
            SplatError::Cancelled => e,
            _ => invalid_artifact(),
        })?;
    if let Some(catalog) = workspace.catalog() {
        catalog
            .entries
            .iter()
            .find(|r| r.info.id == workspace.active())
            .ok_or_else(invalid_artifact)?
            .verify_details(&details)?;
    }
    Ok(())
}

pub(crate) async fn list_candidates(project: &Path) -> Result<CandidateList> {
    let workspace = Workspace::open(project).await?;
    let active = workspace.active();
    if let Some(catalog) = workspace.catalog() {
        let revision = catalog.revision;
        let candidates = catalog
            .entries
            .iter()
            .map(|entry| {
                let mut summary = entry.summary(revision, active);
                if summary
                    .correction
                    .as_ref()
                    .is_some_and(|b| b.missing_foreground(&workspace.paths))
                {
                    summary.unavailable_reason = Some("foregroundMaskMissing".into());
                }
                summary
            })
            .collect();
        return Ok(CandidateList {
            revision,
            active,
            candidates,
        });
    }
    workspace.require_waiting()?;
    let mut original = workspace.verified_active(&CancellationToken::new()).await?;
    original.registered = Vec::new();
    original.unregistered = Vec::new();
    original.source_names.clear();
    Ok(CandidateList {
        revision: 0,
        active,
        candidates: vec![original],
    })
}

pub(crate) async fn inspect_candidate(project: &Path, id: Uuid) -> Result<CandidateInfo> {
    let workspace = Workspace::open(project).await?;
    let cancel = CancellationToken::new();
    if let Some(catalog) = workspace.catalog() {
        let record = catalog
            .entries
            .iter()
            .find(|e| e.info.id == id)
            .ok_or_else(|| error("ARTIFACT_NOT_FOUND"))?;
        let snapshot = workspace.candidate(id, record).await?;
        let mut result = inspect_state(&workspace.paths, &snapshot, id, &cancel).await?;
        record.verify_details(&result)?;
        let summary = record.summary(catalog.revision, workspace.active());
        result.status = summary.status;
        result.revision = summary.revision;
        return Ok(result);
    }
    if id != workspace.active() {
        return Err(error("ARTIFACT_NOT_FOUND"));
    }
    workspace.require_waiting()?;
    workspace.verified_active(&cancel).await
}

pub(crate) async fn decide_candidate(
    project: &Path,
    id: Uuid,
    expected_revision: u64,
    adopt: bool,
    cancel: CancellationToken,
) -> Result<CandidateInfo> {
    if cancel.is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    let workspace = Workspace::open(project).await?;
    workspace.require_waiting()?;
    let mut catalog = workspace.catalog().cloned().unwrap_or_default();
    if expected_revision != catalog.revision {
        return Err(error("STALE_REVISION"));
    }
    if catalog.entries.is_empty() && id == workspace.active() {
        if !adopt {
            return Err(error("INVALID_STAGE"));
        }
        return workspace.verified_active(&cancel).await;
    }
    let record = catalog
        .entries
        .iter_mut()
        .find(|e| e.info.id == id)
        .ok_or_else(|| error("ARTIFACT_NOT_FOUND"))?;
    if record.rejected || (!adopt && id == workspace.active()) {
        return Err(error("INVALID_STAGE"));
    }
    let mut updated = if adopt {
        let mut snapshot = workspace.candidate(id, record).await?;
        let details = inspect_state(&workspace.paths, &snapshot, id, &cancel).await?;
        record.verify_details(&details)?;
        workspace.select(&mut snapshot, details.points_3d)?
    } else {
        record.rejected = true;
        workspace.state.clone()
    };
    catalog.revision = catalog
        .revision
        .checked_add(1)
        .ok_or_else(invalid_artifact)?;
    let info = record.summary(catalog.revision, active_id(&updated, workspace.paths.id));
    set_catalog(&mut updated, catalog)?;
    verify_selection(workspace.paths.id, &updated)?;
    workspace.commit(&updated, &cancel).await?;
    Ok(info)
}
