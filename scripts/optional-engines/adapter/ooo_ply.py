"""Expand only the pinned InstantGS SH3 block layout into a float32 PLY."""

import math
import os
from struct import Struct


SH = [f"f_rest_{i}" for i in range(45)]
NAMES = ["x", "y", "z", *(f"f_dc_{i}" for i in range(3)), *SH, "opacity",
         *(f"scale_{i}" for i in range(3)), *(f"rot_{i}" for i in range(4))]
PACKED = Struct("<6f45b8f")
EXPONENTS = Struct("<45b")
FLOATS = Struct("<59f")
BLOCK = 32


def header(count, packed):
    lines = ["ply", "format binary_little_endian 1.0", f"element vertex {count}"]
    for name in NAMES:
        kind = "char" if packed and name in SH else "float"
        lines.append(f"property {kind} {name}")
    if packed:
        lines.append(f"element f_rest_exponent {(count + BLOCK - 1) // BLOCK}")
        lines.extend(f"property char {name}" for name in SH)
    return ("\n".join(lines) + "\nend_header\n").encode("ascii")


def unpack(source, destination):
    """Validate the complete layout before creating a destination. Never overwrite."""
    with source.open("rb") as stream:
        stream.readline(128)
        stream.readline(128)
        count = stream.readline(128).removeprefix(b"element vertex ").rstrip(b"\n")
        if not count.isdigit() or not 0 < int(count) < 2**64:
            raise ValueError("Invalid InstantGS vertex count")
        count = int(count)
        stream.seek(0)
        expected = header(count, True)
        power_offset = len(expected) + PACKED.size * count
        power_bytes = EXPONENTS.size * ((count + BLOCK - 1) // BLOCK)
        if (stream.read(len(expected)) != expected
                or os.fstat(stream.fileno()).st_size != power_offset + power_bytes):
            raise ValueError("Not the exact InstantGS SH3 layout")
        # Only the exponent table is needed alongside the vertex stream
        # (45 bytes per 32 vertices). Codes and powers are both signed.
        stream.seek(power_offset)
        powers = stream.read(power_bytes)
        stream.seek(len(expected))
        output = destination.open("xb")
        try:
            with output:
                output.write(header(count, False))
                for block, exponent in enumerate(EXPONENTS.iter_unpack(powers)):
                    size = PACKED.size * min(BLOCK, count - block * BLOCK)
                    for row in PACKED.iter_unpack(stream.read(size)):
                        if not all(map(math.isfinite, row[:6] + row[-8:])) or not any(row[-4:]):
                            raise ValueError("Invalid InstantGS Gaussian parameters")
                        try:
                            output.write(FLOATS.pack(*row[:6], *map(math.ldexp, row[6:51], exponent), *row[-8:]))
                        except OverflowError as error:
                            raise ValueError("InstantGS SH coefficient exceeds float32") from error
                if stream.tell() != power_offset:
                    raise ValueError("Truncated InstantGS PLY")
        except BaseException:
            destination.unlink()
            raise
    return count
