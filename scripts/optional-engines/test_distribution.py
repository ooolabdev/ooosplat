"""Exercise the offline publishing boundary using only tiny, disposable archives."""

from contextlib import redirect_stderr
import copy
import gzip
import io
import json
import os
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch

import distribute
import ooc
import pack
import pack_models
from test_pack import FAKE_WEIGHTS, JPEG_NOTICE, DEFLATE_NOTICE, fixture, put, sha


FAKE_LICENSE = b"Synthetic test only. Never a real DINOv3 license."
FAKE_CUDA = b"Synthetic CUDA notice."
PUBLIC_URL = "https://pan.quark.cn/s/" + "A" * 128


def encoded(value):
    return json.dumps(value, separators=(",", ":")).encode()


def snapshot(folder):
    return {path.name: path.read_bytes() for path in folder.iterdir()}


class ProtocolTest(unittest.TestCase):
    def test_production_pins(self):
        self.assertEqual((pack.APP_VERSION, pack.PLATFORM), ("0.9.3", "windows-x86_64"))
        self.assertEqual(pack.DINO_LICENSE, "licenses/DINOv3-LICENSE.md")
        self.assertEqual(pack.DINO_BYTES, 7503)
        self.assertEqual(pack.DINO_SHA256, "25d122eb8f5b880fd23c736fb6ea8018ee45c12237e00b8a86d14c653904999e")
        self.assertEqual((pack.CUDA_LICENSE, pack.CUDA_BYTES), ("licenses/CUDA-LICENSE.txt", 63021))
        self.assertEqual(pack.CUDA_SHA256, "e2c71babfd18a8e69542dd7e9ca018f9caa438094001a58e6bc4d8c999bf0d07")

    def test_bundled_share_matches_the_six_archives_in_this_checkout(self):
        catalog = distribute.catalog_id(distribute.builtin_index())
        path = distribute.BUILTIN_INDEX.with_name("component-downloads.json")
        config = ooc.read_json(path)
        entry = config["componentDownloads"][pack.PLATFORM][catalog]
        self.assertEqual(config, distribute.manifest_fragment(catalog, entry["quark"], entry["quarkCode"]))

    def test_catalog_and_fragment(self):
        index = {name: {"sha256": letter * 64} for name, letter in
                 (("vggt-mu", "D"), ("flashsfm", "a"), ("instantgs", "C"), ("gpu-runtime", "b"))}
        catalog = distribute.catalog_id(index)
        self.assertEqual(catalog, "f6ad3af1f88d2e5c416258097d1968c4726b9a707bfd77232b88171395ec9f0f")
        for url in ("https://pan.quark.cn/s/1", PUBLIC_URL):
            for code in (None, "A", "0Abc" * 4):
                self.assertEqual(distribute.manifest_fragment(catalog, url, code), {
                    "componentDownloads": {"windows-x86_64": {catalog: {"quark": url, "quarkCode": code}}}
                })

    def test_only_public_quark_share_syntax(self):
        base = "https://pan.quark.cn/s/"
        for url in ("", None, 5, base, PUBLIC_URL + "0", "https://PAN.quark.cn/s/A", "http://pan.quark.cn/s/A",
                    "https://pan.quark.cn:443/s/A", "https://pan.quark.cn.invalid/s/A",
                    "https://name@pan.quark.cn/s/A", "https://pan.quark.cn@other.invalid/s/A",
                    *(base + suffix for suffix in ("-", "1_2", "Ａ", "A ", "A\n", "A?code=x", "A#x", "A/",
                                                    "A/1", "A%20", "A\\x", "../A", "A&code=1"))):
            with self.subTest(url=url), self.assertRaises(ValueError):
                distribute.manifest_fragment("a" * 64, url)
        for code in ("", "1" * 17, "code\n", "A.1", "é", "１", "A-1", "a_b", " a", True, 42, []):
            with self.subTest(code=code), self.assertRaises(ValueError):
                distribute.manifest_fragment("a" * 64, PUBLIC_URL, code)
        with self.assertRaisesRegex(ValueError, "requires --quark"):
            distribute.run(["--source", "unused", "--quark-code", "A"])


class DistributionTest(unittest.TestCase):
    def setUp(self):
        self.base = Path(self.enterContext(tempfile.TemporaryDirectory(dir=Path(__file__).parent)))
        self.source, self.local, self.release, self.output = [
            self.base / name for name in ("inputs", "local", "distribution", "upload")]
        fixture(self.source)
        self.texts = self.source / "legal"
        self.license = put(self.texts / "vggt-mu/DINOv3-LICENSE.md", FAKE_LICENSE)
        self.cuda = put(self.source / "cuda/LICENSE", FAKE_CUDA)
        self.enterContext(patch.multiple(pack, WEIGHT_BYTES=len(FAKE_WEIGHTS), WEIGHT_SHA256=sha(FAKE_WEIGHTS),
                                         CUDA_BYTES=len(FAKE_CUDA), CUDA_SHA256=sha(FAKE_CUDA),
                                         DINO_BYTES=len(FAKE_LICENSE), DINO_SHA256=sha(FAKE_LICENSE)))
        self.index = self.base / "synthetic-built-in.json"
        self.enterContext(patch.object(distribute, "BUILTIN_INDEX", self.index))
        self.model_source = self.base / "raw"
        self.model_dir = self.base / "packages"
        specs = pack_models.models()
        for model in specs.values():
            for spec in model["files"]:
                filename = Path(spec["path"]).name
                data = filename.encode()
                put(self.model_source / filename, data)
                spec.update(bytes=len(data), sha256=sha(data))
        self.enterContext(patch.object(pack_models, "models", return_value=specs))
        self.enterContext(patch.object(pack_models, "INDEX", self.model_dir / "index.json"))
        pack_models.build(self.model_source, self.model_dir)
        self.local_rows = self.build(self.local, "--notices", self.texts)
        self.enterContext(patch.object(pack, "DISTRIBUTION_LAYOUT", {
            row["id"]: pack.layout_digest(e["path"] for e in json.loads(
                (self.local / (row["id"] + ".files.json")).read_bytes())["files"])
            for row in self.local_rows
        }))
        self.options = ["--notices", self.texts, "--distribution"]

    def build(self, output, *options):
        args = pack.parse(["--source", str(self.source), "--adapter", str(self.source / "adapter"),
                           "--out", str(output), *map(str, options)])
        with redirect_stderr(io.StringIO()):
            rows = pack.build(args)
        for filename in distribute.MODELS:
            put(output / filename, (self.model_dir / filename).read_bytes())
        return rows

    def prepare(self):
        rows = self.build(self.release, *self.options)
        put(self.index, encoded(rows))
        return rows

    def run_tool(self, *options, source=None):
        return distribute.run(["--source", str(source or self.release), *map(str, options)])

    def test_existing_engine_directory_and_two_new_model_archives(self):
        self.prepare()
        for name in distribute.MODELS:
            (self.release / name).unlink()
        put(self.release / distribute.GUIDE, b"older engine-only instructions")
        before = snapshot(self.release)
        report = self.run_tool("--models", self.model_dir, "--out", self.output)
        self.assertEqual(self.run_tool("--check-export", source=self.output), report)
        self.assertEqual(snapshot(self.release), before)
        self.assertEqual(set(report["packages"]), distribute.PACKAGES)
        with self.assertRaises(ValueError):
            self.run_tool("--models", self.model_dir, "--quark", PUBLIC_URL)
        with self.assertRaises(ValueError):
            self.run_tool("--check-export", "--models", self.model_dir)

    def test_model_files_require_the_online_pins_and_the_exact_notice(self):
        self.prepare()
        for model in pack_models.models().values():
            name = Path(model["files"][0]["path"]).name
            path = self.model_source / name
            original = path.read_bytes()
            path.write_bytes(b"x" * len(original))
            with self.assertRaisesRegex(ValueError, "SHA-256"):
                pack_models.build(self.model_source, self.output)
            self.assertFalse(self.output.exists())
            path.write_bytes(original)
            pin = next(p for p in ooc.read_json(pack_models.INDEX) if p["id"] == model["id"])
            entries, _ = ooc.verify_archive(self.model_dir / (model["id"] + ".ooc"), pin)
            for key in ("NOTICE.txt", "LICENSE.txt", name):
                with self.assertRaises(ValueError):
                    pack_models.verify_members(model, [e for e in entries if e["path"] != key])
        (self.release / "dino.ooc").write_bytes((self.release / "sam.ooc").read_bytes())
        with self.assertRaisesRegex(ValueError, "dino"):
            self.run_tool("--out", self.output)
        self.assertFalse(self.output.exists())

    def test_default_never_distributes_even_with_supplemental_text(self):
        put(self.index, encoded(self.local_rows))
        before = snapshot(self.local)
        for options in ([], ["--check"], ["--out", self.output], ["--quark", PUBLIC_URL]):
            with self.subTest(options=options), self.assertRaises(ValueError) as problem:
                self.run_tool(*options, source=self.local)
            self.assertEqual(str(problem.exception).count("Local build only"), 4)
            self.assertFalse(self.output.exists())
        self.assertEqual(snapshot(self.local), before)

    def test_distribution_is_explicit_offline_and_complete(self):
        for options in (["--distribution"], [*self.options, "--only", "flashsfm"],
                        [*self.options, "--url", "flashsfm=https://example.invalid/package"]):
            with self.subTest(options=options), self.assertRaises(ValueError):
                self.build(self.release, *options)
        with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            self.build(self.release, "--distribution-review", "old.json")
        self.assertFalse(self.release.exists())

    def test_no_decision_or_intermediate_local_build_is_required(self):
        self.assertFalse(self.index.exists())
        isolated = self.base / "separate"
        isolated.mkdir()
        with patch.object(ooc, "read_json", side_effect=AssertionError("unexpected JSON input")):
            rows = self.build(isolated / "only-output", *self.options)
        self.assertEqual([r["id"] for r in rows], list(pack.VERSIONS))
        self.assertEqual(rows, self.build(self.release, *self.options))

    def test_cuda_notice_is_automatic_and_a_bad_override_cannot_fall_back(self):
        override = put(self.texts / "gpu-runtime/CUDA-LICENSE.txt", b"?" * len(FAKE_CUDA))
        with self.assertRaisesRegex(ValueError, "CUDA-LICENSE"):
            self.build(self.release, *self.options)
        self.assertFalse(self.release.exists())
        override.write_bytes(FAKE_CUDA)
        self.cuda.unlink()
        self.prepare()
        self.run_tool("--check")

    def test_missing_placeholder_or_changed_license_refused_before_packing(self):
        self.license.unlink()
        with self.assertRaises(FileNotFoundError):
            self.build(self.release, *self.options)
        for value in (b"", b"see upstream", FAKE_LICENSE + b"\n", b"x" * len(FAKE_LICENSE)):
            self.license.write_bytes(value)
            with self.assertRaisesRegex(ValueError, "DINOv3-LICENSE.md"):
                self.build(self.release, *self.options)
        self.assertFalse(self.release.exists())

    def test_missing_flash_notice_or_changed_input_cannot_publish(self):
        notice = self.source / "fs/NOTICE"
        original = notice.read_bytes()
        notice.unlink()
        with patch.object(ooc.Archive, "write", side_effect=AssertionError("unexpected write")):
            with self.assertRaisesRegex(ValueError, "upstream/NOTICE"):
                self.build(self.release, *self.options)
        notice.write_bytes(original)
        copy_and_hash = ooc.copy_and_hash

        def replace_after_measurement(path, destination=None):
            if destination and path == self.license:
                self.license.write_bytes(b"x" * len(FAKE_LICENSE))
            return copy_and_hash(path, destination)

        with patch.object(ooc, "copy_and_hash", side_effect=replace_after_measurement), self.assertRaisesRegex(
                ValueError, "changed while packing"):
            self.build(self.release, *self.options)
        self.assertFalse(self.release.exists())
        self.assertEqual(list(self.base.glob(".ooc-*")), [])

    def test_extra_executable_or_missing_module_stops_the_entire_batch(self):
        extra = put(self.source / "py/torch/lib/other.dll", (self.source / "py/torch/lib/c10.dll").read_bytes())
        with patch.object(ooc.Archive, "write", side_effect=AssertionError("unexpected write")):
            with self.assertRaisesRegex(ValueError, "unexpected distribution file set"):
                self.build(self.release, *self.options)
            extra.unlink()
            (self.source / "adapter/helper.py").unlink()
            with self.assertRaisesRegex(ValueError, "unexpected distribution file set"):
                self.build(self.release, *self.options)
        self.assertFalse(self.release.exists())

    def test_round_trip_only_notices_change_and_only_seven_files_exported(self):
        rows = self.prepare()
        for row, local in zip(rows, self.local_rows, strict=True):
            entries, notice = ooc.verify_archive(self.release / f"{row['id']}.ooc", row)
            old_entries, old_notice = ooc.verify_archive(self.local / f"{row['id']}.ooc", local)
            payload = [entry for entry in entries if entry["path"] != "NOTICE.txt"]
            self.assertEqual([entry for entry in payload if entry["path"] != pack.CUDA_LICENSE], old_entries[1:])
            if row["id"] == "gpu-runtime":
                self.assertIn(dict(path=pack.CUDA_LICENSE, size=len(FAKE_CUDA), sha256=sha(FAKE_CUDA)), payload)
                self.assertIn(pack.CUDA_LICENSE.encode(), notice)
            self.assertIn(b"Local build only", old_notice)
            self.assertNotIn(b"Local build only", notice)
            expected = sha(encoded(dict(id=row["id"], version=row["version"], files=payload)))
            self.assertIn(expected.encode(), notice)
            self.assertNotIn(b"redistributionApproved", notice)
            self.assertNotEqual(local["sha256"], row["sha256"])
            self.assertNotEqual(local["indexSha256"], row["indexSha256"])
            self.assertEqual(local["payloadSha256"], row["payloadSha256"])
            if row["id"] == "vggt-mu":
                self.assertIn(b"licenses/DINOv3-LICENSE.md", notice)
        put(self.release / "index.json", b"ignored")
        put(self.release / "gpu-runtime.files.json", b"also ignored")
        before = snapshot(self.release)
        report = self.run_tool("--check")
        self.assertEqual(self.run_tool("--out", self.output), report)
        self.assertEqual(self.run_tool(source=self.output), report)
        self.assertEqual(self.run_tool("--check-export", source=self.output), report)
        self.assertEqual(snapshot(self.release), before)
        exported = snapshot(self.output)
        self.assertEqual(exported.keys(), {"安装说明.txt", "gpu-runtime.ooc", "flashsfm.ooc",
                                           "instantgs.ooc", "vggt-mu.ooc", "sam.ooc", "dino.ooc"})
        for name in distribute.PACKAGES:
            self.assertEqual(exported[name], before[name])
            self.assertFalse((self.release / name).samefile(self.output / name))
        guide = exported["安装说明.txt"].decode("utf-8")
        for text in (*distribute.PACKAGES, "0.9.3", "设置 → 组件管理", "批量导入", "导入离线包", "无需解压",
                     "首次", "同一文件夹", "Settings → Components", "Batch import", "Import offline", report["catalogId"]):
            self.assertIn(text, guide)
        for code in (None, "Ab09"):
            args = ["--quark", PUBLIC_URL] + (["--quark-code", code] if code else [])
            self.assertEqual(self.run_tool(*args, source=self.output), {
                "componentDownloads": {"windows-x86_64": {report["catalogId"]: {"quark": PUBLIC_URL, "quarkCode": code}}}
            })
        self.assertEqual(snapshot(self.output), exported)

    def test_builtin_index_is_the_only_authority(self):
        rows = self.prepare()
        put(self.index, encoded(self.local_rows))
        with patch.dict(os.environ, OOOSPLAT_COMPONENT_INDEX=str(self.release / "index.json")):
            with self.assertRaisesRegex(ValueError, "mismatch"):
                self.run_tool("--out", self.output)
        for field, value in (("id", "other"), ("id", "instantgs"), ("version", "other"), ("installedBytes", 0),
                             ("bytes", True), ("sha256", "f" * 63), ("indexSha256", 0), ("payloadSha256", "bad"),
                             ("url", "https://example.invalid/"), ("extra", 1)):
            bad = copy.deepcopy(rows)
            bad[0][field] = value
            put(self.index, encoded(bad))
            with self.subTest(field=field, value=value), self.assertRaises(ValueError):
                self.run_tool("--out", self.output)
        for raw in (encoded(rows[:-1]), encoded(rows + rows[:1]), b"null",
                    encoded(rows).replace(b'"url":""', b'"url":"","url":""', 1)):
            put(self.index, raw)
            with self.assertRaises(ValueError):
                self.run_tool("--out", self.output)
        self.assertFalse(self.output.exists())
        with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            self.run_tool("--index", self.release / "index.json")

    def test_each_size_and_digest_is_checked(self):
        rows = self.prepare()
        for key in ("bytes", "installedBytes", "sha256", "indexSha256", "payloadSha256"):
            bad = copy.deepcopy(rows)
            bad[0][key] = bad[0][key] + 1 if type(bad[0][key]) is int else "a" * 64
            put(self.index, encoded(bad))
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, "mismatch"):
                self.run_tool("--out", self.output)
        self.assertFalse(self.output.exists())

    def test_missing_or_empty_required_license_detected_in_archive(self):
        rows = self.prepare()
        for row in rows:
            entries, notice = ooc.verify_archive(self.release / f"{row['id']}.ooc", row)
            required = (["runtime/LICENSE.txt", JPEG_NOTICE, DEFLATE_NOTICE, pack.CUDA_LICENSE,
                         "py/torch-2.8.0+cu128.dist-info/licenses/LICENSE", "extra/tqdm-4.67.1.dist-info/LICENCE"]
                        if row["id"] == "gpu-runtime" else ["upstream/LICENSE"])
            if row["id"] == "vggt-mu":
                required.extend(["licenses/DINOv3-LICENSE.md", "weights/vggtmu.pt"])
            if row["id"] == "flashsfm":
                required.append("upstream/NOTICE")
            for name in required:
                with self.subTest(component=row["id"], path=name):
                    removed = [e for e in entries if e["path"] != name]
                    empty = [dict(e, size=0) if e["path"] == name else e for e in entries]
                    self.assertTrue(list(pack.license_issues(row["id"], removed)))
                    self.assertTrue(list(pack.license_issues(row["id"], empty)))
            if row["id"] == "vggt-mu":
                changed = [dict(e, sha256="1" * 64) if e["path"] == pack.DINO_LICENSE else e for e in entries]
                self.assertIn("DINOv3", " ".join(distribute.distribution_issues(row["id"], changed, notice)))

    def test_even_matching_archive_hashes_cannot_hide_a_forged_notice(self):
        rows = self.prepare()
        pin = next(row for row in rows if row["id"] == "flashsfm")
        path = self.release / "flashsfm.ooc"
        plain = gzip.decompress(path.read_bytes())
        start = 8 + struct.unpack_from("<I", plain, 4)[0]
        table = json.loads(plain[8:start])
        entry = table["files"][0]
        body = plain[start + entry["size"]:]
        notice = plain[start:start + entry["size"]]
        for forged in (b"", b"Public release\n", notice + b"\n", notice + b"LOCAL BUILD ONLY\n",
                       notice.replace(b"upstream/LICENSE", b"wrong filename")):
            entry.update(size=len(forged), sha256=sha(forged))
            raw = encoded(table)
            new = gzip.compress(b"OOC1" + struct.pack("<I", len(raw)) + raw + forged + body)
            path.write_bytes(new)
            pin.update(bytes=len(new), installedBytes=len(forged + body), sha256=sha(new), indexSha256=sha(raw))
            put(self.index, encoded(rows))
            with self.assertRaisesRegex(ValueError, "NOTICE.txt"):
                self.run_tool("--out", self.output)
        self.assertFalse(self.output.exists())

    def test_output_must_be_new_separate_and_complete(self):
        self.prepare()
        existing = self.base / "existing"
        existing.mkdir()
        for output in (existing, self.index, self.release, self.release / "inside"):
            with self.subTest(output=output), self.assertRaises((OSError, ValueError)):
                self.run_tool("--out", output)
        self.assertEqual(list(existing.iterdir()), [])
        self.assertFalse((self.release / "inside").exists())
        self.run_tool("--out", self.output)
        with self.assertRaises(FileExistsError):
            self.run_tool("--out", self.output)
        with self.assertRaisesRegex(ValueError, "only six"):
            self.run_tool("--check-export")
        extra = put(self.output / "index.json")
        with self.assertRaisesRegex(ValueError, "only six"):
            self.run_tool("--check", source=self.output)
        extra.unlink()
        put(self.output / distribute.GUIDE, b"wrong")
        with self.assertRaisesRegex(ValueError, "guide|安装说明"):
            self.run_tool("--check", source=self.output)
        (self.output / distribute.GUIDE).unlink()
        with self.assertRaisesRegex(ValueError, "only six"):
            self.run_tool("--check-export", "--quark", PUBLIC_URL, source=self.output)
        put(self.release / "surprise.OOC")
        with self.assertRaisesRegex(ValueError, "exactly"):
            self.run_tool()
        (self.release / "surprise.OOC").unlink()
        (self.release / "instantgs.ooc").unlink()
        with self.assertRaisesRegex(ValueError, "exactly"):
            self.run_tool()

    def test_hard_links_are_never_accepted(self):
        self.prepare()
        for target in (self.release / "instantgs.ooc", self.index, self.cuda, self.license):
            alias = self.base / "alias"
            os.link(target, alias)
            with self.subTest(target=target), self.assertRaisesRegex(ValueError, "link"):
                if target in (self.cuda, self.license):
                    self.build(self.base / "new-build", *self.options)
                else:
                    self.run_tool("--out", self.output)
            alias.unlink()
        self.assertFalse(self.output.exists())

    def test_linked_source_or_output_ancestor_refused(self):
        self.prepare()
        alias = self.base / "alias"
        try:
            alias.symlink_to(self.release, target_is_directory=True)
        except OSError as error:
            self.skipTest(f"Creating a directory symlink is unavailable: {error}")
        with self.assertRaisesRegex(ValueError, "link"):
            self.run_tool(source=alias)
        with self.assertRaisesRegex(ValueError, "link"):
            self.run_tool("--out", alias / "new")
        self.assertFalse((self.release / "new").exists())

    def test_copy_rechecks_source_and_preserves_competing_output(self):
        self.prepare()
        before = snapshot(self.release)
        copy_and_hash = ooc.copy_and_hash

        def mutate(path, destination):
            if path.name == "vggt-mu.ooc":
                path.write_bytes(b"x" * path.stat().st_size)
            return copy_and_hash(path, destination)

        with patch.object(ooc, "copy_and_hash", side_effect=mutate), self.assertRaisesRegex(
                ValueError, "changed while copying"):
            self.run_tool("--out", self.output)
        self.assertFalse(self.output.exists())
        self.assertEqual(list(self.base.glob(".ooc-export-*")), [])
        put(self.release / "vggt-mu.ooc", before["vggt-mu.ooc"])

        def compete(path, destination=None):
            if not self.output.exists():
                put(self.output / "keep.txt", b"untouched")
            return copy_and_hash(path, destination)

        with patch.object(ooc, "copy_and_hash", side_effect=compete), self.assertRaises(FileExistsError):
            self.run_tool("--out", self.output)
        self.assertEqual(snapshot(self.output), {"keep.txt": b"untouched"})
        self.assertEqual(snapshot(self.release), before)
        self.assertEqual(list(self.base.glob(".ooc-export-*")), [])

    def test_bad_destination_is_not_published(self):
        self.prepare()
        copy_and_hash = ooc.copy_and_hash

        def corrupt_copy(path, destination=None):
            result = copy_and_hash(path, destination)
            if destination and path.name == "instantgs.ooc":
                destination.seek(0)
                destination.write(b"bad")
            return result

        with patch.object(ooc, "copy_and_hash", side_effect=corrupt_copy), self.assertRaisesRegex(
                ValueError, "read-back verification"):
            self.run_tool("--out", self.output)
        self.assertFalse(self.output.exists())
        self.assertEqual(list(self.base.glob(".ooc-export-*")), [])


class StreamTest(unittest.TestCase):
    def setUp(self):
        self.path = Path(self.enterContext(tempfile.TemporaryDirectory(dir=Path(__file__).parent))) / "test.ooc"
        self.payload = b"A" * 256 + b"XYZ"
        self.entry = dict(path="upstream/LICENSE", size=len(self.payload), sha256=sha(self.payload))
        self.table = dict(id="flashsfm", version=pack.VERSIONS["flashsfm"], files=[self.entry])
        self.raw = encoded(self.table)
        self.plain = b"OOC1" + struct.pack("<I", len(self.raw)) + self.raw + self.payload

    def verify(self, data, raw=None):
        self.path.write_bytes(data)
        return ooc.verify_archive(self.path, dict(id="flashsfm", version=pack.VERSIONS["flashsfm"],
                                                 bytes=len(data), installedBytes=len(self.payload),
                                                 sha256=sha(data), indexSha256=sha(raw or self.raw)))

    def test_strict_single_stream_and_member_hashes_across_tiny_buffers(self):
        compressed = gzip.compress(self.plain)
        for block in (1, 7, 31, 1024):
            with self.subTest(block=block), patch.object(ooc, "BLOCK", block):
                self.assertEqual(self.verify(compressed), ([self.entry], None))
                for data in (b"garbage", compressed[:-1], compressed + b"\x00", compressed + gzip.compress(b""),
                             gzip.compress(self.plain[:-1]), gzip.compress(self.plain + b"\x00"),
                             gzip.compress(self.plain[:-1] + b"1"), gzip.compress(b"OOC1\xff\xff\xff\xff"),
                             gzip.compress(b"X" + self.plain[1:]), gzip.compress(b"OOC1")):
                    with self.assertRaises(ValueError):
                        self.verify(data)

    def test_invalid_table_even_with_updated_compressed_and_table_pins(self):
        for table in (dict(self.table, version="wrong"), dict(self.table, id="vggt-mu"),
                      dict(self.table, files=[dict(self.entry, size=True)]), dict(self.table, files=[]),
                      dict(self.table, files=[dict(self.entry, path="../danger")]),
                      dict(self.table, files=[dict(self.entry, path="A"), dict(self.entry, path="a", size=0)]),
                      dict(self.table, files=[self.entry, self.entry]), dict(self.table, extra=True)):
            raw = encoded(table)
            with self.subTest(table=table), self.assertRaises(ValueError):
                self.verify(gzip.compress(b"OOC1" + struct.pack("<I", len(raw)) + raw + self.payload), raw)


if __name__ == "__main__":
    unittest.main()
