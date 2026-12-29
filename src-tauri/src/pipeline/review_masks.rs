//! Read and revise only a delegated, sealed masks checkpoint. View IDs are
//! scoped to the project, source, original frame number, role and sensor.
//! A page, crop or drawing never supplies a path or an inference cache key.
use super::{insv_rig, owned_path};
use crate::{
    error::{Result, SplatError},
    pipeline::{
        artifacts::{validate_recovery_path, ArtifactRecorder},
        inputs::{GenerationInputs, InputCheckpoint, MaterialInput, SourceCheckpoint},
        material_masks::{self as masks, PreparedMaskView},
        stage_control::{self, invalid_artifact as invalid, WaitingCheckpoint},
        work_order::CompletedStep,
    },
    project::{manager::read_durable_json_bytes, PipelineStateFile, ProjectPaths, ProjectStatus},
    video::panorama::{fingerprint_cancellable as fingerprint, MAX_DECODE_BYTES},
};
use image::{DynamicImage, GrayImage, Luma, RgbImage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[path = "review_masks/brush.rs"]
mod brush;
#[path = "review_masks/evidence.rs"]
mod evidence;
#[path = "review_masks/freeze.rs"]
mod freeze;
#[path = "review_masks/panorama.rs"]
mod panorama;
#[path = "review_masks/revise.rs"]
mod revise;
#[cfg(test)]
#[path = "review_masks/tests.rs"]
mod tests;

pub(super) use brush::Paint;
use brush::Patch;

/// Check the request against the full prepared frame before an attempt
/// is recorded. The writer still checks it against the sealed pixels.
pub(crate) fn validate_strokes(value: &Value, size: (u32, u32)) -> Result<()> {
    Patch::parse(value.clone())?.validate_size(size)
}
pub(super) use evidence::View;
use evidence::{Index, Options};
pub(super) use freeze::source_key;
pub(in crate::pipeline) use freeze::{Freeze, Receipt};
use insv_rig::masks::ReviewRig;
pub(super) use panorama::panorama_fallback;
pub(super) use revise::Draft;

pub(super) fn bad_request() -> SplatError {
    SplatError::Process("INVALID_ARGUMENT".into())
}

fn stale() -> SplatError {
    SplatError::Process("STALE_EVIDENCE".into())
}

fn check(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err(SplatError::Cancelled)
    } else {
        Ok(())
    }
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn is_digest(key: &str) -> bool {
    key.len() == 64
        && key
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn verify_hash(path: &Path, hash: &str, cancel: &CancellationToken) -> Result<()> {
    check(cancel)?;
    if !is_digest(hash)
        || !fs::symlink_metadata(path)?.is_file()
        || fingerprint(path, cancel)? != hash
    {
        return Err(invalid());
    }
    Ok(())
}

/// Decode the same verified bytes, including hidden RGB, without an
/// intervening reopen. Every mask-aware output in this flow is a PNG.
pub(super) fn verified_image(
    file: &Path,
    hash: &str,
    size: (u32, u32),
    cancel: &CancellationToken,
) -> Result<DynamicImage> {
    check(cancel)?;
    let metadata = fs::symlink_metadata(file)?;
    if !metadata.is_file()
        || metadata.len() > MAX_DECODE_BYTES
        || size.0 == 0
        || size.1 == 0
        || u64::from(size.0) * u64::from(size.1) > MAX_DECODE_BYTES / 4
    {
        return Err(invalid());
    }
    let mut input = fs::File::open(file)?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    let mut chunk = vec![0u8; 256 * 1024];
    loop {
        check(cancel)?;
        let n = input.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
        if bytes.len() as u64 > metadata.len() {
            return Err(invalid());
        }
    }
    if bytes.len() < 29
        || &bytes[..16] != b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"
        || bytes[16..20] != size.0.to_be_bytes()
        || bytes[20..24] != size.1.to_be_bytes()
        || digest(&bytes) != hash
    {
        return Err(invalid());
    }
    check(cancel)?;
    let result = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
        .map_err(|_| invalid())?;
    check(cancel)?;
    Ok(result)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Role {
    Background,
    Foreground,
}

pub(super) struct Observation {
    pub rgb: RgbImage,
    pub keep: GrayImage,
    pub optical: Option<GrayImage>,
}

fn prepared<'a>(source: &'a SourceCheckpoint, name: &str) -> Result<&'a PreparedMaskView> {
    source
        .mask_preparation
        .as_ref()
        .and_then(|set| set.views.get(name))
        .ok_or_else(invalid)
}

fn prepared_pixels(
    paths: &ProjectPaths,
    name: &str,
    view: &PreparedMaskView,
    cancel: &CancellationToken,
) -> Result<masks::MaskedPixels> {
    let size = (view.dimensions[0], view.dimensions[1]);
    let training = verified_image(&paths.frames.join(name), &view.frame_sha256, size, cancel)?;
    if training.color().has_alpha() != view.background_alpha {
        return Err(invalid());
    }
    let foreground = view
        .foreground_sha256
        .as_deref()
        .map(|hash| {
            let path = paths.foreground_masks().join(format!("{name}.png"));
            match verified_image(&path, hash, size, cancel)? {
                DynamicImage::ImageLuma8(gray)
                    if gray.as_raw().iter().all(|&v| matches!(v, 0 | 255)) =>
                {
                    Ok(gray)
                }
                _ => Err(invalid()),
            }
        })
        .transpose()?;
    Ok(masks::MaskedPixels {
        training,
        foreground,
    })
}

struct Review {
    paths: ProjectPaths,
    state: Box<PipelineStateFile>,
    snapshot: Box<PipelineStateFile>,
    before: Vec<u8>,
    supplemental: bool,
    index: Index,
    rig: Option<ReviewRig>,
}

async fn blocking<T: Send + 'static>(
    operation: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    crate::presets::spawn_pipeline_blocking(operation)
        .await
        .map_err(|error| SplatError::Process(error.to_string()))?
}

fn waiting_run(state: &PipelineStateFile) -> Option<Uuid> {
    state.inputs.as_ref()?.stage_control.as_ref()?.waiting_run
}

/// Rebuild the actual preparation manifest with a fresh recorder. In
/// particular, a cached mask with the right name or length proves nothing.
async fn recapture(
    paths: &ProjectPaths,
    state: &mut PipelineStateFile,
    verify: bool,
    cancel: &CancellationToken,
) -> Result<()> {
    check(cancel)?;
    let previous = state
        .artifact_manifests
        .entries
        .get("prepared")
        .cloned()
        .ok_or_else(invalid)?;
    let run = waiting_run(state);
    ArtifactRecorder::default()
        .record(paths, state, run, cancel)
        .await?;
    let current = state
        .artifact_manifests
        .entries
        .get_mut("prepared")
        .ok_or_else(invalid)?;
    if verify {
        current.attempt_id.clone_from(&previous.attempt_id);
        if *current != previous {
            return Err(invalid());
        }
    }
    Ok(())
}

impl Review {
    async fn open(project: &Path, cancel: &CancellationToken) -> Result<Self> {
        check(cancel)?;
        owned_path(project, project)?;
        let state_path = project.join("state.json");
        validate_recovery_path(project, &state_path)?;
        let before = read_durable_json_bytes(&state_path).await?;
        let workspace = stage_control::candidates::Workspace::open(project).await?;
        let mut paths = workspace.paths;
        let state = workspace.state;
        if workspace.metadata.status != ProjectStatus::Interrupted
            || workspace.metadata.completed_at.is_some()
            || workspace.metadata.imported.is_some()
            || workspace.metadata.output.is_some()
            || workspace.metadata.quality != state.preset
            || stage_control::review_waiting(&state) != Some("masks")
            || stage_control::waiting_step(&state) != Some(CompletedStep::Masks)
            || state.stage != CompletedStep::Masks.stage()
        {
            return Err(SplatError::Process("INVALID_STAGE".into()));
        }
        let supplemental = stage_control::review::has_supplemental(&state);
        if !supplemental
            && (state.features_complete || state.matching_complete || state.reconstruction_complete)
        {
            return Err(invalid());
        }
        let mut snapshot = Box::new(stage_control::review_mask_snapshot(&mut paths, &state)?);
        for dir in [
            &paths.frames,
            &paths.colmap_frames,
            &paths.masks,
            &paths.foreground_masks(),
        ] {
            owned_path(project, dir)?;
        }
        recapture(&paths, &mut snapshot, true, cancel).await?;
        let token = cancel.clone();
        blocking(move || {
            let (index, rig) = Index::load(&paths, &snapshot, &state, supplemental, &token)?;
            let review = Self {
                paths,
                state,
                snapshot,
                before,
                supplemental,
                index,
                rig,
            };
            review.unchanged(&token)?;
            Ok(review)
        })
        .await
    }

    fn unchanged(&self, cancel: &CancellationToken) -> Result<()> {
        check(cancel)?;
        validate_recovery_path(&self.paths.project, &self.paths.state)?;
        if crate::project::manager::read_durable_json_bytes_sync(&self.paths.state)? != self.before
        {
            return Err(stale());
        }
        check(cancel)
    }

    fn inputs(&self) -> Result<&InputCheckpoint> {
        self.snapshot.inputs.as_ref().ok_or_else(invalid)
    }
}

pub(crate) async fn identity(project: &Path) -> Result<String> {
    let cancel = CancellationToken::new();
    let _guard = cancel.clone().drop_guard();
    Ok(Review::open(project, &cancel).await?.index.identity)
}

pub(crate) async fn evidence(
    project: &Path,
    output: &Path,
    options: Value,
    cancel: CancellationToken,
) -> Result<Value> {
    let cancel = cancel.child_token();
    let _guard = cancel.clone().drop_guard();
    check(&cancel)?;
    let options = Options::parse(options)?;
    let review = Review::open(project, &cancel).await?;
    let output = output.to_owned();
    blocking(move || review.render(&output, options, &cancel)).await
}

pub(crate) async fn correct(
    project: &Path,
    expected: &str,
    patch: Value,
    cancel: CancellationToken,
) -> Result<Value> {
    let cancel = cancel.child_token();
    let _guard = cancel.clone().drop_guard();
    check(&cancel)?;
    if !is_digest(expected) {
        return Err(stale());
    }
    let patch = Patch::parse(patch)?;
    let review = Review::open(project, &cancel).await?;
    if review.index.identity != expected {
        return Err(stale());
    }
    let token = cancel.clone();
    let mut revision = blocking(move || review.revise(patch, &token)).await?;
    revision.seal(&cancel).await?;
    blocking(move || revision.commit(&cancel)).await
}
