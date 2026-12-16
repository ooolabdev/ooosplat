"""Verify an Actions dist-artifacts ZIP and keep just its native installer."""

import hashlib
import io
import os
import re
import stat
import zipfile
import zlib
from pathlib import Path

_SUFFIXES = {"windows": "x64-windows.exe", "macos": "arm64-macos.dmg", "ubuntu": "x64-linux.deb"}
_SUMS = "SHA256SUMS.txt"
_MAX_ARCHIVE = 4 * 1024**3
_MAX_FILE = 2 * 1024**3
_MAX_SUMS = 4096
_BLOCK = 1024**2


def installer_name(version: str, platform: str) -> str:
    if platform not in _SUFFIXES or not re.fullmatch(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", version):
        raise ValueError("Invalid installer version or platform")
    return f"OOOSplat-{version}-{_SUFFIXES[platform]}"


class _Archive(io.FileIO):
    # ZipFile reads the entire central directory before exposing the member count.
    def read(self, size=-1):
        if size > _BLOCK:
            raise ValueError("Oversized ZIP directory")
        return super().read(size)


def _digest(source, size, out=None):
    digest = hashlib.sha256()
    while chunk := source.read(_BLOCK):
        size -= len(chunk)
        if size < 0:
            raise ValueError("More data than declared")
        digest.update(chunk)
        if out is not None:
            out.write(chunk)
    if size:
        raise ValueError("Truncated file")
    return digest.hexdigest()


def _checksums(bundle, names):
    entries = bundle.infolist()
    allowed = names | {_SUMS}
    if len(entries) != len(allowed) or {entry.filename for entry in entries} != allowed:
        raise ValueError("Unexpected, missing or duplicate artifact member")
    for entry in entries:
        mode = stat.S_IFMT(entry.external_attr >> 16)
        # Some ZIP producers store only permissions. Reject explicit non-file
        # types, DOS directory / volume / device flags and Windows reparse points.
        if (entry.orig_filename != entry.filename or mode not in (0, stat.S_IFREG)
                or entry.external_attr & (0x08 | stat.FILE_ATTRIBUTE_DIRECTORY |
                                          stat.FILE_ATTRIBUTE_DEVICE | stat.FILE_ATTRIBUTE_REPARSE_POINT)
                or entry.flag_bits & 1 or entry.compress_type not in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED)):
            raise ValueError("Expected an ordinary unencrypted ZIP member")
        limit = _MAX_SUMS if entry.filename == _SUMS else _MAX_FILE
        if not 0 < entry.file_size <= limit or not 0 < entry.compress_size <= _MAX_ARCHIVE:
            raise ValueError("Invalid ZIP member size")
        if entry.compress_type == zipfile.ZIP_STORED and entry.file_size != entry.compress_size:
            raise ValueError("Inconsistent stored ZIP member size")

    with bundle.open(_SUMS) as source:
        data = source.read(_MAX_SUMS + 1)
    if len(data) != bundle.getinfo(_SUMS).file_size:
        raise ValueError("Incorrect checksum file size")
    sums = {}
    for line in data.decode("ascii").splitlines():
        digest, _, name = line.partition("  ")
        if name not in names or name in sums or not re.fullmatch("[0-9a-f]{64}", digest):
            raise ValueError("Invalid checksum entry")
        sums[name] = digest
    if sums.keys() != names:
        raise ValueError("Incomplete checksum file")
    return sums


def _verify(bundle, name, sums, out=None):
    entry = bundle.getinfo(name)
    with bundle.open(entry) as source:
        digest = _digest(source, entry.file_size, out)
    if digest != sums[name]:
        raise ValueError(f"Checksum mismatch for {name}")
    return digest


def extract(archive: Path, output: Path, version: str, platform: str, expected_digest: str) -> tuple[Path, str]:
    name = installer_name(version, platform)
    if not re.fullmatch("sha256:[0-9a-f]{64}", expected_digest):
        raise ValueError("Invalid GitHub artifact digest")
    if output.is_symlink() or output.is_junction() or not output.is_dir() or any(output.iterdir()):
        raise ValueError("Expected an empty, private output directory")
    with _Archive(archive, "rb") as raw:
        size = os.fstat(raw.fileno()).st_size
        if not 0 < size <= _MAX_ARCHIVE or "sha256:" + _digest(raw, size) != expected_digest:
            raise ValueError("GitHub artifact size or digest mismatch")
        raw.seek(0)
        try:
            with zipfile.ZipFile(raw) as bundle:
                names = {name}
                if platform == "macos":
                    names.add(name.removesuffix(".dmg") + ".app.zip")
                sums = _checksums(bundle, names)
                for other in names - {name}:
                    _verify(bundle, other, sums)

                target = output / name
                destination = target.open("xb")
                try:
                    with destination:
                        digest = _verify(bundle, name, sums, destination)
                except BaseException:
                    target.unlink()
                    raise
                return target, digest
        except (zipfile.BadZipFile, NotImplementedError, zlib.error) as exc:
            raise ValueError("Invalid artifact ZIP") from exc
