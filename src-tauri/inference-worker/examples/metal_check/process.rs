use super::{Check, GEOMETRY_CHILD};
use ooo_splat_inference::{geometry_job as job, GPU_INCOMPATIBLE_EXIT, PROTOCOL_VERSION};
use serde_json::{json, Value};
use std::{
    fs::File,
    io::{Read, Seek},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

const LOG_LIMIT: u64 = 2 * 1024 * 1024;
const POLL: Duration = Duration::from_millis(40);
const KIT_HOME: &str = "OOOSPLAT_METAL_KIT_HOME";
const STAGES: &[&str] = &[
    "verifyPlugin",
    "resolveTarget",
    "ortLoad",
    "ortConfigure",
    "ortCommit",
    "ortCurrent",
    "setLogLevel",
    "registerEpLibrary",
    "probeDevices",
    "probeConfigure",
    "probeSession",
    "probeEvidence",
    "modelDevices",
    "modelConfigure",
    "modelSession",
    "mogeSession",
    "modelEvidence",
    "mogePrediction",
    "unregisterEpLibrary",
];

// Project only exact, bounded markers from this child's private stderr.
// Neither the raw line nor any of its strings can enter the report.
fn marker(bytes: &[u8]) -> Option<(usize, &'static str, u64)> {
    let line = std::str::from_utf8(bytes).ok()?;
    let line = line.strip_suffix('\r').unwrap_or(line);
    let (stage, phase, digits) = if let Some(ms) = line.strip_prefix("moge_session_ms=") {
        ("mogeSession", "returned", ms)
    } else if let Some(ms) = line.strip_prefix("moge_prediction_ms=") {
        ("mogePrediction", "returned", ms)
    } else {
        let (stage, rest) = line.strip_prefix("metal_check ")?.split_once(' ')?;
        if stage.starts_with("moge") {
            return None;
        }
        let (phase, ms) = rest.split_once(' ')?;
        let phase = match phase {
            "enter" if ms == "0" => "enter",
            "returned" => "returned",
            "failed" => "failed",
            _ => return None,
        };
        (stage, phase, ms)
    };
    if digits.len() > 6 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let ms = digits.parse().ok()?;
    let index = STAGES.iter().position(|&s| s == stage)?;
    (ms <= 600_000).then_some((index, phase, ms))
}

#[derive(Default)]
struct Diagnostics {
    offset: u64,
    pending: Vec<u8>,
    last: Option<(usize, &'static str)>,
    failed: Option<usize>,
    timings: serde_json::Map<String, Value>,
}

impl Diagnostics {
    fn observe(&mut self, index: usize, phase: &'static str, ms: u64, probe: bool) -> bool {
        let stage = STAGES[index];
        let model = stage.starts_with("moge") || stage.starts_with("model");
        if (probe && model) || (self.failed.is_some() && stage != "unregisterEpLibrary") {
            return false;
        }
        // Each native step can enter once and return/fail only if in flight.
        // The existing model timings are single completion lines.
        if phase == "enter" || stage.starts_with("moge") {
            if self.last.is_some_and(|(i, p)| i >= index || p == "enter")
                || (stage == "mogePrediction" && !self.timings.contains_key("mogeSession"))
            {
                return false;
            }
        } else if self.last != Some((index, "enter")) {
            return false;
        }
        self.last = Some((index, phase));
        if phase != "enter" {
            self.timings.insert(stage.into(), json!(ms));
        }
        if phase == "failed" {
            self.failed = Some(index);
        }
        self.failed.is_none()
    }

    fn feed(&mut self, bytes: &[u8], probe: bool) -> bool {
        let mut progress = false;
        for &b in bytes {
            if b == b'\n' {
                if let Some((stage, phase, ms)) = marker(&self.pending) {
                    progress |= self.observe(stage, phase, ms, probe);
                }
                self.pending.clear();
            } else if self.pending.len() < 80 {
                self.pending.push(b);
            }
        }
        progress
    }

    fn refresh(&mut self, file: &File, probe: bool, running: bool) -> bool {
        // try_clone() shares the child's cursor. On macOS pread never moves
        // it. On non-Unix test hosts defer all reads until after reaping.
        if running && !cfg!(unix) {
            return false;
        }
        let mut buffer = [0; 4096];
        let mut progress = false;
        while self.offset < LOG_LIMIT {
            let len = buffer.len().min((LOG_LIMIT - self.offset) as usize);
            #[cfg(unix)]
            let read = std::os::unix::fs::FileExt::read_at(file, &mut buffer[..len], self.offset);
            #[cfg(not(unix))]
            let read = {
                let mut file = file;
                file.seek(std::io::SeekFrom::Start(self.offset))
                    .and_then(|_| file.read(&mut buffer[..len]))
            };
            let Ok(n) = read else { break };
            if n == 0 {
                break;
            }
            self.offset += n as u64;
            progress |= self.feed(&buffer[..n], probe);
        }
        progress
    }

    fn report(self) -> Value {
        // A successful cleanup must not hide why model setup or execution
        // failed. If cleanup itself hangs, keep its live entry instead.
        let last = match (self.last, self.failed) {
            (Some((_, "returned")), Some(i)) => Some((i, "failed")),
            (last, _) => last,
        };
        json!({
            "lastStage": last.map(|(i, _)| STAGES[i]),
            "lastPhase": last.map(|(_, p)| p),
            "timingsMs": self.timings,
        })
    }
}

fn expired(flag: &str, elapsed: Duration, idle: Duration) -> bool {
    elapsed >= Duration::from_secs(if flag == "--request" { 600 } else { 120 })
        || (flag == "--probe-webgpu" && idle >= Duration::from_secs(60))
}

fn wait(
    child: &mut Child,
    flag: &str,
    logs: [&File; 2],
    diagnostics: &mut Diagnostics,
) -> Check<ExitStatus> {
    let start = Instant::now();
    let mut progress = start;
    let reason = loop {
        match child.try_wait() {
            Ok(Some(exit)) => return Ok(exit),
            Err(_) => break "worker_wait",
            Ok(None) => {}
        }
        if flag == "--probe-webgpu" && diagnostics.refresh(logs[1], true, true) {
            progress = Instant::now();
        }
        if expired(flag, start.elapsed(), progress.elapsed()) {
            break "worker_timeout";
        }
        if logs
            .iter()
            .any(|log| log.metadata().map_or(true, |s| s.len() > LOG_LIMIT))
        {
            break "worker_output_limit";
        }
        sleep(POLL);
    };
    // Never block on a pipe, a logger thread or an unresponsive driver, even
    // if the child was killed part way through a native call.
    let _ = child.kill();
    let stop = Instant::now();
    while stop.elapsed() < Duration::from_secs(2) {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return Err(reason);
        }
        sleep(POLL);
    }
    Err("worker_kill_timeout")
}

fn read(mut file: File) -> Check<String> {
    let mut bytes = Vec::new();
    file.rewind().map_err(|_| "worker_output_read")?;
    file.take(LOG_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "worker_output_read")?;
    if bytes.len() as u64 > LOG_LIMIT {
        return Err("worker_output_limit");
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn failure(exit: ExitStatus, stderr: &str) -> &'static str {
    let msg: Value = serde_json::from_str(stderr.lines().last().unwrap_or("")).unwrap_or_default();
    let reason = msg["reason"].as_str();
    match (exit.code(), msg["event"].as_str()) {
        (Some(GPU_INCOMPATIBLE_EXIT), Some("webgpuIncompatible")) => match reason {
            Some("adapter_unavailable") => "adapter_unavailable",
            Some("adapter_unconfirmed") => "adapter_unconfirmed",
            Some("unsupported_operator") => "unsupported_operator",
            Some("no_gpu_compute") => "no_gpu_compute",
            _ => "webgpu_incompatible",
        },
        (Some(job::FALLBACK_EXIT), Some("geometryFallback")) => match reason {
            Some("adapter_unavailable") => "adapter_unavailable",
            Some("adapter_unconfirmed") => "adapter_unconfirmed",
            Some("incompatible_limits") => "incompatible_limits",
            Some("allocation_oom") => "allocation_oom",
            _ => "geometry_fallback",
        },
        (Some(_), _) => "worker_exit",
        (None, _) => "worker_signal",
    }
}

fn events(stdout: &str, job: &str, version: u32, item: &mut Value) -> Check<Vec<Value>> {
    let mut events = Vec::new();
    for line in stdout.lines() {
        let event: Value = match serde_json::from_str(line) {
            Ok(event) => event,
            Err(_) if !line.trim_start().starts_with('{') => continue,
            Err(_) => return Err("event_malformed"),
        };
        if event["version"].as_u64() != Some(u64::from(version)) || event["jobId"] != job {
            return Err("event_identity");
        }
        // A timeout/crash can leave only the last native entry in the trace.
        if matches!(event["event"].as_str(), Some("probeNative" | "mogeNative"))
            && matches!(
                event["stage"].as_str(),
                Some("provider" | "device" | "session" | "matMul" | "prediction")
            )
            && matches!(
                event["phase"].as_str(),
                Some("enter" | "returned" | "failed")
            )
        {
            item["nativeStage"] = event["stage"].clone();
            item["nativePhase"] = event["phase"].clone();
        }
        if events.len() >= 128 {
            return Err("event_limit");
        }
        events.push(event);
    }
    Ok(events)
}

fn child_environment(
    command: &mut Command,
    flag: &str,
    work: &Path,
    home: Option<&std::ffi::OsStr>,
) {
    command
        .env_clear()
        .env("HOME", work)
        .env("TMPDIR", work)
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    if matches!(flag, "--probe-webgpu" | "--request") {
        if let Some(home) = home {
            command.env(KIT_HOME, home);
        }
    }
}

pub(super) fn run(
    program: &Path,
    flag: &str,
    request: &Path,
    work: &Path,
    job: &str,
    item: &mut Value,
) -> Check<Vec<Value>> {
    // Anonymous files allow both streams to drain without exposing diagnostics
    // to the terminal or leaving logs in the package. All paths are absolute.
    let stdout = tempfile::tempfile_in(work).map_err(|_| "temporary_log")?;
    let stderr = tempfile::tempfile_in(work).map_err(|_| "temporary_log")?;
    let mut command = Command::new(program);
    child_environment(
        &mut command,
        flag,
        work,
        std::env::var_os(KIT_HOME).as_deref(),
    );
    command
        .arg(flag)
        .arg(request)
        .current_dir(work)
        .stdin(Stdio::null())
        .stdout(stdout.try_clone().map_err(|_| "temporary_log")?)
        .stderr(stderr.try_clone().map_err(|_| "temporary_log")?);
    let version = if flag == GEOMETRY_CHILD {
        job::VERSION
    } else {
        PROTOCOL_VERSION
    };
    let mut child = command.spawn().map_err(|_| "worker_spawn")?;
    let mut diagnostics = Diagnostics::default();
    let result = wait(&mut child, flag, [&stdout, &stderr], &mut diagnostics);
    let running = matches!(result, Err("worker_kill_timeout"));
    if matches!(flag, "--probe-webgpu" | "--request") {
        diagnostics.refresh(&stderr, flag == "--probe-webgpu", running);
        item["diagnostics"] = diagnostics.report();
    }
    if running {
        return Err("worker_kill_timeout");
    }
    let parsed = read(stdout).and_then(|s| events(&s, job, version, item));
    let status = result?;
    if !status.success() {
        item["exitCode"] = json!(status.code());
        return Err(failure(status, &read(stderr).unwrap_or_default()));
    }
    parsed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsStr, io::Write};

    #[test]
    fn stalled_provider_keeps_only_the_last_valid_entry() {
        let mut d = Diagnostics::default();
        assert!(!d.feed(b"ort: /private/user/model\nmetal_check ortLoad ent", true));
        assert!(d.feed(b"er 0\nmetal_check ortLoad returned 7\n", true));
        assert!(d.feed(b"metal_check registerEpLibrary enter 0\n", true));
        for line in [
            "metal_check registerEpLibrary enter 0\n",
            "metal_check registerEpLibrary returned +9\n",
            "metal_check registerEpLibrary returned 600001\n",
            "metal_check registerEpLibrary returned 1 private\n",
            "metal_check ortLoad returned 123\n",
            "metal_check ortCurrent enter 0\n",
            "metal_check probeDevices enter 0\n",
            "metal_check /private/device enter 0\n",
            "metal_check registerEpLibrary heartbeat 0\n",
            "moge_session_ms=13\n",
            "metal_check registerEpLibrary returned 2",
        ] {
            assert!(!d.feed(line.as_bytes(), true));
        }
        let mut item = json!({"diagnostics": d.report()});
        let event = json!({
            "event":"probeNative", "version":PROTOCOL_VERSION,"jobId":"private-id",
            "stage":"provider","phase":"enter",
        });
        let stdout = event.to_string();
        assert_eq!(
            events(&stdout, "wrong", PROTOCOL_VERSION, &mut item),
            Err("event_identity")
        );
        assert_eq!(
            events(&stdout, "private-id", PROTOCOL_VERSION, &mut item).unwrap(),
            [event]
        );
        assert_eq!(
            item,
            json!({
                "nativeStage":"provider", "nativePhase":"enter",
                "diagnostics":{
                    "lastStage":"registerEpLibrary", "lastPhase":"enter",
                    "timingsMs":{"ortLoad":7}
                }
            })
        );
    }

    #[test]
    fn cleanup_preserves_the_original_failure_unless_it_too_stalls() {
        for completed in [false, true] {
            let mut d = Diagnostics::default();
            assert!(d.feed(b"metal_check probeSession enter 0\n", true));
            assert!(!d.feed(b"metal_check probeSession failed 17\n", true));
            assert!(!d.feed(b"metal_check unregisterEpLibrary enter 0\n", true));
            if completed {
                assert!(!d.feed(b"metal_check unregisterEpLibrary returned 3\n", true));
            }
            let report = d.report();
            assert_eq!(report["timingsMs"]["probeSession"], 17);
            if completed {
                assert_eq!(report["lastStage"], "probeSession");
                assert_eq!(report["lastPhase"], "failed");
                assert_eq!(report["timingsMs"]["unregisterEpLibrary"], 3);
            } else {
                assert_eq!(report["lastStage"], "unregisterEpLibrary");
                assert_eq!(report["lastPhase"], "enter");
            }
        }
    }

    #[test]
    fn cpu_and_gpu_timings_are_independent_and_not_receipts() {
        assert_eq!(
            Diagnostics::default().report(),
            json!({
                "lastStage":null, "lastPhase":null, "timingsMs":{}
            })
        );
        for gpu in [false, true] {
            let mut d = Diagnostics::default();
            assert!(!d.feed(b"moge_prediction_ms=42\nmoge_session_ms=-1\n", false));
            for (i, &stage) in STAGES.iter().enumerate() {
                if !gpu
                    && !matches!(
                        stage,
                        "verifyPlugin"
                            | "ortLoad"
                            | "ortConfigure"
                            | "ortCommit"
                            | "mogeSession"
                            | "mogePrediction"
                    )
                {
                    continue;
                }
                let line = match stage {
                    "mogeSession" => format!("moge_session_ms={i}\r\n"),
                    "mogePrediction" => format!("moge_prediction_ms={i}\n"),
                    _ => format!("metal_check {stage} enter 0\nmetal_check {stage} returned {i}\n"),
                };
                assert!(d.feed(line.as_bytes(), false));
                assert!(!d.feed(line.as_bytes(), false));
                assert_eq!(d.timings[stage], i);
            }
            let mut item = json!({"diagnostics":d.report()});
            assert!(events("", "job", PROTOCOL_VERSION, &mut item)
                .unwrap()
                .is_empty());
            assert_eq!(item["diagnostics"]["lastPhase"], "returned");
            assert_eq!(
                item["diagnostics"]["lastStage"],
                if gpu {
                    "unregisterEpLibrary"
                } else {
                    "mogePrediction"
                }
            );
            assert_eq!(
                item["diagnostics"]["timingsMs"].as_object().unwrap().len(),
                if gpu { STAGES.len() } else { 6 }
            );
        }
    }

    #[test]
    fn only_the_probe_has_a_stall_deadline_and_all_children_have_hard_limits() {
        let secs = Duration::from_secs;
        assert!(!expired("--probe-webgpu", secs(119), secs(59)));
        assert!(expired("--probe-webgpu", secs(60), secs(60)));
        assert!(expired("--probe-webgpu", secs(120), secs(0)));
        for (flag, limit) in [("--request", 600), (GEOMETRY_CHILD, 120)] {
            assert!(!expired(flag, secs(limit - 1), secs(limit - 1)));
            assert!(expired(flag, secs(limit), secs(0)));
        }
    }

    #[test]
    fn live_progress_reads_do_not_move_the_child_cursor_or_replay_a_line() {
        let mut log = tempfile::tempfile().unwrap();
        let mut d = Diagnostics::default();
        log.write_all(b"metal_check ortLoad enter 0\nmetal_check ortLoad ret")
            .unwrap();
        let position = log.stream_position().unwrap();
        assert_eq!(d.refresh(&log, true, true), cfg!(unix));
        assert!(!d.refresh(&log, true, true));
        assert_eq!(log.stream_position().unwrap(), position);
        log.write_all(b"urned 37\n").unwrap();
        assert!(d.refresh(&log, true, false));
        assert!(!d.refresh(&log, true, false));
        assert_eq!(d.report()["timingsMs"]["ortLoad"], 37);
    }

    #[test]
    fn only_inference_children_may_use_the_read_only_model_home() {
        let work = Path::new("temporary");
        for flag in ["--request", "--probe-webgpu", GEOMETRY_CHILD] {
            for home in [None, Some(OsStr::new("/private/model home"))] {
                let mut cmd = Command::new("never-run");
                cmd.env("DYLD_LIBRARY_PATH", "private")
                    .env("SECRET", "private");
                child_environment(&mut cmd, flag, work, home);
                let vars: std::collections::BTreeMap<_, _> = cmd.get_envs().collect();
                let expected = if flag == GEOMETRY_CHILD { None } else { home };
                assert_eq!(vars.get(OsStr::new(KIT_HOME)).copied().flatten(), expected);
                assert_eq!(vars[OsStr::new("HOME")], Some(work.as_os_str()));
                assert_eq!(vars[OsStr::new("TMPDIR")], Some(work.as_os_str()));
                assert_eq!(
                    vars[OsStr::new("PATH")],
                    Some(OsStr::new("/usr/bin:/bin:/usr/sbin:/sbin"))
                );
                assert_eq!(vars.len(), 3 + usize::from(expected.is_some()));
            }
        }
    }
}
