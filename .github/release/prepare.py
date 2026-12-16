"""Promote existing main builds to a draft. Never publish, move a tag or replace an asset."""

import base64
import json
import os
import re
import tempfile
from contextlib import ExitStack
from pathlib import Path
from urllib.error import HTTPError
from urllib.request import HTTPRedirectHandler, Request, build_opener

from bundles import extract, installer_name

REPO = "ooolabdev/ooosplat"
PLATFORMS = {"windows": "x64-windows", "macos": "arm64-macos", "ubuntu": "x64-linux"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


class DownloadRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        require(req.get_method() == "GET" and newurl.startswith("https://"), "Unsafe redirect")
        return super().redirect_request(req, fp, code, msg, headers, newurl)


def api(path, *, method="GET", fields=None, upload=None, download=None, size=None):
    host = "uploads" if upload else "api"
    url = f"https://{host}.github.com/repos/{REPO}/{path}"
    req = Request(url, method=method, headers={
        "Accept": "application/vnd.github+json",
        "X-GitHub-Api-Version": "2026-03-10",
    })
    # Artifact downloads redirect to temporary storage. Never forward the token.
    req.add_unredirected_header("Authorization", "Bearer " + os.environ["GITHUB_TOKEN"])
    with ExitStack() as stack:
        if fields is not None:
            req.data = json.dumps(fields).encode()
            req.add_header("Content-Type", "application/json")
        if upload:
            req.data = stack.enter_context(upload.open("rb"))
            req.add_header("Content-Type", "application/octet-stream")
            req.add_header("Content-Length", str(upload.stat().st_size))
        try:
            response = stack.enter_context(build_opener(DownloadRedirect).open(req, timeout=300))
        except HTTPError as exc:
            raise RuntimeError(f"{method} {path}: GitHub HTTP {exc.code}; check draft and permissions") from None
        if not download:
            return json.load(response)
        with download.open("xb") as out:
            while block := response.read(1024 * 1024):
                require(out.tell() + len(block) <= size, "Archive larger than expected")
                out.write(block)
            require(out.tell() == size, "Incomplete archive download")


def select_builds(commit="", version=""):
    requested = ""
    if commit:
        require(re.fullmatch("[0-9a-fA-F]{7,40}", commit), "Expected a commit SHA")
        requested = api(f"commits/{commit}")["sha"]
        require(requested.startswith(commit.lower()), "Commit resolution mismatch")

    runs = {}
    for platform in PLATFORMS:
        query = "branch=main&event=push&per_page=1"
        if requested:
            query += f"&head_sha={requested}"
        matches = api(f"actions/workflows/{platform}.yml/runs?{query}")["workflow_runs"]
        require(matches, f"No matching main build: {platform}")
        run = matches[0]
        require(
            run["repository"]["full_name"] == run["head_repository"]["full_name"] == REPO
            and run["event"] == "push" and run["head_branch"] == "main"
            and run["path"] == f".github/workflows/{platform}.yml"
            and run["status"] == "completed" and run["conclusion"] == "success",
            f"Untrusted or unsuccessful {platform} build: {run['id']}",
        )
        runs[platform] = run

    sha = runs["windows"]["head_sha"]
    require(all(r["head_sha"] == sha for r in runs.values()) and (not requested or requested == sha),
            "The three builds must share one commit; specify its SHA explicitly")
    meta = api(f"contents/package.json?ref={sha}")
    actual = json.loads(base64.b64decode(meta["content"]))["version"]
    require(re.fullmatch(r"(?:0|[1-9]\d*)(?:\.(?:0|[1-9]\d*)){2}", actual)
            and (not version or version == actual), "Version does not match package.json")
    return sha, actual, runs


def build_artifact(platform, run, version):
    # Windows names the enclosing archive after the run, not the app version.
    prefix = run["run_number"] if platform == "windows" else version
    name = f"OOOSplat-{prefix}-{PLATFORMS[platform]}"
    result = api(f"actions/runs/{run['id']}/artifacts?per_page=100")
    matches = [a for a in result["artifacts"] if a["name"] == name]
    require(result["total_count"] == len(result["artifacts"]) and len(matches) == 1,
            f"Expected one artifact named {name}")
    artifact = matches[0]
    source = artifact["workflow_run"]
    require(source["id"] == run["id"] and source["head_sha"] == run["head_sha"]
            and source["head_repository_id"] == source["repository_id"] == run["repository"]["id"]
            and source["head_branch"] == "main" and not artifact["expired"]
            and 0 < artifact["size_in_bytes"] <= 4 * 1024**3
            and re.fullmatch("sha256:[0-9a-f]{64}", artifact.get("digest") or ""),
            f"Missing, expired or invalid artifact: {name}")
    return artifact


def find_draft(version, sha):
    labels = (version, "v" + version)
    installers = {installer_name(version, p) for p in PLATFORMS}

    def related(release):
        tag = release["tag_name"] or ""
        if tag in labels:
            return True
        # A draft can lose its prospective tag when only target_commitish
        # is patched. Count even partial matches to avoid creating a duplicate.
        return tag.startswith("untagged-") and (
            release["name"] in labels or release["target_commitish"] == sha
            or any(asset["name"] in installers for asset in release["assets"])
        )

    matches = []
    page = 1
    while True:
        releases = api(f"releases?per_page=100&page={page}")
        matches.extend(r for r in releases if related(r))
        if len(releases) < 100:
            break
        page += 1
    require(len(matches) <= 1, "Multiple releases match this version")
    draft = matches[0] if matches else None
    if draft:
        require(draft["draft"], "Version is already public")
        if draft["tag_name"] == version:
            require(draft["target_commitish"] in ("main", sha), "Draft targets a different commit")
        else:
            # Only recover a uniquely identifiable, already pinned draft.
            # check_assets verifies every byte count and digest before PATCH.
            require(re.fullmatch(r"untagged-[0-9a-f]+", draft["tag_name"])
                    and draft["name"] in labels and draft["target_commitish"] == sha
                    and draft["assets"] and all(a["name"] in installers for a in draft["assets"]),
                    "Cannot safely identify the draft; check its tag, title, commit and installers")

    refs = api(f"git/matching-refs/tags/{version}")
    for ref in refs:
        if ref["ref"] == f"refs/tags/{version}":
            obj = ref["object"]
            if obj["type"] == "tag":
                obj = api(f"git/tags/{obj['sha']}")["object"]
            require(obj["type"] == "commit" and obj["sha"] == sha,
                    "An existing tag points at a different commit")
    return draft


def check_assets(release, files):
    found = set()
    for asset in release["assets"]:
        name = asset["name"]
        require(name in files and name not in found, "Unexpected or duplicate draft asset")
        require(asset["state"] == "uploaded", f"{name} upload not finished")
        path, digest = files[name]
        require(asset["size"] == path.stat().st_size and asset.get("digest") == "sha256:" + digest,
                f"{name} differs from the verified build; refusing to overwrite")
        found.add(name)
    return found


def fill_draft(version, sha, files, prerelease, *, original=None):
    require(set(files) == {installer_name(version, p) for p in PLATFORMS},
            "Expected exactly three platform installers")
    draft = find_draft(version, sha)
    if original is not None:
        require(draft and draft["id"] == original["id"], "Draft was removed or replaced")
    if draft:
        check_assets(draft, files)  # Detect collisions before changing anything.
        settings = (draft["name"], draft["body"], draft["prerelease"])
        if draft["target_commitish"] != sha or draft["tag_name"] != version:
            api(f"releases/{draft['id']}", method="PATCH",
                fields={"tag_name": version, "target_commitish": sha})
    else:
        draft = api("releases", method="POST", fields={
            "tag_name": version, "name": "v" + version, "target_commitish": sha,
            "draft": True, "prerelease": prerelease,
        })
        settings = (draft["name"], draft["body"], prerelease)

    def reread():
        current = api(f"releases/{draft['id']}")
        require(current["id"] == draft["id"] and current["draft"], "Expected the same unpublished draft")
        require(current["tag_name"] == version, "GitHub did not retain the draft's version tag")
        require(current["target_commitish"] == sha, "Draft is not pinned to the selected build")
        require((current["name"], current["body"], current["prerelease"]) == settings,
                "Draft title, notes or pre-release flag changed")
        return current, check_assets(current, files)

    current, existing = reread()
    for name, (path, _) in files.items():
        if name in existing:
            print(f"Already verified: {name}", flush=True)
            continue
        print(f"Uploading: {name}", flush=True)
        api(f"releases/{current['id']}/assets?name={name}", method="POST", upload=path)
        current, existing = reread()
        require(name in existing, f"Uploaded asset not visible on draft: {name}")
    require(existing == set(files), "Draft is incomplete")
    return current["html_url"]


def prepare():
    require(os.environ["GITHUB_REPOSITORY"] == REPO and os.environ["GITHUB_REF"] == "refs/heads/main",
            "Run from the repository's main branch")
    sha, version, runs = select_builds(os.environ["INPUT_COMMIT"].strip(), os.environ["INPUT_VERSION"].strip())
    print(f"OOOSplat {version} at {sha}", flush=True)
    # Don't transfer gigabytes for a public release or an unfinished manual upload.
    original = find_draft(version, sha)
    if original:
        require(all(a["state"] == "uploaded" for a in original["assets"]),
                "Wait for manual uploads to finish before running Prepare Release")
    artifacts = {p: build_artifact(p, r, version) for p, r in runs.items()}
    files = {}
    with tempfile.TemporaryDirectory() as temp:
        for platform, artifact in artifacts.items():
            print(f"{platform}: run {runs[platform]['id']}, artifact {artifact['id']}", flush=True)
            archive = Path(temp, platform + ".zip")
            api(f"actions/artifacts/{artifact['id']}/zip", download=archive, size=artifact["size_in_bytes"])
            output = Path(temp, platform)
            output.mkdir()
            name = installer_name(version, platform)
            files[name] = extract(archive, output, version, platform, artifact["digest"])

        url = fill_draft(version, sha, files, os.environ["INPUT_PRERELEASE"] == "true", original=original)
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
            print(f"## [OOOSplat {version} — draft only]({url})\n\nCommit: `{sha}`\n", file=summary)
            for name, (path, digest) in files.items():
                print(f"- `{name}` ({path.stat().st_size} bytes) — SHA-256 `{digest}`", file=summary)
        print(f"Verified three assets. Not published: {url}")


if __name__ == "__main__":
    prepare()
