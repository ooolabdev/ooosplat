"""Build isolated Apple Silicon diagnostics without an application or training engines."""

import hashlib
import importlib.util
import os
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import tempfile
import zipfile


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
TARGET = "macos-aarch64"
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
    start = kit / "Run.command"
    source = (HERE / start.name).read_text(encoding="utf-8")
    if source.count("@MODEL_SHA@") != 2:
        raise ValueError("Launcher does not verify both model paths")
    start.write_text(source.replace("@MODEL_SHA@", lock["model"]["sha256"]), encoding="utf-8", newline="\n")
    start.chmod(0o755)
    subprocess.run(["/bin/zsh", "-n", start], check=True)


def archive(kit, output, lock, variant):
    lite = variant == "lite"
    target = output / variant
    target.mkdir()
    payload = target / f"OOOSplat-Metal-arm64-{variant}.zip"
    folder = payload.stem
    # Each variant gets its own inventory. The lightweight kit reconstructs
    # the one omitted file using a verified copy, never a link or a download.
    files = {p.relative_to(kit): p for p in kit.rglob("*") if p.is_file()}
    if lite:
        files.pop(GRAPH)
    instructions = (
        "精简版：需要应用程序目录下的 OOOSplat 0.9.1 及相同校验值的模型。只读复制，不修改原程序。"
        if lite else "完整版：包含模型，不需要安装 OOOSplat。"
    )
    extras = {
        "使用说明.txt": f"""OOOSplat · Apple Silicon / macOS 15+

{instructions}
完整解压 ZIP，在可写目录双击 Run.command。无需联网、开发工具或个人素材。
这是独立的本机诊断程序，使用临时签名，未做 Apple 公证。如系统阻止，先核实来源，
按 macOS 提示仅允许本次打开；无需关闭系统安全设置。
执行期间请保持终端打开。结束后会在 Finder 中选中 Run-…/RESULT.json。
如需反馈，只需发送这一份报告。测试结果不会自动上传。
""".encode("utf-8")
    }
    if lite:
        extras["REUSE_MODEL"] = (lock["model"]["sha256"] + "\n").encode("ascii")
    sums = {p.as_posix(): inference.digest(src) for p, src in files.items()}
    sums.update({name: hashlib.sha256(raw).hexdigest() for name, raw in extras.items()})
    extras["SHA256SUMS"] = "".join(f"{sums[k]}  {k}\n" for k in sorted(sums)).encode("utf-8")
    with zipfile.ZipFile(payload, "x", compression=zipfile.ZIP_DEFLATED, compresslevel=5) as out:
        for name, data in extras.items():
            out.writestr(f"{folder}/{name}", data)
        for path, src in sorted(files.items()):
            out.write(src, f"{folder}/{path.as_posix()}")
    # Test the actual user archive, including executable permissions and
    # signatures. No GPU results are inferred from a hosted runner.
    with tempfile.TemporaryDirectory(dir=kit.parent) as unpack:
        subprocess.run(["ditto", "-x", "-k", payload, unpack], check=True)
        extracted = Path(unpack) / folder
        subprocess.run(["shasum", "-a", "256", "--quiet", "-c", "SHA256SUMS"], cwd=extracted, check=True)
        if lite:
            dest = extracted / GRAPH
            if dest.exists():
                raise ValueError("Standalone model leaked into the compact archive")
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(kit / GRAPH, dest)
        inference.verify_pack(extracted / "bundle", lock, TARGET, native_webgpu_candidate=True)
        if not os.access(extracted / "Run.command", os.X_OK) or not os.access(extracted / "metal_check", os.X_OK):
            raise ValueError("Launcher is not executable after extraction")
        for path in [extracted / "metal_check", *(extracted / "bundle/runtime").iterdir()]:
            subprocess.run(["codesign", "--verify", "--strict", path], check=True)
        subprocess.run([extracted / "bundle/runtime" / inference.WORKER, "--help"], check=True)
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
