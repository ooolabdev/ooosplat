//! Standalone, offline acceptance check for the Apple Silicon candidate pack.
//! Build the packaged example with --features metal-check. No application code calls it.
use std::process::ExitCode;

#[cfg(feature = "worker")]
#[path = "metal_check/mod.rs"]
mod check;

#[cfg(feature = "worker")]
fn main() -> ExitCode {
    check::main()
}

// Keep ordinary builds of all examples independent of the optional worker.
#[cfg(not(feature = "worker"))]
fn main() -> ExitCode {
    eprintln!("Build metal_check with --features worker");
    ExitCode::from(2)
}
