"""One offline engine job per embedded Python process (python -B -I run.py REQUEST)."""

from argparse import ArgumentParser
from contextlib import chdir, redirect_stdout
import json
import os
from pathlib import Path
import shutil
import stat
import sys
from tempfile import TemporaryDirectory


ADAPTER = Path(__file__).resolve().parent
ENGINE = ADAPTER.parent
BINS = ("cameras.bin", "images.bin", "points3D.bin")
DEFAULTS = {
    "flashsfm": {"maxFeatures": 8192, "maxMatches": 4096, "optPp": False},
    "vggt-mu": {"imageSize": 256},
    "instantgs": {"iterations": 1000, "skipLpips": True, "whiteBackground": False},
}


def parameters(engine, supplied):
    if not isinstance(engine, str) or engine not in DEFAULTS:
        raise ValueError("Unknown optional engine")
    defaults = DEFAULTS[engine]
    if not isinstance(supplied, dict) or supplied.keys() - defaults.keys():
        raise ValueError("Invalid or unknown engine parameters")
    values = defaults | supplied
    for name, value in values.items():
        if type(value) is not type(defaults[name]):
            raise ValueError(f"Wrong type for {name}")

    def check(name, low, high, step=1):
        if not low <= values[name] <= high or values[name] % step:
            raise ValueError(f"{name} must be in {low}..{high}, step {step}")

    if engine == "flashsfm":
        check("maxFeatures", 512, 65536, 4)
        check("maxMatches", 20, values["maxFeatures"], 4)
    elif engine == "vggt-mu":
        check("imageSize", 128, 512, 16)
    else:
        # Upstream's default pruning schedule includes iteration 750.
        check("iterations", 751, 1_000_000)
        if not values["skipLpips"]:
            raise ValueError("Offline PLY training requires skipLpips=true")
    return values


def checked(path, *, directory=False):
    """Check a direct child of a trusted directory without following redirects."""
    info = path.lstat()
    if (stat.S_ISLNK(info.st_mode)
            or getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT
            or not (stat.S_ISDIR(info.st_mode) if directory else stat.S_ISREG(info.st_mode))):
        raise ValueError(f"Unexpected file type or link: {path}")
    return path


def local_path(value, *, directory=False):
    if not isinstance(value, str):
        raise ValueError("Expected an absolute local path")
    path = Path(value)
    drive = path.drive.removeprefix("\\\\?\\")
    if (not path.is_absolute() or value.startswith("//")
            or (os.name == "nt" and (len(drive) != 2 or drive[1] != ":"))
            or any(part.endswith((" ", ".")) or ":" in part for part in path.parts[1:])):
        raise ValueError("Expected an absolute local path without traversal")
    for parent in reversed(path.parents):
        checked(parent, directory=True)
    return checked(path, directory=directory)


def unique_object(pairs):
    obj = dict(pairs)
    if len(pairs) != len(obj):
        raise ValueError("Duplicate request key")
    return obj


def within(path, root):
    # On Windows the extended and ordinary spellings of a path can remain
    # different even after resolve(). Compare existing directory identities.
    return any(parent.samefile(root) for parent in (path, *path.parents))


def read_request(filename):
    path = local_path(filename)
    if path.stat().st_size > 65536:
        raise ValueError("Request too large")
    request = json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique_object)
    if (not isinstance(request, dict)
            or request.keys() != {"version", "engine", "input", "output", "parameters"}
            or type(request["version"]) is not int or request["version"] != 1):
        raise ValueError("Expected a version 1 engine request")
    engine = request["engine"]
    params = parameters(engine, request["parameters"])
    source = local_path(request["input"], directory=True).resolve(strict=True)
    output = local_path(request["output"], directory=True).resolve(strict=True)
    if within(source, output) or within(output, source) or within(output, ENGINE) or any(output.iterdir()):
        raise ValueError("Output must be an empty directory separate from input and engine")
    return engine, source, output, params


def sparse_files(folder):
    files = []
    for name in BINS:
        path = checked(folder / name)
        with path.open("rb") as stream:
            count = stream.read(8)
            if len(count) != 8 or not int.from_bytes(count, "little") or not stream.read(1):
                raise ValueError(f"Empty or truncated COLMAP file: {name}")
        files.append(path)
    return files


def image_paths(folder, names):
    # Never join filenames supplied by a database or reconstruction to a path.
    available = {path.name: path for path in folder.iterdir()}
    unique = set(names)
    if len(names) < 2 or len(unique) != len(names) or unique - available.keys():
        raise ValueError("Expected unique, flat image names present in images/")
    return [checked(available[name]) for name in sorted(names)]


def flashsfm(images, sparse, params, progress):
    import numpy as np
    from PIL import Image
    from flashsfm import export, pipeline
    from flashsfm.io import Images

    names = [path.name for path in images.iterdir() if path.suffix.lower() in {".jpg", ".jpeg", ".png"}]
    if len(names) < 3:
        raise ValueError("FlashSfM requires at least three JPEG or PNG images")
    paths = image_paths(images, names)
    # Disable the automatic half-size JPEG decode so calibration and RGB stay
    # in the same pixel coordinates as the host's images.
    photos = Images(str(images), names=[path.name for path in paths], limit=sys.maxsize)
    features, matches = params["maxFeatures"], params["maxMatches"]
    progress(20, "Extracting features, matching and reconstructing")
    # small alone can only raise the upstream defaults. KM/KW count the
    # coarsest descriptors considered for normal and weak-link matching.
    result = pipeline.run(photos, K=features, KM=matches, KW=matches,
                          small=((1000, features, matches),), opt_pp=params["optPp"])

    def rgb(index):
        with Image.open(photos.paths[index]) as image:
            return np.array(image.convert("RGB"))

    progress(85, "Coloring and exporting sparse points")
    export.write_colmap(result, str(sparse), export.point_colors(result, rgb))


def vggt_mu(source, images, sparse, params, progress):
    weights = checked(checked(ENGINE / "weights", directory=True) / "vggtmu.pt")
    if not weights.stat().st_size:
        raise ValueError("Missing local VGGT-Mu weights")
    # pycolmap can open SQLite read/write. Never open the host's copy.
    database = sparse.parent / "database.db"
    shutil.copyfile(checked(source / "database.db"), database)

    import pycolmap
    from vggtmu import VGGTMu
    from vggtmu.benchmarks import sfm

    with pycolmap.Database.open(str(database)) as db:
        records = db.read_all_images()
    bindings = {image.image_id: (image.name, image.camera_id) for image in records}
    if len(bindings) != len(records):
        raise ValueError("Duplicate database image ID")
    paths = image_paths(images, [image.name for image in records])
    progress(15, "Loading local VGGT-Mu weights")
    model = VGGTMu.from_pretrained(str(weights)).cuda().eval()
    progress(30, "Predicting camera poses")
    cameras = sfm.predict_cameras(model, paths, params["imageSize"])
    progress(65, "Triangulating matches and refining camera poses")
    reconstruction = sfm.refine(sfm.seed_reconstruction(database, cameras), database)
    for image_id, image in reconstruction.images.items():
        if image_id != image.image_id or bindings.get(image_id) != (image.name, image.camera_id):
            raise ValueError("Reconstruction does not match database image IDs")
    reconstruction.write_binary(str(sparse))


def train_with_progress(job, manager, progress):
    from train import train
    from utils import general_utils

    # train() imports its progress class at call time and updates it every
    # 100 steps, even in quiet mode. Emit at most one event per percent.
    original = general_utils.ProgressBar

    class TrainingProgress(original):
        def update(self, n):
            previous = 64 * self.n // self.total
            super().update(n)
            current = 64 * self.n // self.total
            if current > previous:
                progress(20 + current, f"Training Gaussian splats ({self.n}/{self.total})")

    general_utils.ProgressBar = TrainingProgress
    try:
        # Calling train() directly avoids the CLI's unconditional os._exit.
        train(job, manager)
    finally:
        general_utils.ProgressBar = original


def instantgs(source, images, work, params, progress):
    from ooo_ply import unpack

    # InstantGS caches a points3D.ply beside the sparse input. Give it only
    # private copies of the three binaries, and read photos at their real path.
    original = checked(checked(source / "sparse", directory=True) / "0", directory=True)
    scene = work / "scene"
    sparse = scene / "sparse" / "0"
    sparse.mkdir(parents=True)
    for path in sparse_files(original):
        shutil.copyfile(path, sparse / path.name)

    from arguments import add_scene_arguments, add_training_arguments, check_arguments
    from utils.colmap import read_extrinsics_binary
    from utils.scene_manager import SceneManager
    from utils.system_utils import point_cloud_path

    records = read_extrinsics_binary(str(sparse / "images.bin"))
    image_paths(images, [image.name for image in records.values()])
    parser = ArgumentParser(allow_abbrev=False)
    add_scene_arguments(parser, training=True)
    add_training_arguments(parser)
    args = parser.parse_args([])
    args.source_path, args.images, args.model_path = str(scene), str(images), str(work / "model")
    args.iterations = params["iterations"]
    args.white_background = params["whiteBackground"]
    args.skip_lpips = params["skipLpips"]
    # Keep eval and metrics_only off: train all registered photos and save a PLY.
    args.quiet = True
    check_arguments([args])
    progress(15, "Preparing training cameras")
    manager = SceneManager([args], training=True)
    try:
        for job in manager:
            progress(20, "Training Gaussian splats")
            train_with_progress(job, manager, progress)
    finally:
        manager.pool.shutdown(wait=True)
    progress(85, "Decoding InstantGS spherical harmonics")
    packed = local_path(point_cloud_path(args.model_path, args.iterations))
    unpack(packed, work / "final.ply")


def publish(source, target):
    """Atomic, same-volume publication that cannot replace a preexisting file."""
    if os.name == "nt":
        source.rename(target)
    else:
        os.link(source, target)
        source.unlink()


def extended_import_path(path):
    # LoadLibrary cannot resolve the long, hashed DLL names in pycolmap.libs
    # below a deep versioned store. Keep the same absolute local search roots;
    # only change their Windows spelling. No PATH or registry changes.
    if len(path) >= 3 and path[1:3] in (":\\", ":/") and path[0].isalpha():
        return "\\\\?\\" + path.replace("/", "\\")
    return path


def execute(engine, source, output, params):
    images = checked(source / "images", directory=True)
    upstream = checked(ENGINE / "upstream", directory=True)
    # Isolated embedded Python omits the script directory from sys.path.
    sys.path.extend([str(ADAPTER), str(upstream)])
    if engine == "vggt-mu":
        sys.path.append(str(checked(upstream / "src", directory=True)))
    if os.name == "nt":
        sys.path[:] = [extended_import_path(p) for p in sys.path]

    stdout = sys.stdout

    def progress(value, message):
        event = json.dumps({"progress": value, "message": message}, separators=(",", ":"))
        print("OOO_PROGRESS " + event, file=stdout, flush=True)

    progress(0, "Starting " + engine)
    with TemporaryDirectory(dir=output, prefix=".work-") as directory:
        work = Path(directory)
        os.environ["TORCH_HOME"] = str(work / "torch")
        with chdir(work), redirect_stdout(sys.stderr):
            if engine == "instantgs":
                instantgs(source, images, work, params, progress)
            else:
                import torch

                torch.manual_seed(42)
                sparse = work / "sparse"
                sparse.mkdir()
                if engine == "flashsfm":
                    flashsfm(images, sparse, params, progress)
                else:
                    vggt_mu(source, images, sparse, params, progress)
                torch.cuda.synchronize()
        progress(95, "Checking engine output")
        if engine == "instantgs":
            publish(checked(work / "final.ply"), output / "final.ply")
        else:
            files = sparse_files(checked(sparse, directory=True))
            target = output / "sparse"
            target.mkdir()
            (target / "0").mkdir()
            for path in files:
                publish(path, target / "0" / path.name)

    result = {"version": 1, "engine": engine, "actualParameters": params}
    temporary = output / ".result.tmp"
    stream = temporary.open("x", encoding="utf-8")
    try:
        with stream:
            json.dump(result, stream, allow_nan=False)
        publish(temporary, output / "result.json")
    except BaseException:
        temporary.unlink(missing_ok=True)
        raise
    progress(100, "Complete")


def offline(event, args):
    # The pinned Windows APIs need neither network access nor command execution.
    if event in {"urllib.Request", "http.client.connect", "socket.connect", "socket.getaddrinfo",
                 "socket.gethostbyname", "socket.gethostbyaddr", "socket.sendto", "socket.sendmsg",
                 "subprocess.Popen", "os.system", "os.exec", "os.spawn", "os.posix_spawn", "os.startfile"}:
        raise PermissionError(f"Offline engine blocked {event}")


if __name__ == "__main__":
    sys.addaudithook(offline)
    os.environ.update(HF_HUB_OFFLINE="1", TRANSFORMERS_OFFLINE="1", TORCH_FORCE_WEIGHTS_ONLY_LOAD="1")
    os.environ.pop("TORCH_FORCE_NO_WEIGHTS_ONLY_LOAD", None)
    try:
        if len(sys.argv) != 2:
            raise ValueError("Expected one absolute request.json path")
        execute(*read_request(sys.argv[1]))
    except Exception as error:
        print(f"Optional engine failed: {error}", file=sys.stderr, flush=True)
        if error.__cause__ is not None:
            print(f"Cause: {error.__cause__}", file=sys.stderr, flush=True)
        sys.exit(1)
