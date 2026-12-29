use super::{error, unavailable, Endpoint, Instance, Result};
use std::{
    ffi::CStr,
    fs::{File, OpenOptions},
    io,
    mem::size_of,
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::null_mut,
    time::Duration,
};
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use windows_sys::Win32::{
    Foundation::{
        LocalFree, ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_NOT_CONNECTED,
        GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    },
    Security::{
        Authorization::{
            ConvertSidToStringSidA, ConvertStringSecurityDescriptorToSecurityDescriptorA,
            SDDL_REVISION_1,
        },
        GetTokenInformation, TokenUser, SECURITY_ATTRIBUTES, SECURITY_MAX_SID_SIZE, TOKEN_QUERY,
        TOKEN_USER,
    },
    Storage::FileSystem::{
        CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ,
    },
    System::{
        Pipes::GetNamedPipeServerProcessId,
        Threading::{
            GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
        },
    },
};

pub(super) fn endpoint(namespace: String, root: Option<PathBuf>) -> Result<Endpoint> {
    let directory = match root {
        Some(path) => path,
        None => dirs::data_local_dir()
            .ok_or_else(|| error("CLIENT_NOT_READY"))?
            .join("SplatStudio"),
    };
    Ok(Endpoint {
        directory,
        namespace,
    })
}

fn sid(process: HANDLE) -> io::Result<String> {
    // SAFETY: process is the current pseudo-handle or an open process with
    // QUERY_LIMITED_INFORMATION. TokenUser contains the SID in the same buffer.
    unsafe {
        let mut raw = null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut raw) == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = OwnedHandle::from_raw_handle(raw);
        const WORDS: usize =
            (size_of::<TOKEN_USER>() + SECURITY_MAX_SID_SIZE as usize).div_ceil(size_of::<usize>());
        let mut buffer = [0usize; WORDS];
        let mut written = 0;
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size_of::<[usize; WORDS]>() as u32,
            &mut written,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut text = null_mut();
        if ConvertSidToStringSidA(user.User.Sid, &mut text) == 0 {
            return Err(io::Error::last_os_error());
        }
        let value = CStr::from_ptr(text.cast()).to_string_lossy().into_owned();
        LocalFree(text.cast());
        Ok(value)
    }
}

fn identity(endpoint: &Endpoint) -> io::Result<(String, String)> {
    // SAFETY: a current-process pseudo-handle is valid without closing.
    let user = sid(unsafe { GetCurrentProcess() })?;
    let name = format!(r"\\.\pipe\OOOSplat-{}-{user}", endpoint.namespace);
    Ok((user, name))
}

// The descriptor is used only during kernel object creation. Never keep a
// borrowed descriptor or token pointer across an asynchronous operation.
fn secured<T>(
    user: &str,
    create: impl FnOnce(&mut SECURITY_ATTRIBUTES) -> io::Result<T>,
) -> io::Result<T> {
    let acl = format!("O:{user}D:P(D;;GA;;;NU)(A;;GA;;;{user})\0");
    let mut descriptor = null_mut();
    // SAFETY: user is the ASCII SID returned by Windows. The SDDL is NUL
    // terminated and the resulting descriptor is freed after the synchronous call.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorA(
            acl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let result = create(&mut SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        });
        LocalFree(descriptor);
        result
    }
}

fn pipe(user: &str, name: &str, first: bool) -> io::Result<NamedPipeServer> {
    secured(user, |attrs| {
        // SAFETY: secured owns both the descriptor and SECURITY_ATTRIBUTES
        // for the entire CreateNamedPipeW call.
        unsafe {
            ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(name, std::ptr::from_mut(attrs).cast())
        }
    })
}

fn lease(user: &str, path: &Path) -> io::Result<File> {
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    secured(user, |attrs| {
        // SAFETY: the path and descriptor outlive CreateFileW. CREATE_NEW
        // cannot follow an existing link or overwrite another live ticket.
        let raw = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_DELETE,
                attrs,
                CREATE_NEW,
                FILE_ATTRIBUTE_HIDDEN | FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: transfer the successfully created handle exactly once.
        Ok(unsafe { File::from_raw_handle(raw) })
    })
}

fn authentic_server(client: &NamedPipeClient, expected: u32, user: &str) -> bool {
    let mut pid = 0;
    // SAFETY: the pipe is open and pid points to a writable DWORD.
    if unsafe { GetNamedPipeServerProcessId(client.as_raw_handle(), &mut pid) } == 0
        || pid != expected
    {
        return false;
    }
    // SAFETY: request only enough rights to identify the server's token.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return false;
    }
    // SAFETY: this non-null handle belongs to this call.
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    sid(process.as_raw_handle()).is_ok_and(|value| value == user)
}

pub(super) async fn connect(endpoint: &Endpoint) -> Result<(NamedPipeClient, Instance)> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(endpoint.ticket())
        .map_err(unavailable)?;
    if file.metadata().map_err(unavailable)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(error("CLIENT_AUTH_FAILED"));
    }
    let instance = Instance::read(file)?;
    let (user, name) = identity(endpoint).map_err(unavailable)?;
    loop {
        // Tokio defaults to SECURITY_IDENTIFICATION, not impersonation.
        match ClientOptions::new().open(&name) {
            Ok(client) if authentic_server(&client, instance.pid, &user) => {
                return Ok((client, instance))
            }
            Ok(_) => return Err(error("CLIENT_AUTH_FAILED")),
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                // Only retry opening a pipe, never a submitted request.
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(e) => return Err(unavailable(e)),
        }
    }
}

pub(super) struct Listener {
    name: String,
    user: String,
    next: NamedPipeServer,
    _lease: File,
}

impl Listener {
    pub(super) fn bind(endpoint: &Endpoint, instance: &Instance) -> Result<Self> {
        let (user, name) = identity(endpoint)?;
        let next = pipe(&user, &name, true)?;
        std::fs::create_dir_all(&endpoint.directory)?;
        let file = lease(&user, &endpoint.ticket())?;
        instance.write(&file)?;
        Ok(Self {
            name,
            user,
            next,
            _lease: file,
        })
    }

    pub(super) async fn accept(&mut self) -> Result<Option<NamedPipeServer>> {
        let result = self.next.connect().await;
        // Keep the pipe name continuously owned even if a client disconnects
        // between CreateFileW and ConnectNamedPipe.
        let next = pipe(&self.user, &self.name, false)?;
        let connected = std::mem::replace(&mut self.next, next);
        match result {
            Ok(()) => Ok(Some(connected)),
            Err(e)
                if matches!(
                    e.raw_os_error().map(|code| code as u32),
                    Some(ERROR_NO_DATA | ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED)
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(e.into()),
        }
    }
}
