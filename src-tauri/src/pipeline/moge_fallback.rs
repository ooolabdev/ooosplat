//! Changes to a frozen MoGe recipe are project-local transactions. The normal
//! candidate/Commit recovery runs first. Only an isolated worker failure can
//! create an RGB decision, and no derived data moves until that decision is durable.
use super::*;
use crate::engines::gpu_selection::NativePlatform;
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
const WINDOWS_090_BRUSH: &str = "799cafcfc6b5fa8181520194977326c6a71c3bba927625830b87be31b2a373e7";
// Exact bytes shipped inside the Windows x64 0.9.1 installer. A rebuilt
// worker with an otherwise identical normalized resource lock is not a source.
const WINDOWS_091: &str = "44eec2986ccc0fb41f46e1aaaa2adfa0cf46bee4467209c2a63a637c6231fa85";
const WINDOWS_091_BRUSH: &str = "e82018b4c4075117b7222ad48e7ff837bb386ae9966b785e1cc7b88dfcf62ab4";
// Sorted, compact JSON of that embedded manifest with only worker.sha256 removed.
const WINDOWS_090_LOCK: &str = "0f7287a9408617d386604c0d8701b759495d206f75a24e9eb1f7af3753616852";

// Official 0.9.1 Linux x86_64 and Apple Silicon bundles. The first two
// digests identify the exact source. The last binds all target JSON except
// brushSha256 and worker.sha256, after restoring the original Linux autoBind flag.
#[derive(Clone, Copy)]
struct CpuRelease {
    platform: NativePlatform,
    resource: &'static str,
    brush: &'static str,
    lock: &'static str,
}

const CPU_091: [CpuRelease; 2] = [
    CpuRelease {
        platform: NativePlatform::Linux,
        resource: "c03fed0d5dd032f164704b97b16d6369cefe80a2aa76f38cf9b7c2496543d434",
        brush: "cb66cd2875cc5e4f45ce05b8a935f730011389297d9a7184c2b0d40c957151ee",
        lock: "f8f4d66c49af6021c15d30bc8c83eaa5db37508d560b2b5bbf78b4ebce66359d",
    },
    CpuRelease {
        platform: NativePlatform::Apple,
        resource: "281addd0b05343edde2443b86accf52579cdead16724c027679d9f9927d34af5",
        brush: "f1bfdb43260268f7e8a1ea28f8e9edb3aac6498c03399ee9d8c1ffecb06db020",
        lock: "f06f4370a3326b71033289340452362df150621f68d7be1643618c884834b956",
    },
];

fn cpu_release(resource: &str) -> Option<CpuRelease> {
    CPU_091.into_iter().find(|pack| pack.resource == resource)
}

fn cpu_pack(g: &GeometryCheckpoint) -> Option<CpuRelease> {
    cpu_release(g.resource_sha256.as_deref()?)
}

fn cpu_route(
    device: ooo_splat_inference::Device,
    adapter: Option<&str>,
    compute: Option<geo::capability::ComputeBackend>,
) -> bool {
    device == ooo_splat_inference::Device::Cpu
        && adapter.is_none()
        && compute != Some(geo::capability::ComputeBackend::Webgpu)
}

fn cpu_checkpoint(g: &GeometryCheckpoint) -> bool {
    cpu_route(g.device, g.expected_adapter.as_deref(), g.compute_backend)
        && matches!(
            inference_reason(g),
            None | Some("platform_gpu_not_validated")
        )
        && g.bundle_upgrade.as_ref().is_none_or(|pending| {
            // A completed transaction already identifies the new pack.
            !pending.isolation.complete
                && pending.qualification.is_none()
                && g.resource_sha256.as_ref() == Some(&pending.from)
                && pending.from != pending.to
                && g.rgb_fallback.is_none()
                && g.prepared.is_none()
        })
}

fn inference_reason(g: &GeometryCheckpoint) -> Option<&str> {
    match &g.rgb_fallback {
        Some(rgb) => rgb.previous_reason.as_deref(),
        None => g.reason.as_deref(),
    }
}

const MAPS: &[&str] = &["depths", "normals", "free-space", "depth-calibration.json"];
const UNRECOGNIZED_RELEASE: &str = "Incomplete geometry cache has an unrecognized release identity";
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

/// The target digest must come from the actual release-locked executable,
/// never from the manifest under examination.
fn upgrade_lock(bytes: &[u8], target_brush: &str, source: &str) -> Result<bool> {
    use sha2::{Digest, Sha256};
    let mut value: serde_json::Value = serde_json::from_slice(bytes)?;
    if !valid_digest(Some(target_brush))
        || value.get("brushSha256").and_then(|v| v.as_str()) != Some(target_brush)
    {
        return Ok(false);
    }
    let worker = value
        .get_mut("worker")
        .and_then(|v| v.as_object_mut())
        .and_then(|v| v.remove("sha256"));
    if !valid_digest(worker.as_ref().and_then(|v| v.as_str())) {
        return Ok(false);
    }
    let expected = if let Some(pack) = cpu_release(source) {
        // Only new tasks may qualify Vulkan or Metal. The rest of the
        // provider and every model/runtime byte must match this CPU release.
        match value.pointer("/webgpu/autoBind").and_then(|v| v.as_bool()) {
            Some(true) => value["webgpu"]["autoBind"] = false.into(),
            Some(false) if format!("{:x}", Sha256::digest(bytes)) == source => {}
            _ => return Ok(false),
        }
        value
            .as_object_mut()
            .expect("checked brushSha256")
            .remove("brushSha256");
        pack.lock
    } else if matches!(source, WINDOWS_090 | WINDOWS_091) {
        value["brushSha256"] = WINDOWS_090_BRUSH.into();
        WINDOWS_090_LOCK
    } else {
        return Ok(false);
    };
    value.sort_all_objects();
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(&value)?)) == expected)
}

fn original_windows_090(g: &GeometryCheckpoint) -> bool {
    g.resource_sha256.as_deref() == Some(WINDOWS_090)
        && g.brush_sha256.as_deref() == Some(WINDOWS_090_BRUSH)
}

fn original_release(g: &GeometryCheckpoint) -> Option<&'static str> {
    if original_windows_090(g) {
        Some(WINDOWS_090)
    } else if g.resource_sha256.as_deref() == Some(WINDOWS_091)
        && g.brush_sha256.as_deref() == Some(WINDOWS_091_BRUSH)
    {
        Some(WINDOWS_091)
    } else if let Some(pack) = cpu_pack(g) {
        (g.brush_sha256.as_deref() == Some(pack.brush)).then_some(pack.resource)
    } else {
        None
    }
}

fn known_release_pack(g: &GeometryCheckpoint) -> bool {
    cpu_pack(g).is_some()
        || matches!(
            g.resource_sha256.as_deref(),
            Some(WINDOWS_090 | WINDOWS_091)
        )
}

fn rebound_pack(g: &GeometryCheckpoint) -> bool {
    known_release_pack(g) && original_release(g).is_none()
}

fn completed_090_upgrade(g: &GeometryCheckpoint) -> bool {
    g.resource_sha256.as_deref() == Some(WINDOWS_091)
        && g.bundle_upgrade.as_ref().is_some_and(|upgrade| {
            upgrade.from == WINDOWS_090 && upgrade.to == WINDOWS_091 && upgrade.isolation.complete
        })
}

pub(in crate::pipeline) fn complete_release_cache(g: &GeometryCheckpoint) -> bool {
    (g.bundle_upgrade.is_none() || completed_090_upgrade(g))
        && match &g.rgb_fallback {
            Some(rgb) => !g.active() && g.prepared.is_none() && rgb.isolation.complete,
            None => g.active() && g.prepared.is_some(),
        }
}

// 0.9.1 could adopt a verified 0.9.0 cache by updating only brushSha256.
// This pair is never a source for a pending inference or bundle migration.
fn valid_upgrade_source(g: &GeometryCheckpoint) -> bool {
    if cpu_pack(g).is_some() && !cpu_checkpoint(g) {
        return false;
    }
    original_release(g).is_some()
        || (g.resource_sha256.as_deref() == Some(WINDOWS_090)
            && g.brush_sha256.as_deref() == Some(WINDOWS_091_BRUSH)
            && g.resource_manifest.is_some()
            && g.raw.is_none()
            && complete_release_cache(g))
}

fn original_early_route(
    route: &geo::capability::Route,
    hardware: &crate::engines::gpu_selection::ResolvedHardwarePlan,
) -> bool {
    use crate::engines::gpu_selection::SelectionConfidence;
    use ooo_splat_inference::Device;
    if route.selection != hardware.selection || route.selection.local_device_id.is_empty() {
        return false;
    }
    if cpu_release(&route.resource_sha256).is_some() {
        return cpu_route(
            route.device,
            route.expected_adapter.as_deref(),
            route.compute,
        ) && route.reason.is_none();
    }
    if route.resource_sha256 != WINDOWS_091 {
        return false;
    }
    match route.device {
        Device::WebGpu { index } => {
            index < geo::PROBE_ADAPTER_LIMIT
                && hardware.selection_confidence != SelectionConfidence::Ordered
                && route.expected_adapter.as_ref() == Some(&hardware.device_name)
                && route.reason.is_none()
        }
        Device::Cpu => {
            route.expected_adapter.is_none()
                && route.reason.as_deref().is_none_or(windows_091_cpu_reason)
        }
        _ => false,
    }
}

fn windows_091_cpu_reason(reason: &str) -> bool {
    reason.starts_with("webgpu_") || reason.starts_with("moge_probe_")
}

pub(in crate::pipeline) async fn verified_early_route(
    route: &geo::capability::Route,
    hardware: &crate::engines::gpu_selection::ResolvedHardwarePlan,
    brush: &Path,
    actual: &str,
    target: &str,
    cancel: &CancellationToken,
) -> Result<bool> {
    // The old route predates a separate Brush checkpoint. Its exact manifest
    // already binds the old binary. Authenticate the installed target separately.
    if !original_early_route(route, hardware) {
        return Ok(false);
    }
    let Some(current) = verified_current_target(&route.resource_sha256, brush, actual).await?
    else {
        return Ok(false);
    };
    if current.resource_sha256 != target {
        return Ok(false);
    }
    geo::verify_pack(&current.manifest, target, cancel).await?;
    Ok(true)
}

pub(in crate::pipeline) struct UpgradeTarget {
    manifest: PathBuf,
    resource_sha256: String,
    brush_sha256: String,
    resources: ooo_splat_inference::Resources,
}

/// Authenticate both endpoints. Even a byte-identical-looking manifest
/// with a self-selected new Brush digest is not release authority.
pub(in crate::pipeline) async fn verified_upgrade_target(
    g: &GeometryCheckpoint,
    brush: &Path,
    actual_brush: &str,
) -> Result<Option<UpgradeTarget>> {
    if !valid_upgrade_source(g) {
        return Ok(None);
    }
    verified_current_target(
        g.resource_sha256.as_deref().unwrap_or_default(),
        brush,
        actual_brush,
    )
    .await
}

fn supported_source(source: &str, os: &str, arch: &str, native_candidate: bool) -> bool {
    if matches!(source, WINDOWS_090 | WINDOWS_091) {
        return (os, arch) == ("windows", "x86_64");
    }
    !native_candidate
        && cpu_release(source).is_some_and(|pack| {
            matches!(
                (pack.platform, os, arch),
                (NativePlatform::Linux, "linux", "x86_64")
                    | (NativePlatform::Apple, "macos", "aarch64")
            )
        })
}

async fn verified_current_target(
    source: &str,
    brush: &Path,
    actual_brush: &str,
) -> Result<Option<UpgradeTarget>> {
    use sha2::{Digest, Sha256};
    if !supported_source(
        source,
        std::env::consts::OS,
        std::env::consts::ARCH,
        cfg!(feature = "geometry-native-candidate"),
    ) || !geo::bundled_resources(brush)
        || !brush::pinned_release_sha256(actual_brush)
    {
        return Ok(None);
    }
    let Some(manifest) = geo::local_manifest(brush) else {
        return Ok(None);
    };
    let manifest = manifest.canonicalize()?;
    let bytes = tokio::fs::read(&manifest).await?;
    if !geo::release_manifest_matches(&bytes) || !upgrade_lock(&bytes, actual_brush, source)? {
        return Ok(None);
    }
    let resources = geo::read_resource_manifest(&manifest).map_err(geo::inference_error)?;
    let resource_sha256 = format!("{:x}", Sha256::digest(&bytes));
    let provider = resources.webgpu.as_ref().is_some_and(|p| {
        if let Some(pack) = cpu_release(source) {
            if resource_sha256 != source {
                geo::native_provider(pack.platform, &resources)
                    && geo::native_gpu_locked(&manifest, &resources, &resource_sha256)
            } else {
                geo::native_pack(pack.platform, &resources)
                    && !p.auto_bind
                    && p.adapters.is_empty()
                    && p.dawn_backend.as_deref() == Some(pack.platform.backend())
            }
        } else {
            p.auto_bind && p.dawn_backend.as_deref() == Some("D3D12")
        }
    });
    if !resources.bundled || resources.brush_sha256 != actual_brush || !provider {
        return Ok(None);
    }
    Ok(Some(UpgradeTarget {
        manifest,
        resource_sha256,
        brush_sha256: actual_brush.into(),
        resources,
    }))
}

fn changed_brush_error(g: &GeometryCheckpoint) -> SplatError {
    // A historic executable alone cannot authenticate a rebuilt worker.
    // Preserve the same diagnosis even when the installed Brush also changed.
    if g.active()
        && g.prepared.is_none()
        && !known_release_pack(g)
        && g.brush_sha256.as_deref().is_some_and(|sha| {
            matches!(sha, WINDOWS_090_BRUSH | WINDOWS_091_BRUSH)
                || CPU_091.iter().any(|pack| sha == pack.brush)
        })
    {
        invalid(UNRECOGNIZED_RELEASE)
    } else {
        invalid("Saved MoGe Brush identity changed")
    }
}

/// Full-cache rebinds keep the original resource digest. Recheck the new
/// endpoint after every restart, even when the saved Brush now matches.
async fn verify_saved_brush(
    paths: &ProjectPaths,
    state: &PipelineStateFile,
    g: &GeometryCheckpoint,
    brush: &Path,
    actual: &str,
) -> Result<()> {
    if g.brush_sha256.as_deref() != Some(actual) {
        check_no_output(paths, state)?;
        if verified_upgrade_target(g, brush, actual).await?.is_none() {
            return Err(changed_brush_error(g));
        }
    } else if rebound_pack(g) || cpu_pack(g).is_some() {
        let source = g.resource_sha256.as_deref().unwrap_or_default();
        if (rebound_pack(g) && !complete_release_cache(g))
            || (cpu_pack(g).is_some() && !cpu_checkpoint(g))
            || verified_current_target(source, brush, actual)
                .await?
                .is_none()
        {
            return Err(invalid("Saved MoGe Brush identity changed"));
        }
    }
    if known_release_pack(g)
        && g.bundle_upgrade.as_ref().is_some_and(|upgrade| {
            upgrade.isolation.complete
                && (!completed_090_upgrade(g) || !matches_base(state, &upgrade.isolation))
        })
    {
        return Err(invalid(
            "Pending MoGe upgrade recipe or input evidence changed",
        ));
    }
    Ok(())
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

async fn verify_original_device(
    paths: &ProjectPaths,
    state: &PipelineStateFile,
    g: &GeometryCheckpoint,
    token: &CancellationToken,
) -> Result<Option<(String, u32)>> {
    let wrong = || invalid("Cannot verify the original Windows geometry pack, device and recipe");
    if cpu_pack(g).is_some() {
        if !cpu_checkpoint(g) || state.resolved_hardware.is_none() {
            return Err(invalid(
                "Saved MoGe training device does not match the selected device",
            ));
        }
        // Neither a new provider nor a new adapter ordinal may upgrade a
        // previously CPU-only job. No GPU qualification is needed or allowed.
        return Ok(None);
    }
    let saved_hw = state.resolved_hardware.as_ref().ok_or_else(wrong)?;
    // Rebinding a complete cache changes only its Brush, not the release
    // that recorded the adapter proof.
    let release_091 = g.resource_sha256.as_deref() == Some(WINDOWS_091);
    if release_091
        && g.effective.needs_calibration()
        && g.compute_backend.is_none()
        && !completed_090_upgrade(g)
    {
        return Err(wrong());
    }
    let reason = inference_reason(g);
    match g.device {
        ooo_splat_inference::Device::WebGpu { index }
            if g.expected_adapter.as_ref() == Some(&saved_hw.device_name)
                && index < geo::PROBE_ADAPTER_LIMIT
                && reason.is_none()
                && saved_hw.selection_confidence
                    != crate::engines::gpu_selection::SelectionConfidence::Ordered =>
        {
            let name = saved_hw.device_name.clone();
            // 0.9.1 moved qualification to a disposable preflight. Its
            // checkpoint plus the real request (validated before isolation)
            // replace the 0.9.0 project-local adapter probe.
            if !release_091 {
                let (paths, cancel, adapter) = (paths.clone(), token.clone(), name.clone());
                geo::blocking(move || verify_previous_adapter(&paths, &adapter, index, &cancel))
                    .await?;
            }
            Ok(Some((name, index)))
        }
        ooo_splat_inference::Device::Cpu
            if g.expected_adapter.is_none()
                && ((release_091 && reason.is_none_or(windows_091_cpu_reason))
                    || matches!(
                        reason,
                        Some(
                            "webgpu_adapter_unconfirmed"
                                | "webgpu_adapter_unavailable"
                                | "webgpu_no_gpu_compute"
                                | "webgpu_unsupported_operator"
                        )
                    )) =>
        {
            Ok(None)
        }
        _ => Err(wrong()),
    }
}

/// 0.9.1 froze the route before constructing the first inference request.
/// An absent request can only describe this gap if there is nothing to
/// adopt, including in the staging area of an interrupted bundle migration.
fn verify_no_inference_artifacts(
    project: &Path,
    g: &GeometryCheckpoint,
    plan: &crate::engines::gpu_selection::ResolvedHardwarePlan,
    cancel: &CancellationToken,
) -> Result<()> {
    let mut roots = vec![(
        PathBuf::from("work"),
        PathBuf::from("work/brush/geometry/dataset"),
    )];
    if let Some(pending) = g.bundle_upgrade.as_ref().filter(|u| !u.isolation.complete) {
        let archive =
            Path::new("work/geometry-archive").join(pending.isolation.archive_id.to_string());
        roots.push((archive.clone(), archive));
    }
    let wrong = || invalid("Missing matching 0.9.1 inference request");
    for (root, dataset) in roots {
        for name in MAPS {
            cancelled(cancel)?;
            if geo::owned(project, &dataset.join(name))?.try_exists()? {
                return Err(wrong());
            }
        }
        for name in ["geometry-inference", "geometry-compute"] {
            let dir = geo::owned(project, &root.join(name))?;
            if !dir.try_exists()? {
                continue;
            }
            for entry in std::fs::read_dir(&dir)? {
                cancelled(cancel)?;
                let file = entry?.file_name();
                if name != "geometry-compute" || file != "device-binding.json" {
                    return Err(wrong());
                }
                crate::pipeline::geometry_compute::verify_saved_binding(
                    &geo::owned(&dir, Path::new(&file))?,
                    plan,
                )?;
            }
        }
    }
    Ok(())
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
    let mut expected_root = dataset.join("images");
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
                || (cpu_pack(g).is_some()
                    && (req.device != inference::Device::Cpu
                        || req.expected_adapter.is_some()
                        || req.webgpu_binding.is_some()))
                || req.output_root != cache.join("maps")
                || normals != g.effective.orientation
            {
                return Err(invalid("Saved MoGe inference request identity changed"));
            }
            if expected.is_none() {
                let model =
                    crate::reconstruction::direct_input::read_model(&dataset.join("sparse/0"))?;
                let max_resolution = state
                    .brush_training
                    .initial_resolved
                    .as_ref()
                    .map(|p| p.preset.max_resolution)
                    .unwrap_or(1);
                let all = crate::pipeline::training_masks::moge_inputs(
                    &dataset,
                    &crate::reconstruction::geometry::views(&model)?,
                    max_resolution,
                    false,
                    cancel,
                )?;
                expected_root = all.root;
                expected = Some(all.images);
            }
            if expected.as_ref() != Some(&images) || req.input_root != expected_root {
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
    if (original_release(g) == Some(WINDOWS_091) || cpu_pack(g).is_some()) && !matched_device {
        if expected.is_some()
            || g.prepared.is_some()
            || g.raw.is_some()
            || state.brush_training.oom_retry_used
            || state.brush_training.oom_retry_started
            || state.brush_training.oom_retry_source_count.is_some()
        {
            return Err(invalid("Missing matching 0.9.1 inference request"));
        }
        check_no_output(paths, state)?;
        let plan = state
            .resolved_hardware
            .as_ref()
            .ok_or_else(|| invalid("Missing saved MoGe device"))?;
        verify_no_inference_artifacts(&paths.project, g, plan, cancel)?;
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
        input_dataset::verify_training_rasters(&dataset, None, cancel)?;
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
            || (g.active()
                && g.prepared.is_some()
                && known_release_pack(g)
                && state
                    .generation_policy
                    .and_then(|p| p.geometry_assistance_enabled)
                    == Some(true))
            || (g.prepared.is_none()
                && (g.bundle_upgrade.is_some() || original_release(g).is_some()))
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
                && (saved.same_execution_device(now)
                    || (cfg!(windows)
                        && state.reconstruction_complete
                        && saved.same_training_device(now))) =>
        {
            Ok(())
        }
        // A genuinely automatic CPU-only job has no saved physical selection.
        (None, None)
            if state.gpu_selection.is_none()
                && state.brush_training.geometry.as_deref().is_none_or(|g| {
                    g.device == ooo_splat_inference::Device::Cpu && !known_release_pack(g)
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
        .join(crate::pipeline::stage_control::training_dir_name(
            state, attempt,
        ));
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
        match state.inputs.as_ref().filter(|c| c.insv_rig.is_some()) {
            Some(inputs) => input_dataset::verify_moge_rig_pixels(&paths, inputs, &token),
            None => input_dataset::verify_moge_base_pixels(&paths, &token),
        }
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
            [
                "work/brush/geometry",
                "work/geometry-training-preparation",
                "work/ud/g",
            ]
            .map(PathBuf::from),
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
    splat_budget::verify_frozen_launch(
        state,
        current,
        current.detected_total_memory_mb,
        initial,
        Some(sparse),
    )?;
    if let Some(saved) = train.fine_splat_budget.filter(|b| b.current.is_some()) {
        let (paths, authority) = context.ok_or_else(stale)?;
        let protection = saved.current.and_then(|d| d.protection).ok_or_else(stale)?;
        let old_edge = current.preset.max_resolution;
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
        if !saved.matches_measurement(measured, quality, old_edge)? {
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
            let edge = edge.min(
                crate::pipeline::stage_control::overrides(state)
                    .max_resolution
                    .unwrap_or(u32::MAX),
            );
            let new_input = input(base, edge);
            let token = cancel.clone();
            let budget =
                geo::blocking(move || splat_budget::calculate_current(&new_input, &token)).await?;
            let mut template = original;
            template.preset.max_resolution = edge;
            let protection_enabled = protection.hardware_cap.is_some();
            splat_budget::apply_current_budget_with_limit(
                &mut state.brush_training,
                budget,
                template,
                memory,
                initial,
                protection_enabled,
                protection.storage,
                protection.user_max_splats,
            )?;
            state.brush_training.initial_resolved = Some(original);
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
    if current.preset.max_resolution != old_edge {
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
                || !valid_digest(g.brush_sha256.as_deref())
            {
                return Err(invalid(
                    "Saved MoGe input mode or resource identity changed",
                ));
            }
            let actual_brush = geo::hash(&self.engines.brush, &token).await?;
            verify_saved_brush(paths, state, g, &self.engines.brush, &actual_brush).await?;
            if known_release_pack(g)
                && (g.prepared.is_some() || g.rgb_fallback.is_some())
                && (g.resource_sha256.as_deref() != Some(WINDOWS_090)
                    || rebound_pack(g)
                    || g.brush_sha256.as_deref() != Some(actual_brush.as_str()))
            {
                // A worker-only upgrade leaves the same Brush executable.
                // Prepared data still has to bind the frozen physical route.
                verify_original_device(paths, state, g, &token).await?;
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
        let authority = if let Some(gps) = state.gps.as_ref().filter(|g| g.status == "complete") {
            let authority = paths.colmap.join("gps-v1/model");
            if Some(super::gps_runner::model_identity(&authority)?) != gps.output_identity {
                return Err(invalid("Saved GPS reconstruction identity changed"));
            }
            authority
        } else {
            super::insv_scale::recorded_model(&paths.project, inputs)?
        };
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
            input_dataset::UndistortionScope::Base,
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
                    input_dataset::UndistortionScope::Geometry,
                ))
                .await?;
                &derived
            };
            if let Some(prepared) = &g.prepared {
                let edge = state
                    .brush_training
                    .resolved
                    .as_ref()
                    .ok_or_else(|| invalid("Missing frozen geometry training recipe"))?
                    .preset
                    .max_resolution;
                let expected_base = if training.has_erp
                    && inputs.insv_rig.is_none()
                    && g.effective.needs_calibration()
                {
                    let erp = crate::reconstruction::geometry::erp::Source {
                        model: authority.clone(),
                        manifest: paths
                            .work
                            .join("geometry-training-preparation/panorama-training/manifest.json"),
                    };
                    let (id, model, cancel) =
                        (id.clone(), training.path.join("sparse/0"), token.clone());
                    geo::blocking(move || erp.identity(&id, &model, &cancel)).await?
                } else {
                    id.clone()
                };
                let policy = geo::CalibrationPolicy::for_inputs(Some(inputs), g.effective);
                if prepared.base_identity != policy.identity(expected_base)
                    || prepared.max_resolution != edge
                    || prepared.view_policy
                        != state.generation_policy.and_then(|p| p.geometry_view_policy)
                    || prepared
                        .verify_async(
                            &paths.project,
                            g.effective,
                            &token,
                            state
                                .generation_policy
                                .is_some_and(|p| p.uses_registered_training_resolution()),
                        )
                        .await?
                        != training.path.canonicalize()?
                {
                    return Err(invalid("Saved complete geometry recipe changed"));
                }
            }
            let sparse = ReconstructionValidator::validate_with_input_images(
                names.len() as u64,
                &authority,
            )?
            .points_3d;
            let initial = Self::saved_moge_initial_count(paths, state, sparse, &token).await?;
            Some((training, sparse, initial))
        } else {
            if g.is_some_and(|g| g.prepared.is_some()) {
                return Err(invalid(
                    "Complete geometry has lost its frozen training recipe",
                ));
            }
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
        if g.is_some_and(|g| g.active() && g.prepared.is_none() && original_release(g).is_some()) {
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
        if let Some(rgb) = &g.rgb_fallback {
            self.process_manager
                .observe_fact(Fact::GeometryRgbFallback(rgb.failure.kind));
        }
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
        let actual_brush = geo::hash(&self.engines.brush, &token).await?;
        let brush_changed = g.brush_sha256.as_deref() != Some(actual_brush.as_str());
        if (brush_changed || rebound_pack(g))
            && state
                .generation_policy
                .and_then(|p| p.geometry_assistance_enabled)
                != Some(true)
        {
            return Err(invalid(
                "Missing saved MoGe assistance request for Brush upgrade",
            ));
        }
        verify_saved_brush(paths, state, g, &self.engines.brush, &actual_brush).await?;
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
            if current.is_some()
                && geo::bundled_resources(&self.engines.brush)
                && !known_release_pack(g)
            {
                return Err(invalid("Unrecognized saved geometry pack"));
            }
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
            current.ok_or_else(|| {
                invalid("Missing installed geometry pack for incomplete training")
            })?;
            if !brush_changed
                && verified_upgrade_target(g, &self.engines.brush, &actual_brush)
                    .await?
                    .is_none()
            {
                return Err(invalid(UNRECOGNIZED_RELEASE));
            }
        }
        Ok(())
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
            if g.bundle_upgrade
                .as_ref()
                .is_some_and(|u| !u.isolation.complete)
            {
                return Err(invalid(
                    "Pending MoGe upgrade recipe or input evidence changed",
                ));
            }
            return Ok(None);
        }
        let source_error = if cpu_pack(g).is_some() {
            UNRECOGNIZED_RELEASE
        } else {
            "Cannot verify the original 0.9.0 geometry pack, device and recipe"
        };
        let wrong = || invalid(source_error);
        let from = original_release(g).ok_or_else(wrong)?;
        if g.resource_manifest.is_none()
            || requested_mode(state, g)? != g.effective
            || g.rgb_fallback.is_some()
        {
            return Err(wrong());
        }
        check_no_output(paths, state)?;
        let actual = geo::hash(&self.engines.brush, &token).await?;
        let target = verified_upgrade_target(g, &self.engines.brush, &actual)
            .await?
            .ok_or_else(wrong)?;
        if target.resource_sha256 != to || target.manifest != current {
            return Err(wrong());
        }
        verify_hardware(state, self.resolved_hardware().as_ref())?;
        let gpu = verify_original_device(paths, state, g, &token).await?;
        geo::verify_pack(&current, &to, &token).await?;
        let base_identity = verify_base(paths, state, &base.path, &token).await?;
        let mut next = state.clone();
        let previous = g.bundle_upgrade.as_ref().filter(|u| u.isolation.complete);
        if previous.is_some_and(|u| {
            from != WINDOWS_091
                || u.from != WINDOWS_090
                || u.to != WINDOWS_091
                || !matches_base(state, &u.isolation)
        }) {
            return Err(wrong());
        }
        let (isolation, qualification) =
            if let Some(upgrade) = g.bundle_upgrade.as_ref().filter(|u| !u.isolation.complete) {
                if upgrade.from != from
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
                    // Try the old ordinal first, then only the same physical GPU.
                    let physical = crate::engines::gpu_selection::selected_device(
                        &self.engines,
                        &self.resolved_hardware().ok_or_else(wrong)?,
                    )
                    .await
                    .and_then(|d| d.physical);
                    let decision = geo::qualify_bundled_adapter(
                        &current,
                        &target.resources,
                        name,
                        physical.as_ref(),
                        Some(*index),
                        &self.process_manager,
                        &paths.logs,
                    )
                    .await?;
                    self.geometry_probe.remember(&to, physical, &decision);
                    Some(decision)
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
                    from: from.into(),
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
            (Some(_), Some(geo::ProbeResult::Qualified(index))) => {
                *index < geo::PROBE_ADAPTER_LIMIT
            }
            (Some(_), Some(geo::ProbeResult::Cpu(_) | geo::ProbeResult::Isolated(_))) => true,
            _ => false,
        } {
            return Err(wrong());
        }
        isolate(&paths.project, &isolation, false, &token).await?;
        #[cfg(feature = "e2e")]
        crate::testing::lifecycle::at(
            &paths.project,
            None,
            "mogeBundleUpgrade",
            "checkpoint",
            serde_json::json!({"archiveId":isolation.archive_id,"from":from,"to":to}),
        )
        .await?;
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
        g.brush_sha256 = Some(target.brush_sha256);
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

    fn windows_091_state() -> PipelineStateFile {
        use crate::engines::{gpu_selection::*, ColmapBackend};
        let mut state = PipelineStateFile::created(Quality::Fast);
        let selection = GpuSelection {
            local_device_id: "saved-slot".into(),
            device_kind: BrushDeviceKind::DiscreteGpu,
            selection_confidence: SelectionConfidence::PciIdentity,
        };
        state.gpu_selection = Some(selection.clone());
        state.resolved_hardware = Some(ResolvedHardwarePlan {
            selection,
            device_name: "A".into(),
            device_vendor: "NVIDIA".into(),
            brush_device: "DiscreteGpu(1)".into(),
            brush_total_memory_mb: Some(8192),
            colmap_backend: ColmapBackend::Gpu,
            colmap_gpu_index: Some(0),
            ba_backend: BaBackendPlan::CasparEligible,
            device_summary: String::new(),
            selection_confidence: SelectionConfidence::PciIdentity,
        });
        let mut g = geo::rgb_checkpoint(None, false);
        g.effective = GeometryConfig::default();
        g.resource_sha256 = Some(WINDOWS_091.into());
        g.brush_sha256 = Some(WINDOWS_091_BRUSH.into());
        g.device = ooo_splat_inference::Device::WebGpu { index: 1 };
        g.expected_adapter = Some("A".into());
        g.compute_backend = Some(geo::capability::ComputeBackend::Webgpu);
        state.brush_training.geometry = Some(g);
        state
    }

    #[tokio::test]
    async fn early_091_route_requires_the_original_pack_device_and_a_separately_locked_target() {
        use crate::engines::gpu_selection::SelectionConfidence;
        use ooo_splat_inference::Device;
        let state = windows_091_state();
        let mut plan = state.resolved_hardware.unwrap();
        let mut route = geo::capability::Route {
            device: Device::WebGpu { index: 1 },
            expected_adapter: Some(plan.device_name.clone()),
            compute: None,
            resource_sha256: WINDOWS_091.into(),
            selection: plan.selection.clone(),
            reason: None,
        };
        assert!(original_early_route(&route, &plan));
        // Even the original Brush digest does not authorize a loose manifest.
        let temp = tempfile::tempdir().unwrap();
        assert!(!verified_early_route(
            &route,
            &plan,
            &temp.path().join("brush_app.exe"),
            WINDOWS_091_BRUSH,
            WINDOWS_091,
            &CancellationToken::new()
        )
        .await
        .unwrap());
        route.compute = Some(geo::capability::ComputeBackend::Cpu);
        assert!(original_early_route(&route, &plan));
        route.resource_sha256 = WINDOWS_090.into();
        assert!(!original_early_route(&route, &plan));
        route.resource_sha256 = WINDOWS_091.into();
        route.selection.local_device_id = "other-slot".into();
        assert!(!original_early_route(&route, &plan));
        route.selection = plan.selection.clone();
        plan.selection_confidence = SelectionConfidence::Ordered;
        assert!(!original_early_route(&route, &plan));
        plan.selection_confidence = SelectionConfidence::PciIdentity;
        route.device = Device::WebGpu {
            index: geo::PROBE_ADAPTER_LIMIT,
        };
        assert!(!original_early_route(&route, &plan));
        route.device = Device::WebGpu { index: 1 };
        route.expected_adapter = Some("B".into());
        assert!(!original_early_route(&route, &plan));
        route.device = Device::Cpu;
        assert!(!original_early_route(&route, &plan));
        route.expected_adapter = None;
        route.compute = Some(geo::capability::ComputeBackend::Webgpu);
        route.reason = Some("webgpu_adapter_unconfirmed".into());
        assert!(original_early_route(&route, &plan));
        route.reason = Some("unrelated".into());
        assert!(!original_early_route(&route, &plan));
    }

    #[tokio::test]
    async fn a_rebuilt_worker_keeps_the_release_error_even_if_brush_changed() {
        let temp = tempfile::tempdir().unwrap();
        let paths = ProjectPaths::existing(uuid::Uuid::new_v4(), temp.path().to_owned());
        let mut state = windows_091_state();
        let g = state.brush_training.geometry.as_mut().unwrap();
        g.resource_sha256 =
            Some("6b9b214782507665d0a35a993dfa608868b693723f97809afa2a372872df82ef".into());
        let brush = temp.path().join("brush_app.exe");
        let actual = format!("{:x}", Sha256::digest(b"another executable"));
        let g = state.brush_training.geometry.as_deref().unwrap();
        assert!(
            matches!(verify_saved_brush(&paths, &state, g, &brush, &actual).await,
            Err(SplatError::Process(detail)) if detail == UNRECOGNIZED_RELEASE)
        );
        let mut wrong = g.clone();
        wrong.brush_sha256 = Some(format!("{:x}", Sha256::digest(b"private Brush")));
        assert!(
            matches!(verify_saved_brush(&paths, &state, &wrong, &brush, &actual).await,
            Err(SplatError::Process(detail)) if detail == "Saved MoGe Brush identity changed")
        );
        state.brush_complete = true;
        let g = state.brush_training.geometry.as_deref().unwrap();
        assert!(
            matches!(verify_saved_brush(&paths, &state, g, &brush, &actual).await,
            Err(SplatError::Process(detail)) if detail.contains("existing training output"))
        );
    }

    #[cfg(windows)]
    #[test]
    fn only_a_completed_reconstruction_can_ignore_hidden_cuda_on_the_same_card() {
        let mut state = windows_091_state();
        let mut now = state.resolved_hardware.clone().unwrap();
        now.colmap_backend = crate::engines::ColmapBackend::Cpu;
        now.colmap_gpu_index = None;
        now.ba_backend = crate::engines::gpu_selection::BaBackendPlan::Ceres;
        assert!(verify_hardware(&state, Some(&now)).is_err());
        state.reconstruction_complete = true;
        verify_hardware(&state, Some(&now)).unwrap();
        now.selection.local_device_id = "other-slot".into();
        assert!(verify_hardware(&state, Some(&now)).is_err());
    }

    #[test]
    fn windows_091_before_first_request_requires_proven_rasters_and_no_orphan_artifacts() {
        let temp = tempfile::tempdir().unwrap();
        let (paths, _) = super::super::legacy_work_order::tests::retained_dataset(temp.path());
        let dataset = paths.brush.join("geometry/dataset");
        let base = paths.brush.join("dataset");
        let token = CancellationToken::new();
        let mut state = windows_091_state();
        let frozen =
            crate::presets::resolve_brush_training_preset(Quality::Fast, true, Some(8192), 64, 1);
        state.brush_training.initial_resolved = Some(frozen);
        state.brush_training.resolved = Some(frozen);
        std::fs::create_dir_all(dataset.join("images")).unwrap();
        let model =
            crate::reconstruction::direct_input::read_model(&base.join("sparse/0")).unwrap();
        model.write(&dataset.join("sparse/0")).unwrap();
        let mut images = vec![];
        for name in ["normal.png", "second.png"] {
            let path = dataset.join("images").join(name);
            std::fs::copy(base.join("images").join(name), &path).unwrap();
            images.push((name.to_string(), path));
        }
        let pixels =
            input_dataset::registered_pixel_identity_observed(images, &token, None).unwrap();
        let key = serde_json::json!(["content-bound-dataset-v1", 0, 0, pixels]).to_string();
        let data = serde_json::json!({"path":dataset,"has_erp":false,"max_edge":64,"reference":"normal.png"});
        std::fs::write(
            dataset.join("inputs-dataset.json"),
            serde_json::to_vec(&(key, data)).unwrap(),
        )
        .unwrap();
        std::fs::create_dir_all(paths.work.join("geometry-inference")).unwrap();
        verify_frozen_inference_views(&paths, &state, &token).unwrap();
        for pack in CPU_091 {
            let mut cpu = cpu_091_state(pack);
            cpu.brush_training.initial_resolved = Some(frozen);
            cpu.brush_training.resolved = Some(frozen);
            verify_frozen_inference_views(&paths, &cpu, &token).unwrap();
        }
        let orphan = paths.work.join("geometry-inference/maps/unknown/depth.png");
        std::fs::create_dir_all(orphan.parent().unwrap()).unwrap();
        std::fs::write(&orphan, b"unclaimed").unwrap();
        assert!(verify_frozen_inference_views(&paths, &state, &token).is_err());
        for pack in CPU_091 {
            assert!(verify_frozen_inference_views(&paths, &cpu_091_state(pack), &token).is_err());
        }
        assert_eq!(std::fs::read(&orphan).unwrap(), b"unclaimed");
        for path in [
            "work/brush/geometry/dataset/normals/image.png",
            "work/geometry-compute/job/receipt.json",
            "work/geometry-inference/request-invalid.json",
        ] {
            let other = tempfile::tempdir().unwrap();
            let orphan = other.path().join(path);
            std::fs::create_dir_all(orphan.parent().unwrap()).unwrap();
            std::fs::write(orphan, b"unclaimed").unwrap();
            assert!(verify_no_inference_artifacts(
                other.path(),
                state.brush_training.geometry.as_ref().unwrap(),
                state.resolved_hardware.as_ref().unwrap(),
                &token
            )
            .is_err());
        }
    }

    #[tokio::test]
    async fn rgb_isolation_archives_geometry_short_workspaces_without_touching_base() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path();
        let base = project.join("work/ud/b/0123456789abcdef/o");
        let geometry = project.join("work/ud/g/0123456789abcdef/o");
        let legacy = project.join("work/geometry-training-preparation/undistorted-training/old/o");
        for path in [&base, &geometry, &legacy] {
            std::fs::create_dir_all(path).unwrap();
            std::fs::write(path.join("partial"), b"preserve").unwrap();
        }
        let isolation = GeometryIsolation {
            archive_id: uuid::Uuid::new_v4(),
            base_identity: "base".into(),
            dataset_manifest_identity: "dataset".into(),
            pending_recipe_identity: "recipe".into(),
            complete: false,
        };
        let token = CancellationToken::new();
        isolate(project, &isolation, true, &token).await.unwrap();
        // Crash after moving the entries, before persisting completion: repeat
        // without recreating or re-adopting the already archived geometry.
        isolate(project, &isolation, true, &token).await.unwrap();
        let archive = project
            .join("work/geometry-archive")
            .join(isolation.archive_id.to_string());
        assert_eq!(std::fs::read(base.join("partial")).unwrap(), b"preserve");
        assert!(!geometry.exists());
        assert!(!legacy.exists());
        assert_eq!(
            std::fs::read(archive.join("g/0123456789abcdef/o/partial")).unwrap(),
            b"preserve"
        );
        assert_eq!(
            std::fs::read(
                archive.join("geometry-training-preparation/undistorted-training/old/o/partial")
            )
            .unwrap(),
            b"preserve"
        );
    }

    #[test]
    fn official_windows_091_is_an_exact_source_and_not_a_normalized_rebuild() {
        let old = include_bytes!("../../../tests/fixtures/moge/windows-0.9.1-resources.json");
        assert_eq!(format!("{:x}", Sha256::digest(old)), WINDOWS_091);
        assert!(upgrade_lock(old, WINDOWS_091_BRUSH, WINDOWS_091).unwrap());
        let value: serde_json::Value = serde_json::from_slice(old).unwrap();
        assert_eq!(
            value["worker"]["sha256"],
            "13893d68b9ca102fbb79c70ca6d5a29bc2c8816d18747002aef2d6044e4f0f79"
        );
        let mut checkpoint = geo::rgb_checkpoint(None, false);
        checkpoint.resource_sha256 = Some(WINDOWS_091.into());
        checkpoint.brush_sha256 = Some(WINDOWS_091_BRUSH.into());
        assert_eq!(original_release(&checkpoint), Some(WINDOWS_091));
        checkpoint.resource_sha256 = Some("6b9b2147".repeat(8));
        assert_eq!(original_release(&checkpoint), None);
    }

    #[test]
    fn official_cpu_091_locks_bind_the_platform_and_all_assets_beyond_worker_and_brush() {
        let linux = include_bytes!("../../../tests/fixtures/moge/linux-0.9.1-resources.json");
        let mac = include_bytes!("../../../tests/fixtures/moge/macos-0.9.1-resources.json");
        for (bytes, pack, other, os, arch) in [
            (linux.as_slice(), CPU_091[0], CPU_091[1], "linux", "x86_64"),
            (mac.as_slice(), CPU_091[1], CPU_091[0], "macos", "aarch64"),
        ] {
            assert_eq!(format!("{:x}", Sha256::digest(bytes)), pack.resource);
            assert!(supported_source(pack.resource, os, arch, false));
            assert!(!supported_source(pack.resource, os, arch, true));
            assert!(!supported_source(other.resource, os, arch, false));
            assert!(!supported_source(WINDOWS_091, os, arch, false));
            assert!(!supported_source(pack.resource, "windows", "x86_64", false));
            assert!(!supported_source(pack.resource, os, "unknown", false));
            let resources: ooo_splat_inference::Resources = serde_json::from_slice(bytes).unwrap();
            assert!(geo::native_pack(pack.platform, &resources));
            assert!(!geo::native_provider(pack.platform, &resources));
            assert_eq!(resources.brush_sha256, pack.brush);
            assert!(upgrade_lock(bytes, pack.brush, pack.resource).unwrap());
            assert!(!upgrade_lock(bytes, pack.brush, other.resource).unwrap());
            assert!(!upgrade_lock(bytes, pack.brush, WINDOWS_091).unwrap());
            // Simulate only the permitted changes without treating the
            // synthetic executable as a published or installed target.
            let mut value: serde_json::Value = serde_json::from_slice(bytes).unwrap();
            let target = format!("{:x}", Sha256::digest(b"test brush"));
            value["brushSha256"] = target.clone().into();
            value["worker"]["sha256"] = format!("{:x}", Sha256::digest(b"test worker")).into();
            value["webgpu"]["autoBind"] = true.into();
            let changed = serde_json::to_vec(&value).unwrap();
            assert!(upgrade_lock(&changed, &target, pack.resource).unwrap());
            assert!(!upgrade_lock(&changed, pack.brush, pack.resource).unwrap());
            assert!(cpu_release(&format!("{:x}", Sha256::digest(changed))).is_none());
            for pointer in [
                "/worker/path",
                "/worker/sha256",
                "/runtime/sha256",
                "/runtimeLibraries",
                "/webgpu/autoBind",
                "/webgpu/plugin/sha256",
                "/webgpu/dawnBackend",
                "/models/moge2-vitb-normal/graphs/geometry/sha256",
                "/platform",
                "/architecture",
                "/bundled",
                "/geometryComputeProtocol",
            ] {
                let mut bad = value.clone();
                *bad.pointer_mut(pointer).unwrap() = match pointer {
                    "/webgpu/autoBind" => false.into(),
                    "/worker/sha256" => "invalid".into(),
                    _ => "a".repeat(64).into(),
                };
                assert!(
                    !upgrade_lock(&serde_json::to_vec(&bad).unwrap(), &target, pack.resource)
                        .unwrap(),
                    "{os} {pointer}"
                );
            }
        }
    }

    fn cpu_091_state(pack: CpuRelease) -> PipelineStateFile {
        let mut state = windows_091_state();
        let g = state.brush_training.geometry.as_mut().unwrap();
        g.resource_manifest = Some("resources.json".into());
        g.resource_sha256 = Some(pack.resource.into());
        g.brush_sha256 = Some(pack.brush.into());
        g.device = ooo_splat_inference::Device::Cpu;
        g.expected_adapter = None;
        g.compute_backend = Some(geo::capability::ComputeBackend::Cpu);
        state
    }

    #[tokio::test]
    async fn cpu_091_keeps_the_same_training_device_and_never_qualifies_a_gpu() {
        use geo::capability::{ComputeBackend, Route};
        let temp = tempfile::tempdir().unwrap();
        let paths = ProjectPaths::existing(uuid::Uuid::new_v4(), temp.path().to_owned());
        let cancel = CancellationToken::new();
        for pack in CPU_091 {
            let state = cpu_091_state(pack);
            let plan = state.resolved_hardware.as_ref().unwrap();
            verify_hardware(&state, Some(plan)).unwrap();
            let mut changed = plan.clone();
            changed.selection.local_device_id = "other-slot".into();
            assert!(verify_hardware(&state, Some(&changed)).is_err());
            let mut g = state.brush_training.geometry.as_deref().unwrap().clone();
            assert_eq!(original_release(&g), Some(pack.resource));
            let mut route = Route {
                device: g.device,
                expected_adapter: None,
                compute: g.compute_backend,
                resource_sha256: pack.resource.into(),
                selection: plan.selection.clone(),
                reason: None,
            };
            for compute in [Some(ComputeBackend::Cpu), None] {
                g.compute_backend = compute;
                route.compute = compute;
                assert!(original_early_route(&route, plan));
                assert!(!original_early_route(&route, &changed));
                assert!(valid_upgrade_source(&g));
                assert_eq!(
                    verify_original_device(&paths, &state, &g, &cancel)
                        .await
                        .unwrap(),
                    None
                );
            }
            g.reason = Some("platform_gpu_not_validated".into());
            assert!(valid_upgrade_source(&g));
            // Legacy CPU checkpoints without a compute policy stay CPU. A
            // missing assistance request still cannot authorize a migration.
            let mut legacy = state.clone();
            legacy.generation_policy = None;
            assert!(requested_mode(&legacy, &g).is_err());
            assert!(cpu_checkpoint(&g));
            assert_eq!(g.compute_backend, None);
            route.compute = Some(ComputeBackend::Webgpu);
            g.compute_backend = route.compute;
            assert!(!original_early_route(&route, plan));
            assert!(!valid_upgrade_source(&g));
            g.compute_backend = None;
            g.expected_adapter = Some("A".into());
            assert!(!valid_upgrade_source(&g));
            g.expected_adapter = None;
            g.device = ooo_splat_inference::Device::WebGpu { index: 0 };
            assert!(!valid_upgrade_source(&g));
            g.device = ooo_splat_inference::Device::Cpu;
            g.brush_sha256 = Some(WINDOWS_091_BRUSH.into());
            assert!(!valid_upgrade_source(&g));
            assert!(!complete_release_cache(&g));
        }
    }

    #[tokio::test]
    async fn cpu_091_requests_survive_isolation_but_cannot_mix_devices_or_assets() {
        use crate::reconstruction::{direct_input, geometry};
        use ooo_splat_inference as inference;
        for pack in CPU_091 {
            let temp = tempfile::tempdir().unwrap();
            let paths = ProjectPaths::existing(uuid::Uuid::new_v4(), temp.path().to_owned());
            let dataset = paths.brush.join("geometry/dataset");
            let input = direct_input::tests::fixture(&dataset, false);
            let model = direct_input::read_model(&input.model).unwrap();
            model.write(&dataset.join("sparse/0")).unwrap();
            let token = CancellationToken::new();
            let mut state = cpu_091_state(pack);
            let frozen = crate::presets::resolve_brush_training_preset(
                Quality::Fast,
                true,
                Some(8192),
                64,
                1,
            );
            state.brush_training.initial_resolved = Some(frozen);
            state.brush_training.resolved = Some(frozen);
            let views = geometry::views(&model).unwrap();
            let images =
                crate::pipeline::training_masks::moge_inputs(&dataset, &views, 64, false, &token)
                    .unwrap();
            let cache = paths.work.join("geometry-inference");
            std::fs::create_dir_all(&cache).unwrap();
            let mut request = inference::Request {
                version: inference::PROTOCOL_VERSION,
                job_id: uuid::Uuid::new_v4().to_string(),
                resource_manifest: "resources.json".into(),
                resource_sha256: pack.resource.into(),
                model_id: inference::MOGE2_MODEL_ID.into(),
                device: inference::Device::Cpu,
                expected_adapter: None,
                webgpu_binding: None,
                input_root: images.root,
                output_root: cache.join("maps"),
                model: inference::ModelRequest::Moge2 {
                    images: images.images,
                    normals: true,
                },
            };
            let name = format!("request-{}.json", request.job_id);
            std::fs::write(cache.join(&name), serde_json::to_vec(&request).unwrap()).unwrap();
            verify_frozen_inference_views(&paths, &state, &token).unwrap();
            let isolation = GeometryIsolation {
                archive_id: uuid::Uuid::new_v4(),
                base_identity: "base".into(),
                dataset_manifest_identity: "dataset".into(),
                pending_recipe_identity: "recipe".into(),
                complete: false,
            };
            let archive = paths
                .work
                .join("geometry-archive")
                .join(isolation.archive_id.to_string())
                .join("geometry-inference");
            isolate(&paths.project, &isolation, false, &token)
                .await
                .unwrap();
            let g = state.brush_training.geometry.as_mut().unwrap();
            g.bundle_upgrade = Some(geo::BundleUpgrade {
                from: pack.resource.into(),
                to: "a".repeat(64),
                isolation,
                qualification: None,
            });
            assert!(valid_upgrade_source(g));
            g.bundle_upgrade.as_mut().unwrap().qualification = Some(geo::ProbeResult::Qualified(0));
            assert!(!valid_upgrade_source(g));
            g.bundle_upgrade.as_mut().unwrap().qualification = None;
            verify_frozen_inference_views(&paths, &state, &token).unwrap();
            request.job_id = uuid::Uuid::new_v4().to_string();
            let conflicting = archive.join(format!("request-{}.json", request.job_id));
            request.device = inference::Device::WebGpu { index: 0 };
            std::fs::write(&conflicting, serde_json::to_vec(&request).unwrap()).unwrap();
            assert!(verify_frozen_inference_views(&paths, &state, &token).is_err());
            request.device = inference::Device::Cpu;
            request.resource_sha256 = WINDOWS_091.into();
            std::fs::write(&conflicting, serde_json::to_vec(&request).unwrap()).unwrap();
            assert!(verify_frozen_inference_views(&paths, &state, &token).is_err());
        }
    }

    #[tokio::test]
    async fn adopted_090_maps_still_need_the_original_adapter_and_every_file() {
        use crate::reconstruction::{direct_input, geometry};
        use ooo_splat_inference as inference;
        let temp = tempfile::tempdir().unwrap();
        let (paths, _) = super::super::legacy_work_order::tests::retained_dataset(temp.path());
        let token = CancellationToken::new();
        let state = windows_091_state();
        let mut g = state.brush_training.geometry.as_deref().unwrap().clone();
        g.resource_manifest = Some("resources.json".into());
        g.resource_sha256 = Some(WINDOWS_090.into());
        g.effective = g.effective.normals_only();
        assert!(!valid_upgrade_source(&g));
        let dataset = paths.brush.join("geometry/dataset");
        let input = direct_input::tests::fixture(&dataset, false);
        let model = direct_input::read_model(&input.model).unwrap();
        model.write(&dataset.join("sparse/0")).unwrap();
        let mut files = ["cameras.bin", "images.bin", "points3D.bin"]
            .map(|name| dataset.join("sparse/0").join(name))
            .to_vec();
        for folder in ["normals", "depths"] {
            std::fs::create_dir_all(dataset.join(folder)).unwrap();
            for view in geometry::views(&model).unwrap() {
                let path = dataset.join(folder).join(view.depth_name());
                geometry::Depth::from_pixel(64, 48, image::Luma([32768]))
                    .save(&path)
                    .unwrap();
                files.push(path);
                if folder == "normals" {
                    files.push(dataset.join("images").join(view.name));
                }
            }
        }
        let last = files.last().unwrap().clone();
        g.prepared = Some(geo::PreparedGeometry {
            view_policy: None,
            candidate_identity: None,
            version: geometry::ALGORITHM_VERSION,
            base_identity: "base".into(),
            dataset_relative: dataset.strip_prefix(&paths.project).unwrap().to_owned(),
            max_resolution: 64,
            files: files
                .iter()
                .map(|path| {
                    (
                        path.strip_prefix(&paths.project).unwrap().to_owned(),
                        inference::sha256(path).unwrap(),
                    )
                })
                .collect(),
        });
        assert_eq!(original_release(&g), None);
        assert!(valid_upgrade_source(&g));
        assert!(verify_original_device(&paths, &state, &g, &token)
            .await
            .is_err());
        let root = paths.logs.join("geometry-adapter-probe");
        std::fs::create_dir_all(&root).unwrap();
        let request = inference::Request {
            version: inference::PROTOCOL_VERSION,
            job_id: uuid::Uuid::new_v4().to_string(),
            resource_manifest: "resources.json".into(),
            resource_sha256: WINDOWS_090.into(),
            model_id: inference::MOGE2_MODEL_ID.into(),
            device: g.device,
            expected_adapter: g.expected_adapter.clone(),
            webgpu_binding: None,
            input_root: root.clone(),
            output_root: root.join("sessions"),
            model: inference::ModelRequest::Moge2 {
                images: vec![],
                normals: true,
            },
        };
        std::fs::write(
            root.join(format!("{}.json", request.job_id)),
            serde_json::to_vec(&request).unwrap(),
        )
        .unwrap();
        std::fs::write(
            paths.logs.join("geometry-adapter-probe.log"),
            serde_json::json!({
                "event":"adapterQualified","version":request.version,"jobId":request.job_id,
                "adapter":"A","index":1
            })
            .to_string(),
        )
        .unwrap();
        let prepared = g.prepared.as_ref().unwrap();
        for pack in CPU_091 {
            let mut cpu = cpu_091_state(pack).brush_training.geometry.unwrap();
            cpu.prepared = Some(prepared.clone());
            cpu.effective = g.effective;
            assert!(valid_upgrade_source(&cpu) && complete_release_cache(&cpu));
            cpu.brush_sha256 = Some("a".repeat(64));
            assert!(rebound_pack(&cpu) && complete_release_cache(&cpu));
            assert!(!valid_upgrade_source(&cpu));
        }
        for _ in 0..2 {
            assert_eq!(
                verify_original_device(&paths, &state, &g, &token)
                    .await
                    .unwrap(),
                Some(("A".into(), 1))
            );
            prepared
                .verify_async(&paths.project, g.effective, &token, true)
                .await
                .unwrap();
        }
        std::fs::write(last, b"changed").unwrap();
        assert!(prepared
            .verify_async(&paths.project, g.effective, &token, true)
            .await
            .is_err());
        g.device = inference::Device::WebGpu { index: 0 };
        assert!(verify_original_device(&paths, &state, &g, &token)
            .await
            .is_err());
        g.brush_sha256 = Some("c".repeat(64));
        assert!(!valid_upgrade_source(&g));
        g.resource_sha256 = Some(WINDOWS_091.into());
        assert!(rebound_pack(&g) && complete_release_cache(&g));
        assert!(verify_saved_brush(
            &paths,
            &state,
            &g,
            &temp.path().join("brush"),
            &"c".repeat(64)
        )
        .await
        .is_err());
        // The 0.9.1 adapter proof lives in the route, not a 0.9.0 log.
        assert_eq!(
            verify_original_device(&paths, &state, &g, &token)
                .await
                .unwrap(),
            Some(("A".into(), 0))
        );
        g.expected_adapter = Some("B".into());
        assert!(verify_original_device(&paths, &state, &g, &token)
            .await
            .is_err());
    }

    #[test]
    fn official_windows_090_lock_allows_only_authenticated_brush_and_worker_changes() {
        let old = include_bytes!("../../../tests/fixtures/moge/windows-0.9.0-resources.json");
        assert_eq!(format!("{:x}", Sha256::digest(old)), WINDOWS_090);
        assert!(upgrade_lock(old, WINDOWS_090_BRUSH, WINDOWS_090).unwrap());
        let mut value: serde_json::Value = serde_json::from_slice(old).unwrap();
        assert_eq!(value["brushSha256"], WINDOWS_090_BRUSH);
        value["worker"]["sha256"] = "a".repeat(64).into();
        let different_brush = "b".repeat(64);
        // Preserve worker-only upgrades as well as a distinct, authenticated
        // target digest. The latter is deliberately synthetic until R01 ships.
        for target in [WINDOWS_090_BRUSH, different_brush.as_str()] {
            value["brushSha256"] = target.into();
            let bytes = serde_json::to_vec(&value).unwrap();
            assert!(upgrade_lock(&bytes, target, WINDOWS_090).unwrap());
            assert!(!upgrade_lock(&bytes, &"c".repeat(64), WINDOWS_090).unwrap());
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
                "/platform",
                "/architecture",
                "/bundled",
                "/geometryComputeProtocol",
                "/worker/sha256",
            ] {
                let mut changed = value.clone();
                *changed.pointer_mut(pointer).unwrap() = "changed".into();
                assert!(
                    !upgrade_lock(&serde_json::to_vec(&changed).unwrap(), target, WINDOWS_090)
                        .unwrap(),
                    "{pointer}"
                );
            }
            let mut changed = value.clone();
            changed["brushSha256"] = "c".repeat(64).into();
            assert!(
                !upgrade_lock(&serde_json::to_vec(&changed).unwrap(), target, WINDOWS_090).unwrap()
            );
        }
    }

    #[test]
    fn upgrade_intent_binds_both_old_identities_until_final_commit() {
        let mut state = PipelineStateFile::created(Quality::Fast);
        let mut g = geo::rgb_checkpoint(Some(GeometryConfig::default()), false);
        g.resource_sha256 = Some(WINDOWS_090.into());
        g.brush_sha256 = Some(WINDOWS_090_BRUSH.into());
        assert!(original_windows_090(&g));
        let mut wrong_resource = g.clone();
        wrong_resource.resource_sha256 = Some("c".repeat(64));
        assert!(!original_windows_090(&wrong_resource));
        let mut wrong_brush = g.clone();
        wrong_brush.brush_sha256 = Some("c".repeat(64));
        assert!(!original_windows_090(&wrong_brush));
        state.brush_training.geometry = Some(g);
        let target = "a".repeat(64);
        let original_candidate = artifacts::candidate_recipe_identity(&state).unwrap();
        let pending = upgrade_recipe_identity(&state, &None, &target).unwrap();
        let mut rebound = state.clone();
        let new = rebound.brush_training.geometry.as_mut().unwrap();
        new.brush_sha256 = Some("b".repeat(64));
        assert_ne!(
            upgrade_recipe_identity(&rebound, &None, &target).unwrap(),
            pending
        );
        assert_ne!(
            artifacts::candidate_recipe_identity(&rebound).unwrap(),
            original_candidate
        );
        assert_eq!(
            artifacts::candidate_recipe_identity(&state).unwrap(),
            original_candidate
        );
        assert_ne!(
            upgrade_recipe_identity(&state, &None, &"c".repeat(64)).unwrap(),
            pending
        );
    }

    #[tokio::test]
    async fn adopted_rgb_requires_committed_isolation_and_a_matching_upgrade_receipt() {
        let temp = tempfile::tempdir().unwrap();
        let paths = ProjectPaths::existing(uuid::Uuid::new_v4(), temp.path().to_owned());
        let mut state = windows_091_state();
        state.generation_policy = Some(crate::pipeline::generation_policy::GenerationPolicy {
            geometry_assistance_enabled: Some(true),
            ..Default::default()
        });
        state.configuration = Some((*crate::presets::pipeline_optimization_config()).clone());
        state.configuration.as_mut().unwrap().geometry = Some(GeometryConfig::default());
        state.brush_training.dataset_identity = Some("base".into());
        state.artifact_manifests.entries.insert(
            "trainingDataset".into(),
            artifacts::ArtifactManifest {
                attempt_id: String::new(),
                upstream_identity: "parent".into(),
                expected_count: 2,
                semantic_identity: None,
                artifact_identity: "dataset".into(),
                files: vec![],
            },
        );
        let isolation = new_isolation(&state, "base".into()).unwrap();
        let mut g = state.brush_training.geometry.take().unwrap();
        g.alpha_channel_restricted = Some(false);
        g.effective = g.effective.disabled();
        g.resource_manifest = Some("resources.json".into());
        g.resource_sha256 = Some(WINDOWS_090.into());
        let kind = geo::MogeFailureKind::InferenceFailed;
        g.reason = Some(kind.code().into());
        g.rgb_fallback = Some(geo::RgbFallback {
            previous_reason: None,
            failure: MogeFailure {
                kind,
                detail: "failed".into(),
            },
            isolation,
        });
        assert!(!valid_upgrade_source(&g));
        g.rgb_fallback.as_mut().unwrap().isolation.complete = true;
        assert!(valid_upgrade_source(&g));
        assert_eq!(original_release(&g), None);
        state.brush_training.geometry = Some(g.clone());
        assert!(authorized_rgb(&state));
        for pack in CPU_091 {
            let mut cpu = state.clone();
            let saved = cpu.brush_training.geometry.as_mut().unwrap();
            saved.device = ooo_splat_inference::Device::Cpu;
            saved.expected_adapter = None;
            saved.compute_backend = Some(geo::capability::ComputeBackend::Cpu);
            saved.resource_sha256 = Some(pack.resource.into());
            saved.brush_sha256 = Some(pack.brush.into());
            assert!(valid_upgrade_source(saved) && complete_release_cache(saved));
            assert!(authorized_rgb(&cpu));
            let saved = cpu.brush_training.geometry.as_mut().unwrap();
            saved.rgb_fallback.as_mut().unwrap().isolation.complete = false;
            assert!(!complete_release_cache(saved));
            assert!(!authorized_rgb(&cpu));
        }
        let mut upgrade = new_isolation(&state, "base".into()).unwrap();
        upgrade.complete = true;
        g.bundle_upgrade = Some(geo::BundleUpgrade {
            from: WINDOWS_090.into(),
            to: WINDOWS_091.into(),
            isolation: upgrade,
            qualification: None,
        });
        assert!(!valid_upgrade_source(&g));
        g.resource_sha256 = Some(WINDOWS_091.into());
        assert!(complete_release_cache(&g));
        let brush = temp.path().join("brush");
        verify_saved_brush(&paths, &state, &g, &brush, WINDOWS_091_BRUSH)
            .await
            .unwrap();
        state.brush_training.dataset_identity = Some("other-base".into());
        assert!(!authorized_rgb(&state));
        assert!(
            verify_saved_brush(&paths, &state, &g, &brush, WINDOWS_091_BRUSH)
                .await
                .is_err()
        );
        g.bundle_upgrade.as_mut().unwrap().isolation.complete = false;
        assert!(!complete_release_cache(&g));
        g.bundle_upgrade.as_mut().unwrap().isolation.complete = true;
        g.bundle_upgrade.as_mut().unwrap().from = "a".repeat(64);
        assert!(!complete_release_cache(&g));
        g.bundle_upgrade = None;
        g.device = ooo_splat_inference::Device::Cpu;
        state.brush_training.geometry = Some(g);
        state.resolved_hardware = None;
        state.gpu_selection = None;
        assert!(verify_hardware(&state, None).is_err());
    }

    #[tokio::test]
    async fn bundle_isolation_replays_an_interrupted_archive_without_mixing_receipts() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path();
        let work = project.join("work");
        let maps = work.join("brush/geometry/dataset/normals");
        let base = work.join("brush/dataset");
        let inference = work.join("geometry-inference");
        for p in [&base, &maps, &inference] {
            std::fs::create_dir_all(p).unwrap();
            std::fs::write(p.join("frozen"), b"original").unwrap();
        }
        let record = GeometryIsolation {
            archive_id: uuid::Uuid::new_v4(),
            base_identity: "base".into(),
            dataset_manifest_identity: "manifest".into(),
            pending_recipe_identity: "old-recipe".into(),
            complete: false,
        };
        let archive = work
            .join("geometry-archive")
            .join(record.archive_id.to_string());
        std::fs::create_dir_all(&archive).unwrap();
        std::fs::rename(&inference, archive.join("geometry-inference")).unwrap();
        let cancel = CancellationToken::new();
        isolate(project, &record, false, &cancel).await.unwrap();
        isolate(project, &record, false, &cancel).await.unwrap();
        assert!(!maps.exists() && !inference.exists());
        for p in [
            base,
            archive.join("normals"),
            archive.join("geometry-inference"),
        ] {
            assert_eq!(std::fs::read(p.join("frozen")).unwrap(), b"original");
        }
        std::fs::create_dir(&inference).unwrap();
        assert!(isolate(project, &record, false, &cancel).await.is_err());
    }

    #[tokio::test]
    async fn moge_v3_rgb_fallback_keeps_storage_cap_and_initial_recipe() {
        use crate::engines::brush::BrushStorage;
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
            geometry_assistance_enabled: Some(true),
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
        let quantized = Some(BrushStorage::Quant16M8);
        let legacy = Some(crate::project::metadata::BrushExecutionOptions {
            version: 1,
            ..Default::default()
        });
        for (spent_retry, storage, options) in [
            (false, None, None),
            (true, None, None),
            (false, None, legacy),
            (true, None, legacy),
            (false, quantized, Some(Default::default())),
            (true, quantized, Some(Default::default())),
        ] {
            let mut state = PipelineStateFile::created(quality);
            state.configuration = Some((*crate::presets::pipeline_optimization_config()).clone());
            state.generation_policy = Some(policy);
            state.resolution_plan = Some(plan);
            state.brush_training.execution_options = options;
            // Legacy receipts may carry an unconditional cap even with retry
            // disabled. Quantized launches must stay uncapped throughout.
            let original = splat_budget::apply_current_budget(
                &mut state.brush_training,
                budget,
                template,
                memory,
                initial,
                true,
                storage,
            )
            .unwrap();
            let expected_cap = |request| if storage.is_some() { request } else { 976 };
            assert_eq!(
                original.preset.max_splats,
                Some(expected_cap(budget.requested_max_splats))
            );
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
            // A continuation under a new CLI still uses the recorded storage
            // (including absence) and the already spent retry.
            state.brush_training =
                serde_json::from_slice(&serde_json::to_vec(&state.brush_training).unwrap())
                    .unwrap();
            assert_eq!(state.brush_training.execution_options, options);
            assert_eq!(
                state.brush_training.launch_storage(),
                storage.unwrap_or(BrushStorage::Fp32)
            );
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
            assert_eq!(train.execution_options, options);
            assert_eq!(
                train.launch_storage(),
                storage.unwrap_or(BrushStorage::Fp32)
            );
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
                expected_cap(new_budget.requested_max_splats)
            };
            assert_eq!(actual.preset.max_splats, Some(expected));
            assert_eq!(train.initial_resolved, Some(original));
            assert_eq!(evidence.storage, storage);
            assert_eq!(evidence.hardware_cap, storage.is_none().then_some(976));
            assert_eq!(evidence.retry_max_splats, spent_retry.then_some(800));
            assert_eq!(evidence.effective_max_splats, expected);
            assert_eq!(train.oom_retry_used, spent_retry);
            assert_eq!(train.oom_retry_started, spent_retry);
            assert_eq!(train.oom_retry_source_count, spent_retry.then_some(1000));
            assert_eq!(
                splat_budget::verify_launch_limit(
                    &train,
                    actual,
                    memory,
                    initial,
                    quality,
                    storage.is_none()
                )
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
        let policy = GenerationPolicy {
            version: 8,
            geometry_assistance_enabled: Some(true),
            ..Default::default()
        };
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
