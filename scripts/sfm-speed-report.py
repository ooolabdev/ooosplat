"""Summarize measured wall times; intentionally never add savings from different projects."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import runpy
import sqlite3
import struct
import subprocess
import tempfile
from contextlib import ExitStack, closing


def load(p):
    return json.loads(p.read_text(encoding="utf-8"))


def gain(old, new):
    return round(100 * (1 - new / old), 2)


def ranked_pairs(log):
    query = None
    pairs = []
    for line in log.splitlines():
        start = re.search(r"Querying for image (.+?) \[\d+/\d+\]", line)
        result = re.search(r"\bimage_name=(.+?), score=", line)
        if start:
            query = start[1]
        elif result:
            if query is None:
                raise ValueError("retrieval hit without a query")
            pairs.append((result[1], query))
    return pairs


def verify_rank_prefix(exe, fixture):
    # Independent real K=30 query, not an assumption that K=60 has the same prefix.
    work = (fixture / "work/colmap").resolve(strict=True)
    index, = (work / "retrieval-index-v1").glob("*.index")
    first = (work / "input-pairs.txt").read_bytes()
    submitted = [tuple(line.split()) for line in first.decode("utf-8").splitlines()]
    evidence = Path(tempfile.mkdtemp(prefix="rank30-check-", dir=fixture)).resolve()
    log = evidence / "retrieval.log"
    with log.open("xb") as sink:
        subprocess.run([str(exe.resolve(strict=True)), "vocab_tree_retriever", "--database_path", "database.db",
                        "--vocab_tree_path", str(index.relative_to(work)), "--database_image_list_path", "retrieval-source.txt",
                        "--query_image_list_path", "retrieval-query.txt", "--num_images", "30"],
                       cwd=work, stdout=sink, stderr=subprocess.STDOUT, check=True)
    actual = ranked_pairs(log.read_text(encoding="utf-8", errors="replace"))
    return {"native_k":30, "count":len(actual), "same_ordered_pairs":actual == submitted and len(actual) == len(set(actual)) == 30,
            "first_pairs_sha256":hashlib.sha256(first).hexdigest(), "log":str(log.relative_to(fixture.resolve()))}


def same_correspondences(left, right):
    left, right = left or b"", right or b""
    if len(left) != len(right) or len(left) % 8:
        return False
    return sorted(struct.iter_unpack("<II", left)) == sorted(struct.iter_unpack("<II", right))


def database_comparison(old, new):
    """Compare closed private work DBs without treating equal row counts as equal evidence."""
    summary = {}
    with ExitStack() as stack:
        dbs = [
            stack.enter_context(closing(sqlite3.connect(p.resolve(strict=True).as_uri() + "?mode=ro", uri=True)))
            for p in (old, new)
        ]
        for db in dbs:
            db.execute("PRAGMA query_only=ON")
            db.execute("BEGIN")
        for table in ("cameras","images","rigs","rig_sensors","frames","frame_data","pose_priors",
                      "keypoints","descriptors","matches","two_view_geometries"):
            layout = [list(db.execute(f"PRAGMA table_info({table})")) for db in dbs]
            if not layout[0] or layout[0] != layout[1]:
                raise ValueError(f"missing or incompatible {table} schema")
            columns = [r[1] for r in layout[0]]
            pk = sorted((r[5],i) for i,r in enumerate(layout[0]) if r[5])
            # Rig memberships in this build have a UNIQUE, rather than a declared
            # PRIMARY key. Their stable identity is the set of referencing IDs.
            keys = [i for _,i in pk] or [i for i,n in enumerate(columns) if n.endswith("_id") or n=="sensor_type"]
            if not keys:
                raise ValueError(f"no comparable key in {table}")
            ordering = ",".join(str(i+1) for i in keys)
            streams = [iter(db.execute(f"SELECT * FROM {table} ORDER BY {ordering}")) for db in dbs]
            a,b = (next(s,None) for s in streams)
            only_a = only_b = changed = common = 0
            differing = {}
            reorder = content = 0
            while a is not None or b is not None:
                ka = tuple(a[i] for i in keys) if a is not None else None
                kb = tuple(b[i] for i in keys) if b is not None else None
                if b is None or (a is not None and ka < kb):
                    only_a += 1
                    a = next(streams[0], None)
                    continue
                if a is None or kb < ka:
                    only_b += 1
                    b = next(streams[1], None)
                    continue
                common += 1
                if a != b:
                    changed += 1
                    for i, name in enumerate(columns):
                        if a[i] == b[i]:
                            continue
                        differing[name] = differing.get(name, 0) + 1
                        if table in ("matches", "two_view_geometries") and name == "data":
                            if same_correspondences(a[i], b[i]):
                                reorder += 1
                            else:
                                content += 1
                a,b = (next(s,None) for s in streams)
            summary[table] = {"common":common,"only_baseline":only_a,"only_optimized":only_b,
                              "different_rows":changed,"different_columns":differing}
            if table in ("matches","two_view_geometries"):
                summary[table].update(reordered_pairs=reorder,changed_correspondence_sets=content)
    return summary


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--room", type=Path, required=True)
    p.add_argument("--replays", type=Path, required=True)
    p.add_argument("--compare-models-with", type=Path,
                   help="Compare private 201-image models and independently verify the real K=30 positive fixture ranking")
    p.add_argument("--require-complete", action="store_true",
                   help="Exit nonzero on a missing native result, registration loss or failed pose gate")
    args = p.parse_args()
    result = {}
    ba = load(args.room / "results.json")
    result["ba"] = ba.get("decision", {"status":"incomplete","finished_runs":len(ba["runs"])})
    index = args.replays / "retrieval-349/result.json"
    if index.is_file():
        data = load(index)
        times = {flag: sum(r["seconds"] for r in data["runs"] if r["cache"]==flag) for flag in (False,True)}
        result["index"] = {"both_cold_s":times[False], "build_plus_hit_s":times[True],
                           "net_gain_percent":gain(times[False], times[True]),"bytes":data["index_bytes"],
                           "directed_ranks_identical":all(data["runs"][i]["sha256"]==data["runs"][i+2]["sha256"] for i in (0,1))}
    else:
        result["index"] = {"status":"incomplete"}
    def replay(name):
        path = args.replays / name / "result.json"
        return load(path) if path.is_file() else None
    base, opt = replay("baseline-201"), replay("combined-201")
    if base and opt:
        lost = sorted(set(base["registered_names"])-set(opt["registered_names"]))
        geometry_path = args.replays / "geometry-201.json"
        if args.compare_models_with:
            common = runpy.run_path(str(Path(__file__).with_name("sfm-ba-experiment.py")))
            exe = args.compare_models_with.resolve(strict=True)
            baseline = (args.replays / "baseline-201/work/colmap/authoritative").resolve(strict=True)
            candidate = (args.replays / "combined-201/work/colmap/authoritative").resolve(strict=True)
            output = Path(tempfile.mkdtemp(prefix="geometry-201-", dir=args.replays)).resolve()
            old_metrics = common["metrics"](exe, baseline, output/"baseline.log")
            new_metrics = common["metrics"](exe, candidate, output/"candidate.log")
            quality = common["compare"](exe,candidate,baseline,output/"aligned",old_metrics,new_metrics)
            common["save"](geometry_path,{"baseline":old_metrics,"optimized":new_metrics,"pose_comparison":quality})
            common["save"](args.replays/"matching-201.json",database_comparison(
                baseline.parent/"database.db",candidate.parent/"database.db"))
        geometry = load(geometry_path) if geometry_path.is_file() else None
        safe = (not lost and not base["lost_vs_historical"] and not opt["lost_vs_historical"]
                and base["registered_by_source"] == opt["registered_by_source"] == [78, 0]
                and base["additional_mapper"] > 0 and opt["additional_mapper"] == 0)
        result["combined"] = {"baseline_s":base["sfm_seconds"],"optimized_s":opt["sfm_seconds"],
                              "net_gain_percent":gain(base["sfm_seconds"],opt["sfm_seconds"]),
                              "registration_and_rerun_gate":safe,
                              "geometry":geometry or {"status":"not_measured"},
                              "lost_vs_live_baseline":lost,
                              "extra_mapper":[base["additional_mapper"],opt["additional_mapper"]],
                              "registered_by_source":[base["registered_by_source"],opt["registered_by_source"]]}
    else:
        result["combined"] = {"status":"incomplete","baseline_complete":bool(base),"optimized_complete":bool(opt)}
    result["rank31_positive"] = replay("rank31-positive") or {"status":"incomplete"}
    if "held_out_registered" in result["rank31_positive"]:
        fixture = args.replays / "rank31-positive"
        proof = fixture / "rank30-prefix.json"
        if args.compare_models_with:
            checked = verify_rank_prefix(args.compare_models_with, fixture)
            runpy.run_path(str(Path(__file__).with_name("sfm-ba-experiment.py")))["save"](proof, checked)
        if proof.is_file():
            checked = load(proof)
            current = hashlib.sha256((fixture / "work/colmap/input-pairs.txt").read_bytes()).hexdigest()
            result["rank31_positive"]["independent_k30_agrees"] = bool(
                checked.get("same_ordered_pairs") and checked.get("first_pairs_sha256") == current)
    print(json.dumps(result,ensure_ascii=False,indent=2))
    if args.require_complete:
        retrieval, together, positive = (result[x] for x in ("index","combined","rank31_positive"))
        if not (result["ba"].get("passed")
                and retrieval.get("directed_ranks_identical") and retrieval.get("net_gain_percent",0)>0
                and together.get("registration_and_rerun_gate") and together.get("net_gain_percent",0)>0
                and together.get("geometry",{}).get("pose_comparison",{}).get("passed")
                and positive.get("held_out_registered") and positive.get("lost_old")==0
                and positive.get("submitted_novel",0)>0 and positive.get("changed_verified",0)>0
                and positive.get("after",0)>positive.get("before",0)
                and positive.get("independent_k30_agrees")):
            raise SystemExit("Do not promote: at least one time, geometry or coverage gate is missing or failed.")


if __name__=="__main__":
    main()
