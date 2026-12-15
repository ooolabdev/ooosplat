mod geometry;
mod inference;
mod maps;
mod process;

use ooo_splat_inference::{native_adapter, PhysicalAdapter};
use serde_json::{json, Value};
use std::{
    env, fs,
    io::{self, Write},
    panic::{catch_unwind, AssertUnwindSafe},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::mpsc::{self, RecvTimeoutError},
    time::{Duration, Instant},
};

type Check<T> = Result<T, &'static str>;
const GEOMETRY_CHILD: &str = "--metal-geometry";

// Only static codes and selected measurements cross the report boundary.
// In particular never format an io/ORT error, request, binding or worker line.
fn stage<T>(
    report: &mut Value,
    name: &'static str,
    run: impl FnOnce(&mut Value) -> Check<T>,
) -> Check<T> {
    let _ = writeln!(io::stderr(), "Checking {name}...");
    let start = Instant::now();
    let mut item = json!({});
    let result = catch_unwind(AssertUnwindSafe(|| run(&mut item))).unwrap_or(Err("panic"));
    let status = if result.is_ok() { "PASS" } else { "FAIL" };
    let code = result.as_ref().err().copied().unwrap_or("ok");
    item["status"] = json!(status);
    item["code"] = json!(code);
    item["elapsedMs"] = json!(start.elapsed().as_millis() as u64);
    report[name] = item;
    let _ = writeln!(io::stderr(), "{name} {status} ({code})");
    result
}

fn inventory() -> Check<PhysicalAdapter> {
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        return Err("requires_apple_silicon");
    }
    let devices = native_adapter::inventory().ok_or("metal_inventory_unavailable")?;
    let [gpu] = devices.as_slice() else {
        return Err("metal_inventory_ambiguous");
    };
    if gpu.registry_id.unwrap_or_default() == 0
        || !gpu.pci_bus_id.is_empty()
        || (gpu.vendor_id, gpu.device_id) != (0, 0)
    {
        return Err("metal_identity_invalid");
    }
    Ok(gpu.clone())
}

fn chip_label(name: &str) -> String {
    // Only publish a recognized chip model, never an arbitrary device label.
    if let Some(model) = name.strip_prefix("Apple ") {
        if let Some(rest) = model.strip_prefix(['M', 'A']) {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if (1..=2).contains(&digits)
                && matches!(
                    &rest[digits..],
                    "" | " Pro" | " Max" | " Ultra" | " Bionic" | "X" | "Z"
                )
            {
                return name.to_owned();
            }
        }
    }
    "Apple Silicon".into()
}

fn check(root: &Path, exe: &Path) -> (Value, bool) {
    let start = Instant::now();
    let mut report = json!({"schemaVersion": 2, "chip": null});
    // The initial OS inventory is the only native GPU call outside a child.
    // A stalled enumeration must still allow a failure report to be written.
    let gpu = stage(&mut report, "inventory", |_| {
        let (tx, rx) = mpsc::sync_channel(1);
        let _task = std::thread::Builder::new()
            .spawn(move || {
                let _ = tx.send(inventory());
            })
            .map_err(|_| "inventory_spawn")?;
        rx.recv_timeout(Duration::from_secs(30))
            .map_err(|err| match err {
                RecvTimeoutError::Timeout => "inventory_timeout",
                RecvTimeoutError::Disconnected => "inventory_failed",
            })?
    })
    .ok();
    if let Some(gpu) = &gpu {
        report["chip"] = json!(chip_label(&gpu.name));
    }
    let inference = stage(&mut report, "inference", |item| {
        inference::run(root, gpu.as_ref(), item)
    });
    // Geometry has its own workspace and executable entry point. Even broken
    // ORT libraries, model files or a failed probe cannot suppress this test.
    let geometry = stage(&mut report, "geometry", |item| {
        geometry::run(exe, gpu.as_ref(), item)
    });
    let benchmark = stage(&mut report, "geometryBenchmark", |item| {
        geometry::benchmark(exe, gpu.as_ref(), item)
    });
    let passed = gpu.is_some() && inference.is_ok() && geometry.is_ok() && benchmark.is_ok();
    report["status"] = json!(if passed { "PASS" } else { "FAIL" });
    report["elapsedMs"] = json!(start.elapsed().as_millis() as u64);
    (report, passed)
}

fn write_report(output: Option<PathBuf>) -> Check<bool> {
    let exe = env::current_exe()
        .and_then(fs::canonicalize)
        .map_err(|_| "executable")?;
    let folder = exe.parent().ok_or("executable")?;
    let root = if folder.ends_with("Contents/Helpers") {
        folder.parent().ok_or("executable")?.join("Resources")
    } else {
        folder.to_owned()
    };
    let output = output.unwrap_or_else(|| PathBuf::from("RESULT.json"));
    match fs::symlink_metadata(&output) {
        Ok(_) => return Err("result_already_exists"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err("result_inaccessible"),
    }
    let dir = output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|_| "result_create")?;
    let (report, passed) = check(&root, &exe);
    serde_json::to_writer_pretty(&mut file, &report).map_err(|_| "result_write")?;
    file.write_all(b"\n")
        .and_then(|()| file.as_file().sync_all())
        .map_err(|_| "result_write")?;
    file.persist_noclobber(output)
        .map_err(|_| "result_publish")?;
    Ok(passed)
}

pub(super) fn main() -> ExitCode {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let output = match args.as_slice() {
        [flag, path] if flag == GEOMETRY_CHILD => return geometry::child(Path::new(path)),
        [flag] if flag == "--help" || flag == "-h" => {
            println!("Usage: metal_check [new-result.json]");
            return ExitCode::SUCCESS;
        }
        [] => None,
        [path] => Some(PathBuf::from(path)),
        _ => {
            eprintln!("Usage: metal_check [new-result.json]");
            return ExitCode::from(2);
        }
    };
    match write_report(output) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(code) => {
            eprintln!("metal_check: {code}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_reports_and_unrecognized_chip_labels_are_protected() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("RESULT.json");
        fs::write(&path, b"keep").unwrap();
        assert_eq!(
            write_report(Some(path.clone())),
            Err("result_already_exists")
        );
        assert_eq!(fs::read(path).unwrap(), b"keep");
        assert_eq!(chip_label("Apple M3 Max"), "Apple M3 Max");
        assert_eq!(chip_label("Apple M3 /private/test"), "Apple Silicon");
    }
}
