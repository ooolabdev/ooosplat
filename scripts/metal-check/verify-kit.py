"""Independently exercise the two packaged Apple Silicon diagnostic kits."""

import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import stat
import struct
import subprocess
import sys
import tempfile
import unicodedata
import zipfile


GRAPH = "bundle/models/moge2-vitb-normal/model.onnx"
SUMS = "SHA256SUMS"
GUIDE = "使用说明.txt"
PATH = "/usr/bin:/bin:/usr/sbin:/sbin"
SANDBOX = '''(version 1)
(allow default)
(deny network*)
(deny file-read* (subpath "/Applications/OOOSplat.app"))'''
COUNTS = set("""
    elapsedMs width height validDepthPixels pairedNormalPixels dawnAdapterCount
    gpuComputeNodes views points dispatches pairs correctedPairs peakBufferBytes
    uploadedViews uploadedViewBytes decodedViews maxCandidates candidateLinks
    guardPairs guardVetoes guardUnverified computeMs commonPixels
""".split())
LABELS = {
    "provider": {"WebGPU"},
    "dawnBackend": {"Metal"},
    "bindingEvidence": {"metalAllocation"},
    "backend": {"Metal"},
    "policy": {"bounded64V2"},
    "nativeStage": {"provider", "device", "session", "matMul", "prediction"},
    "nativePhase": {"enter", "returned", "failed"},
}


class VerificationError(Exception):
    pass


def require(condition, explanation):
    if not condition:
        raise VerificationError(explanation)


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def unique_object(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs), "Duplicate JSON report key")
    return result


def sums(path):
    entries = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        match = re.fullmatch(r"([0-9a-f]{64})  (.+)", line)
        require(match is not None, "Malformed SHA256SUMS")
        checksum, name = match.groups()
        require(name not in entries, "Duplicate SHA256SUMS entry")
        entries[name] = checksum
    return entries


def unpack(dist, variant, scratch):
    stem = f"OOOSplat-Metal-arm64-{variant}"
    archive = dist / variant / (stem + ".zip")
    sidecar = archive.with_name(SUMS)
    require({p.name for p in archive.parent.iterdir()} == {archive.name, SUMS},
            f"{variant} distribution has unexpected files")
    require(sums(sidecar) == {archive.name: digest(archive)},
            f"{variant} archive checksum mismatch")
    root = scratch / stem
    root.mkdir()
    names = set()
    files = {}
    executables = set()
    with zipfile.ZipFile(archive) as payload:
        for member in payload.infolist():
            parts = member.orig_filename.split("/")
            mode = member.external_attr >> 16
            require(len(parts) > 1 and parts[0] == stem and
                    all(p not in ("", ".", "..") and not re.search(r"[:\\\x00-\x1f]", p) for p in parts) and
                    stat.S_IFMT(mode) in (0, stat.S_IFREG), "Unsafe ZIP member")
            relative = "/".join(parts[1:])
            key = unicodedata.normalize("NFC", relative).casefold()
            require(key not in names, "Duplicate ZIP member")
            names.add(key)
            destination = root.joinpath(*parts[1:])
            destination.parent.mkdir(parents=True, exist_ok=True)
            with payload.open(member) as source, destination.open("xb") as target:
                shutil.copyfileobj(source, target)
            if mode & stat.S_IXUSR:
                destination.chmod(0o700)
                executables.add(relative)
            files[relative] = digest(destination)
    contents = {name: checksum for name, checksum in files.items() if name != SUMS}
    require(sums(root / SUMS) == contents, f"{variant} kit inventory mismatch")
    require({"Run.command", "metal_check"} <= executables,
            f"{variant} launcher or driver lost its executable mode")
    return root, contents, executables


def run(work, env, *args, timeout=10):
    # Restrict each child tree locally. The launcher can only see the synthetic
    # installation in HOME as a model source and cannot contact a network.
    with subprocess.Popen(
        ["/usr/bin/sandbox-exec", "-p", SANDBOX, *args],
        cwd=work, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT, start_new_session=True,
    ) as child:
        try:
            output, _ = child.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            os.killpg(child.pid, signal.SIGKILL)
            child.wait()
            raise VerificationError("Diagnostic process group timed out") from None
        return child.returncode, output


def count(value):
    return type(value) is int and 0 <= value <= 2**53 - 1


def verify_stage(value, children=()):
    require(isinstance(value, dict) and {"status", "code", "elapsedMs", *children} <= value.keys(),
            "Missing diagnostic stage fields")
    require(value["status"] in ("PASS", "FAIL") and isinstance(value["code"], str) and
            re.fullmatch(r"[a-z][a-z_]{0,47}", value["code"]) and
            (value["status"] == "PASS") == (value["code"] == "ok"), "Invalid diagnostic status")
    for key, item in value.items():
        if key in ("status", "code", *children):
            continue
        if key in COUNTS:
            valid = count(item)
        elif key in LABELS:
            valid = isinstance(item, str) and item in LABELS[key]
        elif key in ("physicalDeviceVerified", "sameSchedule", "exactOutput"):
            valid = type(item) is bool
        elif key == "exitCode":
            valid = item is None or (count(item) and item <= 255)
        elif key in ("validIou", "normalizedDepthMae", "meanNormalDegrees"):
            valid = type(item) in (int, float) and math.isfinite(item) and item >= 0
        else:
            valid = False
        require(valid, "Report contains an unexpected value or private field")


def passed(stage):
    return stage["status"] == "PASS"


def verify_maps(stage, width, height):
    require((stage.get("width"), stage.get("height")) == (width, height) and
            0 < stage.get("pairedNormalPixels", 0) <= stage.get("validDepthPixels", 0) <= width * height,
            "Depth/normal map summary is invalid")


def verify_report(report, rc, sample):
    require(isinstance(report, dict) and set(report) == {
        "schemaVersion", "chip", "status", "elapsedMs", "inventory", "inference", "geometry",
    } and type(report["schemaVersion"]) is int and report["schemaVersion"] == 1 and count(report["elapsedMs"]),
            "Invalid report envelope")
    chip = report["chip"]
    require(chip is None or isinstance(chip, str) and re.fullmatch(
        r"Apple (?:Silicon|[MA][0-9]{1,2}(?: Pro| Max| Ultra| Bionic|X|Z)?)", chip),
        "Report contains an unrecognized device label")
    inventory, inference, geometry = (report[k] for k in ("inventory", "inference", "geometry"))
    verify_stage(inventory)
    inference_children = ("resources", "sample", "probe", "cpu", "gpu", "parity")
    verify_stage(inference, inference_children)
    for key in inference_children:
        verify_stage(inference[key])
    verify_stage(geometry, ("fixture", "freeSpace", "votes"))
    verify_stage(geometry["fixture"])
    operations = (geometry["freeSpace"], geometry["votes"])
    for operation in operations:
        verify_stage(operation, ("cpu", "metal"))
        verify_stage(operation["cpu"])
        verify_stage(operation["metal"])
    overall = all(passed(stage) for stage in (inventory, inference, geometry))
    require(report["status"] == ("PASS" if overall else "FAIL") and rc == (0 if overall else 1),
            "Driver exit and report disagree")
    print("Checks: CPU={}, CPU free-space={}, CPU votes={}, Metal inventory={}, probe={}, model={}, parity={}, free-space={}, votes={}".format(
        inference["cpu"]["code"], operations[0]["cpu"]["code"], operations[1]["cpu"]["code"],
        inventory["code"], inference["probe"]["code"], inference["gpu"]["code"], inference["parity"]["code"],
        operations[0]["metal"]["code"], operations[1]["metal"]["code"],
    ))
    require(all(passed(inference[key]) for key in ("resources", "sample", "cpu")),
            "CPU inference failed in the extracted kit")
    with sample.open("rb") as source:
        header = source.read(24)
    require(len(header) == 24 and header[:8] == b"\x89PNG\r\n\x1a\n" and header[12:16] == b"IHDR",
            "Packaged sample has an invalid PNG header")
    width, height = struct.unpack(">II", header[16:24])
    require(0 < width * height <= 4_000_000, "Packaged sample dimensions are invalid")
    scale = min(1., 1064 / max(width, height))
    width, height = (max(1, math.floor(edge * scale + .5)) for edge in (width, height))
    verify_maps(inference["cpu"], width, height)
    require(passed(geometry["fixture"]) and all(passed(op["cpu"]) for op in operations),
            "CPU geometry reference failed in the extracted kit")
    print("CPU inference and map validation: PASS; CPU geometry references: PASS")

    if not passed(inventory) and inventory["code"] == "metal_inventory_unavailable":
        require(chip is None and rc == 1 and not passed(inference) and not passed(geometry) and
                inference["probe"]["code"] == "no_metal_device" and
                inference["gpu"]["code"] == "probe_failed" and inference["parity"]["code"] == "gpu_failed" and
                all(not passed(op) and op["metal"]["code"] == "no_metal_device" for op in operations),
                "Inconsistent Metal-unavailable report")
        print("Metal inference: UNAVAILABLE; Metal geometry: UNAVAILABLE (inventory unavailable)")
        return

    require(overall and chip is not None and all(passed(inference[key]) for key in inference_children),
            "Metal check reported a device or execution failure")
    for key in ("probe", "gpu"):
        stage = inference[key]
        require(stage.get("physicalDeviceVerified") is True and stage.get("gpuComputeNodes", 0) > 0 and
                stage.get("dawnAdapterCount") == 1 and stage.get("dawnBackend") == "Metal" and
                stage.get("provider") == "WebGPU" and stage.get("bindingEvidence") == "metalAllocation",
                "Missing proof of actual Metal inference")
    verify_maps(inference["gpu"], width, height)
    parity = inference["parity"]
    require(0 < parity.get("commonPixels", 0) <= width * height and .98 <= parity.get("validIou", 0) <= 1 and
            parity.get("normalizedDepthMae", 1) <= .01 and parity.get("meanNormalDegrees", 180) <= 3,
            "Metal inference parity failed")
    for op in operations:
        metal = op["metal"]
        require(passed(op) and passed(metal) and op.get("sameSchedule") is True and op.get("exactOutput") is True and
                metal.get("backend") == "Metal" and metal.get("dispatches", 0) > 0,
                "Missing proof of actual Metal geometry")
    print("Metal inference: PASS; Metal geometry: PASS")


def verify(dist, scratch):
    lite, lite_files, lite_exec = unpack(dist, "lite", scratch)
    full, full_files, full_exec = unpack(dist, "full", scratch)
    require(full_files.keys() - lite_files.keys() == {GRAPH} and
            lite_files.keys() - full_files.keys() == {"REUSE_MODEL"} and
            {key for key in lite_files.keys() & full_files.keys() if lite_files[key] != full_files[key]} == {GUIDE} and
            lite_exec == full_exec, "Full and lite kit payloads differ unexpectedly")
    lock = Path(__file__).resolve().parents[2] / "engines/inference-runtime.json"
    model = json.loads(lock.read_bytes())["model"]
    require(full_files[GRAPH] == model["sha256"] and (full / GRAPH).stat().st_size == model["size"] and
            (lite / "REUSE_MODEL").read_bytes() == (model["sha256"] + "\n").encode("ascii") and
            not (lite / GRAPH).exists(), "Model asset identity mismatch")
    home, temp = scratch / "home", scratch / "tmp"
    fake_model = home / "Applications/OOOSplat.app/Contents/Resources/engines/inference" / GRAPH
    fake_model.parent.mkdir(parents=True)
    temp.mkdir()
    shutil.copyfile(full / GRAPH, fake_model)
    env = {"PATH": PATH, "HOME": str(home), "TMPDIR": str(temp), "OOOSPLAT_METAL_CHECK_NO_FINDER": "1"}

    negative = scratch / "no-clobber"
    negative.mkdir()
    output = negative / "RESULT.json"
    sentinel = b"existing result must be preserved\n"
    output.write_bytes(sentinel)
    rc, log = run(lite, env, lite / "metal_check", output)
    require(rc == 2 and b"result_already_exists" in log and output.read_bytes() == sentinel and
            list(negative.iterdir()) == [output], "Driver did not protect an existing report")

    require(not any(lite.glob("Run-*")), "The lite archive contains an old diagnostic run")
    rc, _ = run(lite, env, lite / "Run.command", timeout=28 * 60)
    reports = list(lite.glob("Run-*/RESULT.json"))
    require(len(reports) == 1 and reports[0].is_file() and not reports[0].is_symlink()
            and not reports[0].parent.is_symlink() and reports[0].stat().st_size <= 64 * 1024,
            f"Offline launcher did not produce a report (exit {rc})")
    reused = lite / GRAPH
    require(reused.is_file() and not reused.is_symlink() and not reused.samefile(fake_model) and
            digest(reused) == digest(fake_model) == model["sha256"], "Lite did not copy the authorized model")
    print("Two ZIPs, model reuse, and existing-report protection: PASS")
    verify_report(json.loads(reports[0].read_bytes(), object_pairs_hook=unique_object), rc, lite / "sample.png")


def main():
    try:
        require(len(sys.argv) == 2, "Usage: verify-kit.py DIST")
        require(platform.system() == "Darwin" and platform.machine() == "arm64" and
                int(platform.mac_ver()[0].split(".")[0]) >= 15, "Requires arm64 macOS 15 or newer")
        with tempfile.TemporaryDirectory(prefix="ooosplat-metal-verify-") as directory:
            verify(Path(sys.argv[1]).resolve(strict=True), Path(directory).resolve())
    except VerificationError as error:
        print(f"Metal kit verification failed: {error}", file=sys.stderr)
        return 1
    except (OSError, ValueError, KeyError, TypeError, OverflowError, zipfile.BadZipFile):
        print("Metal kit verification failed: unreadable package, report or local sandbox", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
