"""Build-time-only offline inference resources. No Python packages are installed.

The app loads the native libraries from the installed resource pack. Downloads,
the Python wheel wrappers and model conversion tools never enter the application.
"""

import argparse
import hashlib
import json
import math
import os
import platform
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import urllib.parse
import urllib.request
import uuid
import zipfile
import zlib
from pathlib import Path, PurePosixPath


WORKSPACE = Path(__file__).resolve().parents[1]
LOCK_PATH = WORKSPACE / "engines" / "inference-runtime.json"
CACHE = WORKSPACE / ".cache" / "inference-bundle"
DESTINATION = WORKSPACE / "engines" / "inference" / "bundle"
WORKER = "ooo-splat-inference-webgpu"

# Archive members are explicit. Python bindings and the preview D3D12 SDK
# must never leak into the installer. On Windows the provider uses the
# normal system D3D12 backend without the optional preview SDK directory.
NATIVE = {
    "windows-x86_64": {
        "runtime": ["onnxruntime/capi/onnxruntime.dll", "onnxruntime/capi/onnxruntime_providers_shared.dll"],
        "webgpu": ["onnxruntime_ep_webgpu/onnxruntime_providers_webgpu.dll", "onnxruntime_ep_webgpu/dxcompiler.dll"],
        "backend": "D3D12", "autoBind": True,
    },
    "linux-x86_64": {
        "runtime": ["onnxruntime/capi/libonnxruntime.so.1.24.4", "onnxruntime/capi/libonnxruntime_providers_shared.so"],
        "webgpu": ["onnxruntime_ep_webgpu/libonnxruntime_providers_webgpu.so"],
        "backend": "Vulkan", "autoBind": False,
    },
    "macos-aarch64": {
        "runtime": ["onnxruntime/capi/libonnxruntime.1.24.4.dylib"],
        "webgpu": ["onnxruntime_ep_webgpu/libonnxruntime_providers_webgpu.dylib"],
        "backend": "Metal", "autoBind": False,
    },
}
CRT_FILES = ("concrt140.dll", "msvcp140.dll", "msvcp140_1.dll", "msvcp140_2.dll",
             "msvcp140_atomic_wait.dll", "msvcp140_codecvt_ids.dll", "vcruntime140.dll",
             "vcruntime140_1.dll", "vcruntime140_threads.dll")
WHEEL_LICENSES = {
    "runtime": {"onnxruntime/LICENSE": "ONNXRuntime-LICENSE.txt",
                "onnxruntime/ThirdPartyNotices.txt": "ONNXRuntime-ThirdPartyNotices.txt"},
    "webgpu": {"onnxruntime_ep_webgpu-0.6.0.dist-info/licenses/LICENSE": "WebGPU-LICENSE.txt",
               "onnxruntime_ep_webgpu-0.6.0.dist-info/licenses/ThirdPartyNotices.txt": "WebGPU-ThirdPartyNotices.txt",
               "onnxruntime_ep_webgpu/README.md": "WebGPU-UPSTREAM-README.md"},
}


def json_write(path, value):
    path.write_text(json.dumps(value, indent=2, sort_keys=True) + "\n", encoding="utf-8", newline="\n")


def redirected(path):
    info = path.lstat()
    return path.is_symlink() or bool(getattr(info, "st_file_attributes", 0) & 0x400)


def owned_file(root, relative):
    rel = PurePosixPath(relative)
    if (not relative or rel.is_absolute() or "\\" in relative or ":" in relative
            or any(part in ("", ".", "..") for part in relative.split("/"))):
        raise ValueError("Invalid inference resource path")
    root = root.resolve(strict=True)
    file = root
    for part in rel.parts:
        file = file / part
        if redirected(file):
            raise ValueError(f"Redirected inference resource: {relative}")
    if not file.is_file() or not file.resolve(strict=True).is_relative_to(root):
        raise ValueError(f"Invalid inference resource: {relative}")
    return file


def asset(root, relative):
    return {"path": relative, "sha256": digest(owned_file(root, relative))}


def digest(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def host_platform():
    operating_system = {"win32": "windows", "linux": "linux", "darwin": "macos"}[sys.platform]
    architecture = {"amd64": "x86_64", "x86_64": "x86_64", "arm64": "aarch64", "aarch64": "aarch64"}[platform.machine().lower()]
    return f"{operating_system}-{architecture}"


def load_lock():
    lock = json.loads(LOCK_PATH.read_text(encoding="utf-8"))
    if lock["schemaVersion"] != 1 or lock["runtimeVersion"] != "1.24.4" or lock["webgpuVersion"] != "0.6.0":
        raise ValueError("Unsupported inference runtime lock")
    model = lock["model"]
    if (model["id"] != "moge2-vitb-normal" or model["originalWeights"]["license"] != "MIT"
            or model["sha256"] != "bbf14e07a30f11e69d36ab861590123f5598ababcbc8946a063eb4a966f35a21"):
        raise ValueError("Unexpected MoGe-2 graph or model provenance")
    if set(lock["platforms"]) != {"windows-x86_64", "linux-x86_64", "macos-aarch64"}:
        raise ValueError("Inference resource locks must cover all installer platforms")
    for spec in [model, *model["provenance"], *(asset for pack in lock["platforms"].values() for asset in pack.values())]:
        url = urllib.parse.urlparse(spec["url"])
        if (url.scheme != "https" or url.hostname not in {"huggingface.co", "raw.githubusercontent.com", "files.pythonhosted.org"}
                or not re.fullmatch(r"[a-f0-9]{64}", spec["sha256"]) or not isinstance(spec["size"], int) or spec["size"] <= 0):
            raise ValueError("Unpinned inference download")
    return lock


def verify_download(path, spec):
    if not path.is_file() or path.is_symlink() or path.stat().st_size != spec["size"] or digest(path) != spec["sha256"]:
        raise ValueError(f"Inference resource checksum/size mismatch: {path.name}")


def download(spec, local_file=None):
    name = PurePosixPath(urllib.parse.urlparse(spec["url"]).path).name
    directory = CACHE / "downloads" / spec["sha256"]
    directory.mkdir(parents=True, exist_ok=True)
    target = directory / name
    if target.exists():
        verify_download(target, spec)
        return target
    partial = directory / f"{name}.partial-{uuid.uuid4().hex}"
    try:
        if local_file is not None:
            local_file = local_file.resolve(strict=True)
            verify_download(local_file, spec)
            shutil.copyfile(local_file, partial)
        else:
            print(f"Downloading locked inference resource: {name}", flush=True)
            request = urllib.request.Request(spec["url"], headers={"User-Agent": "OOOSplat-inference-bundle/1"})
            with urllib.request.urlopen(request, timeout=120) as response, partial.open("xb") as file:
                if urllib.parse.urlparse(response.geturl()).scheme != "https":
                    raise ValueError("Inference download redirected outside HTTPS")
                count = 0
                while chunk := response.read(1024 * 1024):
                    count += len(chunk)
                    if count > spec["size"]:
                        raise ValueError("Oversized inference download")
                    file.write(chunk)
                file.flush()
                os.fsync(file.fileno())
        verify_download(partial, spec)
        os.replace(partial, target)
        return target
    finally:
        partial.unlink(missing_ok=True)


def inspect(lock, target):
    for role, spec in lock["platforms"][target].items():
        archive = download(spec)
        print(f"{target} {role}: {archive.name}")
        with zipfile.ZipFile(archive) as wheel:
            for item in wheel.infolist():
                name = item.filename.lower()
                if not item.is_dir() and (name.endswith((".dll", ".so", ".dylib", ".pyd")) or ".so." in name or "license" in name or "thirdpartynotices" in name or "notice" in name or name.endswith("readme.md")):
                    print(f"  {item.filename}: {item.file_size}")


def brush_identity(target):
    platform_name = target.split("-")[0]
    manifest = WORKSPACE / "engines" / ({"windows": "manifest.json", "linux": "manifest.linux.json", "macos": "manifest.macos.json"}[platform_name])
    data = json.loads(manifest.read_text(encoding="utf-8"))
    info = data["brush"] if platform_name == "linux" else next(e for e in data["engines"] if e["name"] == "Brush")
    return info["runtimeBinarySha256"].lower()


def brush_path(target):
    return WORKSPACE / "engines" / ({"windows-x86_64": "brush/brush_app.exe", "linux-x86_64": "linux/brush/brush_app", "macos-aarch64": "macos/arm64/bin/brush_app"}[target])


def extract_member(wheel, member, destination):
    # No arbitrary wheel extraction or execution. Archive identity is verified
    # before opening, and every output name is explicitly controlled here.
    info = wheel.getinfo(member)
    if info.is_dir() or info.file_size <= 0 or info.file_size > 128 * 1024 * 1024:
        raise ValueError(f"Invalid inference archive member: {member}")
    with wheel.open(info) as source, destination.open("xb") as target:
        shutil.copyfileobj(source, target, 1024 * 1024)


def copy_msvc(stage):
    # Reuse the already licensed, hash-locked Microsoft redistributable from
    # the official COLMAP pack, not the build machine's System32 or PATH.
    root = WORKSPACE / "engines" / "colmap"
    checksums = dict((name, sha) for sha, name in (line.split(maxsplit=1) for line in (root / "SHA256SUMS").read_text(encoding="utf-8").splitlines() if line.strip()))
    colmap_lock = json.loads((WORKSPACE / "engines/colmap-runtime.json").read_text(encoding="utf-8"))
    if digest(root / "SHA256SUMS").lower() != colmap_lock["platforms"]["windows"]["integritySha256"].lower():
        raise ValueError("COLMAP CRT source inventory is not the locked release")
    for name in CRT_FILES:
        source = owned_file(root, f"bin/{name}")
        if digest(source) != checksums[f"bin/{name}"].lower():
            raise ValueError(f"COLMAP CRT identity mismatch: {name}")
        shutil.copyfile(source, stage / "runtime" / name)
    source = owned_file(root, "licenses/MSVC/0-Visual-C-Runtime-2015-2022-License-1.docx")
    if digest(source) != checksums["licenses/MSVC/0-Visual-C-Runtime-2015-2022-License-1.docx"].lower():
        raise ValueError("COLMAP CRT license identity mismatch")
    shutil.copyfile(source, stage / "licenses" / "MSVC-redistributable-license.docx")


def prepare_macos_native(folder):
    # Thin the universal provider and give private dependencies loader-relative
    # names before signing. Record hashes only after these transformations.
    files = list(folder.iterdir())
    names = {file.name for file in files}
    for file in files:
        architectures = subprocess.check_output(["lipo", "-archs", str(file)], text=True).split()
        if "arm64" not in architectures:
            raise ValueError(f"Inference binary is not Apple Silicon: {file.name}")
        if len(architectures) > 1:
            temporary = file.with_suffix(file.suffix + ".arm64")
            subprocess.run(["lipo", str(file), "-thin", "arm64", "-output", str(temporary)], check=True)
            os.replace(temporary, file)
        if file.suffix == ".dylib":
            subprocess.run(["install_name_tool", "-id", f"@loader_path/{file.name}", str(file)], check=True)
        dependencies = subprocess.check_output(["otool", "-L", str(file)], text=True).splitlines()[1:]
        for line in dependencies:
            dependency = line.strip().split(" (", 1)[0]
            if dependency.startswith(("/usr/lib/", "/System/Library/")):
                continue
            name = PurePosixPath(dependency).name
            if name not in names:
                raise ValueError(f"Unbundled macOS inference dependency: {dependency}")
            wanted = f"@loader_path/{name}"
            if dependency != wanted:
                subprocess.run(["install_name_tool", "-change", dependency, wanted, str(file)], check=True)
    for file in files:
        subprocess.run(["codesign", "--force", "--sign", "-", "--timestamp=none", str(file)], check=True)
        subprocess.run(["codesign", "--verify", "--strict", str(file)], check=True)


def native_names(target):
    policy = NATIVE[target]
    worker = WORKER + (".exe" if target.startswith("windows-") else "")
    files = [PurePosixPath(s).name for s in policy["runtime"] + policy["webgpu"]]
    if target.startswith("windows-"):
        files += CRT_FILES
    return worker, files


def verify_pack(root, lock, target, compare_with=None):
    root = root.resolve(strict=True)
    manifest_path = owned_file(root, "resources.json")
    if compare_with is not None and manifest_path.read_bytes() != compare_with.read_bytes():
        raise ValueError("Installed inference manifest differs from the packaged source")
    if compare_with is not None and owned_file(root, "BUILD-INFO.json").read_bytes() != (compare_with.parent / "BUILD-INFO.json").read_bytes():
        raise ValueError("Installed inference provenance differs from the packaged source")
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    meta = json.loads(owned_file(root, "BUILD-INFO.json").read_text(encoding="utf-8"))
    os_name, arch = target.split("-", 1)
    policy = NATIVE[target]
    worker, native = native_names(target)
    core, provider = [PurePosixPath(policy[role][0]).name for role in ("runtime", "webgpu")]
    expected_libraries = {f"runtime/{name}" for name in native if name not in (core, provider)}
    if (manifest.get("version") != 1 or manifest.get("bundled") is not True or manifest.get("platform") != os_name
            or manifest.get("architecture") != arch or manifest.get("runtimeVersion") != lock["runtimeVersion"]
            or manifest.get("brushSha256") != brush_identity(target) or manifest.get("cuda") or manifest.get("directml")
            or manifest.get("geometryComputeProtocol") != 3):
        raise ValueError("Invalid installed inference runtime identity")
    expected_graph = {"path": "models/moge2-vitb-normal/model.onnx", "sha256": lock["model"]["sha256"]}
    if manifest["models"] != {lock["model"]["id"]: {"graphs": {"geometry": expected_graph}}}:
        raise ValueError("Unexpected bundled model")
    webgpu = manifest["webgpu"]
    if (manifest["worker"]["path"] != f"runtime/{worker}" or manifest["runtime"]["path"] != f"runtime/{core}"
            or webgpu["plugin"]["path"] != f"runtime/{provider}" or webgpu["adapters"] != {}
            or webgpu["autoBind"] is not policy["autoBind"] or webgpu["dawnBackend"] != policy["backend"]
            or {a["path"] for a in manifest["runtimeLibraries"]} != expected_libraries
            or {f.name for f in (root / "runtime").iterdir()} != {worker, *native}):
        raise ValueError("Unexpected native inference files or adapter policy")
    for item in [manifest["worker"], manifest["runtime"], webgpu["plugin"], expected_graph, *manifest["runtimeLibraries"]]:
        if digest(owned_file(root, item["path"])) != item["sha256"]:
            raise ValueError(f"Bundled inference checksum mismatch: {item['path']}")
    if owned_file(root, expected_graph["path"]).stat().st_size != lock["model"]["size"]:
        raise ValueError("Bundled model size mismatch")
    if target == host_platform() and sys.platform != "win32" and not os.access(owned_file(root, manifest["worker"]["path"]), os.X_OK):
        raise ValueError("Installed inference worker is not executable")
    if (meta.get("schemaVersion") != 1 or meta.get("platform") != target or meta.get("lockSha256") != digest(LOCK_PATH)
            or meta.get("archives") != {role: spec["sha256"] for role, spec in lock["platforms"][target].items()}
            or meta.get("modelSource") != {k: lock["model"][k] for k in ("revision", "url", "sha256", "originalWeights")}
            or meta.get("runtimeSources") != lock["platforms"][target]):
        raise ValueError("Invalid inference build provenance")
    licenses = {spec["name"]: spec["sha256"] for spec in lock["model"]["provenance"]}
    expected_notices = set(licenses).union(*[set(files.values()) for files in WHEEL_LICENSES.values()])
    if target.startswith("windows-"):
        expected_notices.add("MSVC-redistributable-license.docx")
    if set(meta["licenses"]) != expected_notices or {f.name for f in (root / "licenses").iterdir()} != expected_notices:
        raise ValueError("Incomplete inference redistribution notices")
    for name, sha in meta["licenses"].items():
        if digest(owned_file(root, "licenses/" + name)) != sha or (name in licenses and licenses[name] != sha):
            raise ValueError(f"Inference license checksum mismatch: {name}")
    expected_files = {"resources.json", "BUILD-INFO.json", expected_graph["path"], *[f"runtime/{n}" for n in (worker, *native)], *[f"licenses/{n}" for n in expected_notices]}
    actual_files = set()
    for file in root.rglob("*"):
        if redirected(file):
            raise ValueError("Unexpected redirected inference resource")
        if file.is_file():
            actual_files.add(file.relative_to(root).as_posix())
    if actual_files != expected_files:
        raise ValueError("Unexpected or missing inference bundle file")
    total = sum(file.stat().st_size for file in root.rglob("*") if file.is_file())
    print(f"Verified {target} inference payload ({total / 1024**2:.1f} MiB), model {expected_graph['sha256']}, backend {policy['backend']}", flush=True)
    return manifest


def safe_remove_generated(path, parent):
    if not path.exists():
        return
    if redirected(path) or not path.resolve(strict=True).is_relative_to(parent.resolve(strict=True)) or path.resolve() == parent.resolve():
        raise ValueError("Refusing to clean outside the generated inference directory")
    shutil.rmtree(path)


def verify_generated_ownership(root):
    # An existing generated pack can be stale, but must not contain anything
    # beyond the previous manifest's own files before replacement/removal.
    previous = json.loads(owned_file(root, "resources.json").read_text(encoding="utf-8"))
    meta = json.loads(owned_file(root, "BUILD-INFO.json").read_text(encoding="utf-8"))
    if previous.get("bundled") is not True or meta.get("schemaVersion") != 1:
        raise ValueError("Unrecognized previous inference resource pack")
    assets = [previous["worker"], previous["runtime"], *previous["runtimeLibraries"]]
    if previous.get("webgpu"):
        assets.append(previous["webgpu"]["plugin"])
    for model in previous["models"].values():
        assets.extend(model["graphs"].values())
        assets.extend(model.get("auxiliary", []))
    expected = {"resources.json", "BUILD-INFO.json", *[a["path"] for a in assets], *["licenses/" + n for n in meta["licenses"]]}
    for relative in expected:
        owned_file(root, relative)
    actual = set()
    for file in root.rglob("*"):
        if redirected(file):
            raise ValueError("Redirected previous inference resource")
        if file.is_file():
            actual.add(file.relative_to(root).as_posix())
    if actual != expected:
        raise ValueError("Previous inference directory contains unexpected files")


def fetch_resources(lock, target, model_file):
    CACHE.mkdir(parents=True, exist_ok=True)
    if (redirected(CACHE) or not CACHE.resolve().is_relative_to(WORKSPACE)
            or redirected(DESTINATION.parent) or not DESTINATION.parent.resolve().is_relative_to(WORKSPACE)):
        raise ValueError("Inference staging directories must belong to the workspace")
    archives = {role: download(spec) for role, spec in lock["platforms"][target].items()}
    model = download(lock["model"], model_file)
    provenance = {spec["name"]: download(spec) for spec in lock["model"]["provenance"]}
    # The exported file is explicitly listed by the upstream author. Keep the
    # original MIT weight declaration and MIT/Apache notices with that exact
    # upstream format conversion; no third-party mirror grants this license.
    if (b"license: mit" not in provenance["MoGe-original-weight-license.md"].read_bytes()
            or b"Ruicheng/moge-2-vitb-normal-onnx" not in provenance["MoGe-official-onnx-export.md"].read_bytes()
            or b"MIT License" not in provenance["MoGe-LICENSE.txt"].read_bytes()
            or b"Apache License" not in provenance["MoGe-LICENSE.txt"].read_bytes()):
        raise ValueError("MoGe-2 redistribution provenance has not been established")
    return archives, model, provenance


def prepare(lock, target, model_file):
    if target != host_platform():
        raise ValueError("The worker must be packaged on its native target platform")
    policy = NATIVE[target]
    archives, model, provenance = fetch_resources(lock, target, model_file)
    if digest(brush_path(target)) != brush_identity(target):
        raise ValueError("The bundled Brush runtime does not match the inference pack")
    manifest = str(WORKSPACE / "src-tauri/Cargo.toml")
    # Reuse the same Cargo cache/target as the application's bundle build.
    subprocess.run(["cargo", "build", "--manifest-path", manifest, "--locked", "--release", "-p", "ooo-splat-inference", "--features", "worker", "--bin", WORKER], cwd=WORKSPACE, check=True)
    metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--manifest-path", manifest, "--format-version", "1", "--no-deps"], cwd=WORKSPACE, text=True))
    worker, native = native_names(target)
    worker_source = Path(metadata["target_directory"]) / "release" / worker
    stage = Path(tempfile.mkdtemp(prefix="stage-", dir=CACHE))
    backup = CACHE / f"previous-{uuid.uuid4().hex}"
    try:
        (stage / "runtime").mkdir()
        (stage / "licenses").mkdir()
        (stage / "models/moge2-vitb-normal").mkdir(parents=True)
        shutil.copyfile(model, stage / "models/moge2-vitb-normal/model.onnx")
        for name, source in provenance.items():
            shutil.copyfile(source, stage / "licenses" / name)
        for role, archive in archives.items():
            with zipfile.ZipFile(archive) as wheel:
                for member in policy[role]:
                    extract_member(wheel, member, stage / "runtime" / PurePosixPath(member).name)
                for member, name in WHEEL_LICENSES[role].items():
                    extract_member(wheel, member, stage / "licenses" / name)
        if target.startswith("windows-"):
            copy_msvc(stage)
        shutil.copy2(worker_source, stage / "runtime" / worker)
        for file in (stage / "runtime").iterdir():
            file.chmod(0o755)
        if target.startswith("macos-"):
            prepare_macos_native(stage / "runtime")
        core, provider = [PurePosixPath(policy[role][0]).name for role in ("runtime", "webgpu")]
        os_name, arch = target.split("-", 1)
        config = {
            "version": 1, "bundled": True, "platform": os_name, "architecture": arch,
            "runtimeVersion": lock["runtimeVersion"], "brushSha256": brush_identity(target),
            "worker": asset(stage, f"runtime/{worker}"), "runtime": asset(stage, f"runtime/{core}"),
            "models": {lock["model"]["id"]: {"graphs": {"geometry": asset(stage, "models/moge2-vitb-normal/model.onnx")}}},
            "runtimeLibraries": [asset(stage, f"runtime/{name}") for name in sorted(native) if name not in (core, provider)],
            "cuda": False, "directml": False, "geometryComputeProtocol": 3,
            "webgpu": {"plugin": asset(stage, f"runtime/{provider}"), "adapters": {}, "autoBind": policy["autoBind"], "dawnBackend": policy["backend"]},
        }
        json_write(stage / "resources.json", config)
        json_write(stage / "BUILD-INFO.json", {"schemaVersion": 1, "platform": target, "lockSha256": digest(LOCK_PATH),
                   "archives": {role: spec["sha256"] for role, spec in lock["platforms"][target].items()},
                   "modelSource": {k: lock["model"][k] for k in ("revision", "url", "sha256", "originalWeights")},
                   "runtimeSources": lock["platforms"][target],
                   "licenses": {file.name: digest(file) for file in (stage / "licenses").iterdir()}})
        # mkdtemp itself is private (0700); packaged directories must remain
        # readable after a root-owned DEB or a machine-wide installation.
        stage.chmod(0o755)
        for file in stage.rglob("*"):
            file.chmod(0o755 if file.is_dir() or file.parent == stage / "runtime" else 0o644)
        verify_pack(stage, lock, target)
        if DESTINATION.exists():
            if redirected(DESTINATION) or not (DESTINATION / "BUILD-INFO.json").is_file() or not DESTINATION.resolve().is_relative_to(WORKSPACE):
                raise ValueError("Refusing to replace an unrecognized inference directory")
            verify_generated_ownership(DESTINATION)
            os.replace(DESTINATION, backup)
        try:
            os.replace(stage, DESTINATION)
        except OSError:
            if backup.exists() and not DESTINATION.exists():
                os.replace(backup, DESTINATION)
            raise
        safe_remove_generated(backup, CACHE)
    finally:
        safe_remove_generated(stage, CACHE)
    print(f"Prepared relocatable inference resources at {DESTINATION}", flush=True)


def png_chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


def smoke_image(path, width=320, height=240):
    # A deterministic textured room-like scene, without external sample data
    # or an additional image/Python dependency on a CI runner.
    rgb = bytearray()
    for y in range(height):
        rgb.append(0)
        for x in range(width):
            u, v = x / width, y / height
            if v > 0.65:
                depth = (v - 0.55) * 5
                checker = (int((u - 0.5) * 12 / depth) + int(4 / depth)) & 1
                color = (135 + 35 * checker, 112 + 30 * checker, 89 + 23 * checker)
            elif 0.2 < u < 0.47 and 0.16 < v < 0.52:
                grid = int(u * 22) % 5 == 0 or int(v * 25) % 4 == 0
                color = (65, 73, 75) if grid else (157, 196, 213)
            else:
                color = (172, 163, 145) if u < 0.76 else (129, 134, 129)
            if 0.52 < u < 0.78 and 0.52 < v < 0.84:
                color = (156, 80, 49) if u < 0.72 else (106, 56, 40)
                if v < 0.57:
                    color = (195, 120, 77)
            texture = ((x * 17 + y * 31 + x * y * 3) % 17) - 8
            rgb.extend(max(0, min(255, c + texture)) for c in color)
    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + png_chunk(b"IHDR", header) + png_chunk(b"IDAT", zlib.compress(rgb)) + png_chunk(b"IEND", b""))


def read_map(path):
    data = path.read_bytes()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError("Invalid inference PNG")
    offset = 8
    compressed = bytearray()
    header = None
    while offset < len(data):
        length = struct.unpack_from(">I", data, offset)[0]
        kind = data[offset + 4:offset + 8]
        chunk = data[offset + 8:offset + 8 + length]
        if zlib.crc32(kind + chunk) != struct.unpack_from(">I", data, offset + 8 + length)[0]:
            raise ValueError("Invalid inference PNG checksum")
        if kind == b"IHDR":
            header = struct.unpack(">IIBBBBB", chunk)
        elif kind == b"IDAT":
            compressed.extend(chunk)
        offset += length + 12
    width, height, bits, color, compression, filters, interlace = header
    if (bits, color) not in ((16, 0), (8, 2)) or compression or filters or interlace or width * height > 4_000_000:
        raise ValueError("Invalid inference raster format")
    bpp = 2 if bits == 16 else 3
    stride = width * bpp
    raw = zlib.decompress(compressed)
    if len(raw) != height * (stride + 1):
        raise ValueError("Invalid inference raster length")
    result = bytearray()
    previous = bytearray(stride)
    for y in range(height):
        start = y * (stride + 1)
        mode = raw[start]
        row = bytearray(raw[start + 1:start + 1 + stride])
        for x in range(stride):
            a = row[x - bpp] if x >= bpp else 0
            b = previous[x]
            c = previous[x - bpp] if x >= bpp else 0
            if mode == 0:
                continue
            if mode == 1:
                delta = a
            elif mode == 2:
                delta = b
            elif mode == 3:
                delta = (a + b) // 2
            elif mode == 4:
                p = a + b - c
                delta = min((a, b, c), key=lambda i: abs(p - i))
            else:
                raise ValueError("Invalid inference PNG filter")
            row[x] = (row[x] + delta) & 255
        result.extend(row)
        previous = row
    raster = tuple(value[0] for value in struct.iter_unpack(">H", result)) if bits == 16 else result
    return width, height, raster


def clean_environment(root=None):
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith(("OOOSPLAT_", "ORT_", "CUBECL_"))
           and k.upper() not in ("LD_LIBRARY_PATH", "LD_PRELOAD", "DYLD_LIBRARY_PATH", "DYLD_INSERT_LIBRARIES")}
    if root is not None:
        loader = {"win32": "PATH", "linux": "LD_LIBRARY_PATH", "darwin": "DYLD_LIBRARY_PATH"}[sys.platform]
        entries = [str(root)]
        system_root = env.get("SYSTEMROOT", env.get("SystemRoot"))
        if sys.platform == "win32" and system_root:
            entries += [str(Path(system_root) / "System32"), system_root]
        env[loader] = os.pathsep.join(entries)
    return env


def parsed_events(output, job):
    events = []
    for line in output.splitlines():
        try:
            event = json.loads(line)
        except ValueError:
            continue
        if isinstance(event, dict) and event.get("version") == 1 and event.get("jobId") == job:
            events.append(event)
    return events


def map_metrics(cpu, gpu):
    a, n = cpu
    b, m = gpu
    if len(a) != len(b) or len(n) != len(m) or len(n) != len(a) * 3:
        raise ValueError("CPU/GPU inference raster dimensions differ")
    valid = [i for i, (x, y) in enumerate(zip(a, b)) if x and y]
    union = sum(bool(x or y) for x, y in zip(a, b))
    if not valid or not union:
        raise ValueError("MoGe parity comparison has no valid pixels")
    depth = sum(abs(a[i] - b[i]) for i in valid) / (65535 * len(valid))
    angle = 0.0
    for i in valid:
        x = [n[i * 3 + c] / 127.5 - 1 for c in range(3)]
        y = [m[i * 3 + c] / 127.5 - 1 for c in range(3)]
        cosine = sum(p * q for p, q in zip(x, y)) / max(1e-12, math.sqrt(sum(p * p for p in x) * sum(q * q for q in y)))
        angle += math.degrees(math.acos(max(-1.0, min(1.0, cosine))))
    result = {"valid_iou": len(valid) / union, "normalized_depth_mae": depth, "mean_normal_degrees": angle / len(valid)}
    if result["valid_iou"] < 0.98 or result["normalized_depth_mae"] > 0.01 or result["mean_normal_degrees"] > 3:
        raise ValueError(f"CPU/WebGPU map parity failed: {result}")
    return result


def smoke(root, lock, target, cli=None, gpu_name=None, sample=None):
    manifest = verify_pack(root, lock, target, DESTINATION / "resources.json" if root.resolve() != DESTINATION.resolve() else None)
    if target != host_platform():
        raise ValueError("Real inference requires the native platform")
    CACHE.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="smoke-", dir=CACHE))
    inputs = work / "images"
    inputs.mkdir()
    image = inputs / "sample.png"
    if sample is None:
        smoke_image(image)
    else:
        shutil.copyfile(sample, image)
    with image.open("rb") as stream:
        if stream.read(16) != b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR":
            raise ValueError("Smoke sample must be PNG")
        width, height = struct.unpack(">II", stream.read(8))
    if not (0 < width * height <= 4_000_000):
        raise ValueError("Smoke sample is too large")
    runtime = owned_file(root, manifest["runtime"]["path"]).parent
    worker = owned_file(root, manifest["worker"]["path"])
    env = clean_environment(runtime)
    report = {"platform": target, "manifestSha256": digest(root / "resources.json"), "modelSha256": lock["model"]["sha256"]}
    print(f"Running native inference smoke test in {work}", flush=True)

    def execute(kind, index=None, probe=False):
        job = uuid.uuid4().hex
        output = work / ("probe-" + job if probe else kind)
        request = {"version": 1, "jobId": job, "resourceManifest": str((root / "resources.json").resolve()),
                   "resourceSha256": report["manifestSha256"], "modelId": lock["model"]["id"], "device": {"kind": kind},
                   "inputRoot": str(inputs), "outputRoot": str(output), "model": {"kind": "moge2", "parameters": {"normals": True, "images": [] if probe else [
                       {"name": image.name, "sha256": digest(image), "camera": {"width": width, "height": height, "fx": width, "fy": width, "cx": width / 2, "cy": height / 2}}]}}}
        if kind == "webgpu":
            request["device"]["index"] = index
            request["expectedAdapter"] = gpu_name
        path = work / f"request-{job}.json"
        json_write(path, request)
        import time
        start = time.monotonic()
        process = subprocess.run([worker, "--probe-webgpu" if probe else "--request", path], cwd=runtime, env=env,
                                 capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=600)
        (work / f"{job}.log").write_text(process.stdout + "\n" + process.stderr, encoding="utf-8")
        events = parsed_events(process.stdout, job)
        elapsed = time.monotonic() - start
        return process, events, output, elapsed

    def infer(kind, index=None):
        process, events, output, elapsed = execute(kind, index)
        if process.returncode:
            raise ValueError(f"Packaged {kind} inference failed (exit {process.returncode}): {process.stderr[-3000:]}")
        completed = [e for e in events if e.get("event") == "imageComplete"]
        if len(completed) != 1 or completed[0].get("current") != 1 or completed[0].get("total") != 1:
            raise ValueError("Packaged inference did not complete a view")
        identity = completed[0]["mapIdentity"]
        if not re.fullmatch(r"[a-f0-9]{64}", identity):
            raise ValueError("Invalid inference receipt identity")
        folder = output / identity
        receipt = json.loads((folder / "receipt.json").read_text(encoding="utf-8"))
        expected = (width, height) if max(width, height) <= 1064 else (max(1, math.floor(width * 1064 / max(width, height) + 0.5)), max(1, math.floor(height * 1064 / max(width, height) + 0.5)))
        if receipt.get("inputIdentity") != identity:
            raise ValueError("Packaged inference receipt mismatch")
        maps = []
        for name in ("depth", "normal"):
            file = folder / f"{name}.png"
            w, h, raster = read_map(file)
            if (w, h) != expected or receipt[name] != {"sha256": digest(file), "width": w, "height": h}:
                raise ValueError("Packaged inference map identity mismatch")
            maps.append(raster)
        if not any(maps[0]):
            raise ValueError("Packaged inference produced no valid depth")
        verified = [e for e in events if e.get("event") == "backendVerified"]
        if kind == "webgpu" and not (len(verified) == 1 and verified[0].get("adapter") == gpu_name and verified[0].get("gpuComputeNodes", 0) > 0):
            raise ValueError("Packaged inference did not prove GPU compute")
        report[kind] = {"seconds": round(elapsed, 3), "validDepthPixels": sum(bool(x) for x in maps[0]), "provider": verified}
        print(f"Packaged {kind} inference passed in {elapsed:.2f}s", flush=True)
        return maps

    if cli is not None:
        cli_env = clean_environment()
        cli_env["RUST_LOG"] = "off"
        result = subprocess.run([cli.resolve(strict=True), "health"], cwd=work, env=cli_env, capture_output=True,
                                text=True, encoding="utf-8", errors="replace", timeout=120, check=True)
        status = json.loads(result.stdout)
        if not any((e.get("geometryModel") or {}).get("state") == "ready" for e in status):
            raise ValueError("Installed application could not discover the inference pack without development variables")
        report["installedResourceDiscovery"] = True
    cpu = infer("cpu")
    if gpu_name is not None:
        if not manifest["webgpu"]["autoBind"]:
            raise ValueError("This platform does not yet enable automatic GPU inference")
        chosen = None
        for index in range(16):
            process, events, _, _ = execute("webgpu", index, probe=True)
            if process.returncode == 0 and any(e.get("event") == "adapterQualified" and e.get("index") == index and e.get("adapter") == gpu_name for e in events):
                chosen = index
                break
            if process.returncode != 78:
                raise ValueError(f"Packaged GPU probe failed (exit {process.returncode}): {process.stderr[-3000:]}")
            reason = json.loads(process.stderr.strip().splitlines()[-1])
            if reason.get("event") != "webgpuIncompatible" or reason.get("reason") != "adapter_unconfirmed":
                raise ValueError(f"Packaged GPU could not be qualified: {reason}")
        if chosen is None:
            raise ValueError("No Dawn index could be bound to the requested GPU")
        report["parity"] = map_metrics(cpu, infer("webgpu", chosen))
    json_write(work / "report.json", report)
    print(json.dumps(report, indent=2), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["inspect", "fetch", "prepare", "verify", "smoke", "check-lock"])
    parser.add_argument("--platform", choices=["windows-x86_64", "linux-x86_64", "macos-aarch64"], default=host_platform())
    parser.add_argument("--pack", type=Path, default=DESTINATION)
    parser.add_argument("--model-file", type=Path, help="Reuse an exact hash-matching local model (build only)")
    parser.add_argument("--cli", type=Path, help="Check the installed CLI resource discovery before real inference")
    parser.add_argument("--gpu-name", help="Require real WebGPU inference and CPU/GPU parity on this device")
    parser.add_argument("--sample", type=Path, help="Optional local PNG for a real-image smoke test")
    args = parser.parse_args()
    lock = load_lock()
    if args.action == "inspect":
        inspect(lock, args.platform)
    elif args.action == "fetch":
        fetch_resources(lock, args.platform, args.model_file)
        print("Verified and cached inference archives, model and source notices.")
    elif args.action == "prepare":
        prepare(lock, args.platform, args.model_file)
    elif args.action == "verify":
        verify_pack(args.pack.resolve(), lock, args.platform, DESTINATION / "resources.json" if args.pack.resolve() != DESTINATION.resolve() else None)
    elif args.action == "smoke":
        smoke(args.pack.resolve(), lock, args.platform, args.cli, args.gpu_name, args.sample)
    else:
        print("Verified inference download, model provenance and platform locks.")


if __name__ == "__main__":
    main()
