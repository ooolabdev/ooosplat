"""Local regression tests for input handling. No compiler, GPU, or network required."""
import hashlib
import io
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
from fetch import fetch
from prepare import HERE, LOCK, unpack


class BootstrapTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.file = self.folder / "pkg+test.whl"
        self.part = self.folder / "pkg+test.whl.part"
        self.spec = ("https://example.invalid/pkg%2Btest.whl", hashlib.sha256(b"abcd").hexdigest(), 4)
        mock_opener = patch("urllib.request.build_opener")
        self.opener = mock_opener.start()
        self.addCleanup(mock_opener.stop)

    def test_complete_files_never_download_again(self):
        self.file.write_bytes(b"abcd")
        self.assertEqual(fetch(self.folder, *self.spec), self.file)
        self.file.write_bytes(b"abce")
        with self.assertRaises(ValueError):
            fetch(self.folder, *self.spec)
        self.assertEqual(self.file.read_bytes(), b"abce")
        self.opener.assert_not_called()

    def test_offline_requires_complete_input(self):
        self.part.write_bytes(b"ab")
        with self.assertRaises(FileNotFoundError):
            fetch(self.folder, *self.spec, offline=True)
        self.assertEqual(self.part.read_bytes(), b"ab")
        self.opener.assert_not_called()

    def test_resume_validates_range_and_digest(self):
        self.part.write_bytes(b"ab")
        for status, content_range, data in ((200, None, b"abcd"), (206, "bytes 1-2/4", b"bc")):
            response = io.BytesIO(data)
            response.status, response.headers = status, {"Content-Range": content_range}
            self.opener.return_value.open.return_value = response
            with self.assertRaises(ValueError):
                fetch(self.folder, *self.spec)
            self.assertEqual(self.part.read_bytes(), b"ab")
        response = io.BytesIO(b"cd")
        response.status, response.headers = 206, {"Content-Range": "bytes 2-3/4"}
        self.opener.return_value.open.return_value = response
        self.assertEqual(fetch(self.folder, *self.spec).read_bytes(), b"abcd")
        request = self.opener.return_value.open.call_args.args[0]
        self.assertEqual(request.get_header("Range"), "bytes=2-")
        self.assertFalse(self.part.exists())

    def test_complete_partial_file_is_verified_without_network(self):
        self.part.write_bytes(b"abcd")
        self.assertEqual(fetch(self.folder, *self.spec), self.file)
        self.opener.assert_not_called()

    def test_source_commit_and_archive_paths(self):
        archive = self.folder / ("1" * 40)
        for n, (comment, entry) in enumerate((("2" * 40, "ok"), (archive.name, "../escape"))):
            with zipfile.ZipFile(archive, "w") as package:
                package.comment = comment.encode()
                package.writestr(f"repository-{archive.name}/{entry}", b"data")
            with self.assertRaises(ValueError):
                unpack([archive], self.folder / str(n), strip=True, source=True)
        self.assertFalse((self.folder / "escape").exists())

    def test_locked_validation_inputs(self):
        validation = HERE.parents[2] / "tests/engine-validation"
        readme = (validation / "README.md").read_text(encoding="utf-8")
        for name, digest in LOCK["patches"].items():
            data = (validation / name).read_bytes().replace(b"\r\n", b"\n")
            self.assertEqual(hashlib.sha256(data).hexdigest(), digest)
        for group in ("fs", "igs", "mu"):
            self.assertIn(LOCK["downloads"][group][0]["url"].split("/")[-1], readme)
        for group in ("py", "weights"):
            self.assertIn(LOCK["downloads"][group][0]["sha256"], readme)


if __name__ == "__main__":
    unittest.main()
