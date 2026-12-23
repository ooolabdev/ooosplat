//! A calibrated stereo baseline is the only source of metres. Match bearings
//! before blending to registered tracks, then vote once per camera, not once
//! per feature. Never scale a Mapper seed, a GPS alignment or a previous result.
use crate::{
    error::{Result, SplatError},
    pipeline::inputs::{GenerationInputs, InputCheckpoint, InputSource, InsvScale},
    project::ProjectPaths,
    reconstruction::{
        direct_input::{read_model, Model, ModelImage, Point},
        gps,
    },
    video::insv,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

type Stereo = [[f64; 3]; 2];

#[derive(serde::Deserialize)]
struct Samples {
    version: u32,
    identity: String,
    samples: BTreeMap<u64, Vec<Stereo>>,
}

fn norm(v: [f64; 3]) -> f64 {
    v[0].hypot(v[1]).hypot(v[2])
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_unstable_by(f64::total_cmp);
    let n = values.len();
    (values[(n - 1) / 2] + values[n / 2]) * 0.5
}

// Work in log space: reciprocal errors have symmetrical weight. Require
// agreement from a supermajority, so a second cluster cannot win a tie.
fn consensus(mut ratios: Vec<f64>, minimum: usize, tolerance: f64) -> Option<f64> {
    ratios.retain(|v| v.is_finite() && *v > 0.);
    if ratios.len() < minimum {
        return None;
    }
    let estimate = median(&mut ratios);
    let needed = minimum.max((ratios.len() * 2).div_ceil(3));
    ratios.retain(|v| (*v / estimate).ln().abs() < tolerance);
    (ratios.len() >= needed).then(|| median(&mut ratios))
}

fn frame_ratio(
    image: &ModelImage,
    size: [f64; 2],
    samples: &[Stereo],
    points: &HashMap<u64, &Point>,
) -> Option<f64> {
    let [width, height] = size;
    let origin = gps::center(&image.pose);
    let rotation = gps::rotation(image.pose.qvec);
    let radius = (width / 1800.).clamp(1.5, 3.);
    let mut used = HashSet::new();
    let mut hits = Vec::new();
    for &[ray, position] in samples {
        let metric = norm(position);
        if !((0.15..=60.).contains(&metric) && (norm(ray) - 1.).abs() < 1.0e-5) {
            continue;
        }
        let u = (ray[0].atan2(ray[2]) / std::f64::consts::TAU + 0.5) * width;
        let v = (ray[1].atan2(ray[0].hypot(ray[2])) / std::f64::consts::PI + 0.5) * height;
        let mut nearby = image.observations.iter().filter_map(|o| {
            let dx = (o.x - u).abs();
            if dx.min(width - dx).hypot(o.y - v) > radius {
                return None;
            }
            let point = points.get(&o.point?)?;
            (point.track.len() >= 3 && point.error < 2.).then_some(*point)
        });
        let Some(point) = nearby.next() else { continue };
        if nearby.next().is_some() || !used.insert(point.id) {
            continue;
        }
        let offset = std::array::from_fn(|i| point.xyz[i] - origin[i]);
        let sfm = norm(offset);
        let camera_ray = rotation.map(|row| (0..3).map(|i| row[i] * offset[i]).sum::<f64>() / sfm);
        if norm(std::array::from_fn(|i| camera_ray[i] - ray[i])) < 0.01 {
            hits.push((metric / sfm, ray));
        }
    }
    let scale = consensus(hits.iter().map(|&(ratio, _)| ratio).collect(), 5, 0.15)?;
    // A textured moving foreground object must not account for every
    // inlier. Compare directions, not ERP columns across the wrap seam.
    let mut inliers = hits
        .iter()
        .filter(|(ratio, _)| (*ratio / scale).ln().abs() < 0.15);
    let (_, first) = inliers.next()?;
    inliers
        .any(|(_, ray)| norm(std::array::from_fn(|i| ray[i] - first[i])) > 0.3)
        .then_some(scale)
}

fn across_frames(ratios: &[f64]) -> Option<f64> {
    let (fit, check): (Vec<_>, Vec<_>) = ratios
        .iter()
        .copied()
        .enumerate()
        .partition(|(i, _)| i % 3 != 2);
    let fit = consensus(fit.into_iter().map(|(_, v)| v).collect(), 4, 0.10)?;
    let check = consensus(check.into_iter().map(|(_, v)| v).collect(), 2, 0.10)?;
    if (fit / check).ln().abs() > 0.08 {
        return None;
    }
    consensus(ratios.to_vec(), 6, 0.10)
}

fn evidence(project: &Path, path: &Path) -> Option<(String, Vec<u8>)> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    // This sidecar is a disposable local input, not a command or an authority.
    super::owned_path(project, path).ok()?;
    const LIMIT: u64 = 8 * 1024 * 1024;
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 != meta.len() {
        return None;
    }
    Some((format!("{:x}", Sha256::digest(&bytes)), bytes))
}

pub(super) fn stereo_receipt(project: &Path, path: &Path) -> Option<String> {
    evidence(project, path).map(|(hash, _)| hash)
}

fn read_samples(project: &Path, path: &Path, identity: &str, expected: &str) -> Option<Samples> {
    let (actual, bytes) = evidence(project, path)?;
    if actual != expected {
        return None;
    }
    let data: Samples = serde_json::from_slice(&bytes).ok()?;
    (data.version == 1 && data.identity == identity && data.samples.len() <= 32).then_some(data)
}

fn estimate(
    project: &Path,
    model: &Model,
    batches: &[Batch],
    receipts: &BTreeMap<String, String>,
    cancel: &CancellationToken,
) -> Result<Option<f64>> {
    let points: HashMap<_, _> = model.points.iter().map(|p| (p.id, p)).collect();
    let images: HashMap<_, _> = model.images.iter().map(|v| (&v.pose.name, v)).collect();
    let mut recordings = Vec::new();
    for (path, identity, names) in batches {
        let Some(data) = receipts
            .get(identity)
            .and_then(|hash| read_samples(project, path, identity, hash))
        else {
            continue;
        };
        let mut ratios = Vec::new();
        let mut observed = HashSet::new();
        for (name, index) in names {
            if !observed.insert(index) {
                continue;
            }
            if cancel.is_cancelled() {
                return Err(SplatError::Cancelled);
            }
            let Some(samples) = data.samples.get(index).filter(|s| s.len() <= 4096) else {
                continue;
            };
            let Some(view) = images.get(name) else {
                continue;
            };
            let Some(cam) = model
                .cameras
                .iter()
                .find(|c| c.id == view.pose.camera_id && c.model_id == 17)
            else {
                continue;
            };
            if let Some(ratio) = frame_ratio(
                view,
                [cam.width as f64, cam.height as f64],
                samples,
                &points,
            ) {
                ratios.push(ratio);
            }
        }
        if let Some(scale) = across_frames(&ratios) {
            recordings.push(scale);
        }
    }
    let count = recordings.len();
    Ok(consensus(recordings, count.max(1), 0.10))
}

fn apply_scale(model: &mut Model, scale: f64) {
    for image in &mut model.images {
        image.pose.tvec = image.pose.tvec.map(|v| v * scale);
    }
    for point in &mut model.points {
        point.xyz = point.xyz.map(|v| v * scale);
    }
}

type Batch = (PathBuf, String, Vec<(String, u64)>);

fn binding_key(visual: &Path, rows: &[Batch]) -> Result<String> {
    use sha2::{Digest, Sha256};
    let mut key = Sha256::new();
    key.update(super::gps_runner::model_identity(visual)?);
    for (_, identity, names) in rows {
        key.update(identity);
        key.update(serde_json::to_vec(names)?);
    }
    Ok(format!("{:x}", key.finalize()))
}

#[cfg(test)]
fn resolve(
    visual: &Path,
    paths: &ProjectPaths,
    batches: Vec<Batch>,
    cancel: &CancellationToken,
) -> Result<Option<PathBuf>> {
    let key = binding_key(visual, &batches)?;
    let receipts = batches
        .iter()
        .filter_map(|(path, id, _)| Some((id.clone(), stereo_receipt(&paths.project, path)?)))
        .collect();
    resolve_keyed(visual, paths, &batches, cancel, &key, &receipts)
}

fn resolve_keyed(
    visual: &Path,
    paths: &ProjectPaths,
    batches: &[Batch],
    cancel: &CancellationToken,
    key: &str,
    receipts: &BTreeMap<String, String>,
) -> Result<Option<PathBuf>> {
    let dir = paths.colmap.join(format!("insv-v1-{key}"));
    let target = dir.join("model");
    super::owned_path(&paths.project, &target)?;
    super::owned_path(&paths.project, &dir.join("identity"))?;
    if dir.exists() {
        let stamp = std::fs::read_to_string(dir.join("identity"))?;
        if stamp == "relative" {
            return Ok(None);
        }
        for file in ["images.bin", "points3D.bin", "cameras.bin"] {
            super::owned_path(&paths.project, &target.join(file))?;
        }
        return if stamp == super::gps_runner::model_identity(&target)? {
            Ok(Some(target))
        } else {
            Err(SplatError::Process("INPUT_CHANGED".into()))
        };
    }
    let mut model = read_model(visual)?;
    let scale = estimate(&paths.project, &model, batches, receipts, cancel)?;
    let stage = tempfile::Builder::new()
        .prefix(".insv-scale-")
        .tempdir_in(&paths.colmap)?;
    if let Some(scale) = scale {
        apply_scale(&mut model, scale);
        model.validate()?;
        let output = stage.path().join("model");
        model.write(&output)?;
        std::fs::write(
            stage.path().join("identity"),
            super::gps_runner::model_identity(&output)?,
        )?;
    } else {
        std::fs::write(stage.path().join("identity"), "relative")?;
    }
    if cancel.is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    std::fs::rename(stage.path(), &dir)?;
    Ok(scale.map(|_| target))
}

fn batches(work: &Path, checkpoint: &InputCheckpoint) -> Vec<Batch> {
    let GenerationInputs::Materials { items } = &checkpoint.request else {
        return Vec::new();
    };
    let mut batches = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if !matches!(&item.source, InputSource::Video {path} if insv::is_insv(path)) {
            continue;
        }
        let Some(source) = checkpoint.sources.iter().find(|s| s.id == item.id) else {
            continue;
        };
        let names = source
            .panorama_records
            .iter()
            .map(|record| (record.prepared_name.clone(), record.source_index))
            .collect();
        batches.push((
            work.join(format!("inputs/{index:04}/insv-stereo.json")),
            source.identity.clone(),
            names,
        ));
    }
    batches
}

fn check_binding(
    project: &Path,
    visual: &Path,
    rows: &[Batch],
    binding: &InsvScale,
) -> Result<PathBuf> {
    let changed = || SplatError::Process("INPUT_CHANGED".into());
    for name in ["cameras.bin", "images.bin", "points3D.bin"] {
        super::owned_path(project, &visual.join(name))?;
    }
    let key = binding_key(visual, rows)?;
    if rows.is_empty() || key != binding.key {
        return Err(changed());
    }
    let dir = project.join("work/colmap").join(format!("insv-v1-{key}"));
    let model = dir.join("model");
    super::owned_path(project, &dir.join("identity"))?;
    let stamp = std::fs::read_to_string(dir.join("identity"))?;
    let Some(expected) = &binding.output else {
        if stamp != "relative" {
            return Err(changed());
        }
        return Ok(visual.to_owned());
    };
    for name in ["cameras.bin", "images.bin", "points3D.bin"] {
        super::owned_path(project, &model.join(name))?;
    }
    if stamp != *expected || super::gps_runner::model_identity(&model)? != *expected {
        return Err(changed());
    }
    Ok(model)
}

/// All post-reconstruction consumers must use the same units. In particular,
/// resume never recalculates scale from a possibly missing stereo sidecar.
pub(in crate::pipeline) fn recorded_model(
    project: &Path,
    checkpoint: &InputCheckpoint,
) -> Result<PathBuf> {
    let work = project.join("work");
    let visual = work.join("colmap/authoritative");
    match &checkpoint.insv_scale {
        None => Ok(visual),
        Some(binding) => check_binding(project, &visual, &batches(&work, checkpoint), binding),
    }
}

pub(super) async fn effective_model(
    paths: &ProjectPaths,
    checkpoint: &mut InputCheckpoint,
    visual: &Path,
    cancel: CancellationToken,
) -> Result<Option<PathBuf>> {
    let batches = batches(&paths.work, checkpoint);
    if batches.is_empty() {
        return Ok(None);
    }
    let visual = visual.to_owned();
    let paths = paths.clone();
    let previous = checkpoint.insv_scale.clone();
    let receipts = checkpoint.insv_stereo.clone();
    let (model, binding) = crate::presets::spawn_pipeline_blocking(move || -> Result<_> {
        if let Some(binding) = previous {
            let path = check_binding(&paths.project, &visual, &batches, &binding)?;
            return Ok((binding.output.is_some().then_some(path), binding));
        }
        let key = binding_key(&visual, &batches)?;
        let model = resolve_keyed(&visual, &paths, &batches, &cancel, &key, &receipts)?;
        let output = model
            .as_deref()
            .map(super::gps_runner::model_identity)
            .transpose()?;
        Ok((model, InsvScale { key, output }))
    })
    .await
    .map_err(|e| SplatError::Process(e.to_string()))??;
    checkpoint.insv_scale = Some(binding);
    Ok(model)
}

#[cfg(test)]
#[path = "insv_scale_tests.rs"]
mod tests;
