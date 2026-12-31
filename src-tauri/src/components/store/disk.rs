//! Open each component relative to a checked parent. On Windows hold the
//! whole directory chain without delete sharing. On Unix use *at operations.
//! No operation opens an existing file with truncate or follows a link.
use super::{invalid, storage, Result};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

#[derive(Clone)]
pub(super) struct Dir {
    pub(super) path: PathBuf,
    handle: Arc<File>,
    #[cfg(windows)]
    _parent: Option<Arc<Dir>>,
}

type Identity = (u64, u64);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Directory,
    Inspect,
    Read,
    Create,
    #[cfg(test)]
    Resume,
}

fn checked<T>(result: io::Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        #[cfg(unix)]
        Err(error) if error.raw_os_error() == Some(libc::ELOOP) => Err(invalid()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::InvalidData
                    | io::ErrorKind::NotADirectory
                    | io::ErrorKind::IsADirectory
            ) =>
        {
            Err(invalid())
        }
        Err(error) => Err(storage(error)),
    }
}

/// OOC1 paths have identical semantics on every supported host. In particular
/// a Windows path prefix, alternate stream or DOS device is never a leaf.
pub(super) fn safe_leaf(name: &str) -> bool {
    if name.is_empty()
        || name.encode_utf16().nth(255).is_some()
        || name.ends_with([' ', '.'])
        || name
            .chars()
            .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) {
        return false;
    }
    !matches!(
        stem.strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT")),
        Some("0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
    )
}

#[cfg(test)]
pub(super) fn source(path: &Path) -> Result<File> {
    let parent = Dir::walk(path.parent().ok_or_else(invalid)?, false)?.ok_or_else(invalid)?;
    let leaf = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(invalid)?;
    parent.file(leaf)?.ok_or_else(invalid)
}

impl Dir {
    pub(in crate::components) fn volume(path: &Path) -> Option<u64> {
        for parent in path.ancestors() {
            if let Some(dir) = Self::walk(parent, false).ok()? {
                return Some(dir.identity().ok()?.0);
            }
        }
        None
    }

    pub(super) fn walk(path: &Path, create: bool) -> Result<Option<Self>> {
        Self::walk_except(path, create, None)
    }

    /// Reject aliases as well as lexical nesting. Check every existing
    /// ancestor even when the old store has never been created.
    pub(super) fn separate(path: &Path, other: &Self) -> Result<Option<Self>> {
        Self::walk_except(path, false, Some(other.identity()?))
    }

    fn walk_except(path: &Path, create: bool, avoid: Option<Identity>) -> Result<Option<Self>> {
        if !path.is_absolute()
            || path
                .components()
                .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
        {
            return Err(invalid());
        }
        #[cfg(windows)]
        if !matches!(path.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
        {
            return Err(invalid());
        }
        let mut chain = path.ancestors().collect::<Vec<_>>().into_iter().rev();
        let base = chain.next().ok_or_else(invalid)?;
        let mut dir = Self::root(base).map_err(storage)?;
        if avoid.is_some() && avoid == Some(dir.identity()?) {
            return Err(invalid());
        }
        for path in chain {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(invalid)?;
            let Some(next) = dir.child(name, create)? else {
                return Ok(None);
            };
            if avoid.is_some() && avoid == Some(next.identity()?) {
                return Err(invalid());
            }
            dir = next;
        }
        Ok(Some(dir))
    }

    fn open(&self, name: &str, access: Access) -> Result<Option<File>> {
        if !safe_leaf(name) {
            return Err(invalid());
        }
        checked(self.open_leaf(name, access))
    }

    pub(super) fn child(&self, name: &str, create: bool) -> Result<Option<Self>> {
        match self.open(name, Access::Directory)? {
            Some(file) => Ok(Some(self.descend(name, file))),
            None if create => self.create_dir(name).map(Some),
            None => Ok(None),
        }
    }

    pub(super) fn create_dir(&self, name: &str) -> Result<Self> {
        if !safe_leaf(name) {
            return Err(invalid());
        }
        self.mkdir(name).map_err(storage)?;
        self.child(name, false)?.ok_or_else(invalid)
    }

    pub(super) fn file(&self, name: &str) -> Result<Option<File>> {
        self.open(name, Access::Read)
    }

    pub(super) fn create(&self, name: &str) -> Result<File> {
        self.open(name, Access::Create)?.ok_or_else(invalid)
    }

    #[cfg(test)]
    pub(super) fn resume(&self, name: &str) -> Result<File> {
        self.open(name, Access::Resume)?.ok_or_else(invalid)
    }

    pub(super) fn size(&self, name: &str) -> Result<Option<u64>> {
        self.open(name, Access::Inspect)?
            .map(|f| f.metadata().map(|m| m.len()).map_err(storage))
            .transpose()
    }

    pub(super) fn read(&self, name: &str, limit: u64) -> Result<Option<Vec<u8>>> {
        let Some(file) = self.file(name)? else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        file.take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(storage)?;
        if bytes.len() as u64 > limit {
            return Err(invalid());
        }
        Ok(Some(bytes))
    }

    pub(super) fn write_new(&self, name: &str, bytes: &[u8]) -> Result<()> {
        let mut file = self.create(name)?;
        if let Err(error) = file.write_all(bytes).and_then(|_| file.sync_all()) {
            drop(file);
            let _ = self.remove_file(name);
            return Err(storage(error));
        }
        Ok(())
    }

    pub(super) fn names(&self) -> Result<Vec<String>> {
        self.names_up_to(usize::MAX)
    }

    /// Stop at the first excess entry instead of buffering arbitrarily many
    /// unknown names (e.g. a nonempty directory chosen as a destination).
    pub(super) fn names_up_to(&self, limit: usize) -> Result<Vec<String>> {
        #[cfg(unix)]
        self.check_path()?;
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.path).map_err(storage)? {
            if names.len() == limit {
                return Err(invalid());
            }
            let name = entry.map_err(storage)?.file_name();
            names.push(name.into_string().map_err(|_| invalid())?);
        }
        #[cfg(unix)]
        self.check_path()?;
        Ok(names)
    }

    pub(super) fn remove_file(&self, name: &str) -> Result<()> {
        if self.file(name)?.is_some() {
            self.unlink(name, false).map_err(storage)?;
        }
        Ok(())
    }

    pub(super) fn remove_dir(&self, name: &str) -> Result<()> {
        if self.child(name, false)?.is_some() {
            // An unexpected child always keeps its parent alive.
            self.unlink(name, true).map_err(storage)?;
        }
        Ok(())
    }

    pub(super) fn sync(&self) -> Result<()> {
        #[cfg(unix)]
        self.handle.sync_all().map_err(storage)?;
        Ok(())
    }
}

#[cfg(windows)]
impl Dir {
    fn info(
        file: &File,
    ) -> io::Result<windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        // SAFETY: the handle is live and info is a writable plain-data buffer.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info)
    }

    fn identity(&self) -> Result<Identity> {
        let info = Self::info(&self.handle).map_err(storage)?;
        Ok((
            u64::from(info.dwVolumeSerialNumber),
            u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
        ))
    }

    fn open_path(path: &Path, access: Access) -> io::Result<File> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE,
        };
        let mut opts = fs::OpenOptions::new();
        opts.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
        match access {
            Access::Directory => opts
                .access_mode(FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE),
            Access::Inspect => opts
                .access_mode(FILE_READ_ATTRIBUTES)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE),
            Access::Read => opts
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE),
            #[cfg(test)]
            Access::Resume => opts.read(true).write(true).share_mode(FILE_SHARE_READ),
            Access::Create => opts
                .read(true)
                .write(true)
                .create_new(access == Access::Create)
                .share_mode(FILE_SHARE_READ),
        };
        let file = opts.open(path)?;
        let info = Self::info(&file)?;
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0)
                != (access == Access::Directory)
            || (access != Access::Directory && info.nNumberOfLinks != 1)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(file)
    }

    fn root(path: &Path) -> io::Result<Self> {
        Ok(Self {
            path: path.to_owned(),
            handle: Arc::new(Self::open_path(path, Access::Directory)?),
            _parent: None,
        })
    }

    fn descend(&self, name: &str, file: File) -> Self {
        Self {
            path: self.path.join(name),
            handle: Arc::new(file),
            _parent: Some(Arc::new(self.clone())),
        }
    }

    fn open_leaf(&self, name: &str, access: Access) -> io::Result<File> {
        Self::open_path(&self.path.join(name), access)
    }

    fn mkdir(&self, name: &str) -> io::Result<()> {
        fs::create_dir(self.path.join(name))
    }

    fn unlink(&self, name: &str, directory: bool) -> io::Result<()> {
        if directory {
            fs::remove_dir(self.path.join(name))
        } else {
            fs::remove_file(self.path.join(name))
        }
    }

    pub(super) fn publish(&self, from: &str, to: &str, replace: bool) -> Result<()> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};
        if replace {
            return fs::rename(self.path.join(from), self.path.join(to)).map_err(storage);
        }
        // On a first install, reject any competing creator in the rename
        // itself. The guarded parent cannot be redirected during this call.
        let parent = self.path.canonicalize().map_err(storage)?;
        let wide = |name: &str| {
            parent
                .join(name)
                .as_os_str()
                .encode_wide()
                .chain([0])
                .collect::<Vec<_>>()
        };
        let (from, to) = (wide(from), wide(to));
        // SAFETY: both NUL-terminated buffers are live and on the same volume.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
            return Err(storage(io::Error::last_os_error()));
        }
        Ok(())
    }
}

#[cfg(unix)]
impl Dir {
    fn root(path: &Path) -> io::Result<Self> {
        Ok(Self {
            path: path.to_owned(),
            handle: Arc::new(File::open(path)?),
        })
    }

    fn descend(&self, name: &str, file: File) -> Self {
        Self {
            path: self.path.join(name),
            handle: Arc::new(file),
        }
    }

    fn fd(&self) -> std::os::fd::RawFd {
        use std::os::fd::AsRawFd;
        self.handle.as_raw_fd()
    }

    fn identity(&self) -> Result<Identity> {
        use std::os::unix::fs::MetadataExt;
        let held = self.handle.metadata().map_err(storage)?;
        Ok((held.dev(), held.ino()))
    }

    fn check_path(&self) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let current = fs::symlink_metadata(&self.path).map_err(storage)?;
        if !current.is_dir() || (current.dev(), current.ino()) != self.identity()? {
            return Err(invalid());
        }
        Ok(())
    }

    fn open_leaf(&self, name: &str, access: Access) -> io::Result<File> {
        use std::os::{fd::FromRawFd, unix::fs::MetadataExt};
        let name = std::ffi::CString::new(name)?;
        let mode = match access {
            Access::Directory => libc::O_RDONLY | libc::O_DIRECTORY,
            Access::Read | Access::Inspect => libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOCTTY,
            Access::Create => libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
            #[cfg(test)]
            Access::Resume => libc::O_RDWR | libc::O_NONBLOCK | libc::O_NOCTTY,
        };
        // SAFETY: a single terminated leaf and the parent descriptor are live.
        let fd = unsafe {
            libc::openat(
                self.fd(),
                name.as_ptr(),
                mode | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600 as libc::c_int,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: openat returned a new, uniquely owned descriptor.
        let file = unsafe { File::from_raw_fd(fd) };
        let meta = file.metadata()?;
        if access != Access::Directory && (!meta.is_file() || meta.nlink() != 1) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(file)
    }

    fn mkdir(&self, name: &str) -> io::Result<()> {
        let name = std::ffi::CString::new(name)?;
        // SAFETY: mkdirat receives a live descriptor and single terminated leaf.
        if unsafe { libc::mkdirat(self.fd(), name.as_ptr(), 0o700) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn unlink(&self, name: &str, directory: bool) -> io::Result<()> {
        let name = std::ffi::CString::new(name)?;
        let flags = if directory { libc::AT_REMOVEDIR } else { 0 };
        // SAFETY: unlinkat receives a live descriptor and single terminated leaf.
        if unsafe { libc::unlinkat(self.fd(), name.as_ptr(), flags) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn publish(&self, from: &str, to: &str, replace: bool) -> Result<()> {
        let from = std::ffi::CString::new(from).map_err(|_| invalid())?;
        let to = std::ffi::CString::new(to).map_err(|_| invalid())?;
        // SAFETY: both leaves are terminated and relative to one held directory.
        let status = unsafe {
            if replace {
                libc::renameat(self.fd(), from.as_ptr(), self.fd(), to.as_ptr())
            } else {
                #[cfg(target_os = "linux")]
                {
                    libc::renameat2(
                        self.fd(),
                        from.as_ptr(),
                        self.fd(),
                        to.as_ptr(),
                        libc::RENAME_NOREPLACE,
                    )
                }
                #[cfg(target_os = "macos")]
                {
                    libc::renameatx_np(
                        self.fd(),
                        from.as_ptr(),
                        self.fd(),
                        to.as_ptr(),
                        libc::RENAME_EXCL,
                    )
                }
                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                {
                    return Err(storage(io::ErrorKind::Unsupported.into()));
                }
            }
        };
        if status != 0 {
            return Err(storage(io::Error::last_os_error()));
        }
        Ok(())
    }
}
