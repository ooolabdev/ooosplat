"""Offline release contract tests. No checkout, credentials or live API needed."""

import base64
import copy
import io
import json
import os
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

import prepare
from test_bundles import APP, MACOS, UBUNTU, VERSION, WINDOWS, archive, sha

COMMIT = "a" * 40
OTHER = "b" * 40
UNTAGGED = "untagged-0123456789abcdefabcd"
PIN = {"target_commitish": COMMIT, "tag_name": VERSION}
PAYLOADS = {WINDOWS: b"exe", MACOS: b"dmg", UBUNTU: b"deb"}


def asset(name):
    data = PAYLOADS[name]
    return {"name": name, "size": len(data), "digest": "sha256:" + sha(data), "state": "uploaded"}


class DraftTests(unittest.TestCase):
    def setUp(self):
        self.enterContext(patch.object(prepare, "build_opener", side_effect=AssertionError("No network")))
        self.enterContext(patch.object(prepare, "api", side_effect=self.api))
        self.enterContext(redirect_stdout(io.StringIO()))
        directory = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.summary = directory / "summary"
        self.enterContext(patch.dict(os.environ, {
            "GITHUB_REPOSITORY": prepare.REPO, "GITHUB_REF": "refs/heads/main",
            "INPUT_VERSION": "", "INPUT_COMMIT": "", "INPUT_PRERELEASE": "true",
            "GITHUB_STEP_SUMMARY": str(self.summary),
        }))
        self.runs, self.artifacts, self.zips = {}, {}, {}
        self.downloads, self.writes, self.refs = [], [], []
        self.upload_fault = {}
        self.readback_fault = {}
        self.draft = {"id": 42, "draft": True, "tag_name": VERSION, "target_commitish": "main",
                      "name": "Handwritten title", "body": "Preserve these notes", "prerelease": False,
                      "html_url": "https://example.invalid/draft", "assets": []}
        self.releases = [self.draft]
        repo = {"id": 7, "full_name": prepare.REPO}
        for i, (platform, outer, inner) in enumerate([
            ("windows", "OOOSplat-98-x64-windows", WINDOWS),
            ("macos", "OOOSplat-0.9.2-arm64-macos", MACOS),
            ("ubuntu", "OOOSplat-0.9.2-x64-linux", UBUNTU),
        ], 1):
            self.runs[platform] = {
                "id": i, "run_number": 98, "head_sha": COMMIT, "head_branch": "main",
                "repository": repo, "head_repository": repo, "event": "push",
                "path": f".github/workflows/{platform}.yml", "status": "completed", "conclusion": "success",
            }
            files = [(APP, b"app archive")] if inner == MACOS else []
            data = archive(files + [(inner, PAYLOADS[inner])])
            self.zips[f"actions/artifacts/{100 + i}/zip"] = data
            self.artifacts[i] = {
                "id": 100 + i, "name": outer, "size_in_bytes": len(data), "expired": False,
                "digest": "sha256:" + sha(data),
                "workflow_run": {"id": i, "head_sha": COMMIT, "head_branch": "main",
                                 "repository_id": 7, "head_repository_id": 7},
            }

    def api(self, path, *, method="GET", fields=None, upload=None, download=None, size=None):
        if method == "GET":
            if download:
                data = self.zips[path]
                self.assertEqual(size, len(data))
                self.downloads.append(path)
                download.write_bytes(data)
                return
            if path == f"commits/{COMMIT[:8]}":
                return {"sha": COMMIT}
            for platform, run in self.runs.items():
                url = f"actions/workflows/{platform}.yml/runs?branch=main&event=push&per_page=1"
                if os.environ["INPUT_COMMIT"]:
                    url += "&head_sha=" + COMMIT
                if path == url:
                    return {"workflow_runs": [run]}
                if path == f"actions/runs/{run['id']}/artifacts?per_page=100":
                    return {"total_count": 1, "artifacts": [self.artifacts[run["id"]]]}
            if path == f"contents/package.json?ref={COMMIT}":
                return {"content": base64.b64encode(json.dumps({"version": VERSION}).encode()).decode()}
            if path == f"git/matching-refs/tags/{VERSION}":
                return self.refs
            if path == "releases?per_page=100&page=1":
                return copy.deepcopy(self.releases)
            if path == "releases/42":
                return {**copy.deepcopy(self.draft), **self.readback_fault}
            self.fail(f"Unexpected GET {path}")

        self.writes.append((method, path, fields))
        if method == "PATCH" and path == "releases/42":
            # GitHub can discard a draft's prospective tag on a target-only PATCH.
            if "tag_name" not in fields:
                self.draft["tag_name"] = UNTAGGED
            else:
                self.assertEqual(fields, PIN)
            self.draft.update(fields)
        elif method == "POST" and path == "releases":
            self.assertFalse(self.releases)
            self.assertEqual(fields, {"draft": True, "tag_name": VERSION, "name": "v" + VERSION,
                                      "target_commitish": COMMIT, "prerelease": True})
            self.draft.update(fields, body=None)
            self.releases.append(self.draft)
        elif method == "POST" and upload:
            self.assertEqual(path, "releases/42/assets?name=" + upload.name)
            self.assertEqual(upload.read_bytes(), PAYLOADS[upload.name])
            uploaded = asset(upload.name)
            self.draft["assets"].append({**uploaded, **self.upload_fault})
            return uploaded  # A successful response alone is not sufficient.
        else:
            self.fail(f"Unexpected write {method} {path}")
        return copy.deepcopy(self.draft)

    def test_pin_existing_manual_draft_fill_only_missing_and_repeat_without_writes(self):
        self.draft["assets"] = [asset(WINDOWS), asset(UBUNTU)]
        before = copy.deepcopy(self.draft)
        os.environ["INPUT_COMMIT"] = COMMIT[:8]
        prepare.prepare()
        self.assertEqual(self.writes, [("PATCH", "releases/42", PIN),
                                       ("POST", f"releases/42/assets?name={MACOS}", None)])
        self.assertEqual(self.draft, {**before, "target_commitish": COMMIT,
                                      "assets": before["assets"] + [asset(MACOS)]})
        self.writes.clear()
        prepare.prepare()
        self.assertEqual(self.writes, [])

    def lost_tag(self, title="v" + VERSION):
        self.draft.update(tag_name=UNTAGGED, target_commitish=COMMIT, name=title,
                          prerelease=True, assets=[asset(UBUNTU)])

    def test_restore_only_lost_tag_on_pinned_draft_keep_linux_and_repeat_without_writes(self):
        os.environ["INPUT_PRERELEASE"] = "false"
        for title in ("v" + VERSION, VERSION):
            with self.subTest(title=title):
                self.lost_tag(title)
                before = copy.deepcopy(self.draft)
                prepare.prepare()
                self.assertEqual(self.writes, [
                    ("PATCH", "releases/42", PIN),
                    ("POST", f"releases/42/assets?name={WINDOWS}", None),
                    ("POST", f"releases/42/assets?name={MACOS}", None),
                ])
                self.assertEqual(self.draft, {**before, "tag_name": VERSION,
                                              "assets": before["assets"] + [asset(WINDOWS), asset(MACOS)]})
                self.writes.clear()
                prepare.prepare()
                self.assertEqual(self.writes, [])

    def test_ambiguous_lost_tag_or_named_release_conflict_never_writes(self):
        self.lost_tag()
        for tag in ("untagged-" + "f" * 20, VERSION, "v" + VERSION):
            with self.subTest(tag=tag):
                self.releases = [self.draft, {**self.draft, "id": 43, "tag_name": tag}]
                with self.assertRaises(ValueError):
                    prepare.prepare()
                self.assertEqual(self.writes, [])

    def test_lost_tag_requires_title_commit_draft_and_verified_installer_evidence(self):
        self.lost_tag()
        for bad in ({"target_commitish": OTHER}, {"target_commitish": "main"},
                    {"name": None}, {"name": "v0.9.1"}, {"draft": False}, {"assets": []},
                    {"assets": [{**asset(UBUNTU), "name": APP}]},
                    {"assets": [{**asset(UBUNTU), "state": "starter"}]},
                    {"assets": [{**asset(UBUNTU), "digest": "sha256:" + "0" * 64}]},
                    {"assets": [asset(UBUNTU), {**asset(MACOS), "size": 42}]}):
            with self.subTest(bad=bad), patch.dict(self.draft, bad):
                with self.assertRaises(ValueError):
                    prepare.prepare()
                self.assertEqual(self.writes, [])

    def test_patch_readback_must_retain_same_draft_and_tag_before_upload(self):
        for fault in ({"tag_name": UNTAGGED}, {"id": 43}, {"draft": False}):
            with self.subTest(fault=fault):
                self.lost_tag()
                self.readback_fault = fault
                self.writes.clear()
                with self.assertRaises(ValueError):
                    prepare.prepare()
                self.assertEqual(self.writes, [("PATCH", "releases/42", PIN)])
                self.assertFalse(self.summary.exists())

    def test_create_only_draft_and_upload_exact_three_installers(self):
        self.releases.clear()
        prepare.prepare()
        self.assertEqual(len(self.writes), 4)
        self.assertTrue(self.draft["draft"])
        self.assertCountEqual(self.draft["assets"], [asset(name) for name in PAYLOADS])
        text = self.summary.read_text(encoding="utf8")
        for data in PAYLOADS.values():
            self.assertIn(sha(data), text)
        self.assertNotIn(APP, text)

    def test_refuse_mixed_or_untrusted_builds_before_download(self):
        for obj, bad in [
            (self.runs["macos"], {"head_sha": OTHER}), (self.runs["windows"], {"head_branch": "other"}),
            (self.runs["ubuntu"], {"conclusion": "failure"}), (self.artifacts[1], {"expired": True}),
            (self.artifacts[1], {"name": "OOOSplat-0.9.2-x64-windows"}),
            (self.artifacts[2]["workflow_run"], {"head_sha": OTHER}),
            (self.artifacts[3]["workflow_run"], {"head_repository_id": 8}),
            (os.environ, {"INPUT_VERSION": "0.9.1"}), (os.environ, {"GITHUB_REF": "refs/heads/dev"}),
        ]:
            with self.subTest(bad=bad), patch.dict(obj, bad), self.assertRaises(ValueError):
                prepare.prepare()
        self.assertEqual(self.downloads, [])
        self.assertEqual(self.writes, [])

    def test_refuse_public_wrong_tag_and_incomplete_manual_upload_before_download(self):
        for bad in ({"draft": False}, {"tag_name": "v" + VERSION}, {"target_commitish": OTHER},
                    {"assets": [{**asset(WINDOWS), "state": "starter"}]}):
            with self.subTest(bad=bad), patch.dict(self.draft, bad), self.assertRaises(ValueError):
                prepare.prepare()
        self.refs.append({"ref": "refs/tags/" + VERSION, "object": {"type": "commit", "sha": OTHER}})
        with self.assertRaises(ValueError):
            prepare.prepare()
        self.assertEqual(self.downloads, [])
        self.assertEqual(self.writes, [])

    def test_conflicts_prevent_even_pinning(self):
        for bad in ({"digest": "sha256:" + "0" * 64}, {"size": 42}, {"name": APP}):
            self.draft["assets"] = [{**asset(MACOS), **bad}]
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                prepare.prepare()
        self.assertEqual(self.writes, [])

    def test_reject_missing_installer_or_replaced_draft(self):
        files = dict.fromkeys(PAYLOADS)
        with self.assertRaisesRegex(ValueError, "three platform"):
            prepare.fill_draft(VERSION, COMMIT, {WINDOWS: None}, False)
        with self.assertRaisesRegex(ValueError, "removed or replaced"):
            prepare.fill_draft(VERSION, COMMIT, files, False, original={"id": 41})
        self.assertEqual(self.writes, [])

    def test_last_corrupt_archive_cannot_create_or_modify_a_release(self):
        self.releases.clear()
        self.artifacts[3]["digest"] = "sha256:" + "f" * 64
        with self.assertRaises(ValueError):
            prepare.prepare()
        self.assertEqual(len(self.downloads), 3)
        self.assertEqual(self.writes, [])

    def test_reread_rejects_bad_upload_and_stops(self):
        self.draft["target_commitish"] = COMMIT
        self.upload_fault = {"digest": None}
        with self.assertRaises(ValueError):
            prepare.prepare()
        self.assertEqual(len(self.writes), 1)
        self.assertFalse(self.summary.exists())
