"""Run only inside the freshly built isolated interpreter. Never call a GPU operation."""
import ctypes
import hashlib
import importlib
import importlib.metadata as metadata
import json
import os
import sys
from pathlib import Path
from urllib.parse import unquote


def require(condition, reason):
    if not condition:
        raise RuntimeError(reason)


def check_distributions(root, downloads):
    result = {}
    for group in ("py", "extra"):
        folder = root / group
        expected = {}
        for item in downloads[group]:
            name, version, *_ = unquote(item["url"].split("/")[-1]).split("-")
            expected[name.lower()] = version
        for dist in metadata.distributions(path=[str(folder)]):
            name = dist.name.replace("-", "_").lower()
            require(expected.pop(name, None) == dist.version, f"Unexpected {dist.name} {dist.version}")
            info = folder / f"{name}-{dist.version}.dist-info"
            require((info / "METADATA").stat().st_size, f"Empty METADATA in {info}")
            require(any(p.is_file() and p.name.lower().startswith(("licen", "copying")) and p.stat().st_size
                        for p in info.rglob("*")), f"Missing license in {info}")
            result[dist.name] = dist.version
        require(not expected, f"Missing packages in {folder}: {expected}")
    return result


def loaded_path(name):
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.GetModuleHandleW.argtypes = [ctypes.c_wchar_p]
    kernel.GetModuleHandleW.restype = ctypes.c_void_p
    kernel.GetModuleFileNameW.argtypes = [ctypes.c_void_p, ctypes.c_wchar_p, ctypes.c_uint32]
    handle = kernel.GetModuleHandleW(name)
    buf = ctypes.create_unicode_buffer(32768)
    require(handle and kernel.GetModuleFileNameW(handle, buf, len(buf)), f"Not loaded: {name}")
    return Path(buf.value).resolve()


def main():
    root = Path(sys.argv[1]).resolve(strict=True)
    runtime = root / "runtime"
    paths = [runtime / "python312.zip", runtime, root / "py", root / "extra",
             root / "fs", root / "mu/src", root / "igs"]
    require(sys.flags.isolated and sys.version_info[:3] == (3, 12, 7) and sys.maxsize > 2**32,
            "Expected isolated CPython 3.12.7 x64")
    require([Path(p).resolve() for p in sys.path] == paths, "Unexpected Python import path")
    require(not any(k in os.environ for k in ("CUDA_PATH", "CUDA_HOME", "PYTHONPATH", "INSTANTGS_WIN_DEPS")),
            "Build variables leaked into the runtime")
    lock = json.loads(Path(__file__).with_name("inputs.lock.json").read_bytes())
    packages = check_distributions(root, lock["downloads"])
    for name in ("torch", "simplejpeg", "pycolmap", "numpy", "scipy", "cv2", "sympy", "typing_extensions",
                 "PIL.Image", "mpmath", "filelock", "networkx", "jinja2", "markupsafe", "fsspec", "tqdm",
                 "flashsfm.pipeline", "flashsfm.export", "flashsfm.io", "vggtmu.benchmarks.sfm",
                 "instantgs", "instantgs_cuda_context", "instantgs_image_loader", "_instantgs", "train", "scene"):
        module = importlib.import_module(name)
        require(Path(module.__file__).resolve().is_relative_to(root), f"External module: {name}")

    import torch
    from flashsfm import lib
    from vggtmu import VGGTMu
    from instantgs_cuda_context import retain_cuda_context
    from instantgs_image_loader import decode_image

    for symbol in ("fs_sift_create", "fs_match", "fs_twoview", "fs_rotavg", "fs_ba_build", "fs_dense"):
        require(callable(getattr(lib._L, symbol)), f"Missing FlashSfM export: {symbol}")
    require(all(map(callable, (VGGTMu.from_pretrained, retain_cuda_context, decode_image))), "Missing entry point")
    require(torch.version.cuda == "12.8" and not torch.cuda.is_initialized(), "Unexpected Torch CUDA state")
    # Inspect the wheel, not the build machine. Ada uses the sm_86 image.
    runtime_arches = torch._C._cuda_getArchFlags().split()
    require({"sm_75", "sm_80", "sm_86", "sm_90", "sm_100", "sm_120"} <= set(runtime_arches),
            "Torch wheel lacks a required architecture")
    for dll in ("python312.dll", "libjpeg.dll", "deflate.dll"):
        require(loaded_path(dll) == runtime / dll, f"External DLL: {dll}")
    require(loaded_path("flashsfm.dll") == root / "fs/flashsfm/flashsfm.dll", "External FlashSfM library")

    artifacts = {"fs/flashsfm/flashsfm.dll": loaded_path("flashsfm.dll"), "vggtmu.pt": root / "vggtmu.pt"}
    for name in ("_instantgs", "instantgs_cuda_context", "instantgs_image_loader"):
        pyd = root / f"igs/{name}.cp312-win_amd64.pyd"
        require(Path(sys.modules[name].__file__).resolve() == pyd, f"Unexpected extension: {name}")
        artifacts[pyd.relative_to(root).as_posix()] = pyd
    report = {}
    for key, path in artifacts.items():
        with path.open("rb") as source:
            report[key] = {"size": path.stat().st_size, "sha256": hashlib.file_digest(source, "sha256").hexdigest()}
    weights = lock["downloads"]["weights"][0]
    require(all(report["vggtmu.pt"][k] == weights[k] for k in ("size", "sha256")), "VGGT-Mu weights mismatch")
    print(json.dumps({"python": sys.version.split()[0], "distributions": packages, "artifacts": report,
                      "cudaInitialized": torch.cuda.is_initialized(), "runtimeArchitectures":runtime_arches}, indent=2))


if __name__ == "__main__":
    main()
