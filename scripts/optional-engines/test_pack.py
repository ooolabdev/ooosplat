"""Small, offline fixtures only. Run with python -B -S test_pack.py."""

from contextlib import redirect_stderr
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import stat
import struct
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import ooc
import pack


PE = b"MZ" + bytes(58) + struct.pack("<I", 64) + b"PE\0\0\x64\x86"


def cuda_pe(arches):
    entries = b"".join(struct.pack("<HHIQ12xI", 2, 1, 32, 16, sm) + bytes(16) for sm in arches)
    section = struct.pack("<IHHQ", 0xBA55ED50, 1, 16, len(entries)) + entries
    pe = PE + struct.pack("<H16x", 1)
    return pe + struct.pack("<8s8xII16x", b".nv_fatb", len(section), len(pe) + 40) + section


SFM_PE = cuda_pe([75, 80, 86, 89, 90, 100, 120])
TRAIN_PE = cuda_pe([80, 86, 89, 90, 100, 120])
PYTHON_PE = PE + struct.pack("<8H", 0x04BD, 0xFEEF, 0, 1, 12, 3, 1013, 7150)
FAKE_WEIGHTS = b"a tiny offline test instead of a real model"
ADAPTER = b"raise AssertionError('the packer must never execute its inputs')"
JPEG_NOTICE = "runtime/licenses/jpeg-9e-h827c3e9_3/README"
DEFLATE_NOTICE = "runtime/licenses/libdeflate-1.17-h2bbff1b_1/COPYING"


def sha(data):
    return hashlib.sha256(data).hexdigest()


def put(path, content=b"example"):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(content)
    return path


def fixture(root):
    for name in ("python.exe", "python312.dll", "python3.dll", "libjpeg.dll", "deflate.dll", "_ssl.pyd"):
        put(root / "runtime" / name, PYTHON_PE if name.startswith("python") else PE)
    put(root / "runtime/python312.zip")
    put(root / "runtime/LICENSE.txt")
    put(root / JPEG_NOTICE)
    put(root / DEFLATE_NOTICE)
    put(root / "runtime/python312._pth", b"import site\nC:\\UNTRUSTED\n")
    for i, (name, (version, module)) in enumerate(pack.DEPENDENCIES.items()):
        folder = root / ("py" if i < 8 else "extra")
        info = folder / f"{name.replace('-', '_')}-{version}.dist-info"
        put(info / "METADATA", f"Name: {name}\nVersion: {version}\n\n".encode())
        if name == "tqdm":
            put(info / "LICENCE")
        elif name == "pycolmap":
            put(info / "licenses/COPYING.txt")
        else:
            put(info / "licenses/LICENSE")
        put(info / "NOTICE.txt")
        put(info / "direct_url.json", b"private-build-path")
        if module.endswith(".py"):
            put(folder / module)
        else:
            put(folder / module / "__init__.py", ADAPTER)
            if module in ("torch", "simplejpeg", "pycolmap", "numpy", "scipy", "cv2", "PIL"):
                put(folder / module / "core.cp312-win_amd64.pyd", PE)
    for name in ("torch_cpu", "torch_cuda", "torch_python", "cudart64_12", "c10", "c10_cuda"):
        put(root / "py/torch/lib" / (name + ".dll"), PE)
    put(root / "py/numpy.libs/openblas.dll", PE)
    put(root / "py/numpy/_core/tests/_natype.py", b"pd_NA = object()")
    put(root / "py/numpy/_core/tests/unrelated.py", b"not required")
    put(root / "py/numpy.libs/.load-order-numpy-2.2.6")
    for source in ("fs", "igs", "mu"):
        put(root / source / "LICENSE")
        put(root / source / "NOTICE")
        put(root / source / "setup.py")
    put(root / "fs/flashsfm/flashsfm.dll", SFM_PE)
    for name in ("lib", "pipeline", "io", "export"):
        put(root / f"fs/flashsfm/{name}.py")
    for name in ("train", "instantgs/__init__", "lpipsPyTorch/__init__", "arguments/__init__",
                 "arguments/schedule", "scene/__init__", "utils/image_utils"):
        put(root / f"igs/{name}.py")
    for module in ("_instantgs", "instantgs_cuda_context", "instantgs_image_loader"):
        put(root / f"igs/{module}.cp312-win_amd64.pyd", TRAIN_PE if module == "_instantgs" else PE)
    put(root / "mu/src/vggtmu/__init__.py")
    put(root / "mu/src/vggtmu/benchmarks/sfm.py")
    put(root / "vggtmu.pt", FAKE_WEIGHTS)
    put(root / "adapter/run.py", ADAPTER)
    put(root / "adapter/ooo_ply.py")
    put(root / "adapter/helper.py")
    put(root / "legal/gpu-runtime/codec/JPEG.txt")
    put(root / "legal/vggt-mu/encoder.md")
    for name in ("runtime/pythonw.exe", "runtime/extra.dll", "py/pip/__init__.py", "py/torch/include/private.h",
                 "py/torch/lib/static.lib", "py/torch/lib/cuda.pdb", "py/torch/bin/compiler.exe",
                 "py/torch/.credentials.json", "py/torch/.load-order-unknown.ps1", "py/torch/setup.py",
                 "py/torch/tests/a.py", "py/torch/__pycache__/a.pyc", "py/cv2/opencv_videoio_ffmpeg.dll",
                 "py/setuptools/site.py", "igs/viewer/run.py", "igs/build/stale.pyd", "igs/instantgs/bad.exe",
                 "igs/instantgs/_viewer.py", "igs/unrelated.pyd", "igs/lpipsPyTorch/model.pt",
                 "fs/csrc/ba.cu", "fs/flashsfm/unknown.dll", "mu/src/tests/test.py", "mu/src/vggtmu/custom.pt",
                 "adapter/__pycache__/run.pyc", "adapter/unrelated.exe", "legal/gpu-runtime/LICENSE.exe"):
        put(root / name, b"unwanted")


class OfflineTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(dir=Path(__file__).parent)
        self.addCleanup(directory.cleanup)
        self.base = Path(directory.name)
        self.source = self.base / "input"
        self.output = self.base / "output"

    def build(self, *options, output=None):
        args = pack.parse(["--source", str(self.source), "--out", str(output or self.output),
                           "--adapter", str(self.source / "adapter"), *map(str, options)])
        with redirect_stderr(io.StringIO()):
            return pack.build(args)

    def decode(self, row):
        # Decode independently using only the published wire format.
        self.assertEqual(set(row), {"id", "version", "bytes", "installedBytes", "sha256", "indexSha256", "payloadSha256", "url"})
        name = row["id"]
        encoded = (self.output / f"{name}.ooc").read_bytes()
        self.assertEqual(encoded[:8], b"\x1f\x8b\x08\x00\x00\x00\x00\x00")
        self.assertEqual((len(encoded), sha(encoded)), (row["bytes"], row["sha256"]))
        data = gzip.decompress(encoded)
        self.assertEqual(data[:4], b"OOC1")
        start = 8 + struct.unpack("<I", data[4:8])[0]
        raw = data[8:start]
        self.assertEqual(raw, (self.output / f"{name}.files.json").read_bytes())
        self.assertEqual(sha(raw), row["indexSha256"])
        table = json.loads(raw)
        self.assertEqual(json.dumps(table, ensure_ascii=False, separators=(",", ":")).encode(), raw)
        self.assertEqual(list(table), ["id", "version", "files"])
        self.assertEqual((table["id"], table["version"]), (name, row["version"]))
        files = [e for e in table["files"] if e["path"] not in {
            "NOTICE.txt", "licenses/CUDA-LICENSE.txt", "licenses/DINOv3-LICENSE.md"}]
        key = json.dumps([name, row["version"], files], ensure_ascii=False, separators=(",", ":")).encode()
        self.assertEqual(sha(key), row["payloadSha256"])
        members = {}
        self.assertEqual(len(data) - start, row["installedBytes"])
        for entry in table["files"]:
            self.assertEqual(list(entry), ["path", "size", "sha256"])
            path = entry["path"]
            self.assertNotIn(path, members)
            self.assertNotIn("\\", path)
            end = start + entry["size"]
            members[path] = data[start:end]
            self.assertEqual(sha(members[path]), entry["sha256"])
            self.assertNotIn(members[path], (b"unwanted", b"private-build-path"))
            start = end
        self.assertEqual(start, len(data))
        self.assertEqual(list(members), sorted(members, key=lambda p: p.encode("utf-8")))
        return members

    def test_payload_identity_only_excludes_exact_packaging_notices(self):
        tool = dict(path="bin/tool.exe", size=4, sha256=sha(b"tool"))
        pin = ooc.payload_sha256("flashsfm", "1", [tool])
        self.assertEqual(pin, "88c99d9e1b671771c28f9780810f54db0a638abc85bd5518a56955432440f769")
        for name, path in (("gpu-runtime", "licenses/CUDA-LICENSE.txt"),
                           ("vggt-mu", "licenses/DINOv3-LICENSE.md"),
                           ("instantgs", "NOTICE.txt")):
            files = [tool, dict(tool, path=path)]
            self.assertEqual(ooc.payload_sha256(name, "1", files), ooc.payload_sha256(name, "1", [tool]))
        for path in ("licenses/CUDA-LICENSE.txt", "licenses/loader.dll", "bin/NOTICE.txt", "licenses/NOTICE.txt"):
            self.assertNotEqual(ooc.payload_sha256("flashsfm", "1", [tool, dict(tool, path=path)]), pin)
        self.assertNotEqual(ooc.payload_sha256("flashsfm", "2", [tool]), pin)
        self.assertNotEqual(ooc.payload_sha256("flashsfm", "1", [dict(tool, sha256=sha(b"evil"))]), pin)

    def test_four_components_and_reproducibility(self):
        fixture(self.source)
        first = self.output
        second = self.base / "again"
        url = "https://example.invalid/test/flashsfm.ooc"
        options = ["--notices", self.source / "legal", "--url", f"flashsfm={url}"]
        with (patch.object(pack, "WEIGHT_BYTES", len(FAKE_WEIGHTS)),
              patch.object(pack, "WEIGHT_SHA256", sha(FAKE_WEIGHTS)), patch.object(ooc, "BLOCK", 7)):
            entries = self.build(*options)
            os.utime(self.source / "adapter/run.py", (1000000, 1000000))
            put(self.source / "runtime/python312._pth", b"new-untrusted-path")
            self.assertEqual(self.build(*options, output=second), entries)
        self.assertEqual({p.name: p.read_bytes() for p in first.iterdir()},
                         {p.name: p.read_bytes() for p in second.iterdir()})
        self.assertEqual(json.loads((first / "index.json").read_bytes()), entries)
        self.assertEqual([(item["id"], item["version"]) for item in entries],
                         [("gpu-runtime", "2.8.0-cu128.1"), ("flashsfm", "0.1.0-cba6ac9.2"),
                          ("instantgs", "0.1.0-ead9118.2"), ("vggt-mu", "1.0.0-2d751cf")])
        self.assertEqual([item["url"] for item in entries], ["", url, "", ""])
        runtime, flash, instant, mu = [self.decode(item) for item in entries]
        self.assertIn("py/numpy/_core/tests/_natype.py", runtime)
        self.assertNotIn("py/numpy/_core/tests/unrelated.py", runtime)
        self.assertEqual(runtime["runtime/python312._pth"], b"python312.zip\n.\n../py\n../extra\n")
        self.assertEqual([p for p in runtime if p.endswith(".exe")], ["runtime/python.exe"])
        for path in ("py/numpy.libs/openblas.dll", "py/numpy.libs/.load-order-numpy-2.2.6",
                     "py/torch-2.8.0+cu128.dist-info/licenses/LICENSE", "licenses/codec/JPEG.txt",
                     "extra/PIL/__init__.py", "runtime/LICENSE.txt", "py/typing_extensions.py",
                     "extra/tqdm-4.67.1.dist-info/LICENCE", "py/pycolmap-4.2.1.dist-info/licenses/COPYING.txt",
                     JPEG_NOTICE, DEFLATE_NOTICE):
            self.assertIn(path, runtime)
        self.assertIn(JPEG_NOTICE.encode(), runtime["NOTICE.txt"])
        self.assertIn(DEFLATE_NOTICE.encode(), runtime["NOTICE.txt"])
        self.assertEqual(sum(p.endswith(".pyd") for p in instant), 3)
        self.assertIn("upstream/train.py", instant)
        self.assertIn("upstream/lpipsPyTorch/__init__.py", instant)
        self.assertIn("upstream/_instantgs.cp312-win_amd64.pyd", instant)
        self.assertIn("upstream/flashsfm/flashsfm.dll", flash)
        self.assertIn("upstream/src/vggtmu/benchmarks/sfm.py", mu)
        self.assertIn("licenses/encoder.md", mu)
        self.assertEqual(mu["weights/vggtmu.pt"], FAKE_WEIGHTS)
        for members in (flash, instant, mu):
            self.assertEqual(members["adapter/run.py"], ADAPTER)
            self.assertIn("adapter/ooo_ply.py", members)
            self.assertIn("upstream/LICENSE", members)
            self.assertIn("upstream/NOTICE", members)
            self.assertIn("NOTICE.txt", members)
            self.assertNotIn("upstream/setup.py", members)
            self.assertFalse(any(name.startswith(("py/", "extra/", "runtime/")) for name in members))
        for members in (flash, instant, runtime):
            self.assertFalse(any(name.endswith(".pt") for name in members))

    def test_do_not_relabel_a_single_arch_or_truncated_extension(self):
        for sample in (cuda_pe([86]), TRAIN_PE, SFM_PE[:-1], PE):
            with self.assertRaisesRegex(ValueError, "CUDA"):
                pack.verify_images(sample, pack.SFM_ARCHES)
        self.assertEqual(pack.verify_images(TRAIN_PE, pack.TRAIN_ARCHES), 1)

    def test_independent_engine_and_no_overwrite(self):
        root = self.base / "elsewhere"
        put(root / "LICENSE.md")
        for name in ("lib", "pipeline", "io", "export"):
            put(root / f"flashsfm/{name}.py")
        put(root / "flashsfm/flashsfm.dll", SFM_PE)
        put(self.source / "adapter/run.py", ADAPTER)
        put(self.source / "adapter/ooo_ply.py")
        options = ["--only", "flashsfm", "--flashsfm", root]
        self.assertEqual(len(self.build(*options)), 1)
        with self.assertRaises(FileExistsError):
            self.build(*options)

    def test_unicode_empty_and_out_of_order_members(self):
        archive = ooc.Archive("instantgs", "0.1.0-ead9118")
        archive.add("upstream/训练.py", b"sample")
        archive.add("adapter/run.py", b"\x00\x01")
        archive.add("adapter/__init__.py", b"")
        self.output.mkdir()
        self.assertEqual(self.decode(archive.write(self.output)),
                         {"upstream/训练.py": b"sample", "adapter/run.py": b"\x00\x01", "adapter/__init__.py": b""})
        self.assertIn("训练".encode(), (self.output / "instantgs.files.json").read_bytes())

    def test_merging_private_dlls_and_modules(self):
        fixture(self.source)
        other = self.base / "other"
        other.mkdir()
        (self.source / "runtime/libjpeg.dll").rename(other / "libjpeg.dll")
        (self.source / "py/typing_extensions.py").rename(other / "typing_extensions.py")
        options = ["--only", "gpu-runtime", "--py", self.source / "py", "--py", other, "--dll-dir", other]
        members = self.decode(self.build(*options)[0])
        self.assertIn("runtime/libjpeg.dll", members)
        self.assertIn("py/typing_extensions.py", members)
        with self.assertRaisesRegex(ValueError, "Duplicate"):
            self.build(*options, "--py", other, output=self.base / "duplicate")

    def test_fixed_weight_pin_and_failure_cleanup(self):
        fixture(self.source)
        self.assertEqual(pack.WEIGHT_BYTES, 483636107)
        self.assertEqual(pack.WEIGHT_SHA256, "aa0c5fdbb8120c07e725ad167927265d7b929b2f69810d1ee22c59763094b709")
        with self.assertRaisesRegex(ValueError, "size"):
            self.build("--only", "vggt-mu")
        with patch.object(pack, "WEIGHT_BYTES", len(FAKE_WEIGHTS)), self.assertRaisesRegex(ValueError, "SHA-256"):
            self.build("--only", "flashsfm", "--only", "vggt-mu")
        self.assertEqual(list(self.base.iterdir()), [self.source])

    def test_broken_inputs(self):
        fixture(self.source)
        for component, path, content, message in [
            ("flashsfm", "fs/flashsfm/flashsfm.dll", PE[:-2] + b"\x4c\x01", "Windows x64"),
            ("gpu-runtime", "py/torch/wrong.cp311-win_amd64.pyd", PE, "CPython"),
            ("gpu-runtime", "runtime/python312.dll", PE, "3.12.7"),
            ("gpu-runtime", "py/torch-2.8.0+cu128.dist-info/METADATA", b"Name: torch\nVersion: 2.8.0", "2.8.0"),
            ("vggt-mu", "mu/LICENSE", b"", "LICENSE"),
        ]:
            with self.subTest(component=component):
                target = self.source / path
                original = target.read_bytes() if target.exists() else None
                put(target, content)
                with self.assertRaisesRegex(ValueError, message):
                    self.build("--only", component)
                if original is None:
                    target.unlink()
                else:
                    target.write_bytes(original)
                self.assertFalse(self.output.exists())

    def test_incomplete_install_rejected(self):
        fixture(self.source)
        for component, path, message in [
            ("instantgs", "igs/instantgs_cuda_context.cp312-win_amd64.pyd", "instantgs_cuda_context"),
            ("instantgs", "igs/lpipsPyTorch/__init__.py", "lpipsPyTorch"),
            ("gpu-runtime", JPEG_NOTICE, "README"),
            ("gpu-runtime", DEFLATE_NOTICE, "COPYING"),
            ("gpu-runtime", "extra/tqdm-4.67.1.dist-info/LICENCE", "LICENCE"),
            ("gpu-runtime", "py/torch/lib/torch_cuda.dll", "torch_cuda"),
            ("gpu-runtime", "extra/PIL/core.cp312-win_amd64.pyd", "extension"),
            ("gpu-runtime", "py/typing_extensions.py", "typing_extensions"),
            ("flashsfm", "adapter/run.py", "adapter/run.py"),
            ("flashsfm", "adapter/ooo_ply.py", "adapter/ooo_ply.py"),
        ]:
            with self.subTest(path=path):
                target = self.source / path
                original = target.read_bytes()
                target.unlink()
                with self.assertRaisesRegex(ValueError, message):
                    self.build("--only", component)
                target.write_bytes(original)
                self.assertFalse(self.output.exists())

    def test_changed_input_rejected_between_passes(self):
        archive = ooc.Archive("flashsfm", "1")
        source = put(self.base / "source", b"one")
        archive.add("adapter/run.py", source)
        copy = ooc.copy_and_hash

        def change_after_measurement(path, destination=None):
            result = copy(path, destination)
            if destination is None:
                source.write_bytes(b"two")
            return result

        with patch.object(ooc, "copy_and_hash", side_effect=change_after_measurement):
            with self.assertRaisesRegex(ValueError, "changed"):
                archive.write(self.base)

    def test_links_rejected(self):
        source = put(self.base / "file")
        other = self.base / "alias"
        os.link(source, other)
        for path in (source, other):
            with self.assertRaisesRegex(ValueError, "link"):
                ooc.local_path(path, directory=False)
        data = SimpleNamespace(st_mode=stat.S_IFDIR, st_file_attributes=stat.FILE_ATTRIBUTE_REPARSE_POINT)
        with patch.object(Path, "lstat", return_value=data), self.assertRaisesRegex(ValueError, "reparse"):
            ooc.inspect_path(self.base)

    def test_linked_ancestor_rejected(self):
        put(self.source / "dir/file")
        link = self.base / "redirect"
        try:
            link.symlink_to(self.source, target_is_directory=True)
        except OSError as error:
            self.skipTest(f"Creating a directory symlink is unavailable: {error}")
        with self.assertRaisesRegex(ValueError, "link"):
            ooc.local_path(link / "dir/file", directory=False)

    def test_windows_path_rules_and_collisions(self):
        archive = ooc.Archive("flashsfm", "1")
        archive.add("a/" * 63 + "file", b"x")
        with self.assertRaisesRegex(ValueError, "too deep"):
            archive.add("b/" * 64 + "file", b"x")
        for path in ("", ".", "..", "/foo", "a/", "x//y", "a/../b", "a/./b", "a\\b", "x:n", "file:ads",
                     "AUX.txt", "nul", "CON .foo", "foo/COM¹.txt", "lPt9", "CONOUT$", "a.", "a b ",
                     "b\nfoo", "a\x00b", "b|a", "C:/a", "a?", "😀" * 128):
            with self.subTest(path=path), self.assertRaises(ValueError):
                ooc.validate_path(path)
        for first, second in (("a", "A"), ("a", "a"), ("a", "a/file"), ("a/file", "A"),
                              ("dir/1", "DIR/2"), ("é.py", "e\u0301.py"), ("ı", "I")):
            archive = ooc.Archive("instantgs", "1")
            archive.add(first, b"")
            with self.subTest(first=first, second=second), self.assertRaisesRegex(ValueError, "collision"):
                archive.add(second, b"")
        ooc.validate_path("upstream/有效 名称.py")

    def test_urls(self):
        ooc.validate_url("")
        ooc.validate_url("https://example.invalid:443/download?id=flashsfm")
        for url in ("http://example.invalid", "file://host", "https://", "https:///path", "https://user@host",
                    "https://host:0", "https://host:99999", "https://ho st", "https://a#b", "https://a\\b"):
            with self.subTest(url=url), self.assertRaises(ValueError):
                ooc.validate_url(url)
        with self.assertRaises(ValueError):
            self.build("--only", "flashsfm", "--url", "instantgs=https://example.invalid")


if __name__ == "__main__":
    unittest.main()
