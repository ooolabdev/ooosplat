"""Offline tests for the measurement code; no engines or real project paths."""
import runpy
import sqlite3
import struct
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parents[2] / "scripts"


class BenchmarkReport(unittest.TestCase):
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
