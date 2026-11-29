"""Offline tests for the measurement code; no engines or real project paths."""
import runpy
import sqlite3
import struct
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parents[2] / "scripts"


class BenchmarkReport(unittest.TestCase):
    def test_panorama_cross_tracks_are_shared_points_not_just_registered_counts(self):
        mixed = runpy.run_path(str(Path(__file__).with_name("panorama_ab.py")))["cross_tracks"]
        with tempfile.TemporaryDirectory() as td:
            model = Path(td)
            names = ["erp.jpg","erp2.jpg","front.png"]
            with (model/"images.bin").open("wb") as f:
                f.write(struct.pack("<Q",len(names)))
                for i,name in enumerate(names,1):
                    f.write(struct.pack("<i7di",i,1.,0.,0.,0.,0.,0.,0.,i))
                    f.write(name.encode()+b"\0"+struct.pack("<Q",0))
            with (model/"points3D.bin").open("wb") as f:
                f.write(struct.pack("<Q",3))
                for i,track in enumerate(([1,2],[3],[1,2,3]),1):
                    f.write(struct.pack("<Q3d3BdQ",i,0.,0.,0.,0,0,0,0.,len(track)))
                    for image in track:
                        f.write(struct.pack("<ii",image,0))
            self.assertEqual(mixed(model,dict(zip(names,[17,17,1]))),1)

    def test_panorama_recipe_requires_success_and_retains_erp_constraints(self):
        read = runpy.run_path(str(Path(__file__).with_name("panorama_ab.py")))["recorded_recipe"]
        command = ("executable: test\narguments:\n  mapper\n  --Mapper.ba_local_backend\n  CERES\n"
                   "  --Mapper.ba_global_backend\n  CERES\n  --Mapper.init_min_tri_angle\n  1\n")
        with tempfile.TemporaryDirectory() as td:
            path = Path(td)/"logs/colmap.log"
            path.parent.mkdir()
            failed = command+"x] Registering initial image pair #8 and #9\nexit_code: Some(1)\n"
            path.write_text(failed,encoding="utf-8")
            with self.assertRaises(ValueError):
                read(Path(td))
            path.write_text(command+"x] Registering initial image pair #2 and #3\nexit_code: Some(0)\n"+failed,encoding="utf-8")
            opts,pair = read(Path(td))
            self.assertEqual(opts["--Mapper.init_min_tri_angle"],"1")
            self.assertEqual(pair,("2","3"))

    def test_rank_prefix_is_directed_and_ordered(self):
        parse = runpy.run_path(str(SCRIPTS / "sfm-speed-report.py"))["ranked_pairs"]
        lines = ["x] Querying for image q.jpg [1/2]", "x] image_id=2, image_name=b.jpg, score=0.7",
                 "x] image_id=1, image_name=a.jpg, score=0.6", "x] Querying for image r.jpg [2/2]",
                 "x] image_id=1, image_name=a.jpg, score=0.9"]
        self.assertEqual(parse("\n".join(lines)), [("b.jpg","q.jpg"),("a.jpg","q.jpg"),("a.jpg","r.jpg")])
        with self.assertRaises(ValueError):
            parse(lines[1])

    def test_global_phases_are_not_solver_invocation_counts(self):
        count = runpy.run_path(str(SCRIPTS / "sfm-ba-experiment.py"))["ba_counts"]
        lines = ["Global bundle adjustment", "Bundle adjustment report",
                 "Registering image #3", "Bundle adjustment report",
                 "Retriangulation and Global bundle adjustment",
                 "Bundle adjustment report", "Bundle adjustment report"]
        self.assertEqual(count("\n".join("x] " + s for s in lines)),
                         {"global_phases": 2, "global_ceres_solves": 3})

    def test_same_count_does_not_imply_same_verified_correspondences(self):
        compare = runpy.run_path(str(SCRIPTS / "sfm-speed-report.py"))["database_comparison"]
        pair = lambda a,b: struct.pack("<II", a,b)
        with tempfile.TemporaryDirectory() as folder:
            dbs = [Path(folder) / name for name in ("a.db","b.db")]
            for i,path in enumerate(dbs):
                db = sqlite3.connect(path)
                try:
                    for t in ("cameras","images","rigs","frames","frame_data","pose_priors","keypoints","descriptors"):
                        db.execute(f"CREATE TABLE {t}(id INTEGER PRIMARY KEY)")
                    db.execute("CREATE TABLE rig_sensors(rig_id INTEGER,sensor_id INTEGER,sensor_type INTEGER)")
                    for t in ("matches", "two_view_geometries"):
                        db.execute(f"CREATE TABLE {t}(pair_id INTEGER PRIMARY KEY, data BLOB, config INTEGER)")
                    db.executemany("INSERT INTO two_view_geometries VALUES(?,?,?)",[
                        (1,pair(2,2)+pair(1,1) if i else pair(1,1)+pair(2,2),2),
                        (2,pair(1,i),2),(3,pair(1,1),i),(4+i,pair(1,1),2)])
                    db.commit()
                finally:
                    db.close()
            diff=compare(*dbs)["two_view_geometries"]
            self.assertEqual((diff["common"],diff["only_baseline"],diff["only_optimized"]),(3,1,1))
            self.assertEqual(diff["different_columns"],{"data":2,"config":1})
            self.assertEqual((diff["reordered_pairs"],diff["changed_correspondence_sets"]),(1,1))


if __name__ == "__main__":
    unittest.main()
