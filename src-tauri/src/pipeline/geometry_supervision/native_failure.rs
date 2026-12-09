//! Bounded evidence from one worker invocation, collected before output tails
//! are truncated. Only the probe may interpret Windows D3D12 diagnostics.
use super::*;
use inference::{NativeEvent, NativePhase, NativeStage};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MogeFailureKind {
    ProbeFailed,
    ProbeResourceExhausted,
    InferenceFailed,
    GeometryComputeFailed,
    DerivedGeometryUnavailable,
}

impl MogeFailureKind {
    pub fn code(self) -> &'static str {
        match self {
            Self::ProbeFailed => "moge_probe_failed",
            Self::ProbeResourceExhausted => "moge_probe_resource_exhausted",
            Self::InferenceFailed => "moge_inference_failed",
            Self::GeometryComputeFailed => "geometry_compute_failed",
            Self::DerivedGeometryUnavailable => "derived_geometry_unavailable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MogeFailure {
    pub kind: MogeFailureKind,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::pipeline) enum ProbeResult {
    Qualified(u32),
    Cpu(String),
    Isolated(MogeFailure),
}

#[derive(Default)]
pub(super) struct Evidence {
    unstaged_probe: bool,
    next: usize,
    open: Option<NativeStage>,
    failed: bool,
    invalid: bool,
    operational: Option<String>,
    memory: Option<String>,
    queue_oom: bool,
    dxc: bool,
    factory: bool,
    selected: bool,
    qualified: Option<String>,
}

impl Evidence {
    pub(super) fn for_probe(d3d12: bool) -> Self {
        Self {
            unstaged_probe: !d3d12,
            ..Self::default()
        }
    }
    pub(super) fn observe(
        &mut self,
        update: &ProcessUpdate,
        job: &str,
        device: inference::Device,
        probe: bool,
    ) {
        let ProcessUpdate::Line { stream, line } = update else {
            return;
        };
        if matches!(stream, ProcessStream::Stderr) {
            let s = line.to_ascii_lowercase();
            if self.operational.is_none()
                && [
                    "permission denied",
                    "access denied",
                    "access is denied",
                    "e_accessdenied",
                    "0x80070005",
                    "disk full",
                    "disk is full",
                    "not enough space on the disk",
                    "no space left",
                    "0x80070070",
                    "os error",
                    "i/o error",
                    "input/output error",
                    "no such file",
                    "file not found",
                    "cannot find the file",
                    "cannot find the path",
                    "failed to open",
                    "sharing violation",
                    "identity mismatch",
                    "source changed",
                    "resource manifest",
                    "hash mismatch",
                    "sha256 mismatch",
                    "checksum mismatch",
                    "shutdown failed",
                    "拒绝访问",
                    "磁盘空间不足",
                    "找不到指定",
                ]
                .iter()
                .any(|needle| s.contains(needle))
            {
                self.operational = Some(line.chars().take(2048).collect());
            }
            if self.memory.is_none()
                && [
                    "e_outofmemory",
                    "0x8007000e",
                    "out of memory",
                    "outofmemory",
                    "bad_alloc",
                    "insufficient memory",
                    "allocation failed",
                    "device removed",
                    "device lost",
                ]
                .iter()
                .any(|needle| s.contains(needle))
            {
                self.memory = Some(line.chars().take(2048).collect());
            }
            self.queue_oom |= s.contains("createcommandqueue")
                && (s.contains("e_outofmemory") || s.contains("0x8007000e"));
            self.dxc |= s.contains("dxc compile failed")
                && (s.contains("e_fail") || s.contains("0x80004005"));
            self.factory |= s.contains("devicefactory")
                && (s.contains("e_nointerface") || s.contains("0x80004002"));
            if let inference::Device::WebGpu { index } = device {
                self.selected |= line.contains(&format!(
                    "WebGPU EP selected physical adapter index {index} of "
                ));
            }
            return;
        }
        if probe && line.contains("adapterQualified") {
            let msg = serde_json::from_str::<serde_json::Value>(line).ok();
            let name = msg.as_ref().and_then(|m| {
                let inference::Device::WebGpu { index } = device else {
                    return None;
                };
                (m["event"] == "adapterQualified"
                    && m["version"] == inference::PROTOCOL_VERSION
                    && m["jobId"] == job
                    && m["index"] == index)
                    .then(|| m["adapter"].as_str())
                    .flatten()
            });
            match name.filter(|n| !n.is_empty() && n.len() <= 160) {
                Some(name)
                    if self.qualified.is_none()
                        && (self.next == 4
                            || (self.unstaged_probe && self.next == 0 && self.open.is_none())) =>
                {
                    self.qualified = Some(name.into())
                }
                _ => self.invalid = true,
            }
            return;
        }
        let event = if probe { "probeNative" } else { "mogeNative" };
        if !line.contains(event) {
            return;
        }
        let Ok(msg) = serde_json::from_str::<NativeEvent>(line) else {
            self.invalid = true;
            return;
        };
        if msg.event != event
            || msg.version != inference::PROTOCOL_VERSION
            || msg.job_id != job
            || msg.device != device
        {
            self.invalid = true;
            return;
        }
        if !probe {
            // Actual inference emits a single failure marker only. Per-image
            // enter/return events are reserved for the bounded adapter probe.
            if !self.failed && msg.phase == NativePhase::Failed && msg.stage != NativeStage::MatMul
            {
                self.failed = true;
            } else {
                self.invalid = true;
            }
            return;
        }
        const ORDER: [NativeStage; 4] = [
            NativeStage::Provider,
            NativeStage::Device,
            NativeStage::Session,
            NativeStage::MatMul,
        ];
        if self.failed || ORDER.get(self.next) != Some(&msg.stage) {
            self.invalid = true;
            return;
        }
        match (self.open, msg.phase) {
            (None, NativePhase::Enter) => self.open = Some(msg.stage),
            (Some(stage), phase) if stage == msg.stage && phase != NativePhase::Enter => {
                self.open = None;
                self.next += 1;
                self.failed = phase == NativePhase::Failed;
            }
            _ => self.invalid = true,
        }
    }

    pub(super) fn qualified(&self, name: &str) -> bool {
        !self.invalid
            && !self.failed
            && self.open.is_none()
            && self.qualified.as_deref() == Some(name)
    }

    pub(super) fn observer(
        shared: &Arc<Mutex<Self>>,
        request: &inference::Request,
        probe: bool,
        inner: Option<ProcessObserver>,
    ) -> ProcessObserver {
        let (shared, job, device) = (shared.clone(), request.job_id.clone(), request.device);
        Arc::new(move |update| {
            shared
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .observe(&update, &job, device, probe);
            if let Some(inner) = &inner {
                inner(update);
            }
        })
    }

    pub(super) fn probe_failure(
        &self,
        output: &crate::process::ProcessOutput,
        device: inference::Device,
        d3d12: bool,
    ) -> Result<Option<ProbeResult>> {
        use ProbeResult::{Cpu, Isolated};
        let mut diagnostic = format!(
            "WebGPU adapter probe failed ({}): {}",
            output.termination,
            output.failure_detail()
        );
        if let Some(cause) = &self.operational {
            return Err(geometry::invalid(&format!("{diagnostic}\n{cause}")));
        }
        if let Some(cause) = &self.memory {
            if !diagnostic.contains(cause) {
                diagnostic.push('\n');
                diagnostic.push_str(cause);
            }
        }
        if d3d12 && self.queue_oom && !self.invalid && (self.open.is_some() || self.failed) {
            return Ok(Some(Isolated(MogeFailure {
                kind: MogeFailureKind::ProbeResourceExhausted,
                detail: diagnostic,
            })));
        }
        if self.memory.is_none() && !self.invalid {
            if let Some(typed) = compatibility_exit(device, output) {
                if typed == inference::GpuCompatibility::AdapterUnconfirmed && self.selected {
                    return Ok(None); // Dawn selected this index, but physical identity did not match.
                }
                return Ok(Some(Cpu(format!("webgpu_{typed}"))));
            }
            if d3d12 && (self.open.is_some() || self.failed) {
                let reason = if self.dxc {
                    Some("webgpu_dxc_compile_failed")
                } else if self.factory {
                    Some("webgpu_device_factory_unavailable")
                } else if self.open.is_some()
                    && output.termination.windows_status.as_deref() == Some("0xC0000409")
                {
                    Some("webgpu_probe_fail_fast")
                } else {
                    None
                };
                if let Some(reason) = reason {
                    return Ok(Some(Cpu(reason.into())));
                }
            }
        }
        if output.termination.abnormal() || (self.failed && !self.invalid) {
            return Ok(Some(Isolated(MogeFailure {
                kind: MogeFailureKind::ProbeFailed,
                detail: diagnostic,
            })));
        }
        Err(geometry::invalid(&diagnostic)
            .in_geometry_operation(crate::error::GEOMETRY_INFERENCE_FAILURE))
    }

    pub(super) fn inference_failure(
        &self,
        output: &crate::process::ProcessOutput,
        device: inference::Device,
    ) -> Result<Preparation> {
        let mut detail = format!(
            "MoGe inference failed ({}): {}",
            output.termination,
            output.failure_detail()
        );
        if let Some(cause) = &self.operational {
            return Err(geometry::invalid(&format!("{detail}\n{cause}")));
        }
        if let Some(cause) = &self.memory {
            if !detail.contains(cause) {
                detail.push('\n');
                detail.push_str(cause);
            }
        } else if !self.invalid {
            if let Some(reason) = compatibility_exit(device, output) {
                return Ok(Preparation::CpuRequired { reason, detail });
            }
        }
        if output.termination.abnormal() || (self.failed && !self.invalid) {
            return Ok(Preparation::Isolated(MogeFailure {
                kind: MogeFailureKind::InferenceFailed,
                detail,
            }));
        }
        Err(geometry::invalid(&detail)
            .in_geometry_operation(crate::error::GEOMETRY_INFERENCE_FAILURE))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::{ProcessOutput, ProcessTermination};
    const GPU: inference::Device = inference::Device::WebGpu { index: 2 };
    fn output(code: u32) -> ProcessOutput {
        ProcessOutput {
            success: false,
            exit_code: Some(code as i32),
            termination: ProcessTermination {
                exit_code: Some(code as i32),
                windows_status: Some(format!("0x{code:08X}")),
                ..Default::default()
            },
            stdout: String::new(),
            stderr: String::new(),
        }
    }
    fn observe(e: &mut Evidence, stream: ProcessStream, value: &str) {
        e.observe(
            &ProcessUpdate::Line {
                stream,
                line: value.into(),
            },
            "this-job",
            GPU,
            true,
        );
    }
    fn marker(phase: &str) -> String {
        serde_json::json!({"version":inference::PROTOCOL_VERSION,"jobId":"this-job","device":GPU,
            "event":"probeNative","stage":"provider","phase":phase})
        .to_string()
    }
    fn classify(
        phase: Option<&str>,
        diagnostics: &[&str],
        code: u32,
    ) -> Result<Option<ProbeResult>> {
        let mut facts = Evidence::default();
        if let Some(phase) = phase {
            observe(&mut facts, ProcessStream::Stdout, &marker("enter"));
            if phase != "enter" {
                observe(&mut facts, ProcessStream::Stdout, &marker(phase));
            }
        }
        for line in diagnostics {
            observe(&mut facts, ProcessStream::Stderr, line);
        }
        facts.probe_failure(&output(code), GPU, true)
    }

    #[test]
    fn three_native_signatures_and_operational_precedence() {
        let fast = 0xc0000409;
        for (phase, diagnostic, code, reason) in [
            (
                "failed",
                "DXC compile failed with E_FAIL",
                1,
                "webgpu_dxc_compile_failed",
            ),
            (
                "failed",
                "D3D12CreateDeviceFactory: E_NOINTERFACE",
                1,
                "webgpu_device_factory_unavailable",
            ),
            ("enter", "", fast, "webgpu_probe_fail_fast"),
        ] {
            assert_eq!(
                classify(Some(phase), &[diagnostic], code).unwrap(),
                Some(ProbeResult::Cpu(reason.into()))
            );
        }
        assert!(matches!(
            classify(
                Some("enter"),
                &[
                    "DXC compile failed with E_FAIL",
                    "D3D12 CreateCommandQueue: E_OUTOFMEMORY"
                ],
                fast
            )
            .unwrap(),
            Some(ProbeResult::Isolated(MogeFailure {
                kind: MogeFailureKind::ProbeResourceExhausted,
                ..
            }))
        ));
        for io in [
            "permission denied",
            "disk full",
            "os error 112",
            "resource manifest mismatch",
        ] {
            assert!(
                classify(Some("enter"), &[io, "DXC compile failed with E_FAIL"], fast).is_err()
            );
        }
        for phase in [None, Some("returned"), Some("failed")] {
            assert!(matches!(
                classify(phase, &[], fast).unwrap(),
                Some(ProbeResult::Isolated(MogeFailure {
                    kind: MogeFailureKind::ProbeFailed,
                    ..
                }))
            ));
        }
        assert!(classify(None, &["DXC compile failed with E_FAIL"], 1).is_err());
        assert!(classify(Some("returned"), &["DeviceFactory: E_NOINTERFACE"], 1).is_err());
        assert!(matches!(
            classify(Some("failed"), &["E_FAIL"], 1).unwrap(),
            Some(ProbeResult::Isolated(_))
        ));
    }

    #[test]
    fn evidence_is_bound_to_one_input_and_invocation() {
        for stale in [
            marker("enter").replace("this-job", "other-job"),
            marker("enter").replace("\"index\":2", "\"index\":3"),
            marker("enter").replace("\"version\":1", "\"version\":3"),
            marker("enter").replace("provider", "matMul"),
        ] {
            let mut facts = Evidence::default();
            observe(&mut facts, ProcessStream::Stdout, &stale);
            assert!(matches!(
                facts.probe_failure(&output(0xc0000409), GPU, true).unwrap(),
                Some(ProbeResult::Isolated(_))
            ));
        }
        let mut facts = Evidence::default();
        observe(&mut facts, ProcessStream::Stderr, &marker("enter"));
        assert!(facts.open.is_none());
        observe(&mut facts, ProcessStream::Stdout, &marker("enter"));
        assert!(matches!(
            facts
                .probe_failure(&output(0xc0000409), GPU, false)
                .unwrap(),
            Some(ProbeResult::Isolated(_))
        ));
        let qualified=serde_json::json!({"version":1,"jobId":"this-job","event":"adapterQualified","index":2,"adapter":"physical GPU"}).to_string();
        observe(&mut facts, ProcessStream::Stdout, &marker("returned"));
        assert!(!facts.qualified("physical GPU"));
        for stage in ["device", "session", "matMul"] {
            for phase in ["enter", "returned"] {
                observe(
                    &mut facts,
                    ProcessStream::Stdout,
                    &marker(phase).replace("provider", stage),
                );
            }
        }
        observe(&mut facts, ProcessStream::Stdout, &qualified);
        assert!(facts.qualified("physical GPU"));
        assert!(!facts.qualified("another GPU"));
        observe(&mut facts, ProcessStream::Stdout, &qualified);
        assert!(!facts.qualified("physical GPU"));
    }

    #[test]
    fn unstaged_platform_probe_keeps_its_original_physical_binding_check() {
        let line = serde_json::json!({"version":inference::PROTOCOL_VERSION,"jobId":"this-job","event":"adapterQualified","index":2,"adapter":"physical GPU"}).to_string();
        for (d3d12, expected) in [(true, false), (false, true)] {
            let mut facts = Evidence::for_probe(d3d12);
            observe(&mut facts, ProcessStream::Stdout, &line);
            assert_eq!(facts.qualified("physical GPU"), expected);
            assert!(!facts.qualified("other GPU"));
        }
    }

    #[test]
    fn actual_request_keeps_operational_error_even_when_only_exit_78_remains_in_tail() {
        let mut exit = output(inference::GPU_INCOMPATIBLE_EXIT as u32);
        exit.stderr = r#"{"event":"webgpuIncompatible","reason":"unsupported_operator"}"#.into();
        assert!(matches!(
            Evidence::default().inference_failure(&exit, GPU),
            Ok(Preparation::CpuRequired {
                reason: inference::GpuCompatibility::UnsupportedOperator,
                ..
            })
        ));
        for cause in [
            "writing receipt: disk full",
            "opening tensor: permission denied",
            "Inference resource identity mismatch",
        ] {
            let mut facts = Evidence::default();
            for line in [cause, &exit.stderr] {
                facts.observe(
                    &ProcessUpdate::Line {
                        stream: ProcessStream::Stderr,
                        line: line.into(),
                    },
                    "this-job",
                    GPU,
                    false,
                );
            }
            let Err(error) = facts.inference_failure(&exit, GPU) else {
                panic!("lost {cause}")
            };
            assert!(error.to_string().contains(cause));
        }
        let mut facts = Evidence::default();
        facts.observe(
            &ProcessUpdate::Line {
                stream: ProcessStream::Stdout,
                line: marker("failed")
                    .replace("probeNative", "mogeNative")
                    .replace("provider", "prediction"),
            },
            "this-job",
            GPU,
            false,
        );
        let mut crashed = output(0xc0000409);
        crashed.stderr = "DXC compile failed with E_FAIL".into();
        assert!(matches!(
            facts.inference_failure(&crashed, GPU),
            Ok(Preparation::Isolated(MogeFailure {
                kind: MogeFailureKind::InferenceFailed,
                ..
            }))
        ));
        let mut stale = Evidence::default();
        stale.observe(
            &ProcessUpdate::Line {
                stream: ProcessStream::Stdout,
                line: marker("enter").replace("probeNative", "mogeNative"),
            },
            "different-job",
            GPU,
            false,
        );
        assert!(stale.inference_failure(&exit, GPU).is_err());
    }
}
