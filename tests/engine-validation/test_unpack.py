"""Small format regressions. No weights, GPU or proprietary fixtures required."""
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

import numpy as np

from unpack import NAMES, PACKED, header, unpack


class Conversion(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.source = Path(tmp.name) / "packed.ply"
        self.output = Path(tmp.name) / "canonical.ply"
        points = np.zeros(33, dtype=PACKED)
        points["rot_0"] = 1
        points["x"] = np.arange(len(points))
        points["f_rest_0"] = -3
        points["f_rest_44"] = 7
        powers = np.zeros((2, 45), dtype=np.int8)
        powers[:, 0] = [-1, 2]
        powers[:, 44] = [3, -2]
        self.packed = header(33, True) + points.tobytes() + powers.tobytes()
        self.source.write_bytes(self.packed)

    def test_signed_blocks_and_channels(self):
        self.assertEqual(unpack(self.source, self.output), 33)
        data = self.output.read_bytes()
        self.assertTrue(data.startswith(header(33, False)))
        rows = np.frombuffer(data, dtype="<f4", offset=len(header(33, False))).reshape(33, len(NAMES))
        np.testing.assert_array_equal(rows[:, 0], np.arange(33))
        np.testing.assert_array_equal(rows[-2:, 6], [-1.5, -12])
        np.testing.assert_array_equal(rows[-2:, 50], [56, 1.75])

    def test_reject_wrong_layout_and_truncation(self):
        for invalid in (self.packed[:-1], self.packed + b"X", self.packed.replace(b"char", b"uint", 1)):
            self.source.write_bytes(invalid)
            with self.assertRaises(ValueError):
                unpack(self.source, self.output)
            self.assertFalse(self.output.exists())

    def test_do_not_overwrite(self):
        with self.assertRaises(FileExistsError):
            unpack(self.source, self.source)
        self.assertEqual(self.source.read_bytes(), self.packed)

    def test_reject_invalid_parameters(self):
        for value in (np.inf, np.nan):
            bad = bytearray(self.packed)
            points = np.frombuffer(bad, dtype=PACKED, count=33, offset=len(header(33, True)))
            points["opacity"][-1] = value
            self.source.write_bytes(bad)
            with self.assertRaises(ValueError):
                unpack(self.source, self.output)
            self.assertFalse(self.output.exists())


if __name__ == "__main__":
    unittest.main()
