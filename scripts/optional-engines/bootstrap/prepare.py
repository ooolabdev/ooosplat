"""Prepare Windows x64 engine inputs without pip, git, or a system installation."""
import hashlib
import json
import re
import shutil
import zipfile
from pathlib import Path

from fetch import fetch, verify

HERE = Path(__file__).resolve().parent
LOCK = json.loads((HERE / "inputs.lock.json").read_bytes())
PTH = "python312.zip\n.\n../py\n../extra\n../fs\n../mu/src\n../igs\n"


def acquire(downloads, offline):
    if not offline:
        downloads.mkdir(exist_ok=True)
    return {group: [fetch(downloads, **item, offline=offline) for item in items]
            for group, items in LOCK["downloads"].items()}


def unpack(archives, destination, *, strip=False, source=False):
    """Merge verified wheels or CUDA archives. Never merge an existing installation."""
    print(f"Extracting {destination.name}", flush=True)
    destination.mkdir()
    for archive in archives:
        with zipfile.ZipFile(archive) as package:
            prefix = package.infolist()[0].filename.partition("/")[0] + "/"
            if source and (package.comment != archive.name.encode("ascii")
                           or not prefix.endswith(f"-{archive.name}/")):
                raise ValueError(f"GitHub commit mismatch in {archive.name}")
            for member in package.infolist():
                if member.is_dir():
                    continue
                name = member.filename
                if strip:
                    if not name.startswith(prefix):
                        raise ValueError(f"Unexpected archive prefix: {name}")
                    name = name[len(prefix):]
                if ("\\" in name or ":" in name or Path(name).is_absolute()
                        or any(p in ("", ".", "..") for p in name.split("/"))
                        or member.external_attr >> 28 == 0xA):
                    raise ValueError(f"Unsafe archive path: {name}")
                dest = destination / name
                dest.parent.mkdir(parents=True, exist_ok=True)
                if dest.is_file() and dest.name == "LICENSE" and dest.read_bytes() == package.read(member):
                    continue  # CUDA nvcc, cudart and CCCL carry the same license.
                with package.open(member) as src, dest.open("xb") as out:
                    shutil.copyfileobj(src, out, 1024 * 1024)


def checked_headers(source, digest):
    checksum = hashlib.sha256()
    files = sorted((p.relative_to(source).as_posix().lower(), p)
                   for p in (source / "include").rglob("*") if p.is_file())
    for name, path in files:
        checksum.update(name.encode() + b"\0")
        checksum.update(hashlib.sha256(path.read_bytes()).digest())
    if checksum.hexdigest() != digest:
        raise ValueError(f"CPython development header mismatch: {source}")
    return files


def stage_local(root, packages):
    """Copy only the locked files from the existing read-only package cache."""
    for package, entries in LOCK["local"].items():
        base = packages / package
        for name, digest in entries.items():
            if name == "include/":
                for _, path in checked_headers(base, digest):
                    dest = root / "build-python" / path.relative_to(base)
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copyfile(path, dest)
                continue
            path = verify(base / name, digest)
            if name.startswith("libs/"):
                dest = root / "build-python" / name
            elif name.startswith("info/licenses/"):
                dest = root / "runtime" / "licenses" / package / path.name
            elif name.startswith("Library/bin/"):
                dest = root / "runtime" / path.name
            else:
                dest = root / "deps" / name.removeprefix("Library/")
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(path, dest)


def patch(tree, filename):
    """Apply only the two locked zero-context patches from the validation probe."""
    path = HERE.parents[2] / "tests" / "engine-validation" / filename
    data = path.read_bytes().replace(b"\r\n", b"\n")
    if hashlib.sha256(data).hexdigest() != LOCK["patches"][filename]:
        raise ValueError(f"Review changed probe patch before updating the lock: {filename}")
    for change in data.decode().split("diff --git ")[1:]:
        header, *hunks = change.split("\n@@ ")
        target = tree / header.splitlines()[0].split(" b/")[1]
        lines = target.read_text(encoding="utf-8").splitlines(keepends=True)
        for hunk in reversed(hunks):
            location, *body = (hunk.rstrip("\n") + "\n").splitlines(keepends=True)
            match = re.match(r"-(\d+)(?:,(\d+))? \+\d+(?:,\d+)? @@", location)
            if not match:
                raise ValueError(f"Unsupported hunk: {location}")
            old = [s[1:] for s in body if s.startswith("-")]
            new = [s[1:] for s in body if s.startswith("+")]
            start = int(match[1]) - int(bool(old))
            if len(old) != int(match[2] or 1) or lines[start:start + len(old)] != old:
                raise ValueError(f"Upstream source doesn't match {filename}")
            lines[start:start + len(old)] = new
        target.write_text("".join(lines), encoding="utf-8", newline="\n")


def prepare(root, files, packages):
    unpack(files["runtime"], root / "runtime")
    unpack(files["runtime"], root / "build-python")
    (root / "runtime/python312._pth").write_text(PTH, encoding="ascii")
    (root / "build-python/python312._pth").write_text(
        "python312.zip\n.\n../tools\n../py\n../extra\n", encoding="ascii")
    stage_local(root, packages)
    unpack(files["cuda"], root / "cuda", strip=True)
    for name in ("fs", "igs", "mu"):
        unpack(files[name], root / name, strip=True, source=True)
    patch(root / "fs", "flashsfm-msvc.patch")
    patch(root / "igs", "instantgs-headless.patch")
    for name in ("tools", "extra", "py"):
        unpack(files[name], root / name)
    shutil.copyfile(files["weights"][0], root / "vggtmu.pt")
