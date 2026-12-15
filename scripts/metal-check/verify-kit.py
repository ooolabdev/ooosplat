"""Independently exercise the two packaged Apple Silicon diagnostic kits."""

import hashlib
import json
import math
import os
from pathlib import Path
import platform
import plistlib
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


APP = "OOOSplat Metal Check.app"
RESOURCES = "Contents/Resources"
SIGNATURE = "Contents/_CodeSignature/"
LAUNCHER = "Contents/MacOS/OOOSplatMetalCheck"
DRIVER = "Contents/Helpers/metal_check"
WORKER = "Contents/Helpers/ooo-splat-inference-webgpu"
MACH_O_FILES = (
    LAUNCHER, DRIVER, WORKER,
    "Contents/Frameworks/libonnxruntime.1.24.4.dylib",
    "Contents/Frameworks/libonnxruntime_providers_webgpu.dylib",
)
MACH_O_MAGIC = {
    bytes.fromhex(magic) for magic in (
        "feedface", "cefaedfe", "feedfacf", "cffaedfe",
        "cafebabe", "bebafeca", "cafebabf", "bfbafeca",
    )
}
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
GEOMETRY_FIXTURES = {
    "geometry": (4, 128, 97, 65),
    "geometryBenchmark": (8, 65536, 512, 320),
}
DIAGNOSTIC_STAGES = set("""
    verifyPlugin resolveTarget ortLoad ortConfigure ortCommit ortCurrent setLogLevel
    registerEpLibrary probeDevices probeConfigure probeSession probeEvidence
    modelDevices modelConfigure modelSession modelEvidence unregisterEpLibrary
""".split())
MODEL_TIMINGS = {"mogeSession", "mogePrediction"}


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
    archive = dist / variant / f"OOOSplat-Metal-v2-arm64-{variant}.zip"
    sidecar = archive.with_name(SUMS)
    require(not archive.parent.is_symlink() and
            {p.name for p in archive.parent.iterdir()} == {archive.name, SUMS} and
            all(path.is_file() and not path.is_symlink() for path in (archive, sidecar)),
            f"{variant} distribution has unexpected files")
    require(sums(sidecar) == {archive.name: digest(archive)},
            f"{variant} archive checksum mismatch")
    root = scratch / variant / APP
    root.mkdir(parents=True)
    names = set()
    files = {}
    executables = {}
    with zipfile.ZipFile(archive) as payload:
        for member in payload.infolist():
            parts = member.orig_filename.split("/")
            mode = member.external_attr >> 16
            require(len(parts) > 2 and parts[:2] == [APP, "Contents"] and
                    all(p not in ("", ".", "..") and not re.search(r"[:\\\x00-\x1f]", p) for p in parts) and
                    stat.S_IFMT(mode) in (0, stat.S_IFREG), "Unsafe ZIP member")
            relative = "/".join(parts[1:])
            key = unicodedata.normalize("NFC", relative).casefold()
            require(key not in names, "Duplicate ZIP member")
            names.add(key)
            in_resources = relative.startswith(f"{RESOURCES}/")
            require(in_resources or relative in MACH_O_FILES or relative == "Contents/Info.plist" or
                    relative.startswith(SIGNATURE), "Unexpected app payload")
            execute = mode & 0o111
            require(not in_resources or not execute, "Executable found in app resources")
            destination = root.joinpath(*parts[1:])
            destination.parent.mkdir(parents=True, exist_ok=True)
            with payload.open(member) as source, destination.open("xb") as target:
                shutil.copyfileobj(source, target)
            if execute:
                destination.chmod(0o600 | execute)
                executables[relative] = execute
            with destination.open("rb") as source:
                require((source.read(4) in MACH_O_MAGIC) == (relative in MACH_O_FILES),
                        "Unexpected Mach-O placement or missing Mach-O header")
            files[relative] = digest(destination)
    require({*MACH_O_FILES, "Contents/Info.plist", f"{SIGNATURE}CodeResources"} <= files.keys(),
            f"{variant} app is incomplete")
    info = plistlib.loads((root / "Contents/Info.plist").read_bytes())
    require(isinstance(info, dict) and info.get("CFBundlePackageType") == "APPL" and
            info.get("CFBundleExecutable") == Path(LAUNCHER).name and info.get("CFBundleVersion") == "2",
            f"{variant} app metadata does not bind the v2 launcher")
    require(all(executables.get(name, 0) & stat.S_IXUSR for name in (LAUNCHER, DRIVER, WORKER)),
            f"{variant} launcher or helper lost its executable mode")
    inventory_path = f"{RESOURCES}/{SUMS}"
    contents = {name[len(RESOURCES) + 1:]: checksum for name, checksum in files.items()
                if name.startswith(f"{RESOURCES}/") and name != inventory_path}
    require({"sample.png", GUIDE, "bundle/resources.json"} <= contents.keys() and
            not any(name.casefold().split("/")[:2] == ["bundle", "runtime"] for name in contents) and
            sums(root / inventory_path) == contents, f"{variant} resource inventory mismatch")
    return root, files, executables


def run(work, env, *args, timeout=10, profile=SANDBOX):
    # Restrict each child tree locally. The launcher can only see the synthetic
    # installation in HOME as a model source and cannot contact a network.
    with subprocess.Popen(
        ["/usr/bin/sandbox-exec", "-p", profile, *args],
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


def verify_diagnostics(value):
    require(isinstance(value, dict) and set(value) == {"lastStage", "lastPhase", "timingsMs"},
            "Invalid inference diagnostics fields")
    stage, phase, timings = value["lastStage"], value["lastPhase"], value["timingsMs"]
    require(isinstance(timings, dict) and timings.keys() <= DIAGNOSTIC_STAGES | MODEL_TIMINGS and
            all(count(ms) for ms in timings.values()), "Invalid inference diagnostic timings")
    require((stage is None and phase is None) or (isinstance(stage, str) and (
        (stage in DIAGNOSTIC_STAGES and phase in ("enter", "returned", "failed")) or
        (stage in MODEL_TIMINGS and phase == "returned" and stage in timings)
    )), "Invalid inference diagnostic stage or phase")


def verify_stage(value, children=(), *, diagnostics=False):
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
        elif key == "diagnostics" and diagnostics:
            verify_diagnostics(item)
            valid = True
        else:
            valid = False
        require(valid, "Report contains an unexpected value or private field")


def passed(stage):
    return stage["status"] == "PASS"


def verify_maps(stage, width, height):
    require((stage.get("width"), stage.get("height")) == (width, height) and
            0 < stage.get("pairedNormalPixels", 0) <= stage.get("validDepthPixels", 0) <= width * height,
            "Depth/normal map summary is invalid")


def outcome(stage):
    # Print only selected static codes and validated phase labels in CI.
    code = stage["code"]
    if code == "worker_timeout":
        diagnostics = stage.get("diagnostics", {})
        last = diagnostics.get("lastStage") or stage.get("nativeStage")
        phase = diagnostics.get("lastPhase") or stage.get("nativePhase")
        if last is not None and phase is not None:
            return f"{code} ({last}/{phase})"
    if code in {"worker_timeout", "no_metal_device", "metal_inventory_unavailable", "probe_failed", "gpu_failed"}:
        return code
    return stage["status"]


def verify_report(report, rc, sample):
    require(isinstance(report, dict) and set(report) == {
        "schemaVersion", "chip", "status", "elapsedMs", "inventory", "inference", *GEOMETRY_FIXTURES,
    } and type(report["schemaVersion"]) is int and report["schemaVersion"] == 2 and count(report["elapsedMs"]),
            "Invalid report envelope")
    chip = report["chip"]
    require(chip is None or isinstance(chip, str) and re.fullmatch(
        r"Apple (?:Silicon|[MA][0-9]{1,2}(?: Pro| Max| Ultra| Bionic|X|Z)?)", chip),
        "Report contains an unrecognized device label")
    inventory, inference = report["inventory"], report["inference"]
    verify_stage(inventory)
    inference_children = ("resources", "sample", "probe", "cpu", "gpu", "parity")
    verify_stage(inference, inference_children)
    for key in inference_children:
        worker = key in ("probe", "cpu", "gpu")
        stage = inference[key]
        verify_stage(stage, diagnostics=worker)
        if worker and (passed(stage) or stage["code"] == "worker_timeout"):
            require("diagnostics" in stage, "Missing inference worker diagnostics")
    operations = []
    for name, dimensions in GEOMETRY_FIXTURES.items():
        geometry = report[name]
        verify_stage(geometry, ("fixture", "freeSpace", "votes"))
        fixture = geometry["fixture"]
        verify_stage(fixture)
        require(passed(fixture) and fixture.get("policy") == "bounded64V2" and
                tuple(fixture.get(key) for key in ("views", "points", "width", "height")) == dimensions,
                f"{name} fixture is invalid")
        for key in ("freeSpace", "votes"):
            operation = geometry[key]
            verify_stage(operation, ("cpu", "metal"))
            verify_stage(operation["cpu"])
            verify_stage(operation["metal"])
            operations.append((f"{name}.{key}", operation))
    overall = all(passed(report[key]) for key in ("inventory", "inference", *GEOMETRY_FIXTURES))
    require(report["status"] == ("PASS" if overall else "FAIL") and rc == (0 if overall else 1),
            "Driver exit and report disagree")
    for name in ("inventory", *inference_children):
        print(f"{name} {outcome(inventory if name == 'inventory' else inference[name])}")
    for name, operation in operations:
        print(f"{name} CPU={outcome(operation['cpu'])} Metal={outcome(operation['metal'])}")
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
    for name, op in operations:
        require(passed(op["cpu"]) and count(op["cpu"].get("computeMs")),
                f"{name} CPU geometry reference or its timing is invalid")
    print("CPU inference, maps and geometry references PASS")

    if not passed(inventory) and inventory["code"] == "metal_inventory_unavailable":
        require(chip is None and rc == 1 and not passed(inference) and
                all(not passed(report[key]) for key in GEOMETRY_FIXTURES) and
                inference["probe"]["code"] == "no_metal_device" and
                inference["gpu"]["code"] == "probe_failed" and inference["parity"]["code"] == "gpu_failed" and
                all("diagnostics" not in inference[key] for key in ("probe", "gpu")) and
                all(not passed(op) and op["metal"]["code"] == "no_metal_device" and
                    "computeMs" not in op["metal"] for _, op in operations),
                "Inconsistent Metal-unavailable report")
        print("Metal inference and geometry UNAVAILABLE (inventory unavailable)")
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
    for name, op in operations:
        metal = op["metal"]
        require(passed(op) and passed(metal) and op.get("sameSchedule") is True and op.get("exactOutput") is True and
                metal.get("backend") == "Metal" and metal.get("dispatches", 0) > 0 and
                count(metal.get("computeMs")), f"{name} is missing proof of actual Metal geometry")
    print("Metal inference and geometry PASS")


def compare_payloads(lite_files, full_files, lite_exec, full_exec):
    lite = {name for name in lite_files if not name.startswith(SIGNATURE)}
    full = {name for name in full_files if not name.startswith(SIGNATURE)}
    may_differ = {LAUNCHER, f"{RESOURCES}/{GUIDE}", f"{RESOURCES}/{SUMS}"}
    require(full - lite == {f"{RESOURCES}/{GRAPH}"} and
            lite - full == {f"{RESOURCES}/REUSE_MODEL"} and lite_exec == full_exec and
            all(lite_files[name] == full_files[name] for name in (lite & full) - may_differ),
            "Full and lite kit payloads differ unexpectedly")


def verify_signatures(app, variant, scratch, env):
    cmd = ("/usr/bin/codesign", "--verify", "--strict")
    rc, _ = run(scratch, env, *cmd, "--deep", app, timeout=60)
    require(rc == 0, f"{variant} app signature verification failed (exit {rc})")
    # The main executable's signature covers the enclosing app and its plist.
    for name in MACH_O_FILES[1:]:
        rc, _ = run(scratch, env, *cmd, app / name, timeout=60)
        require(rc == 0, f"{variant} {name} signature verification failed (exit {rc})")


def verify(dist, scratch):
    lite, lite_files, lite_exec = unpack(dist, "lite", scratch)
    full, full_files, full_exec = unpack(dist, "full", scratch)
    compare_payloads(lite_files, full_files, lite_exec, full_exec)
    lock = Path(__file__).resolve().parents[2] / "engines/inference-runtime.json"
    model = json.loads(lock.read_bytes())["model"]
    model_entry = f"{RESOURCES}/{GRAPH}"
    require(full_files[model_entry] == model["sha256"] and (full / model_entry).stat().st_size == model["size"] and
            (lite / RESOURCES / "REUSE_MODEL").read_bytes() == (model["sha256"] + "\n").encode("ascii"),
            "Model asset identity mismatch")
    home, temp = scratch / "home", scratch / "tmp"
    installation = home / "Applications/OOOSplat.app"
    fake_model = installation / RESOURCES / "engines/inference" / GRAPH
    fake_model.parent.mkdir(parents=True)
    temp.mkdir()
    shutil.copyfile(full / model_entry, fake_model)
    model_stat = fake_model.stat()
    require(model_stat.st_size == model["size"] and digest(fake_model) == model["sha256"],
            "Private installation model copy is invalid")
    env = {"PATH": PATH, "HOME": str(home), "TMPDIR": str(temp)}
    verify_signatures(lite, "lite", scratch, env)
    verify_signatures(full, "full", scratch, env)

    profile = SANDBOX + "\n" + "\n".join((
        f'(deny file-read* (subpath {json.dumps(str(Path.home() / "Applications/OOOSplat.app"), ensure_ascii=False)}))',
        f'(deny file-write* (subpath {json.dumps(str(lite), ensure_ascii=False)}))',
        f'(deny file-write* (subpath {json.dumps(str(installation), ensure_ascii=False)}))',
    ))

    negative = scratch / "no-clobber"
    negative.mkdir()
    output = negative / "RESULT.json"
    sentinel = b"existing result must be preserved\n"
    output.write_bytes(sentinel)
    sentinel_stat = output.stat()
    rc, _ = run(scratch, env, lite / LAUNCHER, "--verify-kit", output, profile=profile)
    require(rc == 2 and list(negative.iterdir()) == [output] and
            output.is_file() and not output.is_symlink() and output.read_bytes() == sentinel and
            output.stat().st_mtime_ns == sentinel_stat.st_mtime_ns and output.stat().st_ino == sentinel_stat.st_ino,
            "Launcher did not protect an existing report")

    reports = scratch / "reports"
    reports.mkdir()
    output = reports / "RESULT.json"
    rc, _ = run(scratch, env, lite / LAUNCHER, "--verify-kit", output, timeout=32 * 60, profile=profile)
    require(rc in (0, 1) and list(reports.iterdir()) == [output] and output.is_file() and
            not output.is_symlink() and 0 < output.stat().st_size <= 64 * 1024,
            f"Offline launcher did not produce a report (exit {rc})")
    require(not os.path.lexists(lite / model_entry) and not fake_model.is_symlink() and
            fake_model.stat().st_mtime_ns == model_stat.st_mtime_ns and fake_model.stat().st_ino == model_stat.st_ino and
            digest(fake_model) == model["sha256"], "Model reuse altered the lite app or the private installation")
    verify_report(json.loads(output.read_bytes(), object_pairs_hook=unique_object), rc, lite / RESOURCES / "sample.png")
    print("Both ZIPs and signatures, read-only model reuse, and existing-report protection PASS")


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
    except (OSError, ValueError, KeyError, TypeError, OverflowError, RuntimeError, zipfile.BadZipFile):
        print("Metal kit verification failed: unreadable package, report or local sandbox", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
