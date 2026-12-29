"""Build-time-only offline inference resources. No Python packages are installed.

The app loads the native libraries from the installed resource pack. Downloads,
the Python wheel wrappers and model conversion tools never enter the application.

Linux and Apple Silicon releases qualify Vulkan and Metal respectively. For a separate
native MoGe candidate, set OOOSPLAT_BUILD_NATIVE_WEBGPU_CANDIDATE to
linux-x86_64 or macos-aarch64 on the Tauri build command. Both prepare and
verify in the beforeBuild hook then use the same policy. Both release smoke tests
default to CPU. To require real GPU proof, pass --gpu-name and --sample.
Diagnostic packs additionally require --native-webgpu-candidate for smoke.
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
CANDIDATE_ENV = "OOOSPLAT_BUILD_NATIVE_WEBGPU_CANDIDATE"
NATIVE_GPU_TARGETS = ("linux-x86_64", "macos-aarch64")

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
        "backend": "Vulkan", "autoBind": True,
    },
    "macos-aarch64": {
        "runtime": ["onnxruntime/capi/libonnxruntime.1.24.4.dylib"],
        "webgpu": ["onnxruntime_ep_webgpu/libonnxruntime_providers_webgpu.dylib"],
        "backend": "Metal", "autoBind": True,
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


def native_policy(target, native_webgpu_candidate):
    if type(native_webgpu_candidate) is not bool or (native_webgpu_candidate and target not in NATIVE_GPU_TARGETS):
        raise ValueError("Native WebGPU candidates require Linux x86_64 or Apple Silicon")
    return NATIVE[target]


def verify_pack(root, lock, target, compare_with=None, *, native_webgpu_candidate=False):
    policy = native_policy(target, native_webgpu_candidate)
    root = root.resolve(strict=True)
    manifest_path = owned_file(root, "resources.json")
    if compare_with is not None and manifest_path.read_bytes() != compare_with.read_bytes():
        raise ValueError("Installed inference manifest differs from the packaged source")
    if compare_with is not None and owned_file(root, "BUILD-INFO.json").read_bytes() != (compare_with.parent / "BUILD-INFO.json").read_bytes():
        raise ValueError("Installed inference provenance differs from the packaged source")
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    meta = json.loads(owned_file(root, "BUILD-INFO.json").read_text(encoding="utf-8"))
    os_name, arch = target.split("-", 1)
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
            or webgpu.get("autoBind") is not policy["autoBind"] or webgpu["dawnBackend"] != policy["backend"]
            or {a["path"] for a in manifest["runtimeLibraries"]} != expected_libraries
            or {f.name for f in (root / "runtime").iterdir()} != {worker, *native}):
        raise ValueError("Unexpected native inference files or adapter policy")
    if target in NATIVE_GPU_TARGETS:
        marker = "nativeWebgpuCandidateSha256" if native_webgpu_candidate else "nativeWebgpuReleaseSha256"
        forbidden = "nativeWebgpuReleaseSha256" if native_webgpu_candidate else "nativeWebgpuCandidateSha256"
        if (meta.get(marker) != digest(manifest_path) or forbidden in meta
                or set(webgpu) != {"plugin", "adapters", "autoBind", "dawnBackend"}
                or len(manifest["runtimeLibraries"]) != len(expected_libraries)
                or manifest.get("cuda") is not False or manifest.get("directml") is not False):
            raise ValueError("Invalid native WebGPU manifest or build provenance")
    elif "nativeWebgpuCandidateSha256" in meta or "nativeWebgpuReleaseSha256" in meta:
        raise ValueError("Unexpected native WebGPU provenance")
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


def write_pack_metadata(stage, lock, target, *, native_webgpu_candidate=False):
    policy = native_policy(target, native_webgpu_candidate)
    worker, native = native_names(target)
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
    meta = {"schemaVersion": 1, "platform": target, "lockSha256": digest(LOCK_PATH),
            "archives": {role: spec["sha256"] for role, spec in lock["platforms"][target].items()},
            "modelSource": {k: lock["model"][k] for k in ("revision", "url", "sha256", "originalWeights")},
            "runtimeSources": lock["platforms"][target],
            "licenses": {file.name: digest(file) for file in (stage / "licenses").iterdir()}}
    if native_webgpu_candidate:
        meta["nativeWebgpuCandidateSha256"] = digest(stage / "resources.json")
    elif target in NATIVE_GPU_TARGETS:
        meta["nativeWebgpuReleaseSha256"] = digest(stage / "resources.json")
    json_write(stage / "BUILD-INFO.json", meta)


def prepare(lock, target, model_file, *, native_webgpu_candidate=False):
    if target != host_platform():
        raise ValueError("The worker must be packaged on its native target platform")
    policy = native_policy(target, native_webgpu_candidate)
    archives, model, provenance = fetch_resources(lock, target, model_file)
    if digest(brush_path(target)) != brush_identity(target):
        raise ValueError("The bundled Brush runtime does not match the inference pack")
    manifest = str(WORKSPACE / "src-tauri/Cargo.toml")
    # Reuse the same Cargo cache/target as the application's bundle build.
    subprocess.run(["cargo", "build", "--manifest-path", manifest, "--locked", "--release", "-p", "ooo-splat-inference", "--features", "worker", "--bin", WORKER], cwd=WORKSPACE, check=True)
    metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--manifest-path", manifest, "--format-version", "1", "--no-deps"], cwd=WORKSPACE, text=True))
    worker, _ = native_names(target)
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
        write_pack_metadata(stage, lock, target, native_webgpu_candidate=native_webgpu_candidate)
        # mkdtemp itself is private (0700); packaged directories must remain
        # readable after a root-owned DEB or a machine-wide installation.
        stage.chmod(0o755)
        for file in stage.rglob("*"):
            file.chmod(0o755 if file.is_dir() or file.parent == stage / "runtime" else 0o644)
        verify_pack(stage, lock, target, native_webgpu_candidate=native_webgpu_candidate)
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


def parsed_events(output, job, *, strict=False):
    events = []
    for line in output.splitlines():
        try:
            event = json.loads(line)
        except ValueError:
            if strict and line.lstrip().startswith("{"):
                raise ValueError("Malformed native inference event")
            continue
        if strict and (not isinstance(event, dict) or type(event.get("version")) is not int
                       or event["version"] != 1 or event.get("jobId") != job):
            raise ValueError("Native inference event belongs to another request or protocol")
        if isinstance(event, dict) and event.get("version") == 1 and event.get("jobId") == job:
            events.append(event)
    return events


def positive_uint(value, bits):
    return type(value) is int and 0 < value < (1 << bits)


def physical_binding(target, pci_bus_id=None, vendor_id=None, device_id=None, registry_id=None):
    # A Dawn ordinal is added separately for each attempt. Never persist the
    # build machine's IDs in the bundle or use a name as physical evidence.
    if target == "linux-x86_64":
        if (not isinstance(pci_bus_id, str) or not re.fullmatch(r"[0-9a-f]{4}:[0-9a-f]{2}:[01][0-9a-f]\.[0-7]", pci_bus_id)
                or pci_bus_id == "0000:00:00.0" or type(vendor_id) is not int or vendor_id not in (0x1002, 0x8086, 0x10de)
                or not positive_uint(device_id, 16) or device_id == 0xffff or registry_id is not None):
            raise ValueError("Linux requires a lowercase PCI BDF, vendor ID and device ID")
        return {"pciBusId": pci_bus_id, "vendorId": vendor_id, "deviceId": device_id}
    if (target != "macos-aarch64" or not positive_uint(registry_id, 64)
            or any(value is not None for value in (pci_bus_id, vendor_id, device_id))):
        raise ValueError("Apple Silicon requires a nonzero Metal registry ID only")
    return {"pciBusId": "", "vendorId": 0, "deviceId": 0, "registryId": registry_id}


def candidate_binding(target, request, events, *, probe_receipt=None):
    index = request["device"]["index"]
    if probe_receipt is None:
        stages = [(stage, phase) for stage in ("provider", "device", "session", "matMul")
                  for phase in ("enter", "returned")]
        if ([(e.get("stage"), e.get("phase")) for e in events[:-1]] != stages
                or any(e.get("event") != "probeNative" or e.get("device") != request["device"]
                       or type(e["device"]["index"]) is not int for e in events[:-1])
                or events[-1].get("event") != "adapterQualified"):
            raise ValueError("Missing or inconsistent native WebGPU probe stages")
        receipt = events[-1]
    else:
        if [e.get("event") for e in events] != ["backendVerified", "imageComplete"]:
            raise ValueError("The MoGe request did not independently prove WebGPU execution")
        receipt = events[0]
        if (probe_receipt["jobId"] == request["jobId"]
                or probe_receipt["dawnAdapterCount"] != receipt.get("dawnAdapterCount")):
            raise ValueError("Native probe and inference must independently confirm the same Dawn inventory")
    count = receipt.get("dawnAdapterCount")
    evidence = receipt.get("bindingEvidence")
    if (receipt.get("provider") != "WebGPU" or receipt.get("adapter") != request["expectedAdapter"]
            or type(receipt.get("index")) is not int or receipt["index"] != index
            or not positive_uint(receipt.get("gpuComputeNodes"), 64)
            or receipt.get("dawnBackend") != NATIVE[target]["backend"]
            or not positive_uint(count, 32) or not 0 <= index < count
            or (evidence in ("metalAllocation", "drmAllocation") and count != 1)):
        raise ValueError("Invalid native WebGPU dispatch or Dawn adapter evidence")
    if target == "linux-x86_64":
        if evidence not in ("drmEngine", "drmAllocation") or "adapterRegistryId" in receipt:
            raise ValueError("Missing or ambiguous Linux DRM evidence")
    elif evidence != "metalAllocation" or any(k in receipt for k in ("adapterPciBusId", "vendorId", "deviceId")):
        raise ValueError("Missing or ambiguous Metal allocation evidence")
    observed = physical_binding(target, receipt.get("adapterPciBusId"), receipt.get("vendorId"),
                                receipt.get("deviceId"), receipt.get("adapterRegistryId"))
    binding = request.get("webgpuBinding")
    if (probe_receipt is not None or binding is not None) and binding != {"adapterIndex": index, **observed}:
        raise ValueError("Native WebGPU execution used a different physical adapter")
    return observed


def candidate_map_identity(request):
    # Match inference::image_identity, including serde field order and exact
    # f64 bits. The physical execution binding is deliberately not a cache key.
    params = request["model"]["parameters"]
    image, = params["images"]
    camera = image["camera"]
    view = {"name": image["name"], "sha256": image["sha256"],
            "camera": {"width": camera["width"], "height": camera["height"],
                       **{k: struct.pack(">d", camera[k]).hex() for k in ("fx", "fy", "cx", "cy")}}}
    device = request["device"]
    key = [request["version"], 1, request["resourceSha256"], request["modelId"],
           {"kind": device["kind"], **device}, view, params["normals"], 1064, 1200]
    if "expectedAdapter" in request:
        key = [key, request["expectedAdapter"]]
    return hashlib.sha256(json.dumps(key, ensure_ascii=False, separators=(",", ":")).encode()).hexdigest()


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


def check_installed_cli(cli, root, target, work):
    """Optional manual check against an already running desktop from this installation."""
    cli = cli.resolve(strict=True)
    suffix = ".exe" if target == "windows-x86_64" else ""
    engines = root.resolve(strict=True).parent.parent
    if target == "windows-x86_64":
        binaries, brush = engines.parent, engines / "brush/brush_app.exe"
    elif target == "macos-aarch64":
        binaries, brush = engines.parent.parent / "MacOS", engines / "macos/arm64/bin/brush_app"
    else:
        binaries, brush = engines.parents[2] / "bin", engines / "linux/brush/brush_app"
    if (cli.name not in ("ooosplat" + suffix, "splatstudio" + suffix) or cli.parent != binaries
            or not (binaries / ("ooo-splat" + suffix)).is_file()):
        raise ValueError("--cli must point to ooosplat or splatstudio alongside the desktop from --pack")
    env = clean_environment()
    env["RUST_LOG"] = "off"
    result = subprocess.run([cli, "health"], cwd=work, env=env, capture_output=True,
                            text=True, encoding="utf-8", errors="replace", timeout=120)
    if result.returncode:
        raise ValueError(f"Start the desktop from this package before --cli smoke: {result.stderr[-1000:]}")
    status = json.loads(result.stdout)
    if not any(e.get("kind") == "brush" and (e.get("geometryModel") or {}).get("state") == "ready"
               and Path(e["path"]).samefile(brush) for e in status):
        raise ValueError("The running desktop did not discover this installation's inference pack")


def smoke(root, lock, target, cli=None, gpu_name=None, sample=None, *, native_webgpu_candidate=False, binding=None):
    strict_native = target in NATIVE_GPU_TARGETS
    if native_webgpu_candidate or (strict_native and (gpu_name is not None or binding is not None)):
        if (sample is None or not gpu_name or not gpu_name.strip() or len(gpu_name.encode()) > 160
                or re.search(r"[\x00-\x1f\x7f-\x9f]", gpu_name)):
            raise ValueError("Native WebGPU smoke requires --gpu-name and a real PNG via --sample")
    elif binding is not None:
        raise ValueError("Explicit physical bindings require a native WebGPU smoke test")
    manifest = verify_pack(root, lock, target, DESTINATION / "resources.json" if root.resolve() != DESTINATION.resolve() else None,
                           native_webgpu_candidate=native_webgpu_candidate)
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
    sample_sha256 = digest(image)
    if strict_native:
        report["sampleSha256"] = sample_sha256
    print(f"Running native inference smoke test in {work}", flush=True)

    def execute(kind, index=None, probe=False):
        job = uuid.uuid4().hex
        output = work / ("probe-" + job if probe else kind)
        request = {"version": 1, "jobId": job, "resourceManifest": str((root / "resources.json").resolve()),
                   "resourceSha256": report["manifestSha256"], "modelId": lock["model"]["id"], "device": {"kind": kind},
                   "inputRoot": str(inputs), "outputRoot": str(output), "model": {"kind": "moge2", "parameters": {"normals": True, "images": [] if probe else [
                       {"name": image.name, "sha256": sample_sha256, "camera": {"width": width, "height": height, "fx": width, "fy": width, "cx": width / 2, "cy": height / 2}}]}}}
        if kind == "webgpu":
            request["device"]["index"] = index
            request["expectedAdapter"] = gpu_name
            if binding is not None:
                request["webgpuBinding"] = {**binding, "adapterIndex": index}
        path = work / f"request-{job}.json"
        json_write(path, request)
        import time
        start = time.monotonic()
        process = subprocess.run([worker, "--probe-webgpu" if probe else "--request", path], cwd=runtime, env=env,
                                 capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=600)
        (work / f"{job}.log").write_text(process.stdout + "\n" + process.stderr, encoding="utf-8")
        events = parsed_events(process.stdout, job, strict=strict_native)
        elapsed = time.monotonic() - start
        return process, events, request, elapsed

    def infer(kind, index=None):
        process, events, request, elapsed = execute(kind, index)
        if process.returncode:
            raise ValueError(f"Packaged {kind} inference failed (exit {process.returncode}): {process.stderr[-3000:]}")
        if strict_native:
            if kind == "webgpu":
                candidate_binding(target, request, events, probe_receipt=report["probe"]["provider"])
            elif [e.get("event") for e in events] != ["imageComplete"]:
                raise ValueError("Unexpected GPU or failure event in CPU reference inference")
        completed = [e for e in events if e.get("event") == "imageComplete"]
        if len(completed) != 1 or completed[0].get("current") != 1 or completed[0].get("total") != 1:
            raise ValueError("Packaged inference did not complete a view")
        identity = completed[0]["mapIdentity"]
        if not re.fullmatch(r"[a-f0-9]{64}", identity):
            raise ValueError("Invalid inference receipt identity")
        if strict_native and (identity != candidate_map_identity(request)
                or any(type(completed[0][k]) is not int for k in ("current", "total"))):
            raise ValueError("Map identity does not match this native inference request")
        receipt_file = owned_file(work, f"{kind}/{identity}/receipt.json")
        if strict_native and receipt_file.stat().st_size > 4096:
            raise ValueError("Oversized native inference receipt")
        receipt = json.loads(receipt_file.read_text(encoding="utf-8"))
        scale = min(1.0, 1064 / max(width, height))
        expected = tuple(max(1, math.floor(value * scale + 0.5)) for value in (width, height))
        if receipt.get("inputIdentity") != identity or (strict_native and
                (type(receipt.get("version")) is not int or receipt["version"] != 1)):
            raise ValueError("Packaged inference receipt mismatch")
        maps = []
        for name, channels in (("depth", 1), ("normal", 3)):
            file = owned_file(work, f"{kind}/{identity}/{name}.png")
            w, h, raster = read_map(file)
            if (w, h) != expected or receipt[name] != {"sha256": digest(file), "width": w, "height": h}:
                raise ValueError("Packaged inference map identity mismatch")
            if strict_native and (len(raster) != w * h * channels
                    or any(type(receipt[name][k]) is not int for k in ("width", "height"))):
                raise ValueError("Unexpected native inference raster format")
            maps.append(raster)
        if not any(maps[0]):
            raise ValueError("Packaged inference produced no valid depth")
        if strict_native and not any(d and any(maps[1][3*i:3*i+3]) for i, d in enumerate(maps[0])):
            raise ValueError("Packaged inference produced no matching depth and normal maps")
        verified = [e for e in events if e.get("event") == "backendVerified"]
        if kind == "webgpu" and not strict_native and not (len(verified) == 1 and verified[0].get("adapter") == gpu_name and verified[0].get("gpuComputeNodes", 0) > 0):
            raise ValueError("Packaged inference did not prove GPU compute")
        report[kind] = {"seconds": round(elapsed, 3), "validDepthPixels": sum(bool(x) for x in maps[0]), "provider": verified}
        if strict_native:
            report[kind].update(jobId=request["jobId"], mapIdentity=identity, depth=receipt["depth"], normal=receipt["normal"])
        print(f"Packaged {kind} inference passed in {elapsed:.2f}s", flush=True)
        return maps

    if cli is not None:
        check_installed_cli(cli, root, target, work)
        report["installedResourceDiscovery"] = True
    cpu = infer("cpu")
    if gpu_name is not None:
        if not manifest["webgpu"]["autoBind"]:
            raise ValueError("This platform does not yet enable automatic GPU inference")
        chosen = None
        for index in range(16):
            process, events, request, elapsed = execute("webgpu", index, probe=True)
            if strict_native and process.returncode == 0:
                # Pin even a name-only probe to the hardware it actually used.
                binding = candidate_binding(target, request, events)
                report["probe"] = {"seconds": round(elapsed, 3), "provider": events[-1]}
                chosen = index
                break
            if process.returncode == 0 and any(e.get("event") == "adapterQualified" and e.get("index") == index and e.get("adapter") == gpu_name for e in events):
                chosen = index
                break
            if process.returncode != 78:
                raise ValueError(f"Packaged GPU probe failed (exit {process.returncode}): {process.stderr[-3000:]}")
            reason = json.loads(process.stderr.strip().splitlines()[-1])
            if (reason.get("event") != "webgpuIncompatible" or reason.get("reason") != "adapter_unconfirmed"
                    or (strict_native and any(e.get("event") != "probeNative" for e in events))):
                raise ValueError(f"Packaged GPU could not be qualified: {reason}")
        if chosen is None:
            raise ValueError("No Dawn index could be bound to the requested GPU")
        report["parity"] = map_metrics(cpu, infer("webgpu", chosen))
    json_write(work / "report.json", report)
    print(json.dumps(report, indent=2), flush=True)


def parse_args(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("action", choices=["inspect", "fetch", "prepare", "verify", "smoke", "check-lock"])
    parser.add_argument("--platform", choices=["windows-x86_64", "linux-x86_64", "macos-aarch64"], default=host_platform())
    parser.add_argument("--pack", type=Path, default=DESTINATION)
    parser.add_argument("--model-file", type=Path, help="Reuse an exact hash-matching local model (build only)")
    parser.add_argument("--cli", type=Path, help="Also check ooosplat or splatstudio health. Open the desktop from --pack first.")
    parser.add_argument("--gpu-name", help="Require WebGPU dispatch and CPU/GPU parity on this device (Linux and macOS releases default to CPU smoke)")
    parser.add_argument("--sample", type=Path, help="Local PNG required for Linux and Apple Silicon GPU smoke tests")
    parser.add_argument("--native-webgpu-candidate", action="store_true",
                        help="Use diagnostic Linux x86_64 or Apple Silicon provenance, with --gpu-name and --sample for smoke")
    parser.add_argument("--gpu-pci-bus-id", help="Linux smoke target, e.g. 0000:01:00.0")
    for name in ("vendor", "device", "registry"):
        platform_name = "Metal" if name == "registry" else "Linux PCI"
        parser.add_argument(f"--gpu-{name}-id", type=lambda value: int(value, 0),
                            help=f"{platform_name} {name} ID for native smoke (decimal or 0x-prefixed)")
    args = parser.parse_args(argv)
    if args.cli is not None and args.action != "smoke":
        parser.error("--cli is only valid for smoke with a running desktop")
    # Tauri runs prepare and verify in separate npm processes. Only those
    # build steps inherit this opt-in. Never infer it from a pack on disk.
    if args.action in ("prepare", "verify") and CANDIDATE_ENV in os.environ:
        if os.environ[CANDIDATE_ENV] != args.platform or args.platform != host_platform():
            parser.error(f"{CANDIDATE_ENV} must exactly match the native target")
        args.native_webgpu_candidate = True
    if args.native_webgpu_candidate and (args.action not in ("prepare", "verify", "smoke")
                                         or args.platform not in NATIVE_GPU_TARGETS):
        parser.error("Native WebGPU candidates support only prepare, verify and smoke on Linux x86_64 or Apple Silicon")
    ids = args.gpu_pci_bus_id, args.gpu_vendor_id, args.gpu_device_id, args.gpu_registry_id
    args.binding = None
    if (args.action == "smoke" and args.platform in NATIVE_GPU_TARGETS and args.gpu_name is not None
            and (not args.gpu_name.strip() or args.sample is None)):
        parser.error("Native GPU smoke requires --gpu-name and --sample")
    if any(value is not None for value in ids):
        if args.action != "smoke" or not (args.native_webgpu_candidate or
                (args.platform in NATIVE_GPU_TARGETS and args.gpu_name and args.sample)):
            parser.error("Physical GPU IDs are only valid for native WebGPU smoke tests")
        try:
            args.binding = physical_binding(args.platform, *ids)
        except ValueError as exc:
            parser.error(str(exc))
    return args


def main():
    args = parse_args()
    lock = load_lock()
    if args.action == "inspect":
        inspect(lock, args.platform)
    elif args.action == "fetch":
        fetch_resources(lock, args.platform, args.model_file)
        print("Verified and cached inference archives, model and source notices.")
    elif args.action == "prepare":
        prepare(lock, args.platform, args.model_file, native_webgpu_candidate=args.native_webgpu_candidate)
    elif args.action == "verify":
        verify_pack(args.pack.resolve(), lock, args.platform, DESTINATION / "resources.json" if args.pack.resolve() != DESTINATION.resolve() else None,
                    native_webgpu_candidate=args.native_webgpu_candidate)
    elif args.action == "smoke":
        smoke(args.pack.resolve(), lock, args.platform, args.cli, args.gpu_name, args.sample,
              native_webgpu_candidate=args.native_webgpu_candidate, binding=args.binding)
    else:
        print("Verified inference download, model provenance and platform locks.")


if __name__ == "__main__":
    main()
