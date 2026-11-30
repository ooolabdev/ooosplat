# OOOSplat local inference worker

This crate separates the model-independent resource lock, typed job protocol,
ONNX Runtime session/provider creation, and model-specific preprocessing from the
desktop generation process. The host depends only on the protocol library; the
`worker` feature builds the independent `ooo-splat-inference-webgpu` executable. It
dynamically loads the explicitly supplied ONNX Runtime 1.24 library. Building
the ordinary application does not load ORT or download a model at runtime.

## Installer resources

Formal Windows x64, Ubuntu x64 and Apple Silicon macOS packages stage the
complete model and native runtime using `engines/inference-runtime.json` and
`scripts/inference-bundle.py`. The resource pack is relative to the installed
`engines/inference/bundle/` directory and bound to the compiled application.
No end-user environment variable, Python installation or model download is
required. `npm run prepare:inference` prepares the pack at build time; an exact
local ONNX can also seed the verified cache with `--model-file`.

Windows packages use the ordinary system D3D12 backend with no preview Agility
SDK files. The selected GPU's Dawn index is qualified by a small isolated
session, then the first uncached MoGe image independently verifies real GPU
compute. Linux and Apple Silicon include the native libraries for offline CPU
inference; automatic WebGPU binding remains disabled until native GPU acceptance.
Free-space computation continues to use its separately verified Windows/Vulkan
path. The CPU fallback preserves the same model and training recipe.

## Development activation

The released Brush lock is unchanged. An explicit local resource manifest in
a debug build remains available for development and comparisons. Missing geometry
fields in old tasks keep the historical training recipe; a moved installation can
reuse the same pack identity without rerunning inference. A different pack is not
silently substituted for incomplete saved inference.

Build the worker with the root project's pinned Rust toolchain:

```powershell
cargo build --manifest-path src-tauri/Cargo.toml -p ooo-splat-inference --features worker --locked
node scripts/geometry-dev.mjs --worker src-tauri/target/debug/ooo-splat-inference-webgpu.exe --brush <local-brush-cli.exe> --runtime <onnxruntime.dll> --runtime-version <verified-1.24-version> --model <moge2-vitb-normal.onnx>
```

The script prints the explicit `OOOSPLAT_INFERENCE_RESOURCES` and
`OOOSPLAT_BRUSH` environment settings. Set both for the existing local Tauri
development command. The manifest records SHA-256 and platform/architecture;
the app also checks the new Brush CLI options using its real `--help` output.
Add `--sample-dataset <COLMAP-training-dataset>` and
`--sample-name <registered-image-name>` to run a real isolated inference probe.
The output directories are under `.cache/geometry-dev/`. The script neither
downloads nor replaces any engine, runtime or model.

### Qualify a native WebGPU device

The following PowerShell example uses the pinned ORT 1.24.4 core and the
native WebGPU EP 0.6.0 from Microsoft. The optional Python helper extracts
platform binaries and notices under `.cache/geometry-dev`; Python, a browser
and a Node runtime are not used for inference. Supply the existing model, Brush
and a registered pinhole training image. The index is a **Dawn adapter index**,
not a CUDA ordinal or a Brush adapter index.

```powershell
$pack = python scripts/geometry-webgpu-resources.py | ConvertFrom-Json
node scripts/geometry-dev.mjs --worker src-tauri/target/debug/ooo-splat-inference-webgpu.exe `
  --runtime $pack.runtime --runtime-version 1.24.4 --webgpu-plugin $pack.plugin --libraries $pack.libraries `
  --brush <geometry-brush> --model <model.onnx> --device 0 --adapter-name '<selected GPU name>' `
  --sample-dataset <training-dataset> --sample-name <registered-image-name>
```

For multiple distinct GPUs, replace `--device` and `--adapter-name` with
`--webgpu-adapters '{"0":"First GPU name","2":"Second GPU name"}'`. Each binding
must independently pass the same real-image test in a fresh process.

The probe freezes a copy of the worker. It issues a usable manifest only after
successful process exit, a completed image and evidence that the chosen physical
GPU executed major neural-network operators. Select the printed environment
settings before starting OOOSplat. At runtime the host matches the task's
selected GPU against qualified names, and the worker independently checks
Dawn's chosen index, process-local adapter allocations and first-image ORT
profiling. Identical model names alone cannot prove device identity. Shape or
copy operations on the CPU are allowed; a graph executed entirely on CPU is
never reported as WebGPU.

An unconfirmed device or a specifically identified incompatibility starts a
fresh CPU worker once; the reason and actual device are persisted before reuse.
Cancelled processes, crashes, allocation failures and corrupt assets are not
incompatibility signals. Old CPU/CUDA/DirectML manifests retain their saved
policy. All workers exit before Brush starts.

For a repeatable three-view CPU/WebGPU comparison, run
`python scripts/geometry-webgpu-compare.py <resources.json> <training-dataset>`
(development only; NumPy and Pillow required). It verifies map receipts and
reports per-view mask IoU, normalized depth error and normal angular error,
plus process and forward-pass times. Windows x64/RTX 3060 Ti has passed a real
comparison. The packaged D3D12 path also passed on this GPU without Developer
Mode. Linux and Apple Silicon have not passed a hardware acceptance test.

## Resources and distribution gate

- Model: [MoGe-2 ViT-B normal ONNX](https://huggingface.co/Ruicheng/moge-2-vitb-normal-onnx/blob/main/model.onnx), 419 MB, SHA-256 `bbf14e07a30f11e69d36ab861590123f5598ababcbc8946a063eb4a966f35a21`.
- Model reference implementation and license notices: [Microsoft MoGe](https://github.com/microsoft/MoGe), [upstream LICENSE](https://github.com/microsoft/MoGe/blob/main/LICENSE).
- Runtime: [ONNX Runtime](https://github.com/microsoft/onnxruntime), local CPU 1.24 build used for verification; Rust binding `ort = 2.0.0-rc.12` with dynamic loading, API 24. Upstream publishes under MIT with [third-party notices](https://github.com/microsoft/onnxruntime/blob/main/ThirdPartyNotices.txt); verify and retain the notices for the exact distributed binary pack.
- Brush: local geometry-capable OOOBrush CLI with a separate verified manifest.

The precise ONNX export is listed in Microsoft's official ONNX documentation,
and its original model weights explicitly declare MIT. The lock preserves
both pieces of provenance along with the upstream MIT and DINOv2 Apache notices;
the ONNX repository itself does not separately declare a license. Native wheel
archives and required files are hash-verified, and their original license and
third-party notices are included in the installer. The model is not re-exported,
quantized or changed. CI verifies the actual installed payload and runs a real
CPU inference smoke test on each platform before uploading an installer.

Run `python scripts/inference-bundle.py smoke --gpu-name "NVIDIA GeForce RTX 3060 Ti"`
on a prepared Windows pack to require real GPU execution and CPU/GPU map parity.
The smoke test uses a deterministic small image unless an existing PNG is
provided with `--sample`; it does not start COLMAP or Brush training.

## Protocol and extension

The job owns an input directory, an independent output directory, a locked
manifest, a specific device and a typed `ModelRequest`. Model resources are
identified by name and may contain multiple graph and auxiliary assets. The
worker verifies resources, opens ORT sessions once per job, and returns bounded
JSON progress plus atomic per-item receipts. Camera intrinsics are transported
as exact hexadecimal IEEE-754 bits, preventing cache identities from changing
on JSON float round trips. The host verifies the receipts and files before
accepting a completed stage. Child cancellation uses the existing ProcessManager.

MoGe-2 is the first adapter. A later SAM3 adapter can add its own typed request,
locked graphs and result contract to this crate. It can reuse the process,
resource validation and ORT runtime without coupling model inference to Brush;
there is no SAM3 implementation or resource download in this branch.

The Python reference and `scripts/geometry-evaluate.py` are development-only
validation tools. Neither Python nor Anaconda is required by the application.
