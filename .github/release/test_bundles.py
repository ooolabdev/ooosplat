import hashlib
import io
import stat
import tempfile
import unittest
import warnings
import zipfile
from pathlib import Path
from unittest.mock import patch

import bundles

VERSION = "0.9.2"
WINDOWS = "OOOSplat-0.9.2-x64-windows.exe"
MACOS = "OOOSplat-0.9.2-arm64-macos.dmg"
APP = "OOOSplat-0.9.2-arm64-macos.app.zip"
UBUNTU = "OOOSplat-0.9.2-x64-linux.deb"
SUMS = "SHA256SUMS.txt"


def sha(data):
    return hashlib.sha256(data).hexdigest()


def checksums(files):
    return "".join(f"{sha(data)}  {name}\n" for name, data in files).encode()


def archive(files, sums=None, compression=zipfile.ZIP_DEFLATED):
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w", compression) as bundle:
        for name, data in files:
            bundle.writestr(name, data)
        bundle.writestr(SUMS, checksums(files) if sums is None else sums)
    return buffer.getvalue()


class BundleTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.output = self.root / "out"
        self.output.mkdir()
        self.zipped = self.root / "artifact.zip"

    def extract(self, data, platform="windows", digest=None):
        self.zipped.write_bytes(data)
        expected = "sha256:" + sha(data) if digest is None else digest
        return bundles.extract(self.zipped, self.output, VERSION, platform, expected)

    def reject(self, data, *args):
        with self.assertRaises(ValueError):
            self.extract(data, *args)
        self.assertEqual(list(self.output.iterdir()), [])

    def test_native_installers_and_no_mac_sidecar(self):
        for platform, name in (("windows", WINDOWS), ("macos", MACOS), ("ubuntu", UBUNTU)):
            with self.subTest(platform=platform):
                payload = b"test installer" * 8
                files = [(APP, b"opaque app archive")] if platform == "macos" else []
                files.append((name, payload))
                data = archive(files, compression=zipfile.ZIP_STORED if platform == "ubuntu" else zipfile.ZIP_DEFLATED)
                self.assertEqual(bundles.installer_name(VERSION, platform), name)
                target, digest = self.extract(data, platform)
                self.assertEqual(target, self.output / name)
                self.assertEqual(list(self.output.iterdir()), [target])
                self.assertEqual(target.read_bytes(), payload)
                self.assertEqual(digest, sha(payload))
                self.assertNotEqual(digest, sha(data))
                target.unlink()

    def test_reject_wrong_release_platform_and_digest_before_writing(self):
        data = archive([(WINDOWS, b"x")])
        for platform in ("linux", "Windows", "ubuntu", "macos"):
            self.reject(data, platform)
        for version in ("../x", "0.9.2/sub", "0.9.2\\bad", "0.9.2:alias", "v0.9.2"):
            with self.assertRaises(ValueError):
                bundles.installer_name(version, "windows")
        for digest in (sha(data), "sha256:" + sha(b"x"), "", "sha256:" + sha(data) + "\n"):
            self.reject(data, "windows", digest)
        self.reject(b"not a ZIP")
        self.reject(archive([(WINDOWS.replace("0.9.2", "0.9.1"), b"x")]))

    def test_exact_members_and_regular_files_only(self):
        files = [(WINDOWS, b"payload")]
        table = checksums(files)
        for bad in ("../escaped", "/absolute", "sub/" + WINDOWS, "sub\\" + WINDOWS,
                    WINDOWS.lower(), WINDOWS + ".", WINDOWS + ":ads", "extra", "folder/"):
            self.reject(archive(files + [(bad, b"x")], table))
        self.assertFalse((self.root / "escaped").exists())
        with warnings.catch_warnings():
            warnings.simplefilter("ignore", UserWarning)
            self.reject(archive(files * 2, table))
            self.reject(archive(files + [(SUMS, table)], table))
        for attrs in (stat.S_IFLNK << 16, stat.S_IFIFO << 16, stat.S_IFDIR << 16, 0x10, 0x400):
            info = zipfile.ZipInfo(WINDOWS)
            info.external_attr = attrs
            self.reject(archive([(info, b"payload")], table))
        decorated = archive([(WINDOWS + "_tail", b"payload")], table)
        self.reject(decorated.replace(b"_tail", b"\x00tail"))

    def test_full_checksum_inventory_and_payloads(self):
        files = [(APP, b"sidecar"), (MACOS, b"installer")]
        table = checksums(files)
        for bad in (b"", table * 2, checksums(files[1:]), table + b"garbage\n",
                    table.replace(APP.encode(), b"extra"), table.replace(b"  ", b" "),
                    table.replace(sha(b"installer").encode(), sha(b"sidecar").encode())):
            self.reject(archive(files, bad), "macos")
        self.reject(archive(files[1:]), "macos")
        self.reject(archive([(APP, b"altered"), files[1]], table), "macos")
        self.reject(archive([files[0], (MACOS, b"altered")], table), "macos")
        corrupt = archive(files, compression=zipfile.ZIP_STORED).replace(b"installer", b"corrupted")
        self.reject(corrupt, "macos")

    def test_bounds_and_no_overwrite(self):
        data = archive([(WINDOWS, b"payload")])
        self.reject(archive([(WINDOWS, b"")]))
        for field in ("_MAX_FILE", "_MAX_ARCHIVE", "_MAX_SUMS"):
            with patch.object(bundles, field, 3):
                self.reject(data)
        target = self.output / WINDOWS
        target.write_bytes(b"keep")
        with self.assertRaises(ValueError):
            self.extract(data)
        self.assertEqual(target.read_bytes(), b"keep")
