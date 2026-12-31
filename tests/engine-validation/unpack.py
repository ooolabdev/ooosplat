"""Convert only the pinned InstantGS SH3 block-coded layout. Never overwrite a model."""
import argparse
from pathlib import Path

import numpy as np

SH = [f"f_rest_{i}" for i in range(45)]
NAMES = ["x", "y", "z", *(f"f_dc_{i}" for i in range(3)), *SH, "opacity",
         *(f"scale_{i}" for i in range(3)), *(f"rot_{i}" for i in range(4))]
PACKED = np.dtype([(name, "i1" if name in SH else "<f4") for name in NAMES])


def header(count, packed):
    lines = ["ply", "format binary_little_endian 1.0", f"element vertex {count}"]
    for name in NAMES:
        kind = "char" if packed and name in SH else "float"
        lines.append(f"property {kind} {name}")
    if packed:
        lines.append(f"element f_rest_exponent {(count + 31) // 32}")
        lines.extend(f"property char {name}" for name in SH)
    return ("\n".join(lines) + "\nend_header\n").encode("ascii")


def unpack(source, dest):
    with source.open("rb") as stream:
        stream.readline(128)
        stream.readline(128)
        n = int(stream.readline(128).split()[-1])
        stream.seek(0)
        h = header(n, True)
        blocks = (n + 31) // 32
        if n < 1 or stream.read(len(h)) != h or source.stat().st_size != len(h) + n * PACKED.itemsize + blocks * 45:
            raise ValueError("Not the exact InstantGS SH3 layout")
        points = np.memmap(stream, mode="r", dtype=PACKED, offset=len(h), shape=(n,))
        powers = np.memmap(stream, mode="r", dtype="i1", offset=len(h) + n * PACKED.itemsize, shape=(blocks, 45))
        with dest.open("xb") as output:
            try:
                output.write(header(n, False))
                for start in range(0, n, 32768):
                    rows = points[start:start + 32768]
                    data = np.column_stack([rows[key] for key in NAMES]).astype("<f4", copy=False)
                    exp = powers[np.arange(start, start + len(rows)) // 32]
                    data[:, 6:51] = np.ldexp(data[:, 6:51], exp)
                    if not np.isfinite(data).all() or not np.all(np.any(data[:, -4:] != 0, axis=1)):
                        raise ValueError("Invalid Gaussian parameters")
                    data.tofile(output)
            except BaseException:
                output.close()
                dest.unlink()
                raise
    return n


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("dest", type=Path)
    args = parser.parse_args()
    print("Vertices:", unpack(args.source, args.dest))
