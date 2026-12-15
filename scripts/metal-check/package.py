"""Build isolated Apple Silicon diagnostics without an application or training engines."""

import importlib.util
import os
from pathlib import Path, PurePosixPath
import plistlib
import shutil
import subprocess
import tempfile
import zipfile


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
TARGET = "macos-aarch64"
APP = "OOOSplat Metal Check.app"
LAUNCHER = "OOOSplatMetalCheck"
GRAPH = Path("bundle/models/moge2-vitb-normal/model.onnx")
RELEASE = ROOT / "src-tauri/target/release"
SPEC = importlib.util.spec_from_file_location("inference_bundle", HERE.parent / "inference-bundle.py")
inference = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(inference)


def prepare(kit, lock):
    bundle = kit / "bundle"
    native = bundle / "runtime"
    notices = bundle / "licenses"
    native.mkdir(parents=True)
    notices.mkdir()
    (kit / GRAPH).parent.mkdir(parents=True)
    archives, model, provenance = inference.fetch_resources(lock, TARGET, None)
    shutil.copyfile(model, kit / GRAPH)
    for name, source in provenance.items():
        shutil.copyfile(source, notices / name)
    policy = inference.native_policy(TARGET, True)
    for role, archive in archives.items():
        with zipfile.ZipFile(archive) as wheel:
            for member in policy[role]:
                inference.extract_member(wheel, member, native / PurePosixPath(member).name)
            for member, name in inference.WHEEL_LICENSES[role].items():
                inference.extract_member(wheel, member, notices / name)
    shutil.copy2(RELEASE / inference.WORKER, native / inference.WORKER)
    for path in native.iterdir():
        path.chmod(0o755)
    inference.prepare_macos_native(native)
    inference.write_pack_metadata(bundle, lock, TARGET, native_webgpu_candidate=True)
    inference.verify_pack(bundle, lock, TARGET, native_webgpu_candidate=True)

    # Check the driver's system dependencies and signature independently of the worker.
    with tempfile.TemporaryDirectory(dir=kit.parent) as staging:
        driver = Path(staging) / "metal_check"
        shutil.copy2(RELEASE / "examples/metal_check", driver)
        inference.prepare_macos_native(driver.parent)
        shutil.copy2(driver, kit / driver.name)
    for name in ("LICENSE", "NOTICE", "TRADEMARK_POLICY.md", "licenses/THIRD_PARTY_NOTICES.txt"):
        (kit / name).parent.mkdir(exist_ok=True)
        shutil.copyfile(ROOT / name, kit / name)
    shutil.copyfile(ROOT / "assets/screenshots/gaussian-preview.png", kit / "sample.png")
    shutil.copyfile(ROOT / "src-tauri/icons/icon.icns", kit / "MetalCheck.icns")
    subprocess.run([
        "xcrun", "swiftc", "-O", "-swift-version", "5", "-target", "arm64-apple-macosx15.0",
        "-framework", "AppKit", HERE / "Launcher.swift", "-o", kit / LAUNCHER,
    ], check=True)


def physical(path):
    if path.name == LAUNCHER:
        return Path("MacOS") / path.name
    if path == Path("metal_check") or path == Path("bundle/runtime") / inference.WORKER:
        return Path("Helpers") / path.name
    if path.parent == Path("bundle/runtime"):
        if path.suffix != ".dylib":
            raise ValueError("Unexpected native resource")
        return Path("Frameworks") / path.name
    return Path("Resources") / path


def assemble(contents, lock, lite, files):
    for relative, src in files.items():
        path = contents / physical(relative)
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("xb") as stream, src.open("rb") as source:
            shutil.copyfileobj(source, stream)
        path.chmod(0o644 if physical(relative).parts[0] == "Resources" else 0o755)
    info = {
        "CFBundleIdentifier": "dev.ooolab.ooosplat.metalcheck",
        "CFBundleExecutable": LAUNCHER,
        "CFBundleIconFile": "MetalCheck.icns",
        "CFBundleName": APP.removesuffix(".app"),
        "CFBundlePackageType": "APPL",
        "CFBundleVersion": "2",
        "CFBundleShortVersionString": "2.0",
        "LSMinimumSystemVersion": "15.0",
        "NSHighResolutionCapable": True,
    }
    (contents / "Info.plist").write_bytes(plistlib.dumps(info))
    resources = contents / "Resources"
    if lite:
        (resources / "REUSE_MODEL").write_bytes((lock["model"]["sha256"] + "\n").encode("ascii"))
        instructions = "精简版：只读使用应用程序目录下 OOOSplat 0.9.1 已安装、校验一致的模型。"
    else:
        instructions = "完整版：内置模型，无需安装 OOOSplat。"
    (resources / "使用说明.txt").write_text(
        f"""OOOSplat Metal Check 2 · Apple Silicon / macOS 15+
{instructions}
解压后双击应用，无需命令行或个人素材。此测试包使用临时签名，未做 Apple 公证。
只打开可信来源的测试包，不要关闭系统安全防护。
测试结束后 Finder 会选中 RESULT.json。报告只保存在本机，不会自动上传。
""", encoding="utf-8", newline="\n",
    )
    sums = {p.relative_to(resources).as_posix(): inference.digest(p)
            for p in resources.rglob("*") if p.is_file()}
    (resources / "SHA256SUMS").write_text(
        "".join(f"{sums[k]}  {k}\n" for k in sorted(sums)), encoding="utf-8", newline="\n",
    )
    # The code in Helpers and Frameworks was individually signed *before*
    # recording its identity. Seal the outer app last, never re-sign recursively.
    subprocess.run(["codesign", "--force", "--sign", "-", "--timestamp=none", contents.parent], check=True)
    subprocess.run(["codesign", "--verify", "--deep", "--strict", contents.parent], check=True)


def archive(kit, output, lock, variant):
    lite = variant == "lite"
    target = output / variant
    target.mkdir()
    payload = target / f"OOOSplat-Metal-v2-arm64-{variant}.zip"
    files = {p.relative_to(kit): p for p in kit.rglob("*") if p.is_file()}
    if lite:
        files.pop(GRAPH)
    with tempfile.TemporaryDirectory(dir=kit.parent) as tmp:
        app = Path(tmp) / APP
        assemble(app / "Contents", lock, lite, files)
        with zipfile.ZipFile(payload, "x", compression=zipfile.ZIP_DEFLATED, compresslevel=5) as out:
            for path in sorted(app.rglob("*")):
                if path.is_file():
                    out.write(path, path.relative_to(tmp).as_posix())
    with tempfile.TemporaryDirectory(dir=kit.parent) as tmp:
        subprocess.run(["ditto", "-x", "-k", payload, tmp], check=True)
        app = Path(tmp) / APP
        contents = app / "Contents"
        subprocess.run(["codesign", "--verify", "--strict", "--deep", app], check=True)
        subprocess.run(["shasum", "-a", "256", "--quiet", "-c", "SHA256SUMS"],
                       cwd=contents / "Resources", check=True)
        # The launcher is sealed independently per variant. Everything else
        # must match the already verified input, including signed code bytes.
        for relative, src in files.items():
            dest = contents / physical(relative)
            if relative.name != LAUNCHER and inference.digest(src) != inference.digest(dest):
                raise ValueError("An archived resource changed")
            if physical(relative).parts[0] != "Resources":
                if not os.access(dest, os.X_OK):
                    raise ValueError("Missing executable bit")
                if relative.name != LAUNCHER:  # main executable verified as part of the app
                    subprocess.run(["codesign", "--verify", "--strict", dest], check=True)
        subprocess.run([contents / "Helpers" / inference.WORKER, "--help"], check=True)
    signature = inference.digest(payload)
    (target / "SHA256SUMS").write_text(f"{signature}  {payload.name}\n", encoding="ascii")
    print(f"{payload.name}: {payload.stat().st_size} bytes, SHA-256 {signature}", flush=True)


def main():
    if inference.host_platform() != TARGET:
        raise RuntimeError("Build this kit on an Apple Silicon Mac")
    lock = inference.load_lock()
    output = ROOT / ".cache/metal-check/dist"
    output.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        kit = Path(tmp) / "kit"
        prepare(kit, lock)
        for variant in ("lite", "full"):
            archive(kit, output, lock, variant)


if __name__ == "__main__":
    main()
