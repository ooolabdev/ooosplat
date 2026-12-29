//! One authenticated local connection per CLI request. This module never
//! opens the task registry or initialises the desktop or the test harness.
use crate::tasks::{Result, ServiceError};
use serde_json::Value;
#[cfg(any(test, feature = "e2e"))]
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
    path::PathBuf,
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::{sync::Semaphore, time::timeout};
use tokio_util::sync::CancellationToken;

#[cfg(unix)]
#[path = "transport/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "transport/windows.rs"]
mod platform;
mod protocol;
#[cfg(test)]
mod tests;

const IO_LIMIT: Duration = Duration::from_secs(5);
const MAX_CONNECTIONS: usize = 16;
type Key = [u8; 32];
static STOP: OnceLock<CancellationToken> = OnceLock::new();
// A CLI process polling status must not continue a conversation after a restart.
static PINNED: OnceLock<Key> = OnceLock::new();

fn error(code: &'static str) -> ServiceError {
    let message = match code {
        "CLIENT_NOT_RUNNING" => "请先打开 OOOSplat",
        "CLIENT_NOT_READY" => "客户端尚未就绪",
        "CLIENT_EXITING" => "客户端正在退出",
        "CLIENT_AUTH_FAILED" => "无法确认本机客户端的身份",
        "CLIENT_VERSION_MISMATCH" => "命令行与客户端的版本不一致",
        "CLIENT_INSTANCE_CHANGED" => "客户端已重启，请重新查询执行状态",
        "CLIENT_TIMEOUT" => "与客户端通信超时，请先查询执行状态",
        "CLIENT_DISCONNECTED" => "与客户端的连接已断开，请先查询执行状态",
        "CLIENT_PROTOCOL_ERROR" => "本机通信消息无效",
        "REQUEST_TOO_LARGE" => "本机通信消息超过大小限制",
        _ => code,
    };
    ServiceError::new(code, message)
}

fn unavailable(e: std::io::Error) -> ServiceError {
    use std::io::ErrorKind;
    error(match e.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => "CLIENT_NOT_RUNNING",
        ErrorKind::PermissionDenied => "CLIENT_AUTH_FAILED",
        _ => "CLIENT_NOT_READY",
    })
}

fn random() -> Result<Key> {
    let mut key = [0; 32];
    getrandom::fill(&mut key).map_err(|_| error("CLIENT_AUTH_FAILED"))?;
    Ok(key)
}

struct Endpoint {
    directory: PathBuf,
    namespace: String,
}

impl Endpoint {
    fn current() -> Result<Self> {
        #[cfg(feature = "e2e")]
        {
            let root =
                std::env::var_os("OOOSPLAT_E2E_ROOT").ok_or_else(|| error("CLIENT_AUTH_FAILED"))?;
            let token =
                std::env::var("OOOSPLAT_E2E_TOKEN").map_err(|_| error("CLIENT_AUTH_FAILED"))?;
            let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .ok_or_else(|| error("CLIENT_AUTH_FAILED"))?;
            let allowed = std::fs::canonicalize(workspace)
                .map_err(unavailable)?
                .join(".cache")
                .join("e2e")
                .join("runs");
            let root = std::fs::canonicalize(root).map_err(unavailable)?;
            if root.parent() != Some(allowed.as_path()) {
                return Err(error("CLIENT_AUTH_FAILED"));
            }
            crate::testing::validate_path(&allowed, &root.join(".owner"))
                .map_err(|_| error("CLIENT_AUTH_FAILED"))?;
            Self::isolated(root, &token)
        }
        #[cfg(not(feature = "e2e"))]
        {
            // A misconfigured test must never discover an installed desktop.
            if cfg!(test)
                || std::env::var_os("OOOSPLAT_E2E_ROOT").is_some()
                || std::env::var_os("OOOSPLAT_E2E_TOKEN").is_some()
            {
                return Err(error("CLIENT_AUTH_FAILED"));
            }
            #[cfg(ooosplat_native_qa)]
            return platform::endpoint(
                crate::native_qa::namespace(),
                Some(crate::native_qa::data()),
            );
            #[cfg(not(ooosplat_native_qa))]
            platform::endpoint("desktop".into(), None)
        }
    }

    #[cfg(any(test, feature = "e2e"))]
    fn isolated(root: PathBuf, token: &str) -> Result<Self> {
        let owner = root.join(".owner");
        let meta = std::fs::symlink_metadata(&owner).map_err(|_| error("CLIENT_AUTH_FAILED"))?;
        if !(32..=256).contains(&token.len())
            || !meta.is_file()
            || meta.len() != token.len() as u64
            || std::fs::read(owner).map_err(|_| error("CLIENT_AUTH_FAILED"))? != token.as_bytes()
        {
            return Err(error("CLIENT_AUTH_FAILED"));
        }
        let scope = Sha256::new()
            .chain_update(root.as_os_str().as_encoded_bytes())
            .chain_update([0])
            .chain_update(token)
            .finalize();
        let tag = format!("{scope:x}");
        platform::endpoint(format!("e2e-{}", &tag[..32]), Some(root))
    }

    fn ticket(&self) -> PathBuf {
        self.directory.join(format!(".{}.ipc", self.namespace))
    }
}

#[derive(Clone, Copy)]
struct Instance {
    pid: u32,
    key: Key,
}

impl Instance {
    fn new() -> Result<Self> {
        Ok(Self {
            pid: std::process::id(),
            key: random()?,
        })
    }

    fn write(&self, mut file: &File) -> Result<()> {
        file.write_all(&self.pid.to_le_bytes())?;
        file.write_all(&self.key)?;
        Ok(())
    }

    fn read(mut file: File) -> Result<Self> {
        let meta = file.metadata().map_err(unavailable)?;
        if !meta.is_file() || meta.len() != 36 {
            return Err(error("CLIENT_NOT_READY"));
        }
        let mut pid = [0; 4];
        let mut key = [0; 32];
        file.read_exact(&mut pid).map_err(unavailable)?;
        file.read_exact(&mut key).map_err(unavailable)?;
        Ok(Self {
            pid: u32::from_le_bytes(pid),
            key,
        })
    }
}

pub(crate) async fn call(request: Value) -> Result<Value> {
    let endpoint = Endpoint::current()?;
    let (stream, instance) = timeout(IO_LIMIT, platform::connect(&endpoint))
        .await
        .map_err(|_| error("CLIENT_TIMEOUT"))??;
    protocol::call(stream, &instance.key, &PINNED, request).await
}

pub(crate) fn shutdown() {
    STOP.get_or_init(CancellationToken::new).cancel();
}

pub(crate) async fn serve(app: tauri::AppHandle) -> Result<()> {
    let stop = STOP.get_or_init(CancellationToken::new);
    if stop.is_cancelled() {
        return Ok(());
    }
    let instance = Instance::new()?;
    let mut listener = platform::Listener::bind(&Endpoint::current()?, &instance)?;
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        let client = tokio::select! {
            biased;
            _ = stop.cancelled() => return Ok(()),
            stream = listener.accept() => stream?,
        };
        let Some(stream) = client else { continue };
        // Never enqueue work behind a busy client or hold the execution gate
        // while an unauthenticated peer is sending data.
        let Ok(slot) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let handle = app.clone();
        tokio::spawn(async move {
            let _slot = slot;
            // A bad packet or a broken connection only ends this conversation.
            let _ = protocol::serve(stream, &instance.key, stop, |request| {
                super::dispatch(handle, request)
            })
            .await;
        });
    }
}
