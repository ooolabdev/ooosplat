"""Offline Phase 01 probe. Run in a new scratch directory, never a user project."""
import argparse
import hashlib
import json
import shutil
import subprocess
from pathlib import Path
from time import perf_counter

from PIL import Image

BASE = Path("baseline")
IMAGES = BASE / "images"
DATABASE = BASE / "database.db"


def prepare(source, count, size):
    paths = sorted(p for p in source.iterdir() if p.suffix.lower() in {".jpg", ".jpeg"})
    if len(paths) < count or count < 3 or size < 256:
        raise ValueError("Provide at least count JPEGs, count >= 3 and size >= 256")
    BASE.mkdir()
    IMAGES.mkdir()
    digest = hashlib.sha256()
    for idx, original in enumerate(paths[:count]):
        with Image.open(original) as image:
            image.thumbnail((size, size), Image.Resampling.LANCZOS)
            output = IMAGES / f"{idx:04}.jpg"
            image.convert("RGB").save(output, quality=95)
            digest.update(hashlib.sha256(output.read_bytes()).digest())
    return dict(images=count, size=size, imageSet=digest.hexdigest())


def colmap(exe):
    if DATABASE.exists():
        raise FileExistsError(DATABASE)
    sparse = BASE / "sparse"
    sparse.mkdir()
    timings = {}
    for command, options in [
        ("feature_extractor", ["--image_path", IMAGES, "--ImageReader.single_camera", "1",
                               "--ImageReader.camera_model", "PINHOLE", "--FeatureExtraction.use_gpu", "1"]),
        ("exhaustive_matcher", ["--FeatureMatching.use_gpu", "1"]),
        ("mapper", ["--image_path", IMAGES, "--output_path", sparse]),
    ]:
        start = perf_counter()
        result = subprocess.run([exe, command, "--database_path", DATABASE, *options],
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        if result.returncode:
            raise RuntimeError(result.stdout[-1800:].decode(errors="replace"))
        timings[command] = round(perf_counter() - start, 3)
    return timings


def run_sfm(method, weights):
    import torch

    scene = Path(method)
    scene.mkdir()
    sparse = scene / "sparse" / "0"
    sparse.mkdir(parents=True)
    shutil.copytree(IMAGES, scene / "images")
    torch.manual_seed(42)
    torch.cuda.reset_peak_memory_stats()
    timings = {}
    start = perf_counter()
    if method == "flash":
        import numpy as np
        from flashsfm import pipeline, export
        from flashsfm.io import Images

        images = Images(str(IMAGES))
        result = pipeline.run(images, small=((1000, 8192, 4096),))
        colors = export.point_colors(result, lambda i: np.array(Image.open(images.paths[i]).convert("RGB")))
        export.write_colmap(result, str(sparse), colors)
    else:
        from vggtmu import VGGTMu
        from vggtmu.benchmarks import sfm

        model = VGGTMu.from_pretrained(str(weights)).cuda().eval()
        cameras = sfm.predict_cameras(model, sorted(IMAGES.glob("*.jpg")), 256)
        torch.cuda.synchronize()
        timings["pose"] = round(perf_counter() - start, 3)
        database = scene / "database.db"
        shutil.copyfile(DATABASE, database)
        rec = sfm.refine(sfm.seed_reconstruction(database, cameras), database)
        rec.write_binary(str(sparse))
    torch.cuda.synchronize()
    timings["seconds"] = round(perf_counter() - start, 3)
    timings["peakTorchMiB"] = round(torch.cuda.max_memory_allocated() / 2**20, 1)
    return timings



def analyze(scene):
    """Read back every model, including secondary components. Poses alone are not evidence."""
    import numpy as np
    import pycolmap

    models = []
    for folder in sorted((scene / "sparse").iterdir()):
        if not folder.is_dir():
            continue
        rec = pycolmap.Reconstruction(str(folder))
        if not rec.is_valid() or not rec.num_points3D() or not rec.num_reg_images():
            raise ValueError(f"Invalid or empty reconstruction: {folder}")
        observations = {}
        parent = {}

        def root(node):
            while parent[node] != node:
                parent[node] = parent[parent[node]]
                node = parent[node]
            return node

        for i in rec.reg_image_ids():
            image = rec.image(i)
            if not (scene / "images" / image.name).is_file():
                raise ValueError(f"No image: {image.name}")
            observations[image.name] = image.num_points3D
            parent[i] = i
        singletons = 0
        for point in rec.points3D.values():
            ids = [obs.image_id for obs in point.track.elements]
            if not ids or not np.isfinite(point.xyz).all():
                raise ValueError("Invalid point")
            if len(ids) == 1:
                singletons += 1
            for i in ids[1:]:
                parent[root(i)] = root(ids[0])
        models.append(dict(model=folder.name, views=len(observations),
                           components=len({root(i) for i in parent}),
                           points=rec.num_points3D(), singletons=singletons,
                           minSupport=min(observations.values()),
                           errorPx=round(rec.compute_mean_reprojection_error(), 5),
                           heldOut=sorted(observations)[::8]))
    if not models:
        raise ValueError("Missing sparse model")
    return models


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    prep = sub.add_parser("prepare")
    prep.add_argument("source", type=Path)
    prep.add_argument("--count", type=int, default=32)
    prep.add_argument("--size", type=int, default=768)
    sub.add_parser("colmap").add_argument("exe", type=Path)
    sub.add_parser("flash")
    sub.add_parser("mu_sfm").add_argument("weights", type=Path)
    sub.add_parser("analyze").add_argument("scene", type=Path)
    args = parser.parse_args()
    if args.command == "prepare":
        answer = prepare(args.source, args.count, args.size)
    elif args.command == "colmap":
        answer = colmap(args.exe)
    elif args.command == "analyze":
        answer = analyze(args.scene)
    else:
        answer = run_sfm(args.command, getattr(args, "weights", None))
    print(json.dumps(answer, allow_nan=False))
