use std::{fs, io, path::Path};

/// Bytes available to this user on the target volume, even before the store
/// exists. An access error must not fall through to a different filesystem.
pub(crate) fn disk(path: &Path) -> Option<u64> {
    let path = std::path::absolute(path).ok()?;
    for parent in path.ancestors() {
        match fs::symlink_metadata(parent) {
            Ok(meta) if meta.is_dir() => return available(parent),
            Ok(meta) if parent == path && meta.is_file() => continue,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            _ => return None,
        }
    }
    None
}

#[cfg(windows)]
fn available(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let path: Vec<_> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut n = 0;
    // SAFETY: NUL-terminated buffer and valid output for the duration of the call.
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut n,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(n)
}

#[cfg(unix)]
fn available(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut out = std::mem::MaybeUninit::uninit();
    // SAFETY: statvfs initializes the buffer precisely on success.
    let fs = unsafe {
        if libc::statvfs(path.as_ptr(), out.as_mut_ptr()) != 0 {
            return None;
        }
        out.assume_init()
    };
    Some((fs.f_bavail as u128 * fs.f_frsize as u128).min(u64::MAX as u128) as u64)
}
