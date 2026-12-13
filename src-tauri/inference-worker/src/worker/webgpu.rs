use super::*;
use ort::{environment::Environment, logging::LogLevel, session::builder::SessionBuilder};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
pub(super) mod physical;

const PROVIDER: &str = "WebGpuExecutionProvider";

pub(super) struct Backend {
    registration: ort::ep::ExecutionProviderLibrary,
    expected: String,
    #[cfg(windows)]
    observed: std::sync::OnceLock<(u32, crate::PhysicalAdapter)>,
    #[cfg(windows)]
    dawn_count: std::sync::OnceLock<u32>,
    dawn_backend: Option<String>,
    evidence: Arc<Mutex<Vec<String>>>,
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
        #[cfg(windows)]
        observed: std::sync::OnceLock::new(),
        #[cfg(windows)]
        dawn_count: std::sync::OnceLock::new(),
        dawn_backend: pack.dawn_backend.clone(),
        evidence,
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
        self.evidence
            .lock()
            .map_err(|_| error("Missing adapter evidence"))?
            .clear();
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
            #[cfg(windows)]
            options.push((
                format!("{PROVIDER}.powerPreference"),
                "high-performance".to_string(),
            ));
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
        #[cfg(not(windows))]
        let before = physical::inventory().ok_or(GpuCompatibility::AdapterUnconfirmed)?;
        #[cfg(not(windows))]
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
        #[cfg(not(windows))]
        if lines.is_empty()
            || !lines.iter().all(|l| selected_adapter(l, index))
            || !physical::inventory()
                .is_some_and(|after| physical::confirmed(&before, &after, &self.expected))
        {
            return Err(GpuCompatibility::AdapterUnconfirmed.into());
        }
        #[cfg(windows)]
        self.validate_session(&lines, index)?;
        Ok(session)
    }

    #[cfg(windows)]
    fn validate_session(&self, lines: &[String], index: u32) -> Result<()> {
        // The EP can reuse a Dawn context without another selection log. Only
        // the model session may omit it, and that session must independently
        // demonstrate work on the same adapter before publishing a receipt.
        let prior = self
            .observed
            .get()
            .and_then(|(slot, _)| (*slot == index).then_some(self.dawn_count.get().copied()))
            .flatten();
        let count =
            session_count(lines, index, prior).ok_or(GpuCompatibility::AdapterUnconfirmed)?;
        if *self.dawn_count.get_or_init(|| count) != count {
            return Err(GpuCompatibility::AdapterUnconfirmed.into());
        }
        Ok(())
    }

    #[cfg(windows)]
    pub(super) fn before_model(&self) -> Result<Option<physical::Snapshot>> {
        if self.measured.load(Ordering::Relaxed) {
            return Ok(None);
        }
        Ok(Some(
            physical::Snapshot::capture().ok_or(GpuCompatibility::AdapterUnconfirmed)?,
        ))
    }

    pub(super) fn qualify(
        &self,
        session: &mut Session,
        job: &str,
        index: u32,
        #[cfg(windows)] before: physical::Snapshot,
        #[cfg(windows)] binding: Option<&crate::WebGpuBinding>,
    ) -> Result<serde_json::Value> {
        #[cfg(windows)]
        {
            let after =
                physical::Snapshot::capture().ok_or(GpuCompatibility::AdapterUnconfirmed)?;
            let lines = self
                .evidence
                .lock()
                .map_err(|_| error("Missing adapter evidence"))?;
            self.validate_session(&lines, index)?;
            let gpu = before
                .observed(&after, &self.expected, binding)
                .ok_or(GpuCompatibility::AdapterUnconfirmed)?;
            self.observed
                .set((index, gpu))
                .map_err(|_| error("Duplicate adapter qualification"))?;
        }
        let count = Self::profile_nodes(session)?;
        let mut receipt = self.receipt(job, count)?;
        receipt["event"] = "adapterQualified".into();
        receipt["index"] = index.into();
        Ok(receipt)
    }

    fn receipt(&self, job: &str, count: usize) -> Result<serde_json::Value> {
        let mut receipt = serde_json::json!({"version":PROTOCOL_VERSION,"jobId":job,"event":"backendVerified","provider":"WebGPU","gpuComputeNodes":count});
        #[cfg(windows)]
        {
            let (index, gpu) = self
                .observed
                .get()
                .ok_or(GpuCompatibility::AdapterUnconfirmed)?;
            receipt["index"] = (*index).into();
            receipt["adapter"] = gpu.name.clone().into();
            receipt["adapterPciBusId"] = gpu.pci_bus_id.clone().into();
            receipt["bindingEvidence"] = "processNode".into();
        }
        #[cfg(not(windows))]
        {
            receipt["adapter"] = self.expected.clone().into();
        }
        Ok(receipt)
    }

    fn profile_nodes(session: &mut Session) -> Result<usize> {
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
        Ok(count)
    }

    /// Measure the first uncached model image independently of the synthetic
    /// session. Do not commit any maps until the model actually dispatched.
    pub(super) fn verify_execution(
        &self,
        session: &mut Session,
        job: &str,
        #[cfg(windows)] before: Option<physical::Snapshot>,
    ) -> Result<()> {
        if self.measured.load(Ordering::Relaxed) {
            return Ok(());
        }
        #[cfg(windows)]
        {
            let (index, expected) = self
                .observed
                .get()
                .ok_or(GpuCompatibility::AdapterUnconfirmed)?;
            let after =
                physical::Snapshot::capture().ok_or(GpuCompatibility::AdapterUnconfirmed)?;
            let gpu = before.and_then(|values| {
                values.observed(&after, &self.expected, Some(&expected.binding(*index)))
            });
            let lines = self
                .evidence
                .lock()
                .map_err(|_| error("Missing adapter evidence"))?;
            self.validate_session(&lines, *index)?;
            if gpu.as_ref() != Some(expected) {
                return Err(GpuCompatibility::AdapterUnconfirmed.into());
            }
        }
        let count = Self::profile_nodes(session)?;
        println!("{}", self.receipt(job, count)?);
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

#[cfg(any(not(windows), test))]
fn selected_adapter(line: &str, index: u32) -> bool {
    adapter_count(line, index).is_some()
}

#[cfg(windows)]
fn session_count(lines: &[String], index: u32, qualified: Option<u32>) -> Option<u32> {
    let mut total = qualified;
    for line in lines {
        let n = adapter_count(line, index)?;
        if total.is_some_and(|old| old != n) {
            return None;
        }
        total = Some(n);
    }
    total
}

fn adapter_count(line: &str, index: u32) -> Option<u32> {
    line.strip_prefix(&format!(
        "WebGPU EP selected physical adapter index {index} of "
    ))
    .and_then(|rest| {
        rest.split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse::<u32>()
            .ok()
    })
    .filter(|count| *count > index)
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
    #[cfg(windows)]
    fn session_logs_cannot_mix_dawn_devices_or_counts() {
        let line = |i, n| format!("WebGPU EP selected physical adapter index {i} of {n}");
        assert_eq!(session_count(&[], 1, None), None);
        assert_eq!(session_count(&[], 1, Some(3)), Some(3));
        assert_eq!(session_count(&[line(1, 3)], 1, None), Some(3));
        assert_eq!(session_count(&[line(1, 3), line(1, 4)], 1, None), None);
        assert_eq!(session_count(&[line(1, 2)], 1, Some(3)), None);
        assert_eq!(session_count(&[line(0, 3)], 1, Some(3)), None);
    }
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
