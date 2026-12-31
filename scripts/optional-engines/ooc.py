"""Build and verify OOC1 archives from local files. No extraction or network."""

import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import re
import stat
import struct
import unicodedata
from urllib.parse import urlsplit
import zlib


BLOCK = 1024 * 1024
MAX_INDEX_BYTES = 32 * BLOCK
MAX_NODES = 500_000
MAX_DEPTH = 64
DEVICE = re.compile(r"(?:CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|CLOCK\$|(?:COM|LPT)[0-9¹²³])", re.I)


def validate_path(name):
    """Validate the raw spelling before any path library can normalize it."""
    if not name or len(name.encode("utf-16-le")) >= 32767 * 2:
        raise ValueError(f"Invalid component path {name!r}")
    for part in name.split("/"):
        if (not part or part.endswith((" ", ".")) or len(part.encode("utf-16-le")) > 510
                or re.search(r'[\x00-\x1f<>:"\\|?*]', part)
                or DEVICE.fullmatch(part.split(".", 1)[0].rstrip(" "))):
            raise ValueError(f"Invalid Windows path {name!r}")


def validate_url(url):
    if not url:
        return
    if (not url.startswith("https://") or "\\" in url or "#" in url
            or any(c.isspace() or ord(c) < 32 or ord(c) == 127 for c in url)):
        raise ValueError("Expected an empty URL or an absolute HTTPS URL")
    parts = urlsplit(url)
    if not parts.hostname or parts.username is not None or parts.port == 0:
        raise ValueError("Invalid HTTPS URL or embedded credentials")


def inspect_path(path):
    """Reject links (including Windows junctions), devices and shared inodes."""
    info = path.lstat()
    if (stat.S_ISLNK(info.st_mode)
            or getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
            or not (stat.S_ISDIR(info.st_mode) or stat.S_ISREG(info.st_mode))
            or (stat.S_ISREG(info.st_mode) and info.st_nlink != 1)):
        raise ValueError(f"Unsafe input, link or reparse point: {path}")
    return info


def local_path(path, *, directory=True, new=False):
    """Check ancestors from the volume root down, without resolving a link first."""
    if str(path).startswith(("//", "\\\\")):
        raise ValueError("A local path is required")
    path = Path(os.path.abspath(path))
    for parent in reversed(path.parents):
        if not stat.S_ISDIR(inspect_path(parent).st_mode):
            raise NotADirectoryError(parent)
    if new:
        if os.path.lexists(path):
            raise FileExistsError(f"Output already exists: {path}")
    elif stat.S_ISDIR(inspect_path(path).st_mode) != directory:
        raise ValueError(f"Unexpected input type: {path}")
    return path


def open_source(source):
    if isinstance(source, bytes):
        return io.BytesIO(source)
    return local_path(source, directory=False).open("rb")


def parse_json(raw):
    def unique_fields(pairs):
        result = dict(pairs)
        if len(result) != len(pairs):
            raise ValueError("Duplicate JSON field")
        return result

    try:
        return json.loads(raw.decode("utf-8"), object_pairs_hook=unique_fields)
    except RecursionError as error:
        raise ValueError("JSON nesting too deep") from error


def read_json(path):
    with open_source(path) as source:
        raw = source.read(128 * 1024 + 1)
    if len(raw) > 128 * 1024:
        raise ValueError("Component index exceeds 128 KiB")
    return parse_json(raw)


def is_digest(value):
    return isinstance(value, str) and re.fullmatch("[0-9a-f]{64}", value) is not None


def table_bytes(component, version, entries):
    table = json.dumps(dict(id=component, version=version, files=entries),
                       ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    if len(table) > MAX_INDEX_BYTES:
        raise ValueError("OOC1 file table too large")
    return table


def payload_sha256(component, version, entries):
    """Identity for reusing an installation, never for accepting a new archive."""
    # Keep in sync with store/archive.rs. Never ignore a directory or extension.
    notices = {"NOTICE.txt"}
    if component == "gpu-runtime":
        notices.add("licenses/CUDA-LICENSE.txt")
    if component == "vggt-mu":
        notices.add("licenses/DINOv3-LICENSE.md")
    files = [entry for entry in entries if entry["path"] not in notices]
    raw = json.dumps([component, version, files], ensure_ascii=False, separators=(",", ":"))
    return hashlib.sha256(raw.encode("utf-8")).hexdigest()


def copy_and_hash(source, destination=None):
    digest = hashlib.sha256()
    size = 0
    with open_source(source) as stream:
        while chunk := stream.read(BLOCK):
            size += len(chunk)
            digest.update(chunk)
            if destination is not None and destination.write(chunk) != len(chunk):
                raise OSError("Incomplete write")
    return size, digest.hexdigest()


class DigestWriter:
    """Count the gzip header and trailer as well as the compressed body."""

    def __init__(self, output):
        self.output = output
        self.digest = hashlib.sha256()

    def write(self, chunk):
        self.digest.update(chunk)
        return self.output.write(chunk)


class Archive:
    def __init__(self, component, version):
        validate_path(component)
        if "/" in component:
            raise ValueError("Expected one component identifier")
        self.component = component
        self.version = version
        self.files = {}
        self._names = {}
        self._pins = {}

    def add(self, name, source, *, sha256=None):
        validate_path(name)
        parts = name.split("/")
        if len(parts) > MAX_DEPTH:
            raise ValueError("OOC1 path is too deep")
        for end in range(1, len(parts) + 1):
            path = "/".join(parts[:end])
            key = unicodedata.normalize("NFC", path.upper().casefold())
            directory = end < len(parts)
            if key in self._names and (not directory or self._names[key] != (path, True)):
                raise ValueError(f"Windows path collision: {name!r} and {self._names[key][0]!r}")
            self._names[key] = (path, directory)
            if len(self._names) > MAX_NODES:
                raise ValueError("OOC1 has too many files or directories")
        self.files[name] = source
        if sha256 is not None:
            self._pins[name] = sha256

    def require(self, *names):
        missing = sorted(set(names) - self.files.keys())
        if missing:
            raise ValueError(f"{self.component} missing {', '.join(missing)}")

    def measure(self):
        if not self.files:
            raise ValueError(f"No files for {self.component}")
        entries = []
        for name in sorted(self.files, key=lambda value: value.encode("utf-8")):
            size, digest = copy_and_hash(self.files[name])
            if name in self._pins and digest != self._pins[name]:
                raise ValueError(f"SHA-256 mismatch for {name}")
            entries.append(dict(path=name, size=size, sha256=digest))
        return entries

    def write(self, staging, url="", *, measured=None):
        """Write into the caller's private staging directory, never a live install."""
        validate_url(url)
        entries = self.measure() if measured is None else measured
        if not entries or [entry["path"] for entry in entries] != sorted(self.files):
            raise ValueError("Measured inventory does not match archive")
        table = table_bytes(self.component, self.version, entries)
        with (staging / f"{self.component}.ooc").open("xb") as target:
            writer = DigestWriter(target)
            with gzip.GzipFile(filename="", fileobj=writer, mode="wb", compresslevel=6, mtime=0) as archive:
                archive.write(b"OOC1" + struct.pack("<I", len(table)))
                archive.write(table)
                for entry in entries:
                    name = entry["path"]
                    if name in self._pins and entry["sha256"] != self._pins[name]:
                        raise ValueError(f"SHA-256 mismatch for {name}")
                    if copy_and_hash(self.files[name], archive) != (entry["size"], entry["sha256"]):
                        raise ValueError(f"Input changed while packing: {name}")
            compressed_size = target.tell()
        with (staging / f"{self.component}.files.json").open("xb") as sidecar:
            sidecar.write(table)
        return dict(id=self.component, version=self.version, bytes=compressed_size,
                    installedBytes=sum(entry["size"] for entry in entries),
                    sha256=writer.digest.hexdigest(), indexSha256=hashlib.sha256(table).hexdigest(),
                    payloadSha256=payload_sha256(self.component, self.version, entries), url=url)


class _GzipReader(io.RawIOBase):
    """Hash compressed bytes while decoding exactly one bounded-buffer gzip stream."""

    def __init__(self, source):
        self.source = source
        self.decoder = zlib.decompressobj(16 + zlib.MAX_WBITS)
        self.digest = hashlib.sha256()
        self.size = 0

    def readable(self):
        return True

    def readinto(self, buffer):
        if not buffer:
            return 0
        while not self.decoder.eof:
            chunk = self.decoder.unconsumed_tail
            if not chunk:
                chunk = self.source.read(BLOCK)
                if not chunk:
                    raise ValueError("Truncated gzip stream")
                self.digest.update(chunk)
                self.size += len(chunk)
            try:
                data = self.decoder.decompress(chunk, len(buffer))
            except zlib.error as error:
                raise ValueError("Invalid gzip stream") from error
            if data:
                buffer[:len(data)] = data
                return len(data)
        if self.decoder.unused_data or self.source.read(1):
            raise ValueError("Trailing data after gzip stream")
        return 0


def _read_table(stream, pin):
    header = stream.read(8)
    if len(header) != 8 or header[:4] != b"OOC1":
        raise ValueError("Invalid OOC1 header")
    size = struct.unpack_from("<I", header, 4)[0]
    if not 1 <= size <= MAX_INDEX_BYTES:
        raise ValueError("Invalid OOC1 table length")
    raw = stream.read(size)
    if len(raw) != size or hashlib.sha256(raw).hexdigest() != pin["indexSha256"]:
        raise ValueError("OOC1 indexSha256 mismatch")
    table = parse_json(raw)
    if (not isinstance(table, dict) or list(table) != ["id", "version", "files"]
            or table["id"] != pin["id"] or table["version"] != pin["version"]
            or not isinstance(table["files"], list) or not table["files"]):
        raise ValueError("Invalid OOC1 component, version or file table")
    inventory = Archive(table["id"], table["version"])
    total, previous = 0, ""
    for entry in table["files"]:
        if (not isinstance(entry, dict) or list(entry) != ["path", "size", "sha256"]
                or not isinstance(entry["path"], str) or entry["path"] <= previous
                or type(entry["size"]) is not int or entry["size"] < 0 or not is_digest(entry["sha256"])):
            raise ValueError("Invalid or unsorted OOC1 file entry")
        previous = entry["path"]
        inventory.add(previous, b"")  # Same Windows name, depth, collision and node checks as the writer.
        total += entry["size"]
    if total != pin["installedBytes"]:
        raise ValueError("OOC1 installedBytes mismatch")
    if "payloadSha256" in pin and payload_sha256(table["id"], table["version"], table["files"]) != pin["payloadSha256"]:
        raise ValueError("OOC1 payloadSha256 mismatch")
    return table["files"]


def verify_archive(path, pin):
    """Check the pinned gzip, table and every member, retaining only NOTICE.txt."""
    notice = None
    with open_source(path) as source:
        if os.fstat(source.fileno()).st_size != pin["bytes"]:
            raise ValueError("Compressed size mismatch")
        reader = _GzipReader(source)
        with io.BufferedReader(reader, buffer_size=BLOCK) as stream:
            entries = _read_table(stream, pin)
            for entry in entries:
                remaining = entry["size"]
                digest = hashlib.sha256()
                capture = entry["path"] == "NOTICE.txt"
                if capture:
                    if remaining > MAX_INDEX_BYTES:
                        raise ValueError("Oversized NOTICE.txt")
                    notice = bytearray()
                while remaining:
                    chunk = stream.read(min(remaining, BLOCK))
                    if not chunk:
                        raise ValueError("Truncated OOC1 payload")
                    digest.update(chunk)
                    if capture:
                        notice.extend(chunk)
                    remaining -= len(chunk)
                if digest.hexdigest() != entry["sha256"]:
                    raise ValueError(f"Member SHA-256 mismatch: {entry['path']}")
            if stream.read(1):
                raise ValueError("Trailing data in OOC1 payload")
            if (reader.size, reader.digest.hexdigest()) != (pin["bytes"], pin["sha256"]):
                raise ValueError("Compressed SHA-256 or size mismatch")
    return entries, notice
