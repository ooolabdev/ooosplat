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

fn wait(child: &mut Child, timeout: Duration, logs: [&File; 2]) -> Check<ExitStatus> {
    let start = Instant::now();
    let reason = loop {
        match child.try_wait() {
            Ok(Some(exit)) => return Ok(exit),
            Err(_) => break "worker_wait",
            Ok(None) => {}
        }
        if start.elapsed() >= timeout {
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
    command
        .arg(flag)
        .arg(request)
        .current_dir(work)
        .env_clear()
        .env("HOME", work)
        .env("TMPDIR", work)
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .stdin(Stdio::null())
        .stdout(stdout.try_clone().map_err(|_| "temporary_log")?)
        .stderr(stderr.try_clone().map_err(|_| "temporary_log")?);
    let version = if flag == GEOMETRY_CHILD {
        job::VERSION
    } else {
        command.env(
            "DYLD_LIBRARY_PATH",
            program.parent().ok_or("runtime_directory")?,
        );
        PROTOCOL_VERSION
    };
    let mut child = command.spawn().map_err(|_| "worker_spawn")?;
    let timeout = Duration::from_secs(if flag == "--request" { 600 } else { 120 });
    let result = wait(&mut child, timeout, [&stdout, &stderr]);
    let parsed = read(stdout).and_then(|s| events(&s, job, version, item));
    let status = result?;
    if !status.success() {
        item["exitCode"] = json!(status.code());
        return Err(failure(status, &read(stderr).unwrap_or_default()));
    }
    parsed
}
