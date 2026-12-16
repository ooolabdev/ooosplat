import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import os from "node:os";
import { pathToFileURL } from "node:url";
import { brushRelease } from "./brush-release.mjs";
import * as runtimeApi from "./brush-runtime.mjs";
const { brushCommit, brushTag, brushVersion, brushLock, hostPlatform, requiredBrushFlags,
  sha256, fileSha256, prepareBrush, verifyBrushRuntime, verifyBrushCli, verifyExtractedBrush,
  extractBrushArchive, commitBrushRuntime, workspace } = runtimeApi;

// Reduced from the captured development CLI help. Include wrapped Clap values
// and adjacent options so the test is independent of the checkout's .cache.
const brush13Help = `Brush - universal splats
Usage: brush_app [OPTIONS] [PATH_OR_URL]
       brush_app <COMMAND>

Commands:
  export-depth  Render camera-space Z and opacity arrays for a trained Gaussian PLY
  help          Print this message or the help of the given subcommand(s)

Training options:
      --compact-sh-gradients
          Update SH directly from visible gradient rows during Adam
      --total-train-iters <TOTAL_TRAIN_ITERS>
      --render-mode <RENDER_MODE>
          [possible values: default, mip]
      --sh-storage <SH_STORAGE>
          Store higher SH bands as 16-bit codes [default: fp32] [possible values: fp32, quant16,
          quant16-m8]
      --lr-mean <LR_MEAN>
          Start learning rate for the mean parameters [default: 2e-5]
      --geometry-supervision <GEOMETRY_SUPERVISION>
Refine options:
      --max-splats <MAX_SPLATS>
      --refine-every <REFINE_EVERY>
      --growth-grad-threshold <GROWTH_GRAD_THRESHOLD>
      --growth-select-fraction <GROWTH_SELECT_FRACTION>
      --growth-start-iter <GROWTH_START_ITER>
      --growth-stop-iter <GROWTH_STOP_ITER>
Model Options:
      --sh-degree <SH_DEGREE>  SH degree of splats [default: 3]
Dataset Options:
      --max-resolution <MAX_RESOLUTION>
      --alpha-mode <ALPHA_MODE>
          [possible values: masked, transparent]
      --invert-masks
      --foreground-masks
          Ignore pixels using independent binary sidecars
Geometry options:
      --geometry-orientation <GEOMETRY_ORIENTATION>
      --geometry-free-space <GEOMETRY_FREE_SPACE>
      --geometry-depth-distortion <GEOMETRY_DEPTH_DISTORTION>
      --geometry-orientation-weight <GEOMETRY_ORIENTATION_WEIGHT>
      --geometry-free-space-weight <GEOMETRY_FREE_SPACE_WEIGHT>
      --geometry-depth-distortion-weight <GEOMETRY_DEPTH_DISTORTION_WEIGHT>
Process options:
      --export-every <EXPORT_EVERY>
      --export-path <EXPORT_PATH>
      --export-name <EXPORT_NAME>`;

// Load unchanged production code beside a test-only pin. No operational API,
// environment variable or manifest can select a different trusted release.
async function fixtureApi(t, version, script = "brush-runtime.mjs") {
  const scripts = fs.mkdtempSync(path.join(os.tmpdir(), "ooosplat-brush-policy-"));
  t.after(() => fs.rmSync(scripts, { recursive: true, force: true }));
  for (const file of new Set(["brush-runtime.mjs", "brush-training-ply.mjs", script])) {
    fs.copyFileSync(path.join(workspace, "scripts", file), path.join(scripts, file));
  }
  const pin = { version, commit: sha256(`TEST ONLY OOOBrush ${version}`).slice(0, 40) };
  fs.writeFileSync(path.join(scripts, "brush-release.mjs"), `export const brushRelease = Object.freeze(${JSON.stringify(pin)});`);
  return import(pathToFileURL(path.join(scripts, script)).href);
}

function fixture(t, platform = "windows", api = runtimeApi, runtimeBinary) {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), "OOOSplat 中文 Brush test "));
  t.after(() => fs.rmSync(base, { recursive: true, force: true }));
  const original = brushLock(platform);
  const source = path.join(base, "source"), cache = path.join(base, ".cache", "engines", "ooobrush", api.brushTag);
  fs.mkdirSync(source, { recursive: true });
  fs.mkdirSync(cache, { recursive: true });
  const archiveBytes = "locked fake archive", binary = "locked fake headless binary";
  const contents = {
    [original.sourceBinary]: binary, [original.viewer]: "not shipped viewer",
    "BUILDINFO.json": JSON.stringify({ commit: api.brushCommit, target: original.target, versions: { "brush-cli": brushVersion } }),
    LICENSE: "Apache License\nVersion 2.0", "README.md": "Upstream CLI instructions",
  };
  for (const [file, bytes] of Object.entries(contents)) fs.writeFileSync(path.join(source, file), bytes);
  fs.writeFileSync(path.join(source, "SHA256SUMS"), Object.entries(contents).map(([file, bytes]) => `${sha256(bytes)}  ${file}`).join("\n") + "\n");
  const manifestPath = path.join(base, original.manifest);
  fs.mkdirSync(path.dirname(manifestPath), { recursive: true });
  const manifest = JSON.parse(fs.readFileSync(path.join(workspace, original.manifest), "utf8"));
  const brushEntry = document => platform === "linux" ? document.brush : document.engines.find(engine => engine.name === "Brush");
  const entry = brushEntry(manifest);
  entry.version = api.brushTag.slice("ooo-v".length);
  entry.releaseTag = api.brushTag;
  entry.commit = api.brushCommit;
  entry.sourceUrl = original.sourceUrl.replace(original.releaseTag, api.brushTag);
  entry[platform === "macos" ? "sourceSha256" : "archiveSha256"] = sha256(archiveBytes);
  entry.binarySha256 = sha256(binary);
  entry.runtimeBinarySha256 = sha256(runtimeBinary ?? binary);
  entry.buildInfoSha256 = sha256(contents["BUILDINFO.json"]);
  entry.licenseSha256 = sha256(contents.LICENSE);
  if (platform === "windows") manifest.requiredFiles.find(file => file.path === "engines/brush/brush_app.exe").sha256 = entry.binarySha256;
  const writeManifest = (changes = {}, distribution = {}) => {
    const copy = structuredClone(manifest);
    Object.assign(brushEntry(copy), changes);
    if (copy.distribution) Object.assign(copy.distribution, distribution);
    fs.writeFileSync(manifestPath, JSON.stringify(copy));
  };
  writeManifest();
  const lock = api.brushLock(platform, base), archive = path.join(cache, lock.archiveName);
  fs.writeFileSync(archive, archiveBytes);
  const calls = [];
  const run = (command, args) => {
    calls.push([command, ...args]);
    if (args[0] === "--version") return brushVersion + "\n";
    if (args[0] === "--help") return entry.version === "1.3.0" ? brush13Help : requiredBrushFlags.join("\n");
    if (command === "codesign") return "";
    if (command === "ldd") return "libc.so.6 => /lib/libc.so.6";
    if (command === "otool") return `${args[1]}:\n /usr/lib/libSystem.B.dylib (compatibility version 1.0.0)`;
    if (command === "vtool") return "platform MACOS\n minos 15.0";
    if (command === "file") return "Mach-O 64-bit executable arm64";
    if (command === "curl") { fs.writeFileSync(args.at(-1), archiveBytes); return ""; }
    throw new Error(`Unexpected command ${command}: ${args}`);
  };
  const extract = (file, destination, requested) => {
    assert.equal(fileSha256(file), requested.archiveSha256.toLowerCase(), "unverified archive must not be extracted");
    for (const name of fs.readdirSync(source)) fs.copyFileSync(path.join(source, name), path.join(destination, name));
    api.verifyExtractedBrush(destination, requested);
  };
  const options = { base, run, extract };
  const runtime = path.join(base, lock.root);
  return { base, source, archive, cache, lock, calls, run, extract, options, runtime, contents, writeManifest };
}

test("all three manifests agree with the approved fork and replace old assets together", () => {
  const published120 = {
    windows: "7ef66f2109c0f2df4e1411dd6c2bd4ef85a68805a0ed2fc42301cf9b2f841a8a",
    linux: "dffb7b411b340033855364017a73ed9aa682304e80041c3e3436d1cdccac59fc",
    macos: "831d54303363c9cbb6fbb0a3918cc04496fed25cd6c3a047f393b00fe473f440",
  };
  const published130 = {
    windows: {
      archive: "1667e5407dbb65ea05c113106dd99b4efc74b255a3cb99e95177462c2e4f4a76",
      cli: "2396cd06d56de152a0841f2bb09ed7b64e13333c7adfe346a244bdc53b2053f5",
    },
    linux: {
      archive: "61f076d03610978c4bf0d94dfdfc633d57aa68d19ab521b2a1d9801304b758e8",
      cli: "d59bac0f0ebb48f48fb53153e3fe2d076aa1bb50acbce536e27565986855a7a1",
    },
    macos: {
      archive: "083793b2ea97c766e910fbaf306155a462f8dd84e61c4491f5858e15b68aa954",
      cli: "63cb414245ee7e70be646e196e63d08ca80319813be37a3bd92bd695b15bcd50",
    },
  };
  assert.deepEqual(brushRelease, { version: "1.3.0", commit: "3a4cc1ab76bafac7d6043275c04b5d08de6199ad" });
  assert.equal(brushTag, "ooo-v1.3.0");
  for (const [platform, expected] of Object.entries(published130)) {
    const lock = brushLock(platform);
    assert.equal(lock.archiveSha256.toLowerCase(), expected.archive);
    assert.notEqual(lock.archiveSha256.toLowerCase(), published120[platform]);
    assert.equal(lock.binarySha256.toLowerCase(), expected.cli);
    assert.equal(lock.runtimeBinarySha256.toLowerCase(), expected.cli);
    assert.equal(lock.version, brushRelease.version);
    assert.equal(lock.commit, brushCommit);
    assert.equal(lock.releaseTag, brushTag);
    assert.equal(lock.releaseTag, `ooo-v${lock.version}`);
    assert.match(lock.sourceBinary, /^brush-cli/);
    assert.deepEqual(lock.nativeColmapModelIds, [0, 1, 2, 3, 4, 6]);
    assert.match(lock.runtimeBinarySha256, /^[a-f0-9]{64}$/i);
  }
  assert.equal(hostPlatform("darwin", "arm64"), "macos");
  assert.throws(() => hostPlatform("darwin", "x64"), /no locked runtime/);
  assert.throws(() => hostPlatform("linux", "arm64"), /no locked runtime/);
  const macos = brushLock("macos");
  const signed120 = "f1bfdb43260268f7e8a1ea28f8e9edb3aac6498c03399ee9d8c1ffecb06db020";
  for (const digest of [macos.binarySha256, macos.runtimeBinarySha256]) {
    assert.notEqual(digest.toLowerCase(), signed120);
  }
});

for (const platform of ["windows", "linux", "macos"]) {
  test(`${platform}: manifest declarations cannot authorize a release, redirect the CLI or bypass native checks`, t => {
    const f = fixture(t, platform);
    const otherVersion = brushRelease.version === "1.2.0" ? "1.3.0" : "1.2.0";
    const wrongCommit = sha256("unreviewed commit").slice(0, 40);
    const archiveKey = platform === "macos" ? "sourceSha256" : "archiveSha256";
    const mutations = [
      [{ version: otherVersion }, /identity/],
      [{ releaseTag: `ooo-v${otherVersion}` }, /identity/],
      [{ commit: wrongCommit }, /identity/],
      [{ version: otherVersion, releaseTag: `ooo-v${otherVersion}`, commit: wrongCommit,
        sourceUrl: f.lock.sourceUrl.replace(brushTag, `ooo-v${otherVersion}`) }, /identity/],
      [{ target: undefined }, /platform/],
      [{ target: "aarch64-unknown-linux-gnu" }, /platform/],
      [{ host: "other" }, /platform/],
      [{ sourceBinary: f.lock.viewer }, /platform/],
      [{ sourceUrl: f.lock.sourceUrl.replace(brushTag, "latest") }, /locked Release asset/],
      [{ archiveName: "alternate.zip" }, /locked Release asset/],
      [{ [archiveKey]: undefined }, /archiveSha256/],
      [{ [archiveKey === "sourceSha256" ? "archiveSha256" : "sourceSha256"]: sha256("other archive") }, /Conflicting/],
      [{ binarySha256: "pending" }, /binarySha256/],
      [{ buildInfoSha256: null }, /buildInfoSha256/],
      [{ licenseSha256: "" }, /licenseSha256/],
      [{ runtimeBinarySha256: null }, /runtimeBinarySha256/],
      [{ nativeColmapModelIds: [0] }, /capabilities/],
    ];
    if (platform !== "macos") {
      mutations.push([{ runtimeBinarySha256: sha256("re-signed") }, /Untransformed/]);
      assert.throws(() => verifyBrushRuntime(f.runtime, f.lock, { transformed: true, run: f.run }), /Only a verified macOS/);
    }
    for (const [changes, error] of mutations) {
      f.writeManifest(changes);
      assert.throws(() => prepareBrush(platform, f.options), error, JSON.stringify(changes));
    }
    assert.deepEqual(f.calls, []);
  });

  test(`${platform}: only an isolated 1.3.0 fixture can install its test release and validate its provenance`, async t => {
    const api = await fixtureApi(t, "1.3.0");
    const f = fixture(t, platform, api);
    assert.throws(() => prepareBrush(platform, f.options), /Invalid pinned OOOBrush identity/);
    assert.throws(() => verifyBrushCli("fake", f.lock, f.run), /Invalid pinned OOOBrush identity/);
    assert.throws(() => verifyExtractedBrush(f.source, f.lock), /Invalid pinned OOOBrush identity/);
    assert.deepEqual(f.calls, []);
    assert.equal(api.prepareBrush(platform, f.options), f.runtime);
    api.verifyBrushRuntime(f.runtime, f.lock, { run: f.run });
    assert.ok(f.calls.some(([, action]) => action === "--help"));
    if (platform === "macos") assert.ok(f.calls.some(([command]) => command === "codesign"));
    if (platform === "linux") assert.ok(f.calls.some(([command]) => command === "ldd"));
    const metadata = path.join(f.runtime, f.lock.metadata);
    const installed = path.join(metadata, "INSTALL-INFO.json");
    const info = JSON.parse(fs.readFileSync(installed, "utf8"));
    assert.equal(info.releaseTag, "ooo-v1.3.0");
    assert.equal(info.commit, api.brushCommit);
    assert.equal(info.sourceUrl, f.lock.sourceUrl);
    fs.writeFileSync(installed, JSON.stringify({ ...info, sourceUrl: "unverified" }));
    assert.throws(() => api.verifyBrushRuntime(f.runtime, f.lock, { run: f.run }), /provenance mismatch/);
    fs.writeFileSync(installed, JSON.stringify(info));

    // A matching file digest alone cannot legitimize a different build.
    const build = JSON.parse(f.contents["BUILDINFO.json"]);
    for (const changes of [{ commit: brushCommit }, { target: "other" }, { versions: { "brush-cli": "brush 1.0.0" } }]) {
      const bytes = JSON.stringify({ ...build, ...changes });
      fs.writeFileSync(path.join(metadata, "BUILDINFO.json"), bytes);
      f.writeManifest({ buildInfoSha256: sha256(bytes) });
      assert.throws(() => api.verifyBrushRuntime(f.runtime, api.brushLock(platform, f.base), { run: f.run }), /build commit/);
    }
  });

  test(`${platform}: first download installs only the CLI, licenses and provenance in Unicode paths`, t => {
    const f = fixture(t, platform);
    fs.unlinkSync(f.archive);
    if (platform === "macos") {
      fs.mkdirSync(path.join(f.runtime, "bin"), { recursive: true });
      fs.mkdirSync(path.join(f.runtime, "colmap", "lib"), { recursive: true });
      fs.writeFileSync(path.join(f.runtime, "bin", "ffmpeg"), "unchanged FFmpeg");
      fs.writeFileSync(path.join(f.runtime, "colmap", "lib", "test.dylib"), "unchanged COLMAP");
      fs.writeFileSync(path.join(f.runtime, "SHA256SUMS"), "existing mixed inventory");
    }
    assert.equal(prepareBrush(platform, f.options), f.runtime);
    assert.equal(f.calls.filter(([command]) => command === "curl").length, 1);
    assert.equal(fileSha256(path.join(f.runtime, f.lock.binary)), f.lock.binarySha256);
    const metadata = path.join(f.runtime, f.lock.metadata);
    assert.ok(fs.existsSync(path.join(metadata, "LICENSE")));
    assert.ok(fs.existsSync(path.join(metadata, "BUILDINFO.json")));
    assert.ok(fs.existsSync(path.join(metadata, "UPSTREAM-SHA256SUMS")));
    assert.ok(fs.existsSync(path.join(metadata, "UPSTREAM-README.md")));
    assert.equal(fs.existsSync(path.join(f.runtime, f.lock.viewer)), false);
    const info = JSON.parse(fs.readFileSync(path.join(metadata, "INSTALL-INFO.json")));
    assert.equal(info.sourceBinary, f.lock.sourceBinary);
    assert.equal(info.installedBinary, f.lock.binary);
    assert.equal(info.runtimeBinarySha256, f.lock.runtimeBinarySha256.toLowerCase());
    assert.deepEqual(info.nativeColmapModelIds, [0, 1, 2, 3, 4, 6]);
    verifyBrushRuntime(f.runtime, f.lock, { run: f.run });
    if (platform === "macos") {
      assert.equal(fs.readFileSync(path.join(f.runtime, "bin", "ffmpeg"), "utf8"), "unchanged FFmpeg");
      assert.equal(fs.readFileSync(path.join(f.runtime, "colmap", "lib", "test.dylib"), "utf8"), "unchanged COLMAP");
      assert.equal(fs.readFileSync(path.join(f.runtime, "SHA256SUMS"), "utf8"), "existing mixed inventory");
    }
  });

  test(`${platform}: installed runtime works offline without archive/manifest writes`, t => {
    const f = fixture(t, platform);
    const manifestBefore = fs.readFileSync(path.join(f.base, f.lock.manifest));
    prepareBrush(platform, f.options);
    fs.unlinkSync(f.archive);
    prepareBrush(platform, { ...f.options, extract: () => { throw new Error("must not extract/download"); } });
    assert.equal(f.calls.some(([command]) => command === "curl"), false);
    assert.deepEqual(fs.readFileSync(path.join(f.base, f.lock.manifest)), manifestBefore);
  });
}

test("1.2.0 keeps its original flags while an unreviewed contract cannot become a release", async t => {
  const legacy = await fixtureApi(t, "1.2.0");
  const f = fixture(t, "windows", legacy);
  assert.doesNotMatch(f.run("fake", ["--help"]), /--sh-storage|--compact-sh-gradients/);
  legacy.verifyBrushCli("fake", f.lock, f.run);
  const unknown = await fixtureApi(t, "1.4.0");
  assert.throws(() => fixture(t, "windows", unknown), /Invalid pinned OOOBrush identity/);
});

test("1.3.0 requires exact command and option declarations and the SH storage option's own default and values", async t => {
  const api = await fixtureApi(t, "1.3.0");
  const f = fixture(t, "windows", api);
  const check = help => api.verifyBrushCli("fake", f.lock, (command, args) => args[0] === "--help" ? help : f.run(command, args));
  check(brush13Help.replaceAll("\n", "\r\n"));
  check(brush13Help.replace(/,\s+quant16-m8/, ", quant16-m8"));
  for (const flag of [...requiredBrushFlags, "--sh-storage", "--compact-sh-gradients"]) {
    const broken = brush13Help.replace(new RegExp(`${flag}(?=\\s|$)`), `${flag}-extra`);
    assert.throws(() => check(`${broken}\n          Description mentions ${flag}`), new RegExp(flag));
  }
  for (const [before, after, error] of [
    ["export-depth", "export-depth-map", /export-depth/],
    ["Commands:", "Examples:", /export-depth/],
    ["--foreground-masks", "--foreground-masks <BOOL>", /--foreground-masks/],
    ["--compact-sh-gradients", "--compact-sh-gradients <BOOL>", /--compact-sh-gradients/],
    ["--sh-storage", "--sh-storage\n      --sh-storage", /Duplicate/],
    ["<SH_STORAGE>", "", /--sh-storage/],
    ["[default: fp32]", "", /--sh-storage/],
    ["[default: fp32]", "[default: quant16-m8]", /--sh-storage/],
    ["[default: fp32]", "[default: fp32] [default: quant16]", /--sh-storage/],
    ["values: fp32,", "values: fp32-extra,", /--sh-storage/],
    ["quant16-m8]", "quant16-m8-extra]", /--sh-storage/],
    ["quant16-m8]", "quant16] try quant16-m8", /--sh-storage/],
    ["[possible values: fp32", "\n      --other <OTHER> [possible values: fp32", /--sh-storage/],
    ["[default: fp32]", "\n      --other <OTHER> [default: fp32]", /--sh-storage/],
  ]) {
    assert.throws(() => check(brush13Help.replace(before, after)), error, after);
  }
});

test("macOS 1.3.0 accepts re-signed bytes only under the mixed bundle inventory, build source and runtime pin", async t => {
  const api = await fixtureApi(t, "1.3.0");
  const signed = "test-only re-signed macOS CLI";
  const f = fixture(t, "macos", api, signed);
  api.prepareBrush("macos", f.options);
  const binary = path.join(f.runtime, f.lock.binary);
  fs.writeFileSync(binary, signed);
  assert.throws(() => api.verifyBrushRuntime(f.runtime, f.lock, { run: f.run }), /CLI SHA-256 mismatch/);

  const run = (command, args, options) => {
    if (command !== "shasum") return f.run(command, args);
    assert.equal(options.cwd, f.runtime);
    assert.deepEqual(args, ["-a", "256", "-c", "SHA256SUMS"]);
    for (const line of fs.readFileSync(path.join(f.runtime, "SHA256SUMS"), "utf8").trim().split("\n")) {
      const [digest, relative] = line.split("  ");
      assert.equal(fileSha256(path.join(f.runtime, relative)), digest);
    }
  };
  const verify = () => api.verifyBrushRuntime(f.runtime, api.brushLock("macos", f.base), { transformed: true, run });
  const inventory = path.join(f.runtime, "SHA256SUMS");
  const writeBundle = (changes = {}, omit) => {
    const { version, commit, sourceUrl, sourceSha256 } = f.lock;
    const sources = [{ name: "Brush", version, commit, sourceUrl, sourceSha256, ...changes }];
    fs.writeFileSync(path.join(f.runtime, "BUILD-INFO.json"), JSON.stringify({ sources }));
    const metadata = fs.readdirSync(path.join(f.runtime, f.lock.metadata)).map(name => `${f.lock.metadata}/${name}`);
    const files = ["BUILD-INFO.json", f.lock.binary, ...metadata].filter(file => file !== omit);
    fs.writeFileSync(inventory, files.map(file => `${fileSha256(path.join(f.runtime, file))}  ${file}\n`).join(""));
    f.writeManifest({}, { integritySha256: fileSha256(inventory) });
  };
  writeBundle();
  verify();
  const signedLock = api.brushLock("macos", f.base);
  assert.throws(() => api.verifyBrushRuntime(f.runtime, signedLock, { transformed: true, run: (command, ...args) => {
    if (command === "codesign") throw new Error("invalid signature");
    return run(command, ...args);
  } }), /invalid signature/);
  fs.appendFileSync(inventory, "\n");
  assert.throws(verify, /bundle inventory SHA-256 mismatch/);
  writeBundle({}, f.lock.binary);
  assert.throws(verify, /does not authenticate bin\/brush_app/);
  writeBundle({ commit: brushCommit });
  assert.throws(verify, /source provenance mismatch/);
  writeBundle({ sourceSha256: sha256("different release") });
  assert.throws(verify, /source provenance mismatch/);
  fs.writeFileSync(binary, "unapproved signing change");
  writeBundle();
  assert.throws(verify, /Transformed Brush CLI SHA-256 mismatch/);
});

const optimizer = "[INFO brush_cli] SH optimizer: degree=3 storage=quant16-m8 compact_gradients=true";
const gpuLog = [
  "GPU initialization completed in 0.4s: backend=Vulkan device=Fixture GPU type=DiscreteGpu driver=fixture",
  'Created wgpu compute server on device AdapterInfo { name: "Fixture GPU", vendor: 123, device: 456, device_type: DiscreteGpu, device_pci_bus_id: "0000:01:00.0", backend: Vulkan }',
  "Training config: train_iters=4 total_iters=4 start_iter=0",
  "Training progress: iteration=4 total=4 elapsed_secs=1",
].join("\r\n");

function smokeFixture(t, api, changes = []) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "OOOSplat 烟测 "));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const dataset = path.join(root, "dataset"), calls = [];
  const stub = (binary, args, { cwd, env }) => {
    const index = calls.length;
    const output = args[args.indexOf("--export-path") + 1];
    calls.push({ binary, args, cwd, output, budget: env.BRUSH_TILE_SORT_BUDGET_MIB });
    const { ply = true, vertices = 1, payload = true, mutatePly, ...overrides } = changes[index] ?? {};
    if (ply) {
      const properties = ["x", "y", "z", "scale_0", "scale_1", "scale_2", "opacity", "rot_0", "rot_1", "rot_2", "rot_3",
        "f_dc_0", "f_dc_1", "f_dc_2", ...Array.from({ length: 45 }, (_, i) => `f_rest_${i}`)];
      const header = ["ply", "format binary_little_endian 1.0", `element vertex ${vertices}`,
        ...properties.map(name => `property float ${name}`), "end_header", ""].join("\n");
      fs.mkdirSync(output, { recursive: true });
      const data = Buffer.concat([Buffer.from(header), Buffer.alloc(payload ? vertices * properties.length * 4 : 0)]);
      fs.writeFileSync(path.join(output, index ? "final.ply.tmp.ply" : "final.ply.tmp"),
        mutatePly ? mutatePly(data) : data);
    }
    return { status: 0, stdout: gpuLog, stderr: index ? optimizer : "", ...overrides };
  };
  const report = api.runBrushSmoke("fake-cli", dataset, root, stub);
  return { report, calls, dataset };
}

test("offline GPU smoke keeps one 1.2 run and pairs independent 1.3 exports on one dataset and adapter", async t => {
  const legacy = await fixtureApi(t, "1.2.0", "smoke-brush-runtime.mjs");
  const single = smokeFixture(t, legacy);
  assert.equal(single.calls.length, 1);
  assert.equal(single.report.gpuExecutionValidated, true);
  assert.equal(single.report.plyVertices, 1);
  const api = await fixtureApi(t, "1.3.0", "smoke-brush-runtime.mjs");
  const originalBudget = process.env.BRUSH_TILE_SORT_BUDGET_MIB;
  const { report, calls, dataset } = smokeFixture(t, api);
  assert.equal(process.env.BRUSH_TILE_SORT_BUDGET_MIB, originalBudget);
  assert.deepEqual(calls.map(call => call.budget), [undefined, "32"]);
  for (const { args } of calls) {
    assert.equal(args.at(-1), dataset);
    assert.equal(args[args.indexOf("--total-train-iters") + 1], "4");
    assert.equal(args.includes("--compact-sh-gradients"), false);
  }
  assert.equal(calls[0].args.includes("--sh-storage"), false);
  assert.deepEqual(calls[1].args.slice(-3), ["--sh-storage", "quant16-m8", dataset]);
  assert.notEqual(calls[0].output, calls[1].output);
  assert.notEqual(calls[0].cwd, calls[1].cwd);
  assert.deepEqual(report.runs.map(result => result.storage), ["fp32", "quant16-m8"]);
  assert.equal(report.sameHardware, true);
  assert.equal(report.gpuExecutionValidated, true);
  const metal = gpuLog.replaceAll("Vulkan", "Metal").replaceAll("DiscreteGpu", "IntegratedGpu").replace("0000:01:00.0", "");
  assert.equal(smokeFixture(t, api, [{ stdout: metal }, { stdout: metal, stderr: optimizer.replace("degree=3 ", "") }])
    .report.gpuExecutionValidated, true);
});

test("paired GPU acceptance requires two complete finite SH3 exports", async t => {
  const api = await fixtureApi(t, "1.3.0", "smoke-brush-runtime.mjs");
  const utf8 = change => data => Buffer.from(change(data.toString("latin1")), "latin1");
  const crlf = utf8(text => text.replaceAll("\n", "\r\n"));
  const valid = smokeFixture(t, api, [{ vertices: 2, mutatePly: crlf }, { vertices: 10_000 }]).report;
  assert.deepEqual(valid.runs.map(run => run.plyVertices), [2, 10_000]);
  assert.equal(valid.gpuExecutionValidated, true);
  const overBudget = smokeFixture(t, api, [null, { vertices: 10_001 }]).report;
  assert.equal(overBudget.gpuExecutionValidated, false);
  assert.match(overBudget.runs[1].plyError, /splat count/);
  for (const mutatePly of [
    bytes => bytes.subarray(0, -1),
    bytes => Buffer.concat([bytes, Buffer.alloc(4)]),
    bytes => { bytes.writeFloatLE(NaN, bytes.length - 4); return bytes; },
    utf8(text => text.replace("f_rest_44", "f_rest_43")),
    utf8(text => text.replace("property float f_rest_44\n", "").slice(0, -4)),
    utf8(text => text.replace("float rot_3", "uint rot_3")),
    utf8(text => text.replace("element vertex 1", "element vertex 1\nelement vertex 1")),
  ]) {
    for (const changes of [[{ mutatePly }], [null, { mutatePly }]]) {
      const { report } = smokeFixture(t, api, changes);
      assert.equal(report.processAndExportPassed, false, String(mutatePly));
      assert.equal(report.gpuExecutionValidated, false);
    }
  }
});

test("offline paired GPU acceptance rejects missing, conflicting or approximate evidence in either run", async t => {
  const api = await fixtureApi(t, "1.3.0", "smoke-brush-runtime.mjs");
  for (const overrides of [
    [{ status: 1 }], [{ stderr: optimizer }], [{ ply: false }], [{ vertices: 0 }], [{ payload: false }],
    [null, { status: 1 }], [null, { ply: false }], [null, { error: new Error("timeout") }],
    [null, { stderr: "" }], [null, { stderr: "storage=quant16-m8 compact_gradients=true" }],
    [null, { stderr: optimizer.replace("SH optimizer:", "other-SH optimizer:") }],
    [null, { stderr: optimizer.replace("quant16-m8", "quant16-m8-extra") }],
    [null, { stderr: optimizer.replace("degree=3", "degree=2") }],
    [null, { stderr: optimizer.replace("true", "false") }],
    [null, { stderr: `${optimizer}\nSH optimizer: storage=fp32 compact_gradients=false` }],
    [null, { stdout: gpuLog.replace("total_iters=4", "total_iters=40") }],
    [{ stdout: gpuLog.replace("iteration=4", "iteration=3") }],
    [null, { stdout: gpuLog.replace("GPU initialization completed", "GPU initialization started") }],
    [null, { stdout: gpuLog.replace("DiscreteGpu", "Cpu") }],
    [null, { stdout: gpuLog.replaceAll("Fixture GPU", "Other GPU") }],
    [null, { stdout: gpuLog.replace("device: 456", "device: 789") }],
    [null, { stdout: gpuLog.replace("device_type: DiscreteGpu", "device_type: Cpu") }],
    [null, { stdout: gpuLog.replace("0000:01:00.0", "0000:02:00.0") }],
    [null, { stdout: `${gpuLog}\n${gpuLog.replace("Fixture GPU", "Other GPU")}` }],
  ]) {
    const { report, calls } = smokeFixture(t, api, overrides);
    assert.equal(calls.length, 2);
    assert.equal(report.gpuExecutionValidated, false, JSON.stringify(overrides));
  }
});

test("old runtime is replaced, tracked README preserved and viewer removed", t => {
  const f = fixture(t);
  fs.mkdirSync(f.runtime, { recursive: true });
  fs.writeFileSync(path.join(f.runtime, "brush_app.exe"), "old official Brush");
  fs.writeFileSync(path.join(f.runtime, "brush.exe"), "old unwanted viewer");
  fs.writeFileSync(path.join(f.runtime, "README.md"), "tracked OOOSplat placeholder");
  prepareBrush("windows", f.options);
  assert.equal(fs.readFileSync(path.join(f.runtime, "README.md"), "utf8"), "tracked OOOSplat placeholder");
  assert.equal(fs.existsSync(path.join(f.runtime, "brush.exe")), false);
  assert.equal(fileSha256(path.join(f.runtime, f.lock.binary)), f.lock.binarySha256);
});

test("corrupt archive or native CLI failure leaves the previous installation intact", t => {
  const f = fixture(t);
  fs.mkdirSync(f.runtime, { recursive: true });
  const previous = path.join(f.runtime, f.lock.binary);
  fs.writeFileSync(previous, "old binary");
  fs.writeFileSync(f.archive, "corrupt");
  assert.throws(() => prepareBrush("windows", f.options), /unverified archive/);
  assert.equal(fs.readFileSync(previous, "utf8"), "old binary");
  fs.writeFileSync(f.archive, "locked fake archive");
  assert.throws(() => prepareBrush("windows", { ...f.options, run: () => { throw new Error("native CLI timed out"); } }), /timed out/);
  assert.equal(fs.readFileSync(previous, "utf8"), "old binary");
  assert.equal(fs.existsSync(path.join(path.dirname(f.cache), "windows.install.lock")), false);
});

test("archive pin and safe paths are checked before any extraction", t => {
  const f = fixture(t);
  fs.writeFileSync(f.archive, "corrupt");
  assert.throws(() => extractBrushArchive(f.archive, f.source, f.lock, () => { throw new Error("must not call tar"); }), /archive SHA-256 mismatch/);
  fs.writeFileSync(f.archive, "locked fake archive");
  assert.throws(() => extractBrushArchive(f.archive, f.source, f.lock, () => "../escape\n"), /Unsafe or unexpected/);
  assert.throws(() => prepareBrush("windows", { ...f.options, destination: ".." }), /escapes workspace/);
  assert.throws(() => prepareBrush("windows", { ...f.options, destination: "." }), /escapes workspace/);
  assert.throws(() => prepareBrush("windows", { ...f.options, destination: "src" }), /only its managed runtime/);
});

test("Unix tar's root directory entry is accepted without allowing nested/traversal paths", t => {
  const f = fixture(t, "linux"), destination = path.join(f.base, "extracted");
  fs.mkdirSync(destination);
  const run = (_command, args) => {
    if (args[0] === "-tf") return "./\n" + fs.readdirSync(f.source).map(name => `./${name}`).join("\n");
    for (const name of fs.readdirSync(f.source)) fs.copyFileSync(path.join(f.source, name), path.join(destination, name));
    return "";
  };
  extractBrushArchive(f.archive, destination, f.lock, run);
  verifyExtractedBrush(destination, f.lock);
});

test("internal checksums, source build metadata and missing inventories fail closed", t => {
  const f = fixture(t);
  verifyExtractedBrush(f.source, f.lock);
  fs.appendFileSync(path.join(f.source, "BUILDINFO.json"), "tampered");
  assert.throws(() => verifyExtractedBrush(f.source, f.lock), /SHA-256 mismatch/);
  fs.writeFileSync(path.join(f.source, "BUILDINFO.json"), f.contents["BUILDINFO.json"]);
  fs.appendFileSync(path.join(f.source, "SHA256SUMS"), `\n${sha256("bad")}  ../bad\n`);
  assert.throws(() => verifyExtractedBrush(f.source, f.lock), /Invalid OOOBrush/);
});

test("version, missing flags and unresolved dynamic dependencies reject the CLI", t => {
  const f = fixture(t, "linux");
  assert.throws(() => verifyBrushCli("fake", f.lock, () => "brush_app 0.3.0"), /Expected brush-cli/);
  assert.throws(() => verifyBrushCli("fake", f.lock, (_cmd, args) => args[0] === "--version" ? brushVersion : "--total-steps"), /missing --total-train-iters/);
  assert.throws(() => verifyBrushCli("fake", f.lock, (cmd, args) => cmd === "ldd" ? "libbad => not found" : f.run(cmd, args)), /dependency missing/);
  const m = fixture(t, "macos");
  assert.throws(() => verifyBrushCli("fake", m.lock, (cmd, args) => cmd === "otool" ? "fake:\n /opt/homebrew/lib/private.dylib" : m.run(cmd, args)), /unbundled private/);
  assert.throws(() => verifyBrushCli("fake", m.lock, (cmd, args) => cmd === "vtool" ? "minos 15.1" : m.run(cmd, args)), /deployment target/);
});

test("tampered installed binary and metadata are rejected and recovered from the verified cache", t => {
  const f = fixture(t);
  prepareBrush("windows", f.options);
  fs.writeFileSync(path.join(f.runtime, f.lock.binary), "tampered");
  assert.throws(() => verifyBrushRuntime(f.runtime, f.lock, { run: f.run }), /CLI SHA-256 mismatch/);
  prepareBrush("windows", f.options);
  fs.writeFileSync(path.join(f.runtime, "BUILDINFO.json"), "{}");
  assert.throws(() => verifyBrushRuntime(f.runtime, f.lock, { run: f.run }), /BUILDINFO SHA-256 mismatch/);
  prepareBrush("windows", f.options);
  verifyBrushRuntime(f.runtime, f.lock, { run: f.run });
  fs.writeFileSync(path.join(f.runtime, f.lock.viewer), "viewer must not be shipped");
  assert.throws(() => verifyBrushRuntime(f.runtime, f.lock, { run: f.run }), /Unexpected Brush runtime/);
  prepareBrush("windows", f.options);
  assert.equal(fs.existsSync(path.join(f.runtime, f.lock.viewer)), false);
});

test("concurrent setup is rejected without removing another invocation's lock", t => {
  const f = fixture(t);
  const guard = path.join(path.dirname(f.cache), "windows.install.lock");
  fs.writeFileSync(guard, "another process owns this lock");
  assert.throws(() => prepareBrush("windows", f.options), /Another setup may be running/);
  assert.equal(fs.readFileSync(guard, "utf8"), "another process owns this lock");
});

test("failed directory replacement rolls back the old runtime", t => {
  const f = fixture(t);
  fs.mkdirSync(f.runtime, { recursive: true });
  fs.writeFileSync(path.join(f.runtime, f.lock.binary), "previous");
  let n = 0;
  assert.throws(() => prepareBrush("windows", { ...f.options, rename: (from, to) => {
    if (++n === 2) throw new Error("injected rename failure");
    fs.renameSync(from, to);
  } }), /injected rename failure/);
  assert.equal(fs.readFileSync(path.join(f.runtime, f.lock.binary), "utf8"), "previous");
});

test("macOS partial install rollback restores both CLI and metadata without touching shared files", t => {
  const f = fixture(t, "macos");
  const staged = path.join(f.base, "staged");
  for (const root of [staged, f.runtime]) {
    fs.mkdirSync(path.join(root, f.lock.metadata), { recursive: true });
    fs.mkdirSync(path.join(root, "bin"), { recursive: true });
    fs.writeFileSync(path.join(root, f.lock.metadata, "LICENSE"), root);
    fs.writeFileSync(path.join(root, f.lock.binary), root);
  }
  fs.writeFileSync(path.join(f.runtime, "bin", "ffprobe"), "keep");
  let n = 0;
  assert.throws(() => commitBrushRuntime(staged, f.runtime, f.lock, (from, to) => {
    if (++n === 4) throw new Error("injected macOS failure");
    fs.renameSync(from, to);
  }), /injected macOS failure/);
  assert.equal(fs.readFileSync(path.join(f.runtime, f.lock.binary), "utf8"), f.runtime);
  assert.equal(fs.readFileSync(path.join(f.runtime, f.lock.metadata, "LICENSE"), "utf8"), f.runtime);
  assert.equal(fs.readFileSync(path.join(f.runtime, "bin", "ffprobe"), "utf8"), "keep");
});

test("installer integration, CLI flags and bundle resources exclude the viewer", () => {
  const read = file => fs.readFileSync(path.join(workspace, file), "utf8");
  for (const file of ["scripts/setup-engines.ps1", "scripts/setup-engines-linux.sh", "scripts/build-engines-macos.sh"]) {
    assert.match(read(file), /brush-runtime\.mjs/);
    assert.doesNotMatch(read(file), /ArthurBrussee\/brush|brush-app-.*tar\.xz/);
  }
  const linux = JSON.parse(read("src-tauri/tauri.linux.conf.json")).bundle.resources;
  for (const file of ["brush_app", "LICENSE", "BUILDINFO.json", "INSTALL-INFO.json", "UPSTREAM-SHA256SUMS", "UPSTREAM-README.md"]) {
    assert.ok(linux[`../engines/linux/brush/${file}`]);
  }
  assert.equal(linux["../engines/linux/brush/brush"], undefined);
  const rust = read("src-tauri/src/engines/brush.rs");
  assert.doesNotMatch(rust, /OsString::from\("--total-steps"\)/);
  for (const flag of requiredBrushFlags) assert.ok(rust.includes(`"${flag}"`));
  assert.match(rust, /brush_cli=info,brush_process=info/);
  for (const file of ["scripts/verify-engines.ps1", "scripts/verify-engines-linux.sh", "scripts/verify-engines-macos.sh"]) {
    assert.doesNotMatch(read(file), /--total-steps/);
  }
});
