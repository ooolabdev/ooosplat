"""Packaging policy regressions without downloading the real model in PR CI."""
import contextlib
import hashlib
import importlib.util
import io
import json
import os
import struct
import subprocess
import tempfile
import unittest
import zlib
from pathlib import Path
from unittest import mock


spec = importlib.util.spec_from_file_location("inference_bundle", Path(__file__).with_name("inference-bundle.py"))
bundle = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bundle)

LINUX = "linux-x86_64"
MAC = "macos-aarch64"
WINDOWS = "windows-x86_64"
FLAG = "--native-webgpu-candidate"


def tiny_pack(root, target, *, candidate=False):
    # No downloads, archives, actual binaries or worker processes.
    lock = bundle.load_lock()
    (root / "runtime").mkdir(parents=True)
    (root / "licenses").mkdir()
    (root / "models/moge2-vitb-normal").mkdir(parents=True)
    graph = root / "models/moge2-vitb-normal/model.onnx"
    graph.write_bytes(b"fixture model")
    lock["model"]["sha256"] = bundle.digest(graph)
    lock["model"]["size"] = graph.stat().st_size
    worker, files = bundle.native_names(target)
    for name in (worker, *files):
        file = root / "runtime" / name
        file.write_bytes(name.encode())
        file.chmod(0o755)
    for source in lock["model"]["provenance"]:
        file = root / "licenses" / source["name"]
        file.write_bytes(source["name"].encode())
        source["sha256"] = bundle.digest(file)
    names = set().union(*[set(items.values()) for items in bundle.WHEEL_LICENSES.values()])
    if target == WINDOWS:
        names.add("MSVC-redistributable-license.docx")
    for name in names:
        (root / "licenses" / name).write_bytes(b"notice")
    bundle.write_pack_metadata(root, lock, target, native_webgpu_candidate=candidate)
    return lock


def fake_maps(request):
    # Serialize a 2x1 view in Rust field order, independently of the script's
    # identity helper and of the alphabetically sorted JSON request on disk.
    image, = request["model"]["parameters"]["images"]
    view = {"name": "sample.png", "sha256": image["sha256"],
            "camera": {"width": 2, "height": 1, "fx": "4000000000000000", "fy": "4000000000000000",
                       "cx": "3ff0000000000000", "cy": "3fe0000000000000"}}
    device = {"kind": "cpu"}
    if "expectedAdapter" in request:
        device = {"kind": "webgpu", "index": request["device"]["index"]}
    key = [1, 1, request["resourceSha256"], "moge2-vitb-normal", device, view, True, 1064, 1200]
    if "expectedAdapter" in request:
        key = [key, request["expectedAdapter"]]
    identity = hashlib.sha256(json.dumps(key, separators=(",", ":")).encode()).hexdigest()
    output = Path(request["outputRoot"]) / identity
    output.mkdir(parents=True)
    receipt = {"version": 1, "inputIdentity": identity}
    for name, bits, color, pixel in (("depth", 16, 0, b"\x80\x00"), ("normal", 8, 2, b"\x80\x80\xff")):
        path = output / f"{name}.png"
        header = struct.pack(">IIBBBBB", 2, 1, bits, color, 0, 0, 0)
        path.write_bytes(b"\x89PNG\r\n\x1a\n" + bundle.png_chunk(b"IHDR", header)
                         + bundle.png_chunk(b"IDAT", zlib.compress(b"\0" + pixel * 2)) + bundle.png_chunk(b"IEND", b""))
        receipt[name] = {"sha256": bundle.digest(path), "width": 2, "height": 1}
    bundle.json_write(output / "receipt.json", receipt)
    return {"event": "imageComplete", "mapIdentity": identity, "current": 1, "total": 1}


def probe_stages(device):
    return [{"event": "probeNative", "device": device, "stage": stage, "phase": phase}
            for stage in ("provider", "device", "session", "matMul") for phase in ("enter", "returned")]


LINUX_PROOF = {"dawnBackend": "Vulkan", "dawnAdapterCount": 2, "bindingEvidence": "drmEngine",
               "adapterPciBusId": "0000:02:00.0", "vendorId": 0x10de, "deviceId": 12}
METAL_PROOF = {"dawnBackend": "Metal", "dawnAdapterCount": 1, "bindingEvidence": "metalAllocation",
               "adapterRegistryId": 0x123456789}


class InferenceBundleTests(unittest.TestCase):
    def test_optional_cli_health_requires_the_running_desktop_and_its_own_installed_pack(self):
        layouts = ((WINDOWS, "install", "install/engines", "brush/brush_app.exe", ".exe"),
                   (MAC, "Contents/MacOS", "Contents/Resources/engines", "macos/arm64/bin/brush_app", ""),
                   (LINUX, "usr/bin", "usr/lib/ooo-splat/engines", "linux/brush/brush_app", ""))
        for target, binary_dir, engines, brush, suffix in layouts:
            with self.subTest(target=target), tempfile.TemporaryDirectory() as temp, mock.patch.object(bundle.subprocess, "run") as run:
                base = Path(temp).resolve()
                directory = base / binary_dir
                directory.mkdir(parents=True)
                pack = base / engines / "inference/bundle"
                pack.mkdir(parents=True)
                expected = base / engines / brush
                expected.parent.mkdir(parents=True)
                expected.touch()
                desktop = directory / ("ooo-splat" + suffix)
                desktop.touch()
                for name in ("ooosplat", "splatstudio"):
                    cli = directory / (name + suffix)
                    cli.touch()
                    run.return_value = subprocess.CompletedProcess([], 1, "", "CLIENT_NOT_RUNNING")
                    with self.assertRaisesRegex(ValueError, "CLIENT_NOT_RUNNING"):
                        bundle.check_installed_cli(cli, pack, target, base)
                    status = [{"kind": "brush", "geometryModel": {"state": "ready"}, "path": str(expected)}]
                    run.return_value = subprocess.CompletedProcess([], 0, json.dumps(status), "")
                    bundle.check_installed_cli(cli, pack, target, base)
                    self.assertEqual(run.call_args.args[0], [cli, "health"])
                    status[0]["path"] = str(desktop)
                    run.return_value = subprocess.CompletedProcess([], 0, json.dumps(status), "")
                    with self.assertRaisesRegex(ValueError, "installation"):
                        bundle.check_installed_cli(cli, pack, target, base)
                run.reset_mock()
                with self.assertRaisesRegex(ValueError, "alongside"):
                    bundle.check_installed_cli(desktop, pack, target, base)
                run.assert_not_called()

    def test_locked_sources_and_no_python_or_preview_sdk_payload(self):
        lock = bundle.load_lock()
        self.assertEqual(lock["model"]["size"], 419411850)
        self.assertEqual(bundle.NATIVE["windows-x86_64"]["backend"], "D3D12")
        for target, policy in bundle.NATIVE.items():
            _, files = bundle.native_names(target)
            self.assertFalse(any("pybind" in n.lower() or "d3d12core" in n.lower() or "sdklayers" in n.lower() for n in files))
            self.assertIs(policy["autoBind"], target in (WINDOWS, LINUX, MAC))

    def test_sample_image_and_path_checks(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            image = root / "sample.png"
            bundle.smoke_image(image, 32, 24)
            width, height, rgb = bundle.read_map(image)
            self.assertEqual((width, height, len(rgb)), (32, 24, 32 * 24 * 3))
            self.assertEqual(bundle.owned_file(root, "sample.png"), image.resolve())
            for path in ("../outside", "/absolute", "C:/redirect", "a\\b", "a/../b", "a//b", ""):
                with self.assertRaises(ValueError):
                    bundle.owned_file(root, path)

    def test_missing_tampered_and_unexpected_bundled_files_fail(self):
        target = bundle.host_platform()
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            lock = tiny_pack(root, target)
            graph = root / "models/moge2-vitb-normal/model.onnx"
            bundle.verify_pack(root, lock, target)
            extra = root / "runtime/D3D12Core.dll"
            extra.write_bytes(b"unwanted")
            with self.assertRaises(ValueError):
                bundle.verify_pack(root, lock, target)
            extra.unlink()
            model = graph.read_bytes()
            graph.write_bytes(b"corrupt")
            with self.assertRaises(ValueError):
                bundle.verify_pack(root, lock, target)
            graph.write_bytes(model)
            (root / "licenses/ONNXRuntime-LICENSE.txt").unlink()
            with self.assertRaises(ValueError):
                bundle.verify_pack(root, lock, target)

    def test_build_opt_in_survives_both_tauri_steps_without_changing_defaults(self):
        with mock.patch.dict(os.environ), contextlib.redirect_stderr(io.StringIO()):
            for target in (LINUX, MAC):
                with mock.patch.object(bundle, "host_platform", return_value=target):
                    os.environ.pop(bundle.CANDIDATE_ENV, None)
                    for action in ("prepare", "verify", "smoke"):
                        self.assertFalse(bundle.parse_args([action]).native_webgpu_candidate)
                        self.assertTrue(bundle.parse_args([action, FLAG]).native_webgpu_candidate)
                    os.environ[bundle.CANDIDATE_ENV] = target
                    self.assertTrue(bundle.parse_args(["prepare"]).native_webgpu_candidate)
                    self.assertTrue(bundle.parse_args(["verify"]).native_webgpu_candidate)
                    self.assertFalse(bundle.parse_args(["smoke"]).native_webgpu_candidate)
                    self.assertNotIn(bundle.CANDIDATE_ENV, bundle.clean_environment())
                    for value in ("1", "true", "", target.upper(), WINDOWS):
                        os.environ[bundle.CANDIDATE_ENV] = value
                        with self.assertRaises(SystemExit):
                            bundle.parse_args(["verify"])
            os.environ.pop(bundle.CANDIDATE_ENV, None)
            for action in ("inspect", "check-lock", "fetch"):
                with self.assertRaises(SystemExit):
                    bundle.parse_args([action, FLAG, "--platform", LINUX])
            for action in ("prepare", "verify", "smoke"):
                with self.assertRaises(SystemExit):
                    bundle.parse_args([action, FLAG, "--platform", WINDOWS])
            with self.assertRaises(SystemExit):
                bundle.parse_args(["verify", "--native-webgpu", "--platform", LINUX])

    def test_candidate_requires_matching_generated_manifest_and_provenance(self):
        for target, backend in ((LINUX, "Vulkan"), (MAC, "Metal"), (WINDOWS, "D3D12")):
            with self.subTest(target=target), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                lock = tiny_pack(root, target)
                path = root / "resources.json"
                normal = bundle.verify_pack(root, lock, target)
                self.assertIs(normal["webgpu"]["autoBind"], True)
                self.assertEqual(normal["webgpu"]["dawnBackend"], backend)
                with self.assertRaises(ValueError):
                    bundle.verify_pack(root, lock, target, native_webgpu_candidate=True)
                if target == WINDOWS:
                    with self.assertRaises(ValueError):
                        bundle.write_pack_metadata(root, lock, target, native_webgpu_candidate=True)
                    continue
                normal["webgpu"]["autoBind"] = True
                bundle.json_write(path, normal)
                with self.assertRaisesRegex(ValueError, "provenance"):
                    bundle.verify_pack(root, lock, target, native_webgpu_candidate=True)
                bundle.write_pack_metadata(root, lock, target, native_webgpu_candidate=True)
                candidate = bundle.verify_pack(root, lock, target, native_webgpu_candidate=True)
                self.assertEqual(candidate, normal)
                self.assertIs(candidate["webgpu"]["autoBind"], True)
                self.assertIs(bundle.NATIVE[target]["autoBind"], True)
                with self.assertRaises(ValueError):
                    bundle.verify_pack(root, lock, target)
                for key, value in (("autoBind", 1), ("autoBind", "true"), ("autoBind", False),
                                   ("adapters", {"0": "unverified"}), ("dawnBackend", "D3D12")):
                    bundle.json_write(path, {**candidate, "webgpu": {**candidate["webgpu"], key: value}})
                    with self.assertRaisesRegex(ValueError, "adapter policy"):
                        bundle.verify_pack(root, lock, target, native_webgpu_candidate=True)
                bundle.json_write(path, candidate)
                (root / candidate["webgpu"]["plugin"]["path"]).write_bytes(b"wrong provider")
                with self.assertRaisesRegex(ValueError, "checksum"):
                    bundle.verify_pack(root, lock, target, native_webgpu_candidate=True)

    def test_native_releases_require_their_own_provenance_even_for_identical_resources(self):
        for target in (LINUX, MAC):
            with self.subTest(target=target):
                self.check_release_proof(target)

    def check_release_proof(self, target):
        with tempfile.TemporaryDirectory() as temporary:
            source = Path(temporary) / "release"
            candidate = Path(temporary) / "candidate"
            lock = tiny_pack(source, target)
            tiny_pack(candidate, target, candidate=True)
            manifest = source / "resources.json"
            info = source / "BUILD-INFO.json"
            self.assertEqual(manifest.read_bytes(), (candidate / "resources.json").read_bytes())
            normal = bundle.verify_pack(source, lock, target)
            with self.assertRaisesRegex(ValueError, "differs from the packaged source"):
                bundle.verify_pack(candidate, lock, target, manifest)
            with self.assertRaisesRegex(ValueError, "differs from the packaged source"):
                bundle.verify_pack(source, lock, target, candidate / "resources.json", native_webgpu_candidate=True)
            meta = json.loads(info.read_bytes())
            release = "nativeWebgpuReleaseSha256"
            self.assertEqual(meta[release], bundle.digest(manifest))
            for invalid in ({key: value for key, value in meta.items() if key != release},
                            {**meta, release: "0" * 64},
                            {**meta, "nativeWebgpuCandidateSha256": meta[release]},
                            json.loads((candidate / "BUILD-INFO.json").read_bytes())):
                bundle.json_write(info, invalid)
                with self.assertRaisesRegex(ValueError, "provenance"):
                    bundle.verify_pack(source, lock, target)
            wrong_backend = "Vulkan" if target == MAC else "Metal"
            for key, value in (("autoBind", False), ("autoBind", 1), ("dawnBackend", wrong_backend)):
                bundle.json_write(manifest, {**normal, "webgpu": {**normal["webgpu"], key: value}})
                bundle.json_write(info, {**meta, release: bundle.digest(manifest)})
                with self.assertRaisesRegex(ValueError, "adapter policy"):
                    bundle.verify_pack(source, lock, target)

    def test_installed_candidate_must_match_the_packaged_source(self):
        with tempfile.TemporaryDirectory() as temporary:
            source = Path(temporary) / "source"
            installed = Path(temporary) / "installed"
            lock = tiny_pack(source, LINUX, candidate=True)
            tiny_pack(installed, LINUX, candidate=True)
            arguments = installed, lock, LINUX, source / "resources.json"
            bundle.verify_pack(*arguments, native_webgpu_candidate=True)
            for name in ("BUILD-INFO.json", "resources.json"):
                file = installed / name
                original = file.read_bytes()
                file.write_bytes(original + b" ")
                with self.assertRaisesRegex(ValueError, "differs from the packaged source"):
                    bundle.verify_pack(*arguments, native_webgpu_candidate=True)
                file.write_bytes(original)

    def test_smoke_requires_an_image_and_gpu_and_checks_physical_ids(self):
        for gpu_name, sample in ((None, Path("input")), ("", Path("input")), ("NVIDIA", None)):
            with self.assertRaisesRegex(ValueError, "requires --gpu-name"):
                bundle.smoke(None, None, LINUX, gpu_name=gpu_name, sample=sample, native_webgpu_candidate=True)
        pci = ["--gpu-pci-bus-id", "0000:02:00.0", "--gpu-vendor-id", "0x10de", "--gpu-device-id", "12"]
        registry = ["--gpu-registry-id", "0x123456789"]
        linux = ["smoke", FLAG, "--platform", LINUX]
        mac = ["smoke", FLAG, "--platform", MAC]
        release = ["smoke", "--platform", LINUX, "--gpu-name", "NVIDIA", "--sample", "image.png"]
        metal = ["smoke", "--platform", MAC, "--gpu-name", "Apple M1", "--sample", "image.png"]
        self.assertEqual(bundle.parse_args(metal + registry).binding, bundle.parse_args(mac + registry).binding)
        self.assertEqual(bundle.parse_args(release + pci).binding, bundle.parse_args(linux + pci).binding)
        with self.assertRaisesRegex(ValueError, "requires --gpu-name"):
            bundle.smoke(None, None, LINUX, gpu_name="NVIDIA")
        self.assertEqual(bundle.parse_args(linux + pci).binding,
                         {"pciBusId": "0000:02:00.0", "vendorId": 0x10de, "deviceId": 12})
        self.assertEqual(bundle.parse_args(mac + registry).binding,
                         {"pciBusId": "", "vendorId": 0, "deviceId": 0, "registryId": 0x123456789})
        for args in (release[:-2], metal[:-2], metal + pci, metal + registry + pci, linux + pci[:2], linux + registry, mac + pci, linux + pci + registry,
                     mac + ["--gpu-registry-id", "0"], ["smoke"] + pci, ["verify", FLAG, "--platform", LINUX] + pci):
            with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                bundle.parse_args(args)

    def test_smoke_pins_physical_device_and_compares_two_independent_map_receipts(self):
        for target, evidence, name, candidate in ((LINUX, LINUX_PROOF, "NVIDIA GPU", False),
                                                 (LINUX, LINUX_PROOF, "NVIDIA GPU", True),
                                                 (LINUX, {}, None, False), (MAC, {}, None, False),
                                                 (MAC, METAL_PROOF, "Apple M4", False),
                                                 (MAC, METAL_PROOF, "Apple M4", True),
                                                 (WINDOWS, {}, "Windows GPU", False)):
            with self.subTest(target=target, gpu=name, candidate=candidate), tempfile.TemporaryDirectory() as temp:
                base = Path(temp)
                root = base / "pack"
                sample = base / "input.png"
                bundle.smoke_image(sample, 2, 1)
                lock = tiny_pack(root, target, candidate=candidate)
                before = (root / "resources.json").read_bytes()
                requests = []

                def worker(command, **kwargs):
                    self.assertNotIn(bundle.CANDIDATE_ENV, kwargs["env"])
                    request = json.loads(command[-1].read_bytes())
                    requests.append(request)
                    device = request["device"]
                    probe = command[1] == "--probe-webgpu"
                    events = []
                    if device["kind"] == "webgpu":
                        if probe and target == LINUX and device["index"] == 0:
                            return subprocess.CompletedProcess(command, 78, "", '{"event":"webgpuIncompatible","reason":"adapter_unconfirmed"}')
                        if probe and target != WINDOWS:
                            events = probe_stages(device)
                        events.append({"event": "adapterQualified" if probe else "backendVerified", "adapter": name,
                                       "index": device["index"], "gpuComputeNodes": 1 if probe else 88,
                                       "provider": "WebGPU", **evidence})
                    if not probe:
                        events.append(fake_maps(request))
                    stdout = "\n".join(json.dumps({"version": 1, "jobId": request["jobId"], **e}) for e in events)
                    return subprocess.CompletedProcess(command, 0, stdout, "")

                binding = bundle.physical_binding(LINUX, "0000:02:00.0", 0x10de, 12) if target == LINUX and name else None
                with (mock.patch.object(bundle, "host_platform", return_value=target),
                      mock.patch.object(bundle, "DESTINATION", root), mock.patch.object(bundle, "CACHE", base / "cache"),
                      mock.patch.object(subprocess, "run", side_effect=worker), contextlib.redirect_stdout(io.StringIO())):
                    bundle.smoke(root, lock, target, gpu_name=name, sample=sample,
                                 native_webgpu_candidate=candidate, binding=binding)
                self.assertEqual(before, (root / "resources.json").read_bytes())
                report, = (base / "cache").glob("smoke-*/report.json")
                report = json.loads(report.read_bytes())
                self.assertEqual(len(set(req["jobId"] for req in requests)), len(requests))
                self.assertEqual(requests[0]["device"], {"kind": "cpu"})
                self.assertNotIn("webgpuBinding", requests[0])
                if name is None:
                    self.assertEqual(len(requests), 1)
                    self.assertNotIn("webgpu", report)
                    self.assertNotIn("parity", report)
                    continue
                self.assertEqual(report["parity"]["valid_iou"], 1)
                self.assertEqual(requests[0]["model"], requests[-1]["model"])
                if target == WINDOWS:
                    self.assertNotIn("webgpuBinding", requests[-1])
                    continue
                self.assertEqual(report["sampleSha256"], bundle.digest(sample))
                self.assertNotEqual(report["cpu"]["mapIdentity"], report["webgpu"]["mapIdentity"])
                self.assertEqual(report["probe"]["provider"]["gpuComputeNodes"], 1)
                self.assertEqual(report["webgpu"]["provider"][0]["gpuComputeNodes"], 88)
                if target == LINUX:
                    self.assertEqual(requests[1]["webgpuBinding"], {"adapterIndex": 0, **binding})
                    self.assertEqual(requests[-2]["webgpuBinding"], {"adapterIndex": 1, **binding})
                    self.assertEqual(requests[-1]["webgpuBinding"], requests[-2]["webgpuBinding"])
                else:
                    self.assertNotIn("webgpuBinding", requests[-2])
                    self.assertEqual(requests[-1]["webgpuBinding"], {"adapterIndex": 0, "pciBusId": "", "vendorId": 0,
                                                                    "deviceId": 0, "registryId": 0x123456789})

    def test_candidate_rejects_stale_ambiguous_or_unproven_dispatch(self):
        device = {"kind": "webgpu", "index": 0}
        request = {"device": device, "expectedAdapter": "GPU", "jobId": "probe"}
        basic = {"provider": "WebGPU", "index": 0, "adapter": "GPU", "gpuComputeNodes": 1}
        complete = {"event": "imageComplete"}
        for target, proof, invalid in (
            (LINUX, LINUX_PROOF, [{"adapterPciBusId": "0000:03:00.0"}, {"adapterPciBusId": "0000:00:00.0"},
                                  {"vendorId": 0x1002}, {"deviceId": 13}, {"bindingEvidence": "drmAllocation"},
                                  {"bindingEvidence": "metalAllocation"}, {"adapterRegistryId": 42}]),
            (MAC, METAL_PROOF, [{"adapterRegistryId": 0}, {"adapterRegistryId": 99}, {"adapterRegistryId": True},
                                {"bindingEvidence": "drmEngine"}, {"dawnAdapterCount": 2}, {"deviceId": 0}]),
        ):
            stages = probe_stages(device)
            qualified = {"event": "adapterQualified", "jobId": "probe", **basic, **proof}
            observed = bundle.candidate_binding(target, request, stages + [qualified])
            for probe in ([qualified], stages[1:] + [qualified], stages + [qualified, qualified],
                          stages + [{"event": "adapterQualified", **basic}]):
                with self.assertRaises(ValueError):
                    bundle.candidate_binding(target, request, probe)
            bound = {**request, "jobId": "model", "webgpuBinding": {"adapterIndex": 0, **observed}}
            verified = {"event": "backendVerified", "jobId": "model", **basic, **proof}
            with self.assertRaisesRegex(ValueError, "independently"):
                bundle.candidate_binding(target, {**bound, "jobId": "probe"}, [verified, complete], probe_receipt=qualified)
            for events in ([complete], [qualified, complete], [complete, verified], [verified, verified, complete],
                           [{"event": "backendVerified", **basic}, complete]):
                with self.assertRaises(ValueError):
                    bundle.candidate_binding(target, bound, events, probe_receipt=qualified)
            for change in invalid + [{"provider": "CPU"}, {"index": False}, {"index": 1}, {"adapter": "other"},
                                     {"gpuComputeNodes": 0}, {"gpuComputeNodes": True}, {"dawnAdapterCount": 0}, {"dawnAdapterCount": 3},
                                     {"dawnBackend": "D3D12"}, {"bindingEvidence": "processNode"}]:
                with self.subTest(target=target, change=change), self.assertRaises(ValueError):
                    bundle.candidate_binding(target, bound, [{**verified, **change}, complete], probe_receipt=qualified)
        for version, job in ((1, "stale"), (True, "current"), (2, "current")):
            with self.assertRaises(ValueError):
                bundle.parsed_events(json.dumps({"version": version, "jobId": job}), "current", strict=True)

    def test_drm_allocation_evidence_requires_a_single_adapter(self):
        device = {"kind": "webgpu", "index": 0}
        request = {"device": device, "expectedAdapter": "GPU"}
        proof = {**LINUX_PROOF, "event": "adapterQualified", "provider": "WebGPU", "index": 0, "adapter": "GPU",
                 "gpuComputeNodes": 1, "bindingEvidence": "drmAllocation", "dawnAdapterCount": 1}
        observed = bundle.candidate_binding(LINUX, request, probe_stages(device) + [proof])
        self.assertEqual(observed["pciBusId"], "0000:02:00.0")
        with self.assertRaises(ValueError):
            bundle.candidate_binding(LINUX, request, probe_stages(device) + [{**proof, "dawnAdapterCount": 2}])

    def test_cpu_and_gpu_parity_gates_apply_to_all_three_metrics(self):
        cpu = ([32768, 32768], [128, 128, 255] * 2)
        for gpu in (([0, 0], cpu[1]), ([0, 32768], cpu[1]), ([40000, 40000], cpu[1]),
                    (cpu[0], [128, 128, 0] * 2)):
            with self.assertRaises(ValueError):
                bundle.map_metrics(cpu, gpu)


if __name__ == "__main__":
    unittest.main()
