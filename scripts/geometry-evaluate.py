"""Development-only scoring of the existing four-view stone protocol.

This does not provide production inference. Consume the outputs of the
unchanged OOOBrush geometry_pan reference renderer, with its held manifest.
"""
import argparse
import hashlib
import json
import math
from pathlib import Path

import numpy as np
from PIL import Image


def psnr(reference, prediction):
    assert reference.size == prediction.size
    mse = np.mean(((np.asarray(reference, dtype=np.float32)
                   - np.asarray(prediction, dtype=np.float32)) / 255) ** 2)
    return float(-10 * math.log10(mse))


def score(reference, output):
    manifest = (reference / "round3/held.json").read_bytes()
    digest = hashlib.sha256(manifest).hexdigest()
    baseline = json.loads((reference / "round4/summary.json").read_text())
    assert digest == baseline["manifest_sha256"]
    views = json.loads(manifest)
    assert len(views) == 4
    run = json.loads((output / "summary.json").read_text())
    groups = {"raw": run["raw"], **{f"threshold-{r['threshold']}": r["splats"] for r in run["results"]}}
    result = {"manifestSha256": digest, "views": len(views), "groups": {}}
    for group, count in groups.items():
        rows = []
        for view in views:
            name = view["name"]
            prefix = output / "evaluation" / group / "held" / Path(name).stem
            with Image.open(reference / "dataset/images" / name) as image:
                src = image.convert("RGB")
            with Image.open(prefix.with_suffix(".ppm")) as image:
                pred = image.convert("RGB")
            assert src.size == pred.size == (1200, 1600)
            alpha = np.loadtxt(prefix.with_suffix(".front.csv"))
            pixels = [p for bucket in view["buckets"] for p in bucket["pixels"]]
            assert len(alpha) == len(pixels) and np.all((alpha >= 0) & (alpha <= 1))
            rows.append({"name": name, "psnr": psnr(src, pred), "frontSum": float(alpha.sum()),
                         "above10": int((alpha > .1).sum()), "observations": len(alpha)})
        total = sum(r["observations"] for r in rows)
        assert total == 3298
        result["groups"][group] = {
            "splats": count, "psnr": float(np.mean([r["psnr"] for r in rows])),
            "frontMean": sum(r["frontSum"] for r in rows) / total,
            "frontOver10": sum(r["above10"] for r in rows) / total,
            "observations": total, "perView": rows,
        }
    return result


def payload(path):
    data = path.read_bytes()
    end = data.index(b"end_header\n") + len(b"end_header\n")
    count = int(next(line.split()[-1] for line in data[:end].splitlines()
                     if line.startswith(b"element vertex ")))
    return np.frombuffer(data[end:], dtype=np.uint8).reshape(count, -1)


def verify_rows(raw_path, output):
    # Check every retained byte, including SH and rotations, not just counts.
    raw = payload(raw_path)
    votes = np.fromfile(output / "votes.bin", dtype=[("empty", "<u4"), ("surface", "<u4"), ("independent", "u1")])
    assert len(votes) == len(raw)
    for threshold in (2, 3, 4):
        mask = (votes["empty"] >= threshold) & (votes["surface"] == 0) & (votes["independent"] != 0)
        assert np.array_equal(raw[~mask], payload(output / f"threshold-{threshold}/final.ply"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    verify_rows(args.output / "raw/final.ply", args.output)
    scores = score(args.reference, args.output)
    with (args.output / "scores.json").open("x", encoding="utf-8") as file:
        json.dump(scores, file, indent=2)
    print(json.dumps({group: {k: v for k, v in data.items() if k != "perView"}
                      for group, data in scores["groups"].items()}, indent=2))
