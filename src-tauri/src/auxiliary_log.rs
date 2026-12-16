//! Desktop-only, best-effort diagnostics. No project logs, telemetry, engine
//! text or device identifiers. Disk I/O must never block a probe or its reaper.
use std::{
    io::Write,
    sync::{mpsc, OnceLock},
    time::Duration,
};

static EVENTS: OnceLock<mpsc::SyncSender<String>> = OnceLock::new();
const MAX_BYTES: usize = 128 * 1024;

pub(crate) fn initialize() {
    let (tx, rx) = mpsc::sync_channel::<String>(128);
    if EVENTS.set(tx).is_err() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("auxiliary-log".into())
        .spawn(move || -> std::io::Result<()> {
            let Ok(root) = crate::project::catalog::app_data_root() else {
                return Ok(());
            };
            let dir = root.join("logs");
            std::fs::create_dir_all(&dir)?;
            let path = dir.join("geometry-probe-latest.log");
            let mut output = None;
            let mut written = 0;
            for line in rx {
                if output.is_none() || written + line.len() > MAX_BYTES {
                    // Replace only our own latest log, never follow an old link.
                    let mut fresh = tempfile::NamedTempFile::new_in(&dir)?;
                    fresh.write_all(line.as_bytes())?;
                    output = Some(fresh.persist(&path)?);
                    written = line.len();
                } else if let Some(ref mut file) = output {
                    file.write_all(line.as_bytes())?;
                    written += line.len();
                }
            }
            Ok(())
        });
}

pub(crate) fn record(stage: &'static str, outcome: &'static str, elapsed: Duration) {
    if let Some(tx) = EVENTS.get() {
        let _ = tx.try_send(format!(
            "{} stage={stage} result={outcome} elapsed_ms={}\n",
            chrono::Utc::now().to_rfc3339(),
            elapsed.as_millis()
        ));
    }
}
