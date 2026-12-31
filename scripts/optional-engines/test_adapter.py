"""Offline protocol and API regressions. No installed ML packages, GPU or weights."""

from contextlib import nullcontext, redirect_stdout
from importlib.util import module_from_spec, spec_from_file_location
import io
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
from tempfile import TemporaryDirectory
from textwrap import dedent
from types import SimpleNamespace as NS
import unittest
from unittest import mock


HERE = Path(__file__).resolve().parent
spec = spec_from_file_location("adapter", HERE / "adapter" / "run.py")
adapter = module_from_spec(spec)
spec.loader.exec_module(adapter)


class Parameters(unittest.TestCase):
    def test_only_absolute_drive_imports_are_extended_once(self):
        path = "E:/私有目录/engine/py"
        converted = adapter.extended_import_path(path)
        self.assertEqual(converted, r"\\?\E:\私有目录\engine\py")
        for fixed in (converted, "py", "", r"E:folder", r"\\host\share\py"):
            self.assertEqual(adapter.extended_import_path(fixed), fixed)

    def test_defaults_and_boundaries(self):
        self.assertEqual(adapter.parameters("flashsfm", {}),
                         dict(maxFeatures=8192, maxMatches=4096, optPp=False))
        self.assertEqual(adapter.parameters("vggt-mu", {}), dict(imageSize=256))
        self.assertEqual(adapter.parameters("instantgs", {}),
                         dict(iterations=1000, skipLpips=True, whiteBackground=False))
        for engine, values in [
            ("flashsfm", dict(maxFeatures=512, maxMatches=20)),
            ("flashsfm", dict(maxFeatures=65536, maxMatches=65536, optPp=True)),
            ("vggt-mu", dict(imageSize=128)), ("vggt-mu", dict(imageSize=512)),
            ("instantgs", dict(iterations=751)), ("instantgs", dict(iterations=1_000_000)),
        ]:
            self.assertEqual(adapter.parameters(engine, values), adapter.DEFAULTS[engine] | values)

    def test_reject_unknown_options_wrong_types_and_ranges(self):
        for engine, options in [
            ("unknown", [{}]), ("flashsfm", [
                None, [], dict(maxFeatures=511), dict(maxFeatures=8193), dict(maxFeatures=65540),
                dict(maxFeatures=1024, maxMatches=1028), dict(maxMatches=16), dict(maxMatches=1025),
                dict(optPp=0), dict(maxMatches=True), dict(K=8192), dict(command="train.py"),
            ]),
            ("vggt-mu", [dict(imageSize=n) for n in (112, 255, 528, 256.0, "256")]
             + [dict(weights="https://invalid.invalid/weights")]),
            ("instantgs", [dict(iterations=750), dict(iterations=1_000_001), dict(iterations=True),
                           dict(skipLpips=False), dict(skipLpips=1), dict(whiteBackground="true"),
                           dict(model_path="../other"), dict(eval=True)]),
        ]:
            for supplied in options:
                with self.subTest(engine=engine, supplied=supplied), self.assertRaises(ValueError):
                    adapter.parameters(engine, supplied)


def write_sparse(folder):
    for name in adapter.BINS:
        (folder / name).write_bytes(struct.pack("<Q", 2) + b"data")


def contents(root):
    return {path.relative_to(root).as_posix(): path.read_bytes() for path in root.rglob("*") if path.is_file()}


class EngineJob(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory(dir=HERE, prefix="adapter 数据 ")))
        self.engine = self.root / "engine"
        self.upstream = self.engine / "upstream"
        self.upstream.mkdir(parents=True)
        self.source = self.root / "source"
        self.images = self.source / "images"
        self.images.mkdir(parents=True)
        for name in ("z.jpg", "a.JPEG", "m.png"):
            (self.images / name).write_bytes(b"image")
        self.output = self.root / "output"
        self.output.mkdir()
        self.request = self.root / "request.json"
        self.enterContext(mock.patch.object(adapter, "ENGINE", self.engine))
        self.enterContext(mock.patch.object(sys, "path", sys.path.copy()))
        self.enterContext(mock.patch.dict(os.environ))
        self.torch = mock.Mock()
        self.enterContext(mock.patch.dict(sys.modules, {"torch": self.torch}))

    def request_args(self, engine="flashsfm", **fields):
        request = dict(version=1, engine=engine, input=str(self.source), output=str(self.output), parameters={})
        self.request.write_text(json.dumps(request | fields), encoding="utf-8")
        return adapter.read_request(str(self.request))

    def assert_success(self, stdout, engine, params):
        events = []
        for line in stdout.splitlines():
            self.assertTrue(line.startswith("OOO_PROGRESS "), line)
            event = json.loads(line.removeprefix("OOO_PROGRESS "))
            self.assertTrue(event["message"])
            self.assertIs(type(event["progress"]), int)
            events.append(event["progress"])
        self.assertEqual(events, sorted(events))
        self.assertEqual((events[0], events[-1]), (0, 100))
        result = json.loads((self.output / "result.json").read_text(encoding="utf-8"))
        self.assertEqual(result, dict(version=1, engine=engine, actualParameters=params))
        outputs = {"final.ply"} if engine == "instantgs" else {f"sparse/0/{name}" for name in adapter.BINS}
        self.assertEqual(set(contents(self.output)), outputs | {"result.json"})
        self.assertFalse(any(path.name.startswith(".") for path in self.output.iterdir()))
        return events

    def run_job(self, engine, params):
        before = contents(self.source)
        with redirect_stdout(io.StringIO()) as log:
            adapter.execute(*self.request_args(engine, parameters=params))
        self.assertEqual(contents(self.source), before)
        return self.assert_success(log.getvalue(), engine, adapter.DEFAULTS[engine] | params)

    def test_bad_requests_are_rejected_before_import_or_output(self):
        nested = self.source / "nested"
        nested.mkdir()
        for fields in [dict(version=True), dict(version=1.0), dict(version=2), dict(unknown=True),
                       dict(input="relative"), dict(output="relative"), dict(output=str(nested)),
                       dict(output=str(self.source)), dict(output=str(self.upstream)),
                       dict(output=str(self.source / ".." / "output")), dict(output=str(self.images / "z.jpg"))]:
            with self.subTest(fields=fields), self.assertRaises(ValueError):
                self.request_args(**fields)
        with self.assertRaises(ValueError):
            adapter.read_request("request.json")
        with self.assertRaisesRegex(ValueError, "Duplicate request key"):
            self.request.write_text('{"version":1,"version":1}', encoding="utf-8")
            adapter.read_request(str(self.request))
        self.assertEqual(list(self.output.iterdir()), [])

    @unittest.skipUnless(os.name == "nt", "Windows extended path syntax")
    def test_extended_windows_prefix_cannot_bypass_overlap_check(self):
        nested = self.source / "unused"
        nested.mkdir()
        with self.assertRaises(ValueError):
            self.request_args(output="\\\\?\\" + str(nested))
        with self.assertRaises(ValueError):
            self.request_args(input="\\\\?\\" + str(self.source), output=str(nested))
        args = self.request_args(output="\\\\?\\" + str(self.output))
        self.assertTrue(args[2].samefile(self.output))

    def test_nonempty_output_and_late_collision_are_preserved(self):
        marker = self.output / "result.json"
        marker.write_bytes(b"old result")
        with self.assertRaises(ValueError):
            self.request_args()
        with self.assertRaises(FileExistsError):
            adapter.publish(self.images / "z.jpg", marker)
        self.assertEqual(marker.read_bytes(), b"old result")
        self.assertEqual((self.images / "z.jpg").read_bytes(), b"image")

    def test_reject_redirected_paths_and_foreign_image_names(self):
        for name in ("../z.jpg", "C:z.jpg", str(self.images / "z.jpg"), "m.png"):
            with self.assertRaises(ValueError):
                adapter.image_paths(self.images, ["m.png", name])
        link = self.root / "link"
        try:
            link.symlink_to(self.output, target_is_directory=True)
        except OSError as error:
            self.skipTest(str(error))
        with self.assertRaises(ValueError):
            self.request_args(output=str(link))
        (link / "sub").mkdir()
        with self.assertRaises(ValueError):
            self.request_args(output=str(link / "sub"))

    def test_flash_uses_real_feature_limits_and_only_publishes_bins(self):
        def images(folder, *, names, limit):
            self.assertEqual(names, ["a.JPEG", "m.png", "z.jpg"])
            self.assertGreater(limit, 4000)
            return NS(paths=[Path(folder) / name for name in names])

        def write(result, sparse, colors):
            self.assertEqual((result, colors), ("reconstruction", "RGB"))
            write_sparse(Path(sparse))
            (Path(sparse) / "points3D.ply").write_bytes(b"discard")

        pipeline = mock.Mock()
        pipeline.run.return_value = "reconstruction"
        export = NS(point_colors=lambda result, rgb: rgb(0), write_colmap=write)
        photo = NS(open=lambda path: nullcontext(NS(convert=lambda mode: mode)))
        sys.modules.update({"flashsfm": NS(export=export, pipeline=pipeline), "flashsfm.io": NS(Images=images),
                            "numpy": NS(array=lambda value: value), "PIL": NS(Image=photo)})
        self.run_job("flashsfm", dict(maxFeatures=2048, maxMatches=1024, optPp=True))
        self.torch.manual_seed.assert_called_once_with(42)
        self.torch.cuda.synchronize.assert_called_once_with()
        pipeline.run.assert_called_once_with(mock.ANY, K=2048, KM=1024, KW=1024,
                                            small=((1000, 2048, 1024),), opt_pp=True)

    def test_incomplete_export_has_no_success_marker_or_partial_model(self):
        def incomplete(images, sparse, params, progress):
            write_sparse(sparse)
            (sparse / "images.bin").write_bytes(b"\x00" * 8)

        with mock.patch.object(adapter, "flashsfm", incomplete), redirect_stdout(io.StringIO()) as log:
            with self.assertRaises(ValueError):
                adapter.execute(*self.request_args())
        self.assertNotIn('"progress":100', log.getvalue())
        self.assertEqual(list(self.output.iterdir()), [])

    def test_instantgs_isolates_cache_and_uses_all_registered_views(self):
        original = self.source / "sparse" / "0"
        original.mkdir(parents=True)
        write_sparse(original)
        (original / "points3D.ply").write_bytes(b"stale cache")
        pool = mock.Mock()

        class Manager:
            def __init__(self, jobs, training):
                self.pool, self.jobs = pool, jobs

            def __iter__(self):
                # Upstream safe_state replaces stdout even with quiet enabled.
                sys.stdout = io.StringIO()
                return iter(self.jobs)

        class Bar:
            def __init__(self, total):
                self.n, self.total = 0, total

            def update(self, n):
                self.n += n

        def point_cloud_path(model, iteration):
            return str(Path(model) / "point_cloud" / f"iteration_{iteration}" / "point_cloud.ply")

        def train(args, manager):
            from ooo_ply import header

            self.assertTrue(args.quiet and args.skip_lpips and args.white_background)
            self.assertFalse(args.eval or args.metrics_only)
            self.assertEqual(args.iterations, 751)
            self.assertEqual(Path(args.source_path) / args.images, self.images)
            sparse = Path(args.source_path) / "sparse" / "0"
            self.assertEqual(set(contents(sparse)), set(adapter.BINS))
            (sparse / "points3D.ply").write_bytes(b"temporary cache")
            bar = general.ProgressBar(args.iterations - 1)
            for _ in range(7):
                bar.update(100)
            packed = Path(point_cloud_path(args.model_path, args.iterations))
            packed.parent.mkdir(parents=True)
            packed.write_bytes(header(1, True) + struct.pack("<85xf57x", 1))

        general = NS(ProgressBar=Bar)
        records = {4: NS(name="m.png"), 79: NS(name="a.JPEG")}
        arguments = NS(add_scene_arguments=lambda parser, training: parser.set_defaults(eval=False, metrics_only=False),
                       add_training_arguments=lambda parser: None, check_arguments=mock.Mock())
        sys.modules.update({"arguments": arguments, "train": NS(train=train), "utils": NS(general_utils=general),
                            "utils.colmap": NS(read_extrinsics_binary=lambda path: records),
                            "utils.scene_manager": NS(SceneManager=Manager),
                            "utils.system_utils": NS(point_cloud_path=point_cloud_path)})
        events = self.run_job("instantgs", dict(iterations=751, whiteBackground=True))
        self.assertTrue(any(20 < event < 85 for event in events))
        arguments.check_arguments.assert_called_once()
        pool.shutdown.assert_called_once_with(wait=True)
        self.assertIs(general.ProgressBar, Bar)
        result = (self.output / "final.ply").read_bytes()
        self.assertNotIn(b"exponent", result)
        self.assertEqual(struct.unpack("<59f", result[-236:])[-4:], (1, 0, 0, 0))

    def prepare_vggt(self):
        (self.upstream / "src").mkdir()
        (self.source / "database.db").write_bytes(b"host database")
        (self.engine / "weights").mkdir()
        return self.engine / "weights" / "vggtmu.pt"

    def test_vggt_requires_local_weights_and_rejects_reassigned_ids(self):
        weights = self.prepare_vggt()
        records = [NS(name="m.png", image_id=9, camera_id=1), NS(name="z.jpg", image_id=3, camera_id=1)]
        database = NS(open=lambda path: nullcontext(NS(read_all_images=lambda: records)))
        model, sfm = mock.Mock(), mock.Mock()
        sfm.refine.return_value.images = {3: records[0], 9: records[1]}
        sys.modules.update({"pycolmap": NS(Database=database), "vggtmu": NS(VGGTMu=model),
                            "vggtmu.benchmarks": NS(sfm=sfm)})
        with redirect_stdout(io.StringIO()):
            with self.assertRaises(FileNotFoundError):
                adapter.execute(*self.request_args("vggt-mu"))
            model.from_pretrained.assert_not_called()
            weights.write_bytes(b"local")
            with self.assertRaisesRegex(ValueError, "image IDs"):
                adapter.execute(*self.request_args("vggt-mu"))
        model.from_pretrained.assert_called_once_with(str(weights))
        sfm.refine.return_value.write_binary.assert_not_called()
        self.assertEqual(list(self.output.iterdir()), [])

    def stub(self, name, code):
        path = self.upstream / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(dedent(code), encoding="utf-8")

    def test_isolated_cli_uses_local_weights_and_database_bindings(self):
        # These tiny stand-ins run in a separate -I process with no site packages.
        self.prepare_vggt().write_bytes(b"local weights")
        shutil.copytree(HERE / "adapter", self.engine / "adapter")
        (self.source / "torch.py").write_text("raise RuntimeError('untrusted cwd import')", encoding="ascii")
        self.stub("torch.py", """
            import os, sys
            from types import SimpleNamespace
            assert sys.flags.isolated and sys.dont_write_bytecode
            assert os.environ["TORCH_FORCE_WEIGHTS_ONLY_LOAD"] == "1"
            for event in ("socket.connect", "urllib.Request", "subprocess.Popen", "os.system"):
                try:
                    sys.audit(event)
                except PermissionError:
                    continue
                raise AssertionError(event)
            def manual_seed(seed):
                assert seed == 42
                print("upstream log")
            cuda = SimpleNamespace(synchronize=lambda: None)
        """)
        self.stub("pycolmap.py", """
            from contextlib import nullcontext
            from pathlib import Path
            from types import SimpleNamespace as NS
            records = [NS(name="z.jpg", image_id=8, camera_id=17), NS(name="a.JPEG", image_id=43, camera_id=17)]
            class Database:
                @staticmethod
                def open(path):
                    assert Path(path).parent == Path.cwd()
                    assert Path(path).read_bytes() == b"host database"
                    Path(path).write_bytes(b"private copy")
                    return nullcontext(NS(read_all_images=lambda: records))
        """)
        self.stub("src/vggtmu/__init__.py", """
            from pathlib import Path
            class VGGTMu:
                @classmethod
                def from_pretrained(cls, path):
                    expected = Path(__file__).parents[3] / "weights" / "vggtmu.pt"
                    assert expected.samefile(path) and expected.read_bytes() == b"local weights"
                    return cls()
                def cuda(self):
                    return self
                def eval(self):
                    return self
        """)
        self.stub("src/vggtmu/benchmarks/sfm.py", """
            from pathlib import Path
            from types import SimpleNamespace as NS
            from pycolmap import records
            def predict_cameras(model, paths, resolution):
                assert [p.name for p in paths] == ["a.JPEG", "z.jpg"] and resolution == 320
                return {p.name: i for i, p in enumerate(paths)}
            def seed_reconstruction(database, cameras):
                assert database.read_bytes() == b"private copy" and cameras["z.jpg"] == 1
                return database
            def refine(seed, database):
                assert seed == database
                return NS(images={r.image_id: r for r in records}, write_binary=write_binary)
            def write_binary(folder):
                for name in ("cameras", "images", "points3D", "rigs", "frames"):
                    (Path(folder) / (name + ".bin")).write_bytes((2).to_bytes(8, "little") + b"data")
        """)
        self.request_args("vggt-mu", parameters=dict(imageSize=320))
        before = contents(self.source)
        result = subprocess.run([sys.executable, "-B", "-I", "-S", str(self.engine / "adapter" / "run.py"),
                                 str(self.request)], cwd=self.source, capture_output=True, timeout=15,
                                text=True, encoding="utf-8", errors="replace")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("upstream log", result.stderr)
        self.assert_success(result.stdout, "vggt-mu", dict(imageSize=320))
        self.assertEqual(before, contents(self.source))


if __name__ == "__main__":
    unittest.main()
