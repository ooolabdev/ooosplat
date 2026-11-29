"""Offline Ceres Mapper A/B on a real ERP (or mixed ERP) project. No training."""
import argparse
from collections import Counter
from contextlib import closing
from pathlib import Path
import json
import re
import runpy
import shutil
import sqlite3
import struct
import time

common = runpy.run_path(str(Path(__file__).resolve().parents[2] / "scripts/sfm-ba-experiment.py"))
digest, save = common["digest"], common["save"]


def recorded_recipe(project):
    text = (project / "logs/colmap.log").read_text(encoding="utf-8", errors="replace")
    # Parse only complete ordinary Mapper invocations, not adjacent engine commands.
    for segment in reversed(text.split("\nexecutable:")):
        match = re.search(r"^arguments:\n  mapper\n((?:  [^\n]+\n)+)", segment, re.M)
        if not match or not re.search(r"^exit_code: Some\(0\)", segment, re.M):
            continue
        tokens = [x.strip() for x in match[1].splitlines()]
        opts = dict(zip(tokens[::2], tokens[1::2], strict=True))
        if len(opts)*2 != len(tokens):
            raise ValueError("duplicate options")
        allowed = {"--database_path","--image_path","--output_path","--Mapper.image_list_path",
                   "--Mapper.fix_existing_frames","--Mapper.ba_refine_principal_point",
                   "--Mapper.init_min_tri_angle","--Mapper.init_max_forward_motion",
                   "--Mapper.tri_ignore_two_view_tracks","--Mapper.ba_local_backend","--Mapper.ba_global_backend"}
        if set(opts)-allowed or opts.get("--Mapper.ba_global_backend") != "CERES" or opts.get("--Mapper.ba_local_backend") != "CERES":
            raise ValueError("not a supported, unconstrained spherical Ceres replay")
        if opts.get("--Mapper.fix_existing_frames","0") != "0":
            raise ValueError("fixed input cameras are not part of this replay")
        pairs = re.findall(r"Registering initial image pair #(\d+) and #(\d+)", segment[match.end():])
        if not pairs:
            raise ValueError("no recorded initial pair")
        return opts, pairs[0]
    raise ValueError("no successful Mapper command in log")


def mixed_control(project, root, engine, original_pair):
    """Real ERP and derived pinhole fronts at disjoint capture times, not two real devices."""
    work = project/"work"
    train = work/"panorama-training"
    camera = (train/"sparse/0/cameras.bin").read_bytes()
    count, _, model, width, height, *intr = struct.unpack("<QiiQQ4d",camera)
    if (count,model,width,height) != (1,1,512,512):
        raise ValueError("unexpected derived pinhole calibration")
    manifest = json.loads((train/"manifest.json").read_text(encoding="utf-8"))
    entries = sorted((e for e in manifest["faces"] if e["face"]=="front"),key=lambda e:e["source_frame_index"])
    fixed = {int(v) for v in original_pair}
    frames = root/"images"
    frames.mkdir()
    lists = {"EQUIRECTANGULAR":[], "PINHOLE":[]}
    anchors = {}
    for i, e in enumerate(entries):
        name = e["erp_name"]
        if Path(name).name != name or Path(e["image_name"]).parts != (f"erp_{e['erp_image_id']:010}","front.png"):
            raise ValueError("unexpected image name in fixture")
        if i%4==0 or e["erp_image_id"] in fixed:
            kind, dest, src = "EQUIRECTANGULAR", name, work/"colmap_frames"/name
            if e["erp_image_id"] in fixed:
                anchors[e["erp_image_id"]] = dest
        elif i%4==1:
            kind, dest, src = "PINHOLE", f"perspective_{e['source_frame_index']:010}.png", train/"images"/e["image_name"]
        else:
            continue
        lists[kind].append(dest)
        shutil.copyfile(src,frames/dest)
    db = root/"mixed-features.db"
    for kind,names in lists.items():
        lst = root/f"{kind}-images.txt"
        lst.write_text("\n".join(names)+"\n",encoding="utf-8")
        params = (f'{manifest["config"]["sfmWidth"]},{manifest["config"]["sfmHeight"]}'
                  if kind=="EQUIRECTANGULAR" else ",".join(map(str,intr)))
        args = [engine,"feature_extractor","--database_path",db,"--image_path",frames,"--image_list_path",lst,
                "--ImageReader.camera_model",kind,"--ImageReader.camera_params",params,"--ImageReader.single_camera","1",
                "--FeatureExtraction.use_gpu","1","--FeatureExtraction.gpu_index","0",
                "--FeatureExtraction.max_image_size","2048","--SiftExtraction.max_num_features","4096","--log_target","stderr"]
        save(root/f"extract-{kind}.json",list(map(str,args)))
        common["logged"](args,root/f"extract-{kind}.log")
    args = [engine,"exhaustive_matcher","--database_path",db,"--FeatureMatching.use_gpu","1",
            "--FeatureMatching.gpu_index","0","--log_target","stderr"]
    save(root/"matching-command.json",list(map(str,args)))
    common["logged"](args,root/"matching.log")
    with closing(sqlite3.connect(db)) as conn:
        if tuple(conn.execute("pragma wal_checkpoint(truncate)").fetchone()) not in ((0,0,0),(0,-1,-1)):
            raise ValueError("incomplete checkpoint on constructed private fixture")
        ids = dict(conn.execute("select name,image_id from images"))
        kinds = dict(conn.execute("select c.model,count(*) from cameras c join images i using(camera_id) group by c.model"))
    if kinds != {17:len(lists["EQUIRECTANGULAR"]),1:len(lists["PINHOLE"])}:
        raise ValueError("missing or misassigned mixed-fixture cameras")
    return db, frames, tuple(str(ids[anchors[int(v)]]) for v in original_pair)


def cross_tracks(model, views):
    """Count genuine 3D tracks with both an ERP and a perspective observation."""
    types = {}
    with (model/"images.bin").open("rb") as f:
        for _ in range(struct.unpack("<Q",f.read(8))[0]):
            image_id, = struct.unpack_from("<i",f.read(64))
            name = bytearray()
            while (ch := f.read(1)) != b"\0":
                if not ch:
                    raise ValueError("truncated image name")
                name.extend(ch)
            types[image_id] = views[name.decode()] == 17
            f.seek(24*struct.unpack("<Q",f.read(8))[0],1)
    cross = 0
    with (model/"points3D.bin").open("rb") as f:
        for _ in range(struct.unpack("<Q",f.read(8))[0]):
            n, = struct.unpack_from("<Q",f.read(51),43)
            data = f.read(8*n)
            if len(data) != 8*n:
                raise ValueError("truncated track")
            kinds = {types[i] for i,_ in struct.iter_unpack("<ii",data)}
            cross += len(kinds)==2
    return cross


def run(project, root, engine, reverse, auto, mixed=False):
    opts, pair = recorded_recipe(project)
    work = project/"work/colmap"
    original = work/"database.db"
    def offline():
        for suffix in ("-wal", "-journal"):
            f = Path(str(original)+suffix)
            if f.exists() and f.stat().st_size:
                raise ValueError("source is not an offline database")
    offline()
    if root.is_relative_to(project):
        raise ValueError("output must be outside the original project")
    root.mkdir(parents=True, exist_ok=False)
    source_sha = digest(original)
    state_sha = digest(project/"state.json")
    clone = root/"features.db"
    if mixed:
        clone,frames,pair = mixed_control(project,root,engine,pair)
        opts.pop("--Mapper.image_list_path",None)
        opts.update({"--Mapper.fix_existing_frames":"0","--Mapper.ba_refine_principal_point":"0"})
    else:
        shutil.copyfile(original, clone)
        if digest(clone) != source_sha:
            raise ValueError("database changed during copy")
    with closing(sqlite3.connect(clone.as_uri()+"?mode=ro",uri=True)) as conn:
        if conn.execute("pragma quick_check").fetchone() != ("ok",):
            raise ValueError("invalid database")
        views = dict(conn.execute("select i.name,c.model from images i join cameras c on c.camera_id=i.camera_id"))
    if not mixed:
        frames = root/"images"
        frames.mkdir()
        for name in views:
            if Path(name).name != name or name in (".",".."):
                raise ValueError("unexpected fixture image name")
            shutil.copyfile(project/"work/colmap_frames"/name, frames/name)
    if "--Mapper.image_list_path" in opts:
        registered_list = root/"mapper-images.txt"
        shutil.copyfile(work/"mapper-images.txt",registered_list)
        opts["--Mapper.image_list_path"] = str(registered_list)
    opts.update({"--image_path":str(frames),"--Mapper.random_seed":"0"})
    if not auto:
        opts.update({"--Mapper.init_image_id1":pair[0],"--Mapper.init_image_id2":pair[1]})
    results = {"scene":project.name,"derivedMixedControl":mixed,"engineSha256":digest(engine),"dbSha256":digest(clone),
               "inputByCameraModel":dict(Counter(views.values())),"fixedPair":None if auto else pair,"runs":{}}
    if 17 not in views.values():
        raise ValueError("fixture contains no actual EQUIRECTANGULAR camera")
    for ratio in (("1.30","1.10") if reverse else ("1.10","1.30")):
        folder = root/ratio
        sparse = folder/"sparse"
        sparse.mkdir(parents=True)
        db = folder/"database.db"
        shutil.copyfile(clone, db)
        if digest(db) != results["dbSha256"]:
            raise ValueError("Mapper database copy differs from the paired fixture")
        opts.update({"--database_path":str(db),"--output_path":str(sparse),
                     "--Mapper.ba_global_frames_ratio":ratio,"--Mapper.ba_global_points_ratio":ratio})
        args = [engine,"mapper",*[arg for kv in opts.items() for arg in kv],"--log_target","stderr"]
        save(folder/"command.json",list(map(str,args)))
        print(f"Starting {project.name}: {ratio}",flush=True)
        begin = time.monotonic()
        log = common["logged"](args, folder/"mapper.log")
        elapsed = time.monotonic()-begin
        models = sorted(p for p in sparse.iterdir() if (p/"images.bin").is_file())
        if not models:
            raise ValueError("no model produced")
        model = max(models, key=lambda m:len(common["centers"](m)))
        names = common["centers"](model).keys()
        info = common["metrics"](engine,model,folder/"analyzer.log")
        out = {"seconds":elapsed,"model":str(model.relative_to(root)),"metrics":info,
               "registeredByCameraModel":dict(Counter(views[n] for n in names)),
               "actualInitialPairs":re.findall(r"Registering initial image pair #(\d+) and #(\d+)",log),
               "global_phases":common["ba_counts"](log)["global_phases"]}
        if mixed:
            out["crossTracks"] = cross_tracks(model,views)
        if not auto and (not out["actualInitialPairs"] or tuple(out["actualInitialPairs"][0]) != tuple(pair)):
            raise ValueError("controlled initial pair was not used")
        results["runs"][ratio] = out
        save(root/"result.json",results)
        print(json.dumps(out),flush=True)
    base, trial = (results["runs"][r] for r in ("1.10","1.30"))
    comparison = common["compare"](engine,root/trial["model"],root/base["model"],root/"aligned",base["metrics"],trial["metrics"])
    if mixed:
        comparison["passed"] &= base["crossTracks"]>0 and trial["crossTracks"]>0
    comparison["seconds_change_pct"] = 100*(trial["seconds"]/base["seconds"]-1)
    results["comparison"] = comparison
    offline()
    if digest(original) != source_sha or digest(project/"state.json") != state_sha:
        raise ValueError("original project changed during comparison")
    save(root/"result.json",results)
    print(json.dumps(comparison),flush=True)
    return comparison["passed"]


def compare_production(root, out, engine):
    """Measure the real automatic v4/v5 models written by the Rust integration test."""
    rows = json.loads((root/"result.json").read_text(encoding="utf-8"))
    if [r["version"] for r in rows] != [4,5]:
        raise ValueError("expected paired v4/v5 results")
    out.mkdir(parents=True,exist_ok=False)
    models = []
    for r in rows:
        model = (root/r["model"]).resolve()
        stage = root/f"v{r['version']}"
        if not model.is_relative_to(stage):
            raise ValueError("unexpected model location")
        log = (stage/"logs/colmap.log").read_text(encoding="utf-8")
        models.append(model)
        r["pairs"] = re.findall(r"Registering initial image pair #(\d+) and #(\d+)",log)
        r["metrics"] = common["metrics"](engine,model,out/f"analyzer-v{r['version']}.log")
        r["global_phases"] = common["ba_counts"](log)["global_phases"]
    result = common["compare"](engine,models[1],models[0],out/"aligned",rows[0]["metrics"],rows[1]["metrics"])
    save(out/"comparison.json",{"runs":rows,"comparison":result})
    print(json.dumps(result),flush=True)
    return result["passed"]


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    src = p.add_mutually_exclusive_group(required=True)
    src.add_argument("--project",type=Path)
    src.add_argument("--production-run",type=Path,help="compare the native Rust v4/v5 smoke models without another reconstruction")
    p.add_argument("--out",type=Path,required=True)
    p.add_argument("--colmap",type=Path,required=True)
    p.add_argument("--candidate-first",action="store_true")
    p.add_argument("--auto-pair",action="store_true")
    p.add_argument("--mixed-control",action="store_true",help="run a controlled mixed-projection test using disjoint real ERP and front views")
    a = p.parse_args()
    if a.production_run:
        if a.candidate_first or a.auto_pair or a.mixed_control:
            p.error("replay flags do not apply to --production-run")
        raise SystemExit(0 if compare_production(a.production_run.resolve(),a.out.resolve(),a.colmap.resolve()) else 2)
    raise SystemExit(0 if run(a.project.resolve(),a.out.resolve(),a.colmap.resolve(),a.candidate_first,a.auto_pair,a.mixed_control) else 2)
