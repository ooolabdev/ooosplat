// Opt-in real GPU acceptance, never run by the COLMAP-only workflow.
// Writes only an isolated checkout cache; does not touch user datasets/engines.
import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { isDeepStrictEqual, stripVTControlCharacters } from "node:util";
import { brushLock, brushStorageModes, hostPlatform, fileSha256, workspace, verifyBrushRuntime } from "./brush-runtime.mjs";
import { validateBrushTrainingPly } from "./brush-training-ply.mjs";

const maxSplats = 10_000;

function physicalHardware(lines) {
  const initializations = lines.filter(line => line.includes("GPU initialization completed"));
  const devices = initializations.map(line => line.match(/GPU initialization completed.*?\bbackend=(Vulkan|Metal) device=(.+?) type=(DiscreteGpu|IntegratedGpu)(?=\s|$)/)?.slice(1));
  if (!devices[0] || !devices.every(device => isDeepStrictEqual(device, devices[0]))) return null;
  const [backend, device, type] = devices[0];
  // Keep PCI identity when WGPU exposes it, including on machines with two
  // cards of the same model. Apple Silicon does not expose a PCI address.
  const adapters = lines.filter(line => line.includes("Created wgpu compute server on device AdapterInfo"));
  let adapter;
  for (const line of adapters) {
    const name = line.match(/\bname: "([^"]+)"/)?.[1];
    const kind = line.match(/\bdevice_type: (\w+)/)?.[1];
    const api = line.match(/\bbackend: (\w+)/)?.[1];
    if (name !== device || kind !== type || api !== backend) return null;
    const current = {
      vendorId: line.match(/\bvendor: (\d+)/)?.[1],
      deviceId: line.match(/\bdevice: (\d+)/)?.[1],
      pciBusId: line.match(/\bdevice_pci_bus_id: "([^"]*)"/)?.[1],
    };
    if (adapter && !isDeepStrictEqual(adapter, current)) return null;
    adapter = current;
  }
  return { backend, device, type, ...adapter };
}

function train(binary, dataset, root, storage, run) {
  const quantized = storage === "quant16-m8";
  const directory = quantized ? path.join(root, storage) : root;
  const output = path.join(directory, "output");
  fs.mkdirSync(directory, { recursive: true });
  const args = ["--total-train-iters", "4", "--max-resolution", "64", "--refine-every", "200",
    "--max-splats", String(maxSplats), "--growth-grad-threshold", "0.00003", "--growth-select-fraction", "0.25",
    "--growth-stop-iter", "4", "--export-every", "4", "--export-path", output, "--export-name", "final.ply.tmp",
    ...(quantized ? ["--sh-storage", "quant16-m8"] : []), dataset];
  const env = { ...process.env, RUST_LOG: `${process.env.RUST_LOG ? process.env.RUST_LOG + "," : ""}brush_cli=info,brush_process=info,cubecl_wgpu=info,burn_wgpu=info`, RUST_BACKTRACE: process.env.RUST_BACKTRACE ?? "1" };
  // Windows environment keys are case-insensitive. Keep the tile budget local
  // to the quantized child, even if the invoking shell already defines one.
  for (const key of Object.keys(env)) if (key.toUpperCase() === "BRUSH_TILE_SORT_BUDGET_MIB") delete env[key];
  if (quantized) env.BRUSH_TILE_SORT_BUDGET_MIB = "32";
  const result = run(binary, args, { cwd: directory, env, encoding: "utf8", timeout: 180_000, maxBuffer: 16 * 1024 * 1024, windowsHide: true });
  fs.writeFileSync(path.join(directory, "stdout.log"), result.stdout ?? "");
  fs.writeFileSync(path.join(directory, "stderr.log"), result.stderr ?? "");
  const candidate = ["final.ply.tmp", "final.ply.tmp.ply"].map(name => path.join(output, name)).find(file => fs.existsSync(file));
  let plyVertices = 0, plyError = null;
  try { plyVertices = validateBrushTrainingPly(candidate, maxSplats).count; }
  catch (error) { plyError = error.message; }
  const lines = stripVTControlCharacters(`${result.stdout ?? ""}\n${result.stderr ?? ""}`).split(/\r?\n/);
  const adapterDiagnostics = lines.filter(line => /adapter|device|backend|GPU|Vulkan|Metal/i.test(line));
  const hardware = physicalHardware(lines);
  const iterationsConfirmed = lines.some(line => /Training config: train_iters=4 total_iters=4(?:\s|$)/.test(line))
    && lines.some(line => /Training progress: iteration=4 total=4(?:\s|$)/.test(line));
  const optimizerMessages = lines.filter(line => line.includes("SH optimizer:"));
  // The ordinary FP32 path may emit no optimizer line. Every line that is
  // emitted must agree, and the quantized run must emit positive evidence.
  const expected = `storage=${storage} compact_gradients=${quantized}`;
  const optimizerConsistent = (!quantized || optimizerMessages.length > 0)
    && optimizerMessages.every(line => line.match(/(?:^|\s)SH optimizer:\s+(?:degree=3\s+)?(.+?)\s*$/)?.[1] === expected);
  const processAndExportPassed = !result.error && result.status === 0 && plyVertices > 0 && iterationsConfirmed;
  return { storage, tileSortBudgetMiB: env.BRUSH_TILE_SORT_BUDGET_MIB ?? null, directory,
    exitCode: result.status, error: result.error?.message ?? null, exportedPly: candidate ?? null, plyVertices, plyError,
    processAndExportPassed, iterationsConfirmed, optimizerMessages, optimizerConsistent, hardware, adapterDiagnostics,
    gpuExecutionValidated: processAndExportPassed && Boolean(hardware) && (brushStorageModes.length === 1 || optimizerConsistent) };
}

export function runBrushSmoke(binary, dataset, root, run) {
  const runs = brushStorageModes.map(storage => train(binary, dataset, root, storage, run));
  if (runs.length === 1) return runs[0];
  const { hardware } = runs[0];
  const sameHardware = Boolean(hardware) && runs.every(result => isDeepStrictEqual(hardware, result.hardware));
  return { runs, sameHardware, hardware: sameHardware ? hardware : null,
    iterationsConfirmed: runs.every(result => result.iterationsConfirmed),
    processAndExportPassed: runs.every(result => result.processAndExportPassed),
    gpuExecutionValidated: sameHardware && runs.every(result => result.gpuExecutionValidated) };
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const platform = hostPlatform(), lock = brushLock(platform);
  const runtime = path.join(workspace, lock.root), binary = path.join(runtime, lock.binary);
  const binarySha256 = fileSha256(binary);
  const transformed = platform === "macos" && binarySha256 !== lock.binarySha256.toLowerCase();
  verifyBrushRuntime(runtime, lock, { transformed });
  const cache = path.join(workspace, ".cache", "brush-acceptance");
  fs.mkdirSync(cache, { recursive: true });
  const root = fs.mkdtempSync(path.join(cache, "中文 GPU 验证 "));
  const dataset = path.join(root, "dataset"), sparse = path.join(dataset, "sparse", "0"), images = path.join(dataset, "images");
  fs.mkdirSync(sparse, { recursive: true });
  fs.mkdirSync(images, { recursive: true });
  const fixtures = JSON.parse(fs.readFileSync(path.join(workspace, "scripts", "fixtures", "colmap-image-io.json"), "utf8"));
  fs.writeFileSync(path.join(images, "jpeg_frame.jpg"), Buffer.from(fixtures.jpeg, "base64"));
  fs.copyFileSync(path.join(workspace, "src-tauri", "icons", "128x128.png"), path.join(images, "rgba_frame.png"));
  fs.writeFileSync(path.join(images, "mask_frame.png"), Buffer.from(fixtures.mask, "base64"));
  fs.writeFileSync(path.join(sparse, "cameras.txt"), "# Camera list\n1 SIMPLE_RADIAL 128 128 100 64 64 0\n");
  const names = ["jpeg_frame.jpg", "rgba_frame.png", "mask_frame.png"];
  const points = Array.from({ length: 64 }, (_, i) => ({ id: i + 1, x: (i % 8 - 3.5) * 0.06, y: (Math.floor(i / 8) - 3.5) * 0.06, z: 2 + (i % 3) * 0.02 }));
  fs.writeFileSync(path.join(sparse, "images.txt"), names.map((name, i) => `${i + 1} 1 0 0 0 ${i * 0.1} 0 0 1 ${name}\n${points.map(p => `${64 + p.x * 50} ${64 + p.y * 50} ${p.id}`).join(" ")}\n`).join(""));
  fs.writeFileSync(path.join(sparse, "points3D.txt"), points.map((p, i) => `${p.id} ${p.x} ${p.y} ${p.z} 128 100 80 0.1 1 ${i} 2 ${i} 3 ${i}\n`).join(""));

  const report = { platform, commit: lock.commit, tag: lock.releaseTag, binarySha256,
    test: "4-iteration tiny COLMAP-text dataset, JPEG/RGBA PNG/alpha-mask PNG, Unicode/spaced paths and final.ply.tmp export",
    ...runBrushSmoke(binary, dataset, root, spawnSync),
    note: "Device identity uses the reported backend, name, GPU type and PCI address when available. Full reconstruction, quality and reshoot acceptance are separate." };
  fs.writeFileSync(path.join(root, "report.json"), JSON.stringify(report, null, 2) + "\n");
  console.log(JSON.stringify({ ...report, report: path.join(root, "report.json") }, null, 2));
  if (!report.processAndExportPassed || !report.gpuExecutionValidated) process.exitCode = 1;
}
