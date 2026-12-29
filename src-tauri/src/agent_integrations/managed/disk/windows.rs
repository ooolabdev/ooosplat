use super::Id;
use std::{
    fs::{self, File, OpenOptions},
    io,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileInformationByHandle, MoveFileExW, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, MOVEFILE_REPLACE_EXISTING,
    MOVEFILE_WRITE_THROUGH,
};

pub(super) struct Directory(Vec<File>);

fn info(file: &File, directory: bool) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    // SAFETY: the output is plain integer data and the handle remains live.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
        || (!directory && info.nNumberOfLinks != 1)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(info)
}

fn identity(data: BY_HANDLE_FILE_INFORMATION) -> Id {
    (
        u64::from(data.dwVolumeSerialNumber),
        (u64::from(data.nFileIndexHigh) << 32) | u64::from(data.nFileIndexLow),
    )
}

pub(super) fn file_id(file: &File) -> io::Result<Id> {
    info(file, false).map(identity)
}

impl Directory {
    pub fn root(path: &Path) -> io::Result<Self> {
        let mut root = Self(Vec::new());
        root.descend(path)?;
        Ok(root)
    }

    pub fn descend(&mut self, path: &Path) -> io::Result<()> {
        let dir = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        info(&dir, true)?;
        self.0.push(dir);
        Ok(())
    }

    pub fn id(&self) -> io::Result<Id> {
        info(self.0.last().ok_or(io::ErrorKind::InvalidInput)?, true).map(identity)
    }

    pub fn mkdir(&self, path: &Path) -> io::Result<()> {
        fs::create_dir(path)
    }

    pub fn open(&self, path: &Path, create: bool) -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .write(create)
            .create_new(create)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        info(&file, false)?;
        Ok(file)
    }

    pub fn unlink(&self, path: &Path, directory: bool) -> io::Result<()> {
        if directory {
            fs::remove_dir(path)
        } else {
            fs::remove_file(path)
        }
    }

    pub fn rename(&self, from: &Path, to: &Path, replace: bool) -> io::Result<()> {
        let wide = |path: &Path| {
            path.as_os_str()
                .encode_wide()
                .chain([0])
                .collect::<Vec<_>>()
        };
        let (from, to) = (wide(from), wide(to));
        let mut flags = MOVEFILE_WRITE_THROUGH;
        if replace {
            flags |= MOVEFILE_REPLACE_EXISTING;
        }
        // SAFETY: both absolute paths were checked for embedded NULs and the
        // buffers remain live, terminated and in the same pinned directory.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), flags) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
