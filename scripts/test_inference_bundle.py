"""Packaging policy regressions without downloading the real model in PR CI."""
import importlib.util
import tempfile
import unittest
from pathlib import Path


spec = importlib.util.spec_from_file_location("inference_bundle", Path(__file__).with_name("inference-bundle.py"))
bundle = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bundle)


class InferenceBundleTests(unittest.TestCase):
    def test_locked_sources_and_no_python_or_preview_sdk_payload(self):
        lock = bundle.load_lock()
        self.assertEqual(lock["model"]["size"], 419411850)
        self.assertEqual(bundle.NATIVE["windows-x86_64"]["backend"], "D3D12")
        for target, policy in bundle.NATIVE.items():
            _, files = bundle.native_names(target)
            self.assertFalse(any("pybind" in n.lower() or "d3d12core" in n.lower() or "sdklayers" in n.lower() for n in files))
            self.assertEqual(policy["autoBind"], target.startswith("windows-"))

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
        # Use the real manifest shape/platform policy, but tiny graph bytes.
        target = bundle.host_platform()
        lock = bundle.load_lock()
        policy = bundle.NATIVE[target]
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "runtime").mkdir()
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
            if target.startswith("windows-"):
                names.add("MSVC-redistributable-license.docx")
            for name in names:
                (root / "licenses" / name).write_bytes(b"notice")
            core, provider = [Path(policy[role][0]).name for role in ("runtime", "webgpu")]
            os_name, arch = target.split("-", 1)
            manifest = {"version": 1, "bundled": True, "platform": os_name, "architecture": arch,
                        "runtimeVersion": lock["runtimeVersion"], "brushSha256": bundle.brush_identity(target),
                        "worker": bundle.asset(root, f"runtime/{worker}"), "runtime": bundle.asset(root, f"runtime/{core}"),
                        "models": {lock["model"]["id"]: {"graphs": {"geometry": bundle.asset(root, graph.relative_to(root).as_posix())}}},
                        "runtimeLibraries": [bundle.asset(root, f"runtime/{name}") for name in files if name not in (core, provider)],
                        "geometryComputeProtocol": 3, "cuda": False, "directml": False,
                        "webgpu": {"plugin": bundle.asset(root, f"runtime/{provider}"), "adapters": {}, "autoBind": policy["autoBind"], "dawnBackend": policy["backend"]}}
            bundle.json_write(root / "resources.json", manifest)
            bundle.json_write(root / "BUILD-INFO.json", {"schemaVersion": 1, "platform": target, "lockSha256": bundle.digest(bundle.LOCK_PATH),
                              "archives": {role: source["sha256"] for role, source in lock["platforms"][target].items()},
                              "modelSource": {k: lock["model"][k] for k in ("revision", "url", "sha256", "originalWeights")},
                              "runtimeSources": lock["platforms"][target],
                              "licenses": {file.name: bundle.digest(file) for file in (root / "licenses").iterdir()}})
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


if __name__ == "__main__":
    unittest.main()
