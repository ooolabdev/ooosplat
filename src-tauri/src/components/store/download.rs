//! Requests originate only from a compiled package. Range responses are
//! untrusted until the complete compressed file, including its old prefix,
//! has passed the pinned length and digest checks.
use super::{check, invalid, storage, Package, Result, BUFFER};
use reqwest::Url;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    time::{Duration, Instant},
};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::sync::CancellationToken;
#[cfg(test)]
use {
    super::{cancelled, disk::Dir, ServiceError},
    reqwest::{header, Client, Response, StatusCode},
    std::io::{Seek, SeekFrom},
    tokio::io::AsyncWriteExt,
};

#[cfg(test)]
fn network() -> ServiceError {
    ServiceError::new("COMPONENT_NETWORK", "组件下载未完成，请检查网络后继续")
}

pub(super) fn valid_url(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !authority.is_empty()
        && !authority.contains('@')
        && !value.contains('\\')
        && !value.chars().any(|c| c.is_control() || c.is_whitespace())
        && Url::parse(value).is_ok_and(|url| {
            url.scheme() == "https"
                && url.host_str().is_some()
                && url.port() != Some(0)
                && url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
        })
}

#[cfg(test)]
fn redirect(origin: &Url, next: &Url) -> bool {
    valid_url(next.as_str())
        && (origin.origin() == next.origin()
            || (origin.host_str() == Some("github.com")
                && next.port().is_none()
                && matches!(
                    next.host_str(),
                    Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
                )))
}

#[cfg(test)]
fn client(url: &str) -> Result<Client> {
    let origin = Url::parse(url).map_err(|_| invalid())?;
    Client::builder()
        .https_only(true)
        .referer(false)
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .connect_timeout(Duration::from_secs(12))
        .read_timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() < 6 && redirect(&origin, attempt.url()) {
                attempt.follow()
            } else {
                attempt.error("unsupported component redirect")
            }
        }))
        .build()
        .map_err(|_| network())
}

pub(super) async fn authenticate(
    file: File,
    package: &Package,
    cancel: &CancellationToken,
    progress: &impl Fn(u64),
) -> Result<File> {
    check(cancel)?;
    if file.metadata().map_err(storage)?.len() != package.bytes {
        return Err(invalid());
    }
    let mut input = tokio::fs::File::from_std(file);
    input.rewind().await.map_err(storage)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; BUFFER];
    let mut total = 0u64;
    let mut last = Instant::now();
    while total < package.bytes {
        check(cancel)?;
        let n = input.read(&mut buffer).await.map_err(storage)?;
        if n == 0 || n as u64 > package.bytes - total {
            return Err(invalid());
        }
        hash.update(&buffer[..n]);
        total += n as u64;
        if total == package.bytes || last.elapsed() >= Duration::from_millis(120) {
            progress(total);
            last = Instant::now();
        }
    }
    check(cancel)?;
    if input.read(&mut [0]).await.map_err(storage)? != 0
        || !format!("{:x}", hash.finalize()).eq_ignore_ascii_case(&package.sha256)
    {
        return Err(invalid());
    }
    // Keep this exact handle throughout extraction, including offline imports.
    input.rewind().await.map_err(storage)?;
    Ok(input.into_std().await)
}

#[cfg(test)]
fn offset(response: &Response, requested: u64, length: u64) -> Result<u64> {
    let headers = response.headers();
    let offset = match response.status() {
        StatusCode::OK if !headers.contains_key(header::CONTENT_RANGE) => 0,
        StatusCode::PARTIAL_CONTENT if requested > 0 && requested < length => {
            let expected = format!("bytes {requested}-{}/{length}", length - 1);
            let mut ranges = headers.get_all(header::CONTENT_RANGE).iter();
            if ranges.next().and_then(|value| value.to_str().ok()) != Some(expected.as_str())
                || ranges.next().is_some()
            {
                return Err(network());
            }
            requested
        }
        _ => return Err(network()),
    };
    if response
        .content_length()
        .is_some_and(|n| n != length - offset)
        || headers
            .get_all(header::CONTENT_ENCODING)
            .iter()
            .any(|value| !value.as_bytes().eq_ignore_ascii_case(b"identity"))
        || headers.get(header::CONTENT_TYPE).is_some_and(|value| {
            let mime = value
                .to_str()
                .unwrap_or_default()
                .split(';')
                .next()
                .unwrap_or_default()
                .trim();
            mime.eq_ignore_ascii_case("text/html") || mime.eq_ignore_ascii_case("application/json")
        })
    {
        return Err(network());
    }
    Ok(offset)
}

#[cfg(test)]
async fn request(
    client: &Client,
    url: &str,
    pos: u64,
    cancel: &CancellationToken,
) -> Result<Response> {
    let mut request = client.get(url).header(header::ACCEPT_ENCODING, "identity");
    if pos != 0 {
        request = request.header(header::RANGE, format!("bytes={pos}-"));
    }
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(cancelled()),
        response = request.send() => response.map_err(|_| network()),
    }
}

#[cfg(test)]
async fn stream(
    dir: &Dir,
    package: &Package,
    mut response: Response,
    requested: u64,
    cancel: &CancellationToken,
    progress: &impl Fn(u64),
) -> Result<(File, bool)> {
    let mut pos = offset(&response, requested, package.bytes)?;
    let resumed = pos > 0;
    let first = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(cancelled()),
        chunk = response.chunk() => chunk.map_err(|_| network())?.ok_or_else(network)?,
    };
    if first.is_empty() || first.len() as u64 > package.bytes - pos {
        return Err(network());
    }

    // A refused or ignored Range must not erase a prefix on an error page,
    // an empty response or a failure to receive the first body data.
    let name = package.part();
    let file = if resumed {
        let mut old = dir.resume(&name)?;
        if old.metadata().map_err(storage)?.len() != pos {
            return Err(invalid());
        }
        old.seek(SeekFrom::Start(pos)).map_err(storage)?;
        old
    } else {
        if first[0] != 0x1f || first.get(1).is_some_and(|b| *b != 0x8b) {
            return Err(invalid());
        }
        dir.remove_file(&name)?;
        dir.create(&name)?
    };
    let mut output = tokio::fs::File::from_std(file);
    let result = async {
        output.write_all(&first).await.map_err(storage)?;
        pos += first.len() as u64;
        progress(pos);
        let mut last = Instant::now();
        loop {
            let chunk = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(cancelled()),
                chunk = response.chunk() => chunk.map_err(|_| network())?,
            };
            let Some(chunk) = chunk else {
                return if pos == package.bytes {
                    Ok(())
                } else {
                    Err(network())
                };
            };
            if chunk.len() as u64 > package.bytes - pos {
                return Err(invalid());
            }
            output.write_all(&chunk).await.map_err(storage)?;
            pos += chunk.len() as u64;
            if pos == package.bytes || last.elapsed() >= Duration::from_millis(120) {
                progress(pos);
                last = Instant::now();
            }
        }
    }
    .await;
    // Tokio buffers writes. Settle them before releasing the caller's lease,
    // even on cancellation, so the next request sees the actual prefix length.
    output.flush().await.map_err(storage)?;
    result?;
    output.sync_all().await.map_err(storage)?;
    Ok((output.into_std().await, resumed))
}

#[cfg(test)]
pub(super) async fn fetch(
    dir: &Dir,
    package: &Package,
    cancel: &CancellationToken,
    progress: &impl Fn(u64),
) -> Result<File> {
    let name = package.part();
    let mut pos = dir.size(&name)?.unwrap_or(0);
    if pos == package.bytes {
        // A previous run may have finished downloading and then been paused
        // during extraction. This path does not even construct an HTTP client.
        let file = dir.file(&name)?.ok_or_else(invalid)?;
        match authenticate(file, package, cancel, progress).await {
            Err(error) if error.code == "COMPONENT_INVALID" => {
                dir.remove_file(&name)?;
                pos = 0;
                if package.url.is_empty() {
                    return Err(error);
                }
            }
            result => return result,
        }
    }
    if package.url.is_empty() {
        return Err(ServiceError::new(
            "COMPONENT_OFFLINE_ONLY",
            "请从本地导入此组件包",
        ));
    }
    if pos > package.bytes {
        pos = 0;
    }
    let client = client(&package.url)?;
    loop {
        check(cancel)?;
        progress(pos);
        let mut response = request(&client, &package.url, pos, cancel).await?;
        if pos > 0 && response.status() == StatusCode::RANGE_NOT_SATISFIABLE {
            pos = 0;
            response = request(&client, &package.url, pos, cancel).await?;
        }
        let (file, resumed) = stream(dir, package, response, pos, cancel, progress).await?;
        match authenticate(file, package, cancel, &|_| {}).await {
            Err(error) if error.code == "COMPONENT_INVALID" => {
                dir.remove_file(&name)?;
                if !resumed {
                    return Err(error);
                }
                // A bad prefix gets exactly one fresh GET without Range.
                pos = 0;
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn reply(status: u16, range: &str, data: &[u8]) -> Response {
        let mut builder = tauri::http::Response::builder().status(status);
        if !range.is_empty() {
            builder = builder.header("Content-Range", range);
        }
        Response::from(builder.body(data.to_vec()).unwrap())
    }

    #[test]
    fn accepts_only_matching_ranges_and_identity_responses() {
        assert_eq!(
            offset(&reply(206, "bytes 4-9/10", &[0; 6]), 4, 10).unwrap(),
            4
        );
        assert_eq!(offset(&reply(200, "", &[0; 10]), 4, 10).unwrap(), 0);
        for response in [
            reply(200, "", &[0; 6]),
            reply(200, "bytes 4-9/10", &[0; 10]),
            reply(206, "", &[0; 6]),
            reply(206, "bytes 3-9/10", &[0; 7]),
            reply(206, "bytes 4-9/11", &[0; 6]),
            reply(206, "bytes 4-9/10", &[0; 5]),
            reply(416, "", &[]),
            reply(403, "", &[0; 10]),
            Response::from(
                tauri::http::Response::builder()
                    .header("Content-Encoding", "gzip")
                    .body(vec![0u8; 10])
                    .unwrap(),
            ),
        ] {
            assert!(offset(&response, 4, 10).is_err());
        }
        assert!(offset(&reply(206, "bytes 0-9/10", &[0; 10]), 0, 10).is_err());
    }

    #[test]
    fn redirects_do_not_turn_the_pinned_endpoint_into_an_arbitrary_url() {
        for value in [
            r"https://example.invalid\file",
            "https:///example.invalid/file",
            "https://example.invalid:0/file",
            "https://example.invalid/a b",
            "https://@example.invalid/file",
            "https://example.invalid/file#fragment",
        ] {
            assert!(!valid_url(value));
        }
        let original =
            Url::parse("https://github.com/ooolabdev/ooosplat/releases/download/v1/tool.ooc")
                .unwrap();
        assert!(redirect(
            &original,
            &Url::parse("https://release-assets.githubusercontent.com/asset").unwrap()
        ));
        assert!(redirect(
            &original,
            &Url::parse("https://github.com/redirect").unwrap()
        ));
        for value in [
            "http://github.com/file",
            "https://user:secret@github.com/file",
            "https://github.com.attacker.invalid/file",
            "https://localhost/file",
            "https://release-assets.githubusercontent.com:123/file",
        ] {
            assert!(!redirect(&original, &Url::parse(value).unwrap()));
        }
    }

    #[tokio::test]
    async fn streams_a_resumed_or_restarted_body_into_the_correct_file_without_network() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let dir = Dir::walk(&root, false).unwrap().unwrap();
        let data = b"\x1f\x8babcdefgh";
        let package = Package {
            id: "instantgs".into(),
            version: "1".into(),
            bytes: data.len() as u64,
            installed_bytes: 0,
            sha256: format!("{:x}", Sha256::digest(data)),
            index_sha256: "0".repeat(64),
            payload_sha256: None,
            url: String::new(),
        };
        let part = root.join(package.part());
        fs::write(&part, &data[..4]).unwrap();
        let cancel = CancellationToken::new();
        let bad = reply(206, "bytes 3-9/10", &data[3..]);
        assert!(stream(&dir, &package, bad, 4, &cancel, &|_| {})
            .await
            .is_err());
        assert_eq!(fs::read(&part).unwrap(), &data[..4]);
        let resumed = reply(206, "bytes 4-9/10", &data[4..]);
        let (file, was_resumed) = stream(&dir, &package, resumed, 4, &cancel, &|_| {})
            .await
            .unwrap();
        assert!(was_resumed);
        drop(
            authenticate(file, &package, &cancel, &|_| {})
                .await
                .unwrap(),
        );
        assert_eq!(fs::read(&part).unwrap(), data);

        fs::write(&part, b"junk").unwrap();
        let full = reply(200, "", data);
        let (file, was_resumed) = stream(&dir, &package, full, 4, &cancel, &|_| {})
            .await
            .unwrap();
        assert!(!was_resumed);
        drop(
            authenticate(file, &package, &cancel, &|_| {})
                .await
                .unwrap(),
        );
        assert_eq!(fs::read(&part).unwrap(), data);

        fs::write(&part, &data[..4]).unwrap();
        let response = reply(206, "bytes 4-9/10", &data[4..]);
        let result = stream(&dir, &package, response, 4, &cancel, &|_| cancel.cancel()).await;
        assert_eq!(result.unwrap_err().code, "CANCELLED");
        assert_eq!(fs::read(&part).unwrap(), data);
    }
}
