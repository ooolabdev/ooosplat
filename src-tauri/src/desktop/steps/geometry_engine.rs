//! Compiled as pipeline::standalone_geometry so the stage adapters can use
//! the pipeline-private validators and preparation code without making raw
//! engine dispatch, project checkpoints or event sinks externally callable.
use super::{
    artifacts, brush_initialization,
    generation_policy::GenerationPolicy,
    geometry_compute,
    geometry_supervision::{self as supervision, GeometryCheckpoint, Preparation},
};
use crate::{
    engines::{gpu_selection::ResolvedHardwarePlan, EnginePaths},
    error::{Result, SplatError},
    presets::pipeline_optimization_config,
    process::ProcessManager,
    reconstruction::geometry::{self, GeometryConfig},
};
use std::path::Path;
use tokio_util::sync::CancellationToken;

pub(crate) fn validate_sfm_database(
    db: &rusqlite::Connection,
    cancel: &CancellationToken,
) -> Result<()> {
    artifacts::read_database_summary(db, cancel).map(drop)
}

pub(crate) fn verify_sparse_initialization(
    root: &Path,
    dataset: &Path,
    cancel: &CancellationToken,
) -> Result<()> {
    brush_initialization::verify_before_start(
        root,
        dataset,
        &brush_initialization::InitializationContract::SparsePoints,
        cancel,
    )
}

pub(crate) async fn rgb_cli(
    engines: &EnginePaths,
    process: &ProcessManager,
    logs: &Path,
) -> Result<Option<GeometryConfig>> {
    let mut rgb = supervision::rgb_checkpoint(pipeline_optimization_config().geometry, true);
    rgb.bind_engine_for_launch(&engines.brush, process, logs)
        .await?;
    Ok(rgb.cli())
}

fn unavailable(detail: impl Into<String>) -> SplatError {
    SplatError::GeometryUnavailable {
        detail: detail.into(),
    }
}

/// The desktop owns the execution slot. Qualification may reuse its existing
/// device-bound receipt, just as in the normal generation path. There is no
/// implicit RGB fallback for a command that explicitly requested geometry.
pub(crate) async fn prepare(
    engines: &EnginePaths,
    process: &ProcessManager,
    hardware: &ResolvedHardwarePlan,
    root: &Path,
    identity: String,
    max_resolution: u32,
    normals_only: bool,
) -> Result<Box<GeometryCheckpoint>> {
    let cancel = process.child_token();
    geometry::cancelled(&cancel)?;
    let recipe = supervision::assistance_config(pipeline_optimization_config().geometry)?;
    let recipe = if normals_only {
        recipe.normals_only()
    } else {
        recipe
    };
    let policy = GenerationPolicy {
        geometry_assistance_enabled: Some(true),
        ..Default::default()
    }
    .for_new_task();
    let admission = Box::pin(supervision::capability::check_selection(
        engines,
        &hardware.selection,
        normals_only,
        false,
        None,
        false,
        Some(&cancel),
    ))
    .await;
    geometry::cancelled(&cancel)?;
    let route = admission.map_err(|issue| unavailable(issue.detail()))?;
    let logs = root.join("logs");
    let probe = supervision::RunProbe::default();
    let (checkpoint, failure) = Box::pin(supervision::resolve(
        Some(recipe),
        engines,
        Some(hardware),
        process,
        &logs,
        Some(&route),
        &probe,
    ))
    .await?;
    if let Some(failure) = failure {
        return Err(unavailable(failure.detail));
    }
    let mut checkpoint = checkpoint
        .filter(|value| value.active() && value.effective == recipe)
        .ok_or_else(|| unavailable("未能绑定已验证的几何辅助配方"))?;
    let mut compute =
        geometry_compute::Context::resolve(engines, Some(hardware.clone()), root, &checkpoint)
            .await;
    compute.policy = policy.geometry_view_policy;
    let result = Box::pin(supervision::prepare(
        &checkpoint,
        root,
        &root.join("dataset"),
        identity,
        None,
        supervision::CalibrationPolicy::for_inputs(None, recipe),
        max_resolution,
        &logs,
        process,
        None,
        true,
        &compute,
        &probe,
    ))
    .await?;
    checkpoint.prepared = Some(match result {
        Preparation::Ready(prepared) => prepared,
        Preparation::Isolated(failure) => return Err(unavailable(failure.detail)),
        Preparation::CpuRequired { reason, detail } => {
            supervision::capability::invalidate(&hardware.selection);
            return Err(unavailable(format!(
                "WebGPU runtime computation failed: {reason}\n{detail}"
            )));
        }
    });
    geometry::cancelled(&cancel)?;
    Ok(checkpoint)
}
