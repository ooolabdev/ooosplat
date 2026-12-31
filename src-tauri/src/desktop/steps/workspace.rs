//! Shared file and device boundaries for the desktop's standalone operations.
use crate::{
    engines::{
        gpu_selection::{self, ResolvedHardwarePlan},
        health, ColmapAccelerationStatus, EnginePaths,
    },
    error::SplatError,
    pipeline::geometry_supervision,
    presets::spawn_pipeline_blocking,
    tasks::{Result, ServiceError},
};
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

pub(super) fn invalid(message: impl Into<String>) -> ServiceError {
    ServiceError::new("INVALID_ARGUMENT", message)
}

pub(super) fn unsupported(message: impl Into<String>) -> ServiceError {
    ServiceError::new("UNSUPPORTED_INPUT", message)
}

pub(super) fn missing(what: impl Into<String>) -> ServiceError {
    let what = what.into();
    let mut error = ServiceError::new("MISSING_UPSTREAM", format!("缺少上游产物：{what}"));
    error.details = Some(json!({ "missing": [what] }));
    error
}

pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    spawn_pipeline_blocking(work)
        .await
        .map_err(|e| ServiceError::new("TASK_ERROR", e.to_string()))?
}

pub(super) fn check_cancel(cancel: &CancellationToken) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(SplatError::Cancelled.into());
    }
    Ok(())
}

/// Reject symlinks and Windows reparse points at *every* component, even
/// for a missing leaf. The root itself has already been authorized by the host.
pub(super) fn child(root: &Path, relative: impl AsRef<Path>) -> Result<PathBuf> {
    #[cfg(windows)]
    if relative
        .as_ref()
        .as_os_str()
        .as_encoded_bytes()
        .contains(&b':')
    {
        return Err(ServiceError::new(
            "PATH_NOT_AUTHORIZED",
            "步骤路径不接受备用数据流",
        ));
    }
    geometry_supervision::owned(root, relative.as_ref()).map_err(|error| match error {
        SplatError::Io(error) => error.into(),
        _ => ServiceError::new("PATH_NOT_AUTHORIZED", "步骤目录包含重定向或无效路径"),
    })
}

pub(super) fn required_file(root: &Path, relative: impl AsRef<Path>) -> Result<PathBuf> {
    let relative = relative.as_ref();
    let path = child(root, relative)?;
    if !path.try_exists()? {
        return Err(missing(relative.display().to_string()));
    }
    if !path.is_file() || path.metadata()?.len() == 0 {
        return Err(unsupported(format!(
            "无效或空的文件：{}",
            relative.display()
        )));
    }
    Ok(path)
}

/// Preflight can run before the host allocates its working directory.
/// Execution *requires* an existing empty directory. Neither path is cleaned.
pub(super) fn check_paths(input: &Path, output: &Path, preflight: bool) -> Result<()> {
    if !input.is_absolute() || !output.is_absolute() {
        return Err(invalid("步骤输入和输出必须是绝对路径"));
    }
    // Check before canonicalizing the requested paths. Otherwise a junction
    // or symlink higher up the tree would disappear during preflight.
    for path in [input, output] {
        let anchor = path
            .ancestors()
            .last()
            .ok_or_else(|| invalid("无效的步骤目录"))?;
        let relative = path
            .strip_prefix(anchor)
            .map_err(|_| invalid("无效的步骤目录"))?;
        child(anchor, relative)?;
    }
    if !input.try_exists()? {
        return Err(missing("input"));
    }
    if !input.is_dir() {
        return Err(unsupported("步骤输入必须是目录"));
    }
    let source = input.canonicalize()?;
    let target = if preflight {
        if output.try_exists()? {
            return Err(ServiceError::new("OUTPUT_EXISTS", "选择新的输出目录"));
        }
        let parent = output
            .parent()
            .filter(|p| p.is_dir())
            .ok_or_else(|| invalid("输出路径的上级目录必须存在"))?;
        parent.canonicalize()?.join(
            output
                .file_name()
                .ok_or_else(|| invalid("无效的输出目录"))?,
        )
    } else if output.try_exists()? {
        if !output.is_dir() || fs::read_dir(output)?.next().transpose()?.is_some() {
            return Err(ServiceError::new(
                "OUTPUT_NOT_EMPTY",
                "步骤输出必须是新空目录",
            ));
        }
        output.canonicalize()?
    } else {
        return Err(invalid("宿主尚未分配步骤工作目录"));
    };
    if source.starts_with(&target) || target.starts_with(&source) {
        return Err(invalid("步骤输入、输出目录不可相同或互相嵌套"));
    }
    Ok(())
}

/// Open the destination exactly once with create_new. A copy is necessary:
/// SQLite may update its database and sidecars even during a mapper run.
pub(super) fn copy_new(source: &Path, target: &Path, cancel: &CancellationToken) -> Result<()> {
    check_cancel(cancel)?;
    let mut from = File::open(source)?;
    let before = from.metadata()?;
    if !before.is_file() {
        return Err(unsupported("输入不是普通文件"));
    }
    let mut to = File::create_new(target)?;
    let mut buffer = vec![0; 256 * 1024];
    let mut copied = 0u64;
    loop {
        check_cancel(cancel)?;
        let n = from.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        to.write_all(&buffer[..n])?;
        copied += n as u64;
    }
    let after = source.metadata()?;
    if copied != before.len() || after.len() != copied || before.modified()? != after.modified()? {
        return Err(ServiceError::new("INPUT_CHANGED", "复制期间输入发生了变化"));
    }
    Ok(())
}

pub(super) fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

pub(super) fn check_gpu_id(gpu: Option<&str>) -> Result<()> {
    if gpu.is_some_and(|id| id.trim().is_empty() || id.chars().any(char::is_control)) {
        return Err(invalid("--gpu 需要桌面设备列表中的设备 ID"));
    }
    Ok(())
}

pub(super) struct Device {
    pub plan: ResolvedHardwarePlan,
    pub acceleration: ColmapAccelerationStatus,
}

pub(crate) async fn requested_gpu(
    engines: &EnginePaths,
    gpu: Option<&str>,
) -> Result<Option<gpu_selection::GpuSelection>> {
    let Some(id) = gpu else { return Ok(None) };
    let inventory = gpu_selection::inventory(engines, false).await?;
    let selection = inventory
        .devices
        .iter()
        .find(|device| device.local_device_id == id)
        .ok_or_else(|| ServiceError::new("GPU_SELECTION_UNAVAILABLE", "所选设备不可用"))?
        .selection();
    Ok(Some(selection))
}

impl Device {
    pub async fn resolve(engines: &EnginePaths, gpu: Option<&str>) -> Result<Self> {
        let requested = requested_gpu(engines, gpu).await?;
        let automatic = health::check_colmap_acceleration(engines).await;
        let (plan, acceleration) =
            gpu_selection::resolve(engines, requested.as_ref(), automatic).await?;
        Ok(Self { plan, acceleration })
    }

    pub fn receipt(&self) -> Value {
        json!({ "hardware": self.plan, "acceleration": self.acceleration })
    }
}
