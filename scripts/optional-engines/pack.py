"""Pack the prebuilt Phase 01 Windows x64 environment. Never install or run it."""

import argparse
from email.parser import BytesHeaderParser
import hashlib
import json
import mmap
import os
from pathlib import Path
import re
import stat
import struct
import sys
import tempfile

from bootstrap.architectures import SFM_ARCHES, TRAIN_ARCHES, verify_images
from ooc import Archive, inspect_path, local_path, open_source, table_bytes, validate_url


APP_VERSION = "0.9.3"
PLATFORM = "windows-x86_64"
LOCAL_ONLY = "Local build only. Not for distribution."
CUDA_LICENSE = "licenses/CUDA-LICENSE.txt"
CUDA_BYTES = 63021
CUDA_SHA256 = "e2c71babfd18a8e69542dd7e9ca018f9caa438094001a58e6bc4d8c999bf0d07"
DINO_LICENSE = "licenses/DINOv3-LICENSE.md"
DINO_BYTES = 7503
DINO_SHA256 = "25d122eb8f5b880fd23c736fb6ea8018ee45c12237e00b8a86d14c653904999e"
CODEC_LICENSES = (("jpeg", "README"), ("libdeflate", "COPYING"))
VERSIONS = {
    "gpu-runtime": "2.8.0-cu128.1",
    "flashsfm": "0.1.0-cba6ac9.2",
    "instantgs": "0.1.0-ead9118.2",
    "vggt-mu": "1.0.0-2d751cf",
}
# 0.9.3 shipping file sets, independent of compiler timestamps, compressed bytes
# and supplemental license texts. Local builds can still stage a new layout.
DISTRIBUTION_LAYOUT = {
    "gpu-runtime": "35c8ec6e1a9307e3a653d6e2c6887916a65ea77f361950cbd8c5fc23d4b61b38",
    "flashsfm": "a73ac58355aa13b03a921deaa9d88840b063ea4b5e93ff6bfae30ca19d741ded",
    "instantgs": "55b009bec245797b69a6688faa3bfefa6b2392a48449578726cb5d566e24e18d",
    "vggt-mu": "419c294af8e3dfd6e8860fc4a6c13b852210ee3cf47491d321f21a707654b1aa",
}
UPSTREAM = {
    "flashsfm": ("fs", "harryzhangzhx/FlashSfM", "cba6ac9016b56f273c51f4eaab8b4b1fc24d1599"),
    "instantgs": ("igs", "WGooold/InstantGS", "ead91185e9b14745abd3ee2ef44e6db0fc31f00d"),
    "vggt-mu": ("mu", "davnords/VGGT-Mu", "2d751cfeae4b48b42579ab63f0b91a3092c46676"),
}
WEIGHT_SHA256 = "aa0c5fdbb8120c07e725ad167927265d7b929b2f69810d1ee22c59763094b709"
WEIGHT_BYTES = 483636107
PTH = b"python312.zip\n.\n../py\n../extra\n"
# VS_FIXEDFILEINFO signature, structure version and file version of the PSF 3.12.7 x64 embed build.
# This catches mixed binaries without loading them. It is not a signature or provenance check.
PYTHON_VERSION_MARKER = struct.pack("<IIII", 0xFEEF04BD, 0x10000, (3 << 16) | 12, (7150 << 16) | 1013)
INSTANTGS_EXTENSIONS = {
    "_instantgs.cp312-win_amd64.pyd",
    "instantgs_cuda_context.cp312-win_amd64.pyd",
    "instantgs_image_loader.cp312-win_amd64.pyd",
}

# Distribution name -> (pinned version, import root). Never traverse site-packages wholesale.
DEPENDENCIES = {
    "torch": ("2.8.0+cu128", "torch"),
    "simplejpeg": ("1.10.1", "simplejpeg"),
    "pycolmap": ("4.2.1", "pycolmap"),
    "numpy": ("2.2.6", "numpy"),
    "typing-extensions": ("4.15.0", "typing_extensions.py"),
    "sympy": ("1.14.0", "sympy"),
    "scipy": ("1.15.3", "scipy"),
    "opencv-python-headless": ("4.12.0.88", "cv2"),
    "pillow": ("10.4.0", "PIL"),
    "mpmath": ("1.3.0", "mpmath"),
    "filelock": ("3.16.1", "filelock"),
    "networkx": ("3.4.2", "networkx"),
    "jinja2": ("3.1.6", "jinja2"),
    "markupsafe": ("3.0.2", "markupsafe"),
    "fsspec": ("2025.3.0", "fsspec"),
    "tqdm": ("4.67.1", "tqdm"),
}
LOAD_ORDERS = {
    f".load-order-{spelling}-{version}".lower()
    for name, (version, _) in DEPENDENCIES.items()
    for spelling in (name, name.replace("-", "_"))
}
PYTHON_FILES = {
    "python.exe", "python312.dll", "python3.dll", "python312.zip",
    "libcrypto-3.dll", "libssl-3.dll", "libffi-8.dll", "sqlite3.dll",
    "pyexpat.pyd", "select.pyd", "unicodedata.pyd", "winsound.pyd",
    "_asyncio.pyd", "_bz2.pyd", "_ctypes.pyd", "_decimal.pyd", "_elementtree.pyd",
    "_hashlib.pyd", "_lzma.pyd", "_multiprocessing.pyd", "_overlapped.pyd", "_queue.pyd",
    "_socket.pyd", "_sqlite3.pyd", "_ssl.pyd", "_uuid.pyd", "_wmi.pyd", "_zoneinfo.pyd",
}
PRIVATE_DLLS = {
    "libjpeg.dll", "deflate.dll", "vcruntime140.dll", "vcruntime140_1.dll",
    "vcruntime140_threads.dll", "msvcp140.dll", "msvcp140_1.dll", "msvcp140_2.dll",
    "msvcp140_atomic_wait.dll", "msvcp140_codecvt_ids.dll", "concrt140.dll",
}
SKIP_DIRS = {
    "__pycache__", "build", "dist", "include", "headers", "test", "tests", "examples",
    "demo", "demos", "docs", "tools", "scripts", "node_modules", "venv", "cache",
}
TEXT = {"", ".txt", ".md", ".rst", ".rtf", ".mit", ".apache", ".bsd"}
NOTICE = re.compile(r"(?:^|[-_. ])(?:licen[cs]es?|copying|copyright|notices?|third[-_ ]?party(?:notices?)?|authors)(?:[-_. ]|$)", re.I)
LICENSE = re.compile(r"^(licen[cs]e|copying)\b", re.I)


def children(folder):
    for path in sorted(folder.iterdir(), key=lambda p: p.name):
        yield path, stat.S_ISDIR(inspect_path(path).st_mode)


def walk(folder):
    for path, directory in children(folder):
        if directory:
            if not path.name.startswith(".") and path.name.lower() not in SKIP_DIRS:
                yield from walk(path)
        elif ((not path.name.startswith(".") or path.name.lower() in LOAD_ORDERS)
              and path.name != "setup.py" and not path.name.endswith("_test.py")):
            yield path


def is_notice(relative):
    return (relative.suffix.lower() in TEXT
            and (NOTICE.search(relative.name)
                 or any(p.lower() in ("licenses", "notices") for p in relative.parts[:-1])))


def check_binary(path):
    """Inspect only the PE signature and machine type. Never load a build input."""
    if path.suffix.lower() == ".pyd" and re.search(r"\.cp\d+", path.name, re.I):
        if not path.name.lower().endswith(".cp312-win_amd64.pyd"):
            raise ValueError(f"Expected a CPython 3.12 x64 extension: {path}")
    with open_source(path) as stream:
        header = stream.read(64)
        if len(header) == 64 and header[:2] == b"MZ":
            stream.seek(struct.unpack_from("<I", header, 60)[0])
            if stream.read(6) == b"PE\0\0\x64\x86":
                return
    raise ValueError(f"Expected a Windows x64 PE binary: {path}")


def add(bundle, name, path):
    if path.suffix.lower() in (".exe", ".dll", ".pyd"):
        check_binary(path)
    if name in ("upstream/flashsfm/flashsfm.dll", "upstream/_instantgs.cp312-win_amd64.pyd"):
        with open_source(path) as stream, mmap.mmap(stream.fileno(), 0, access=mmap.ACCESS_READ) as image:
            verify_images(image, SFM_ARCHES if name.endswith(".dll") else TRAIN_ARCHES)
    bundle.add(name, path)


def add_tree(bundle, prefix, folder, accept):
    for path in walk(folder):
        relative = path.relative_to(folder)
        if is_notice(relative) or accept(relative):
            add(bundle, f"{prefix}/{relative.as_posix()}", path)


def add_licenses(bundle, prefix, folder):
    found = False
    for path, directory in children(folder):
        if directory and path.name.lower() in ("licenses", "notices"):
            add_tree(bundle, f"{prefix}/{path.name}", path, lambda rel: rel.suffix.lower() in TEXT)
        elif not directory and is_notice(Path(path.name)):
            bundle.add(f"{prefix}/{path.name}", path)
            if LICENSE.match(path.name) and path.stat().st_size:
                found = True
    if not found:
        raise ValueError(f"Missing nonempty upstream LICENSE or COPYING in {folder}")


def canonical(name):
    return re.sub(r"[-_.]+", "-", name).lower()


def distribution(bundle, prefix, folder, name):
    metadata = folder / "METADATA"
    with open_source(metadata) as stream:
        headers = BytesHeaderParser().parse(stream)
    if canonical(headers.get("Name", "")) != name or headers.get("Version") != DEPENDENCIES[name][0]:
        raise ValueError(f"{metadata} must describe {name}=={DEPENDENCIES[name][0]}")
    target = f"{prefix}/{folder.name}"
    add_tree(bundle, target, folder,
             lambda rel: rel.as_posix() in ("METADATA", "WHEEL", "top_level.txt", "entry_points.txt"))
    if not any(member.startswith(target + "/") and LICENSE.match(path.name) and path.stat().st_size
               for member, path in bundle.files.items()):
        raise ValueError(f"Missing nonempty LICENSE, LICENCE or COPYING in {folder}")


def python_member(relative):
    if relative.name.lower() in LOAD_ORDERS:
        return True
    if relative.name.lower().startswith("opencv_videoio_ffmpeg"):
        return False
    return relative.suffix.lower() in (".py", ".pyd", ".dll", ".json", ".yaml", ".yml")


def add_dependencies(bundle, args):
    imports = {module: name for name, (_, module) in DEPENDENCIES.items()}
    auxiliaries = {"functorch", "torchgen"} | {name.replace("-", "_") + ".libs" for name in DEPENDENCIES}
    modules, metadata = {}, {}
    for prefix in ("py", "extra"):
        for source in getattr(args, prefix) or [args.source / prefix]:
            for path, directory in children(local_path(source)):
                root = path.name
                if directory and root.endswith(".dist-info"):
                    name = canonical(root.removesuffix(".dist-info").rsplit("-", 1)[0])
                    if name in DEPENDENCIES:
                        if name in metadata:
                            raise ValueError(f"Duplicate distribution {name}")
                        distribution(bundle, prefix, path, name)
                        metadata[name] = prefix
                elif root in imports or root.lower() in auxiliaries:
                    if root in modules:
                        raise ValueError(f"Duplicate module {root}")
                    modules[root] = prefix
                    if root == "typing_extensions.py" and not directory:
                        bundle.add(f"{prefix}/{root}", path)
                    elif directory and root != "typing_extensions.py":
                        add_tree(bundle, f"{prefix}/{root}", path, python_member)
                        # SciPy's array API imports numpy.testing, which in
                        # NumPy 2.2.6 needs this one module from the test tree.
                        if root == "numpy":
                            helper = "_core/tests/_natype.py"
                            add(bundle, f"{prefix}/numpy/{helper}", local_path(path / helper, directory=False))
                    else:
                        raise ValueError(f"Unexpected module layout {path}")
    for module, name in imports.items():
        if name not in metadata or modules.get(module) != metadata[name]:
            raise ValueError(f"Missing {module} and matching {name} metadata in the same import root")
        root = f"{modules[module]}/{module}"
        bundle.require(root if module.endswith(".py") else root + "/__init__.py")
        if module in ("torch", "simplejpeg", "pycolmap", "numpy", "scipy", "cv2", "PIL"):
            if not any(p.startswith(root + "/") and p.lower().endswith(".pyd") for p in bundle.files):
                raise ValueError(f"Missing precompiled extension in {root}")
    torch_dlls = ("torch_cpu", "torch_cuda", "torch_python", "c10", "c10_cuda", "cudart64_12")
    bundle.require(*(f"{modules['torch']}/torch/lib/{dll}.dll" for dll in torch_dlls))


def runtime(bundle, args):
    root = local_path(args.runtime or args.source / "runtime")
    add_licenses(bundle, "runtime", root)
    for codec, notice in CODEC_LICENSES:
        if not any(re.fullmatch(f"runtime/licenses/{codec}-[^/]+/{notice}", name) and path.stat().st_size
                   for name, path in bundle.files.items()):
            raise ValueError(f"Missing runtime/licenses/{codec}-<version>/{notice}")
    sources = [(root, PYTHON_FILES | PRIVATE_DLLS)]
    sources.extend((local_path(p), PRIVATE_DLLS) for p in args.dll_dir)
    for folder, allowed in sources:
        for path, directory in children(folder):
            if not directory and path.name.lower() in allowed:
                add(bundle, f"runtime/{path.name.lower()}", path)
    bundle.require(*(f"runtime/{name}" for name in ("python.exe", "python3.dll", "python312.dll", "python312.zip",
                                                   "libjpeg.dll", "deflate.dll")))
    for name in ("python.exe", "python3.dll", "python312.dll"):
        with open_source(bundle.files[f"runtime/{name}"]) as binary:
            with mmap.mmap(binary.fileno(), 0, access=mmap.ACCESS_READ) as image:
                if image.find(PYTHON_VERSION_MARKER) < 0:
                    raise ValueError(f"Expected PSF CPython 3.12.7 x64 version resource in {name}")
    bundle.add("runtime/python312._pth", PTH)
    add_dependencies(bundle, args)


def engine(bundle, args):
    component = bundle.component
    default = UPSTREAM[component][0]
    root = local_path(getattr(args, component.replace("-", "_")) or args.source / default)
    add_licenses(bundle, "upstream", root)
    add_tree(bundle, "adapter", local_path(args.adapter), lambda rel: rel.suffix == ".py")
    bundle.require("adapter/run.py", "adapter/ooo_ply.py")
    if component == "flashsfm":
        add_tree(bundle, "upstream/flashsfm", local_path(root / "flashsfm"),
                 lambda rel: rel.suffix == ".py" or rel.as_posix() == "flashsfm.dll")
        bundle.require(*(f"upstream/flashsfm/{name}" for name in
                         ("flashsfm.dll", "lib.py", "pipeline.py", "io.py", "export.py")))
    elif component == "instantgs":
        for path, directory in children(root):
            if directory and path.name in ("arguments", "scene", "utils"):
                add_tree(bundle, f"upstream/{path.name}", path, lambda rel: rel.suffix == ".py")
            elif directory and path.name in ("instantgs", "lpipsPyTorch"):
                add_tree(bundle, f"upstream/{path.name}", path, lambda rel: rel.as_posix() == "__init__.py")
            elif not directory and (path.name == "train.py" or path.name in INSTANTGS_EXTENSIONS):
                add(bundle, f"upstream/{path.name}", path)
        bundle.require("upstream/train.py", "upstream/instantgs/__init__.py", "upstream/lpipsPyTorch/__init__.py",
                       "upstream/arguments/__init__.py", "upstream/arguments/schedule.py", "upstream/scene/__init__.py",
                       "upstream/utils/image_utils.py", *(f"upstream/{name}" for name in INSTANTGS_EXTENSIONS))
    else:
        add_tree(bundle, "upstream/src", local_path(root / "src"),
                 lambda rel: rel.suffix in (".py", ".json", ".yaml", ".yml"))
        bundle.require("upstream/src/vggtmu/__init__.py", "upstream/src/vggtmu/benchmarks/sfm.py")
        weights = local_path(args.weights or args.source / "vggtmu.pt", directory=False)
        if weights.stat().st_size != WEIGHT_BYTES:
            raise ValueError("Unexpected vggtmu.pt size")
        bundle.add("weights/vggtmu.pt", weights, sha256=WEIGHT_SHA256)


def component_notes(component):
    if component == "gpu-runtime":
        return ["Target: Windows x64, CPython 3.12.7 embeddable, CUDA 12.8.",
                "Pinned distributions (see their METADATA and bundled license texts):",
                *(f"{name}=={version}" for name, (version, _) in DEPENDENCIES.items()),
                "Additional native libraries include JPEG and libdeflate. Review all runtime redistribution terms."]
    _, repository, commit = UPSTREAM[component]
    notices = [f"Target source: https://github.com/{repository}/tree/{commit}",
               f"Requires gpu-runtime {VERSIONS['gpu-runtime']} and a compatible NVIDIA driver."]
    if component == "flashsfm":
        notices.append("Windows port includes the Phase 01 MSVC export and DLL loader changes.")
    elif component == "instantgs":
        notices.append("Phase 01 headless training build. Viewer and LPIPS weights omitted. Use --skip_lpips.")
    else:
        notices += ["Weights: https://github.com/davnords/storage/releases/download/vggtmu-v1.0/vggtmu.pt",
                    f"SHA-256: {WEIGHT_SHA256}", "DINOv3 encoder weights have separate terms."]
    return notices


def notice_bytes(component, names, payload_digest=None):
    status = [LOCAL_ONLY] if payload_digest is None else [
        f"Offline distribution build for OOOSplat {APP_VERSION} ({PLATFORM}).",
        f"File table SHA-256 (excluding NOTICE.txt): {payload_digest}",
    ]
    if payload_digest and component == "gpu-runtime":
        status += ["For use with OOOSplat only. NVIDIA components are subject to their own terms.",
                   "CUDA: https://docs.nvidia.com/cuda/archive/12.8.1/eula/index.html",
                   "cuDNN: https://docs.nvidia.com/cudnn/reference/eula/"]
    notices = sorted(name for name in names if name != "NOTICE.txt" and is_notice(Path(name)))
    lines = [f"OOOSplat {component} {VERSIONS[component]}", *component_notes(component),
             *status, "Bundled notices:", *notices]
    return ("\n".join(lines) + "\n").encode("utf-8")


def collect(component, args):
    bundle = Archive(component, VERSIONS[component])
    if component == "gpu-runtime":
        runtime(bundle, args)
    else:
        engine(bundle, args)
    if args.notices:
        folder = local_path(args.notices) / component
        if os.path.lexists(folder):
            add_tree(bundle, "licenses", local_path(folder), lambda rel: rel.suffix.lower() in TEXT)
    if args.distribution and component == "gpu-runtime" and CUDA_LICENSE not in bundle.files:
        bundle.add(CUDA_LICENSE, local_path(args.source / "cuda/LICENSE", directory=False), sha256=CUDA_SHA256)
    bundle.add("NOTICE.txt", notice_bytes(component, bundle.files))
    return bundle


def check_distribution_inputs(args):
    """Fail early on missing notices, before hashing the multi-GB runtime."""
    if args.only or args.url or not args.notices:
        raise ValueError("Distribution requires --notices, all four components and no --url")
    texts = local_path(args.notices)
    cuda = texts / "gpu-runtime" / Path(CUDA_LICENSE).name
    if not os.path.lexists(cuda):
        cuda = args.source / "cuda/LICENSE"
    for path, size, digest in ((texts / "vggt-mu" / Path(DINO_LICENSE).name, DINO_BYTES, DINO_SHA256),
                               (cuda, CUDA_BYTES, CUDA_SHA256)):
        with open_source(path) as source:
            data = source.read(size + 1)
        if len(data) != size or hashlib.sha256(data).hexdigest() != digest:
            raise ValueError(f"Expected {path} ({size} bytes, SHA-256 {digest})")


def layout_digest(names):
    names = sorted(name for name in names if name != "NOTICE.txt" and not name.startswith("licenses/"))
    return hashlib.sha256("".join(name + "\n" for name in names).encode("utf-8")).hexdigest()


def license_issues(component, entries):
    """Check the actual OOC1 inventory, including when auditing an existing package."""
    files = {entry["path"]: entry for entry in entries if entry["size"]}
    if layout_digest(entry["path"] for entry in entries) != DISTRIBUTION_LAYOUT[component]:
        yield "unexpected distribution file set; compare the local *.files.json paths"
    for entry in entries:
        if entry["path"].startswith("licenses/") and (
                not entry["size"] or Path(entry["path"]).suffix.lower() not in TEXT):
            yield f"unexpected supplemental notice: {entry['path']}"
    root = "runtime" if component == "gpu-runtime" else "upstream"
    if not any(name.startswith(root + "/") and name.count("/") == 1
               and LICENSE.match(name.split("/")[1]) and is_notice(Path(name))
               for name in files):
        yield f"missing nonempty {root} LICENSE, LICENCE or COPYING"
    if component == "gpu-runtime":
        cuda = files.get(CUDA_LICENSE)
        if not cuda or (cuda["size"], cuda["sha256"]) != (CUDA_BYTES, CUDA_SHA256):
            yield f"missing or incorrect {CUDA_LICENSE}"
        for codec, notice in CODEC_LICENSES:
            if not any(re.fullmatch(f"runtime/licenses/{codec}-[^/]+/{notice}", name) for name in files):
                yield f"missing runtime/licenses/{codec}-<version>/{notice}"
        licensed = set()
        for name in files:
            parts = name.split("/")
            if (len(parts) >= 3 and parts[0] in ("py", "extra")
                    and parts[1].endswith(".dist-info") and LICENSE.match(parts[-1]) and is_notice(Path(name))):
                package, _, version = parts[1].removesuffix(".dist-info").rpartition("-")
                licensed.add((canonical(package), version))
        for name, (version, _) in DEPENDENCIES.items():
            if (name, version) not in licensed:
                yield f"missing license for {name}=={version}"
    elif component == "flashsfm" and "upstream/NOTICE" not in files:
        yield "missing nonempty upstream/NOTICE"
    elif component == "vggt-mu":
        for name, size, digest in ((DINO_LICENSE, DINO_BYTES, DINO_SHA256),
                                   ("weights/vggtmu.pt", WEIGHT_BYTES, WEIGHT_SHA256)):
            entry = files.get(name)
            if not entry or (entry["size"], entry["sha256"]) != (size, digest):
                yield f"missing or incorrect {name} ({size} bytes, SHA-256 {digest})"


def distribution_notice(component, entries):
    payload = [entry for entry in entries if entry["path"] != "NOTICE.txt"]
    digest = hashlib.sha256(table_bytes(component, VERSIONS[component], payload)).hexdigest()
    return notice_bytes(component, (entry["path"] for entry in payload), digest)


def distribution_entries(bundles):
    """Check the entire set before writing. Archive.write rechecks every byte."""
    measured = {}
    for bundle in bundles:
        component = bundle.component
        entries = bundle.measure()
        issues = list(license_issues(component, entries))
        if issues:
            raise ValueError(f"{component}: " + ", ".join(issues))
        notice = distribution_notice(component, entries)
        bundle.files["NOTICE.txt"] = notice
        entry = next(item for item in entries if item["path"] == "NOTICE.txt")
        entry.update(size=len(notice), sha256=hashlib.sha256(notice).hexdigest())
        measured[component] = entries
    return measured


def parse(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--source", required=True, type=Path, help="Root of the prepared Phase 01 environment")
    parser.add_argument("--out", type=Path, required=True, help="New directory under an existing local parent")
    parser.add_argument("--only", action="append", choices=VERSIONS, help="Repeat to build a subset")
    parser.add_argument("--url", action="append", default=[], metavar="ID=HTTPS_URL", help="Metadata only")
    parser.add_argument("--runtime", type=Path)
    for name in ("py", "extra", "dll-dir"):
        parser.add_argument("--" + name, action="append", type=Path, default=[], help="Repeat to merge directories")
    for name in UPSTREAM:
        parser.add_argument("--" + name, type=Path)
    parser.add_argument("--weights", type=Path)
    parser.add_argument("--adapter", type=Path, default=Path(__file__).parent / "adapter")
    parser.add_argument("--notices", type=Path, help="Supplemental license text under <directory>/<id>/")
    parser.add_argument("--distribution", action="store_true",
                        help="Build all four offline packages with required notices. Default: local build only")
    return parser.parse_args(argv)


def build(args):
    if args.distribution:
        check_distribution_inputs(args)
    selected = [name for name in VERSIONS if not args.only or name in args.only]
    urls = {}
    for spec in args.url:
        component, separator, url = spec.partition("=")
        if not separator or component not in selected or component in urls:
            raise ValueError("Expected one --url ID=HTTPS_URL per selected component")
        validate_url(url)
        urls[component] = url
    output = local_path(args.out, new=True)
    bundles = [collect(name, args) for name in selected]
    measured = distribution_entries(bundles) if args.distribution else {}
    entries = []
    with tempfile.TemporaryDirectory(prefix=".ooc-", dir=output.parent) as temporary:
        staging = Path(temporary)
        for bundle in bundles:
            print(f"Packing {bundle.component} ({len(bundle.files)} files)", file=sys.stderr, flush=True)
            entries.append(bundle.write(staging, urls.get(bundle.component, ""), measured=measured.get(bundle.component)))
        with (staging / "index.json").open("xb") as index:
            index.write((json.dumps(entries, indent=2) + "\n").encode("utf-8"))
        staging.rename(local_path(output, new=True))
    return entries


if __name__ == "__main__":
    try:
        print(json.dumps(build(parse()), indent=2))
    except (OSError, ValueError) as error:
        sys.exit(f"pack: {error}")
