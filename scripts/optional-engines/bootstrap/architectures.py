"""CUDA 12.8 native images. Checking the build must never load a user DLL."""
import struct


TRAIN_ARCHES = ("8.0", "8.6", "8.9", "9.0", "10.0", "12.0")
SFM_ARCHES = ("7.5", *TRAIN_ARCHES)


def verify_images(image, arches):
    """Read the MSVC .nv_fatb section; each kernel module needs every target.

    This deliberately only accepts the pinned Windows toolchain's container.
    It's a build check, not a substitute for the OOC digest or runtime tests.
    """
    required = {int(arch.replace(".", "")) for arch in arches}
    try:
        pe = struct.unpack_from("<I", image, 60)[0]
        count, optional = struct.unpack_from("<H12xH", image, pe + 6)
        sections = pe + 24 + optional
        modules = 0
        for index in range(count):
            name, size, start = struct.unpack_from("<8s8xII", image, sections + index * 40)
            if name != b".nv_fatb":
                continue
            limit = start + size
            if limit > len(image):
                raise ValueError("Truncated CUDA section")
            while start < limit:
                if not image[start]:
                    if image[start:limit].strip(b"\0"):
                        raise ValueError("Invalid CUDA padding")
                    break
                magic, fmt, head, length = struct.unpack_from("<IHHQ", image, start)
                pos = start + head
                end = pos + length
                if magic != 0xBA55ED50 or fmt != 1 or head < 16 or end > limit:
                    raise ValueError("Invalid CUDA module")
                found = set()
                while pos < end:
                    kind, header, payload, arch = struct.unpack_from("<H2xIQ12xI", image, pos)
                    if header < 32 or not payload or pos + header + payload > end:
                        raise ValueError("Invalid CUDA image")
                    if kind == 2:
                        found.add(arch)
                    pos += header + payload
                if not required <= found:
                    raise ValueError(f"Missing CUDA targets: {sorted(required - found)}")
                modules += 1
                start = (end + 15) & ~15
        if not modules:
            raise ValueError("No CUDA modules found")
        return modules
    except (struct.error, OverflowError) as exc:
        raise ValueError("Invalid CUDA section") from exc
