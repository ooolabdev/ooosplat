//! Single-view corrections cross the host boundary as verified bytes. A
//! request never chooses a source or destination path in the project.
use super::*;
use crate::{
    pipeline::{
        artifacts::{validate_recovery_path, ArtifactFile, ArtifactRecorder},
        camera_groups::collection_feature_groups,
        feature_input::complete_material_masks,
        inputs::GenerationInputs,
        material_masks::{self, PreparedMaskSet, PreparedMaskView, ViewMask, ViewMasks},
    },
    project::ProjectPaths,
    reconstruction::direct_input::image_path,
    video::{image_projection, panorama},
};
use image::{DynamicImage, GrayImage, ImageFormat};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
};

#[derive(Debug, Clone)]
pub(crate) struct MaskCorrection {
    pub artifact_id: Uuid,
    pub view: String,
    pub receipt_json: Vec<u8>,
    pub original_png: Vec<u8>,
    pub mask_png: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MaskBinding {
    pub generation: Uuid,
    pub base_id: Uuid,
    pub base_prepared_identity: String,
    pub artifact_id: Uuid,
    pub view: String,
    pub prepared_view: String,
    pub foreground: bool,
    pub source_sha256: String,
    pub receipt_sha256: String,
    pub original_sha256: String,
    pub mask_sha256: String,
}

impl MaskBinding {
    /// A read-only reason for the version picker. Never trust a path from a
    /// damaged receipt, and never treat presence as proof of valid contents.
    pub(super) fn missing_foreground(&self, paths: &ProjectPaths) -> bool {
        if !self.foreground || prepared_name(&self.view).ok().as_ref() != Some(&self.prepared_view)
        {
            return false;
        }
        let path = self
            .root(paths)
            .join("foreground_masks")
            .join(format!("{}.png", self.prepared_view));
        crate::pipeline::artifacts::validate_recovery_path(&paths.project, &path).is_err_and(|e| {
            e.io_error()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        })
    }

    pub(in crate::pipeline) fn root(&self, paths: &ProjectPaths) -> PathBuf {
        paths
            .work
            .join(format!("colmap-{}", self.generation.simple()))
            .join("prepared")
    }

    fn identity(&self) -> Result<String> {
        Ok(digest(&serde_json::to_vec(&(
            "photo-mask-correction-v1",
            self,
        ))?))
    }
}

pub(in crate::pipeline) struct CheckedCorrection {
    correction: MaskCorrection,
    receipt: Receipt,
    mask: GrayImage,
    prepared_view: String,
    source_sha256: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    version: u32,
    identity: String,
    frame: u64,
    foreground: bool,
    width: u32,
    height: u32,
    original_sha256: String,
    mask_sha256: String,
}

fn unsupported() -> SplatError {
    SplatError::Process("UNSUPPORTED_INPUT".into())
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn png(bytes: &[u8], width: u32, height: u32, color: u8) -> Result<DynamicImage> {
    if bytes.len() < 29
        || bytes.len() as u64 > panorama::MAX_DECODE_BYTES
        || &bytes[..16] != b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"
        || bytes[16..20] != width.to_be_bytes()
        || bytes[20..24] != height.to_be_bytes()
        || bytes[24..26] != [8, color]
    {
        return Err(invalid_artifact());
    }
    let decoded = image::load_from_memory_with_format(bytes, ImageFormat::Png)
        .map_err(|_| invalid_artifact())?;
    if !matches!(
        (color, decoded.color()),
        (0, image::ColorType::L8) | (6, image::ColorType::Rgba8)
    ) {
        return Err(invalid_artifact());
    }
    Ok(decoded)
}

fn prepared_name(name: &str) -> Result<String> {
    if name.is_empty()
        || name.starts_with('.')
        || name.contains(['/', '\\', ':'])
        || name.chars().any(char::is_control)
    {
        return Err(invalid_artifact());
    }
    let path = Path::new(name);
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .ok_or_else(invalid_artifact)?;
    if !matches!(ext.to_ascii_lowercase().as_str(), "jpg" | "jpeg" | "png") {
        return Err(unsupported());
    }
    path.with_extension("png")
        .into_os_string()
        .into_string()
        .map_err(|_| invalid_artifact())
}

pub(in crate::pipeline) fn validate(
    paths: &ProjectPaths,
    state: &PipelineStateFile,
    active: &CandidateInfo,
    correction: MaskCorrection,
    cancel: &CancellationToken,
) -> Result<CheckedCorrection> {
    if cancel.is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    let inputs = state.inputs.as_ref().ok_or_else(invalid_artifact)?;
    let control = inputs
        .stage_control
        .as_deref()
        .ok_or_else(invalid_artifact)?;
    if active.id != control.selected.unwrap_or(paths.id)
        || active.correction != control.correction
        || active.status != "active"
        || state
            .artifact_manifests
            .entries
            .get("prepared")
            .is_none_or(|m| m.artifact_identity != active.prepared_identity)
        || state
            .artifact_manifests
            .entries
            .get("reconstruction")
            .is_none_or(|m| m.artifact_identity != active.artifact_identity)
    {
        return Err(invalid_artifact());
    }
    let GenerationInputs::Materials { items } = &inputs.request else {
        return Err(unsupported());
    };
    let ([item], [source]) = (items.as_slice(), inputs.sources.as_slice()) else {
        return Err(unsupported());
    };
    if item.id != source.id
        || source.id == "__source"
        || correction_binding(state).is_some()
        || source.mask_preparation.is_some()
        || item.masks.is_some()
        || !inputs.mask_bindings.is_empty()
        || !candidates::ordinary_photos(inputs)
    {
        return Err(unsupported());
    }
    let name = &correction.view;
    let prepared_view = prepared_name(name)?;
    if correction.artifact_id.is_nil()
        || source
            .names
            .iter()
            .any(|old| old != name && old.eq_ignore_ascii_case(&prepared_view))
        || !active.registered.iter().any(|image| image.name == *name)
        || correction.receipt_json.len() > 4 * 1024 * 1024
    {
        return Err(invalid_artifact());
    }
    let index = source
        .names
        .iter()
        .position(|v| v == name)
        .ok_or_else(invalid_artifact)?;
    if !source.panorama_records.is_empty()
        && source.panorama_records.get(index).is_none_or(|record| {
            record.prepared_name != *name
                || record.source_index != index as u64
                || record.batch_id != source.id
        })
    {
        return Err(invalid_artifact());
    }
    let receipt: Receipt =
        serde_json::from_slice(&correction.receipt_json).map_err(|_| invalid_artifact())?;
    if receipt.version != 1
        || receipt.identity.is_empty()
        || (if receipt.identity == source.identity {
            receipt.frame != index as u64
        } else {
            receipt.frame != 0
        })
        || receipt.width == 0
        || receipt.height == 0
        || u64::from(receipt.width) * u64::from(receipt.height) > panorama::MAX_DECODE_BYTES / 4
        || digest(&correction.original_png) != receipt.original_sha256
        || digest(&correction.mask_png) != receipt.mask_sha256
    {
        return Err(invalid_artifact());
    }
    validate_recovery_path(&paths.project, &paths.frames.join(name))?;
    let frame = image_path(&paths.frames, name)?;
    let source_sha256 = panorama::fingerprint_cancellable(&frame, cancel)?;
    let relative = format!("work/frames/{name}");
    let saved = state
        .artifact_manifests
        .entries
        .get("prepared")
        .and_then(|m| m.files.iter().find(|f| f.relative_path == relative))
        .ok_or_else(invalid_artifact)?;
    match &saved.sha256 {
        Some(sha) if sha != &source_sha256 => return Err(invalid_artifact()),
        // verified_active has checked the complete registered-view digest.
        None if ArtifactRecorder::registered_pixel_proof(state).is_none() => {
            return Err(unsupported())
        }
        _ => {}
    }
    let header = image_projection::inspect(&frame)?;
    if (header.width, header.height) != (receipt.width, receipt.height) {
        return Err(invalid_artifact());
    }
    let original = png(&correction.original_png, receipt.width, receipt.height, 6)?.into_rgba8();
    let prepared = image_projection::decode_mask_aligned_image(&frame)?;
    // Standalone export uses this exact decoder. Do not accept a resized,
    // perceptually similar, lossy re-encode, or 16-bit-to-8-bit approximation.
    if !matches!(
        prepared.color(),
        image::ColorType::L8
            | image::ColorType::La8
            | image::ColorType::Rgb8
            | image::ColorType::Rgba8
    ) {
        return Err(unsupported());
    }
    if prepared.into_rgba8() != original {
        return Err(invalid_artifact());
    }
    let mask = png(&correction.mask_png, receipt.width, receipt.height, 0)?.into_luma8();
    let mut usable = false;
    let mut changed = false;
    for (pixels, values) in original.rows().zip(mask.rows()) {
        if cancel.is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        for (pixel, value) in pixels.zip(values) {
            let effective = if receipt.foreground {
                if value[0] >= 128 {
                    pixel[3]
                } else {
                    0
                }
            } else {
                value[0].min(pixel[3])
            };
            usable |= effective > 0;
            changed |= effective < pixel[3];
        }
    }
    if !usable || !changed {
        return Err(SplatError::Process("INVALID_ARGUMENT".into()));
    }
    Ok(CheckedCorrection {
        correction,
        receipt,
        mask,
        prepared_view,
        source_sha256,
    })
}

pub(crate) async fn verify_correction(project: &Path, correction: &MaskCorrection) -> Result<()> {
    let workspace = candidates::Workspace::open(project).await?;
    workspace.require_waiting()?;
    let cancel = CancellationToken::new();
    let active = workspace.verified_active(&cancel).await?;
    let correction = correction.clone();
    crate::presets::spawn_pipeline_blocking(move || {
        validate(
            &workspace.paths,
            &workspace.state,
            &active,
            correction,
            &cancel,
        )
        .map(drop)
    })
    .await
    .map_err(|e| SplatError::Process(e.to_string()))?
}

/// Copy the unchanged views, never hard-link a candidate to a reviewed file.
/// Check both the input and the new bytes so a concurrent change cannot be
/// blessed as part of the new preparation.
fn copy_raster(
    project: &Path,
    files: &[ArtifactFile],
    source: &Path,
    destination: &Path,
    name: &str,
    cancel: &CancellationToken,
) -> Result<String> {
    let input_path = source.join(name);
    validate_recovery_path(project, &input_path)?;
    let relative = input_path
        .strip_prefix(project)
        .map_err(|_| invalid_artifact())?
        .to_string_lossy()
        .replace('\\', "/");
    let index = files
        .binary_search_by(|file| file.relative_path.cmp(&relative))
        .map_err(|_| invalid_artifact())?;
    let expected = &files[index];
    let source = image_path(source, name)?;
    let target = destination.join(name);
    let mut input = fs::File::open(&source)?;
    let mut output = fs::File::create_new(&target)?;
    let mut buffer = vec![0_u8; 256 * 1024];
    let mut hash = Sha256::new();
    loop {
        if cancel.is_cancelled() {
            return Err(SplatError::Cancelled);
        }
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        output.write_all(&buffer[..n])?;
        hash.update(&buffer[..n]);
    }
    output.sync_all()?;
    let sha = format!("{:x}", hash.finalize());
    if output.metadata()?.len() != expected.file_size
        || match &expected.sha256 {
            Some(saved) => saved != &sha,
            None => panorama::fingerprint_cancellable(&source, cancel)? != sha,
        }
    {
        return Err(invalid_artifact());
    }
    Ok(sha)
}

fn copy_other_view(
    old: &ProjectPaths,
    paths: &ProjectPaths,
    files: &[ArtifactFile],
    versioned: bool,
    name: &str,
    cancel: &CancellationToken,
) -> Result<PreparedMaskView> {
    let frame_sha256 = copy_raster(
        &old.project,
        files,
        &old.frames,
        &paths.frames,
        name,
        cancel,
    )?;
    let sfm_sha256 = copy_raster(
        &old.project,
        files,
        &old.colmap_frames,
        &paths.colmap_frames,
        name,
        cancel,
    )?;
    let mask_name = format!("{name}.png");
    let feature_sha256 = old
        .masks
        .join(&mask_name)
        .try_exists()?
        .then(|| {
            copy_raster(
                &old.project,
                files,
                &old.masks,
                &paths.masks,
                &mask_name,
                cancel,
            )
        })
        .transpose()?;
    let frame = paths.frames.join(name);
    let header = image_projection::inspect(&frame)?;
    if !header.alpha && frame_sha256 != sfm_sha256 {
        return Err(invalid_artifact());
    }
    if (header.alpha && versioned) || (!header.alpha && feature_sha256.is_some()) {
        crate::video::image_sequence::validate_ordinary_sfm_derivatives(
            &frame,
            &paths.colmap_frames.join(name),
            &paths.masks.join(&mask_name),
            cancel,
        )?;
    }
    let (usable_pixels, background_transparent) = if header.alpha {
        let pixels = image_projection::decode_mask_aligned_image(&frame)?;
        let transparent = crate::video::image_sequence::has_native_transparency(&pixels);
        let usable = pixels.into_rgba8().pixels().filter(|p| p[3] > 0).count() as u64;
        (usable, transparent)
    } else {
        (u64::from(header.width) * u64::from(header.height), false)
    };
    if background_transparent && feature_sha256.is_none() {
        return Err(unsupported());
    }
    Ok(PreparedMaskView {
        dimensions: [header.width, header.height],
        usable_pixels,
        background_alpha: header.alpha,
        background_transparent,
        frame_sha256,
        sfm_sha256,
        feature_sha256,
        foreground_sha256: None,
        lens_masks: None,
        review: None,
    })
}

pub(in crate::pipeline) fn prepare(
    old: &ProjectPaths,
    paths: &mut ProjectPaths,
    state: &mut PipelineStateFile,
    active: &CandidateInfo,
    checked: CheckedCorrection,
    cancel: &CancellationToken,
) -> Result<()> {
    let CheckedCorrection {
        correction,
        receipt,
        mask,
        prepared_view,
        source_sha256,
    } = checked;
    let generation = state
        .inputs
        .as_ref()
        .and_then(|i| i.stage_control.as_deref())
        .and_then(|c| c.selected)
        .ok_or_else(invalid_artifact)?;
    if generation == active.id
        || paths.project != old.project
        || paths.colmap != colmap_dir(&old.project, state.inputs.as_ref())
    {
        return Err(invalid_artifact());
    }
    let binding = MaskBinding {
        generation,
        base_id: active.id,
        base_prepared_identity: active.prepared_identity.clone(),
        artifact_id: correction.artifact_id,
        view: correction.view,
        prepared_view,
        foreground: receipt.foreground,
        source_sha256,
        receipt_sha256: digest(&correction.receipt_json),
        original_sha256: receipt.original_sha256,
        mask_sha256: receipt.mask_sha256,
    };
    let mut set = PreparedMaskSet {
        binding: binding.identity()?,
        ..Default::default()
    };
    let control = state
        .inputs
        .as_mut()
        .and_then(|i| i.stage_control.as_deref_mut())
        .ok_or_else(invalid_artifact)?;
    control.hash_prepared = true;
    control.correction = Some(binding.clone());
    bind_prepared_paths(paths, state);
    let root = paths.colmap.join("prepared");
    validate_recovery_path(&paths.project, &paths.colmap)?;
    fs::create_dir(&root)?;
    for child in [
        "frames",
        "colmap_frames",
        "masks",
        "foreground_masks",
        "correction",
    ] {
        fs::create_dir(root.join(child))?;
    }
    for (name, bytes) in [
        ("receipt.json", correction.receipt_json),
        ("original.png", correction.original_png),
        ("mask.png", correction.mask_png),
    ] {
        let mut out = fs::File::create_new(root.join("correction").join(name))?;
        out.write_all(&bytes)?;
        out.sync_all()?;
    }
    let roles = if binding.foreground {
        ViewMasks {
            foreground: Some(ViewMask::Generated(mask)),
            ..Default::default()
        }
    } else {
        ViewMasks {
            background: Some(ViewMask::Generated(mask)),
            ..Default::default()
        }
    };
    let source_frame = image_path(&old.frames, &binding.view)?;
    let target = material_masks::prepare_material_view(
        &root,
        &binding.prepared_view,
        &source_frame,
        &roles,
        None,
        true,
        cancel,
        Path::new(""),
        &mut crate::pipeline::ai_mask::Batch::default(),
    )?;
    if target.usable_pixels == 0
        || target.feature_sha256.is_none()
        || target.foreground_sha256.is_some() != binding.foreground
        || panorama::fingerprint_cancellable(&source_frame, cancel)? != binding.source_sha256
    {
        return Err(invalid_artifact());
    }
    set.views.insert(binding.prepared_view.clone(), target);
    let files = &state
        .artifact_manifests
        .entries
        .get("prepared")
        .ok_or_else(invalid_artifact)?
        .files;
    let registered_proof = ArtifactRecorder::registered_pixel_proof(state).map(str::to_owned);
    let inputs = state.inputs.as_mut().ok_or_else(invalid_artifact)?;
    let source = &mut inputs.sources[0];
    let versioned = source.ordinary_image_preparation_version.is_some();
    for name in &mut source.names {
        if *name == binding.view {
            name.clone_from(&binding.prepared_view);
        } else {
            let view = copy_other_view(old, paths, files, versioned, name, cancel)?;
            if set.views.insert(name.clone(), view).is_some() {
                return Err(invalid_artifact());
            }
        }
    }
    if files
        .iter()
        .any(|f| f.relative_path.starts_with("work/frames/") && f.sha256.is_none())
    {
        // A handoff requested mid-run may only have the aggregate registered
        // pixel proof. Check the *copies* against it, using the unchanged
        // target source where the new preparation has a corrected raster.
        let proof = registered_proof.as_deref().ok_or_else(unsupported)?;
        let copied = active
            .registered
            .iter()
            .map(|view| {
                let root = if view.name == binding.view {
                    &old.frames
                } else {
                    &paths.frames
                };
                Ok((view.name.clone(), image_path(root, &view.name)?))
            })
            .collect::<Result<Vec<_>>>()?;
        if ArtifactRecorder::default().registered_pixels(copied, cancel, None)? != proof {
            return Err(invalid_artifact());
        }
    }
    for record in &mut source.panorama_records {
        if record.prepared_name == binding.view {
            record.prepared_name.clone_from(&binding.prepared_view);
        }
    }
    if set.views.values().filter(|v| v.usable_pixels > 0).count() < 2 {
        return Err(SplatError::Process("INVALID_ARGUMENT".into()));
    }
    inputs
        .mask_bindings
        .insert(source.id.clone(), set.binding.clone());
    source.mask_preparation = Some(Box::new(set));
    source.ordinary_image_preparation_version = None;
    inputs.reshoot_eligible = false;
    let groups = collection_feature_groups(paths, inputs, &inputs.sources[0])?;
    inputs.sources[0].feature_mask_names = Some(complete_material_masks(
        &paths.frames,
        &paths.colmap_frames,
        &paths.masks,
        &groups.groups,
        cancel,
        &mut Default::default(),
    )?);
    verify_evidence(paths, state, cancel)
}

pub(in crate::pipeline) fn verify_evidence(
    paths: &ProjectPaths,
    state: &PipelineStateFile,
    cancel: &CancellationToken,
) -> Result<()> {
    let Some(binding) = correction_binding(state) else {
        return Ok(());
    };
    let inputs = state.inputs.as_ref().ok_or_else(invalid_artifact)?;
    let [source] = inputs.sources.as_slice() else {
        return Err(invalid_artifact());
    };
    let set = source
        .mask_preparation
        .as_ref()
        .ok_or_else(invalid_artifact)?;
    let target = set
        .views
        .get(&binding.prepared_view)
        .ok_or_else(invalid_artifact)?;
    let root = binding.root(paths);
    if paths.frames != root.join("frames")
        || paths.colmap_frames != root.join("colmap_frames")
        || paths.masks != root.join("masks")
        || binding.artifact_id.is_nil()
        || binding.generation.is_nil()
        || binding.generation == binding.base_id
        || prepared_name(&binding.view)? != binding.prepared_view
        || set.binding != binding.identity()?
        || inputs.mask_bindings.get(&source.id) != Some(&set.binding)
        || !source.names.contains(&binding.prepared_view)
        || target.usable_pixels == 0
        || target.feature_sha256.is_none()
        || target.foreground_sha256.is_some() != binding.foreground
        || (!binding.foreground && !target.background_transparent)
    {
        return Err(invalid_artifact());
    }
    for (name, sha) in [
        ("receipt.json", &binding.receipt_sha256),
        ("original.png", &binding.original_sha256),
        ("mask.png", &binding.mask_sha256),
    ] {
        let file = root.join("correction").join(name);
        validate_recovery_path(&paths.project, &file)?;
        if panorama::fingerprint_cancellable(&file, cancel)? != *sha {
            return Err(invalid_artifact());
        }
    }
    Ok(())
}
