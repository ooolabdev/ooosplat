"""Developer acceptance tool (numpy/Pillow); never used by the app or worker."""
import argparse
import hashlib
import json
import os
import re
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import numpy as np
from PIL import Image


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def views(dataset):
    sparse = dataset / "sparse"
    if not (sparse / "cameras.bin").is_file():
        sparse = sparse / "0"
    cameras = {}
    with (sparse / "cameras.bin").open("rb") as f:
        for _ in range(struct.unpack("<Q", f.read(8))[0]):
            cid, kind, w, h = struct.unpack("<IiQQ", f.read(24))
            if kind not in (0, 1):
                raise ValueError("Expected a pinhole training fixture")
            fx, = struct.unpack("<d", f.read(8))
            fy = fx if kind == 0 else struct.unpack("<d", f.read(8))[0]
            cx, cy = struct.unpack("<dd", f.read(16))
            cameras[cid] = dict(width=w, height=h, fx=fx, fy=fy, cx=cx, cy=cy)
    records = []
    with (sparse / "images.bin").open("rb") as f:
        for _ in range(struct.unpack("<Q", f.read(8))[0]):
            f.read(60)
            cid, = struct.unpack("<I", f.read(4))
            name = bytearray()
            while (char := f.read(1)) != b"\0":
                if not char or len(name) > 4096:
                    raise ValueError("Invalid COLMAP image")
                name.extend(char)
            size, = struct.unpack("<Q", f.read(8))
            f.seek(size * 24, 1)
            records.append((name.decode(), cameras[cid]))
    sorted_views = sorted(records)
    if len(records) < 3:
        raise ValueError("Need at least three registered views")
    result = []
    for name, camera in (sorted_views[0], sorted_views[len(records)//2], sorted_views[-1]):
        path = (dataset / "images" / name).resolve()
        if not path.is_relative_to((dataset / "images").resolve()):
            raise ValueError("Invalid COLMAP image path")
        result.append(dict(name=name, camera=camera, sha256=digest(path)))
    return result


def main():
    args = argparse.ArgumentParser()
    args.add_argument("manifest", type=Path)
    args.add_argument("dataset", type=Path)
    args.add_argument("--device", default=0, type=int)
    args = args.parse_args()
    manifest = args.manifest.resolve()
    dataset = args.dataset.resolve()
    pack = json.loads(manifest.read_bytes())
    inputs = views(dataset)
    root = Path(tempfile.mkdtemp(prefix="webgpu-compare-", dir=Path(__file__).resolve().parents[1]/".cache/geometry-dev"))
    output, report = {}, {}
    resolve = lambda a: (manifest.parent / a["path"]).resolve()
    for kind in ("cpu", "webgpu"):
        req = dict(version=1, jobId="compare-"+kind, resourceManifest=str(manifest), resourceSha256=digest(manifest),
                   modelId="moge2-vitb-normal", device={"kind": kind}, inputRoot=str(dataset/"images"),
                   outputRoot=str(root/kind), model={"kind":"moge2","parameters":{"images":inputs,"normals":True}})
        if kind == "webgpu":
            req["device"]["index"] = args.device
        job = root / (kind+".json")
        job.write_text(json.dumps(req), encoding="utf8")
        env = os.environ.copy()
        loader = {"win32":"PATH", "darwin":"DYLD_LIBRARY_PATH"}.get(sys.platform, "LD_LIBRARY_PATH")
        env[loader] = os.pathsep.join(filter(None, [str(resolve(pack["runtime"]).parent), str(resolve(pack["webgpu"]["plugin"]).parent), env.get(loader)]))
        start = time.monotonic()
        proc = subprocess.run([resolve(pack["worker"]),"--request",job], env=env, capture_output=True, text=True, timeout=300)
        wall = time.monotonic()-start
        (root/(kind+".log")).write_text(proc.stdout+"\n"+proc.stderr, encoding="utf8")
        if proc.returncode:
            raise RuntimeError(f"{kind}: exit {proc.returncode}; details in {root}")
        events = [json.loads(line) for line in proc.stdout.splitlines() if line.startswith("{")]
        completed = [e for e in events if e["event"] == "imageComplete"]
        assert [e["current"] for e in completed] == [1,2,3] and all(e["jobId"] == req["jobId"] for e in completed)
        output[kind] = []
        for e in completed:
            folder = root/kind/e["mapIdentity"]
            receipt = json.loads((folder/"receipt.json").read_bytes())
            assert receipt["inputIdentity"] == e["mapIdentity"]
            for channel in ("depth","normal"):
                assert receipt[channel]["sha256"] == digest(folder/(channel+".png"))
            output[kind].append(folder)
        verified = [e for e in events if e["event"] == "backendVerified"]
        if kind == "webgpu":
            assert len(verified)==1 and verified[0]["gpuComputeNodes"]>0
        report[kind] = dict(wall_s=round(wall,3), session_ms=int(re.search(r"moge_session_ms=(\d+)",proc.stderr)[1]),
            predict_ms=[int(x) for x in re.findall(r"moge_prediction_ms=(\d+)",proc.stderr)], provider=verified)
    metrics = []
    for c,g in zip(output["cpu"],output["webgpu"]):
        def read(folder, channel):
            with Image.open(folder/(channel+".png")) as image:
                return np.array(image).astype(np.float64)
        a,b = read(c,"depth"),read(g,"depth")
        valid = (a>0)&(b>0)
        iou = float(valid.sum()/((a>0)|(b>0)).sum())
        mae = float(np.abs(a[valid]-b[valid]).mean()/65535)
        n,m = read(c,"normal")[valid]/127.5-1,read(g,"normal")[valid]/127.5-1
        cosine = (n*m).sum(axis=1)/(np.linalg.norm(n,axis=1)*np.linalg.norm(m,axis=1)).clip(min=1e-12)
        angle = float(np.degrees(np.arccos(cosine.clip(-1,1))).mean())
        metrics.append(dict(valid_iou=iou, normalized_depth_mae=mae, mean_normal_degrees=angle))
    report["images"] = metrics
    print(json.dumps(report, indent=2))
    (root/"results.json").write_text(json.dumps(report,indent=2),encoding="utf8")
    print(root)
    if not all(m["valid_iou"] >= 0.98 and m["normalized_depth_mae"] <= 0.01 and m["mean_normal_degrees"] <= 3 for m in metrics):
        raise RuntimeError("CPU/GPU map parity gate failed")


if __name__ == "__main__":
    main()
