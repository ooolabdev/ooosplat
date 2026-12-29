//! Native dual-lens recordings. One logical input per sample, two observed cameras.
//! The old ERP remains an editing/compatibility raster, never a source of colour,
//! correspondences or poses for an accepted rig.
use super::{owned_path, PipelineRunner};
use crate::{
    error::{Result, SplatError},
    pipeline::inputs::{GenerationInputs, InputCheckpoint, InputSource, InsvRig},
    project::ProjectPaths,
    reconstruction::{
        direct_input::Model,
        validator::{ReconstructionReport, ReconstructionValidator},
    },
    video::{
        insv::{self, RigView},
        insv_source,
        panorama::{self, PosedImage},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

#[path = "insv_rig/dataset.rs"]
pub(super) mod dataset;
#[path = "insv_rig/masks.rs"]
pub(super) mod masks;
#[path = "insv_rig/project.rs"]
mod project;
#[path = "insv_rig/seed.rs"]
mod seed;
#[path = "insv_rig/solver.rs"]
mod solver;
pub(super) use seed::reshoot_seed;
#[cfg(all(test, windows, debug_assertions, not(feature = "e2e")))]
#[path = "insv_rig/real_masks.rs"]
mod real_masks;
#[cfg(test)]
#[path = "insv_rig/tests.rs"]
mod tests;

pub(super) use project::{verify_bridge, Spool};
pub(super) use solver::camera_ids;
pub(super) fn attitudes(
    paths: &ProjectPaths,
    rig: &InsvRig,
) -> Result<BTreeMap<u64, [[i32; 3]; 3]>> {
    Ok(project::Manifest::open(paths, rig)?.attitudes)
}
const EYES: [&str; 2] = ["front", "back"];

/// A controlled masks checkpoint covers both sensor rasters as well as the
/// editing panorama. Never enter decoder recovery to validate a handoff.
pub(in crate::pipeline) fn verify_mask_handoff(
    paths: &ProjectPaths,
    inputs: &InputCheckpoint,
    cancel: &CancellationToken,
) -> Result<()> {
    let rig = inputs.insv_rig.as_ref().ok_or_else(changed)?;
    let frozen = project::Manifest::open(paths, rig)?;
    frozen.check_source(inputs.single_requested_source().ok_or_else(changed)?)?;
    frozen.verify_lenses(&root(paths, rig)?, cancel)
}

fn changed() -> SplatError {
    SplatError::Process("INPUT_CHANGED".into())
}

fn check(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        Err(SplatError::Cancelled)
    } else {
        Ok(())
    }
}

pub(in crate::pipeline) fn baseline(clip: &insv::Clip) -> Option<[f64; 3]> {
    let [front, back] = clip.centers_m?;
    let delta = std::array::from_fn(|i| back[i] - front[i]);
    let length = delta.iter().map(|x| x * x).sum::<f64>().sqrt();
    (0.001..=0.25).contains(&length).then_some(delta)
}

pub(super) fn plan(request: &GenerationInputs, pinhole: bool) -> Result<Option<InsvRig>> {
    let GenerationInputs::Materials { items } = request else {
        return Ok(None);
    };
    let [item] = items.as_slice() else {
        return Ok(None);
    };
    let InputSource::Video { path } = &item.source else {
        return Ok(None);
    };
    if !insv::is_insv(path) {
        return Ok(None);
    }
    let clip = insv_source::recording(path)?;
    Ok(baseline(&clip).map(|rear_center_m| InsvRig {
        version: 1,
        pinhole,
        rear_center_m,
        generation: uuid::Uuid::new_v4(),
        manifest_sha256: None,
    }))
}

pub(super) fn root(paths: &ProjectPaths, rig: &InsvRig) -> Result<PathBuf> {
    if rig.version != 1 {
        return Err(changed());
    }
    // Geometry uses a nested preparation root; both derivatives must be
    // made from the same sealed pair, never a copy selected by cwd.
    let root = paths
        .project
        .join("work/insv-rig-v1")
        .join(rig.generation.simple().to_string());
    owned_path(&paths.project, &root)?;
    Ok(root)
}

fn split(name: &str) -> Result<(usize, &str)> {
    let (lens, leaf) = name.split_once('/').ok_or_else(changed)?;
    let index = EYES.iter().position(|&s| s == lens).ok_or_else(changed)?;
    if leaf.is_empty() || leaf.contains(['/', '\\', ':']) || leaf.starts_with('.') {
        return Err(changed());
    }
    Ok((index, leaf))
}

pub(in crate::pipeline) fn physical_names(names: &[String]) -> Vec<String> {
    names
        .iter()
        .flat_map(|name| EYES.map(|lens| format!("{lens}/{name}")))
        .collect()
}

/// Only complete, co-mounted pairs count as registered. In particular COLMAP's
/// image IDs need not be consecutive, sorted, or even front-first.
fn pairs(model: &Model) -> Result<BTreeMap<&str, [&PosedImage; 2]>> {
    let mut rows = BTreeMap::new();
    for image in &model.images {
        let (eye, name) = split(&image.pose.name)?;
        let entry = rows.entry(name).or_insert([None; 2]);
        if entry[eye].replace(&image.pose).is_some() {
            return Err(changed());
        }
    }
    rows.into_iter()
        .map(|(name, [a, b])| Ok((name, [a.ok_or_else(changed)?, b.ok_or_else(changed)?])))
        .collect()
}

pub(in crate::pipeline) fn logical_names(model: &Model, rig: bool) -> Result<Vec<String>> {
    if rig {
        Ok(pairs(model)?.into_keys().map(str::to_owned).collect())
    } else {
        Ok(model.images.iter().map(|i| i.pose.name.clone()).collect())
    }
}

/// Missing observations can be a geometric failure. Unknown files, repeated
/// images or a camera mapped to the other sensor are not a reason to retry.
pub(super) fn incomplete_pairs(model: &Model, c: &InputCheckpoint) -> Result<bool> {
    let source = c.single_requested_source().ok_or_else(changed)?;
    let allowed = source
        .names
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    let mut rows = BTreeMap::new();
    for image in &model.images {
        let (eye, name) = split(&image.pose.name)?;
        let row = rows.entry(name).or_insert([false; 2]);
        if !allowed.contains(name)
            || source.camera_ids.get(eye) != Some(&image.pose.camera_id)
            || std::mem::replace(&mut row[eye], true)
        {
            return Err(changed());
        }
    }
    // Two sensors at just one moment are not a camera trajectory.
    Ok(rows.len() < 2 || rows.values().any(|seen| !seen[0] || !seen[1]))
}

pub(in crate::pipeline) fn report(
    path: &Path,
    count: u64,
    rig: bool,
) -> Result<ReconstructionReport> {
    if !rig {
        return ReconstructionValidator::validate_with_input_images(count, path);
    }
    let mut report = ReconstructionValidator::validate_with_input_images(
        count.checked_mul(2).ok_or_else(changed)?,
        path,
    )?;
    if !report.registered_images.is_multiple_of(2) || report.registered_images > report.input_images
    {
        return Err(changed());
    }
    report.input_images /= 2;
    report.registered_images /= 2;
    Ok(report)
}

/// Validate the geometry itself, not just two matching file names. A free
/// second trajectory is not a rig. A similarity transform of the whole map
/// may scale every baseline by the same factor, but must preserve its axis.
pub(super) fn validate_model(model: &Model, c: &InputCheckpoint) -> Result<()> {
    let Some(rig) = &c.insv_rig else {
        return Ok(());
    };
    let source = c.single_requested_source().ok_or_else(changed)?;
    let [w, h] = source.working_dimensions.ok_or_else(changed)?;
    if c.sources.len() != 1
        || source.camera_ids.len() != 2
        || source.camera_ids[0] == source.camera_ids[1]
        || model.images.is_empty()
        || source
            .camera_ids
            .iter()
            .any(|id| !model.cameras.iter().any(|cam| cam.id == *id))
        || model.cameras.len() != 2
        || model.cameras.iter().any(|cam| {
            cam.model_id != 17
                || cam.width != w as u64
                || cam.height != h as u64
                || cam.params != [w as f64, h as f64]
        })
    {
        return Err(changed());
    }
    let allowed = source
        .names
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    let rear_rotation = RigView::Spherical.to_rig(1)?;
    let mut actual = None;
    let baseline = rig.rear_center_m;
    let squared = baseline.iter().map(|v| v * v).sum::<f64>();
    if !(1e-6..=0.0625).contains(&squared) {
        return Err(changed());
    }
    for (name, [front, rear]) in pairs(model)? {
        if !allowed.contains(name)
            || front.camera_id != source.camera_ids[0]
            || rear.camera_id != source.camera_ids[1]
        {
            return Err(changed());
        }
        use panorama::{mul, product, rotation};
        if [front, rear].into_iter().any(|p| {
            let norm = p.qvec.iter().map(|x| x * x).sum::<f64>();
            !norm.is_finite() || (norm - 1.).abs() > 1e-6 || !p.tvec.iter().all(|x| x.is_finite())
        }) {
            return Err(changed());
        }
        let expected = product(rear_rotation, rotation(front.qvec));
        let observed = rotation(rear.qvec);
        if expected
            .iter()
            .flatten()
            .zip(observed.iter().flatten())
            .any(|(a, b)| (a - b).abs() > 1e-6)
        {
            return Err(changed());
        }
        let offset = mul(rear_rotation, rear.tvec);
        let delta: [f64; 3] = std::array::from_fn(|i| front.tvec[i] - offset[i]);
        let scale = delta.iter().zip(baseline).map(|(a, b)| a * b).sum::<f64>() / squared;
        let shared = *actual.get_or_insert(scale);
        if !scale.is_finite()
            || scale <= 0.
            || delta
                .iter()
                .zip(baseline)
                .any(|(a, b)| (a - b * shared).abs() > 1e-6 * shared.max(1.))
        {
            return Err(changed());
        }
    }
    Ok(())
}
