use super::{error, unavailable, Endpoint, Instance, Result};
use std::{
    fs::{self, File, OpenOptions},
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};
use tokio::net::{UnixListener, UnixStream};

fn uid() -> u32 {
    // SAFETY: geteuid has no arguments or preconditions.
    unsafe { libc::geteuid() }
}

pub(super) fn endpoint(namespace: String, _root: Option<PathBuf>) -> Result<Endpoint> {
    // sockaddr_un is short on macOS. Both binaries must agree even if started
    // with different environment variables, working directories or TMPDIRs.
    let base = if cfg!(target_os = "macos") {
        "/private/tmp"
    } else {
        "/tmp"
    };
    let directory = Path::new(base).join(format!("ooosplat-{}-{namespace}", uid()));
    Ok(Endpoint {
        directory,
        namespace,
    })
}

fn private(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path).map_err(unavailable)?;
    if !meta.is_dir() || meta.uid() != uid() || meta.mode() & 0o077 != 0 {
        return Err(error("CLIENT_AUTH_FAILED"));
    }
    Ok(())
}

fn owner(stream: &UnixStream, pid: Option<u32>) -> bool {
    stream.peer_cred().is_ok_and(|peer| {
        peer.uid() == uid()
            && pid.is_none_or(|id| peer.pid().and_then(|p| u32::try_from(p).ok()) == Some(id))
    })
}

pub(super) async fn connect(endpoint: &Endpoint) -> Result<(UnixStream, Instance)> {
    private(&endpoint.directory)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(endpoint.ticket())
        .map_err(unavailable)?;
    let meta = file.metadata().map_err(unavailable)?;
    if meta.uid() != uid() || meta.mode() & 0o077 != 0 || meta.nlink() != 1 {
        return Err(error("CLIENT_AUTH_FAILED"));
    }
    let instance = Instance::read(file)?;
    let path = endpoint.directory.join("control.sock");
    let meta = fs::symlink_metadata(&path).map_err(unavailable)?;
    if !meta.file_type().is_socket() || meta.uid() != uid() || meta.mode() & 0o077 != 0 {
        return Err(error("CLIENT_AUTH_FAILED"));
    }
    let stream = UnixStream::connect(path).await.map_err(unavailable)?;
    if !owner(&stream, Some(instance.pid)) {
        return Err(error("CLIENT_AUTH_FAILED"));
    }
    Ok((stream, instance))
}

pub(super) struct Listener {
    socket: UnixListener,
    path: PathBuf,
    ticket: PathBuf,
    _lock: File,
}

impl Listener {
    pub(super) fn bind(endpoint: &Endpoint, instance: &Instance) -> Result<Self> {
        match fs::DirBuilder::new()
            .mode(0o700)
            .create(&endpoint.directory)
        {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        private(&endpoint.directory)?;
        let lock = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&endpoint.directory)?;
        lock.try_lock().map_err(|_| error("CLIENT_NOT_READY"))?;
        let path = endpoint.directory.join("control.sock");
        // The directory lock is held until the last cleanup. Only a stale
        // socket left by an interrupted desktop may be replaced here.
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_socket() && meta.uid() == uid() => {
                fs::remove_file(&path)?
            }
            Ok(_) => return Err(error("CLIENT_AUTH_FAILED")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let ticket = endpoint.ticket();
        let file = tempfile::NamedTempFile::new_in(&endpoint.directory)?;
        file.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
        instance.write(file.as_file())?;
        let socket = UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        file.persist(&ticket).map_err(|e| e.error)?;
        Ok(Self {
            socket,
            path,
            ticket,
            _lock: lock,
        })
    }

    pub(super) async fn accept(&mut self) -> Result<Option<UnixStream>> {
        use std::io::ErrorKind;
        match self.socket.accept().await {
            Ok((stream, _)) => Ok(owner(&stream, None).then_some(stream)),
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::Interrupted
                        | ErrorKind::ConnectionAborted
                        | ErrorKind::ConnectionReset
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.ticket);
        let _ = fs::remove_file(&self.path);
    }
}
