"""Replay a pinned Mapper comparison on a private DB, never on the original project.

Usage: python sfm-ba-experiment.py --history <ba-room-review> --out <new directory>
Only requires the Python standard library and the same bundled COLMAP as the baseline.
"""
import argparse
import hashlib
import json
import math
from pathlib import Path
import re
import shutil
import statistics
import struct
import subprocess
import time


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def save(path, data):
    staging = path.with_suffix(".new")
    staging.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    staging.replace(path)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def centers(model):
    positions = {}
    with (model / "images.bin").open("rb") as f:
        count, = struct.unpack("<Q", f.read(8))
        for _ in range(count):
            _, w,x,y,z, tx,ty,tz, _ = struct.unpack("<i7di", f.read(64))
            name = bytearray()
            while (c := f.read(1)) != b"\0":
                if not c:
                    raise ValueError("truncated image name")
                name.extend(c)
            n, = struct.unpack("<Q", f.read(8))
            f.seek(24 * n, 1)
            r = ((1-2*(y*y+z*z), 2*(x*y-z*w), 2*(x*z+y*w)),
                 (2*(x*y+z*w), 1-2*(x*x+z*z), 2*(y*z-x*w)),
                 (2*(x*z-y*w), 2*(y*z+x*w), 1-2*(x*x+y*y)))
            positions[name.decode()] = [-sum(r[k][j]*t for k,t in enumerate((tx,ty,tz))) for j in range(3)]
        if len(positions) != count:
            raise ValueError("duplicate registered image")
    return positions


def p95(values):
    a = sorted(values)
    pos = .95*(len(a)-1)
    return a[math.floor(pos)] + (a[math.ceil(pos)]-a[math.floor(pos)])*(pos%1)


def ba_counts(log):
    """A global refinement phase can invoke the Ceres solver more than once."""
    phases = solves = 0
    in_global = False
    for line in log.splitlines():
        if line.endswith(("] Global bundle adjustment", "] Retriangulation and Global bundle adjustment")):
            in_global = True
            phases += 1
        elif "] Registering image #" in line or "] Keeping successful reconstruction" in line:
            in_global = False
        elif in_global and line.endswith("] Bundle adjustment report"):
            solves += 1
    return {"global_phases":phases, "global_ceres_solves":solves}


def logged(args, log):
    with log.open("xb") as out:
        subprocess.run(args, stdout=out, stderr=subprocess.STDOUT, cwd=log.parent, check=True)
    return log.read_text(encoding="utf-8", errors="replace")


def metrics(exe, model, log):
    output = logged([exe, "model_analyzer", "--path", model, "--log_target", "stderr"], log)
    return {key: float(re.search(re.escape(key) + r":\s*([\d.]+)", output)[1])
            for key in ["Registered images", "Mean reprojection error", "Points", "Observations"]}


def compare(exe, candidate, reference, out, ref_info, info):
    out.mkdir()
    logged([exe, "model_comparer", "--input_path1", candidate, "--input_path2", reference,
            "--output_path", out, "--alignment_error", "proj_center", "--default_random_seed", "0",
            "--log_target", "stderr"], out / "compare.log")
    a, b = centers(reference), centers(candidate)
    errors = [tuple(map(float, line.split(","))) for line in (out/"errors.csv").read_text().splitlines()
              if line and not line.startswith("#")]
    if len(errors) != len(a.keys() & b.keys()):
        raise ValueError("incomplete pose comparison")
    extent = math.sqrt(sum((max(p[i] for p in a.values())-min(p[i] for p in a.values()))**2 for i in range(3)))
    lost = sorted(a.keys()-b.keys())
    angle, displacement = map(p95, zip(*errors))
    center_pct = 100 * displacement / extent
    delta = info["Mean reprojection error"] - ref_info["Mean reprojection error"]
    return dict(lost=lost, gained=sorted(b.keys()-a.keys()), angle_p95_deg=angle,
                center_p95_percent=center_pct, reprojection_delta_px=delta,
                passed=not lost and angle<=.5 and center_pct<=.5 and delta<=.02)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--history", type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--recount", action="store_true", help="Re-read existing native logs only, without starting Mapper")
    opts = parser.parse_args()
    if opts.recount:
        data = read(opts.out/"results.json")
        for run in data["runs"]:
            run.update(ba_counts((opts.out/run["label"]/"mapper.log").read_text(encoding="utf-8")))
        save(opts.out/"results.json", data)
        return
    if not opts.history:
        parser.error("--history is required for a new benchmark")
    history, root = opts.history.resolve(), opts.out.resolve()
    timing = read(history/"timing.json")
    args = timing["runs"][0]["command"]
    exe = Path(args[0])
    original = history/"default/database.db"  # already isolated offline benchmark snapshot
    if not original.is_file():
        original = Path(args[args.index("--image_path")+1]).parent/"colmap/database.db"
    if digest(exe) != timing["executable_sha256"] or digest(original) != timing["database_sha256"]:
        raise ValueError("benchmark engine/database identity changed")
    if any(p.exists() and p.stat().st_size for p in (Path(str(original)+s) for s in ("-wal","-journal"))):
        raise ValueError("source is not an offline snapshot")
    root.mkdir(parents=True, exist_ok=False)
    db = root/"database.db"
    shutil.copyfile(original, db)
    if digest(db) != timing["database_sha256"]:
        raise ValueError("private database copy differs")
    data = {"db_sha256": timing["database_sha256"], "engine_sha256":timing["executable_sha256"], "runs":[]}
    ref = history/"default/sparse/0"
    ref_info = metrics(exe, ref, root/"reference.log")

    def trial(label, ratio, auto=False, reference=ref, baseline=ref_info):
        folder = root/label
        output = folder/"sparse"
        output.mkdir(parents=True)
        cmd = list(args)
        for key, val in [("--database_path",str(db)),("--output_path",str(output)),
                         ("--Mapper.ba_global_frames_ratio",str(ratio)),("--Mapper.ba_global_points_ratio",str(ratio))]:
            cmd[cmd.index(key)+1] = val
        if auto:
            for key in ("--Mapper.init_image_id1","--Mapper.init_image_id2"):
                i = cmd.index(key)
                del cmd[i:i+2]
        print("starting", label, flush=True)
        begin = time.monotonic()
        log = logged(cmd, folder/"mapper.log")
        seconds = time.monotonic()-begin
        models = sorted(d for d in output.iterdir() if d.is_dir())
        model = max(models, key=lambda d:len(centers(d)))
        info = metrics(exe, model, folder/"model.log")
        result = dict(label=label, ratio=ratio, seconds=seconds, **ba_counts(log),
                      model=str(model.relative_to(root)), metrics=info, command=cmd)
        if reference is not None:
            result["comparison"] = compare(exe, model, reference, folder/"aligned", baseline, info)
        data["runs"].append(result)
        save(root/"results.json", data)
        print(label, round(seconds,2), info, result.get("comparison"), flush=True)
        return result

    trial20 = trial("pilot-120",1.20)
    trial30 = trial("pilot-130",1.30)
    candidates = [t for t in (trial20,trial30) if t["comparison"]["passed"]]
    if not candidates:
        raise SystemExit("no candidate passed; retain 1.10")
    winner = candidates[0]["ratio"]
    if len(candidates)==2 and trial30["seconds"] <= .95*trial20["seconds"]:
        winner = 1.30
    # Fresh paired runs, alternating order; do not count the old machine timings as repeats.
    paired = []
    for i in range(3):
        order = [1.10,winner] if i%2==0 else [winner,1.10]
        runs = {r:trial(f"paired-{i+1}-{int(round(100*r))}",r) for r in order}
        paired.append(runs)
    auto_ref = trial("automatic-110",1.10,True,None,None)
    auto = trial("automatic-candidate",winner,True,root/auto_ref["model"],auto_ref["metrics"])
    med = {r:statistics.median(row[r]["seconds"] for row in paired) for r in (1.10,winner)}
    data["decision"] = dict(candidate=winner,medians=med,speedup_percent=100*(1-med[winner]/med[1.10]),
                            passed=all(row[r]["comparison"]["passed"] for row in paired for r in row)
                            and auto["comparison"]["passed"] and med[winner]<med[1.10])
    save(root/"results.json",data)
    print(data["decision"],flush=True)
    if not data["decision"]["passed"]:
        raise SystemExit("candidate failed the paired timing or geometry gate; retain 1.10")


if __name__ == "__main__":
    main()
