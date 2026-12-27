//! Fetch only pinned, public files. No location checks, custom URLs, cookies,
//! background probes or network access on the offline installation path.
use super::{inspect, storage, verify, FileSpec, Model, Result};
use reqwest::{header, Client, Response, StatusCode, Url};
use std::{
    future::Future,
    io,
    path::Path,
    time::{Duration, Instant},
};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Source {
    Official,
    Mirror,
}

impl Source {
    fn other(self) -> Self {
        match self {
            Self::Official => Self::Mirror,
            Self::Mirror => Self::Official,
        }
    }

    fn url(self, model: &Model, file: &FileSpec) -> String {
        let host = match self {
            Self::Official => "huggingface.co",
            Self::Mirror => "hf-mirror.com",
        };
        format!(
            "https://{host}/{}/resolve/{}/{}",
            model.repo, model.version, file.path
        )
    }
}

fn allowed(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && (matches!(host, "huggingface.co" | "hf-mirror.com")
            || host.ends_with(".huggingface.co")
            || host.ends_with(".hf.co")
            || host.ends_with(".hf-mirror.com"))
}

pub(super) struct Download {
    client: Client,
    preferred: Source,
}

struct Start {
    response: Response,
    offset: u64,
    first: Vec<u8>,
}

// Stagger the *actual* GETs. A normal response never needs a second request;
// otherwise take the first source with a usable response and a body. Dropping
// the losing future cancels it. There is never a second writer for the part.
async fn choose<T>(
    preferred: Source,
    first: impl Future<Output = Result<T>>,
    second: impl Future<Output = Result<T>>,
) -> Result<(Source, T)> {
    tokio::pin!(first);
    match tokio::time::timeout(Duration::from_secs(2), &mut first).await {
        Ok(Ok(value)) => return Ok((preferred, value)),
        Ok(Err(_)) => return second.await.map(|value| (preferred.other(), value)),
        Err(_) => {}
    }
    tokio::pin!(second);
    tokio::select! {
        result = &mut first => match result {
            Ok(value) => Ok((preferred,value)),
            Err(_) => second.await.map(|value| (preferred.other(),value)),
        },
        result = &mut second => match result {
            Ok(value) => Ok((preferred.other(),value)),
            Err(_) => first.await.map(|value| (preferred,value)),
        }
    }
}

fn offset(response: &Response, requested: u64, length: u64) -> Result<u64> {
    let offset = match response.status() {
        StatusCode::OK if !response.headers().contains_key(header::CONTENT_RANGE) => 0,
        StatusCode::PARTIAL_CONTENT if requested > 0 && requested < length => {
            let expected = format!("bytes {requested}-{}/{}", length - 1, length);
            if response
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                != Some(expected.as_str())
            {
                return Err("network");
            }
            requested
        }
        _ => return Err("network"),
    };
    if response
        .content_length()
        .is_some_and(|n| n != length - offset)
        || response
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|v| {
                let mime = v
                    .to_str()
                    .unwrap_or_default()
                    .split(';')
                    .next()
                    .unwrap_or_default();
                mime.eq_ignore_ascii_case("text/html")
                    || mime.eq_ignore_ascii_case("application/json")
            })
    {
        return Err("invalid");
    }
    Ok(offset)
}

impl Download {
    pub(super) fn new() -> Result<Self> {
        let client = Client::builder()
            .https_only(true)
            .referer(false)
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() < 8 && allowed(attempt.url()) {
                    attempt.follow()
                } else {
                    attempt.error("untrusted model redirect")
                }
            }))
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(18))
            .build()
            .map_err(|_| "network")?;
        Ok(Self {
            client,
            preferred: Source::Official,
        })
    }

    async fn start(&self, source: Source, m: &Model, f: &FileSpec, pos: u64) -> Result<Start> {
        let get = || {
            self.client
                .get(source.url(m, f))
                .header(header::ACCEPT_ENCODING, "identity")
        };
        let mut request = get();
        if pos > 0 {
            request = request.header(header::RANGE, format!("bytes={pos}-"));
        }
        tokio::time::timeout(Duration::from_secs(20), async {
            let mut response = request.send().await.map_err(|_| "network")?;
            let requested = if pos > 0 && response.status() == StatusCode::RANGE_NOT_SATISFIABLE {
                // Some mirrors reject Range instead of returning the entire
                // body. Never truncate the partial on the strength of a 416.
                response = get().send().await.map_err(|_| "network")?;
                0
            } else {
                pos
            };
            let offset = offset(&response, requested, f.bytes)?;
            let first = response
                .chunk()
                .await
                .map_err(|_| "network")?
                .ok_or("network")?;
            if first.is_empty() || first.len() as u64 > f.bytes - offset {
                return Err("invalid");
            }
            Ok(Start {
                response,
                offset,
                first: first.to_vec(),
            })
        })
        .await
        .map_err(|_| "network")?
    }

    pub(super) async fn fetch_file(
        &mut self,
        m: &Model,
        f: &'static FileSpec,
        path: &Path,
        pos: u64,
        report: impl Fn(u64),
    ) -> Result<()> {
        let (mut source, mut start) = choose(
            self.preferred,
            self.start(self.preferred, m, f, pos),
            self.start(self.preferred.other(), m, f, pos),
        )
        .await?;
        // At most one failover after a body starts. A corrupt resumed file
        // may originate from a bad prefix: allow one last clean GET in that
        // case only. Permission, disk and cancellation errors never retry.
        for attempt in 0..=2 {
            let resumed = start.offset > 0;
            let result = stream(start, path, f.bytes, &report).await;
            let checked = match result {
                Ok(()) => verify(f, path.to_owned()).await,
                Err(error) => Err(error),
            };
            let err = match checked {
                Ok(()) => {
                    self.preferred = source;
                    return Ok(());
                }
                Err(err) => err,
            };
            let pos = match (attempt, err, resumed) {
                (0, "network", _) => {
                    source = source.other();
                    inspect(path, false)?.filter(|n| *n < f.bytes).unwrap_or(0)
                }
                (0, "invalid", _) => {
                    source = source.other();
                    0
                }
                (1, "invalid", true) => 0,
                _ => return Err(err),
            };
            start = match self.start(source, m, f, pos).await {
                // A bad prefix can come from an older interrupted attempt.
                // If the other host is unreachable, give the working host a
                // single chance to supply the full, independently pinned file.
                Err(_) if attempt == 0 && err == "invalid" && resumed => {
                    source = source.other();
                    self.start(source, m, f, 0).await?
                }
                result => result?,
            };
        }
        Err("network")
    }
}

async fn stream(start: Start, path: &Path, length: u64, report: &impl Fn(u64)) -> Result<()> {
    let Start {
        mut response,
        offset: mut pos,
        first,
    } = start;
    // Never append to a pre-existing inode: an interrupted part could be a link.
    let temp = tempfile::NamedTempFile::new_in(path.parent().ok_or("storage")?).map_err(storage)?;
    if pos > 0 {
        if inspect(path, false)? != Some(pos) {
            return Err("storage");
        }
        let mut old = tokio::fs::File::open(path)
            .await
            .map_err(storage)?
            .take(pos);
        let mut copy = tokio::fs::File::from_std(temp.reopen().map_err(storage)?);
        if tokio::io::copy(&mut old, &mut copy)
            .await
            .map_err(storage)?
            != pos
        {
            return Err("storage");
        }
        copy.flush().await.map_err(storage)?;
    }
    let mut output = tokio::fs::File::from_std(temp.persist(path).map_err(|e| storage(e.error))?);
    output
        .seek(io::SeekFrom::Start(pos))
        .await
        .map_err(storage)?;
    output.write_all(&first).await.map_err(storage)?;
    pos += first.len() as u64;
    report(pos);
    let mut last = Instant::now();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if chunk.len() as u64 > length - pos {
                    return Err("invalid");
                }
                output.write_all(&chunk).await.map_err(storage)?;
                pos += chunk.len() as u64;
                if last.elapsed() >= Duration::from_millis(120) {
                    report(pos);
                    last = Instant::now();
                }
            }
            Ok(None) if pos == length => break,
            _ => {
                // Make the exact prefix visible to the alternate source.
                output.flush().await.map_err(storage)?;
                return Err("network");
            }
        }
    }
    output.sync_all().await.map_err(storage)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn chooses_an_available_source_without_requiring_both() {
        let first = choose(Source::Official, async { Ok(10) }, async {
            panic!("unneeded mirror request")
        })
        .await
        .unwrap();
        assert_eq!(first, (Source::Official, 10));
        for source in [Source::Official, Source::Mirror] {
            let fallback = choose(source, async { Err("network") }, async { Ok(20) })
                .await
                .unwrap();
            assert_eq!(fallback, (source.other(), 20));
        }
        assert_eq!(
            choose::<()>(Source::Official, async { Err("network") }, async {
                Err("network")
            })
            .await,
            Err("network")
        );
    }

    #[test]
    fn both_hosts_use_the_same_pinned_file_and_only_safe_redirects() {
        for m in super::super::models() {
            for f in &m.files {
                for source in [Source::Official, Source::Mirror] {
                    let url = Url::parse(&source.url(m, f)).unwrap();
                    assert!(allowed(&url));
                    assert_eq!(
                        url.path(),
                        format!("/{}/resolve/{}/{}", m.repo, m.version, f.path)
                    );
                }
            }
        }
        for url in [
            "https://hf-mirror.com.evil.invalid/",
            "http://hf-mirror.com/",
            "https://example.invalid@huggingface.co/",
            "https://localhost/",
            "https://huggingface.co:123/",
        ] {
            assert!(!allowed(&Url::parse(url).unwrap()));
        }
    }

    #[test]
    fn range_must_match_the_local_prefix_or_restart_cleanly() {
        let response = |status: u16, range: &str, size: usize| {
            let mut builder = tauri::http::Response::builder().status(status);
            if !range.is_empty() {
                builder = builder.header("Content-Range", range);
            }
            Response::from(builder.body(vec![0u8; size]).unwrap())
        };
        assert_eq!(offset(&response(206, "bytes 4-9/10", 6), 4, 10), Ok(4));
        assert_eq!(offset(&response(200, "", 10), 4, 10), Ok(0));
        assert!(offset(&response(200, "", 6), 4, 10).is_err());
        assert!(offset(&response(206, "bytes 3-9/10", 7), 4, 10).is_err());
        assert!(offset(&response(206, "bytes 4-9/12", 6), 4, 10).is_err());
        assert!(offset(&response(429, "", 10), 0, 10).is_err());
    }
}
