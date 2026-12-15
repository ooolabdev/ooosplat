use super::*;
use ort::{environment::Environment, logging::LogLevel, session::builder::SessionBuilder};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
pub(super) mod physical;

const PROVIDER: &str = "WebGpuExecutionProvider";

// Only the standalone kit writes these markers. Do not hold the stderr lock
// across a native call, or let a diagnostic I/O error affect its outcome.
#[cfg(feature = "metal-check")]
struct MetalStep<W: Write> {
    out: W,
    stage: &'static str,
    start: std::time::Instant,
    returned: bool,
}

#[cfg(feature = "metal-check")]
impl<W: Write> MetalStep<W> {
    fn enter(mut out: W, stage: &'static str) -> Self {
        let _ = writeln!(out, "metal_check {stage} enter 0");
        let _ = out.flush();
        Self {
            out,
            stage,
            start: std::time::Instant::now(),
            returned: false,
        }
    }

    fn returned<T>(mut self, value: T) -> T {
        self.returned = true;
        value
    }
}

#[cfg(feature = "metal-check")]
impl<W: Write> Drop for MetalStep<W> {
    fn drop(&mut self) {
        let ms = self.start.elapsed().as_millis();
        let phase = if self.returned { "returned" } else { "failed" };
        let _ = writeln!(self.out, "metal_check {} {phase} {ms}", self.stage);
        let _ = self.out.flush();
    }
}

// Keep '?' at the original call site. On early return the guard records only
// the failed stage and its duration, never the underlying error.
macro_rules! metal_step {
    ($name:expr, $call:expr $(,)?) => {{
        #[cfg(feature = "metal-check")]
        {
            let step = MetalStep::enter(io::stderr(), $name);
            let value = $call;
            step.returned(value)
        }
        #[cfg(not(feature = "metal-check"))]
        {
            $call
        }
    }};
}

pub(super) struct Backend {
    registration: ort::ep::ExecutionProviderLibrary,
    #[cfg(windows)]
    expected: String,
    #[cfg(not(windows))]
    target: physical::Target,
    observed: std::sync::OnceLock<(u32, crate::PhysicalAdapter)>,
    dawn_count: std::sync::OnceLock<u32>,
    dawn_backend: Option<String>,
    evidence: Arc<Mutex<Vec<String>>>,
    // ORT profiles contain model internals and can be large. Keep the file
    // in a worker-owned temporary directory, never among reusable maps.
    profile: tempfile::TempDir,
    measured: AtomicBool,
    _environment: Arc<Environment>,
}

fn dawn_option<'a>(os: &str, configured: Option<&'a str>) -> Option<&'a str> {
    match os {
        // WebGPU EP 0.6.0 only accepts "Vulkan" and "D3D12" as explicit
        // values. On Apple Silicon use its native default and require
        // actual Metal work on the sole MTLDevice in both sessions.
        "macos" => None,
        "linux" => Some("Vulkan"),
        _ => configured,
    }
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
    let plugin = metal_step!(
        "verifyPlugin",
        resources
            .webgpu
            .as_ref()
            .map(|p| resources.verify_asset(root, &p.plugin))
            .transpose()?
    );
    let Some(expected) = resources.expected_adapter(request)? else {
        trace.call(NativeStage::Provider, || {
            let init = metal_step!("ortLoad", ort::init_from(core)?);
            let init = metal_step!("ortConfigure", init.with_name("OOOSplat inference"));
            metal_step!("ortCommit", init.commit());
            Ok(())
        })?;
        return Ok(None);
    };
    let pack = resources
        .webgpu
        .as_ref()
        .ok_or_else(|| error("WebGPU not configured"))?;
    let plugin = plugin.ok_or_else(|| error("WebGPU plugin missing"))?;
    #[cfg(not(windows))]
    let target = metal_step!(
        "resolveTarget",
        physical::Target::resolve(&expected, request.webgpu_binding.as_ref())
            .ok_or(GpuCompatibility::AdapterUnconfirmed)?
    );
    let profile = tempfile::Builder::new()
        .prefix("webgpu-profile-")
        .tempdir_in(&request.output_root)?;
    let (env, registration) = trace.call(NativeStage::Provider, || {
        let capture = Arc::clone(&evidence);
        let init = metal_step!("ortLoad", ort::init_from(core)?);
        let init = metal_step!(
            "ortConfigure",
            init.with_name("OOOSplat inference").with_logger(Arc::new(
                move |level, _, _, location, message| {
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
                        #[cfg(not(feature = "metal-check"))]
                        eprintln!("webgpu_probe: {message}");
                    } else if !cfg!(feature = "metal-check")
                        && matches!(level, LogLevel::Error | LogLevel::Fatal)
                    {
                        eprintln!("ort: {message}");
                    }
                }
            ))
        );
        metal_step!("ortCommit", init.commit());
        let env = metal_step!("ortCurrent", ort::environment::current()?);
        metal_step!("setLogLevel", env.set_log_level(LogLevel::Info));
        let registration = metal_step!(
            "registerEpLibrary",
            env.register_ep_library("ooo_webgpu", plugin)
                .map_err(|e| execution_error(request.device, Box::new(e)))?
        );
        Ok((env, registration))
    })?;
    let backend = Backend {
        registration,
        #[cfg(windows)]
        expected,
        #[cfg(not(windows))]
        target,
        observed: std::sync::OnceLock::new(),
        dawn_count: std::sync::OnceLock::new(),
        dawn_backend: dawn_option(std::env::consts::OS, pack.dawn_backend.as_deref())
            .map(str::to_owned),
        evidence,
        profile,
        measured: AtomicBool::new(false),
        _environment: env,
    };
    Ok(Some(backend))
}

impl Backend {
    pub(super) fn close(self) -> Result<()> {
        metal_step!("unregisterEpLibrary", self.registration.unregister()?);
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
        let model = self.observed.get().is_some();
        let mut builder = trace.call(NativeStage::Device, || {
            let dev = metal_step!(
                if model {
                    "modelDevices"
                } else {
                    "probeDevices"
                },
                {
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
                    selected.ok_or(GpuCompatibility::AdapterUnavailable)?
                }
            );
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
            // A fast MatMul and the model can start in the same timestamp
            // tick. Never let a previous profile satisfy the model session.
            let prefix = if model { "model" } else { "matmul" };
            let builder = metal_step!(
                if model {
                    "modelConfigure"
                } else {
                    "probeConfigure"
                },
                builder
                    .with_devices([dev], Some(&options))
                    .map_err(|e| error(e.to_string()))?
                    .with_log_level(LogLevel::Info)
                    .map_err(|e| error(e.to_string()))?
                    .with_profiling(self.profile.path().join(prefix))
                    .map_err(|e| error(e.to_string()))?
            );
            Ok(builder)
        })?;
        let session = metal_step!(
            if model {
                "modelSession"
            } else {
                "probeSession"
            },
            {
                let session = trace.call(NativeStage::Session, || {
                    builder
                        .commit_from_file(graph)
                        .map_err(|e| execution_error(Device::WebGpu { index }, Box::new(e)))
                })?;
                let lines = self
                    .evidence
                    .lock()
                    .map_err(|_| error("Missing adapter evidence"))?;
                self.validate_session(&lines, index)?;
                session
            }
        );
        Ok(session)
    }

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

    pub(super) fn before_model(&self) -> Result<Option<physical::Snapshot>> {
        if self.measured.load(Ordering::Relaxed) {
            return Ok(None);
        }
        Ok(Some(
            physical::Snapshot::capture().ok_or(GpuCompatibility::AdapterUnconfirmed)?,
        ))
    }

    fn measure(
        &self,
        before: physical::Snapshot,
        index: u32,
        #[cfg(windows)] binding: Option<&crate::WebGpuBinding>,
    ) -> Result<(crate::PhysicalAdapter, &'static str)> {
        let after = physical::Snapshot::capture().ok_or(GpuCompatibility::AdapterUnconfirmed)?;
        let lines = self
            .evidence
            .lock()
            .map_err(|_| error("Missing adapter evidence"))?;
        self.validate_session(&lines, index)?;
        #[cfg(windows)]
        {
            let gpu = before
                .observed(&after, &self.expected, binding)
                .ok_or(GpuCompatibility::AdapterUnconfirmed)?;
            Ok((gpu, "processNode"))
        }
        #[cfg(not(windows))]
        {
            let count = self
                .dawn_count
                .get()
                .copied()
                .ok_or(GpuCompatibility::AdapterUnconfirmed)?;
            let proof = before
                .evidence(&after, &self.target, count)
                .ok_or(GpuCompatibility::AdapterUnconfirmed)?;
            Ok((self.target.gpu.clone(), proof))
        }
    }

    pub(super) fn qualify(
        &self,
        session: &mut Session,
        job: &str,
        index: u32,
        before: physical::Snapshot,
        #[cfg(windows)] binding: Option<&crate::WebGpuBinding>,
    ) -> Result<serde_json::Value> {
        let receipt = metal_step!("probeEvidence", {
            let (gpu, proof) = self.measure(
                before,
                index,
                #[cfg(windows)]
                binding,
            )?;
            let count = Self::profile_nodes(session, true)?;
            self.observed
                .set((index, gpu))
                .map_err(|_| error("Duplicate adapter qualification"))?;
            let mut receipt = self.receipt(job, count, proof)?;
            receipt["event"] = "adapterQualified".into();
            receipt
        });
        Ok(receipt)
    }

    fn receipt(&self, job: &str, count: usize, proof: &str) -> Result<serde_json::Value> {
        let (index, gpu) = self
            .observed
            .get()
            .ok_or(GpuCompatibility::AdapterUnconfirmed)?;
        let mut receipt = serde_json::json!({"version":PROTOCOL_VERSION,"jobId":job,"event":"backendVerified","provider":"WebGPU","gpuComputeNodes":count});
        receipt["index"] = (*index).into();
        receipt["adapter"] = gpu.name.clone().into();
        #[cfg(windows)]
        {
            receipt["adapterPciBusId"] = gpu.pci_bus_id.clone().into();
        }
        #[cfg(not(windows))]
        {
            let total = self
                .dawn_count
                .get()
                .copied()
                .ok_or(GpuCompatibility::AdapterUnconfirmed)?;
            native_receipt(&mut receipt, gpu, total);
        }
        receipt["bindingEvidence"] = proof.into();
        Ok(receipt)
    }

    fn profile_nodes(session: &mut Session, matmul: bool) -> Result<usize> {
        let path = session.end_profiling()?;
        let file = File::open(path)?;
        if file.metadata()?.len() > 64 * 1024 * 1024 {
            return Err(error("Oversized ORT profile"));
        }
        let events: Vec<serde_json::Value> =
            serde_json::from_reader(std::io::BufReader::new(file))?;
        let count = events
            .iter()
            .filter(|event| heavy_gpu_op(event, matmul))
            .count();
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
        before: Option<physical::Snapshot>,
    ) -> Result<()> {
        if self.measured.load(Ordering::Relaxed) {
            return Ok(());
        }
        metal_step!("modelEvidence", {
            let (index, expected) = self
                .observed
                .get()
                .ok_or(GpuCompatibility::AdapterUnconfirmed)?;
            let (gpu, proof) = self.measure(
                before.ok_or(GpuCompatibility::AdapterUnconfirmed)?,
                *index,
                #[cfg(windows)]
                Some(&expected.binding(*index)),
            )?;
            if &gpu != expected {
                return Err(GpuCompatibility::AdapterUnconfirmed.into());
            }
            let count = Self::profile_nodes(session, false)?;
            println!("{}", self.receipt(job, count, proof)?);
            self.measured.store(true, Ordering::Relaxed);
        });
        Ok(())
    }
}

#[cfg(any(not(windows), test))]
fn native_receipt(receipt: &mut serde_json::Value, gpu: &crate::PhysicalAdapter, total: u32) {
    receipt["dawnAdapterCount"] = total.into();
    if let Some(id) = gpu.registry_id {
        receipt["dawnBackend"] = "Metal".into();
        receipt["adapterRegistryId"] = id.into();
    } else {
        receipt["dawnBackend"] = "Vulkan".into();
        receipt["adapterPciBusId"] = gpu.pci_bus_id.clone().into();
        receipt["vendorId"] = gpu.vendor_id.into();
        receipt["deviceId"] = gpu.device_id.into();
    }
}

fn heavy_gpu_op(event: &serde_json::Value, matmul: bool) -> bool {
    event["cat"] == "Node"
        && event["args"]["provider"] == PROVIDER
        && event["args"]["op_name"].as_str().is_some_and(|op| {
            if cfg!(windows) {
                // Preserve the P1-06 operator set and its reported node count.
                op.contains("MatMul")
                    || op.contains("Conv")
                    || op.contains("Attention")
                    || op == "Gemm"
            } else {
                native_operator(op, matmul)
            }
        })
}

fn native_operator(op: &str, matmul: bool) -> bool {
    matches!(op, "MatMul" | "FusedMatMul" | "Gemm")
        || (!matmul
            && matches!(
                op,
                "Conv"
                    | "FusedConv"
                    | "ConvTranspose"
                    | "Attention"
                    | "MultiHeadAttention"
                    | "GroupQueryAttention"
                    | "MatMulNBits"
            ))
}

#[cfg(test)]
fn selected_adapter(line: &str, index: u32) -> bool {
    adapter_count(line, index).is_some()
}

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
            #[cfg(not(feature = "metal-check"))]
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

    #[cfg(feature = "metal-check")]
    #[test]
    fn metal_markers_flush_before_the_call_and_never_include_its_error() {
        #[derive(Default)]
        struct Sink {
            bytes: Vec<u8>,
            flushes: usize,
        }
        impl Write for Sink {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.bytes.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                self.flushes += 1;
                Ok(())
            }
        }
        fn call(out: &mut Sink, value: Result<u32>) -> Result<u32> {
            let step = MetalStep::enter(out, "ortLoad");
            assert_eq!(step.out.flushes, 1);
            assert_eq!(step.out.bytes, b"metal_check ortLoad enter 0\n");
            let result = value?;
            Ok(step.returned(result))
        }
        for success in [false, true] {
            let mut out = Sink::default();
            let result = call(
                &mut out,
                success.then_some(5).ok_or_else(|| error("/private/error")),
            );
            assert_eq!(result.ok(), success.then_some(5));
            assert_eq!(out.flushes, 2);
            let phase = if success { "returned" } else { "failed" };
            let text = String::from_utf8(out.bytes).unwrap();
            let prefix = format!("metal_check ortLoad enter 0\nmetal_check ortLoad {phase} ");
            assert!(text
                .strip_prefix(&prefix)
                .unwrap()
                .strip_suffix('\n')
                .unwrap()
                .parse::<u64>()
                .is_ok());
        }
    }

    #[test]
    fn native_ep_only_accepts_explicit_vulkan_and_d3d12_options() {
        assert_eq!(dawn_option("windows", Some("D3D12")), Some("D3D12"));
        assert_eq!(dawn_option("windows", None), None);
        assert_eq!(dawn_option("linux", Some("Vulkan")), Some("Vulkan"));
        assert_eq!(dawn_option("linux", None), Some("Vulkan"));
        assert_eq!(dawn_option("macos", Some("Metal")), None);
    }
    #[test]
    fn private_receipts_use_real_platform_identifiers() {
        let mut metal = serde_json::json!({});
        native_receipt(
            &mut metal,
            &PhysicalAdapter {
                registry_id: Some(0x1234_5678_9abc_def0),
                ..Default::default()
            },
            1,
        );
        assert_eq!(
            metal["adapterRegistryId"].as_u64(),
            Some(0x1234_5678_9abc_def0)
        );
        assert_eq!(metal["dawnBackend"], "Metal");
        assert_eq!(metal["dawnAdapterCount"], 1);
        assert!(metal.get("adapterPciBusId").is_none());
        let mut vk = serde_json::json!({});
        native_receipt(
            &mut vk,
            &PhysicalAdapter {
                pci_bus_id: "0001:01:00.0".into(),
                vendor_id: 0x10de,
                device_id: 1,
                ..Default::default()
            },
            2,
        );
        assert_eq!(vk["adapterPciBusId"], "0001:01:00.0");
        assert_eq!(vk["vendorId"], 0x10de);
        assert_eq!(vk["deviceId"], 1);
        assert_eq!(vk["dawnBackend"], "Vulkan");
        assert_eq!(vk["dawnAdapterCount"], 2);
        assert!(vk.get("adapterRegistryId").is_none());
    }
    #[test]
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
        assert!(heavy_gpu_op(&event(PROVIDER, "FusedMatMul"), true));
        assert!(heavy_gpu_op(&event(PROVIDER, "Conv"), false));
        assert!(native_operator("MatMul", true));
        assert!(!native_operator("Conv", true));
        assert!(!heavy_gpu_op(
            &event("CPUExecutionProvider", "FusedMatMul"),
            false
        ));
        assert!(!heavy_gpu_op(&event(PROVIDER, "Memcpy"), false));
        assert!(!native_operator("Convert", false));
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
