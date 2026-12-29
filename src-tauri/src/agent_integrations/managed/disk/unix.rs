use super::Id;
use std::{
    ffi::CString,
    fs::File,
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::Path,
};

pub(super) struct Directory(File);

pub(super) fn file_id(file: &File) -> io::Result<Id> {
    let info = file.metadata()?;
    Ok((info.dev(), info.ino()))
}

fn leaf(path: &Path) -> io::Result<CString> {
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    Ok(CString::new(name.as_bytes())?)
}

fn status(code: libc::c_int) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

impl Directory {
    pub fn root(path: &Path) -> io::Result<Self> {
        File::open(path).map(Self)
    }

    fn open_at(&self, path: &Path, flags: libc::c_int) -> io::Result<File> {
        let name = leaf(path)?;
        // SAFETY: the directory descriptor and single NUL-terminated component
        // are live. A mode is supplied even when O_CREAT is absent.
        let fd = unsafe {
            libc::openat(
                self.0.as_raw_fd(),
                name.as_ptr(),
                flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
                0o600 as libc::c_int,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: openat returned a new owned descriptor.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    pub fn descend(&mut self, path: &Path) -> io::Result<()> {
        self.0 = self.open_at(path, libc::O_RDONLY | libc::O_DIRECTORY)?;
        Ok(())
    }

    pub fn id(&self) -> io::Result<Id> {
        file_id(&self.0)
    }

    pub fn mkdir(&self, path: &Path) -> io::Result<()> {
        let name = leaf(path)?;
        // SAFETY: the name is one component relative to this live directory.
        status(unsafe { libc::mkdirat(self.0.as_raw_fd(), name.as_ptr(), 0o700) })
    }

    pub fn open(&self, path: &Path, create: bool) -> io::Result<File> {
        let flags = if create {
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL
        } else {
            libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOCTTY
        };
        let file = self.open_at(path, flags)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.nlink() != 1 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(file)
    }

    pub fn unlink(&self, path: &Path, directory: bool) -> io::Result<()> {
        let flags = if directory { libc::AT_REMOVEDIR } else { 0 };
        let name = leaf(path)?;
        // SAFETY: the name is one component relative to this live directory.
        status(unsafe { libc::unlinkat(self.0.as_raw_fd(), name.as_ptr(), flags) })
    }

    pub fn rename(&self, from: &Path, to: &Path, replace: bool) -> io::Result<()> {
        let fd = self.0.as_raw_fd();
        let (from, to) = (leaf(from)?, leaf(to)?);
        // SAFETY: both names are live NUL-terminated components of this
        // directory. The no-replace operation is atomic on each supported OS.
        unsafe {
            if replace {
                return status(libc::renameat(fd, from.as_ptr(), fd, to.as_ptr()));
            }
            #[cfg(target_os = "linux")]
            return status(libc::renameat2(
                fd,
                from.as_ptr(),
                fd,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            ));
            #[cfg(target_os = "macos")]
            return status(libc::renameatx_np(
                fd,
                from.as_ptr(),
                fd,
                to.as_ptr(),
                libc::RENAME_EXCL,
            ));
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            Err(io::ErrorKind::Unsupported.into())
        }
    }
}
