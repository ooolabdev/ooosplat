"""Build the two CPU mask archives from the same local files used by online installs."""

import argparse
import hashlib
import json
from pathlib import Path
import sys
import tempfile

import ooc

ROOT = Path(__file__).absolute().parents[2]
LOCK = ROOT / "engines/mask-models.json"
INDEX = ROOT / "config/optional-models.json"
IDS = ("sam", "dino")


def models():
    rows = ooc.read_json(LOCK)
    result = {row["id"]: row for row in rows}
    if len(rows) != len(IDS) or set(result) != set(IDS):
        raise ValueError("Expected one SAM and one DINO model")
    return result


def metadata(model):
    if model["license"] != "apache-2.0":
        raise ValueError("Review license before packaging this model")
    with ooc.open_source(ROOT / "LICENSE") as license_text:
        license_bytes = license_text.read().replace(b"\r\n", b"\n")
    if not license_bytes.lstrip().startswith(b"Apache License") or b"END OF TERMS AND CONDITIONS" not in license_bytes:
        raise ValueError("Expected Apache 2.0 license")
    upstream = f"https://huggingface.co/{model['repo']}/tree/{model['version']}"
    notice = (f"{model['name']}\n{upstream}\nApache-2.0 (see LICENSE.txt)\n"
              "OOOSplat offline package. Model assets are unmodified.\n")
    return {"NOTICE.txt": notice.encode(), "LICENSE.txt": license_bytes}


def verify_members(model, entries):
    expected = {name: (len(data), hashlib.sha256(data).hexdigest()) for name, data in metadata(model).items()}
    for spec in model["files"]:
        name = spec["path"].split("/")[-1]
        if name in expected:
            raise ValueError(f"Duplicate mask model file: {name}")
        expected[name] = spec["bytes"], spec["sha256"]
    actual = {entry["path"]: (entry["size"], entry["sha256"]) for entry in entries}
    if actual != expected or len(entries) != len(expected):
        raise ValueError(f"{model['id']}: unexpected license, notice or model bytes")


def build(source, output):
    source = ooc.local_path(source)
    output = ooc.local_path(output, new=True)
    pins = []
    with tempfile.TemporaryDirectory(prefix=".ooc-models-", dir=output.parent) as temporary:
        stage = Path(temporary)
        for key, model in models().items():
            archive = ooc.Archive(key, model["version"])
            for name, data in metadata(model).items():
                archive.add(name, data)
            for spec in model["files"]:
                name = spec["path"].split("/")[-1]
                archive.add(name, source / name, sha256=spec["sha256"])
            entries = archive.measure()
            verify_members(model, entries)
            pin = archive.write(stage, measured=entries)
            verify_members(model, ooc.verify_archive(stage / f"{key}.ooc", pin)[0])
            pins.append(pin)
        with (stage / "index.json").open("xb") as index:
            index.write((json.dumps(pins, indent=2) + "\n").encode())
        stage.rename(ooc.local_path(output, new=True))
    return pins


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--source", type=Path, required=True, help="Directory with all six flat model files")
    parser.add_argument("--out", type=Path, required=True, help="New output directory")
    args = parser.parse_args()
    try:
        print(json.dumps(build(args.source, args.out), indent=2))
    except (OSError, ValueError) as error:
        sys.exit(f"pack_models: {error}")
