// Local development resource lock. Does not download, install, or replace engines.
import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import { copyFile, mkdir, readFile, realpath, stat, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { spawnSync } from "node:child_process";

const repo = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const root = path.join(repo, ".cache", "geometry-dev");
const modelHash = "bbf14e07a30f11e69d36ab861590123f5598ababcbc8946a063eb4a966f35a21";
async function asset(file) {
  const absolute = await realpath(file);
  if (!(await stat(absolute)).isFile()) throw new Error("Resource must be a file");
  const hash = createHash("sha256");
  for await (const chunk of createReadStream(absolute)) hash.update(chunk);
  return { path: absolute, sha256: hash.digest("hex") };
}
const args = process.argv.slice(2);
const options = new Map();
for (let i = 0; i < args.length; i += 2) {
  if (!args[i].startsWith("--") || !args[i + 1]) throw new Error("Expected --key value");
  if (options.has(args[i])) throw new Error(`Duplicate option ${args[i]}`);
  options.set(args[i], args[i + 1]);
}
const requireOption = key => { const value = options.get(key); if (!value) throw new Error(`Missing ${key}`); return value; };
let worker = await asset(requireOption("--worker"));
const brush = await asset(requireOption("--brush"));
const runtime = await asset(requireOption("--runtime"));
const model = await asset(requireOption("--model"));
if (model.sha256 !== modelHash) throw new Error("MoGe-2 ONNX SHA-256 does not match verified reference");
const runtimeVersion = requireOption("--runtime-version");
if (!runtimeVersion.startsWith("1.24.")) throw new Error("This worker requires ORT 1.24");
const cuda = options.get("--cuda") === "true", directml = options.get("--directml") === "true";
const plugin = options.has("--webgpu-plugin") ? await asset(options.get("--webgpu-plugin")) : null;
const adapterIndex = Number(options.get("--device") ?? 0);
if (options.has("--webgpu-adapters") && (!plugin || options.has("--device") || options.has("--adapter-name"))) throw new Error("Supply either --webgpu-adapters or a single --device / --adapter-name pair");
const bindings = plugin ? options.has("--webgpu-adapters") ? JSON.parse(options.get("--webgpu-adapters")) : { [adapterIndex]: requireOption("--adapter-name") } : null;
if (plugin) {
  if (cuda || directml || runtimeVersion !== "1.24.4" || !options.has("--sample-dataset") || !bindings || typeof bindings !== "object" || Array.isArray(bindings)) throw new Error("WebGPU requires a locked runtime and real adapter probes");
  const entries = Object.entries(bindings);
  if (!entries.length || entries.length > 32 || entries.some(([idx, name]) => !/^(0|[1-9]\d*)$/.test(idx) || Number(idx) > 0xffffffff ||
    typeof name !== "string" || !name.trim() || name !== name.trim() || name.length > 160 || /\p{Cc}/u.test(name)) ||
    new Set(Object.values(bindings).map(n => n.toLowerCase())).size !== entries.length) throw new Error("Expected distinct device names mapped to unsigned Dawn indices");
}
if (cuda && directml) throw new Error("Verify one accelerated provider per manifest");
if ((cuda || directml) && !options.has("--sample-dataset")) throw new Error("An accelerated provider requires a real sample inference probe");
const help = spawnSync(brush.path, ["--help"], { encoding: "utf8", windowsHide: true, timeout: 10000 });
for (const flag of ["geometry-supervision", "geometry-orientation", "geometry-free-space", "geometry-depth-distortion", "geometry-orientation-weight", "geometry-free-space-weight", "geometry-depth-distortion-weight"]) {
  if (help.status !== 0 || !help.stdout.includes(`--${flag}`)) throw new Error(`Brush lacks ${flag}`);
}
const probe = spawnSync(worker.path, ["--help"], { encoding: "utf8", windowsHide: true, timeout: 10000 });
if (probe.status !== 0 || !probe.stdout.includes("protocol 1")) throw new Error("Wrong inference worker");
const runtimeLibraries = [];
if (options.has("--libraries")) for (const file of options.get("--libraries").split(path.delimiter).filter(Boolean)) runtimeLibraries.push(await asset(file));
const manifest = { version: 1, platform: process.platform === "win32" ? "windows" : process.platform === "darwin" ? "macos" : process.platform, architecture: process.arch === "x64" ? "x86_64" : process.arch === "arm64" ? "aarch64" : process.arch,
  worker, runtime, runtimeVersion, brushSha256: brush.sha256,
  models: { "moge2-vitb-normal": { graphs: { geometry: model } } }, runtimeLibraries,
  cuda, directml };
const computeProtocol = /geometry-compute protocol ([23])\b/.exec(probe.stdout);
if (process.platform === "win32" && computeProtocol) {
  manifest.geometryComputeProtocol = Number(computeProtocol[1]);
}
await mkdir(root, { recursive: true });
const directory = path.join(root, `resources-${Date.now()}-${process.pid}`);
await mkdir(directory);
if (plugin) {
  const pinnedWorker = path.join(directory, path.basename(worker.path));
  await copyFile(worker.path, pinnedWorker);
  const pinned = await asset(pinnedWorker);
  if (pinned.sha256 !== worker.sha256) throw new Error("Worker changed while creating resource pack");
  worker = pinned;
  manifest.worker = pinned;
  manifest.webgpu = {plugin, adapters: bindings};
}
const finalPath = path.join(directory, "resources.json");
const manifestPath = plugin ? path.join(directory, "probe-resources.json") : finalPath;
await writeFile(manifestPath, JSON.stringify(manifest, null, 2), { flag: "wx" });

// Optional real, isolated image smoke test; no COLMAP or Brush training.
if (options.has("--sample-dataset")) {
  const dataset = await realpath(options.get("--sample-dataset"));
  const name = requireOption("--sample-name");
  if (path.isAbsolute(name) || name.split(/[\\/]/).some(part => part === "..")) throw new Error("Invalid sample name");
  const input = await asset(path.join(dataset, "images", name));
  let camera;
  if (options.has("--sample-camera")) camera = JSON.parse(options.get("--sample-camera"));
  else {
    // Read only the selected PINHOLE view from the existing model.
    let sparse = path.join(dataset, "sparse");
    try { await stat(path.join(sparse, "cameras.bin")); } catch { sparse = path.join(sparse, "0"); }
    const cameras = await readFile(path.join(sparse, "cameras.bin"));
    const records = new Map(); let off = 8;
    for (let i = 0; i < Number(cameras.readBigUInt64LE(0)); i++) {
      const id = cameras.readUInt32LE(off), kind = cameras.readInt32LE(off + 4);
      const width = Number(cameras.readBigUInt64LE(off + 8)), height = Number(cameras.readBigUInt64LE(off + 16)); off += 24;
      if (kind !== 0 && kind !== 1) throw new Error("Smoke dataset must contain only pinhole cameras");
      const fx = cameras.readDoubleLE(off), fy = kind === 0 ? fx : cameras.readDoubleLE(off + 8);
      const cx = cameras.readDoubleLE(off + (kind === 0 ? 8 : 16)), cy = cameras.readDoubleLE(off + (kind === 0 ? 16 : 24));
      off += kind === 0 ? 24 : 32; records.set(id, {width,height,fx,fy,cx,cy});
    }
    const images = await readFile(path.join(sparse, "images.bin")); off = 8;
    for (let i = 0; i < Number(images.readBigUInt64LE(0)); i++) {
      const id = images.readUInt32LE(off + 60); off += 64;
      const end = images.indexOf(0, off); if (end < 0) throw new Error("Invalid COLMAP image name");
      const image = images.subarray(off, end).toString("utf8"); off = end + 1;
      const count = Number(images.readBigUInt64LE(off)); off += 8 + count * 24;
      if (image === name) { camera = records.get(id); break; }
    }
    if (!camera) throw new Error("Sample image missing from model");
  }
  const kind = plugin ? "webgpu" : cuda ? "cuda" : directml ? "directMl" : "cpu";
  async function probeDevice(index, suffix) {
    const requestPath = path.join(directory, `request${suffix}.json`);
    const request = { version: 1, jobId: `smoke-${process.pid}${suffix}`, resourceManifest: manifestPath, resourceSha256: (await asset(manifestPath)).sha256, modelId: "moge2-vitb-normal", device: { kind, ...(kind !== "cpu" ? { index } : {}) }, inputRoot: path.join(dataset, "images"), outputRoot: path.join(directory, `maps${suffix}`), model: { kind: "moge2", parameters: { images: [{ name, sha256: input.sha256, camera }], normals: true } } };
    await writeFile(requestPath, JSON.stringify(request, null, 2), { flag: "wx" });
    const started = Date.now();
    const loader = process.platform === "win32" ? "PATH" : process.platform === "darwin" ? "DYLD_LIBRARY_PATH" : "LD_LIBRARY_PATH";
    const result = spawnSync(worker.path, ["--request", requestPath], { encoding: "utf8", maxBuffer: 4 * 1024 * 1024, windowsHide: true, timeout: 300000, env: { ...process.env, [loader]: [path.dirname(runtime.path), ...(plugin ? [path.dirname(plugin.path)] : []), ...(process.env[loader] ? [process.env[loader]] : [])].join(path.delimiter) } });
    process.stderr.write(result.stderr ?? "");
    process.stdout.write(result.stdout ?? "");
    if (result.error) throw result.error;
    if (result.status !== 0) throw new Error(`Inference smoke failed: ${result.status}`);
    if (plugin) {
      const events = result.stdout.split(/\r?\n/).filter(s => s.startsWith("{")).map(s => JSON.parse(s))
        .filter(e => e.version === 1 && e.jobId === request.jobId);
      if (!events.some(e => e.event === "backendVerified" && e.adapter === manifest.webgpu.adapters[index] && e.provider === "WebGPU" && e.gpuComputeNodes > 0)
        || !events.some(e => e.event === "imageComplete" && e.current === 1 && e.total === 1)) throw new Error("Probe did not verify WebGPU compute and a completed real image");
    }
    console.log(`Smoke completed in ${Date.now() - started} ms. Output: ${request.outputRoot}`);
  }
  const indices = plugin ? Object.keys(bindings).map(Number) : [adapterIndex];
  for (const index of indices) await probeDevice(index, indices.length === 1 ? "" : `-adapter-${index}`);
}
if (plugin) await writeFile(finalPath, JSON.stringify(manifest, null, 2), {flag: "wx"});
console.log(`OOOSPLAT_INFERENCE_RESOURCES=${finalPath}\nOOOSPLAT_BRUSH=${brush.path}`);
