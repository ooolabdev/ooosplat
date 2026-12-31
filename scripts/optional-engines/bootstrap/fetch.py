"""Fetch pinned build inputs using stdlib TLS. Never replace an existing download."""
import hashlib
import stat
import urllib.parse
import urllib.request
from pathlib import Path


def sha(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def verify(path, digest, size=None):
    if (size is not None and path.stat().st_size != size) or sha(path) != digest:
        raise ValueError(f"Size or SHA-256 mismatch, left intact for inspection: {path}")
    return path


class SecureRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        target = urllib.parse.urlsplit(newurl)
        if target.scheme != "https" or target.username is not None:
            raise ValueError("Refusing insecure redirect")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def fetch(folder: Path, url, sha256, size, *, offline=False):
    name = urllib.parse.unquote(urllib.parse.urlsplit(url).path.split("/")[-1])
    if not name or Path(name).name != name or ":" in name or not url.startswith("https://"):
        raise ValueError("Invalid artifact URL")
    dest = folder / name
    part = folder / (name + ".part")
    for path in (dest, part):
        if path.exists() or path.is_symlink():
            info = path.lstat()
            if not stat.S_ISREG(info.st_mode) or info.st_nlink != 1:
                raise ValueError(f"Expected a regular single-link file: {path}")
    if dest.exists():
        return verify(dest, sha256, size)
    if offline:
        raise FileNotFoundError(f"Missing offline input: {dest}")
    offset = part.stat().st_size if part.exists() else 0
    if offset < size:
        print(f"Downloading {name} ({offset}/{size})", flush=True)
        headers = {"Range": f"bytes={offset}-"} if offset else {}
        request = urllib.request.Request(url, headers=headers)
        opener = urllib.request.build_opener(SecureRedirect())
        with opener.open(request, timeout=120) as response:
            if offset:
                if response.status != 206 or response.headers.get("Content-Range") != f"bytes {offset}-{size-1}/{size}":
                    raise ValueError("Server did not honor resume request")
            elif response.status != 200:
                raise ValueError(f"Unexpected status {response.status}")
            length = response.headers.get("Content-Length")
            if length and int(length) != size - offset:
                raise ValueError(f"Unexpected Content-Length for {name}")
            with part.open("ab" if offset else "wb") as out:
                while chunk := response.read(1024 * 1024):
                    offset += len(chunk)
                    if offset > size:
                        raise ValueError(f"Excess bytes for {name}")
                    out.write(chunk)
    verify(part, sha256, size)
    part.rename(dest)
    print(f"Verified {name}", flush=True)
    return dest
