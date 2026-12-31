"""Offline format checks. Requires only the Python standard library."""

from importlib.util import module_from_spec, spec_from_file_location
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest


HERE = Path(__file__).resolve().parent
spec = spec_from_file_location("ooo_ply", HERE / "adapter" / "ooo_ply.py")
ply = module_from_spec(spec)
spec.loader.exec_module(ply)


def fixture_header(count, packed):
    names = ["x", "y", "z", "f_dc_0", "f_dc_1", "f_dc_2"]
    rest = [f"f_rest_{index}" for index in range(45)]
    tail = ["opacity", "scale_0", "scale_1", "scale_2", "rot_0", "rot_1", "rot_2", "rot_3"]
    text = f"ply\nformat binary_little_endian 1.0\nelement vertex {count}\n"
    text += "".join(f"property float {name}\n" for name in names)
    text += "".join(f"property {'char' if packed else 'float'} {name}\n" for name in rest)
    text += "".join(f"property float {name}\n" for name in tail)
    if packed:
        text += f"element f_rest_exponent {(count + 31) // 32}\n"
        text += "".join(f"property char {name}\n" for name in rest)
    return (text + "end_header\n").encode("ascii")


class InstantGSPly(unittest.TestCase):
    def setUp(self):
        temp = self.enterContext(TemporaryDirectory(dir=HERE))
        self.source = Path(temp) / "packed.ply"
        self.result = Path(temp) / "final.ply"
        self.row = struct.Struct("<6f45b8f")
        codes = [-3] + list(range(-21, 22)) + [7]
        self.vertices = b"".join(self.row.pack(i, -1, 2, 0.5, -4, 3, *codes, -2, 4, 5, 6, 1, 0, 0, 0)
                                 for i in range(33))
        self.powers = struct.pack("<b43xbb43xb", -1, 3, 2, -2)
        self.packed = fixture_header(33, True) + self.vertices + self.powers
        self.source.write_bytes(self.packed)

    def test_expands_signed_codes_per_channel_and_block(self):
        self.assertEqual(ply.unpack(self.source, self.result), 33)
        data = self.result.read_bytes()
        expected = fixture_header(33, False)
        self.assertTrue(data.startswith(expected))
        rows = list(struct.iter_unpack("<59f", data[len(expected):]))
        self.assertEqual(len(rows), 33)
        for i, row in enumerate(rows):
            self.assertEqual(row[:6], (i, -1, 2, 0.5, -4, 3))
            self.assertEqual(row[6], -1.5 if i < 32 else -12)
            self.assertEqual(row[7:50], tuple(range(-21, 22)))
            self.assertEqual(row[50], 56 if i < 32 else 1.75)
            self.assertEqual(row[51:], (-2, 4, 5, 6, 1, 0, 0, 0))

    def test_rejects_other_layouts_truncation_and_trailing_bytes(self):
        data = self.packed
        for invalid in (b"", fixture_header(0, True), data[:-1], data + b"x",
                        data.replace(b"char", b"uint", 1), data.replace(b"f_rest_0", b"f_rest_1", 1),
                        data.replace(b"exponent 2", b"exponent 1"), data.replace(b"\n", b"\r\n")):
            self.source.write_bytes(invalid)
            with self.assertRaises(ValueError):
                ply.unpack(self.source, self.result)
            self.assertFalse(self.result.exists())

    def test_invalid_final_vertex_never_leaves_partial_output(self):
        last = len(fixture_header(33, True)) + 32 * self.row.size
        for offset, fmt, value in ((0, "f", float("inf")), (69, "f", float("nan")), (85, "f", 0),
                                   (self.row.size + 45, "b", 127)):
            data = bytearray(self.packed)
            struct.pack_into("<" + fmt, data, last + offset, value)
            self.source.write_bytes(data)
            with self.assertRaises(ValueError):
                ply.unpack(self.source, self.result)
            self.assertFalse(self.result.exists())

    def test_no_overwrite(self):
        self.result.write_bytes(b"existing")
        for dest in (self.source, self.result):
            with self.assertRaises(FileExistsError):
                ply.unpack(self.source, dest)
        self.assertEqual(self.source.read_bytes(), self.packed)
        self.assertEqual(self.result.read_bytes(), b"existing")


if __name__ == "__main__":
    unittest.main()
