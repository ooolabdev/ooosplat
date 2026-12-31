"""Verify OOOSplat offline packages or prepare a new seven-file folder. No network or uploads."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import sys
import tempfile

import ooc
import pack
import pack_models


BUILTIN_INDEX = Path(__file__).absolute().parents[2] / "config/optional-engines.json"
GUIDE = "安装说明.txt"
ENGINES = {f"{name}.ooc" for name in pack.VERSIONS}
MODELS = {f"{name}.ooc" for name in pack_models.IDS}
PACKAGES = ENGINES | MODELS


def builtin_index():
    """Never take pins from the package directory, the environment or a share."""
    versions = {**pack.VERSIONS, **{key: spec["version"] for key, spec in pack_models.models().items()}}
    rows = []
    for path, expected in ((BUILTIN_INDEX, ENGINES), (pack_models.INDEX, MODELS)):
        pins = ooc.read_json(path)
        if (not isinstance(pins, list) or len(pins) != len(expected)
                or any(not isinstance(p, dict) or f"{p.get('id')}.ooc" not in expected for p in pins)):
            raise ValueError("Incomplete built-in component index")
        rows.extend(pins)
    index = {}
    for row in rows:
        if (not isinstance(row, dict)
                or set(row) != {"id", "version", "bytes", "installedBytes", "sha256", "indexSha256", "payloadSha256", "url"}
                or not isinstance(row["id"], str) or row["id"] not in versions or row["id"] in index
                or row["version"] != versions[row["id"]] or row["url"] != ""
                or any(type(row[key]) is not int or not 0 < row[key] < 2**64 for key in ("bytes", "installedBytes"))):
            raise ValueError("Invalid or duplicate offline component in the built-in index")
        for key in ("sha256", "indexSha256", "payloadSha256"):
            if not isinstance(row[key], str) or not ooc.is_digest(row[key].lower()):
                raise ValueError(f"Invalid built-in {key}")
            row[key] = row[key].lower()
        index[row["id"]] = row
    return index


def catalog_id(index):
    lines = "".join(f"{name}:{index[name]['sha256'].lower()}\n" for name in sorted(index))
    return hashlib.sha256(lines.encode("utf-8")).hexdigest()


def manifest_fragment(catalog, quark, code=None):
    if not ooc.is_digest(catalog):
        raise ValueError("Invalid catalogId")
    if not isinstance(quark, str) or not re.fullmatch(r"https://pan\.quark\.cn/s/[A-Za-z0-9]{1,128}", quark):
        raise ValueError("Expected a public https://pan.quark.cn/s/<ID> URL without parameters")
    if code is not None and (not isinstance(code, str) or not re.fullmatch("[A-Za-z0-9]{1,16}", code)):
        raise ValueError("Expected a public extraction code of 1-16 ASCII letters or digits")
    return {"componentDownloads": {pack.PLATFORM: {catalog: {"quark": quark, "quarkCode": code}}}}


def instructions(catalog):
    text = f"""OOOSplat {pack.APP_VERSION} · Windows x64 · 可选组件离线安装

1. 将所需的 .ooc 文件下载到同一文件夹，保留文件名，无需解压。
   智能抠图用 sam.ooc，目标识别用 dino.ooc。按文字选取目标需要两者，不需要 GPU 运行库。
   首次安装扩展引擎请同时下载 gpu-runtime.ooc，三个引擎共用这一份运行库。
   相机重建用 flashsfm.ooc（FlashSfM）或 vggt-mu.ooc（VGGT-μ + COLMAP）。
   模型训练用 instantgs.ooc（InstantGS）。
   扩展引擎需要受支持的 NVIDIA 显卡、至少 8 GiB 显存和 616.92 或更高版本驱动。请先在组件管理中查看兼容性。
   若提示「可更新」，只需导入对应的新版引擎包，已安装的兼容运行库可复用。
2. 打开「设置 → 组件管理 → 智能抠图 / 目标识别 / 相机重建 / 模型训练 → 批量导入」，选择上述文件夹。
   单个 AI 模型点「+ 添加 → 导入离线包」，单个扩展引擎点「导入离线包」，再选择同一文件夹。
3. 按提示确认安装。若校验失败，请重新下载与本版匹配的原始文件。

OOOSplat {pack.APP_VERSION} · Windows x64 · Offline installation of optional components

1. Download the .ooc files you need into one folder. Keep the original names and do not unzip them.
   For segmentation use sam.ooc. For text prompts add dino.ooc. Neither model requires the GPU runtime.
   Include gpu-runtime.ooc on first engine install. All three engines share this runtime.
   For camera reconstruction, choose flashsfm.ooc (FlashSfM) or vggt-mu.ooc (VGGT-μ + COLMAP).
   For training, choose instantgs.ooc (InstantGS).
   Engines need a supported NVIDIA GPU, at least 8 GiB of VRAM and driver 616.92 or later. Check compatibility in Components first.
   When an update is offered, import only the new engine file. An installed compatible runtime is reused.
2. Open Settings → Components → Segmentation / Object detection / Camera reconstruction / Training → Batch import and select that folder.
   For one AI model use Add → Import offline. For one engine use Import offline. Select the same folder.
3. Confirm the installation. If verification fails, download the original files for this version again.

目录标识 / Catalog ID   {catalog}
"""
    return text.replace("\n", "\r\n").encode("utf-8")


def distribution_issues(component, entries, notice):
    if component in pack_models.IDS:
        pack_models.verify_members(pack_models.models()[component], entries)
        return
    yield from pack.license_issues(component, entries)
    if not notice:
        yield "missing or empty NOTICE.txt"
    elif b"local build only" in notice.lower():
        yield "NOTICE.txt marks this package Local build only"
    elif notice != pack.distribution_notice(component, entries):
        yield "NOTICE.txt does not match the distribution build and payload file table"


def check_layout(source, guide, require_guide, expected=PACKAGES):
    files = set()
    for path in source.iterdir():
        ooc.inspect_path(path)
        files.add(path.name)
    if {name for name in files if name.lower().endswith(".ooc")} != expected:
        raise ValueError("Expected exactly " + ", ".join(sorted(expected)))
    if expected != PACKAGES:
        return  # Split inputs may include an older guide. It is never exported.
    if require_guide or GUIDE in files:
        if files != PACKAGES | {GUIDE}:
            raise ValueError("An exported folder must contain only six packages and the installation guide")
        with ooc.open_source(source / GUIDE) as handle:
            if handle.read(len(guide) + 1) != guide:
                raise ValueError(f"{GUIDE} does not match this version and catalog")


def verify_packages(sources, index):
    problems = []
    for name, pin in index.items():
        try:
            entries, notice = ooc.verify_archive(sources[name] / f"{name}.ooc", pin)
            problems.extend(f"{name}: {issue}" for issue in distribution_issues(name, entries, notice))
        except (OSError, ValueError) as error:
            problems.append(f"{name}: {error}")
    if problems:
        raise ValueError("\n".join(problems))


def _copy_verified(sources, output, index, guide):
    with tempfile.TemporaryDirectory(prefix=".ooc-export-", dir=output.parent) as temporary:
        staging = Path(temporary)
        for name, pin in index.items():
            filename = f"{name}.ooc"
            with (staging / filename).open("xb") as target:
                actual = ooc.copy_and_hash(sources[name] / filename, target)
            if actual != (pin["bytes"], pin["sha256"]):
                raise ValueError(f"{filename} changed while copying")
        with (staging / GUIDE).open("xb") as target:
            target.write(guide)
        check_layout(staging, guide, require_guide=True)
        for name, pin in index.items():
            if ooc.copy_and_hash(staging / f"{name}.ooc") != (pin["bytes"], pin["sha256"]):
                raise ValueError(f"Exported {name}.ooc failed read-back verification")
        staging.rename(ooc.local_path(output, new=True))


def run(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--source", type=Path, required=True, help="Local package folder or seven-file export")
    parser.add_argument("--models", type=Path, help="Separate directory for sam.ooc and dino.ooc")
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--check", action="store_true", help="Read-only verification (default)")
    action.add_argument("--check-export", action="store_true", help="Also require the exact seven-file layout")
    action.add_argument("--out", type=Path, help="New folder under an existing parent, outside the source")
    parser.add_argument("--quark", help="Public Quark share URL for the update manifest, never opened")
    parser.add_argument("--quark-code", help="Optional public extraction code, never an account password")
    args = parser.parse_args(argv)
    if args.quark is None and args.quark_code is not None:
        raise ValueError("--quark-code requires --quark")
    index = builtin_index()
    catalog = catalog_id(index)
    result = (manifest_fragment(catalog, args.quark, args.quark_code) if args.quark is not None
              else {"catalogId": catalog, "packages": sorted(PACKAGES)})
    source = ooc.local_path(args.source)
    models = ooc.local_path(args.models) if args.models else source
    if args.models and (args.check_export or args.quark):
        raise ValueError("Check or share a single complete export, not split inputs")
    sources = {key: models if key in pack_models.IDS else source for key in index}
    output = ooc.local_path(args.out, new=True) if args.out else None
    if output:
        ooc.validate_path(output.name)
        if output.is_relative_to(source) or output.is_relative_to(models):
            raise ValueError("Export outside the source folder")
    guide = instructions(catalog)
    if args.models:
        check_layout(source, guide, False, ENGINES)
        check_layout(models, guide, False, MODELS)
    else:
        check_layout(source, guide, require_guide=args.check_export)
    verify_packages(sources, index)
    if output:
        _copy_verified(sources, output, index, guide)
    return result


if __name__ == "__main__":
    try:
        print(json.dumps(run(), indent=2))
    except (OSError, ValueError) as error:
        sys.exit(f"distribute: {error}")
