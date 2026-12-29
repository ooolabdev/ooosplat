//! One challenge exchange followed by one length-prefixed request and reply.
//! The instance secret is never transmitted, even on an untrusted endpoint.
use super::{error, random, Key, Result, ServiceError, IO_LIMIT};
use hmac::{Hmac, Mac};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{future::Future, io, sync::OnceLock, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    time::timeout,
};
use tokio_util::sync::CancellationToken;

const MAX_FRAME: usize = 8 * 1024 * 1024;
const REPLY_LIMIT: Duration = Duration::from_secs(120);
pub(super) const BUILD: &str = concat!("OOOSplat/desktop/v1/", env!("CARGO_PKG_VERSION"));
type Proof = Hmac<Sha256>;

fn disconnected(_: io::Error) -> ServiceError {
    error("CLIENT_DISCONNECTED")
}

async fn bounded<T>(limit: Duration, future: impl Future<Output = Result<T>>) -> Result<T> {
    timeout(limit, future)
        .await
        .map_err(|_| error("CLIENT_TIMEOUT"))?
}

// Authenticate the entire transcript including the sender's role. Neither a
// replayed proof nor a reply used as a request can authorize a dispatch.
struct Exchange<'a> {
    key: &'a Key,
    client: Key,
    server: Key,
    build: Key,
}

impl Exchange<'_> {
    fn proof(&self, role: &[u8], bytes: &[u8]) -> Proof {
        let mut mac = Proof::new_from_slice(self.key).expect("HMAC accepts a 32-byte key");
        for part in [role, &self.client, &self.server, &self.build, bytes] {
            mac.update(part);
        }
        mac
    }

    fn verify(&self, role: &[u8], bytes: &[u8], proof: &Key) -> Result<()> {
        self.proof(role, bytes)
            .verify_slice(proof)
            .map_err(|_| error("CLIENT_AUTH_FAILED"))
    }

    async fn send(
        &self,
        io: &mut (impl AsyncWrite + Unpin),
        role: &[u8],
        body: &[u8],
    ) -> Result<()> {
        let proof = self.proof(role, body).finalize().into_bytes();
        io.write_u32(body.len() as u32)
            .await
            .map_err(disconnected)?;
        io.write_all(&proof).await.map_err(disconnected)?;
        io.write_all(body).await.map_err(disconnected)?;
        io.flush().await.map_err(disconnected)
    }

    async fn receive<T: DeserializeOwned>(
        &self,
        io: &mut (impl AsyncRead + Unpin),
        role: &[u8],
    ) -> Result<T> {
        let size = io.read_u32().await.map_err(disconnected)? as usize;
        if !(1..=MAX_FRAME).contains(&size) {
            return Err(error("CLIENT_PROTOCOL_ERROR"));
        }
        let mut proof = [0; 32];
        io.read_exact(&mut proof).await.map_err(disconnected)?;
        let mut bytes = vec![0; size];
        io.read_exact(&mut bytes).await.map_err(disconnected)?;
        self.verify(role, &bytes, &proof)?;
        serde_json::from_slice(&bytes).map_err(|_| error("CLIENT_PROTOCOL_ERROR"))
    }
}

// Bound serialization, including potentially large error details.
fn encode(value: &impl Serialize) -> Result<Vec<u8>> {
    struct Packet(Vec<u8>);
    impl io::Write for Packet {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if data.len() > MAX_FRAME - self.0.len() {
                return Err(io::ErrorKind::FileTooLarge.into());
            }
            self.0.extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut packet = Packet(Vec::new());
    serde_json::to_writer(&mut packet, value).map_err(|e| {
        if e.io_error_kind() == Some(io::ErrorKind::FileTooLarge) {
            error("REQUEST_TOO_LARGE")
        } else {
            error("CLIENT_PROTOCOL_ERROR")
        }
    })?;
    Ok(packet.0)
}

pub(super) async fn call(
    mut io: impl AsyncRead + AsyncWrite + Unpin,
    key: &Key,
    pinned: &OnceLock<Key>,
    request: Value,
) -> Result<Value> {
    let client = random()?;
    let exchange = bounded(IO_LIMIT, async {
        let version: Key = Sha256::digest(BUILD).into();
        io.write_all(&client).await.map_err(disconnected)?;
        io.write_all(&version).await.map_err(disconnected)?;
        io.flush().await.map_err(disconnected)?;
        let mut server = [0; 32];
        let mut build = [0; 32];
        let mut proof = [0; 32];
        io.read_exact(&mut server).await.map_err(disconnected)?;
        io.read_exact(&mut build).await.map_err(disconnected)?;
        io.read_exact(&mut proof).await.map_err(disconnected)?;
        let exchange = Exchange {
            key,
            client,
            server,
            build,
        };
        exchange.verify(b"host", &version, &proof)?;
        if build != version {
            return Err(error("CLIENT_VERSION_MISMATCH"));
        }
        let fingerprint = Key::from(Sha256::digest(key));
        if pinned.get_or_init(|| fingerprint) != &fingerprint {
            return Err(error("CLIENT_INSTANCE_CHANGED"));
        }
        Ok(exchange)
    })
    .await?;
    let body = encode(&request)?;
    bounded(IO_LIMIT, exchange.send(&mut io, b"request", &body)).await?;
    let response: Result<Value> = bounded(REPLY_LIMIT, exchange.receive(&mut io, b"reply")).await?;
    // Keep the Windows server pipe alive until the client has drained the reply.
    let _ = timeout(IO_LIMIT, io.write_u8(1)).await;
    response
}

pub(super) async fn serve<F: Future<Output = Result<Value>>>(
    mut io: impl AsyncRead + AsyncWrite + Unpin,
    key: &Key,
    stop: &CancellationToken,
    dispatch: impl FnOnce(Value) -> F,
) -> Result<()> {
    let authenticate = async {
        let mut client = [0; 32];
        let mut version = [0; 32];
        io.read_exact(&mut client).await.map_err(disconnected)?;
        io.read_exact(&mut version).await.map_err(disconnected)?;
        let exchange = Exchange {
            key,
            client,
            server: random()?,
            build: Sha256::digest(BUILD).into(),
        };
        let proof = exchange.proof(b"host", &version).finalize().into_bytes();
        io.write_all(&exchange.server).await.map_err(disconnected)?;
        io.write_all(&exchange.build).await.map_err(disconnected)?;
        io.write_all(&proof).await.map_err(disconnected)?;
        io.flush().await.map_err(disconnected)?;
        if version != exchange.build {
            return Err(error("CLIENT_VERSION_MISMATCH"));
        }
        let request = exchange.receive(&mut io, b"request").await?;
        Ok((exchange, request))
    };
    let (exchange, request) = tokio::select! {
        biased;
        _ = stop.cancelled() => return Ok(()),
        received = bounded(IO_LIMIT, authenticate) => received?,
    };
    // Once received and authenticated, the host owns the work. No read, timeout
    // or client lifetime races this future. Admission is still dispatch's job.
    let response = if stop.is_cancelled() {
        Err(error("CLIENT_EXITING"))
    } else {
        dispatch(request).await
    };
    let body = encode(&response).or_else(|e| encode(&Err::<Value, _>(e)))?;
    bounded(IO_LIMIT, exchange.send(&mut io, b"reply", &body)).await?;
    let _ = timeout(Duration::from_secs(1), io.read_u8()).await;
    Ok(())
}
