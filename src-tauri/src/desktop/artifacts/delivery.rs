//! Keep unfinished steps beside their requested destination on the same volume.
//! The studio never writes through a pre-existing directory or replaces it.
use super::{files, Artifacts, Catalog};
use crate::tasks::{Result, ServiceError};
use serde_json::Value;
use std::{
    io,
    path::{Path, PathBuf},
};

/// Writing another step inside a delivery changes its registered bytes,
/// even if both steps belong to the same project. Sidecars share this parent.
pub(super) fn check_parent(catalog: &Catalog, destination: &Path) -> Result<()> {
    let parent = destination.parent().ok_or_else(invalid)?;
    if let Some(parent) = files::canonical_if_present(parent)? {
        if catalog
            .artifacts
            .iter()
            .any(|a| parent.starts_with(&a.source_output))
        {
            return Err(ServiceError::new(
                "INVALID_OUTPUT",
                "请选择已有交付目录之外的新输出位置",
            ));
        }
    }
    Ok(())
}

pub(crate) struct Delivery {
    directory: tempfile::TempDir,
    destination: PathBuf,
    siblings: Vec<(PathBuf, PathBuf)>,
}
impl Delivery {
    pub(crate) fn stage(destination: PathBuf) -> Result<Self> {
        let directory = tempfile::Builder::new()
            .prefix(".ooo-")
            .tempdir_in(destination.parent().ok_or_else(invalid)?)?;
        Ok(Self {
            directory,
            destination,
            siblings: Vec::new(),
        })
    }

    pub(crate) fn work(&self) -> PathBuf {
        self.directory.path().join("output")
    }

    // Maintain the original extract side directories when available. A second
    // export beside an existing one never writes into the first export.
    pub(crate) fn map_result(&mut self, value: &mut Value) -> Result<()> {
        let parent = self.destination.parent().ok_or_else(invalid)?;
        for (name, key) in [
            ("masks", "masksPath"),
            ("colmap_frames", "colmapFramesPath"),
        ] {
            let path = self.directory.path().join(name);
            if path.is_dir() && std::fs::read_dir(&path)?.next().transpose()?.is_some() {
                let mut target = parent.join(name);
                if target == self.destination || target.try_exists()? {
                    let mut stem = self.destination.file_name().ok_or_else(invalid)?.to_owned();
                    stem.push(format!(".{name}"));
                    target = parent.join(stem);
                }
                value[key] = serde_json::json!(target);
                self.siblings.push((path, target));
            }
        }
        rebase(value, &self.work(), &self.destination);
        Ok(())
    }

    pub(super) fn publish(self, store: &Artifacts, catalog: &Catalog) -> Result<PathBuf> {
        let path = self.work();
        let root = files::canonical(self.directory.path())?;
        if files::canonical(&path)? != root.join("output") {
            return Err(invalid());
        }
        let destination = &self.destination;
        check_parent(catalog, destination)?;
        store.check_destination(destination)?;
        for (from, to) in &self.siblings {
            if !files::canonical(from)?.starts_with(&root) {
                return Err(invalid());
            }
            store.check_destination(to)?;
        }
        super::check_cancel(&store.cancel)?;
        // Publish the primary result last. A competing creator wins without
        // ever having their own files replaced or removed.
        for (from, to) in &self.siblings {
            move_new(from, to)?;
        }
        move_new(&path, destination)?;
        files::canonical(destination)
    }
}

fn invalid() -> ServiceError {
    ServiceError::new("INVALID_OUTPUT", "无法安全写入结果目录")
}

fn rebase(value: &mut Value, stage: &Path, output: &Path) {
    match value {
        Value::String(path) => {
            if let Ok(rest) = Path::new(path).strip_prefix(stage) {
                *path = if rest.as_os_str().is_empty() {
                    output.to_owned()
                } else {
                    output.join(rest)
                }
                .to_string_lossy()
                .into_owned();
            }
        }
        Value::Array(values) => values.iter_mut().for_each(|v| rebase(v, stage, output)),
        Value::Object(map) => map.values_mut().for_each(|v| rebase(v, stage, output)),
        _ => {}
    }
}

#[cfg(windows)]
fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};
    fn wide(p: &Path) -> io::Result<Vec<u16>> {
        let mut value: Vec<u16> = p.as_os_str().encode_wide().collect();
        if value.contains(&0) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        value.push(0);
        Ok(value)
    }
    let (from, to) = (wide(from)?, wide(to)?);
    // SAFETY: both buffers are live, NUL-terminated and exclude embedded NUL.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: absolute paths are valid C strings, preserved throughout the call.
    #[cfg(target_os = "linux")]
    let code = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(target_os = "macos")]
    let code = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if code != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn move_new(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
