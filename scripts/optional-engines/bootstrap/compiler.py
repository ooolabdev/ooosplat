"""Use an existing MSVC installation. No persistent changes to the caller's environment."""
import os
import subprocess
from pathlib import Path

# Build native images even on build machines with no visible GPU. InstantGS
# uses warp reductions that first appeared on Ampere; do not target Turing.
from architectures import SFM_ARCHES, TRAIN_ARCHES


def cuda_images(architectures):
    for arch in architectures:
        sm = arch.replace(".", "")
        yield f"-gencode=arch=compute_{sm},code=sm_{sm}"


def isolated_env(root):
    env = {k: os.environ[k] for k in (
        "SYSTEMROOT", "WINDIR", "COMSPEC", "SYSTEMDRIVE", "PATHEXT", "PROCESSOR_ARCHITECTURE",
        "PROGRAMFILES", "PROGRAMFILES(X86)", "PROGRAMW6432", "PROGRAMDATA", "OS"
    ) if k in os.environ}
    windows = Path(env["SYSTEMROOT"])
    cache = root / "cache"
    temp = root / "tmp"
    for path in (cache, temp, cache / "profile", cache / "local", cache / "roaming"):
        path.mkdir(exist_ok=True)
    env.update(
        PATH=os.pathsep.join(map(str, (windows / "System32", windows))),
        TEMP=str(temp), TMP=str(temp), TMPDIR=str(temp),
        HOME=str(cache / "profile"), USERPROFILE=str(cache / "profile"),
        LOCALAPPDATA=str(cache / "local"), APPDATA=str(cache / "roaming"),
        TORCH_HOME=str(cache / "torch"), CUDA_CACHE_PATH=str(cache / "cuda"),
        XDG_CACHE_HOME=str(cache), PIP_CACHE_DIR=str(cache / "pip"),
        PYTHONDONTWRITEBYTECODE="1", PYTHONNOUSERSITE="1",
        OMP_NUM_THREADS="1", OPENBLAS_NUM_THREADS="1", MKL_NUM_THREADS="1",
    )
    return env


def compiler_env(root, vs_root, jobs):
    env = isolated_env(root)
    vcvars = vs_root / "VC/Auxiliary/Build/vcvars64.bat"
    if not vcvars.is_file():
        raise FileNotFoundError(vcvars)
    env.update(OOO_VCVARS=str(vcvars), VSCMD_SKIP_SENDTELEMETRY="1", VSLANG="1033",
               VSCMD_SKIP_CHECK_RESOURCES="1", NUMBER_OF_PROCESSORS=str(jobs))
    # /u outputs the Unicode "set" listing. /d disables cmd AutoRun.
    shell = Path(env["SYSTEMROOT"]) / "System32/cmd.exe"
    setup = f'"{shell}" /d /u /s /c "call "%OOO_VCVARS%" -vcvars_ver=14.44 >nul && set"'
    output = subprocess.check_output(setup, cwd=root, env=env, encoding="utf-16-le")
    for line in output.splitlines():
        key, _, value = line.partition("=")
        if key:
            env[key.upper()] = value
    if not env.get("VCTOOLSVERSION", "").startswith("14.44.") or env.get("VSCMD_ARG_TGT_ARCH") != "x64":
        raise RuntimeError("MSVC 14.44 x64 environment is required")
    cuda = root / "cuda"
    ninja = root / "tools/ninja-1.13.0.data/scripts"
    env.update(
        CUDA_HOME=str(cuda), CUDA_PATH=str(cuda), INSTANTGS_WIN_DEPS=str(root / "deps"),
        PATH=os.pathsep.join((str(ninja), str(cuda / "bin"), env["PATH"])),
        MAX_JOBS=str(jobs), TORCH_CUDA_ARCH_LIST=";".join(TRAIN_ARCHES), DISTUTILS_USE_SDK="1", MSSDK="1",
    )
    print(f"MSVC {env['VCTOOLSVERSION']} x64, max {jobs} jobs", flush=True)
    subprocess.run([cuda / "bin/nvcc.exe", "--version"], cwd=root, env=env, check=True)
    subprocess.run([ninja / "ninja.exe", "--version"], cwd=root, env=env, check=True)
    return env


def build(root, env, target):
    build_dir = root / "build"
    build_dir.mkdir(exist_ok=True)
    if target == "fs":
        src = root / "fs/csrc"
        # The pinned static CUDA runtime requests LIBCMT. Match its CRT in
        # every translation unit; no CRT-owned objects cross this C ABI.
        cmd = [
            root / "cuda/bin/nvcc.exe", "-O3", "-std=c++17", "--use_fast_math", *cuda_images(SFM_ARCHES),
            "--cudart=static", "-diag-suppress", "177", "-Xcompiler", "/O2,/utf-8,/MT,/DNOMINMAX,/D_USE_MATH_DEFINES",
            "--shared", *(src / s for s in ("ba.cu", "dense.cu", "match.cu", "sift.cu", "twoview.cu", "ra.cpp")),
            "-o", root / "fs/flashsfm/flashsfm.dll",
        ]
        cwd = build_dir
    elif target == "igs":
        cmd = [
            root / "build-python/python.exe", "-I", "-B", "setup.py", "build_ext", "--inplace",
            "--build-temp", build_dir / "obj", "--build-lib", build_dir / "lib",
        ]
        cwd = root / "igs"
    else:
        raise ValueError(target)
    log = build_dir / f"{target}.log"
    print(f"Building {target} -> {log}", flush=True)
    with log.open("wb") as stream:
        subprocess.run(cmd, env=env, cwd=cwd, stdout=stream, stderr=subprocess.STDOUT, check=True)
    print(f"Built {target}", flush=True)
