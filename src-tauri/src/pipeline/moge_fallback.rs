//! Changes to a frozen MoGe recipe are project-local transactions. The normal
//! candidate/Commit recovery runs first. Only an isolated worker failure can
//! create an RGB decision, and no derived data moves until that decision is durable.
use super::*;
use crate::pipeline::{
    artifacts, brush_initialization, geometry_supervision as geo, publication,
    run_observation::{Fact, FallbackReason, GeometryMode, Work},
    splat_budget::{self, FineSplatBudget},
};
use crate::reconstruction::geometry::{cancelled, invalid, GeometryConfig};
use geo::{GeometryCheckpoint, GeometryIsolation, MogeFailure};
use input_dataset::Dataset;
use tokio_util::sync::CancellationToken;

// The manifest embedded in ooo-splat.exe from the 0.9.0 Windows x64 GitHub
// release (installer SHA-256 ace5fce2ff390caaa753daacb21e64f65707a123b7271769de292e03b86c0eef).
const WINDOWS_090: &str = "e91c7b7952ede67be7ecd9fd5c85e11d9163162fee7a3d6d6b807bf74243c981";
// Sorted, compact JSON of that embedded manifest with only worker.sha256 removed.
const WINDOWS_090_LOCK: &str = "0f7287a9408617d386604c0d8701b759495d206f75a24e9eb1f7af3753616852";
const MAPS: &[&str] = &["depths", "normals", "free-space", "depth-calibration.json"];
pub(super) const WARNING: &str = "深度与法线辅助未能正常运行，本次已按普通方式完成生成。";

fn requested_mode(state: &PipelineStateFile, g: &GeometryCheckpoint) -> Result<GeometryConfig> {
    if state
        .generation_policy
        .and_then(|p| p.geometry_assistance_enabled)
        != Some(true)
    {
        return Err(invalid("Missing saved MoGe assistance request"));
    }
    let requested = geo::assistance_config(state.configuration.as_ref().and_then(|c| c.geometry))?;
    match g.alpha_channel_restricted {
        Some(true) => Ok(requested.normals_only()),
        Some(false) => Ok(requested),
        None => Err(invalid("Missing saved MoGe input mode")),
    }
}

fn valid_digest(sha: Option<&str>) -> bool {
    sha.is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn pending_recipe_identity(state: &PipelineStateFile) -> Result<String> {
    use sha2::{Digest, Sha256};
    let train = &state.brush_training;
    let bytes = serde_json::to_vec(&(
        artifacts::candidate_recipe_identity(state)?,
        &train.initial_resolved,
        train.oom_retry_used,
        train.oom_retry_started,
        train.oom_retry_source_count,
        &state.resolved_hardware,
        &state.gpu_selection,
        state.reshoot.as_ref().and_then(|r| r.recipe.as_ref()),
    ))?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

fn new_isolation(state: &PipelineStateFile, base_identity: String) -> Result<GeometryIsolation> {
    let dataset = state
        .artifact_manifests
        .entries
        .get("trainingDataset")
        .ok_or_else(|| invalid("Missing saved base manifest"))?;
    Ok(GeometryIsolation {
        archive_id: uuid::Uuid::new_v4(),
        base_identity,
        dataset_manifest_identity: dataset.artifact_identity.clone(),
        pending_recipe_identity: pending_recipe_identity(state)?,
        complete: false,
    })
}

fn matches_base(state: &PipelineStateFile, saved: &GeometryIsolation) -> bool {
    !saved.archive_id.is_nil()
        && !saved.base_identity.is_empty()
        && state.brush_training.dataset_identity.as_ref() == Some(&saved.base_identity)
        && state
            .artifact_manifests
            .entries
            .get("trainingDataset")
            .is_some_and(|m| m.artifact_identity == saved.dataset_manifest_identity)
}

fn windows_upgrade_lock(bytes: &[u8]) -> Result<bool> {
    use sha2::{Digest, Sha256};
    let mut value: serde_json::Value = serde_json::from_slice(bytes)?;
    let worker = value
        .get_mut("worker")
        .and_then(|v| v.as_object_mut())
        .and_then(|v| v.remove("sha256"));
    if !valid_digest(worker.as_ref().and_then(|v| v.as_str())) {
        return Ok(false);
    }
    value.sort_all_objects();
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(&value)?)) == WINDOWS_090_LOCK)
}

/// 0.9.0 saved the probe request in the project and emitted its qualified
/// physical name, Dawn index and job id to the process log. Brush and COLMAP
/// use different ordinal spaces, so neither index can stand in for this proof.
fn verify_previous_adapter(
    paths: &ProjectPaths,
    name: &str,
    index: u32,
    cancel: &CancellationToken,
) -> Result<()> {
    use ooo_splat_inference as inference;
    use std::io::{BufRead, BufReader};
    let log = geo::owned(&paths.project, Path::new("logs/geometry-adapter-probe.log"))?;
    for line in BufReader::new(std::fs::File::open(log)?).split(b'\n') {
        cancelled(cancel)?;
        let line = line?;
        if !line.starts_with(b"{") {
            continue;
        }
        let Ok(msg) = serde_json::from_slice::<serde_json::Value>(&line) else {
            continue;
        };
        if msg["event"] != "adapterQualified"
            || msg["version"] != inference::PROTOCOL_VERSION
            || msg["adapter"] != name
            || msg["index"] != index
        {
            continue;
        }
        let Some(id) = msg["jobId"]
            .as_str()
            .and_then(|s| uuid::Uuid::parse_str(s).ok())
        else {
            continue;
        };
        let path = geo::owned(
            &paths.project,
            &Path::new("logs/geometry-adapter-probe").join(format!("{id}.json")),
        )?;
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        let req: inference::Request = serde_json::from_slice(&bytes)?;
        if req.version == inference::PROTOCOL_VERSION
            && req.job_id == id.to_string()
            && req.resource_sha256 == WINDOWS_090
            && req.model_id == inference::MOGE2_MODEL_ID
            && req.expected_adapter.as_deref() == Some(name)
            && req.device == (inference::Device::WebGpu { index })
            && matches!(&req.model, inference::ModelRequest::Moge2 { images, .. } if images.is_empty())
        {
            return Ok(());
        }
    }
    Err(invalid(
        "Cannot verify the original WebGPU probe index and physical adapter",
    ))
}

fn upgrade_recipe_identity(
    state: &PipelineStateFile,
    qualification: &Option<geo::ProbeResult>,
    target: &str,
) -> Result<String> {
    use sha2::{Digest, Sha256};
    let bytes = serde_json::to_vec(&(pending_recipe_identity(state)?, qualification, target))?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

/// A request written before launching the old worker binds every transformed
/// raster and pinhole camera. This matters for undistorted views whose bytes
/// cannot be reconstructed from a timestamp or a source-image hash.
fn verify_frozen_inference_views(
    paths: &ProjectPaths,
    state: &PipelineStateFile,
    cancel: &CancellationToken,
) -> Result<()> {
    use ooo_splat_inference as inference;
    let g = state
        .brush_training
        .geometry
        .as_deref()
        .ok_or_else(|| invalid("Missing saved MoGe recipe"))?;
    let dataset = geo::owned(&paths.project, Path::new("work/brush/geometry/dataset"))?;
    let cache = geo::owned(&paths.project, Path::new("work/geometry-inference"))?;
    let mut evidence = cache.clone();
    if let Some(upgrade) = &g.bundle_upgrade {
        if !upgrade.isolation.complete && !evidence.try_exists()? {
            evidence = geo::owned(
                &paths.project,
                &Path::new("work/geometry-archive")
                    .join(upgrade.isolation.archive_id.to_string())
                    .join("geometry-inference"),
            )?;
        }
    }
    let images_root = dataset.join("images");
    let mut expected = None;
    let mut matched_device = false;
    if evidence.try_exists()? {
        for entry in std::fs::read_dir(&evidence)? {
            cancelled(cancel)?;
            let name = entry?.file_name();
            let Some(job) = name
                .to_str()
                .and_then(|s| s.strip_prefix("request-"))
                .and_then(|s| s.strip_suffix(".json"))
            else {
                continue;
            };
            let path = geo::owned(&evidence, Path::new(&name))?;
            let file = std::fs::File::open(path)?;
            if file.metadata()?.len() > 64 * 1024 * 1024 {
                return Err(invalid("Oversized saved MoGe request"));
            }
            let req: inference::Request = serde_json::from_reader(file)?;
            let inference::ModelRequest::Moge2 { images, normals } = req.model;
            if req.job_id != job
                || uuid::Uuid::parse_str(job).is_err()
                || req.version != inference::PROTOCOL_VERSION
                || req.model_id != inference::MOGE2_MODEL_ID
                || g.resource_sha256.as_ref() != Some(&req.resource_sha256)
                || req.input_root != images_root
                || req.output_root != cache.join("maps")
                || normals != g.effective.orientation
            {
                return Err(invalid("Saved MoGe inference request identity changed"));
            }
            if expected.is_none() {
                let model =
                    crate::reconstruction::direct_input::read_model(&dataset.join("sparse/0"))?;
                let mut all = Vec::new();
                for view in crate::reconstruction::geometry::views(&model)? {
                    let path =
                        crate::reconstruction::direct_input::image_path(&images_root, &view.name)?;
                    all.push(inference::ImageInput {
                        name: view.name,
                        camera: view.camera,
                        sha256: crate::video::panorama::fingerprint_cancellable(&path, cancel)?,
                    });
                }
                expected = Some(all);
            }
            if expected.as_ref() != Some(&images) {
                return Err(invalid("Saved MoGe training raster or camera changed"));
            }
            matched_device |= req.device == g.device && req.expected_adapter == g.expected_adapter;
        }
    }
    if expected.is_some()
        && state
            .generation_policy
            .is_some_and(|p| p.uses_registered_training_resolution())
        && !frozen_training(state)
    {
        return Err(invalid(
            "Saved MoGe request has lost its frozen training recipe",
        ));
    }
    if !matched_device
        && g.resource_sha256.as_deref() == Some(WINDOWS_090)
        && g.device == inference::Device::Cpu
        && !(g.reason.as_deref() == Some("webgpu_adapter_unconfirmed")
            && state.resolved_hardware.as_ref().is_some_and(|h| {
                h.selection_confidence
                    == crate::engines::gpu_selection::SelectionConfidence::Ordered
            }))
    {
        return Err(invalid("Missing 0.9.0 CPU inference device evidence"));
    }
    if expected.is_none() && frozen_training(state) {
        input_dataset::verify_moge_rasters(&dataset, None, cancel)?;
    }
    Ok(())
}

pub(super) fn frozen_training(state: &PipelineStateFile) -> bool {
    let t = &state.brush_training;
    t.initial_resolved.is_some()
        || t.resolved.is_some()
        || t.fine_splat_budget.is_some()
        || t.oom_retry_used
        || t.oom_retry_started
        || t.oom_retry_source_count.is_some()
}

/// 0.9.0 could fail its probe before binding the base key or freezing any
/// geometry/training recipe. Its disposable derived views can still follow
/// normal dataset recovery; a first binding must be made from verified pixels.
pub(super) fn awaiting_first_probe_binding(state: &PipelineStateFile) -> bool {
    state
        .generation_policy
        .and_then(|p| p.geometry_assistance_enabled)
        == Some(true)
        && state.brush_training.geometry.is_none()
        && state.brush_training.dataset_identity.is_none()
        && !frozen_training(state)
        && !artifacts::has_training_output(state)
}

pub(in crate::pipeline) fn protects_base(state: &PipelineStateFile) -> bool {
    if state.brush_training.geometry.as_deref().is_some_and(|g| {
        g.rgb_fallback.is_some()
            || (g.prepared.is_none()
                && (g.bundle_upgrade.is_some()
                    || g.resource_sha256.as_deref() == Some(WINDOWS_090)))
    }) {
        return true;
    }
    if state
        .generation_policy
        .and_then(|p| p.geometry_assistance_enabled)
        != Some(true)
    {
        return false;
    }
    match state.brush_training.geometry.as_deref() {
        Some(g) => g.prepared.is_none(),
        None => !awaiting_first_probe_binding(state),
    }
}

pub(super) fn verify_hardware(
    state: &PipelineStateFile,
    actual: Option<&crate::engines::gpu_selection::ResolvedHardwarePlan>,
) -> Result<()> {
    let wrong = || invalid("Saved MoGe training device does not match the selected device");
    match (state.resolved_hardware.as_ref(), actual) {
        (Some(saved), Some(now))
            if state.gpu_selection.as_ref() == Some(&saved.selection)
                && saved.selection == now.selection
                && saved.device_name == now.device_name
                && saved.device_vendor == now.device_vendor
                && saved.brush_device == now.brush_device
                && saved.colmap_gpu_index == now.colmap_gpu_index
                && saved.colmap_backend == now.colmap_backend
                && saved.brush_total_memory_mb == now.brush_total_memory_mb
                && saved.ba_backend == now.ba_backend
                && saved.selection_confidence == now.selection_confidence =>
        {
            Ok(())
        }
        // A genuinely automatic CPU-only job has no saved physical selection.
        (None, None)
            if state.gpu_selection.is_none()
                && state.brush_training.geometry.as_deref().is_none_or(|g| {
                    g.device == ooo_splat_inference::Device::Cpu
                        && g.resource_sha256.as_deref() != Some(WINDOWS_090)
                }) =>
        {
            Ok(())
        }
        _ => Err(wrong()),
    }
}

pub(super) fn authorized_rgb(state: &PipelineStateFile) -> bool {
    valid_rgb_decision(state)
        && state
            .brush_training
            .geometry
            .as_ref()
            .and_then(|g| g.rgb_fallback.as_ref())
            .is_some_and(|rgb| rgb.isolation.complete)
}

fn valid_rgb_decision(state: &PipelineStateFile) -> bool {
    let Some(g) = state.brush_training.geometry.as_deref() else {
        return false;
    };
    let Some(rgb) = &g.rgb_fallback else {
        return false;
    };
    requested_mode(state, g).is_ok_and(|mode| mode.disabled() == g.effective)
        && g.reason.as_deref() == Some(rgb.failure.kind.code())
        && !rgb.failure.detail.is_empty()
        && matches_base(state, &rgb.isolation)
        && g.prepared.is_none()
        && g.raw.is_none()
        && g.resource_manifest.is_some()
        && valid_digest(g.resource_sha256.as_deref())
        && valid_digest(g.brush_sha256.as_deref())
}

pub(super) fn check_no_output(paths: &ProjectPaths, state: &PipelineStateFile) -> Result<()> {
    let attempt = state
        .reshoot
        .as_ref()
        .and_then(|r| r.recipe.as_ref())
        .map_or(0, |r| r.training_fallbacks);
    let folder = paths
        .work
        .join("brush")
        .join(format!("collection-training-{attempt}"));
    if artifacts::has_training_output(state)
        || paths
            .work
            .join(publication::TRANSACTION_FILE_NAME)
            .try_exists()?
        || folder.join("final.ply.tmp").try_exists()?
        || folder.join("final.ply.tmp.ply").try_exists()?
    {
        return Err(invalid(
            "Cannot change geometry inputs of an existing training output or publication",
        ));
    }
    Ok(())
}

fn rgb_dataset_root(paths: &ProjectPaths, dataset: &Path) -> Result<()> {
    let base = geo::owned(&paths.project, Path::new("work/brush/dataset"))?;
    brush_initialization::check_dataset_boundary(&paths.project, dataset)?;
    if base != dataset {
        return Err(invalid("RGB fallback must use its original base dataset"));
    }
    for entry in MAPS {
        if geo::owned(&base, Path::new(entry))?.try_exists()? {
            return Err(invalid("Unexpected geometry maps in RGB training dataset"));
        }
    }
    Ok(())
}

pub(super) async fn verify_rgb_launch(
    paths: &ProjectPaths,
    state: &PipelineStateFile,
    dataset: &Path,
    cancel: &CancellationToken,
) -> Result<()> {
    if !authorized_rgb(state) {
        return Err(invalid("Invalid saved MoGe RGB fallback"));
    }
    verify_base(paths, state, dataset, cancel).await?;
    let g = state.brush_training.geometry.as_ref().expect("validated");
    if g.cli()
        .is_none_or(|config| config.cli_args() != ["--geometry-supervision", "off"])
    {
        return Err(invalid(
            "RGB dataset or Brush geometry-off arguments changed",
        ));
    }
    Ok(())
}

async fn verify_base(
    paths: &ProjectPaths,
    state: &PipelineStateFile,
    dataset: &Path,
    cancel: &CancellationToken,
) -> Result<String> {
    rgb_dataset_root(paths, dataset)?;
    let id = read_training_dataset_identity(dataset).await?;
    let pre_probe = state.brush_training.geometry.is_none() && !frozen_training(state);
    if state
        .brush_training
        .dataset_identity
        .as_ref()
        .map_or(!pre_probe, |saved| saved != &id)
    {
        return Err(invalid("Saved geometry base identity changed"));
    }
    let (mut paths, state, token) = (paths.clone(), state.clone(), cancel.clone());
    // Brush passes per-attempt paths at launch. The manifests describe the original root.
    paths.brush = paths.work.join("brush");
    geo::blocking(move || {
        artifacts::verify_moge_transition_base(&paths, &state, &token)?;
        input_dataset::verify_moge_base_pixels(&paths, &token)
    })
    .await?;
    Ok(id)
}

/// Replaying after a rename sees an absent source. Both names present means a
/// new or conflicting result appeared and must be inspected before proceeding.
async fn isolate(
    project: &Path,
    isolation: &GeometryIsolation,
    rgb: bool,
    cancel: &CancellationToken,
) -> Result<()> {
    cancelled(cancel)?;
    if isolation.archive_id.is_nil() {
        return Err(invalid("Invalid geometry archive identity"));
    }
    let archive = PathBuf::from("work/geometry-archive").join(isolation.archive_id.to_string());
    let root = geo::owned(project, &archive)?;
    tokio::fs::create_dir_all(&root).await?;
    let mut entries = vec![
        PathBuf::from("work/geometry-inference"),
        PathBuf::from("work/geometry-compute"),
    ];
    if rgb {
        entries.extend(
            ["work/brush/geometry", "work/geometry-training-preparation"].map(PathBuf::from),
        );
    } else {
        entries.extend(
            MAPS.iter()
                .map(|name| Path::new("work/brush/geometry/dataset").join(name)),
        );
    }
    for relative in entries {
        cancelled(cancel)?;
        let source = geo::owned(project, &relative)?;
        let target = geo::owned(
            project,
            &archive.join(relative.file_name().expect("fixed path")),
        )?;
        if source.try_exists()? {
            if target.try_exists()? {
                return Err(invalid("Geometry archive destination already exists"));
            }
            rename_initialization_entry(&source, &target, cancel).await?;
        }
    }
    cancelled(cancel)
}

async fn measure(
    dataset: &Dataset,
    quality: Quality,
    edge: u32,
    cancel: &CancellationToken,
) -> Result<Option<FineSplatBudget>> {
    if dataset.has_erp {
        return Ok(None);
    }
    let (root, token) = (dataset.path.clone(), cancel.clone());
    geo::blocking(move || {
        splat_budget::calculate_for_quality(
            &root.join("sparse/0"),
            &root.join("images"),
            quality,
            edge,
            &token,
        )
    })
    .await
    .map(Some)
}

/// Reproduce the frozen geometry recipe using its own configuration, device
/// memory and measurements. Change only fields derived from the training views.
async fn adapt_budget(
    state: &mut PipelineStateFile,
    base: &Dataset,
    source: Option<(&Dataset, u64, u64)>,
    rgb: bool,
    cancel: &CancellationToken,
    context: Option<(&ProjectPaths, &Path)>,
) -> Result<()> {
    let policy = state
        .generation_policy
        .ok_or_else(|| invalid("Missing saved generation policy"))?
        .validate()?;
    let train = &state.brush_training;
    if train.initial_resolved.is_none()
        && train.resolved.is_none()
        && train.fine_splat_budget.is_none()
        && !train.oom_retry_used
        && !train.oom_retry_started
        && train.oom_retry_source_count.is_none()
    {
        return Ok(());
    }
    let stale = || invalid("Cannot reproduce the saved geometry training recipe");
    let plan = state.resolution_plan.ok_or_else(stale)?;
    let original = train.initial_resolved.ok_or_else(stale)?;
    let current = train.resolved.ok_or_else(stale)?;
    let (derived, sparse, initial) = source.ok_or_else(stale)?;
    if state.configuration.is_none() || derived.has_erp != base.has_erp {
        return Err(stale());
    }
    let quality = state.preset;
    if let Some(saved) = train.fine_splat_budget.filter(|b| b.current.is_some()) {
        let (paths, authority) = context.ok_or_else(stale)?;
        let protection = saved.current.and_then(|d| d.protection).ok_or_else(stale)?;
        let old_edge = original.preset.max_resolution;
        let memory = protection.memory_mib;
        let input = |dataset: &Dataset, edge| splat_budget::BudgetInput {
            project: paths.project.clone(),
            authority: authority.to_owned(),
            dataset: dataset.path.clone(),
            has_erp: dataset.has_erp,
            quality,
            max_resolution: edge,
            proven_opaque: state.actual_transparency == Some(false),
            external_input: state
                .inputs
                .as_ref()
                .is_some_and(|i| i.imported_reconstruction),
            memory_mib: memory,
        };
        let old_input = input(derived, old_edge);
        let token = cancel.clone();
        let measured =
            geo::blocking(move || splat_budget::calculate_current(&old_input, &token)).await?;
        if saved.sparse_points != sparse
            || !saved.matches_measurement(measured, quality, old_edge)?
            || protection.initial_points != initial
            || original.configured_max_splats != Some(saved.requested_max_splats)
            || original.preset.max_splats
                != Some(
                    saved
                        .requested_max_splats
                        .min(protection.hardware_cap.unwrap_or(u32::MAX))
                        .max(initial as u32),
                )
            || splat_budget::verify_saved_launch_limit(train, current, initial, quality)?
                != protection.effective_max_splats
            || (!train.oom_retry_used && protection.retry_max_splats.is_some())
            || (train.oom_retry_used
                && train.oom_retry_source_count.is_some()
                && protection.retry_max_splats.is_none())
        {
            return Err(stale());
        }
        let mut expected = original;
        expected.preset.max_splats = Some(protection.effective_max_splats);
        if current != expected
            || (!train.oom_retry_used
                && (train.oom_retry_started || train.oom_retry_source_count.is_some()))
        {
            return Err(stale());
        }
        if rgb {
            let edge = if policy.uses_registered_training_resolution() {
                policy.collection_training_max_resolution(
                    quality,
                    &plan,
                    base.registered_dimensions,
                )?
            } else {
                old_edge
            };
            let new_input = input(base, edge);
            let token = cancel.clone();
            let budget =
                geo::blocking(move || splat_budget::calculate_current(&new_input, &token)).await?;
            let mut template = original;
            template.preset.max_resolution = edge;
            let protection_enabled = splat_budget::memory_protection_enabled(state);
            splat_budget::apply_current_budget(
                &mut state.brush_training,
                budget,
                template,
                memory,
                initial,
                protection_enabled,
            )?;
        }
        return Ok(());
    }
    let old_edge =
        policy.collection_training_max_resolution(quality, &plan, derived.registered_dimensions)?;
    let registered = policy.uses_registered_training_resolution();
    let budget_dataset = if registered { derived } else { base };
    let old_budget = if policy.requires_pixel_budget(quality) {
        measure(budget_dataset, quality, old_edge, cancel).await?
    } else {
        None
    };
    match (train.fine_splat_budget, old_budget) {
        (Some(saved), Some(actual)) if saved.matches_measurement(actual, quality, old_edge)? => {}
        (None, None) => {}
        _ => return Err(stale()),
    }
    let recipe = |edge, budget: Option<&FineSplatBudget>| {
        let memory = original.detected_total_memory_mb;
        if derived.has_erp {
            policy.panorama_training(quality, memory, edge, sparse, initial)
        } else {
            policy
                .training_with_max_resolution(quality, memory, &plan, sparse, initial, budget, edge)
        }
    };
    if original != recipe(old_edge, old_budget.as_ref())? {
        return Err(stale());
    }
    let expected = if train.oom_retry_used {
        if !policy.auto_retry_enabled {
            return Err(stale());
        }
        let retry = crate::pipeline::generation_policy::oom_retry_preset(
            original,
            train.oom_retry_source_count,
            initial,
        );
        // The ordinary pixel ceiling may already be below the spent retry cap.
        if train
            .geometry
            .as_ref()
            .is_some_and(|g| g.rgb_fallback.is_some())
            && train
                .oom_retry_source_count
                .and_then(|v| u32::try_from(v).ok())
                .is_some_and(|n| {
                    original.preset.max_splats.is_some_and(|cap| {
                        u64::from(cap) <= u64::from(n) * 4 / 5 && u64::from(cap) >= initial
                    })
                })
        {
            original
        } else {
            retry.ok_or_else(stale)?
        }
    } else {
        if train.oom_retry_started || train.oom_retry_source_count.is_some() {
            return Err(stale());
        }
        original
    };
    if current != expected {
        return Err(stale());
    }
    if rgb && registered {
        let edge = policy.collection_training_max_resolution(
            quality,
            &plan,
            base.registered_dimensions,
        )?;
        let budget = measure(base, quality, edge, cancel).await?;
        let normal = recipe(edge, budget.as_ref())?;
        let mut actual = normal;
        if train.oom_retry_used {
            let cap = current
                .preset
                .max_splats
                .ok_or_else(stale)?
                .min(normal.preset.max_splats.ok_or_else(stale)?);
            if u64::from(cap) < initial {
                return Err(stale());
            }
            actual.preset.max_splats = Some(cap);
        }
        state.brush_training.fine_splat_budget = budget;
        state.brush_training.initial_resolved = Some(normal);
        state.brush_training.resolved = Some(actual);
    }
    Ok(())
}

impl PipelineRunner {
    /// Check the persisted recipe before a normalizer can invalidate its
    /// evidence or the shared training loop can fill in a missing field.
    pub(super) async fn verify_moge_resume(
        &self,
        manager: &ProjectManager,
        paths: &ProjectPaths,
        state: &mut PipelineStateFile,
    ) -> Result<String> {
        let token = self.process_manager.child_token();
        cancelled(&token)?;
        verify_hardware(state, self.resolved_hardware().as_ref())?;
        let id = verify_base(paths, state, &paths.brush.join("dataset"), &token).await?;
        let inputs = state
            .inputs
            .as_ref()
            .ok_or_else(|| invalid("Missing saved MoGe inputs"))?;
        let g = state.brush_training.geometry.as_deref();
        if let Some(g) = g {
            let (root, original, cancel) = (paths.clone(), state.clone(), token.clone());
            let alpha = geo::blocking(move || {
                super::inputs_runner::collection_has_alpha_channel(&root, &original, &cancel)
            })
            .await?;
            let requested = requested_mode(state, g)?;
            let mode = if g.rgb_fallback.is_some() {
                requested.disabled()
            } else {
                requested
            };
            if g.alpha_channel_restricted != Some(alpha)
                || mode != g.effective
                || g.resource_manifest.is_none()
                || !valid_digest(g.resource_sha256.as_deref())
                || g.brush_sha256.as_deref()
                    != Some(geo::hash(&self.engines.brush, &token).await?.as_str())
            {
                return Err(invalid(
                    "Saved MoGe input mode or resource identity changed",
                ));
            }
            if let Some(name) = &g.expected_adapter {
                if !matches!(g.device, ooo_splat_inference::Device::WebGpu { .. })
                    || !state
                        .resolved_hardware
                        .as_ref()
                        .is_some_and(|h| h.device_name == *name)
                {
                    return Err(invalid("Saved MoGe adapter changed"));
                }
            }
            if let Some(rgb) = &g.rgb_fallback {
                if rgb.isolation.base_identity != id
                    || !valid_rgb_decision(state)
                    || (!rgb.isolation.complete
                        && pending_recipe_identity(state)? != rgb.isolation.pending_recipe_identity)
                {
                    return Err(invalid("Invalid saved MoGe RGB switch"));
                }
            }
            if let Some(upgrade) = &g.bundle_upgrade {
                if !upgrade.isolation.complete
                    && (!matches_base(state, &upgrade.isolation)
                        || upgrade_recipe_identity(state, &upgrade.qualification, &upgrade.to)?
                            != upgrade.isolation.pending_recipe_identity)
                {
                    return Err(invalid(
                        "Pending MoGe upgrade recipe or input evidence changed",
                    ));
                }
            }
        }
        let mut authority = paths.colmap.join("authoritative");
        if let Some(gps) = state.gps.as_ref().filter(|g| g.status == "complete") {
            authority = paths.colmap.join("gps-v1/model");
            if Some(super::gps_runner::model_identity(&authority)?) != gps.output_identity {
                return Err(invalid("Saved GPS reconstruction identity changed"));
            }
        }
        let names: Vec<_> = inputs
            .sources
            .iter()
            .flat_map(|s| s.names.iter().cloned())
            .collect();
        // Panorama preparation records are used only when building a new cache.
        let base = Box::pin(self.prepare_input_dataset(
            paths,
            &authority,
            state.preset,
            &[],
            &names,
            None,
            input_dataset::DatasetReuse::Frozen,
        ))
        .await?;
        let derived;
        let source = if frozen_training(state) {
            let g = g.ok_or_else(|| invalid("Missing frozen MoGe training recipe"))?;
            let training = if g.rgb_fallback.is_some() {
                &base
            } else {
                let mut views = paths.clone();
                views.brush = paths.brush.join("geometry");
                views.work = paths.work.join("geometry-training-preparation");
                let native =
                    crate::reconstruction::direct_input::read_model(&base.path.join("sparse/0"))?
                        .cameras
                        .iter()
                        .all(|c| matches!(c.model_id, 0 | 1));
                derived = Box::pin(self.prepare_input_dataset(
                    &views,
                    &authority,
                    state.preset,
                    &[],
                    &names,
                    Some(native),
                    input_dataset::DatasetReuse::Frozen,
                ))
                .await?;
                &derived
            };
            let sparse = ReconstructionValidator::validate_with_input_images(
                names.len() as u64,
                &authority,
            )?
            .points_3d;
            let initial = Self::saved_moge_initial_count(paths, state, sparse, &token).await?;
            Some((training, sparse, initial))
        } else {
            None
        };
        adapt_budget(
            &mut state.clone(),
            &base,
            source,
            false,
            &token,
            Some((paths, &authority)),
        )
        .await?;
        if g.is_some_and(|g| g.active() && g.prepared.is_none()) {
            let (paths, original, cancel) = (paths.clone(), state.clone(), token.clone());
            geo::blocking(move || verify_frozen_inference_views(&paths, &original, &cancel))
                .await?;
        }
        if g.is_some_and(|g| {
            g.active() && g.prepared.is_none() && g.resource_sha256.as_deref() == Some(WINDOWS_090)
        }) {
            if let Some(failure) =
                Box::pin(self.upgrade_moge_bundle(manager, paths, state, &base)).await?
            {
                Box::pin(self.disable_moge(manager, paths, state, &base, source, failure)).await?;
            }
        }
        Ok(id)
    }

    pub(super) async fn saved_moge_initial_count(
        paths: &ProjectPaths,
        state: &PipelineStateFile,
        sparse: u64,
        token: &CancellationToken,
    ) -> Result<u64> {
        let inputs = state
            .inputs
            .as_ref()
            .ok_or_else(|| invalid("Missing saved MoGe inputs"))?;
        let plan = inputs
            .execution_plan
            .as_ref()
            .ok_or_else(|| invalid("Missing saved initialization plan"))?;
        use crate::pipeline::execution_plan::ExecutionPlan;
        let recipe = state.reshoot.as_ref().and_then(|r| r.recipe.as_ref());
        let expected_plan = match (&state.reshoot, recipe, &plan.source_model) {
            (Some(_), Some(recipe), Some(model)) => ExecutionPlan::reshoot(recipe, model.clone()),
            (None, None, Some(model)) if inputs.imported_reconstruction => {
                ExecutionPlan::imported(model.clone())
            }
            (None, None, None) => ExecutionPlan::normal(),
            _ => {
                return Err(invalid(
                    "Saved MoGe training initialization plan is incomplete",
                ))
            }
        };
        if *plan != expected_plan {
            return Err(invalid("Saved MoGe training initialization plan changed"));
        }
        let seed = plan.gaussian_seed();
        let initial = if let Some((relative, expected, frame)) = seed {
            let source = geo::owned(&paths.work, relative)?;
            let (info, sh, hash) = super::reshoot_runner::validate_ply(&source, token).await?;
            let recipe = recipe.ok_or_else(|| invalid("Missing saved initialization recipe"))?;
            if hash != expected
                || recipe.init_sha256.as_deref() != Some(expected)
                || recipe.init_georeference.as_deref() != Some(frame)
                || inputs
                    .init_sh_degree
                    .map_or(frozen_training(state), |saved| saved != sh)
            {
                return Err(invalid("Saved MoGe initialization changed"));
            }
            info.splat_count
        } else {
            if inputs.init_sh_degree.is_some() {
                return Err(invalid("Saved sparse initialization changed"));
            }
            sparse
        };
        Ok(initial)
    }

    pub(super) async fn disable_moge(
        &self,
        manager: &ProjectManager,
        paths: &ProjectPaths,
        state: &mut PipelineStateFile,
        base: &Dataset,
        source: Option<(&Dataset, u64, u64)>,
        failure: MogeFailure,
    ) -> Result<()> {
        let cause = failure.detail.clone();
        geo::log(&paths.logs.join("geometry.log"), &cause);
        let transition = Box::pin(async {
            let token = self.process_manager.child_token();
            cancelled(&token)?;
            check_no_output(paths, state)?;
            let g = state
                .brush_training
                .geometry
                .as_deref()
                .ok_or_else(|| invalid("Missing MoGe recipe"))?;
            if requested_mode(state, g)? != g.effective
                || !g.active()
                || g.prepared.is_some()
                || g.rgb_fallback.is_some()
                || !valid_digest(g.resource_sha256.as_deref())
                || geo::hash(&self.engines.brush, &token).await?
                    != g.brush_sha256.as_deref().unwrap_or_default()
            {
                return Err(invalid("Cannot isolate the saved geometry recipe"));
            }
            verify_hardware(state, self.resolved_hardware().as_ref())?;
            let id = verify_base(paths, state, &base.path, &token).await?;
            if !frozen_training(state) {
                // A probe can fail before the training preset has been
                // frozen. An already selected warm seed is still immutable.
                Self::saved_moge_initial_count(paths, state, 0, &token).await?;
            }
            let mut next = state.clone();
            let authority = if state.gps.as_ref().is_some_and(|g| g.status == "complete") {
                paths.colmap.join("gps-v1/model")
            } else {
                paths.colmap.join("authoritative")
            };
            adapt_budget(
                &mut next,
                base,
                source,
                true,
                &token,
                Some((paths, &authority)),
            )
            .await?;
            let g = next.brush_training.geometry.as_mut().expect("validated");
            g.effective = g.effective.disabled();
            let previous = g.reason.replace(failure.kind.code().into());
            let isolation = new_isolation(&next, id)?;
            next.brush_training
                .geometry
                .as_mut()
                .expect("validated")
                .rgb_fallback = Some(geo::RgbFallback {
                previous_reason: previous,
                failure,
                isolation,
            });
            cancelled(&token)?;
            manager
                .write_state_for_training(&paths.state, &next)
                .await?;
            *state = next;
            Box::pin(self.resume_rgb_fallback(manager, paths, state, base)).await
        })
        .await;
        transition.map_err(|error| match error {
            SplatError::Cancelled => error,
            other => SplatError::Diagnostic {
                source: Box::new(other),
                detail: format!("previous_attempt_context_only=true\n{cause}"),
            },
        })
    }

    pub(super) async fn resume_rgb_fallback(
        &self,
        manager: &ProjectManager,
        paths: &ProjectPaths,
        state: &mut PipelineStateFile,
        base: &Dataset,
    ) -> Result<()> {
        let token = self.process_manager.child_token();
        let g = state
            .brush_training
            .geometry
            .as_ref()
            .ok_or_else(|| invalid("Missing geometry checkpoint"))?;
        let rgb = g
            .rgb_fallback
            .as_ref()
            .ok_or_else(|| invalid("Missing saved MoGe failure"))?;
        if !rgb.isolation.complete {
            check_no_output(paths, state)?;
            let id = verify_base(paths, state, &base.path, &token).await?;
            let mut next = state.clone();
            next.brush_training
                .geometry
                .as_mut()
                .unwrap()
                .rgb_fallback
                .as_mut()
                .unwrap()
                .isolation
                .complete = true;
            if id != rgb.isolation.base_identity
                || !authorized_rgb(&next)
                || pending_recipe_identity(state)? != rgb.isolation.pending_recipe_identity
            {
                return Err(invalid("Invalid pending MoGe RGB switch"));
            }
            isolate(&paths.project, &rgb.isolation, true, &token).await?;
            manager
                .write_state_for_training(&paths.state, &next)
                .await?;
            *state = next;
        }
        verify_rgb_launch(paths, state, &base.path, &token).await?;
        let g = state.brush_training.geometry.as_ref().unwrap();
        self.process_manager
            .observe_fact(Fact::Mode(GeometryMode::Off, g.alpha_channel_restricted));
        if let Some(reason) = g.reason.as_deref().and_then(FallbackReason::from_code) {
            self.process_manager
                .observe_fact(Fact::Fallback(Work::Inference, reason));
        }
        Ok(())
    }
}

impl PipelineRunner {
    /// Candidate/Commit recovery precedes this check. With a different pack an
    /// invalid complete result cannot be normalized into a fresh training job.
    pub(super) async fn check_saved_moge_output(
        &self,
        paths: &ProjectPaths,
        state: &PipelineStateFile,
    ) -> Result<()> {
        let Some(g) = state
            .brush_training
            .geometry
            .as_deref()
            .filter(|g| g.active())
        else {
            return Ok(());
        };
        // Complete geometry is independently content-verified and can be
        // published or reused without an installed inference pack.
        let current = geo::local_manifest(&self.engines.brush);
        let token = self.process_manager.child_token();
        if let Some(current) = current.as_ref() {
            if current.try_exists()?
                && g.resource_sha256.as_deref() == Some(&geo::hash(current, &token).await?)
            {
                if g.prepared.is_none() {
                    let resources =
                        geo::read_resource_manifest(current).map_err(geo::inference_error)?;
                    if g.brush_sha256.as_deref() != Some(resources.brush_sha256.as_str()) {
                        return Err(invalid("Saved MoGe resource pack and Brush do not match"));
                    }
                }
                return Ok(());
            }
        }
        check_no_output(paths, state)?;
        if let Some(saved) = &g.prepared {
            saved
                .verify_async(
                    &paths.project,
                    g.effective,
                    &token,
                    state
                        .generation_policy
                        .is_some_and(|p| p.uses_registered_training_resolution()),
                )
                .await?;
        } else {
            let current = current.ok_or_else(|| {
                invalid("Missing installed geometry pack for incomplete training")
            })?;
            if !cfg!(windows)
                || g.resource_sha256.as_deref() != Some(WINDOWS_090)
                || !self.verified_upgrade_manifest(&current).await?
            {
                return Err(invalid(
                    "Incomplete geometry cache has an unrecognized release identity",
                ));
            }
        }
        Ok(())
    }

    async fn verified_upgrade_manifest(&self, manifest: &Path) -> Result<bool> {
        let bytes = tokio::fs::read(manifest).await?;
        Ok(geo::bundled_resources(&self.engines.brush)
            && geo::release_manifest_matches(&bytes)
            && windows_upgrade_lock(&bytes)?)
    }

    async fn upgrade_moge_bundle(
        &self,
        manager: &ProjectManager,
        paths: &ProjectPaths,
        state: &mut PipelineStateFile,
        base: &Dataset,
    ) -> Result<Option<MogeFailure>> {
        let g = state
            .brush_training
            .geometry
            .as_deref()
            .ok_or_else(|| invalid("Missing saved geometry recipe"))?;
        let current = geo::local_manifest(&self.engines.brush)
            .ok_or_else(|| invalid("Missing installed geometry pack for migration"))?;
        let token = self.process_manager.child_token();
        let current = current.canonicalize()?;
        let to = geo::hash(&current, &token).await?;
        if g.resource_sha256.as_ref() == Some(&to) {
            return Ok(None);
        }
        let wrong = || invalid("Cannot verify the original 0.9.0 geometry pack, device and recipe");
        if !cfg!(windows)
            || g.resource_sha256.as_deref() != Some(WINDOWS_090)
            || !self.verified_upgrade_manifest(&current).await?
            || g.resource_manifest.is_none()
            || requested_mode(state, g)? != g.effective
            || g.rgb_fallback.is_some()
        {
            return Err(wrong());
        }
        check_no_output(paths, state)?;
        let resources = geo::read_resource_manifest(&current).map_err(geo::inference_error)?;
        let brush = geo::hash(&self.engines.brush, &token).await?;
        if !resources.bundled
            || !resources
                .webgpu
                .as_ref()
                .is_some_and(|p| p.auto_bind && p.dawn_backend.as_deref() == Some("D3D12"))
            || brush != resources.brush_sha256
            || g.brush_sha256.as_ref() != Some(&brush)
            || !brush::pinned_sha256(&brush)
        {
            return Err(wrong());
        }
        let saved_hw = state.resolved_hardware.as_ref().ok_or_else(wrong)?;
        verify_hardware(state, self.resolved_hardware().as_ref())?;
        let gpu = match g.device {
            ooo_splat_inference::Device::WebGpu { index }
                if g.expected_adapter.as_ref() == Some(&saved_hw.device_name)
                    && index < geo::PROBE_ADAPTER_LIMIT
                    && g.reason.is_none()
                    && saved_hw.selection_confidence
                        != crate::engines::gpu_selection::SelectionConfidence::Ordered =>
            {
                Some((saved_hw.device_name.clone(), index))
            }
            ooo_splat_inference::Device::Cpu
                if g.expected_adapter.is_none()
                    && matches!(
                        g.reason.as_deref(),
                        Some(
                            "webgpu_adapter_unconfirmed"
                                | "webgpu_adapter_unavailable"
                                | "webgpu_no_gpu_compute"
                                | "webgpu_unsupported_operator"
                        )
                    ) =>
            {
                None
            }
            _ => return Err(wrong()),
        };
        if let Some((name, index)) = gpu.clone() {
            let (paths, cancel) = (paths.clone(), token.clone());
            geo::blocking(move || verify_previous_adapter(&paths, &name, index, &cancel)).await?;
        }
        geo::verify_pack(&current, &to, &token).await?;
        let base_identity = verify_base(paths, state, &base.path, &token).await?;
        let mut next = state.clone();
        let (isolation, qualification) = if let Some(upgrade) = &g.bundle_upgrade {
            if upgrade.from != WINDOWS_090
                || upgrade.to != to
                || upgrade.isolation.complete
                || upgrade.isolation.base_identity != base_identity
                || !matches_base(state, &upgrade.isolation)
                || upgrade_recipe_identity(state, &upgrade.qualification, &to)?
                    != upgrade.isolation.pending_recipe_identity
            {
                return Err(wrong());
            }
            (upgrade.isolation.clone(), upgrade.qualification.clone())
        } else {
            let qualification = if let Some((name, index)) = &gpu {
                // The Dawn ordinal belongs to the probe, independently of the
                // Brush/COLMAP ordinals. Never search for a replacement card.
                Some(
                    geo::qualify_saved_adapter(
                        &current,
                        &resources,
                        name,
                        *index,
                        &self.process_manager,
                        &paths.logs,
                    )
                    .await?,
                )
            } else {
                None
            };
            let mut isolation = new_isolation(state, base_identity)?;
            isolation.pending_recipe_identity =
                upgrade_recipe_identity(state, &qualification, &to)?;
            next.brush_training
                .geometry
                .as_mut()
                .unwrap()
                .bundle_upgrade = Some(geo::BundleUpgrade {
                from: WINDOWS_090.into(),
                to: to.clone(),
                isolation: isolation.clone(),
                qualification: qualification.clone(),
            });
            cancelled(&token)?;
            manager
                .write_state_for_training(&paths.state, &next)
                .await?;
            *state = next;
            (isolation, qualification)
        };
        if !match (&gpu, &qualification) {
            (None, None) => true,
            (Some((_, expected)), Some(geo::ProbeResult::Qualified(index))) => expected == index,
            (Some(_), Some(geo::ProbeResult::Cpu(_) | geo::ProbeResult::Isolated(_))) => true,
            _ => false,
        } {
            return Err(wrong());
        }
        isolate(&paths.project, &isolation, false, &token).await?;
        let mut next = state.clone();
        let g = next.brush_training.geometry.as_mut().unwrap();
        let mut failure = None;
        if let Some(decision) = qualification {
            match decision {
                geo::ProbeResult::Qualified(index) => {
                    g.device = ooo_splat_inference::Device::WebGpu { index }
                }
                geo::ProbeResult::Cpu(reason) => {
                    g.device = ooo_splat_inference::Device::Cpu;
                    g.expected_adapter = None;
                    g.reason = Some(reason);
                }
                geo::ProbeResult::Isolated(cause) => failure = Some(cause),
            }
        }
        g.resource_manifest = Some(current);
        g.resource_sha256 = Some(to);
        g.bundle_upgrade.as_mut().unwrap().isolation.complete = true;
        cancelled(&token)?;
        // A failed qualification has no new device binding. The caller writes
        // the RGB decision and the migration together before touching more data.
        if failure.is_none() {
            manager
                .write_state_for_training(&paths.state, &next)
                .await?;
        }
        *state = next;
        Ok(failure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn official_windows_090_lock_allows_only_a_different_worker_hash() {
        let old = include_bytes!("../../../tests/fixtures/moge/windows-0.9.0-resources.json");
        assert_eq!(format!("{:x}", Sha256::digest(old)), WINDOWS_090);
        assert!(windows_upgrade_lock(old).unwrap());
        let mut value: serde_json::Value = serde_json::from_slice(old).unwrap();
        value["worker"]["sha256"] = "a".repeat(64).into();
        assert!(windows_upgrade_lock(&serde_json::to_vec(&value).unwrap()).unwrap());
        for pointer in [
            "/worker/path",
            "/brushSha256",
            "/runtime/sha256",
            "/runtimeVersion",
            "/runtimeLibraries/0/sha256",
            "/webgpu/plugin/sha256",
            "/webgpu/autoBind",
            "/webgpu/dawnBackend",
            "/models/moge2-vitb-normal/graphs/geometry/sha256",
            "/architecture",
            "/geometryComputeProtocol",
            "/worker/sha256",
        ] {
            let mut changed = value.clone();
            *changed.pointer_mut(pointer).unwrap() = "changed".into();
            assert!(
                !windows_upgrade_lock(&serde_json::to_vec(&changed).unwrap()).unwrap(),
                "{pointer}"
            );
        }
    }

    #[tokio::test]
    async fn moge_v3_rgb_fallback_revalidates_historical_cap_then_uses_saved_switch() {
        use crate::pipeline::generation_policy::{GenerationPolicy, RegisteredTrainingDimensions};
        let temp = tempfile::tempdir().unwrap();
        let (paths, authority) =
            super::super::legacy_work_order::tests::retained_dataset(temp.path());
        let views = |edge| {
            let mut data: Dataset = serde_json::from_value(serde_json::json!({
                "path":paths.brush.join("dataset"), "has_erp":false, "max_edge":edge,
                "reference":"normal.png"
            }))
            .unwrap();
            data.registered_dimensions = RegisteredTrainingDimensions {
                ordinary_max_edge: Some(edge),
                erp_max_edge: None,
            };
            data
        };
        let (base, derived) = (views(32), views(64));
        let quality = Quality::Fast;
        let policy = GenerationPolicy {
            auto_retry_enabled: false,
            ..Default::default()
        }
        .for_new_task();
        let memory = Some(2);
        let plan = policy.resolution(quality, memory, 64, 48, false);
        let token = CancellationToken::new();
        let budget = splat_budget::calculate_current(
            &splat_budget::BudgetInput {
                project: paths.project.clone(),
                authority: authority.clone(),
                dataset: derived.path.clone(),
                has_erp: false,
                quality,
                max_resolution: 64,
                proven_opaque: false,
                external_input: true,
                memory_mib: memory,
            },
            &token,
        )
        .unwrap();
        assert!(budget.requested_max_splats > 976);
        let initial = 10;
        let template = policy
            .training_with_max_resolution(quality, memory, &plan, 1, initial, Some(&budget), 64)
            .unwrap();
        for spent_retry in [false, true] {
            let mut state = PipelineStateFile::created(quality);
            state.configuration = Some((*crate::presets::pipeline_optimization_config()).clone());
            state.generation_policy = Some(policy);
            state.resolution_plan = Some(plan);
            // Reproduce the old unconditional v3 cap although this task's
            // saved switch is disabled.
            let original = splat_budget::apply_current_budget(
                &mut state.brush_training,
                budget,
                template,
                memory,
                initial,
                true,
            )
            .unwrap();
            assert_eq!(original.preset.max_splats, Some(976));
            if spent_retry {
                let retry = crate::pipeline::generation_policy::oom_retry_preset(
                    original,
                    Some(1000),
                    initial,
                )
                .unwrap();
                let train = &mut state.brush_training;
                train.oom_retry_used = true;
                train.oom_retry_started = true;
                train.oom_retry_source_count = Some(1000);
                train.resolved = Some(retry);
                splat_budget::record_retry_limit(train, 800).unwrap();
            }
            let before = state.brush_training.clone();
            adapt_budget(
                &mut state,
                &base,
                Some((&derived, 1, initial)),
                false,
                &token,
                Some((&paths, &authority)),
            )
            .await
            .unwrap();
            assert_eq!(state.brush_training, before);
            adapt_budget(
                &mut state,
                &base,
                Some((&derived, 1, initial)),
                true,
                &token,
                Some((&paths, &authority)),
            )
            .await
            .unwrap();

            let train = state.brush_training;
            let actual = train.resolved.unwrap();
            let new_budget = train.fine_splat_budget.unwrap();
            let evidence = new_budget.current.unwrap().protection.unwrap();
            assert_eq!(actual.preset.max_resolution, 32);
            assert_eq!(actual.preset.total_steps, original.preset.total_steps);
            assert_eq!(actual.profile, original.profile);
            assert!(new_budget.requested_max_splats > 976);
            let expected = if spent_retry {
                800
            } else {
                new_budget.requested_max_splats
            };
            assert_eq!(actual.preset.max_splats, Some(expected));
            assert_eq!(evidence.hardware_cap, None);
            assert_eq!(evidence.retry_max_splats, spent_retry.then_some(800));
            assert_eq!(evidence.effective_max_splats, expected);
            assert_eq!(train.oom_retry_used, spent_retry);
            assert_eq!(train.oom_retry_started, spent_retry);
            assert_eq!(train.oom_retry_source_count, spent_retry.then_some(1000));
            assert_eq!(
                splat_budget::verify_launch_limit(&train, actual, memory, initial, quality, false)
                    .unwrap(),
                expected
            );
        }
    }

    #[tokio::test]
    async fn moge_recomputes_only_raster_budget_and_keeps_the_spent_oom_cap() {
        use crate::pipeline::generation_policy::{GenerationPolicy, RegisteredTrainingDimensions};
        use crate::reconstruction::direct_input;
        let temp = tempfile::tempdir().unwrap();
        let input = direct_input::tests::fixture(temp.path(), false);
        let model = direct_input::read_model(&input.model).unwrap();
        model.write(&temp.path().join("sparse/0")).unwrap();
        let views = |edge| {
            let mut data: Dataset = serde_json::from_value(serde_json::json!({
                "path":temp.path(), "has_erp": false, "max_edge":64, "reference":"normal.png"
            }))
            .unwrap();
            data.registered_dimensions = RegisteredTrainingDimensions {
                ordinary_max_edge: Some(edge),
                erp_max_edge: None,
            };
            data
        };
        let (base, derived) = (views(32), views(64));
        let quality = Quality::Fast;
        let policy = GenerationPolicy::default().for_new_task();
        let plan = policy.resolution(quality, Some(8192), 64, 48, false);
        let token = CancellationToken::new();
        let budget = measure(&derived, quality, 64, &token)
            .await
            .unwrap()
            .unwrap();
        let initial = 10;
        let original = policy
            .training_with_max_resolution(quality, Some(8192), &plan, 1, initial, Some(&budget), 64)
            .unwrap();
        let retry = policy
            .oom_retry(original, false, Some(100), initial)
            .unwrap();
        let mut state = PipelineStateFile::created(quality);
        state.configuration = Some((*crate::presets::pipeline_optimization_config()).clone());
        state.generation_policy = Some(policy);
        state.resolution_plan = Some(plan);
        state.brush_training.fine_splat_budget = Some(budget);
        state.brush_training.initial_resolved = Some(original);
        state.brush_training.resolved = Some(retry);
        state.brush_training.oom_retry_used = true;
        state.brush_training.oom_retry_started = true;
        state.brush_training.oom_retry_source_count = Some(100);
        let mut corrupted = state.clone();
        corrupted
            .brush_training
            .fine_splat_budget
            .as_mut()
            .unwrap()
            .effective_pixels += 1;
        let before = corrupted.brush_training.clone();
        assert!(adapt_budget(
            &mut corrupted,
            &base,
            Some((&derived, 1, initial)),
            true,
            &token,
            None
        )
        .await
        .is_err());
        assert_eq!(corrupted.brush_training, before);

        adapt_budget(
            &mut state,
            &base,
            Some((&derived, 1, initial)),
            true,
            &token,
            None,
        )
        .await
        .unwrap();
        let train = state.brush_training;
        let actual = train.resolved.unwrap();
        assert_eq!(actual.preset.max_resolution, 32);
        assert_eq!(actual.preset.max_splats, retry.preset.max_splats);
        assert_eq!(actual.preset.total_steps, original.preset.total_steps);
        assert_eq!(actual.profile, original.profile);
        assert!(train.fine_splat_budget.unwrap().effective_pixels < budget.effective_pixels);
        assert!(train.oom_retry_used && train.oom_retry_started);
        assert_eq!(train.oom_retry_source_count, Some(100));
    }
}
