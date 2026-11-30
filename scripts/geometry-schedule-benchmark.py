"""Replay only a saved geometry command in a NEW project; never resume training.

Python's JSON integers preserve the original f64 camera bits. The worker checks
every input hash, the resource manifest and the selected physical adapter.
"""
import argparse
import hashlib
import json
import os
import shutil
import struct
import subprocess
import tempfile
import time
import uuid
from pathlib import Path


def owned(root, relative):
    candidate = (root / relative).resolve()
    if not candidate.is_relative_to(root) or candidate == root:
        raise ValueError("benchmark path outside project")
    return candidate


def main():
    p = argparse.ArgumentParser(__doc__)
    p.add_argument("request", type=Path)
    p.add_argument("manifest", type=Path)
    p.add_argument("--exact", action="store_true")
    p.add_argument("--repeat-reliable-votes", type=int, metavar="N",
                   help="synthetic stress: repeat genuine camera poses/depths on their own raw PLY")
    args = p.parse_args()
    request = json.loads(args.request.read_bytes())
    manifest = args.manifest.resolve()
    resources = json.loads(manifest.read_bytes())
    capability = resources["geometryComputeProtocol"]
    if capability not in (2, 3) and not (capability == 1 and args.exact and not args.repeat_reliable_votes):
        raise ValueError("a streaming worker is required for bounded jobs; v1 is only allowed with --exact")
    if capability != 3 and any(v.get("erpParent") is not None for v in request["views"]):
        raise ValueError("ERP faces require a worker with parent-aware voting")
    staging = Path(__file__).resolve().parents[1] / ".cache" / "geometry-gpu-validation"
    staging.mkdir(exist_ok=True, parents=True)
    root = Path(tempfile.mkdtemp(prefix="schedule-", dir=staging))
    old = Path(request["projectRoot"]).resolve()
    old_dataset = owned(old, request["datasetRelative"])
    dataset = root / "dataset"
    original_views = request["views"]
    if args.repeat_reliable_votes:
        if request["operation"]["kind"] != "votes" or not 65 <= args.repeat_reliable_votes <= 4096:
            raise ValueError("repeat only applies to a vote fixture (65..4096 views)")
        original_views = [v for v in original_views if struct.unpack(">d", v["confidenceBits"].to_bytes(8, "big"))[0] >= 0.4]
        if not original_views:
            raise ValueError("no reliable cameras")
        source_views = [original_views[i % len(original_views)] for i in range(args.repeat_reliable_votes)]
    else:
        source_views = original_views
    request["views"] = []
    for i, v in enumerate(source_views):
        name = Path(v["name"]).with_suffix(".png")
        source = owned(old_dataset / "depths", name)
        if args.repeat_reliable_votes:
            v = dict(v, name=f"stress-{i:04}.jpg")
            name = Path(v["name"]).with_suffix(".png")
        request["views"].append(v)
        dest = owned(dataset / "depths", name)
        dest.parent.mkdir(exist_ok=True, parents=True)
        # Only input depths are linked, and never opened for writing.
        try:
            os.link(source, dest)
        except OSError:
            shutil.copyfile(source, dest)
    op = request["operation"]
    if op["kind"] == "votes":
        shutil.copyfile(owned(old, op["source_relative"]), root / "raw.ply")
        op["source_relative"] = "raw.ply"
    request.update(projectRoot=str(root), datasetRelative="dataset", jobId=str(uuid.uuid4()),
                   resourceManifest=str(manifest), resourceSha256=hashlib.sha256(manifest.read_bytes()).hexdigest())
    if args.exact:
        request.pop("policy", None)
    else:
        request["policy"] = "bounded64V2"
    job = root / "work" / "geometry-compute" / request["jobId"]
    job.mkdir(parents=True)
    path = job / "request.json"
    path.write_text(json.dumps(request), encoding="utf-8")
    print(f"Isolated geometry benchmark: {job}", flush=True)
    start = time.monotonic()
    with (root / "worker.stdout").open("xb") as out, (root / "worker.stderr").open("xb") as err:
        subprocess.run([resources["worker"]["path"], "--geometry-request", str(path)],
                       stdout=out, stderr=err, check=True)
    receipt = json.loads((job / "receipt.json").read_bytes())
    prior = args.request.parent / "receipt.json"
    if prior.is_file() and not args.repeat_reliable_votes and len(original_views) <= 64:
        old_receipt = json.loads(prior.read_bytes())
        if old_receipt["output"] != receipt["output"]:
            raise AssertionError("output differs from the frozen exhaustive baseline")
        print("All output hashes, counts and maxima match the frozen exhaustive baseline.")
    print(json.dumps({"wallSeconds": time.monotonic() - start,
                     "stats": receipt["stats"], "job": str(job)}, indent=2))


if __name__ == "__main__":
    main()
