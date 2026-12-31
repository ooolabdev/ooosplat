//! Read-only bridge from a completed native generation to standalone training.
//! The original publication and checkpoint remain authoritative after adoption.
//! Never use an input path from a request, an old task or the dataset signature.

use super::{
    artifacts::{self, ArtifactRecorder},
    execution_plan::ExecutionPlan,
    geometry_supervision,
    inputs::GenerationInputs,
    publication::{self, PublicationPhase, PublicationTransaction},
    runner::owned_path,
    PipelineStage,
};
use crate::{
    desktop::steps,
    error::SplatError,
    presets::spawn_pipeline_blocking,
    project::{
        catalog, manager::read_durable_json_bytes_sync, PipelineStateFile, ProjectMetadata,
        ProjectPaths, ProjectStatus, PROJECT_APP_ID,
    },
    reconstruction::ply::inspect_gaussian_ply,
    tasks::{Result, ServiceError},
    video::{self, panorama::VideoProjection},
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[cfg(test)]
#[path = "retrain_tests.rs"]
mod tests;

const DATASET: &str = "work/brush/dataset";
const SIGNATURE: &str = "inputs-dataset.json";
const MODEL: &str = "sparse/0";
const BINARIES: [&str; 3] = ["cameras.bin", "images.bin", "points3D.bin"];

/// Keep this value alive until the desktop has finished reading the snapshot.
#[derive(Debug)]
pub(crate) struct Source {
    pub current: Option<Uuid>,
    pub dataset: PathBuf,
    pub original_dataset: PathBuf,
    pub identity: String,
    pub registered: usize,
    pub instantgs: bool,
    _snapshot: TempDir,
}

fn unsupported() -> ServiceError {
    ServiceError::new(
        "UNSUPPORTED_INPUT",
        "仅支持已完成的原生普通视频或照片项目，暂不支持 Alpha、蒙版、几何辅助、全景、补拍或导入数据",
    )
}

fn restricted(restriction: &str, message: &str) -> ServiceError {
    let mut error = ServiceError::new("UNSUPPORTED_INPUT", message);
    error.details = Some(serde_json::json!({"restriction":restriction}));
    error
}

fn changed() -> ServiceError {
    ServiceError::new(
        "INPUT_CHANGED",
        "原项目训练数据集缺失、已更改或与完成记录不符",
    )
}

fn check_cancel(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(SplatError::Cancelled.into());
    }
    Ok(())
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    spawn_pipeline_blocking(f)
        .await
        .map_err(|error| ServiceError::new("TASK_ERROR", error.to_string()))?
}

/// A hint for the selected project only. No engine, pixel hashes, PLY checksum,
/// reconstruction parser, or temporary files. Admission always reopens the project.
pub(crate) async fn available(project_id: Uuid) -> Result<Option<bool>> {
    let root = catalog::registered_project_path(project_id).await?;
    let project = Project::read(
        ProjectPaths::existing(project_id, root),
        CancellationToken::new(),
    )
    .await;
    Ok(match project {
        Ok(project) => blocking(move || project.rgb_hint()).await.ok(),
        Err(_) => None,
    })
}

/// A capability is not a ticket: never authorize a later run from these hints.
pub(crate) struct Capability {
    pub current: Option<Uuid>,
    pub instantgs: bool,
    pub registered: usize,
    pub points: u64,
}

pub(crate) async fn capability(
    project_id: Uuid,
    verify: bool,
    cancel: CancellationToken,
) -> Result<Capability> {
    let root = catalog::registered_project_path(project_id).await?;
    let project = Project::read(ProjectPaths::existing(project_id, root), cancel.clone()).await?;
    if verify {
        project.validate(None, &cancel).await?;
    }
    blocking(move || {
        check_cancel(&cancel)?;
        Ok(Capability {
            current: project.metadata.adopted_artifact_id(),
            instantgs: project.rgb_hint()?,
            registered: project.images.len(),
            points: project
                .state
                .validated_output
                .as_ref()
                .ok_or_else(changed)?
                .points_3d,
        })
    })
    .await
}

pub(crate) async fn source(project_id: Uuid, cancel: CancellationToken) -> Result<Source> {
    let project = validated(project_id, None, &cancel).await?;
    blocking(move || project.snapshot(&cancel)).await
}

/// Repeat admission against the registered original, without allocating a
/// second snapshot. A replacement with a different valid receipt is stale too.
pub(crate) async fn verify(
    project_id: Uuid,
    source: &Source,
    cancel: CancellationToken,
) -> Result<()> {
    let project = validated(project_id, Some(&source.identity), &cancel).await?;
    if project.metadata.adopted_artifact_id() != source.current {
        return Err(ServiceError::new(
            "STALE_REVISION",
            "项目模型已变更，请刷新后重试",
        ));
    }
    Ok(())
}

async fn validated(
    project_id: Uuid,
    identity: Option<&str>,
    cancel: &CancellationToken,
) -> Result<Project> {
    check_cancel(cancel)?;
    let root = catalog::registered_project_path(project_id).await?;
    let project = Project::read(ProjectPaths::existing(project_id, root), cancel.clone()).await?;
    project.validate(identity, cancel).await?;
    Ok(project)
}

struct Project {
    paths: ProjectPaths,
    metadata: ProjectMetadata,
    state: Box<PipelineStateFile>,
    published_sha256: String,
    dataset: PathBuf,
    pixels: String,
    images: Vec<String>,
}

impl Project {
    async fn read(paths: ProjectPaths, cancel: CancellationToken) -> Result<Self> {
        check_cancel(&cancel)?;
        // Check the registered root itself and its parents before opening JSON.
        let anchor = paths.project.ancestors().last().ok_or_else(changed)?;
        if paths.id.is_nil() || !paths.project.is_absolute() || paths.project.file_name().is_none()
            || paths.project.components().any(|part|
                matches!(part, std::path::Component::Normal(name) if name.as_encoded_bytes().contains(&b':')))
        {
            return Err(changed());
        }
        let check_json = |path: &Path| -> Result<()> {
            owned_path(anchor, path)?;
            if !fs::symlink_metadata(path)?.is_file() {
                return Err(changed());
            }
            Ok(())
        };
        check_json(&paths.metadata)?;
        let metadata = catalog::read_project_metadata_at(&paths.project, paths.id).await?;
        if metadata.app_id != PROJECT_APP_ID
            || metadata.project_path != paths.project
            || metadata.status != ProjectStatus::Completed
            || metadata.is_steps_project()
            || metadata.imported.is_some()
            || metadata.reshoot.is_some()
        {
            return Err(unsupported());
        }
        let transaction = paths.work.join(publication::TRANSACTION_FILE_NAME);
        check_json(&paths.state)?;
        check_json(&transaction)?;
        let tx = publication::load_transaction(&paths.project, &transaction)
            .await?
            .ok_or_else(changed)?;
        blocking(move || {
            check_cancel(&cancel)?;
            let state: Box<PipelineStateFile> =
                serde_json::from_slice(&read_durable_json_bytes_sync(&paths.state)?)?;
            check_recipe(&state)?;
            check_completion(&paths, &metadata, &state, &tx)?;
            let dataset = paths.project.join(DATASET);
            let images = check_layout(&paths, &dataset, &state, &cancel)?;
            let pixels = check_signature(&dataset, &state)?;
            Ok(Self {
                paths,
                state,
                metadata,
                published_sha256: tx.candidate_sha256,
                dataset,
                images,
                pixels,
            })
        })
        .await
    }

    fn identity(&self) -> &str {
        &self.state.artifact_manifests.entries["trainingDataset"].artifact_identity
    }

    fn rgb_hint(&self) -> Result<bool> {
        let mut rgb = true;
        for name in &self.images {
            rgb &= steps::retrain_image_is_rgb(&self.dataset.join("images").join(name))?;
        }
        Ok(rgb)
    }

    async fn validate(&self, expected: Option<&str>, cancel: &CancellationToken) -> Result<()> {
        check_cancel(cancel)?;
        if expected.is_some_and(|id| id != self.identity()) {
            return Err(changed());
        }
        if self.metadata.adopted_artifact_id().is_some() {
            // Only the catalog can authorize the current version's private receipt.
            let complete =
                catalog::project_is_durably_completed(&self.paths.project, &self.metadata);
            tokio::select! {
                _ = cancel.cancelled() => return Err(SplatError::Cancelled.into()),
                ok = complete => if !ok { return Err(changed()); }
            }
        } else if geometry_supervision::hash(&self.paths.project.join("final.ply"), cancel).await?
            != self.published_sha256
        {
            // Compare to the very transaction checked above. Reopening the
            // catalog here could bind the model to a different publication.
            return Err(changed());
        }
        // The normal resume reader can fall back to work/colmap/authoritative
        // and work/frames. Scope it to the flat dataset instead. Its sparse/
        // contains only 0/, so a failed proof cannot open upstream caches.
        let mut scoped = self.paths.clone();
        scoped.frames = self.dataset.join("images");
        scoped.colmap = self.dataset.join("sparse");
        let proof = ArtifactRecorder::default()
            .resume_training(&scoped, &self.state, None, cancel.clone())
            .await;
        check_cancel(cancel)?;
        let proof = proof.map_err(|_| changed())?.ok_or_else(changed)?;
        let output = self.state.validated_output.as_ref().ok_or_else(changed)?;
        if proof
            .dataset
            .is_none_or(|data| data.path != self.dataset || data.has_erp)
            || proof.model != self.dataset.join(MODEL)
            || proof.report.input_images != output.input_images
            || proof.report.registered_images != output.registered_images
            || proof.report.points_3d != output.points_3d
        {
            return Err(changed());
        }
        Ok(())
    }
}

fn check_recipe(state: &PipelineStateFile) -> Result<()> {
    let inputs = state.inputs.as_ref().ok_or_else(unsupported)?;
    let GenerationInputs::Materials { items } = &inputs.request else {
        return Err(unsupported());
    };
    let policy = state
        .generation_policy
        .ok_or_else(unsupported)?
        .validate()?;
    let train = &state.brush_training;
    if state.gps.as_ref().is_some_and(|g| {
        !matches!(g.status.as_str(), "absent" | "fallback")
            || g.transform.is_some()
            || g.output_identity.is_some()
    }) || inputs
        .gps_assistance
        .as_ref()
        .is_some_and(|g| g.status == "enabled")
    {
        return Err(restricted(
            "GPS_ASSISTANCE",
            "暂不支持对已使用 GPS 辅助匹配或对齐的重建再次训练",
        ));
    }
    if state.reshoot.is_some() {
        return Err(restricted(
            "RESHOOT_PROJECT",
            "补拍项目不能复用普通项目的训练数据。",
        ));
    }
    if state.panorama.is_some()
        || state.video_projection == VideoProjection::Equirectangular
        || inputs.insv_rig.is_some()
        || inputs.insv_scale.is_some()
        || !inputs.insv_stereo.is_empty()
    {
        return Err(restricted(
            "PANORAMA_OR_RIG",
            "全景或双镜头项目不能按普通相机再次训练。",
        ));
    }
    if state.actual_transparency == Some(true)
        || state.video.as_ref().is_some_and(|v| v.has_alpha)
        || state.image_sequence.as_ref().is_some_and(|v| v.has_alpha)
        || state
            .frames
            .as_ref()
            .is_some_and(|f| f.has_alpha || f.mask_count.unwrap_or(0) != 0)
        || !inputs.mask_bindings.is_empty()
        || items.iter().any(|item| item.masks.is_some())
        || train.alpha_mode(false)?.is_some()
    {
        return Err(restricted(
            "ALPHA_OR_MASK",
            "暂不支持复用带透明通道或遮罩的训练数据。",
        ));
    }
    if policy.geometry_assistance_enabled == Some(true)
        || policy.geometry_view_policy.is_some()
        || train.capability_route.is_some()
    {
        return Err(restricted(
            "GEOMETRY_ASSISTANCE",
            "暂不支持复用启用了几何辅助的训练数据。",
        ));
    }
    if train.legacy_dataset_identity.is_some()
        || train.legacy_initialization_sha256.is_some()
        || inputs.imported_reconstruction
        || inputs.init_sh_degree.is_some()
        || inputs.execution_plan.as_ref() != Some(&ExecutionPlan::normal())
        || inputs.stage_control.as_ref().is_some_and(|s| {
            s.correction.is_some() || s.mask_generation.is_some() || s.waiting.is_some()
        })
    {
        return Err(unsupported());
    }
    // Modern plain RGB training records a disabled geometry recipe too.
    if let Some(saved) = &train.geometry {
        let mut rgb = geometry_supervision::rgb_checkpoint(
            state.configuration.as_ref().and_then(|c| c.geometry),
            policy.geometry_assistance_enabled == Some(false),
        );
        rgb.brush_sha256.clone_from(&saved.brush_sha256);
        if saved != &rgb {
            return Err(unsupported());
        }
    }
    if items.is_empty()
        || items.len() != inputs.sources.len()
        || items.iter().zip(&inputs.sources).any(|(item, source)| {
            item.projection != VideoProjection::Perspective
                || source.projection != VideoProjection::Perspective
                || item.id != source.id
                || source.id == "__source"
                || item.identity.as_ref() != Some(&source.identity)
                || source.mask_preparation.is_some()
                || source
                    .feature_mask_names
                    .as_ref()
                    .is_some_and(|names| !names.is_empty())
                || source.video.as_ref().is_some_and(|v| v.has_alpha)
                || source.image_sequence.as_ref().is_some_and(|v| v.has_alpha)
                || source
                    .frames
                    .as_ref()
                    .is_some_and(|f| f.has_alpha || f.mask_count.unwrap_or(0) != 0)
                || source.adopted > source.names.len() as u64
        })
    {
        return Err(unsupported());
    }
    if inputs.version != 1
        || !inputs.prepared
        || inputs.reference_image.is_none()
        || inputs.source_adoption.len() != items.len()
        || !inputs.recovery_sources.is_empty()
        || !state.features_complete
        || !state.matching_complete
        || !state.reconstruction_complete
        || !state.brush_complete
        || state.stage != PipelineStage::Completed
        || !state.retry_cache_pending.is_empty()
        || state.database_recovery_pending.is_some()
        || state.bridge_backfill.status == crate::planner::BridgeBackfillStatus::Running
        || super::legacy_focal_cache::pending_archive(state)
        || inputs
            .temporary_png_focal_records
            .as_ref()
            .is_some_and(|records| !records.is_empty())
        || state.artifact_manifests.version != artifacts::ARTIFACT_MANIFEST_VERSION
        || state.configuration.is_none()
        || train.resolved.is_none()
        || train.dataset_identity.is_none()
    {
        return Err(changed());
    }
    Ok(())
}

fn check_completion(
    paths: &ProjectPaths,
    metadata: &ProjectMetadata,
    state: &PipelineStateFile,
    tx: &PublicationTransaction,
) -> Result<()> {
    let creation = state.creation.as_ref().ok_or_else(changed)?;
    let intent = &creation.intent;
    if !creation.ready
        || intent.project_id != paths.id
        || intent.project_path != paths.project
        || intent.task_id.is_nil()
        || intent.intent_id.is_nil()
        || intent.creating_run_id.is_nil()
        || metadata.workspace_task_id != Some(intent.task_id)
        || metadata.quality != state.preset
        || metadata.input_type != state.input_type
        || metadata.completed_at.is_none()
        || metadata.output.is_none()
        || !matches!(
            tx.phase,
            PublicationPhase::ProjectViewsReconciled | PublicationPhase::Reconciled
        )
        || tx.committed_at.is_none()
        || tx.transaction_id.is_nil()
        || tx.destination_relative_path != Path::new("final.ply")
        || tx.identity.geometry.is_some()
        || tx.identity.rgb_fallback.is_some()
        || tx.identity.geometry_skip_receipt.is_some()
        || tx.identity.source_identity.is_some()
        || tx.identity.attempt_id != super::stage_control::training_dir_name(state, 0)
        || tx.identity.configuration_identity
            != state
                .generation_policy
                .map(|p| format!("generation-policy-v{}", p.version))
        || tx.output_sha256.as_ref() != Some(&tx.candidate_sha256)
    {
        return Err(changed());
    }
    let candidate = artifacts::review_training_receipt(state).map_err(|_| changed())?;
    let [file] = candidate.files.as_slice() else {
        return Err(changed());
    };
    let output = state.validated_output.as_ref().ok_or_else(changed)?;
    if output.final_ply != tx.output.final_ply
        || output.splat_count == 0
        || output.splat_count != tx.output.splat_count
        || output.splat_count != candidate.expected_count
        || output.file_size != tx.output.file_size
        || output.file_size != file.file_size
        || output.input_images != tx.output.input_images
        || output.registered_images < 2
        || output.registered_images != tx.output.registered_images
        || output.registered_images > output.input_images
        || output.points_3d == 0
        || output.points_3d != tx.output.points_3d
        || tx.candidate_relative_path != Path::new(&file.relative_path)
        || file.sha256.as_ref() != Some(&tx.candidate_sha256)
        || candidate.semantic_identity.as_ref()
            != Some(&artifacts::candidate_recipe_identity(state)?)
    {
        return Err(changed());
    }
    // A selection supersedes the visible PLY, never the generation receipt.
    if metadata.adopted_artifact_id().is_none()
        && (metadata.model != "final.ply"
            || metadata.output.as_ref().is_none_or(|m| {
                m.final_ply != output.final_ply
                    || m.splat_count != output.splat_count
                    || m.file_size != output.file_size
            }))
    {
        return Err(changed());
    }
    let visible = metadata.output.as_ref().ok_or_else(changed)?;
    owned_path(&paths.project, &visible.final_ply)?;
    if !fs::symlink_metadata(&visible.final_ply)?.is_file() {
        return Err(changed());
    }
    let info = inspect_gaussian_ply(&visible.final_ply)?;
    if info.file_size != visible.file_size || info.splat_count != visible.splat_count {
        return Err(changed());
    }
    Ok(())
}

/// Exact directory membership prevents hidden geometry, foreground masks,
/// initializers, additional model formats or redirected descendants from being
/// silently dropped when producing the standalone dataset.
fn check_layout(
    paths: &ProjectPaths,
    root: &Path,
    state: &PipelineStateFile,
    cancel: &CancellationToken,
) -> Result<Vec<String>> {
    let receipt = state
        .artifact_manifests
        .entries
        .get("trainingDataset")
        .ok_or_else(changed)?;
    let output = state.validated_output.as_ref().ok_or_else(changed)?;
    if receipt.expected_count != output.registered_images
        || receipt.expected_count.checked_add(4) != Some(receipt.files.len() as u64)
        || receipt
            .files
            .windows(2)
            .any(|files| files[0].relative_path >= files[1].relative_path)
    {
        return Err(changed());
    }
    for (relative, count) in [
        ("", 3),
        ("sparse", 1),
        (MODEL, 3),
        ("images", receipt.files.len() - 4),
    ] {
        let dir = root.join(relative);
        owned_path(&paths.project, &dir)?;
        let mut entries = fs::read_dir(&dir)?;
        for _ in 0..count {
            check_cancel(cancel)?;
            entries.next().transpose()?.ok_or_else(changed)?;
        }
        if entries.next().transpose()?.is_some() {
            return Err(unsupported());
        }
    }
    let mut images = Vec::new();
    for file in &receipt.files {
        check_cancel(cancel)?;
        let relative = file
            .relative_path
            .strip_prefix("work/brush/dataset/")
            .ok_or_else(changed)?;
        if let Some(name) = relative.strip_prefix("images/") {
            if name.contains(['/', '\\', ':'])
                || name.chars().any(char::is_control)
                || !video::is_image_file(Path::new(name))
            {
                return Err(changed());
            }
            images.push(name.to_owned());
        } else if (relative != SIGNATURE
            && !relative
                .strip_prefix("sparse/0/")
                .is_some_and(|name| BINARIES.contains(&name)))
            || file.sha256.is_none()
        {
            return Err(changed());
        }
        let path = root.join(relative);
        owned_path(&paths.project, &path)?;
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_file() || file.file_size == 0 || metadata.len() != file.file_size {
            return Err(changed());
        }
    }
    if images.len() as u64 != output.registered_images {
        return Err(changed());
    }
    Ok(images)
}

fn check_signature(root: &Path, state: &PipelineStateFile) -> Result<String> {
    let signature = fs::read(root.join(SIGNATURE))?;
    let expected = state.artifact_manifests.entries["trainingDataset"]
        .files
        .iter()
        .find(|file| file.relative_path == "work/brush/dataset/inputs-dataset.json")
        .and_then(|file| file.sha256.as_ref())
        .ok_or_else(changed)?;
    if format!("{:x}", Sha256::digest(&signature)) != *expected {
        return Err(changed());
    }
    let (key, dataset): (String, Value) = serde_json::from_slice(&signature)?;
    let fields: Vec<Value> = serde_json::from_str(&key)?;
    if state.brush_training.dataset_identity.as_ref() != Some(&key)
        || fields.len() != 8
        || fields[0] != "content-bound-dataset-v1"
        || fields[1] != dataset["derivation_version"]
        || fields[1] != 3
        || dataset["path"].as_str().map(Path::new) != Some(root)
        || dataset["has_erp"] != false
        || !dataset["mask_training"].is_null()
        || ArtifactRecorder::registered_pixel_proof(state).is_some_and(|p| fields[3] != p)
    {
        return Err(changed());
    }
    // Compatibility undistortion binds the generated rasters separately.
    // Native copies retain the registered source pixel identity.
    dataset["output_pixel_identity"]
        .as_str()
        .or_else(|| fields[3].as_str())
        .filter(|digest| digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_owned)
        .ok_or_else(changed)
}

impl Project {
    fn snapshot(&self, cancel: &CancellationToken) -> Result<Source> {
        check_cancel(cancel)?;
        owned_path(&self.paths.project, &self.paths.work)?;
        let snapshot = tempfile::Builder::new()
            .prefix(".retrain-")
            .tempdir_in(&self.paths.work)?;
        let root = snapshot.path();
        fs::create_dir(root.join("images"))?;
        fs::create_dir_all(root.join(MODEL))?;
        let mut pixels = Sha256::new();
        let mut buffer = vec![0; 256 * 1024];
        // The receipt was verified against disk. Bind the bytes actually copied
        // as well, including same-length replacements between proof and staging.
        for file in &self.state.artifact_manifests.entries["trainingDataset"].files {
            let relative = file
                .relative_path
                .strip_prefix("work/brush/dataset/")
                .ok_or_else(changed)?;
            if relative == SIGNATURE {
                continue;
            }
            check_cancel(cancel)?;
            let from = self.dataset.join(relative);
            owned_path(&self.paths.project, &from)?;
            let mut input = File::open(from)?;
            let mut output = File::create_new(root.join(relative))?;
            let mut hash = Sha256::new();
            let mut remaining = file.file_size;
            loop {
                check_cancel(cancel)?;
                let n = input.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                remaining = remaining.checked_sub(n as u64).ok_or_else(changed)?;
                hash.update(&buffer[..n]);
                output.write_all(&buffer[..n])?;
            }
            if remaining != 0 {
                return Err(changed());
            }
            let digest = format!("{:x}", hash.finalize());
            if let Some(name) = relative.strip_prefix("images/") {
                // Same sorted name + hex digest framing as registered_pixel_identity_observed.
                pixels.update((name.len() as u64).to_le_bytes());
                pixels.update(name.as_bytes());
                pixels.update(digest);
            } else if file.sha256.as_ref() != Some(&digest) {
                return Err(changed());
            }
        }
        if format!("{:x}", pixels.finalize()) != self.pixels {
            return Err(changed());
        }
        let (registered, instantgs) = steps::inspect_retrain_dataset(root, cancel)?;
        if registered != self.images.len() {
            return Err(changed());
        }
        check_cancel(cancel)?;
        Ok(Source {
            current: self.metadata.adopted_artifact_id(),
            dataset: root.to_owned(),
            original_dataset: self.dataset.clone(),
            identity: self.identity().to_owned(),
            registered,
            instantgs,
            _snapshot: snapshot,
        })
    }
}
