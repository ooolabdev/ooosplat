"""Prepare and check the three pinned Windows x64 optional engine build inputs."""
import argparse
import os
import subprocess
import sys
from pathlib import Path

# Allow "-I -B -S" without enabling site-packages or the working directory.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from compiler import build, compiler_env, isolated_env
from fetch import verify
from prepare import HERE, LOCK, acquire, prepare


def check_runtime(root):
    runtime = root / "runtime"
    for name in ("runtime/LICENSE.txt", "fs/LICENSE", "fs/NOTICE", "igs/LICENSE", "mu/LICENSE"):
        if not (root / name).stat().st_size:
            raise ValueError(f"Missing upstream notice: {name}")
    for package, entries in LOCK["local"].items():
        for name, digest in entries.items():
            if name.startswith("Library/bin/"):
                verify(runtime / Path(name).name, digest)
            if name.startswith("info/licenses/"):
                verify(runtime / "licenses" / package / Path(name).name, digest)
    env = isolated_env(root)
    shell = Path(env["SYSTEMROOT"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
    script = """
    $ErrorActionPreference = 'Stop'
    foreach ($file in @('python.exe','python312.dll')) {
        $sig = Get-AuthenticodeSignature -LiteralPath (Join-Path $env:OOO_RUNTIME $file)
        if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Subject -notmatch '^CN=Python Software Foundation,') {
            throw "Invalid PSF Authenticode signature on $file"
        }
    }
    """
    subprocess.run([shell, "-NoProfile", "-NonInteractive", "-Command", script],
                   cwd=root / "tmp", env=dict(env, OOO_RUNTIME=str(runtime)), check=True)


def check_imports(root):
    subprocess.run([root / "runtime/python.exe", "-I", "-S", "-B", "-X", "utf8",
                    HERE / "check_imports.py", root],
                   env=isolated_env(root), cwd=root / "tmp", check=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("fetch", "build", "verify"))
    parser.add_argument("--work", type=Path, required=True, help="Private working directory")
    parser.add_argument("--packages", type=Path, help="Read-only root of the three extracted local packages")
    parser.add_argument("--vs-root", type=Path, help="Existing MSVC Build Tools 14.44 installation")
    parser.add_argument("--jobs", type=int, choices=(1, 2), default=2)
    parser.add_argument("--offline", type=Path, metavar="DOWNLOADS",
                        help="Read only complete locked inputs in this directory, never download")
    args = parser.parse_args()
    if os.name != "nt" or sys.version_info < (3, 11):
        parser.error("Requires Windows and Python 3.11 or later on the build machine")
    if args.command == "build" and (not args.vs_root or not args.packages):
        parser.error("Build requires --packages and --vs-root")
    if args.command == "verify" and args.offline:
        parser.error("Verify only checks existing outputs and never acquires inputs")

    root = args.work.resolve()
    if args.command != "verify":
        root.mkdir(parents=True, exist_ok=True)
    if args.command == "build":
        for name in ("build", "build-python", "runtime", "py", "extra", "fs", "igs", "mu",
                     "vggtmu.pt", "tools", "deps", "cuda"):
            if os.path.lexists(root / name):
                raise FileExistsError(f"Existing output: {root / name}. Use a new --work and reuse --offline.")
    for name in ("tmp", "cache", "downloads"):
        if (root / name).resolve() != root / name:
            raise ValueError(f"Redirected work directory: {name}")
    private = isolated_env(root)
    for key in ("TEMP", "TMP", "TMPDIR", "PIP_CACHE_DIR", "XDG_CACHE_HOME"):
        os.environ[key] = private[key]
    if args.command == "verify":
        check_runtime(root)
        check_imports(root)
        return

    downloads = args.offline.resolve(strict=True) if args.offline else root / "downloads"
    files = acquire(downloads, args.offline is not None)
    if args.command == "fetch":
        print(f"Verified {sum(map(len, files.values()))} files: {downloads}")
        return
    prepare(root, files, args.packages.resolve(strict=True))
    check_runtime(root)
    env = compiler_env(root, args.vs_root.resolve(strict=True), args.jobs)
    for target in ("fs", "igs"):
        build(root, env, target)
    check_imports(root)


if __name__ == "__main__":
    main()
