//! Joint point budgets for ordinary and panoramic inputs. In particular,
//! ERP face images are pixels, not six independent camera observations.
use super::*;
use crate::{
    engines::brush::BrushStorage,
    presets::ResolvedBrushTrainingPreset,
    project::metadata::{BrushTrainingCheckpoint, PipelineStateFile},
    reconstruction::{direct_input::read_model, geometry::erp::budget_face_parents},
};
use std::path::PathBuf;

const SPLATS_PER_GIB: u64 = 500_000;
const UNKNOWN_MEMORY_CAP: u32 = 1_000_000;

pub(crate) fn hardware_ceiling(memory_mib: Option<u64>) -> u32 {
    memory_mib
        .filter(|&n| n > 0)
        .map_or(UNKNOWN_MEMORY_CAP, |mib| {
            (u128::from(mib) * u128::from(SPLATS_PER_GIB) / 1024).min(u128::from(u32::MAX)) as u32
        })
}

pub(crate) fn oom_retry_enabled(state: &PipelineStateFile) -> bool {
    state
        .generation_policy
        .map_or(state.planner_enabled, |p| p.auto_retry_enabled)
}

fn launch_hardware_cap(memory: Option<u64>, enabled: bool) -> Option<u32> {
    enabled.then(|| hardware_ceiling(memory))
}

const fn coefficients(quality: Quality) -> (f64, f64) {
    match quality {
        Quality::Fast => (0.2, 0.6),
        Quality::Balanced => (0.3, 0.8),
        Quality::High => (0.4, 1.0),
    }
}

#[derive(Clone)]
pub(crate) struct BudgetInput {
    pub project: PathBuf,
    pub authority: PathBuf,
    pub dataset: PathBuf,
    pub has_erp: bool,
    pub quality: Quality,
    pub max_resolution: u32,
    /// A verified opaque source remains opaque when projected onto cube faces.
    pub proven_opaque: bool,
    pub external_input: bool,
    pub memory_mib: Option<u64>,
}

fn identity_path(root: &Path, path: &Path) -> Result<PathBuf> {
    let resolved = path.canonicalize()?;
    if !resolved.starts_with(root) {
        return Err(invalid());
    }
    Ok(resolved)
}

fn pixels_file(root: &Path, name: &str) -> Result<PathBuf> {
    let relative = Path::new(name);
    if relative
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(invalid());
    }
    let path = identity_path(root, &root.join(relative))?;
    if !path.is_file() {
        return Err(invalid());
    }
    Ok(path)
}

fn fallback_request(quality: Quality, memory: Option<u64>, sparse: u64, edge: u32) -> Result<u32> {
    if quality == Quality::High {
        sparse
            .checked_mul(40)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
            .ok_or_else(invalid)
    } else {
        crate::presets::resolve_panorama_training_preset(quality, true, memory, edge, 0)?
            .configured_max_splats
            .ok_or_else(invalid)
    }
}

fn effective_coefficient(details: CurrentBudgetDetails, total: u64) -> f64 {
    if details.erp_pixels == 0 {
        details.ordinary_coefficient
    } else if details.ordinary_pixels == 0 {
        details.erp_coefficient
    } else {
        ((details.ordinary_coefficient.powi(2) * details.ordinary_pixels as f64
            + details.erp_coefficient.powi(2) * details.erp_pixels as f64)
            / total as f64)
            .sqrt()
    }
}

fn requested(
    details: CurrentBudgetDetails,
    tracked: u64,
    observations: u64,
    total: u64,
) -> Result<u32> {
    if details.ordinary_pixels == 0 || details.erp_pixels == 0 {
        return ceiling_with_coefficient(
            total,
            tracked,
            observations,
            effective_coefficient(details, total),
        );
    }
    if tracked == 0 || observations < tracked {
        return Err(invalid());
    }
    let weighted = details.ordinary_coefficient.powi(2) * details.ordinary_pixels as f64
        + details.erp_coefficient.powi(2) * details.erp_pixels as f64;
    let result = (TANGO_SCALE * weighted * tracked as f64 / observations as f64)
        .sqrt()
        .round();
    if !result.is_finite() || result < 1. || result > f64::from(u32::MAX) {
        return Err(invalid());
    }
    Ok(result as u32)
}

fn make_budget(
    input: &BudgetInput,
    registered: u64,
    sparse: u64,
    tracked: u64,
    observations: u64,
    mut details: CurrentBudgetDetails,
) -> Result<FineSplatBudget> {
    let (ordinary, erp) = coefficients(input.quality);
    details.ordinary_coefficient = ordinary;
    details.erp_coefficient = erp;
    let total = details
        .ordinary_pixels
        .checked_add(details.erp_pixels)
        .ok_or_else(invalid)?;
    if total == 0 || sparse == 0 || registered == 0 {
        return Err(invalid());
    }
    let requested_max_splats = if details.legacy_no_tracks {
        fallback_request(
            input.quality,
            input.memory_mib,
            sparse,
            input.max_resolution,
        )?
    } else {
        requested(details, tracked, observations, total)?
    };
    Ok(FineSplatBudget {
        version: CURRENT_VERSION,
        coefficient: effective_coefficient(details, total),
        registered_images: registered,
        effective_pixels: total,
        sparse_points: sparse,
        tracked_points: tracked,
        observations,
        mean_track_length: if tracked == 0 {
            0.
        } else {
            observations as f64 / tracked as f64
        },
        requested_max_splats,
        quality: Some(input.quality),
        training_max_resolution: Some(input.max_resolution),
        current: Some(details),
    })
}

pub(crate) fn calculate_current(
    input: &BudgetInput,
    cancel: &CancellationToken,
) -> Result<FineSplatBudget> {
    check(cancel)?;
    if input.max_resolution == 0 {
        return Err(invalid());
    }
    super::super::runner::owned_path(&input.project, &input.dataset)?;
    super::super::runner::owned_path(&input.project, &input.authority)?;
    let project = input.project.canonicalize()?;
    identity_path(&project, &input.dataset)?;
    identity_path(&project, &input.authority)?;
    let (ordinary_coefficient, erp_coefficient) = coefficients(input.quality);
    let mask_manifest = crate::pipeline::training_masks::verified_manifest(&input.dataset, cancel)?;
    let mut details = CurrentBudgetDetails {
        ordinary_pixels: 0,
        erp_pixels: 0,
        erp_views: 0,
        erp_faces: 0,
        rig_views_per_frame: 0,
        excluded_erp_faces: 0,
        ordinary_coefficient,
        erp_coefficient,
        legacy_no_tracks: false,
        protection: None,
    };
    let rig_views = if input.has_erp && mask_manifest.is_some() {
        let (key, _): (String, serde_json::Value) = serde_json::from_slice(&std::fs::read(
            identity_path(&project, &input.dataset.join("inputs-dataset.json"))?,
        )?)?;
        let parsed: serde_json::Value = serde_json::from_str(&key)?;
        if parsed[9][0] == "insv-rig-v1" {
            Some(if parsed[9][1].as_bool().ok_or_else(invalid)? {
                10u64
            } else {
                2u64
            })
        } else {
            None
        }
    } else {
        None
    };
    if !input.has_erp || rig_views.is_some() {
        // Reuse the streaming ordinary raster/track statistic. The old
        // coefficient is not authoritative for any new execution.
        let measured = calculate_internal(
            &input.dataset.join("sparse/0"),
            &input.dataset.join("images"),
            Some((input.quality, input.max_resolution)),
            mask_manifest.as_ref(),
            cancel,
        )?;
        if let Some(per_frame) = rig_views {
            let manifest = mask_manifest.as_ref().ok_or_else(invalid)?;
            let count = manifest.views.values().collect::<HashSet<_>>().len() as u64;
            if count.checked_mul(per_frame) != Some(manifest.views.len() as u64)
                || measured.registered_images + manifest.excluded.len() as u64
                    != manifest.views.len() as u64
            {
                return Err(invalid());
            }
            details.rig_views_per_frame = per_frame;
            details.erp_views = count;
            details.erp_pixels = measured.effective_pixels;
            details.erp_faces = measured.registered_images;
            details.excluded_erp_faces = manifest.excluded.len() as u64;
            return make_budget(
                input,
                count,
                measured.sparse_points,
                measured.tracked_points,
                measured.observations,
                details,
            );
        }
        details.ordinary_pixels = measured.effective_pixels;
        return make_budget(
            input,
            measured.registered_images,
            measured.sparse_points,
            measured.tracked_points,
            measured.observations,
            details,
        );
    }

    let mut authority = read_model(&input.authority)?;
    check(cancel)?;
    let derived = read_model(&input.dataset.join("sparse/0"))?;
    let work = input.project.join("work");
    let (face_root, alias, prefix) = if input.dataset == work.join("panorama-training") {
        (work.join("panorama-training"), None, "")
    } else if input.dataset == work.join("brush/dataset") {
        (
            work.join("panorama-training"),
            Some(work.join("sphere-training-model")),
            "erp/",
        )
    } else if input.dataset == work.join("brush/geometry/dataset") {
        let prep = work.join("geometry-training-preparation");
        (
            prep.join("panorama-training"),
            Some(prep.join("sphere-training-model")),
            "erp/",
        )
    } else {
        return Err(invalid());
    };
    let manifest = identity_path(&project, &face_root.join("manifest.json"))?;
    if let Some(alias) = &alias {
        identity_path(&project, alias)?;
    }
    let face_parents = budget_face_parents(
        &authority,
        &derived,
        &manifest,
        alias.as_deref(),
        prefix,
        mask_manifest.as_ref().map(|m| &m.excluded),
        cancel,
    )?;
    let parents: HashSet<_> = face_parents.values().copied().collect();
    let adopted: HashSet<_> = derived
        .images
        .iter()
        .filter_map(|view| face_parents.get(&view.pose.name).copied())
        .collect();
    details.erp_views = adopted.len() as u64;
    details.erp_faces = derived
        .images
        .iter()
        .filter(|view| face_parents.contains_key(&view.pose.name))
        .count() as u64;
    details.excluded_erp_faces = details
        .erp_views
        .checked_mul(6)
        .and_then(|v| v.checked_sub(details.erp_faces))
        .ok_or_else(invalid)?;
    if let Some(manifest) = &mask_manifest {
        let paths = crate::project::manager::ProjectPaths::existing(
            uuid::Uuid::nil(),
            input.project.clone(),
        );
        crate::pipeline::training_masks::filter_observations(
            &mut authority,
            |name| manifest.source_effective(&paths, name, cancel),
            cancel,
        )?;
    }
    let ordinary_by_name: HashMap<_, _> = authority
        .images
        .iter()
        .filter(|i| !parents.contains(&i.pose.id))
        .map(|i| (i.pose.name.as_str(), i.pose.id))
        .collect();
    let cameras = derived
        .cameras
        .iter()
        .map(|c| (c.id, c))
        .collect::<HashMap<_, _>>();
    let image_root = identity_path(&project, &input.dataset.join("images"))?;
    let mut ordinary_views = HashMap::new();
    for image in &derived.images {
        check(cancel)?;
        let path = pixels_file(&image_root, &image.pose.name)?;
        let camera = cameras.get(&image.pose.camera_id).ok_or_else(invalid)?;
        let is_face = face_parents.contains_key(&image.pose.name);
        let core = if is_face {
            match (camera.model_id, camera.params.as_slice()) {
                (0, [f, cx, cy]) => Some([*f, *f, *cx, *cy]),
                (1, [fx, fy, cx, cy]) => Some([*fx, *fy, *cx, *cy]),
                _ => return Err(invalid()),
            }
        } else {
            let parent = *ordinary_by_name
                .get(image.pose.name.as_str())
                .ok_or_else(invalid)?;
            if ordinary_views.insert(image.pose.id, parent).is_some() {
                return Err(invalid());
            }
            None
        };
        let (dimensions, count) = effective_pixels_region(
            &path,
            Some(input.max_resolution),
            core,
            is_face && input.proven_opaque,
            mask_manifest
                .as_ref()
                .and_then(|manifest| manifest.foreground_path(&input.dataset, &image.pose.name))
                .as_deref(),
            cancel,
        )?;
        if (u64::from(dimensions.0), u64::from(dimensions.1)) != (camera.width, camera.height) {
            return Err(invalid());
        }
        let total = if is_face {
            &mut details.erp_pixels
        } else {
            &mut details.ordinary_pixels
        };
        *total = total.checked_add(count).ok_or_else(invalid)?;
    }
    if ordinary_views.len()
        + mask_manifest.as_ref().map_or(0, |m| {
            m.excluded
                .iter()
                .filter(|name| ordinary_by_name.contains_key(name.as_str()))
                .count()
        })
        != ordinary_by_name.len()
        || derived.points.len() != authority.points.len()
    {
        return Err(invalid());
    }
    // The authority and the derived model have already passed strict COLMAP
    // reciprocal-track validation. Merge only original ERP observations and
    // actual remaining ordinary tracks of the SAME sparse point.
    let originals = authority
        .points
        .iter()
        .map(|p| (p.id, p))
        .collect::<HashMap<_, _>>();
    let mut tracked = 0_u64;
    let mut observations = 0_u64;
    let mut erp_observations = 0_u64;
    let mut seen = HashSet::new();
    for point in &derived.points {
        check(cancel)?;
        let original = originals.get(&point.id).ok_or_else(invalid)?;
        if point.xyz != original.xyz || point.rgb != original.rgb {
            return Err(invalid());
        }
        seen.clear();
        for &(id, _) in &original.track {
            if adopted.contains(&id) && seen.insert(id) {
                erp_observations = erp_observations.checked_add(1).ok_or_else(invalid)?;
            }
        }
        for &(id, _) in &point.track {
            if let Some(parent) = ordinary_views.get(&id) {
                seen.insert(*parent);
            }
        }
        if !seen.is_empty() {
            tracked = tracked.checked_add(1).ok_or_else(invalid)?;
            observations = observations
                .checked_add(seen.len() as u64)
                .ok_or_else(invalid)?;
        }
    }
    if erp_observations == 0 || tracked == 0 {
        if !input.external_input {
            if mask_manifest.is_some() {
                return Err(crate::pipeline::training_masks::insufficient());
            }
            return Err(invalid());
        }
        details.legacy_no_tracks = true;
    }
    make_budget(
        input,
        (ordinary_views.len() as u64)
            .checked_add(details.erp_views)
            .ok_or_else(invalid)?,
        authority.points.len() as u64,
        tracked,
        observations,
        details,
    )
}

pub(super) fn validate_current(
    budget: FineSplatBudget,
    sparse: u64,
    quality: Quality,
    edge: u32,
) -> Result<u32> {
    let d = budget.current.ok_or_else(invalid)?;
    let (ordinary, erp) = coefficients(quality);
    let total = d
        .ordinary_pixels
        .checked_add(d.erp_pixels)
        .ok_or_else(invalid)?;
    let coefficient = effective_coefficient(d, total);
    if budget.version != CURRENT_VERSION
        || budget.quality != Some(quality)
        || budget.training_max_resolution != Some(edge)
        || edge == 0
        || budget.sparse_points != sparse
        || sparse == 0
        || budget.registered_images == 0
        || d.erp_views > budget.registered_images
        || !matches!(d.rig_views_per_frame, 0 | 2 | 10)
        || (d.rig_views_per_frame != 0
            && (d.erp_views != budget.registered_images
                || d.ordinary_pixels != 0
                || d.erp_faces == 0
                || d.legacy_no_tracks))
        || d.erp_faces
            .checked_add(d.excluded_erp_faces)
            .ok_or_else(invalid)?
            != d.erp_views
                .checked_mul(if d.rig_views_per_frame == 0 {
                    6
                } else {
                    d.rig_views_per_frame
                })
                .ok_or_else(invalid)?
        || (d.erp_views == 0 && (d.erp_pixels != 0 || d.legacy_no_tracks))
        || d.ordinary_coefficient != ordinary
        || d.erp_coefficient != erp
        || total == 0
        || budget.effective_pixels != total
        || !budget.coefficient.is_finite()
        || (coefficient - budget.coefficient).abs() > 1e-12
        || budget.tracked_points > sparse
        || budget.observations < budget.tracked_points
        || !budget.mean_track_length.is_finite()
        || (budget.mean_track_length
            - if budget.tracked_points == 0 {
                0.
            } else {
                budget.observations as f64 / budget.tracked_points as f64
            })
        .abs()
            > 1e-12 * budget.mean_track_length.abs().max(1.)
        || budget.requested_max_splats == 0
    {
        return Err(invalid());
    }
    if !d.legacy_no_tracks
        && budget.requested_max_splats
            != requested(d, budget.tracked_points, budget.observations, total)?
    {
        return Err(invalid());
    }
    if let Some(p) = d.protection {
        let normal = bounded_launch_limit(
            budget.requested_max_splats,
            p.hardware_cap,
            p.initial_points,
            p.user_max_splats,
        )
        .map_err(|_| invalid())?;
        if (p.storage == Some(BrushStorage::Quant16M8) && p.hardware_cap.is_some())
            || p.hardware_cap
                .is_some_and(|cap| cap != hardware_ceiling(p.memory_mib))
            || p.memory_mib == Some(0)
            || p.retry_max_splats
                .is_some_and(|n| n == 0 || u64::from(n) < p.initial_points)
            || p.effective_max_splats != normal.min(p.retry_max_splats.unwrap_or(u32::MAX))
            || (d.legacy_no_tracks
                && budget.requested_max_splats
                    != fallback_request(quality, p.memory_mib, sparse, edge)?)
        {
            return Err(invalid());
        }
    }
    Ok(budget.requested_max_splats)
}

fn initial_over_limit(initial: u64, cap: u32) -> SplatError {
    SplatError::Process(format!("初始点数（{initial}）超过本次生成的显存保护上限（{cap}）。建议降低档位或减少素材量后重新生成。"))
}

fn normal_launch_limit(requested: u32, hardware: Option<u32>, initial: u64) -> Result<u32> {
    if let Some(cap) = hardware {
        if initial > u64::from(cap) {
            return Err(initial_over_limit(initial, cap));
        }
    }
    let initial = u32::try_from(initial).map_err(|_| {
        SplatError::Process("Initialization exceeds the supported Splat count range".into())
    })?;
    Ok(requested.min(hardware.unwrap_or(u32::MAX)).max(initial))
}

fn bounded_launch_limit(
    requested: u32,
    hardware: Option<u32>,
    initial: u64,
    user: Option<u32>,
) -> Result<u32> {
    if user.is_some_and(|cap| cap == 0 || u64::from(cap) < initial) {
        return Err(SplatError::Process("INVALID_ARGUMENT".into()));
    }
    normal_launch_limit(requested.min(user.unwrap_or(u32::MAX)), hardware, initial)
}

#[cfg(test)]
pub(crate) fn apply_current_budget(
    train: &mut BrushTrainingCheckpoint,
    budget: FineSplatBudget,
    template: ResolvedBrushTrainingPreset,
    memory: Option<u64>,
    initial: u64,
    legacy_cap_enabled: bool,
    storage: Option<BrushStorage>,
) -> Result<ResolvedBrushTrainingPreset> {
    apply_current_budget_with_limit(
        train,
        budget,
        template,
        memory,
        initial,
        legacy_cap_enabled,
        storage,
        None,
    )
}

/// Only alter the point-related fields of the selected training template.
/// A consumed OOM retry is an additional constraint, never a new allowance.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_current_budget_with_limit(
    train: &mut BrushTrainingCheckpoint,
    mut budget: FineSplatBudget,
    mut template: ResolvedBrushTrainingPreset,
    memory: Option<u64>,
    initial: u64,
    legacy_cap_enabled: bool,
    storage: Option<BrushStorage>,
    user_max_splats: Option<u32>,
) -> Result<ResolvedBrushTrainingPreset> {
    if train
        .execution_options
        .is_some_and(|o| o.negotiates_storage())
        != storage.is_some()
    {
        return Err(invalid());
    }
    let memory = memory.filter(|&n| n > 0);
    // Only the compatible low-memory recipe decouples the point budget
    // from automatic retry. An older FP32 engine retains its prior limits.
    let hardware = launch_hardware_cap(
        memory,
        legacy_cap_enabled && storage != Some(BrushStorage::Quant16M8),
    );
    let raw = budget.requested_max_splats;
    let normal_cap = bounded_launch_limit(raw, hardware, initial, user_max_splats)?;
    let retry = if train.oom_retry_used {
        // A later run may be limited further by the current raster or GPU.
        // Preserve the already consumed, originally authorized retry bound.
        let previous_protection = train
            .fine_splat_budget
            .and_then(|b| b.current)
            .and_then(|d| d.protection);
        let previous = previous_protection.map_or_else(
            || train.resolved.and_then(|r| r.preset.max_splats),
            |p| p.retry_max_splats,
        );
        // Very old manually configured profiles can record a consumed retry
        // without any numeric cap. Keep the spent flag; never manufacture a
        // historical 80% cap or offer another attempt. A confirmed count with
        // a missing cap, on the other hand, is inconsistent evidence.
        if previous.is_none() && train.oom_retry_source_count.is_some() {
            return Err(invalid());
        }
        if previous.is_some_and(|cap| u64::from(cap) < initial) {
            return Err(SplatError::Process(
                "Initialization exceeds the saved OOM retry budget".into(),
            ));
        }
        previous
    } else {
        None
    };
    let actual_cap = normal_cap.min(retry.unwrap_or(u32::MAX));
    template.detected_total_memory_mb = memory;
    template.configured_max_splats = Some(raw);
    template.preset.max_splats = Some(normal_cap);
    if let Some(pano) = template.panorama.as_mut() {
        pano.recipe_version = 3;
        pano.memory_max_splats = hardware;
        pano.initial_points = initial;
        pano.initial_points_override = initial > u64::from(raw.min(hardware.unwrap_or(u32::MAX)));
    }
    budget.current.as_mut().ok_or_else(invalid)?.protection = Some(MemoryProtection {
        memory_mib: memory,
        storage,
        hardware_cap: hardware,
        initial_points: initial,
        effective_max_splats: actual_cap,
        user_max_splats,
        retry_max_splats: retry,
    });
    validate_current(
        budget,
        budget.sparse_points,
        budget.quality.ok_or_else(invalid)?,
        template.preset.max_resolution,
    )?;
    let mut actual = template;
    actual.preset.max_splats = Some(actual_cap);
    train.fine_splat_budget = Some(budget);
    train.initial_resolved = Some(template);
    train.resolved = Some(actual);
    Ok(actual)
}

pub(crate) fn record_retry_limit(train: &mut BrushTrainingCheckpoint, cap: u32) -> Result<()> {
    if train
        .fine_splat_budget
        .is_none_or(|b| b.version != CURRENT_VERSION)
    {
        // Pre-v3 checkpoints store the actual ceiling on the resolved preset.
        return Ok(());
    }
    let budget = train.fine_splat_budget.as_mut().ok_or_else(invalid)?;
    let p = budget
        .current
        .as_mut()
        .and_then(|d| d.protection.as_mut())
        .ok_or_else(invalid)?;
    if cap == 0
        || cap > p.effective_max_splats
        || p.hardware_cap.is_some_and(|hardware| cap > hardware)
        || u64::from(cap) < p.initial_points
    {
        return Err(invalid());
    }
    p.retry_max_splats = Some(cap);
    p.effective_max_splats = cap;
    Ok(())
}

pub(crate) fn verify_launch_limit(
    train: &BrushTrainingCheckpoint,
    resolved: ResolvedBrushTrainingPreset,
    memory: Option<u64>,
    initial: u64,
    quality: Quality,
    protection_enabled: bool,
) -> Result<u32> {
    let memory = memory.filter(|&n| n > 0);
    let hardware = launch_hardware_cap(memory, protection_enabled);
    normal_launch_limit(1, hardware, initial)?;
    let p = train
        .fine_splat_budget
        .and_then(|b| b.current)
        .and_then(|d| d.protection)
        .ok_or_else(invalid)?;
    if p.memory_mib != memory || p.hardware_cap != hardware {
        return Err(invalid());
    }
    verify_saved_launch_limit(train, resolved, initial, quality)
}

/// Verify recorded launch evidence with its own historical cap, not the
/// current policy. Previously unconditional v3 caps remain valid records.
pub(crate) fn verify_saved_launch_limit(
    train: &BrushTrainingCheckpoint,
    resolved: ResolvedBrushTrainingPreset,
    initial: u64,
    quality: Quality,
) -> Result<u32> {
    let budget = train.fine_splat_budget.ok_or_else(invalid)?;
    let p = budget
        .current
        .and_then(|d| d.protection)
        .ok_or_else(invalid)?;
    validate_current(
        budget,
        budget.sparse_points,
        quality,
        resolved.preset.max_resolution,
    )?;
    if train
        .execution_options
        .is_some_and(|o| o.negotiates_storage())
        != p.storage.is_some()
        || p.initial_points != initial
        || resolved.preset.max_splats != Some(p.effective_max_splats)
        || resolved.configured_max_splats != Some(budget.requested_max_splats)
        || (!train.oom_retry_used && p.retry_max_splats.is_some())
        || (train.oom_retry_used
            && train.oom_retry_source_count.is_some()
            && p.retry_max_splats.is_none())
    {
        return Err(invalid());
    }
    Ok(p.effective_max_splats)
}

/// The launch receipt, including any spent retry, wins over today's defaults.
/// Only the first resolution is allowed to measure a new point budget.
pub(crate) fn verify_frozen_launch(
    state: &PipelineStateFile,
    resolved: ResolvedBrushTrainingPreset,
    memory: Option<u64>,
    initial: u64,
    sparse: Option<u64>,
) -> Result<u32> {
    let train = &state.brush_training;
    let policy = state.generation_policy;
    let initial_count = u32::try_from(initial).map_err(|_| invalid())?;
    let budget = train.fine_splat_budget;
    let preset = resolved.preset;
    let original = match train.initial_resolved {
        Some(saved) => saved,
        None if policy.is_none() && !train.oom_retry_used && budget.is_none() => resolved,
        None => return Err(invalid()),
    };
    if train.resolved != Some(resolved)
        || preset.total_steps == 0
        || preset.refine_every == 0
        || preset.max_resolution == 0
        || preset
            .max_splats
            .is_some_and(|cap| cap == 0 || cap < initial_count)
        || preset.densification.is_some_and(|d| {
            !d.growth_grad_threshold.is_finite()
                || !d.growth_select_fraction.is_finite()
                || d.growth_grad_threshold < 0.
                || !(0.0..=1.0).contains(&d.growth_select_fraction)
        })
        || budget.is_some_and(|b| sparse.is_some_and(|points| b.sparse_points != points))
        || (!train.oom_retry_used
            && (train.oom_retry_started || train.oom_retry_source_count.is_some()))
    {
        return Err(invalid());
    }
    let rgb = train
        .geometry
        .as_ref()
        .is_some_and(|g| g.rgb_fallback.is_some());
    let cold = state
        .reshoot
        .as_ref()
        .and_then(|r| r.recipe.as_ref())
        .is_some_and(|r| {
            r.training_fallbacks == 1
                && r.actual.training == crate::pipeline::reshoot::TrainingMode::Cold
        });
    let mut expected = original;
    let mut retry = None;
    let normal = if let Some(b) = budget.filter(|b| b.version == CURRENT_VERSION) {
        let protection = b.current.and_then(|d| d.protection).ok_or_else(invalid)?;
        let overrides = crate::pipeline::stage_control::overrides(state);
        if protection.memory_mib != resolved.detected_total_memory_mb
            || protection.user_max_splats != overrides.max_splats
            || overrides
                .training_steps
                .is_some_and(|n| n as usize != preset.total_steps)
            || overrides
                .max_resolution
                .is_some_and(|n| preset.max_resolution > n)
            || (policy.is_some_and(|p| p.uses_joint_splat_budget() && p.auto_retry_enabled)
                && protection.storage != Some(BrushStorage::Quant16M8)
                && protection.hardware_cap.is_none())
        {
            return Err(invalid());
        }
        verify_launch_limit(
            train,
            resolved,
            memory,
            initial,
            state.preset,
            protection.hardware_cap.is_some(),
        )?;
        retry = protection.retry_max_splats;
        Some(bounded_launch_limit(
            b.requested_max_splats,
            protection.hardware_cap,
            initial,
            protection.user_max_splats,
        )?)
    } else if policy.is_some_and(|p| p.uses_joint_splat_budget()) {
        return Err(invalid());
    } else if let Some(b) = budget {
        if resolved.panorama.is_some()
            || policy.is_some_and(|p| !p.requires_pixel_budget(state.preset))
        {
            return Err(invalid());
        }
        let raw =
            b.validated_ceiling_for_quality(b.sparse_points, state.preset, preset.max_resolution)?;
        if resolved.configured_max_splats != Some(raw) {
            return Err(invalid());
        }
        Some(raw.max(initial_count))
    } else if let Some(pano) = resolved.panorama {
        let requested = resolved.configured_max_splats.ok_or_else(invalid)?;
        if pano.recipe_version == 3
            || (pano.recipe_version == 2
                && sparse.is_some_and(|n| n.checked_mul(40) != Some(u64::from(requested))))
        {
            return Err(invalid());
        }
        Some(
            requested
                .min(pano.memory_max_splats.unwrap_or(u32::MAX))
                .max(initial_count),
        )
    } else if policy.is_some_and(|p| p.requires_pixel_budget(state.preset)) {
        return Err(invalid());
    } else {
        original.preset.max_splats
    };
    if let Some(pano) = resolved.panorama {
        if pano.quality != state.preset
            || pano.initial_points != initial
            || budget.is_some_and(|b| {
                b.current.is_some_and(|d| {
                    pano.recipe_version != 3
                        || pano.memory_max_splats != d.protection.and_then(|p| p.hardware_cap)
                })
            })
        {
            return Err(invalid());
        }
    }
    if rgb {
        expected.preset.max_resolution = preset.max_resolution;
        expected.configured_max_splats = resolved.configured_max_splats;
    }
    if rgb || cold {
        expected.preset.max_splats = normal;
        if let (Some(previous), Some(now)) = (&mut expected.panorama, resolved.panorama) {
            previous.initial_points = now.initial_points;
            previous.initial_points_override = now.initial_points_override;
        }
    }
    if expected.preset.max_splats != normal {
        return Err(invalid());
    }
    if train.oom_retry_used {
        // Historical progress observations need not match the confirmed count
        // that authorized an earlier attempt. Only its durable cap is binding.
        let cap = if budget.is_some_and(|b| b.version == CURRENT_VERSION) {
            retry.ok_or_else(invalid)?
        } else {
            preset.max_splats.ok_or_else(invalid)?
        };
        if cap == 0 || cap < initial_count || (!(rgb || cold) && normal.is_some_and(|n| cap >= n)) {
            return Err(invalid());
        }
        expected.preset.max_splats = Some(normal.unwrap_or(u32::MAX).min(cap));
    }
    if expected != resolved {
        return Err(invalid());
    }
    // Pre-policy manual presets could leave the Brush ceiling unspecified.
    Ok(preset.max_splats.unwrap_or(u32::MAX))
}

/// Warm -> Cold changes the seed, never the measurement, device or retry
/// allowance. Persist the new initialization and route in the same checkpoint.
pub(crate) fn switch_to_sparse_initialization(
    state: &mut PipelineStateFile,
    initial: u64,
    memory: Option<u64>,
) -> Result<()> {
    let limit = crate::pipeline::stage_control::overrides(state).max_splats;
    let train = &mut state.brush_training;
    let mut actual = train.resolved.ok_or_else(invalid)?;
    let mut hardware = actual.panorama.and_then(|p| p.memory_max_splats);
    let mut retry = train
        .oom_retry_used
        .then_some(actual.preset.max_splats)
        .flatten();
    if let Some(details) = train
        .fine_splat_budget
        .as_mut()
        .and_then(|b| b.current.as_mut())
    {
        let p = details.protection.as_mut().ok_or_else(invalid)?;
        hardware = p.hardware_cap;
        retry = p.retry_max_splats;
        p.initial_points = initial;
    }
    if let Some(requested) = actual.configured_max_splats {
        let normal = bounded_launch_limit(requested, hardware, initial, limit)?;
        let cap = normal.min(retry.unwrap_or(u32::MAX));
        actual.preset.max_splats = Some(cap);
        if let Some(p) = train
            .fine_splat_budget
            .as_mut()
            .and_then(|b| b.current.as_mut())
            .and_then(|d| d.protection.as_mut())
        {
            p.effective_max_splats = cap;
        }
        if let Some(p) = &mut actual.panorama {
            p.initial_points = initial;
            p.initial_points_override =
                initial > u64::from(requested.min(hardware.unwrap_or(u32::MAX)));
        }
    }
    train.resolved = Some(actual);
    verify_frozen_launch(state, actual, memory, initial, Some(initial))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ordinary_budget(quality: Quality, pixels: u64) -> FineSplatBudget {
        let input = BudgetInput {
            project: PathBuf::new(),
            authority: PathBuf::new(),
            dataset: PathBuf::new(),
            has_erp: false,
            quality,
            max_resolution: 1600,
            proven_opaque: false,
            external_input: false,
            memory_mib: Some(8192),
        };
        make_budget(
            &input,
            100,
            100,
            100,
            200,
            CurrentBudgetDetails {
                ordinary_pixels: pixels,
                erp_pixels: 0,
                erp_views: 0,
                erp_faces: 0,
                rig_views_per_frame: 0,
                excluded_erp_faces: 0,
                ordinary_coefficient: 0.,
                erp_coefficient: 0.,
                legacy_no_tracks: false,
                protection: None,
            },
        )
        .unwrap()
    }

    fn template() -> ResolvedBrushTrainingPreset {
        let mut template = crate::presets::resolve_panorama_training_preset(
            Quality::Fast,
            true,
            Some(8192),
            1600,
            0,
        )
        .unwrap();
        template.panorama = None;
        template
    }
    #[test]
    fn explicit_cap_preserves_the_measured_budget_and_spent_retry() {
        let budget = ordinary_budget(Quality::High, 20_000_000_000);
        let mut train = BrushTrainingCheckpoint::default();
        let original = apply_current_budget_with_limit(
            &mut train,
            budget,
            template(),
            Some(8192),
            500,
            true,
            None,
            Some(1_500_000),
        )
        .unwrap();
        assert_eq!(original.preset.max_splats, Some(1_500_000));
        assert_eq!(
            original.configured_max_splats,
            Some(budget.requested_max_splats)
        );
        let saved = serde_json::to_vec(&train).unwrap();
        let mut train: BrushTrainingCheckpoint = serde_json::from_slice(&saved).unwrap();
        assert_eq!(
            verify_saved_launch_limit(&train, original, 500, Quality::High).unwrap(),
            1_500_000
        );
        train.oom_retry_used = true;
        train.oom_retry_started = true;
        train.oom_retry_source_count = Some(1_000_000);
        record_retry_limit(&mut train, 800_000).unwrap();
        let actual = apply_current_budget_with_limit(
            &mut train,
            budget,
            original,
            Some(8192),
            500,
            true,
            None,
            Some(2_000_000),
        )
        .unwrap();
        assert_eq!(actual.preset.max_splats, Some(800_000));
        assert!(train.oom_retry_used && train.oom_retry_started);
        let receipt = serde_json::to_vec(&train).unwrap();
        assert!(apply_current_budget_with_limit(
            &mut train,
            budget,
            actual,
            Some(8192),
            500,
            true,
            None,
            Some(499),
        )
        .is_err());
        assert_eq!(serde_json::to_vec(&train).unwrap(), receipt);
    }

    #[test]
    fn hardware_limit_is_linear_floored_and_conservative() {
        for gib in [4, 6, 8, 12, 16, 24] {
            assert_eq!(hardware_ceiling(Some(gib * 1024)), (gib * 500_000) as u32);
        }
        assert_eq!(hardware_ceiling(Some(8191)), 3_999_511);
        assert_eq!(hardware_ceiling(None), 1_000_000);
        assert_eq!(hardware_ceiling(Some(0)), 1_000_000);
    }

    #[test]
    fn saved_retry_switch_takes_precedence_over_legacy_planner_authorization() {
        let mut state = PipelineStateFile::created(Quality::Fast);
        for planner_enabled in [false, true] {
            state.planner_enabled = planner_enabled;
            state.generation_policy = None;
            assert_eq!(oom_retry_enabled(&state), planner_enabled);
            for auto_retry_enabled in [false, true] {
                state.generation_policy =
                    Some(crate::pipeline::generation_policy::GenerationPolicy {
                        auto_retry_enabled,
                        ..Default::default()
                    });
                assert_eq!(oom_retry_enabled(&state), auto_retry_enabled);
            }
        }
    }

    #[test]
    fn mixed_formula_weights_pixels_not_entire_scene() {
        let mut d = CurrentBudgetDetails {
            ordinary_pixels: 100_000_000,
            erp_pixels: 10_000_000,
            erp_views: 1,
            erp_faces: 6,
            rig_views_per_frame: 0,
            excluded_erp_faces: 0,
            ordinary_coefficient: 0.2,
            erp_coefficient: 0.6,
            legacy_no_tracks: false,
            protection: None,
        };
        let n = requested(d, 1000, 5000, 110_000_000).unwrap();
        let regular = ceiling_with_coefficient(110_000_000, 1000, 5000, 0.2).unwrap();
        let pano = ceiling_with_coefficient(110_000_000, 1000, 5000, 0.6).unwrap();
        assert!(regular < n && n < pano);
        d.ordinary_pixels = 0;
        assert_eq!(
            requested(d, 1000, 5000, 10_000_000).unwrap(),
            ceiling_with_coefficient(10_000_000, 1000, 5000, 0.6).unwrap()
        );
    }

    #[test]
    fn quantized_storage_keeps_the_bicycle_formula_and_only_honors_a_real_retry() {
        use crate::pipeline::generation_policy::GenerationPolicy;
        let quality = Quality::High;
        let mut budget = ordinary_budget(quality, 3_152_995_864);
        budget.registered_images = 194;
        budget.sparse_points = 52_878;
        budget.tracked_points = 52_878;
        budget.observations = 241_903;
        budget.mean_track_length = 241_903.0 / 52_878.0;
        budget.requested_max_splats = 4_148_006;
        for memory in [None, Some(4096), Some(8192)] {
            for enabled in [true, false] {
                let policy = GenerationPolicy {
                    auto_retry_enabled: enabled,
                    ..Default::default()
                };
                let mut state = PipelineStateFile::created(quality);
                state.generation_policy = Some(policy);
                state.brush_training.execution_options = Some(Default::default());
                let initial = budget.sparse_points;
                let actual = apply_current_budget(
                    &mut state.brush_training,
                    budget,
                    template(),
                    memory,
                    initial,
                    enabled,
                    Some(BrushStorage::Quant16M8),
                )
                .unwrap();
                let json = serde_json::to_value(&state.brush_training).unwrap();
                let proof = &json["fineSplatBudget"]["current"]["protection"];
                assert_eq!(proof["storage"], "quant16-m8");
                assert_eq!(proof["hardwareCap"], serde_json::Value::Null);
                state.brush_training = serde_json::from_value(json.clone()).unwrap();
                assert_eq!(
                    state.brush_training.launch_storage(),
                    BrushStorage::Quant16M8
                );
                assert_eq!(
                    verify_frozen_launch(&state, actual, memory, initial, Some(initial)).unwrap(),
                    4_148_006
                );
                assert_eq!(oom_retry_enabled(&state), enabled);
                assert!(policy.oom_retry(actual, false, None, initial).is_none());
                let retry = policy.oom_retry(actual, false, Some(3_327_933), initial);
                assert_eq!(retry.is_some(), enabled);
                if let Some(retry) = retry {
                    let train = &mut state.brush_training;
                    train.oom_retry_used = true;
                    train.oom_retry_source_count = Some(3_327_933);
                    train.resolved = Some(retry);
                    record_retry_limit(train, 2_662_346).unwrap();
                    assert_eq!(
                        verify_frozen_launch(&state, retry, memory, initial, None).unwrap(),
                        2_662_346
                    );
                    assert_eq!(
                        state.brush_training.launch_storage(),
                        BrushStorage::Quant16M8
                    );
                    assert!(policy
                        .oom_retry(retry, true, Some(1_000_000), initial)
                        .is_none());
                }
                let mut missing = json;
                missing["fineSplatBudget"]["current"]["protection"]
                    .as_object_mut()
                    .unwrap()
                    .remove("storage");
                state.brush_training = serde_json::from_value(missing).unwrap();
                assert!(verify_frozen_launch(&state, actual, memory, initial, None).is_err());
            }
        }
    }

    #[test]
    fn quantized_initialization_preserves_points_but_not_overflow_or_spurious_caps() {
        for quality in [Quality::Fast, Quality::Balanced, Quality::High] {
            let mut state = PipelineStateFile::created(quality);
            state.generation_policy = Some(Default::default());
            let budget = ordinary_budget(quality, 100_000);
            let train = &mut state.brush_training;
            train.execution_options = Some(Default::default());
            let quantized = Some(BrushStorage::Quant16M8);
            let init = 4_000_001;
            assert!(apply_current_budget(
                train,
                budget,
                template(),
                Some(8192),
                init,
                true,
                Some(BrushStorage::Fp32)
            )
            .is_err());
            assert!(apply_current_budget(
                train,
                budget,
                template(),
                Some(8192),
                u64::from(u32::MAX) + 1,
                true,
                quantized
            )
            .is_err());
            let actual =
                apply_current_budget(train, budget, template(), Some(8192), init, true, quantized)
                    .unwrap();
            assert_eq!(actual.preset.max_splats, Some(init as u32));
            assert_eq!(
                verify_frozen_launch(&state, actual, Some(8192), init, Some(100)).unwrap(),
                init as u32
            );
            state
                .brush_training
                .fine_splat_budget
                .as_mut()
                .unwrap()
                .current
                .as_mut()
                .unwrap()
                .protection
                .as_mut()
                .unwrap()
                .hardware_cap = Some(4_000_000);
            assert!(verify_frozen_launch(&state, actual, Some(8192), init, None).is_err());
        }
    }

    #[test]
    fn erp_mixed_and_no_track_recipes_keep_the_same_requested_budget_when_protection_is_off() {
        let memory = Some(2);
        for quality in [Quality::Fast, Quality::Balanced, Quality::High] {
            let input = BudgetInput {
                project: PathBuf::new(),
                authority: PathBuf::new(),
                dataset: PathBuf::new(),
                has_erp: true,
                quality,
                max_resolution: 1600,
                proven_opaque: false,
                external_input: true,
                memory_mib: memory,
            };
            for (ordinary_pixels, legacy_no_tracks) in [(0, false), (10_000_000, false), (0, true)]
            {
                let budget = make_budget(
                    &input,
                    10,
                    100,
                    if legacy_no_tracks { 0 } else { 100 },
                    if legacy_no_tracks { 0 } else { 200 },
                    CurrentBudgetDetails {
                        ordinary_pixels,
                        erp_pixels: 10_000_000,
                        erp_views: 1,
                        erp_faces: 6,
                        rig_views_per_frame: 0,
                        excluded_erp_faces: 0,
                        ordinary_coefficient: 0.,
                        erp_coefficient: 0.,
                        legacy_no_tracks,
                        protection: None,
                    },
                )
                .unwrap();
                assert!(budget.requested_max_splats > 976);
                if legacy_no_tracks {
                    assert_eq!(
                        budget.requested_max_splats,
                        fallback_request(quality, memory, 100, 1600).unwrap()
                    );
                }
                let template = crate::presets::resolve_panorama_training_preset(
                    quality, true, memory, 1600, 0,
                )
                .unwrap();
                for enabled in [false, true] {
                    let mut train = BrushTrainingCheckpoint::default();
                    let actual = apply_current_budget(
                        &mut train, budget, template, memory, 100, enabled, None,
                    )
                    .unwrap();
                    let expected = if enabled {
                        976
                    } else {
                        budget.requested_max_splats
                    };
                    assert_eq!(actual.preset.max_splats, Some(expected));
                    assert_eq!(
                        actual.configured_max_splats,
                        Some(budget.requested_max_splats)
                    );
                    assert_eq!(
                        actual.panorama.unwrap().memory_max_splats,
                        enabled.then_some(976)
                    );
                    assert_eq!(actual.preset.total_steps, template.preset.total_steps);
                    assert_eq!(actual.preset.densification, template.preset.densification);
                    assert_eq!(
                        verify_launch_limit(&train, actual, memory, 100, quality, enabled).unwrap(),
                        expected
                    );
                    let mut modern = BrushTrainingCheckpoint {
                        execution_options: Some(Default::default()),
                        ..Default::default()
                    };
                    let actual = apply_current_budget(
                        &mut modern,
                        budget,
                        template,
                        memory,
                        100,
                        enabled,
                        Some(BrushStorage::Quant16M8),
                    )
                    .unwrap();
                    assert_eq!(actual.preset.max_splats, Some(budget.requested_max_splats));
                    assert_eq!(actual.panorama.unwrap().memory_max_splats, None);
                    assert_eq!(actual.preset.densification, template.preset.densification);
                    assert_eq!(actual.preset.total_steps, template.preset.total_steps);
                }
            }
        }
    }

    #[test]
    fn current_point_budget_clamps_and_preserves_non_point_recipe() {
        let mut t = BrushTrainingCheckpoint::default();
        let budget = ordinary_budget(Quality::High, 20_000_000_000);
        let original = template();
        assert!(budget.requested_max_splats > 4_000_000);
        let actual =
            apply_current_budget(&mut t, budget, original, Some(8192), 500, true, None).unwrap();
        assert_eq!(actual.preset.max_splats, Some(4_000_000));
        assert_eq!(actual.preset.total_steps, original.preset.total_steps);
        assert_eq!(actual.preset.max_resolution, original.preset.max_resolution);
        assert_eq!(actual.preset.densification, original.preset.densification);
        let saved: BrushTrainingCheckpoint =
            serde_json::from_slice(&serde_json::to_vec(&t).unwrap()).unwrap();
        assert_eq!(
            verify_launch_limit(&saved, actual, Some(8192), 500, Quality::High, true).unwrap(),
            4_000_000
        );
        assert!(verify_launch_limit(&saved, actual, Some(4096), 500, Quality::High, true).is_err());
    }

    #[test]
    fn all_tiers_protect_initial_count_without_raising_hardware_limit() {
        for quality in [Quality::Fast, Quality::Balanced, Quality::High] {
            let budget = ordinary_budget(quality, 100_000);
            let mut t = BrushTrainingCheckpoint::default();
            let actual =
                apply_current_budget(&mut t, budget, template(), None, 1_000_000, true, None)
                    .unwrap();
            assert_eq!(actual.preset.max_splats, Some(1_000_000));
            let error =
                apply_current_budget(&mut t, budget, template(), None, 1_000_001, true, None)
                    .unwrap_err();
            assert!(error.to_string().contains("初始点数（1000001）超过本次生成的显存保护上限（1000000）。建议降低档位或减少素材量后重新生成。"));
            assert_eq!(t.resolved, Some(actual));
        }
    }

    #[test]
    fn disabled_protection_keeps_formula_initial_floor_and_numeric_guards() {
        for quality in [Quality::Fast, Quality::Balanced, Quality::High] {
            for memory in [Some(8192), None, Some(0)] {
                let budget = ordinary_budget(quality, 20_000_000_000);
                assert!(budget.requested_max_splats > hardware_ceiling(memory));
                let mut t = BrushTrainingCheckpoint::default();
                let actual =
                    apply_current_budget(&mut t, budget, template(), memory, 500, false, None)
                        .unwrap();
                assert_eq!(actual.preset.max_splats, Some(budget.requested_max_splats));
                let saved_json = serde_json::to_value(&t).unwrap();
                assert!(
                    saved_json["fineSplatBudget"]["current"]["protection"]["hardwareCap"].is_null()
                );
                let restored: BrushTrainingCheckpoint = serde_json::from_value(saved_json).unwrap();
                assert_eq!(restored, t);
                assert_eq!(
                    verify_launch_limit(&restored, actual, memory, 500, quality, false).unwrap(),
                    budget.requested_max_splats
                );
                assert!(
                    verify_launch_limit(&restored, actual, memory, 500, quality, true).is_err()
                );
                assert!(record_retry_limit(&mut t, 400).is_err());
                assert_eq!(t, restored);

                let small = ordinary_budget(quality, 100_000);
                let initial = u64::from(hardware_ceiling(memory)) + 1;
                assert!(u64::from(small.requested_max_splats) < initial);
                let actual =
                    apply_current_budget(&mut t, small, template(), memory, initial, false, None)
                        .unwrap();
                assert_eq!(actual.preset.max_splats, Some(initial as u32));
                assert_eq!(
                    verify_launch_limit(&t, actual, memory, initial, quality, false).unwrap(),
                    initial as u32
                );
                assert!(apply_current_budget(
                    &mut t,
                    small,
                    template(),
                    memory,
                    initial,
                    true,
                    None
                )
                .is_err());
                assert!(apply_current_budget(
                    &mut t,
                    small,
                    template(),
                    memory,
                    u64::from(u32::MAX) + 1,
                    false,
                    None,
                )
                .is_err());
                assert_eq!(t.resolved, Some(actual));
            }
        }
    }

    #[test]
    fn historical_v3_cap_is_retained_when_protection_default_changes() {
        let budget = ordinary_budget(Quality::High, 20_000_000_000);
        let mut t = BrushTrainingCheckpoint::default();
        let old = apply_current_budget(&mut t, budget, template(), None, 500, true, None).unwrap();
        let encoded = serde_json::to_value(&t).unwrap();
        assert_eq!(
            encoded["fineSplatBudget"]["current"]["protection"]["hardwareCap"],
            1_000_000
        );
        let mut missing_cap = encoded.clone();
        missing_cap["fineSplatBudget"]["current"]["protection"]
            .as_object_mut()
            .unwrap()
            .remove("hardwareCap");
        assert!(serde_json::from_value::<BrushTrainingCheckpoint>(missing_cap).is_err());
        let restored: BrushTrainingCheckpoint = serde_json::from_value(encoded.clone()).unwrap();
        assert_eq!(serde_json::to_value(&restored).unwrap(), encoded);
        assert_eq!(
            verify_saved_launch_limit(&restored, old, 500, Quality::High).unwrap(),
            1_000_000
        );
        let mut state = PipelineStateFile::created(Quality::High);
        state.generation_policy = Some(crate::pipeline::generation_policy::GenerationPolicy {
            auto_retry_enabled: false,
            ..Default::default()
        });
        state.brush_training = restored;
        assert_eq!(
            verify_frozen_launch(&state, old, None, 500, Some(100)).unwrap(),
            1_000_000
        );
        assert_eq!(
            serde_json::to_value(&state.brush_training).unwrap(),
            encoded
        );
        assert!(verify_frozen_launch(&state, old, Some(2048), 500, None).is_err());
    }

    #[test]
    fn v8_actual_budget_survives_replay_and_validates_resolution_and_sparse_points() {
        use crate::pipeline::generation_policy::GenerationPolicy;
        let quality = Quality::Balanced;
        let policy = GenerationPolicy {
            version: 8,
            ..Default::default()
        };
        let mut state = PipelineStateFile::created(quality);
        state.generation_policy = Some(policy);
        let plan = policy.resolution(quality, None, 96, 64, false);
        let budget = FineSplatBudget {
            version: TIER_VERSION,
            coefficient: 0.4,
            registered_images: 30,
            effective_pixels: 184_320,
            sparse_points: 32,
            tracked_points: 32,
            observations: 960,
            mean_track_length: 30.0,
            requested_max_splats: 12_385,
            quality: Some(quality),
            training_max_resolution: Some(96),
            current: None,
        };
        let actual = policy
            .training_with_max_resolution(quality, None, &plan, 32, 32, Some(&budget), 96)
            .unwrap();
        state.brush_training.initial_resolved = Some(actual);
        state.brush_training.resolved = Some(actual);
        state.brush_training.fine_splat_budget = Some(budget);
        assert_eq!(
            verify_frozen_launch(&state, actual, None, 32, Some(32)).unwrap(),
            12_385
        );
        assert!(verify_frozen_launch(&state, actual, None, 32, Some(33)).is_err());
        state
            .brush_training
            .fine_splat_budget
            .as_mut()
            .unwrap()
            .training_max_resolution = Some(95);
        assert!(verify_frozen_launch(&state, actual, None, 32, Some(32)).is_err());
        state.brush_training.fine_splat_budget = None;
        assert!(verify_frozen_launch(&state, actual, None, 32, Some(32)).is_err());
        for quality in [Quality::Fast, Quality::Balanced, Quality::High] {
            let mut state = PipelineStateFile::created(quality);
            state.generation_policy = Some(policy);
            let actual = policy
                .panorama_training(quality, None, 1600, 32, 32)
                .unwrap();
            state.brush_training.initial_resolved = Some(actual);
            state.brush_training.resolved = Some(actual);
            assert_eq!(
                verify_frozen_launch(&state, actual, None, 32, Some(32)).unwrap(),
                actual.preset.max_splats.unwrap()
            );
            assert!(verify_frozen_launch(&state, actual, None, 33, Some(32)).is_err());
        }
    }

    #[test]
    fn saved_retry_uses_the_launch_receipt_even_if_old_observations_differ() {
        let mut state = PipelineStateFile::created(Quality::High);
        state.generation_policy = Some(Default::default());
        let budget = ordinary_budget(Quality::High, 20_000_000_000);
        let original = apply_current_budget(
            &mut state.brush_training,
            budget,
            template(),
            Some(2),
            500,
            true,
            None,
        )
        .unwrap();
        let mut retry = original;
        retry.preset.max_splats = Some(800);
        let train = &mut state.brush_training;
        train.oom_retry_used = true;
        train.oom_retry_source_count = Some(700);
        train.resolved = Some(retry);
        record_retry_limit(train, 800).unwrap();
        for started in [false, true] {
            state.generation_policy.as_mut().unwrap().version = if started { 8 } else { 9 };
            state.brush_training.oom_retry_started = started;
            assert_eq!(
                verify_frozen_launch(&state, retry, Some(2), 500, Some(100)).unwrap(),
                800
            );
            assert_eq!(state.brush_training.oom_retry_source_count, Some(700));
            assert_eq!(state.brush_training.initial_resolved, Some(original));
        }
        state
            .brush_training
            .initial_resolved
            .as_mut()
            .unwrap()
            .preset
            .refine_every += 1;
        assert!(verify_frozen_launch(&state, retry, Some(2), 500, None).is_err());
        state.brush_training.initial_resolved = Some(original);
        state
            .brush_training
            .fine_splat_budget
            .as_mut()
            .unwrap()
            .current
            .as_mut()
            .unwrap()
            .protection
            .as_mut()
            .unwrap()
            .retry_max_splats = Some(801);
        assert!(verify_frozen_launch(&state, retry, Some(2), 500, None).is_err());
    }

    #[test]
    fn disabling_protection_does_not_return_a_consumed_retry_or_discard_its_cap() {
        let budget = ordinary_budget(Quality::High, 20_000_000_000);
        let mut t = BrushTrainingCheckpoint::default();
        let initial = 600_000;
        let original =
            apply_current_budget(&mut t, budget, template(), Some(8192), initial, true, None)
                .unwrap();
        let count = Some(3_750_000);
        let retry =
            crate::pipeline::generation_policy::oom_retry_preset(original, count, initial).unwrap();
        t.oom_retry_used = true;
        t.oom_retry_started = true;
        t.oom_retry_source_count = count;
        t.resolved = Some(retry);
        record_retry_limit(&mut t, 3_000_000).unwrap();
        assert_eq!(
            verify_saved_launch_limit(&t, retry, initial, Quality::High).unwrap(),
            3_000_000
        );

        let actual =
            apply_current_budget(&mut t, budget, retry, Some(1024), initial, false, None).unwrap();
        assert_eq!(actual.preset.max_splats, Some(3_000_000));
        assert_eq!(
            verify_launch_limit(&t, actual, Some(1024), initial, Quality::High, false).unwrap(),
            3_000_000
        );
        let saved = serde_json::to_vec(&t).unwrap();
        let mut t: BrushTrainingCheckpoint = serde_json::from_slice(&saved).unwrap();
        let actual =
            apply_current_budget(&mut t, budget, actual, Some(2048), initial, true, None).unwrap();
        assert_eq!(actual.preset.max_splats, Some(1_000_000));
        let actual =
            apply_current_budget(&mut t, budget, actual, None, initial, false, None).unwrap();
        assert_eq!(actual.preset.max_splats, Some(3_000_000));
        assert!(t.oom_retry_used && t.oom_retry_started);
        assert_eq!(t.oom_retry_source_count, count);
        assert!(
            apply_current_budget(&mut t, budget, actual, None, 3_000_001, false, None).is_err()
        );
        assert_eq!(t.resolved, Some(actual));
    }

    #[test]
    fn legacy_continuation_uses_current_formula_but_respects_consumed_oom() {
        let budget = ordinary_budget(Quality::Balanced, 20_000_000);
        let mut old = template();
        old.preset.max_splats = Some(800);
        let mut t = BrushTrainingCheckpoint {
            resolved: Some(old),
            oom_retry_used: true,
            oom_retry_started: true,
            oom_retry_source_count: Some(1000),
            ..Default::default()
        };
        let actual =
            apply_current_budget(&mut t, budget, old, Some(8192), 100, true, None).unwrap();
        assert!(budget.requested_max_splats > 800);
        assert_eq!(
            actual.configured_max_splats,
            Some(budget.requested_max_splats)
        );
        assert_eq!(actual.preset.max_splats, Some(800));
        assert_eq!(t.oom_retry_source_count, Some(1000));
        assert!(t.oom_retry_used && t.oom_retry_started);
        assert_eq!(
            t.fine_splat_budget
                .unwrap()
                .current
                .unwrap()
                .protection
                .unwrap()
                .retry_max_splats,
            Some(800)
        );
        assert!(apply_current_budget(&mut t, budget, old, Some(8192), 801, true, None).is_err());
    }

    #[test]
    #[ignore = "read-only verification of an existing real ERP project; set OOOSPLAT_BUDGET_REPLAY_PROJECT"]
    fn native_current_budget_replay() {
        let project = PathBuf::from(
            std::env::var_os("OOOSPLAT_BUDGET_REPLAY_PROJECT").expect("existing ERP project"),
        );
        let state_bytes = std::fs::read(project.join("state.json")).unwrap();
        let input = BudgetInput {
            project: project.clone(),
            authority: project.join("work/colmap/authoritative"),
            dataset: project.join("work/brush/dataset"),
            has_erp: true,
            quality: Quality::Fast,
            max_resolution: 512,
            proven_opaque: true,
            external_input: false,
            memory_mib: Some(8192),
        };
        let budget = calculate_current(&input, &CancellationToken::new()).unwrap();
        let details = budget.current.unwrap();
        assert_eq!(
            (details.erp_views, details.erp_faces, details.erp_pixels),
            (122, 732, 178_634_352)
        );
        assert_eq!(
            (
                budget.sparse_points,
                budget.tracked_points,
                budget.observations
            ),
            (18_968, 18_968, 313_153)
        );
        assert_eq!(budget.requested_max_splats, 779_591);
        println!("{budget:?}");
        assert_eq!(
            std::fs::read(project.join("state.json")).unwrap(),
            state_bytes
        );
    }
}
