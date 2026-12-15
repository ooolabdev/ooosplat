use super::*;
use ort::{environment::Environment, logging::LogLevel, session::builder::SessionBuilder};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
mod physical;

const PROVIDER: &str = "WebGpuExecutionProvider";

pub(super) struct Backend {
    registration: ort::ep::ExecutionProviderLibrary,
    expected: String,
    dawn_backend: Option<String>,
    evidence: Arc<Mutex<Vec<String>>>,
    pending_inventory: Mutex<Option<physical::Inventory>>,
    // ORT profiles contain model internals and can be large. Keep the file
    // in a worker-owned temporary directory, never among reusable maps.
    profile: tempfile::TempDir,
    measured: AtomicBool,
    _environment: Arc<Environment>,
}

pub(super) fn initialize(
    request: &Request,
    resources: &Resources,
    root: &Path,
    core: &Path,
    trace: &NativeTrace,
) -> Result<Option<Backend>> {
    let evidence = Arc::new(Mutex::new(Vec::new()));
    // Revalidate the provider lock even on a persisted CPU fallback. Damage
    // to a qualified resource pack must not be mistaken for incompatibility.
    let plugin = resources
        .webgpu
        .as_ref()
        .map(|p| resources.verify_asset(root, &p.plugin))
        .transpose()?;
    let Some(expected) = resources.expected_adapter(request)? else {
        trace.call(NativeStage::Provider, || {
            ort::init_from(core)?
                .with_name("OOOSplat inference")
                .commit();
            Ok(())
        })?;
        return Ok(None);
    };
    let pack = resources
        .webgpu
        .as_ref()
        .ok_or_else(|| error("WebGPU not configured"))?;
    let plugin = plugin.ok_or_else(|| error("WebGPU plugin missing"))?;
    let profile = tempfile::Builder::new()
        .prefix("webgpu-profile-")
        .tempdir_in(&request.output_root)?;
    let (env, registration) = trace.call(NativeStage::Provider, || {
        let capture = Arc::clone(&evidence);
        let init = ort::init_from(core)?
            .with_name("OOOSplat inference")
            .with_logger(Arc::new(move |level, _, _, location, message| {
                let lower = message.to_ascii_lowercase();
                if location.to_ascii_lowercase().contains("webgpu")
                    && lower.starts_with("webgpu ep selected physical adapter index ")
                    && message.len() <= 2048
                {
                    if let Ok(mut lines) = capture.lock() {
                        if lines.len() < 100 {
                            lines.push(message.to_owned());
                        }
                    }
                    eprintln!("webgpu_probe: {message}");
                } else if matches!(level, LogLevel::Error | LogLevel::Fatal) {
                    eprintln!("ort: {message}");
                }
            }));
        init.commit();
        let env = ort::environment::current()?;
        env.set_log_level(LogLevel::Info);
        let registration = env
            .register_ep_library("ooo_webgpu", plugin)
            .map_err(|e| execution_error(request.device, Box::new(e)))?;
        Ok((env, registration))
    })?;
    let backend = Backend {
        registration,
        expected,
        dawn_backend: pack.dawn_backend.clone(),
        evidence,
        pending_inventory: Mutex::new(None),
        profile,
        measured: AtomicBool::new(false),
        _environment: env,
    };
    Ok(Some(backend))
}

impl Backend {
    pub(super) fn close(self) -> Result<()> {
        self.registration.unregister()?;
        Ok(())
    }
    pub(super) fn session(
        &self,
        builder: SessionBuilder,
        index: u32,
        graph: &Path,
        trace: &NativeTrace,
    ) -> Result<Session> {
        let env = &self._environment;
        // ORT's convenience iterator returns empty on enumeration errors as
        // well. Our full runtime always lists the CPU: no devices at all is
        // not affirmative evidence that the selected GPU is incompatible.
        let mut builder = trace.call(NativeStage::Device, || {
            let mut devices = env.devices().peekable();
            if devices.peek().is_none() {
                return Err(error("ORT device enumeration failed"));
            }
            let mut selected = None;
            for d in devices {
                if d.ep()? == PROVIDER {
                    selected = Some(d);
                    break;
                }
            }
            let dev = selected.ok_or(GpuCompatibility::AdapterUnavailable)?;
            let mut options = vec![(format!("{PROVIDER}.adapterIndex"), index.to_string())];
            if let Some(backend) = &self.dawn_backend {
                // Use the platform's qualified native backend. The Windows
                // pack has no preview Agility SDK and uses system D3D12.
                options.push((format!("{PROVIDER}.dawnBackendType"), backend.clone()));
            }
            let builder = builder
                .with_devices([dev], Some(&options))
                .map_err(|e| error(e.to_string()))?
                .with_log_level(LogLevel::Info)
                .map_err(|e| error(e.to_string()))?
                .with_profiling(self.profile.path().join("dispatch"))
                .map_err(|e| error(e.to_string()))?;
            Ok(builder)
        })?;
        let before = physical::inventory().ok_or(GpuCompatibility::AdapterUnconfirmed)?;
        if before
            .values()
            .filter(|(name, _)| name.trim().eq_ignore_ascii_case(self.expected.trim()))
            .count()
            != 1
        {
            return Err(GpuCompatibility::AdapterUnconfirmed.into());
        }
        let session = trace.call(NativeStage::Session, || {
            builder
                .commit_from_file(graph)
                .map_err(|e| execution_error(Device::WebGpu { index }, Box::new(e)))
        })?;
        let lines = self
            .evidence
            .lock()
            .map_err(|_| error("Missing adapter evidence"))?;
        let after = physical::inventory().ok_or(GpuCompatibility::AdapterUnconfirmed)?;
        if !lines.iter().any(|l| selected_adapter(l, index)) {
            return Err(GpuCompatibility::AdapterUnconfirmed.into());
        }
        if physical::confirmed(&before, &after, &self.expected) {
            *self
                .pending_inventory
                .lock()
                .map_err(|_| error("Missing adapter inventory lock"))? = None;
        } else if physical::expected_active(&before, &after, &self.expected) {
            // Dawn D3D12 enumeration can touch secondary adapters during session creation;
            // defer strict exclusive allocation confirmation until the first execution run.
            *self
                .pending_inventory
                .lock()
                .map_err(|_| error("Missing adapter inventory lock"))? = Some(after);
        } else {
            return Err(GpuCompatibility::AdapterUnconfirmed.into());
        }
        Ok(session)
    }

    /// Registering an EP does not guarantee it received any compute nodes.
    /// Profile only the first *uncached* image, before committing its maps.
    pub(super) fn verify_execution(&self, session: &mut Session, job: &str) -> Result<()> {
        if self.measured.load(Ordering::Relaxed) {
            return Ok(());
        }
        let pending = self
            .pending_inventory
            .lock()
            .map_err(|_| error("Missing adapter inventory lock"))?
            .take();
        if let Some(before_run) = pending {
            let after_run = physical::inventory().ok_or(GpuCompatibility::AdapterUnconfirmed)?;
            if !physical::confirmed(&before_run, &after_run, &self.expected) {
                return Err(GpuCompatibility::AdapterUnconfirmed.into());
            }
        }
        let path = session.end_profiling()?;
        let file = File::open(path)?;
        if file.metadata()?.len() > 64 * 1024 * 1024 {
            return Err(error("Oversized ORT profile"));
        }
        let events: Vec<serde_json::Value> =
            serde_json::from_reader(std::io::BufReader::new(file))?;
        let count = events.iter().filter(|event| heavy_gpu_op(event)).count();
        if count == 0 {
            return Err(GpuCompatibility::NoGpuCompute.into());
        }
        println!(
            "{}",
            serde_json::json!({"version":PROTOCOL_VERSION,"jobId":job,"event":"backendVerified","provider":"WebGPU","adapter":self.expected,"gpuComputeNodes":count})
        );
        self.measured.store(true, Ordering::Relaxed);
        Ok(())
    }
}

fn heavy_gpu_op(event: &serde_json::Value) -> bool {
    event["cat"] == "Node"
        && event["args"]["provider"] == PROVIDER
        && event["args"]["op_name"].as_str().is_some_and(|s| {
            s.contains("MatMul") || s.contains("Conv") || s.contains("Attention") || s == "Gemm"
        })
}

fn selected_adapter(line: &str, index: u32) -> bool {
    line.starts_with(&format!(
        "WebGPU EP selected physical adapter index {index} of "
    ))
}

pub(super) fn execution_error(
    device: Device,
    err: Box<dyn std::error::Error + Send + Sync>,
) -> Box<dyn std::error::Error + Send + Sync> {
    if let Some(e) = err.downcast_ref::<ort::Error>() {
        if let Some(reason) = capability_reason(device, e.code(), &e.to_string()) {
            eprintln!("webgpu_error: {err}");
            return Box::new(reason);
        }
    }
    err
}

fn capability_reason(
    device: Device,
    code: ort::ErrorCode,
    message: &str,
) -> Option<GpuCompatibility> {
    if !matches!(device, Device::WebGpu { .. }) {
        return None;
    }
    let message = message.to_ascii_lowercase();
    // An operational error always takes precedence over a capability hint.
    if [
        "out of memory",
        "out_of_memory",
        "outofmemory",
        "insufficient memory",
        "memory allocation",
        "bad_alloc",
        "device lost",
        "device removed",
        "device_lost",
        "device_removed",
        "allocation failed",
        "permission denied",
        "access denied",
        "disk full",
        "no space left",
        "i/o error",
    ]
    .iter()
    .any(|s| message.contains(s))
    {
        return None;
    }
    if code == ort::ErrorCode::NotImplemented {
        return Some(GpuCompatibility::UnsupportedOperator);
    }
    (message.contains("is out of range; dawn enumerated")
        || message.contains("no compatible adapters found"))
    .then_some(GpuCompatibility::AdapterUnavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adapter_and_compute_require_positive_evidence() {
        let line = "WebGPU EP selected physical adapter index 10 of 11";
        assert!(selected_adapter(line, 10));
        assert!(!selected_adapter(line, 1));
        let event = |ep, op| serde_json::json!({"cat":"Node","args":{"provider":ep,"op_name":op}});
        assert!(heavy_gpu_op(&event(PROVIDER, "FusedMatMul")));
        assert!(!heavy_gpu_op(&event("CPUExecutionProvider", "FusedMatMul")));
        assert!(!heavy_gpu_op(&event(PROVIDER, "Memcpy")));
    }
    #[test]
    fn only_known_capability_failures_authorize_cpu() {
        let classify = |msg| {
            capability_reason(
                Device::WebGpu { index: 0 },
                ort::ErrorCode::NotImplemented,
                msg,
            )
        };
        assert_eq!(
            classify("kernel not implemented"),
            Some(GpuCompatibility::UnsupportedOperator)
        );
        assert!(classify("kernel not implemented: device lost").is_none());
        assert!(classify("out of memory").is_none());
        assert!(capability_reason(
            Device::Cpu,
            ort::ErrorCode::GenericFailure,
            "no compatible adapters found"
        )
        .is_none());
    }
}
