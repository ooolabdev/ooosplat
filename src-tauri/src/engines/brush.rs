use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    engines::ColmapAccelerationStatus,
    error::{Result, SplatError},
    presets::BrushTrainingPreset,
    process::{ProcessManager, ProcessObserver, ProcessOutput, ProcessSpec},
};

const BRUSH_GPU_LOG_FILTER: &str =
    "brush_cli=info,brush_process=info,cubecl_wgpu=info,burn_wgpu=info";

/// Capabilities verified against OOOBrush 9a811038d3727917220a8d26f251f13364fc7ba8.
/// Its COLMAP reader and renderer both apply these distortion models. A matching
/// name/version string is not sufficient: custom runtimes retain conversion.
pub(crate) fn supports_native_colmap(executable: &Path, model_id: u32) -> bool {
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() {
        return matches!(model_id, 0 | 1 | 2 | 3 | 4 | 6);
    }
    native_colmap_capability().is_some_and(|c| c.native_colmap_model_ids.contains(&model_id))
        && is_pinned_runtime(executable)
}

pub(crate) fn pinned_sha256(sha: &str) -> bool {
    #[cfg(feature = "e2e")]
    if crate::testing::enabled() {
        return crate::testing::pinned_geometry_brush_digest(sha);
    }
    pinned_release_sha256(sha)
}

/// The build-time release lock, without the synthetic E2E runtime exception.
pub(crate) fn pinned_release_sha256(sha: &str) -> bool {
    native_colmap_capability().is_some_and(|c| {
        c.release(std::env::consts::OS).is_some()
            && c.runtime_binary_sha256.eq_ignore_ascii_case(sha)
    })
}

pub(super) fn locked_release_tag() -> Option<&'static str> {
    let capability = native_colmap_capability()?;
    capability.release(std::env::consts::OS)?;
    capability.release_tag.as_deref()
}

type BrushBinaryIdentity = (PathBuf, u64, std::time::SystemTime);
static RUNTIME_CACHE: std::sync::OnceLock<std::sync::Mutex<Option<(BrushBinaryIdentity, bool)>>> =
    std::sync::OnceLock::new();
fn binary_identity(executable: &Path) -> Option<BrushBinaryIdentity> {
    let path = std::fs::canonicalize(executable).ok()?;
    let m = std::fs::metadata(&path).ok()?;
    if !m.is_file() {
        return None;
    }
    Some((path, m.len(), m.modified().ok()?))
}
fn brush_release_for_version(
    version: Option<&str>,
) -> Option<crate::pipeline::run_observation::EngineRelease> {
    use crate::pipeline::run_observation::EngineRelease;
    match version {
        Some("1.1.0") => Some(EngineRelease::Brush110),
        Some("1.2.0") => Some(EngineRelease::Brush120),
        Some("1.3.0") => Some(EngineRelease::Brush130),
        _ => None,
    }
}
fn observed_brush_release(
    executable: &Path,
) -> Option<crate::pipeline::run_observation::EngineRelease> {
    let release = native_colmap_capability()?.release(std::env::consts::OS)?;
    let identity = binary_identity(executable)?;
    let cache = RUNTIME_CACHE.get()?.lock().ok()?;
    cache
        .as_ref()
        .filter(|(key, ok)| *ok && *key == identity)
        .map(|_| release)
}

pub(crate) fn is_pinned_runtime(executable: &Path) -> bool {
    let Some(capability) = native_colmap_capability() else {
        return false;
    };
    let Some(identity) = binary_identity(executable) else {
        return false;
    };
    let mut cache = RUNTIME_CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if let Some((previous, verified)) = cache.as_ref() {
        if *previous == identity {
            return *verified;
        }
    }
    let verified = verified_native_binary(&identity.0, &capability.runtime_binary_sha256);
    *cache = Some((identity, verified));
    verified
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NativeColmapCapability {
    version: Option<String>,
    release_tag: Option<String>,
    target: Option<String>,
    runtime_binary_sha256: String,
    native_colmap_model_ids: Vec<u32>,
}

impl NativeColmapCapability {
    fn release(&self, os: &str) -> Option<crate::pipeline::run_observation::EngineRelease> {
        let target = match os {
            "windows" => "x86_64-pc-windows-msvc",
            "linux" => "x86_64-unknown-linux-gnu",
            "macos" => "aarch64-apple-darwin",
            _ => return None,
        };
        if self.target.as_deref()? != target
            || self.release_tag.as_deref()?.strip_prefix("ooo-v")? != self.version.as_deref()?
        {
            return None;
        }
        brush_release_for_version(self.version.as_deref())
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
const PLATFORM_ENGINE_MANIFEST: &str = include_str!("../../../engines/manifest.json");
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const PLATFORM_ENGINE_MANIFEST: &str = include_str!("../../../engines/manifest.linux.json");
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const PLATFORM_ENGINE_MANIFEST: &str = include_str!("../../../engines/manifest.macos.json");
#[cfg(not(any(
    all(target_os = "windows", target_arch = "x86_64"),
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64")
)))]
const PLATFORM_ENGINE_MANIFEST: &str = "{}";

fn parse_native_colmap_capability(manifest: &str) -> Option<NativeColmapCapability> {
    let manifest = serde_json::from_str::<serde_json::Value>(manifest).ok()?;
    let brush =
        manifest.get("brush").or_else(|| {
            manifest.get("engines")?.as_array()?.iter().find(|engine| {
                engine.get("name").and_then(serde_json::Value::as_str) == Some("Brush")
            })
        })?;
    let capability = serde_json::from_value::<NativeColmapCapability>(brush.clone()).ok()?;
    if capability.runtime_binary_sha256.len() != 64
        || !capability
            .runtime_binary_sha256
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
        || capability.native_colmap_model_ids.is_empty()
    {
        return None;
    }
    let mut models = capability.native_colmap_model_ids.clone();
    models.sort_unstable();
    models.dedup();
    if models != capability.native_colmap_model_ids {
        return None;
    }
    Some(capability)
}

fn native_colmap_capability() -> Option<&'static NativeColmapCapability> {
    static CAPABILITY: std::sync::OnceLock<Option<NativeColmapCapability>> =
        std::sync::OnceLock::new();
    CAPABILITY
        .get_or_init(|| parse_native_colmap_capability(PLATFORM_ENGINE_MANIFEST))
        .as_ref()
}

fn verified_native_binary(path: &Path, expected: &str) -> bool {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    // Do not automatically widen capability claims when runtime manifests are
    // updated. Review the exact reader/renderer before adding another digest.
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => hash.update(&buffer[..read]),
            Err(_) => return false,
        }
    }
    format!("{:x}", hash.finalize()).eq_ignore_ascii_case(expected)
}
pub(super) const REQUIRED_CLI_FLAGS: &[&str] = &[
    "--total-train-iters",
    "--max-resolution",
    "--refine-every",
    "--max-splats",
    "--growth-grad-threshold",
    "--growth-select-fraction",
    "--growth-stop-iter",
    "--growth-start-iter",
    "--sh-degree",
    "--export-every",
    "--export-path",
    "--export-name",
];
pub(crate) const GEOMETRY_CLI_FLAGS: &[&str] = &[
    "--geometry-supervision",
    "--geometry-orientation",
    "--geometry-free-space",
    "--geometry-depth-distortion",
    "--geometry-orientation-weight",
    "--geometry-free-space-weight",
    "--geometry-depth-distortion-weight",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrushGpuLaunchPolicy {
    pub(crate) physical: Option<ooo_splat_inference::PhysicalAdapter>,
    pub(crate) allow_missing_pci: bool,
    expected_device_name: Option<String>,
    force_first_discrete_gpu: bool,
    explicit_cubecl_device: Option<String>,
    known_memory_mb: Option<u64>,
    disable_amd_switchable_graphics: bool,
    selection_reason: &'static str,
}

/// The storage recipe includes the associated tile-sort scratch budget.
/// FP32 retains the original arguments, including on pre-quantization CLIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum BrushStorage {
    #[serde(rename = "fp32")]
    Fp32,
    #[serde(rename = "quant16-m8")]
    Quant16M8,
}

impl BrushStorage {
    fn configure(self, args: &mut Vec<OsString>, environment: &mut Vec<(OsString, OsString)>) {
        if self == Self::Quant16M8 {
            // quant16-m8 already enables compact SH gradients. Do not force
            // the serial loader used for controlled training comparisons.
            args.extend(["--sh-storage".into(), "quant16-m8".into()]);
            environment.push(("BRUSH_TILE_SORT_BUDGET_MIB".into(), "32".into()));
        }
    }
}

pub struct BrushTrainingOptions<'a> {
    pub storage: BrushStorage,
    /// Observation only; does not change command-line arguments.
    pub oom_retry: bool,
    /// None means the runtime is an older CLI without geometry flags.
    pub geometry: Option<crate::reconstruction::geometry::GeometryConfig>,
    pub init_sh_degree: Option<u32>,
    pub alpha_mode: Option<&'static str>,
    /// SHA-256 of the approved dataset signature, not a guess based on files
    /// which may have disappeared since the prepared checkpoint.
    pub expected_mask_signature: Option<&'a str>,
    pub warm: Option<crate::pipeline::reshoot::WarmStartParameters>,
    pub preset: BrushTrainingPreset,
    pub panorama: bool,
    pub log_path: PathBuf,
    pub gpu_launch_policy: &'a BrushGpuLaunchPolicy,
}

impl BrushGpuLaunchPolicy {
    pub fn from_acceleration(acceleration: &ColmapAccelerationStatus) -> Self {
        Self::resolve(cfg!(windows), acceleration)
    }

    pub fn from_hardware_plan(
        acceleration: &ColmapAccelerationStatus,
        hardware: Option<&crate::engines::gpu_selection::ResolvedHardwarePlan>,
    ) -> Self {
        let Some(hardware) = hardware else {
            return Self::from_acceleration(acceleration);
        };
        Self {
            physical: None,
            allow_missing_pci: false,
            expected_device_name: Some(hardware.device_name.clone()),
            force_first_discrete_gpu: false,
            explicit_cubecl_device: Some(hardware.brush_device.clone()),
            known_memory_mb: (hardware.selection_confidence
                != crate::engines::gpu_selection::SelectionConfidence::Ordered)
                .then_some(hardware.brush_total_memory_mb)
                .flatten(),
            // Inventory probing does not hide adapters. Preserve that exact
            // set and ordering for execution; the explicit CubeCL selector
            // chooses the requested device.
            disable_amd_switchable_graphics: false,
            selection_reason: "explicit_user_selection",
        }
    }

    /// COLMAP's selected GPU is not necessarily Brush's default adapter in a
    /// multi-GPU topology. Do not give panoramas a large VRAM budget when the
    /// launch policy cannot identify the training device.
    pub fn known_training_memory_mb(&self, acceleration: &ColmapAccelerationStatus) -> Option<u64> {
        if self.explicit_cubecl_device.is_some() {
            return self.known_memory_mb;
        }
        self.expected_device_name.as_ref().and_then(|expected| {
            acceleration
                .device
                .as_ref()
                .filter(|device| &device.name == expected)
                .and_then(|_| acceleration.usable_gpu_total_memory_mb())
        })
    }

    fn resolve(is_windows: bool, acceleration: &ColmapAccelerationStatus) -> Self {
        let selected = acceleration.device.as_ref();
        let unambiguous_single_nvidia = is_windows
            && acceleration.use_gpu()
            && acceleration.detected_nvidia_device_count == 1
            && selected.is_some_and(|device| device.index == 0);
        let selection_reason = if unambiguous_single_nvidia {
            "single_nvidia_discrete_gpu"
        } else if !is_windows {
            "non_windows_default"
        } else if !acceleration.use_gpu() {
            "no_compatible_nvidia_gpu"
        } else {
            "ambiguous_multi_gpu_topology"
        };

        Self {
            physical: None,
            allow_missing_pci: false,
            expected_device_name: if unambiguous_single_nvidia {
                selected.map(|device| device.name.clone())
            } else {
                None
            },
            force_first_discrete_gpu: unambiguous_single_nvidia,
            explicit_cubecl_device: None,
            known_memory_mb: None,
            disable_amd_switchable_graphics: unambiguous_single_nvidia,
            selection_reason,
        }
    }

    fn environment(&self) -> Vec<(OsString, OsString)> {
        self.environment_with_rust_log(std::env::var_os("RUST_LOG"))
    }

    fn environment_with_rust_log(
        &self,
        existing_rust_log: Option<OsString>,
    ) -> Vec<(OsString, OsString)> {
        let mut environment = Vec::new();
        if let Some(device) = self.explicit_cubecl_device.as_ref() {
            environment.push((
                OsString::from("CUBECL_WGPU_DEFAULT_DEVICE"),
                OsString::from(device),
            ));
        } else if self.force_first_discrete_gpu {
            environment.push((
                OsString::from("CUBECL_WGPU_DEFAULT_DEVICE"),
                OsString::from("DiscreteGpu(0)"),
            ));
        }
        if self.disable_amd_switchable_graphics {
            environment.push((
                OsString::from("DISABLE_LAYER_AMD_SWITCHABLE_GRAPHICS_1"),
                OsString::from("1"),
            ));
        }
        let rust_log = match existing_rust_log {
            Some(value) if !value.is_empty() => {
                let mut combined = value;
                combined.push(",");
                combined.push(BRUSH_GPU_LOG_FILTER);
                combined
            }
            _ => OsString::from(BRUSH_GPU_LOG_FILTER),
        };
        environment.push((OsString::from("RUST_LOG"), rust_log));
        if std::env::var_os("RUST_BACKTRACE").is_none() {
            environment.push((OsString::from("RUST_BACKTRACE"), OsString::from("1")));
        }
        environment
    }

    pub fn log_summary(&self) -> String {
        format!(
            "backend=Vulkan selection={} expectedDevice={} cubeclDevice={} amdSwitchableLayerDisabled={}",
            self.selection_reason,
            self.expected_device_name.as_deref().unwrap_or("unverified"),
            self.explicit_cubecl_device.as_deref().unwrap_or(if self.force_first_discrete_gpu {
                "DiscreteGpu(0)"
            } else {
                "automatic"
            }),
            self.disable_amd_switchable_graphics
        )
    }

    fn expected_device_name(&self) -> Option<&str> {
        self.explicit_cubecl_device
            .as_ref()
            .and(self.expected_device_name.as_deref())
    }
}

fn observed_wgpu_device(line: &str) -> Option<String> {
    // The locked OOOBrush build emits this only after CubeCL has created the
    // compute server on the adapter that will actually train. Do not parse a
    // generic AdapterInfo entry: startup diagnostics may enumerate adapters
    // that were considered but not selected.
    if !line.contains("Created wgpu compute server on device AdapterInfo") {
        return None;
    }
    let marker = "AdapterInfo { name: \"";
    let value = line.split_once(marker)?.1;
    value.split_once('"').map(|(name, _)| name.to_owned())
}

fn same_device_name(left: &str, right: &str) -> bool {
    let normalized = |value: &str| {
        value
            .chars()
            .filter(|character| character.is_ascii_alphanumeric())
            .map(|character| character.to_ascii_lowercase())
            .collect::<String>()
    };
    normalized(left) == normalized(right)
}

fn train_args(
    dataset: &Path,
    output_directory: &Path,
    preset: BrushTrainingPreset,
) -> Vec<OsString> {
    let mut args = vec![
        OsString::from("--total-train-iters"),
        preset.total_steps.to_string().into(),
        OsString::from("--max-resolution"),
        preset.max_resolution.to_string().into(),
        OsString::from("--refine-every"),
        preset.refine_every.to_string().into(),
    ];
    if let Some(max_splats) = preset.max_splats {
        args.extend([
            OsString::from("--max-splats"),
            max_splats.to_string().into(),
        ]);
    }
    if let Some(densification) = preset.densification {
        args.extend([
            OsString::from("--growth-grad-threshold"),
            densification.growth_grad_threshold.to_string().into(),
            OsString::from("--growth-select-fraction"),
            densification.growth_select_fraction.to_string().into(),
            OsString::from("--growth-stop-iter"),
            densification.growth_stop_iter.to_string().into(),
        ]);
    }
    if dataset.join("manifest.json").is_file() && dataset.join("signature.json").is_file() {
        args.extend(["--max-scene-batch-cache-size".into(), "2GiB".into()]);
    }
    args.extend([
        OsString::from("--export-every"),
        preset.total_steps.to_string().into(),
        OsString::from("--export-path"),
        output_directory.into(),
        OsString::from("--export-name"),
        OsString::from("final.ply.tmp"),
        dataset.into(),
    ]);
    args
}

fn train_args_for_mode(
    dataset: &Path,
    output_directory: &Path,
    preset: BrushTrainingPreset,
    panorama: bool,
) -> Vec<OsString> {
    let mut args = train_args(dataset, output_directory, preset);
    if panorama {
        // Pin these defaults for the versioned panorama recipe only.
        args.splice(
            0..0,
            ["--growth-start-iter", "0", "--sh-degree", "3"].map(OsString::from),
        );
    }
    args
}

pub fn require_verified_cli(executable: &Path) -> Result<()> {
    if executable.is_file() {
        Ok(())
    } else {
        Err(SplatError::EngineMissing(executable.display().to_string()))
    }
}

pub(crate) async fn require_foreground_cli(
    executable: &Path,
    manager: &ProcessManager,
) -> Result<()> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<BrushBinaryIdentity>>> =
        std::sync::OnceLock::new();
    let identity = binary_identity(executable)
        .ok_or_else(|| SplatError::EngineMissing(executable.display().to_string()))?;
    if CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .as_ref()
        == Some(&identity)
    {
        return Ok(());
    }
    let output = manager
        .clone()
        .with_output_capture_limit(256 * 1024)
        .run(ProcessSpec {
            executable: executable.to_owned(),
            args: vec!["--help".into()],
            working_directory: None,
            log_path: None,
            observer: None,
        })
        .await?;
    if !output.success
        || !output
            .stdout
            .split_whitespace()
            .chain(output.stderr.split_whitespace())
            .any(|flag| flag == "--foreground-masks")
    {
        return Err(SplatError::UnsupportedEngine(
            "Brush foreground masks".into(),
        ));
    }
    if binary_identity(executable).as_ref() != Some(&identity) {
        return Err(SplatError::UnsupportedEngine(
            "Brush foreground masks".into(),
        ));
    }
    *CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = Some(identity);
    Ok(())
}

pub async fn train(
    executable: &Path,
    dataset: &Path,
    output_directory: &Path,
    options: BrushTrainingOptions<'_>,
    manager: &ProcessManager,
    observer: Option<ProcessObserver>,
) -> Result<PathBuf> {
    if manager.child_token().is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    if options.storage == BrushStorage::Quant16M8
        && !super::health::brush_cli(executable, manager, None)
            .await?
            .quant16_m8
    {
        return Err(SplatError::UnsupportedEngine(
            "Saved Brush training requires --sh-storage quant16-m8".into(),
        ));
    }
    let root = dataset.to_owned();
    let token = manager.child_token();
    let expected_signature = options.expected_mask_signature.map(str::to_owned);
    let strict_foreground = crate::presets::spawn_pipeline_blocking(move || {
        let manifest = crate::pipeline::training_masks::verified_manifest(&root, &token)?;
        if let Some(expected) = expected_signature {
            if manifest.is_none()
                || crate::video::panorama::fingerprint_cancellable(
                    &root.join("inputs-dataset.json"),
                    &token,
                )? != expected
            {
                return Err(SplatError::Process(
                    crate::pipeline::material_masks::IDENTITY_ERROR.into(),
                ));
            }
        }
        Ok::<_, SplatError>(manifest.is_some_and(|manifest| !manifest.foreground.is_empty()))
    })
    .await
    .map_err(|error| SplatError::Process(error.to_string()))??;
    if strict_foreground {
        if options.alpha_mode.is_some() {
            return Err(SplatError::Process(
                crate::pipeline::material_masks::IDENTITY_ERROR.into(),
            ));
        }
        require_foreground_cli(executable, manager).await?;
    }
    tokio::fs::create_dir_all(output_directory).await.map_err(SplatError::from)
        .map_err(|error| error.with_io_diagnostic(
            "training_preparation_operation=prepare_brush_output\npath_role=brush_output\nio_substep=create_directory"
        ))?;
    let candidate = output_directory.join("final.ply.tmp");
    let alternate = output_directory.join("final.ply.tmp.ply");
    for partial in [&candidate, &alternate] {
        match tokio::fs::symlink_metadata(partial).await {
            Ok(_) => tokio::fs::remove_file(partial).await.map_err(SplatError::from)
                .map_err(|error| error.with_io_diagnostic(
                    "training_preparation_operation=prepare_brush_output\npath_role=brush_candidate\nio_substep=remove_incomplete_candidate"
                ))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
            Err(error) => return Err(SplatError::Io(error).with_io_diagnostic(
                "training_preparation_operation=prepare_brush_output\npath_role=brush_candidate\nio_substep=inspect_incomplete_candidate"
            )),
        }
    }
    let mut environment = options.gpu_launch_policy.environment();
    let mut args = train_args_for_mode(
        dataset,
        output_directory,
        options.preset,
        options.panorama && options.warm.is_none(),
    );
    options.storage.configure(&mut args, &mut environment);
    if strict_foreground {
        args.push("--foreground-masks".into());
    }
    if let Some(geometry) = options.geometry {
        geometry.validate().map_err(SplatError::Process)?;
        args.extend(geometry.cli_args());
    }
    if let Some(degree) = options.init_sh_degree.filter(|_| options.warm.is_none()) {
        if degree > 3 {
            return Err(SplatError::Process(
                "Unsupported initialization SH degree".into(),
            ));
        }
        // Preserve the trusted initialization's SH without applying the legacy warm recipe.
        if let Some(index) = args.iter().position(|a| a == "--sh-degree") {
            args[index + 1] = degree.to_string().into();
        } else {
            args.extend(["--sh-degree".into(), degree.to_string().into()]);
        }
    }
    if let Some(mode) = options.alpha_mode {
        args.extend([OsString::from("--alpha-mode"), OsString::from(mode)]);
    }
    if let Some(warm) = options.warm {
        args.splice(
            0..0,
            [
                ("--growth-start-iter", warm.growth_start.to_string()),
                ("--sh-degree", warm.sh_degree.to_string()),
                ("--lr-mean", warm.lr_mean.to_string()),
                ("--lr-mean-end", warm.lr_mean_end.to_string()),
                ("--lr-coeffs-dc", warm.lr_coeffs_dc.to_string()),
                ("--lr-opac", warm.lr_opac.to_string()),
                ("--lr-scale", warm.lr_scale.to_string()),
                ("--lr-rotation", warm.lr_rotation.to_string()),
                ("--mean-noise-weight", warm.mean_noise_weight.to_string()),
            ]
            .into_iter()
            .flat_map(|(key, value)| [OsString::from(key), OsString::from(value)]),
        );
    }
    let evidence = std::sync::Arc::new(std::sync::Mutex::new(
        crate::failure::EngineFailureEvidence::brush_training(options.preset.total_steps as u64),
    ));
    let live_evidence = evidence.clone();
    let observed_device = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
    let live_device = observed_device.clone();
    let expected_device = options
        .gpu_launch_policy
        .expected_device_name()
        .map(str::to_owned);
    let device_mismatch = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
    let live_mismatch = device_mismatch.clone();
    let physical = options.gpu_launch_policy.physical.clone();
    let cubecl = options.gpu_launch_policy.explicit_cubecl_device.clone();
    let allow_missing_pci = options.gpu_launch_policy.allow_missing_pci;
    if cfg!(windows) && cubecl.is_some() && physical.is_none() {
        return Err(SplatError::Process("GPU_SELECTION_UNAVAILABLE".into()));
    }
    let run = manager.child_process_manager();
    let cancellation = run.clone();
    let cap = options.preset.max_splats;
    let is_retry = options.oom_retry;
    let geometry_mode = options
        .geometry
        .map(crate::pipeline::run_observation::GeometryMode::from);
    let runtime = executable.to_owned();
    let observer: ProcessObserver = std::sync::Arc::new(move |update| {
        if cancellation.observes_run_facts()
            && matches!(update, crate::process::ProcessUpdate::Started { .. })
        {
            use crate::pipeline::run_observation::Fact;
            cancellation.observe_fact(Fact::BrushStarted {
                oom_retry: is_retry,
                cap,
                geometry_mode,
            });
            if let Some(release) = observed_brush_release(&runtime) {
                cancellation.observe_fact(Fact::Release(release));
            }
        }
        if let crate::process::ProcessUpdate::Line { stream, line } = &update {
            live_evidence
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .observe_brush_line(*stream, line);
            if line.contains("Created wgpu compute server on device AdapterInfo") {
                let name = observed_wgpu_device(line).unwrap_or_default();
                *live_device.lock().unwrap_or_else(|p| p.into_inner()) = Some(name.clone());
                if let Some(expected) = expected_device.as_deref() {
                    if !same_device_name(expected, &name)
                        || physical.as_ref().is_some_and(|gpu| {
                            !super::gpu_selection::brush_matches(
                                line,
                                gpu,
                                cubecl.as_deref().unwrap_or_default(),
                                allow_missing_pci,
                            )
                        })
                    {
                        *live_mismatch.lock().unwrap_or_else(|p| p.into_inner()) = Some(name);
                        // Stop before the expensive training loop. The custom
                        // mismatch below takes precedence over Cancelled.
                        cancellation.cancel();
                    } else {
                        tracing::info!(adapter=%name, physical_binding=physical.is_some(),"Brush compute server verified");
                    }
                }
            }
            if line.contains("AdapterInfo {") {
                return;
            }
        }
        if let Some(observer) = &observer {
            observer(update);
        }
    });
    let output_result = run
        .run_with_environment(
            ProcessSpec {
                executable: executable.to_path_buf(),
                args,
                working_directory: Some(output_directory.to_path_buf()),
                log_path: Some(options.log_path),
                observer: Some(observer),
            },
            &environment,
        )
        .await;
    if manager.child_token().is_cancelled() {
        return Err(SplatError::Cancelled);
    }
    if let Some(observed) = device_mismatch
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
    {
        let expected = options
            .gpu_launch_policy
            .expected_device_name()
            .unwrap_or("unknown");
        return Err(SplatError::Process(format!(
            "Brush started on a different graphics device (expected {expected}, actual {observed})"
        )));
    }
    let output = output_result.map_err(|error| error.with_io_diagnostic(
        "training_preparation_operation=run_brush\npath_role=brush_process_io\nio_substep=execute_and_capture"
    ))?;
    if let Some(expected) = options.gpu_launch_policy.expected_device_name() {
        let observed = observed_device
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .ok_or_else(|| {
                SplatError::Process(
                    "Brush did not report the selected graphics device; generation was stopped"
                        .into(),
                )
            })?;
        if !same_device_name(expected, &observed) {
            return Err(SplatError::Process(format!(
                "Brush started on a different graphics device (expected {expected}, actual {observed})"
            )));
        }
    }
    let evidence = evidence.lock().unwrap_or_else(|p| p.into_inner());
    let result = resolve_train_output(&output, candidate, alternate, &evidence);
    if let Err(SplatError::EngineProcess(f)) = &result {
        if f.classification.kind == Some("brush_out_of_memory") {
            manager.observe_fact(crate::pipeline::run_observation::Fact::Oom {
                cap,
                confirmed: f.confirmed_failure_splats,
            });
        }
    }
    result
}

fn resolve_train_output(
    output: &ProcessOutput,
    candidate: PathBuf,
    alternate: PathBuf,
    evidence: &crate::failure::EngineFailureEvidence,
) -> Result<PathBuf> {
    if !output.success || evidence.brush_final_export_failed() {
        return Err(SplatError::EngineProcess(Box::new(
            crate::failure::EngineProcessFailure::from_output_with_evidence(
                crate::pipeline::PipelineEngine::Brush,
                "train",
                output,
                evidence,
            ),
        )));
    }
    let is_file = |path: &Path| -> Result<bool> {
        match std::fs::metadata(path) {
            Ok(metadata) => Ok(metadata.is_file()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(SplatError::Io(error).with_io_diagnostic(
                "training_preparation_operation=validate_brush_output\npath_role=brush_candidate\nio_substep=read_metadata"
            )),
        }
    };
    let candidate = if is_file(&candidate)? {
        candidate
    } else if is_file(&alternate)? {
        alternate
    } else {
        return Err(SplatError::Process(format!(
            "Brush 未生成预期文件：{}",
            candidate.display()
        )));
    };
    Ok(candidate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        engines::{
            AccelerationReasonCode, AccelerationRequirements, ColmapBackend, GpuDetectionState,
            GpuDeviceInfo,
        },
        presets::{resolve_brush_training_preset, Quality},
    };

    #[tokio::test]
    async fn training_output_preparation_failure_retains_io_context_without_starting_engine() {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("not-a-directory");
        std::fs::write(&output, b"existing file").unwrap();
        let policy =
            BrushGpuLaunchPolicy::resolve(false, &acceleration(ColmapBackend::Cpu, 0, None));
        let result = train(
            &root.path().join("missing-brush.exe"),
            root.path(),
            &output,
            BrushTrainingOptions {
                storage: BrushStorage::Fp32,
                oom_retry: false,
                geometry: None,
                init_sh_degree: None,
                alpha_mode: None,
                expected_mask_signature: None,
                warm: None,
                preset: resolve_brush_training_preset(Quality::Fast, false, None, 128, 0).preset,
                panorama: false,
                log_path: root.path().join("brush.log"),
                gpu_launch_policy: &policy,
            },
            &ProcessManager::new(),
            None,
        )
        .await
        .unwrap_err();
        assert!(result.io_error().is_some());
        assert!(result.io_error().unwrap().raw_os_error().is_some());
        assert!(result
            .to_string()
            .contains("training_preparation_operation=prepare_brush_output"));
        assert!(result.to_string().contains("io_substep=create_directory"));
        assert!(!result.is_brush_oom());
        assert!(!root.path().join("brush.log").exists());
        assert_eq!(std::fs::read(output).unwrap(), b"existing file");
    }

    #[tokio::test]
    async fn cancelled_training_does_not_delete_candidate_or_replace_cancel_with_preparation_error()
    {
        let root = tempfile::tempdir().unwrap();
        let candidate = root.path().join("final.ply.tmp");
        std::fs::write(&candidate, b"existing candidate").unwrap();
        let policy =
            BrushGpuLaunchPolicy::resolve(false, &acceleration(ColmapBackend::Cpu, 0, None));
        let manager = ProcessManager::new();
        manager.cancel();
        let result = train(
            &root.path().join("missing-brush.exe"),
            root.path(),
            root.path(),
            BrushTrainingOptions {
                storage: BrushStorage::Fp32,
                oom_retry: false,
                geometry: None,
                init_sh_degree: None,
                alpha_mode: None,
                expected_mask_signature: None,
                warm: None,
                preset: resolve_brush_training_preset(Quality::Fast, false, None, 128, 0).preset,
                panorama: false,
                log_path: root.path().join("brush.log"),
                gpu_launch_policy: &policy,
            },
            &manager,
            None,
        )
        .await;
        assert!(matches!(result, Err(SplatError::Cancelled)));
        assert_eq!(std::fs::read(candidate).unwrap(), b"existing candidate");
        assert!(!root.path().join("brush.log").exists());
    }

    #[test]
    fn only_quantized_training_adds_storage_and_child_tile_budget() {
        for storage in [BrushStorage::Fp32, BrushStorage::Quant16M8] {
            let mut args = vec![OsString::from("--max-splats"), "4148006".into()];
            let mut env = vec![("CUBECL_WGPU_DEFAULT_DEVICE".into(), "DiscreteGpu(1)".into())];
            storage.configure(&mut args, &mut env);
            assert_eq!(args[..2], ["--max-splats", "4148006"]);
            assert_eq!(env[0].1, "DiscreteGpu(1)");
            if storage == BrushStorage::Quant16M8 {
                assert_eq!(args[2..], ["--sh-storage", "quant16-m8"]);
                assert_eq!(env.len(), 2);
                assert_eq!(env[1], ("BRUSH_TILE_SORT_BUDGET_MIB".into(), "32".into()));
            } else {
                assert_eq!(args.len(), 2);
                assert_eq!(env.len(), 1);
            }
        }
    }

    #[test]
    fn native_camera_capability_rejects_unknown_and_changed_runtime() {
        let temp = tempfile::tempdir().unwrap();
        let binary = temp.path().join("brush_app.exe");
        std::fs::write(&binary, b"brush-cli 1.0.0").unwrap();
        assert!(!supports_native_colmap(&binary, 2));
        std::fs::write(&binary, b"a replaced runtime with another identity").unwrap();
        assert!(!supports_native_colmap(&binary, 1));
        assert!(!supports_native_colmap(&binary, 17));
        assert!(!supports_native_colmap(&temp.path().join("missing"), 1));
    }

    #[test]
    fn native_camera_capability_is_loaded_from_reviewed_platform_manifests() {
        let cases = [
            (
                "windows",
                include_str!("../../../engines/manifest.json"),
                "e82018b4c4075117b7222ad48e7ff837bb386ae9966b785e1cc7b88dfcf62ab4",
            ),
            (
                "linux",
                include_str!("../../../engines/manifest.linux.json"),
                "cb66cd2875cc5e4f45ce05b8a935f730011389297d9a7184c2b0d40c957151ee",
            ),
            (
                "macos",
                include_str!("../../../engines/manifest.macos.json"),
                "f1bfdb43260268f7e8a1ea28f8e9edb3aac6498c03399ee9d8c1ffecb06db020",
            ),
        ];
        use crate::pipeline::run_observation::EngineRelease;
        for (os, manifest, digest) in cases {
            let mut capability = parse_native_colmap_capability(manifest).unwrap();
            let old = capability
                .runtime_binary_sha256
                .eq_ignore_ascii_case(digest);
            match capability.release(os) {
                Some(EngineRelease::Brush120) => assert!(old),
                Some(EngineRelease::Brush130) => assert!(!old),
                _ => panic!("Unrecognized {os} Brush lock"),
            }
            assert_eq!(capability.native_colmap_model_ids, [0, 1, 2, 3, 4, 6]);
            assert!(capability.release("unknown").is_none());
            capability.release_tag = Some("ooo-v1.1.0".into());
            assert!(capability.release(os).is_none());
            capability.release_tag = None;
            assert!(capability.release(os).is_none());
        }
    }

    #[test]
    fn native_binary_verification_uses_the_runtime_digest() {
        use sha2::{Digest, Sha256};
        let temp = tempfile::tempdir().unwrap();
        let binary = temp.path().join("brush_app");
        std::fs::write(&binary, b"signed runtime bytes").unwrap();
        let expected = format!("{:x}", Sha256::digest(b"signed runtime bytes"));
        assert!(verified_native_binary(&binary, &expected));
        assert!(!verified_native_binary(&binary, &"0".repeat(64)));
    }

    #[test]
    fn known_brush_release_labels_follow_the_verified_manifest_version() {
        use crate::pipeline::run_observation::EngineRelease;
        assert!(matches!(
            brush_release_for_version(Some("1.1.0")),
            Some(EngineRelease::Brush110)
        ));
        assert!(matches!(
            brush_release_for_version(Some("1.2.0")),
            Some(EngineRelease::Brush120)
        ));
        assert!(matches!(
            brush_release_for_version(Some("1.3.0")),
            Some(EngineRelease::Brush130)
        ));
        assert!(brush_release_for_version(Some("1.2.1")).is_none());
        assert!(brush_release_for_version(None).is_none());
    }

    fn args_as_strings(args: Vec<OsString>) -> Vec<String> {
        args.into_iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    fn acceleration(
        backend: ColmapBackend,
        count: usize,
        index: Option<u32>,
    ) -> ColmapAccelerationStatus {
        ColmapAccelerationStatus {
            backend,
            detection_state: if backend == ColmapBackend::Gpu {
                GpuDetectionState::Ready
            } else {
                GpuDetectionState::Unavailable
            },
            reason_code: if backend == ColmapBackend::Gpu {
                AccelerationReasonCode::GpuReady
            } else {
                AccelerationReasonCode::NoNvidiaGpu
            },
            reason: String::new(),
            device: index.map(|index| GpuDeviceInfo {
                index,
                name: "NVIDIA GeForce RTX 3060 Laptop GPU".into(),
                driver_version: "560.81".into(),
                compute_capability: "8.6".into(),
                total_memory_mb: Some(6_144),
            }),
            requirements: AccelerationRequirements {
                minimum_driver_version: "528.33".into(),
                minimum_compute_capability: "5.0".into(),
            },
            detected_nvidia_device_count: count,
        }
    }

    fn environment_value<'a>(
        environment: &'a [(OsString, OsString)],
        key: &str,
    ) -> Option<&'a str> {
        environment
            .iter()
            .find(|(candidate, _)| candidate == key)
            .and_then(|(_, value)| value.to_str())
    }

    #[test]
    fn windows_single_nvidia_policy_forces_first_discrete_gpu_for_brush_only() {
        let policy =
            BrushGpuLaunchPolicy::resolve(true, &acceleration(ColmapBackend::Gpu, 1, Some(0)));
        assert_eq!(
            policy.known_training_memory_mb(&acceleration(ColmapBackend::Gpu, 1, Some(0))),
            Some(6144)
        );
        let environment = policy.environment_with_rust_log(Some("app=debug".into()));

        assert_eq!(
            environment_value(&environment, "CUBECL_WGPU_DEFAULT_DEVICE"),
            Some("DiscreteGpu(0)")
        );
        assert_eq!(
            environment_value(&environment, "DISABLE_LAYER_AMD_SWITCHABLE_GRAPHICS_1"),
            Some("1")
        );
        assert_eq!(
            environment_value(&environment, "RUST_LOG"),
            Some("app=debug,brush_cli=info,brush_process=info,cubecl_wgpu=info,burn_wgpu=info")
        );
        assert!(!environment.iter().any(|(key, _)| key == "WGPU_BACKEND"));
        assert!(policy.log_summary().contains("backend=Vulkan"));
        assert!(policy
            .log_summary()
            .contains("expectedDevice=NVIDIA GeForce RTX 3060 Laptop GPU"));
    }

    #[test]
    fn ambiguous_or_cpu_topologies_keep_automatic_device_selection() {
        for status in [
            acceleration(ColmapBackend::Gpu, 2, Some(0)),
            acceleration(ColmapBackend::Gpu, 1, Some(1)),
            acceleration(ColmapBackend::Cpu, 0, None),
        ] {
            let policy = BrushGpuLaunchPolicy::resolve(true, &status);
            assert_eq!(policy.known_training_memory_mb(&status), None);
            let environment = policy.environment_with_rust_log(None);
            assert_eq!(
                environment_value(&environment, "CUBECL_WGPU_DEFAULT_DEVICE"),
                None
            );
            assert_eq!(
                environment_value(&environment, "DISABLE_LAYER_AMD_SWITCHABLE_GRAPHICS_1"),
                None
            );
            assert_eq!(
                environment_value(&environment, "RUST_LOG"),
                Some(BRUSH_GPU_LOG_FILTER)
            );
        }
    }

    #[test]
    fn non_windows_policy_never_forces_windows_gpu_workarounds() {
        let policy =
            BrushGpuLaunchPolicy::resolve(false, &acceleration(ColmapBackend::Gpu, 1, Some(0)));
        let environment = policy.environment_with_rust_log(None);
        assert_eq!(
            environment_value(&environment, "CUBECL_WGPU_DEFAULT_DEVICE"),
            None
        );
        assert_eq!(
            environment_value(&environment, "DISABLE_LAYER_AMD_SWITCHABLE_GRAPHICS_1"),
            None
        );
    }

    #[test]
    fn explicit_selection_uses_exact_cubecl_device_without_reordering_adapters() {
        let acceleration = acceleration(ColmapBackend::Cpu, 2, None);
        let hardware = crate::engines::gpu_selection::ResolvedHardwarePlan {
            selection: crate::engines::gpu_selection::GpuSelection {
                local_device_id: "opaque".into(),
                device_kind: crate::engines::gpu_selection::BrushDeviceKind::IntegratedGpu,
                selection_confidence: crate::engines::gpu_selection::SelectionConfidence::Ordered,
            },
            device_name: "AMD Radeon".into(),
            device_vendor: "AMD".into(),
            brush_device: "IntegratedGpu(1)".into(),
            brush_total_memory_mb: None,
            colmap_backend: ColmapBackend::Cpu,
            colmap_gpu_index: None,
            ba_backend: crate::engines::gpu_selection::BaBackendPlan::Ceres,
            device_summary: "AMD Radeon · AMD · IntegratedGpu(1)".into(),
            selection_confidence: crate::engines::gpu_selection::SelectionConfidence::Ordered,
        };
        let policy = BrushGpuLaunchPolicy::from_hardware_plan(&acceleration, Some(&hardware));
        let environment = policy.environment_with_rust_log(None);
        assert_eq!(
            environment_value(&environment, "CUBECL_WGPU_DEFAULT_DEVICE"),
            Some("IntegratedGpu(1)")
        );
        assert_eq!(
            environment_value(&environment, "DISABLE_LAYER_AMD_SWITCHABLE_GRAPHICS_1"),
            None
        );
        assert_eq!(policy.expected_device_name(), Some("AMD Radeon"));
        assert_eq!(
            observed_wgpu_device(
                "Created wgpu compute server on device AdapterInfo { name: \"AMD Radeon\", vendor: 4098 }"
            ),
            Some("AMD Radeon".into())
        );
        assert_eq!(
            observed_wgpu_device("Enumerated AdapterInfo { name: \"AMD Radeon\" }"),
            None
        );
        assert!(same_device_name("AMD Radeon (TM)", "amd-radeon-tm"));
        assert!(!same_device_name("AMD Radeon", "NVIDIA RTX"));
    }

    #[test]
    fn new_cli_preserves_iterations_exports_and_unicode_paths() {
        let dataset = Path::new("中文 数据集");
        let output = Path::new("中文 导出目录");
        let preset = resolve_brush_training_preset(Quality::Balanced, false, None, 1_600, 0).preset;
        let args = train_args(dataset, output, preset);
        assert_eq!(args.last(), Some(&dataset.as_os_str().to_owned()));
        assert!(args.windows(2).any(|pair| pair[0] == "--total-train-iters"
            && pair[1] == OsString::from(preset.total_steps.to_string())));
        assert!(args
            .windows(2)
            .any(|pair| pair[0] == "--export-path" && pair[1] == output.as_os_str()));
        assert!(args
            .windows(2)
            .any(|pair| pair[0] == "--export-name" && pair[1] == "final.ply.tmp"));
        assert!(!args
            .iter()
            .any(|arg| arg == "--total-steps" || arg == "--lod-levels"));
    }

    #[test]
    fn panorama_cli_pins_growth_start_and_sh_without_changing_ordinary_jobs() {
        for quality in [Quality::Fast, Quality::Balanced, Quality::High] {
            let r =
                crate::presets::resolve_panorama_training_preset(quality, false, None, 512, 10_192)
                    .unwrap();
            let dataset = Path::new("existing panorama");
            let output = Path::new("isolated output");
            let args = args_as_strings(train_args_for_mode(dataset, output, r.preset, true));
            assert_eq!(args.last().unwrap(), "existing panorama");
            for (flag, value) in [
                ("--growth-start-iter", "0".into()),
                ("--sh-degree", "3".into()),
                ("--total-train-iters", r.preset.total_steps.to_string()),
                ("--max-splats", r.preset.max_splats.unwrap().to_string()),
            ] {
                assert_eq!(args.iter().filter(|v| *v == flag).count(), 1);
                assert!(args.windows(2).any(|w| w[0] == flag && w[1] == value));
            }
            assert_eq!(
                train_args_for_mode(dataset, output, r.preset, false),
                train_args(dataset, output, r.preset)
            );
        }
    }

    #[test]
    fn completed_iterations_or_zero_exit_do_not_establish_successful_export() {
        let directory = tempfile::tempdir().unwrap();
        let candidate = directory.path().join("final.ply.tmp");
        let alternate = directory.path().join("final.ply.tmp.ply");
        let output = ProcessOutput {
            success: true,
            exit_code: Some(0),
            termination: crate::process::ProcessTermination {
                exit_code: Some(0),
                ..Default::default()
            },
            stdout: "Training progress: iteration=4 total=4\nDone training!".into(),
            stderr: "Export at iteration 4 failed".into(),
        };
        let mut evidence = crate::failure::EngineFailureEvidence::brush_training(4);
        for line in output.stdout.lines().chain(output.stderr.lines()) {
            evidence.observe(line);
        }
        for contents in [None, Some(""), Some("nonempty but incomplete PLY")] {
            if let Some(contents) = contents {
                std::fs::write(&candidate, contents).unwrap();
            }
            assert!(matches!(
                resolve_train_output(&output, candidate.clone(), alternate.clone(), &evidence),
                Err(SplatError::EngineProcess(ref failure))
                    if failure.termination.exit_code == Some(0)
                    && matches!(failure.brush_failure_reason,
                        Some(crate::failure::BrushFailureReason::FinalExport { iteration: 4, .. }))
            ));
        }
        let successful = ProcessOutput {
            stderr: "unrelated optional feature failed; continuing".into(),
            ..output.clone()
        };
        assert_eq!(
            resolve_train_output(
                &successful,
                candidate.clone(),
                alternate.clone(),
                &crate::failure::EngineFailureEvidence::brush_training(4)
            )
            .unwrap(),
            candidate
        );
        let failed = ProcessOutput {
            success: false,
            exit_code: Some(1),
            stderr: "VK_ERROR_DEVICE_LOST".into(),
            ..output
        };
        let mut evidence = crate::failure::EngineFailureEvidence::brush_training(4);
        evidence.observe(&failed.stderr);
        assert!(matches!(
            resolve_train_output(&failed, candidate, alternate, &evidence),
            Err(SplatError::EngineProcess(ref failure)) if failure.classification.kind == Some("brush_device_lost")
        ));
    }

    #[test]
    fn optimization_off_passes_compatible_densification_for_all_qualities() {
        for (quality, steps, resolution) in [
            (Quality::Fast, "8000", "1200"),
            (Quality::Balanced, "15000", "1600"),
            (Quality::High, "30000", "2000"),
        ] {
            let args = args_as_strings(train_args(
                Path::new("dataset"),
                Path::new("output"),
                resolve_brush_training_preset(quality, false, None, 3_840, 0).preset,
            ));
            for pair in [
                ["--total-train-iters", steps],
                ["--max-resolution", resolution],
                ["--refine-every", "200"],
                ["--growth-grad-threshold", "0.0025"],
                ["--growth-select-fraction", "0.1"],
                ["--growth-stop-iter", "15000"],
            ] {
                assert!(
                    args.windows(2).any(|actual| actual == pair),
                    "{quality}: {pair:?}"
                );
            }
            assert!(!args.iter().any(|arg| arg == "--max-splats"));
            assert!(!args.iter().any(|arg| arg == "--split-at-screen-size"));
            assert!(!args.iter().any(|arg| arg == "--min-scale-factor"));
        }
    }

    #[test]
    fn high_profile_passes_all_bounded_training_overrides() {
        let preset =
            resolve_brush_training_preset(Quality::High, true, Some(8_192), 3_840, 60_000).preset;
        let args = args_as_strings(train_args(
            Path::new("dataset"),
            Path::new("output"),
            preset,
        ));

        assert!(args
            .windows(2)
            .any(|pair| pair == ["--growth-grad-threshold", "0.0016"]));
        assert!(args
            .windows(2)
            .any(|pair| pair == ["--growth-select-fraction", "0.14"]));
        assert!(args
            .windows(2)
            .any(|pair| pair == ["--growth-stop-iter", "23000"]));
        assert!(args
            .windows(2)
            .any(|pair| pair == ["--refine-every", "200"]));
        assert!(args
            .windows(2)
            .any(|pair| pair == ["--max-splats", "1500000"]));
    }

    #[test]
    fn fast_and_balanced_pass_efficiency_densification_profiles() {
        let fast = args_as_strings(train_args(
            Path::new("dataset"),
            Path::new("output"),
            resolve_brush_training_preset(Quality::Fast, true, Some(8_192), 3_840, 0).preset,
        ));
        assert!(fast
            .windows(2)
            .any(|pair| pair == ["--growth-grad-threshold", "0.0022"]));
        assert!(fast
            .windows(2)
            .any(|pair| pair == ["--growth-select-fraction", "0.11"]));
        assert!(fast
            .windows(2)
            .any(|pair| pair == ["--growth-stop-iter", "7000"]));
        assert!(fast
            .windows(2)
            .any(|pair| pair == ["--max-splats", "500000"]));

        let balanced = args_as_strings(train_args(
            Path::new("dataset"),
            Path::new("output"),
            resolve_brush_training_preset(Quality::Balanced, true, Some(8_192), 3_840, 0).preset,
        ));
        assert!(balanced
            .windows(2)
            .any(|pair| pair == ["--growth-grad-threshold", "0.002"]));
        assert!(balanced
            .windows(2)
            .any(|pair| pair == ["--growth-select-fraction", "0.12"]));
        assert!(balanced
            .windows(2)
            .any(|pair| pair == ["--growth-stop-iter", "13000"]));
        assert!(balanced
            .windows(2)
            .any(|pair| pair == ["--max-splats", "1000000"]));
    }

    #[test]
    fn gpu_failure_classifiers_keep_oom_and_device_loss_separate() {
        use crate::failure::{
            device_lost as is_device_lost_detail, gpu_oom as is_out_of_memory_detail,
        };
        assert!(is_out_of_memory_detail("wgpu OutOfMemory while allocating"));
        assert!(!is_out_of_memory_detail("BufferTooBig(2290420416)"));
        assert!(!is_out_of_memory_detail("GPU allocation failed"));
        assert!(!is_out_of_memory_detail("DeviceLost: driver reset"));
        assert!(is_device_lost_detail("DeviceLost: driver reset"));
        assert!(is_device_lost_detail("Parent device is lost"));
        assert!(is_device_lost_detail("VK_ERROR_DEVICE_LOST"));
        assert!(!is_device_lost_detail("process exited with code 101"));
        assert!(!is_device_lost_detail(
            "process exited with code -1073740791"
        ));
        assert!(!is_out_of_memory_detail("process exited with code 1"));
    }

    #[test]
    fn real_panorama_wgpu_oom_remains_oom_despite_secondary_kernel_failures() {
        let output = ProcessOutput {
            success: false,
            exit_code: Some(101),
            termination: crate::process::ProcessTermination::default(),
            stdout: "Refine iter 41001, 3476124 splats.".into(),
            stderr: "wgpu error: Out of Memory\nFailed to read counts: An error happened during execution\nThe bytes were never written\nskipped ProjectForwardKernel\nMemory location was never initialized".into(),
        };
        let mut evidence = crate::failure::EngineFailureEvidence::brush_training(45_000);
        for line in output.stdout.lines().chain(output.stderr.lines()) {
            evidence.observe(line);
        }
        assert!(matches!(
            resolve_train_output(
                &output,
                PathBuf::from("absent.ply"),
                PathBuf::from("absent.tmp.ply"),
                &evidence
            ),
            Err(ref error) if error.is_brush_oom()
        ));
    }
}
