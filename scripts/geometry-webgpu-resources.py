"""Development only: extract pinned native libraries, without installing Python packages."""
import hashlib
import json
import os
import platform
import sys
import tempfile
import urllib.request
import zipfile
from pathlib import Path

PACKS = {
    # ORT 1.24.4 core, WebGPU EP 0.6.0. Windows D3D12 dependencies stay next to the EP.
    ("win32", "amd64"): ("win_amd64", "win_amd64", "b43b63eb24a2bc8fc77a09be67587a570967a412cccb837b6245ccb546691153", "00853e242f74f4b9072e1620bce9222547c2f988265eb674b5749680c8d62fb9"),
    ("win32", "arm64"): ("win_arm64", "win_arm64", "e26478356dba25631fb3f20112e345f8e8bf62c499bb497e8a559f7d69cf7e7b", "f7a32f04edd5cb9d2b43f60f64d6f186ac93f32029b066f243c04b6e4bac24a3"),
    ("linux", "x86_64"): ("manylinux_2_27_x86_64.manylinux_2_28_x86_64", "manylinux_2_28_x86_64", "e54ad52e61d2d4618dcff8fa1480ac66b24ee2eab73331322db1049f11ccf330", "791d991f2779ae23cdd273d4689413e798080cfa4b736012ec53da8cd14a7c79"),
    ("linux", "aarch64"): ("manylinux_2_27_aarch64.manylinux_2_28_aarch64", "manylinux_2_28_aarch64", "046ff290045a387676941a02a8ae5c3ebec6b4f551ae228711968c4a69d8f6b7", "974d8d2cdc280bdb962ef19a306e5bd98ed17bfdfd40c8f540010fb48283740a"),
    ("darwin", "arm64"): ("macosx_14_0_arm64", "macosx_14_0_universal2", "0bdfce8e9a6497cec584aab407b71bf697dac5e1b7b7974adc50bf7533bdb3a2", "a4cb7f57f74dcebf6b420413dbc6c7624fa8153ff546dbff2a21109935274cc5"),
}


def main():
    core, ep, core_hash, ep_hash = PACKS[(sys.platform, platform.machine().lower())]
    root = Path(__file__).resolve().parents[1] / ".cache" / "geometry-dev"
    root.mkdir(parents=True, exist_ok=True)
    out = Path(tempfile.mkdtemp(prefix="webgpu-native-", dir=root))
    files = []
    for package, version, name, digest in [
        ("onnxruntime", "1.24.4", f"onnxruntime-1.24.4-cp311-cp311-{core}.whl", core_hash),
        ("onnxruntime-ep-webgpu", "0.6.0", f"onnxruntime_ep_webgpu-0.6.0-py3-none-{ep}.whl", ep_hash),
    ]:
        with urllib.request.urlopen(f"https://pypi.org/pypi/{package}/{version}/json", timeout=45) as response:
            file = next(x for x in json.load(response)["urls"] if x["filename"] == name)
        if file["digests"]["sha256"] != digest or not file["url"].startswith("https://files.pythonhosted.org/"):
            raise ValueError("Unexpected package identity")
        with tempfile.TemporaryFile(dir=out) as archive, urllib.request.urlopen(file["url"], timeout=60) as response:
            sha = hashlib.sha256()
            while chunk := response.read(1024 * 1024):
                archive.write(chunk)
                sha.update(chunk)
            if sha.hexdigest() != digest:
                raise ValueError("Archive checksum mismatch")
            with zipfile.ZipFile(archive) as z:
                for item in z.infolist():
                    dest = (out / item.filename).resolve()
                    if not dest.is_relative_to(out):
                        raise ValueError("Invalid archive member")
                    library = dest.suffix.lower() in (".dll", ".so", ".dylib") or ".so." in dest.name
                    if not library and not any(x in dest.name.lower() for x in ("license", "thirdpartynotices")):
                        continue
                    if item.is_dir():
                        continue
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    with dest.open("xb") as target:
                        target.write(z.read(item))
                    if library:
                        files.append(dest)
    runtime, = [f for f in files if f.name == "onnxruntime.dll" or f.name.startswith(("libonnxruntime.so", "libonnxruntime.")) and "providers" not in f.name]
    plugin, = [f for f in files if "onnxruntime_providers_webgpu" in f.name]
    print(json.dumps({"runtime": str(runtime), "plugin": str(plugin),
                      "libraries": os.pathsep.join(str(f) for f in files if f not in (plugin, runtime))}, indent=2))


if __name__ == "__main__":
    main()
