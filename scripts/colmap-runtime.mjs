import fs from "node:fs";
import path from "node:path";
import { createHash } from "node:crypto";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { isDeepStrictEqual } from "node:util";
import { validateCudaMetadata } from "./verify-cuda-toolkit.mjs";
import { assertHashPin, checkCpuValidation, checkPlatformLock, checkReleaseIdentity, checkUnifiedColmapLock, checkUnixBuild } from "./colmap-release-policy.mjs";

export { assertHashPin };

export const workspace = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
export const buildLock = JSON.parse(fs.readFileSync(path.join(workspace, "engines/colmap-build.json"), "utf8"));
export const runtimeLock = JSON.parse(fs.readFileSync(path.join(workspace, "engines/colmap-runtime.json"), "utf8"));
export const sha256 = bytes => createHash("sha256").update(bytes).digest("hex");
export const fileHash = file => sha256(fs.readFileSync(file));

export function isLockedColmapHelp(help) {
  const candidates = [runtimeLock.sourceCommit.toLowerCase(), runtimeLock.sourceCommit.slice(0, 7).toLowerCase()];
  return candidates.some(commit => {
    const marker = `COLMAP ${runtimeLock.colmapVersion} (Commit ${commit}`;
    const index = help.toLowerCase().indexOf(marker.toLowerCase());
    if (index < 0) return false;
    const boundary = help[index + marker.length];
    return boundary === ")" || /\s/.test(boundary ?? "");
  });
}

// SHA-256 of JSON.stringify(parsedLock) for build 49536085548, attempt 2.
const reviewedLockSha256 = "a8d20aef1bb6c71c4f1ee6953c1f38bf6bbf98c095889df5631185a33c7161c9";

export function assertReviewedColmapLock(lock) {
  const digest = sha256(JSON.stringify(lock));
  if (digest !== reviewedLockSha256
    || lock.colmapVersion !== buildLock.version || lock.sourceCommit !== buildLock.commit) {
    throw new Error("COLMAP runtime lock differs from the reviewed release");
  }
  checkUnifiedColmapLock(lock);
}

export function colmapRelease(platform, manifest) {
  assertReviewedColmapLock(runtimeLock);
  checkPlatformLock(platform, runtimeLock);
  const expected = runtimeLock.platforms[platform];
  const filename = platform === "windows" ? "manifest.json" : `manifest.${platform}.json`;
  manifest ??= JSON.parse(fs.readFileSync(path.join(workspace, "engines", filename), "utf8"));
  const entries = platform === "linux" ? [manifest.colmap] : manifest.engines.filter(engine => engine.name === "COLMAP");
  const [entry] = entries;
  const install = platform === "windows" ? entry?.install : entry;
  // The mixed macOS manifest identifies COLMAP by its asset URL and sourceSha256.
  const archive = platform === "macos" ? entry?.sourceSha256 : entry?.archiveSha256;
  if (entries.length !== 1 || entry?.name !== "COLMAP" || entry.version !== runtimeLock.colmapVersion || entry.commit !== runtimeLock.sourceCommit
    || (platform === "macos" && (manifest.platform !== platform || manifest.architecture !== expected.architecture))
    || entry.releaseTag !== expected.releaseTag || entry.runtimeRevision !== expected.runtimeRevision
    || entry.buildScriptCommit !== expected.scriptCommit || entry.sourceUrl !== expected.sourceUrl
    || install?.destination !== expected.destination || (platform !== "macos" && install.archiveName !== expected.archiveName)
    || archive?.toLowerCase() !== expected.archiveSha256 || entry.integritySha256?.toLowerCase() !== expected.integritySha256
    || entry.buildInfoSha256?.toLowerCase() !== expected.buildInfoSha256) {
    throw new Error(`${platform} COLMAP manifest differs from the runtime lock`);
  }
  if (platform === "windows") {
    const pins = manifest.requiredFiles.filter(file => file.path === "engines/colmap/SHA256SUMS");
    if (pins.length !== 1 || pins[0].sha256?.toLowerCase() !== expected.integritySha256) throw new Error("Windows COLMAP requiredFiles integrity mismatch");
  }
  return expected;
}

export function filesUnder(root) {
  const files = [];
  for (const entry of fs.readdirSync(root, { withFileTypes: true })) {
    const file = path.join(root, entry.name);
    if (entry.isDirectory()) files.push(...filesUnder(file));
    else if (entry.isFile()) files.push(file);
    else throw new Error(`Runtime symlinks/special files must be materialized before packaging: ${file}`);
  }
  return files.sort();
}

export function readIntegrity(root) {
  const covered = new Set();
  for (const line of fs.readFileSync(path.join(root, "SHA256SUMS"), "utf8").trim().split(/\r?\n/)) {
    const match = /^([a-f0-9]{64})  (.+)$/i.exec(line);
    if (!match) throw new Error("Malformed SHA256SUMS");
    const relative = match[2];
    if (relative.includes("\\") || relative.split("/").some(part => !part || part === "." || part === "..") || path.isAbsolute(relative) || relative.includes(":")) throw new Error("Unsafe integrity path");
    if (covered.has(relative)) throw new Error("Duplicate integrity entry");
    covered.add(relative);
    const target = path.resolve(root, ...relative.split("/"));
    if (!target.startsWith(`${path.resolve(root)}${path.sep}`) || fileHash(target).toLowerCase() !== match[1].toLowerCase()) throw new Error(`Runtime hash mismatch: ${relative}`);
  }
  return covered;
}

export function verifyIntegrity(root, pin) {
  assertHashPin(pin, "Runtime integrity pin");
  if (fileHash(path.join(root, "SHA256SUMS")).toLowerCase() !== pin.toLowerCase()) throw new Error("SHA256SUMS does not match the reviewed release lock");
  const covered = readIntegrity(root);
  for (const file of filesUnder(root)) {
    const relative = path.relative(root, file).split(path.sep).join("/");
    if (!["README.md", "SHA256SUMS"].includes(relative) && !covered.has(relative)) throw new Error(`Unverified runtime file: ${relative}`);
  }
  for (const file of ["BUILD-INFO.json", "BUNDLED-COMPONENTS.json"]) {
    if (!covered.has(file)) throw new Error(`Missing runtime inventory: ${file}`);
  }
  return covered;
}

function verifyIndexBuild(root, platform, expected, info, components) {
  const colmap = components.filter(component => component.name === "COLMAP");
  const binary = platform === "windows" ? "bin/colmap.exe" : "bin/colmap";
  if (colmap.length !== 1 || !isDeepStrictEqual(colmap[0].sourcePatch, info.sourcePatch) || !colmap[0].runtimeFiles?.includes(binary)) {
    throw new Error(`${platform} COLMAP vocabulary index patch mismatch`);
  }
  const bytes = fs.readFileSync(path.join(root, binary));
  if (!bytes.includes(`${info.sourcePatch.id}\0`)) throw new Error(`${platform} COLMAP executable lacks the vocabulary patch marker`);
  if (platform !== "windows") {
    checkUnixBuild(platform, expected, info.vocabBuild, sha256(bytes));
    return;
  }
  const blas = components.find(component => component.name === "openblas");
  if (blas?.version !== "0.3.33" || !blas.runtimeFiles?.includes("bin/openblas.dll") || !blas.licenseFiles?.length
    || !isDeepStrictEqual(info.vocabOpenBLAS, info.cpuValidation.vocabOpenBLAS)
    || fileHash(path.join(root, "bin", "openblas.dll")) !== expected.openBlasSha256) {
    throw new Error("Windows COLMAP requires the verified single-threaded OpenBLAS with workspace locking");
  }
}

// Offline metadata checks are separate from admitting an executable for setup.
export function verifyReleaseMetadata(root, platform, covered, lock, pin) {
  const expected = lock.platforms[platform];
  if (pin.toLowerCase() !== expected.integritySha256) throw new Error("COLMAP integrity pin differs from the runtime lock");
  const infoPath = path.join(root, "BUILD-INFO.json");
  if (fileHash(infoPath).toLowerCase() !== expected.buildInfoSha256.toLowerCase()) throw new Error("BUILD-INFO.json does not match the reviewed release lock");
  const info = JSON.parse(fs.readFileSync(infoPath, "utf8"));
  checkReleaseIdentity(platform, lock, info);
  if (info.colmapVersion !== lock.colmapVersion) throw new Error("COLMAP release identity mismatch");
  const features = info.features;
  if (!features || lock.disabledFeatures.some(feature => features[feature] !== false)
    || features.cpuSift !== true || features.ceresCpuBA !== true
    || features.offlineLoopDetection !== true || features.vocabTreeMatching !== true
    || features.CUDA_ENABLED !== expected.cuda || features.CASPAR_ENABLED !== expected.caspar
    || features.CASPAR_USE_DOUBLE !== false) throw new Error("COLMAP feature policy mismatch");
  if (expected.cuda) {
    if (info.cudaRelease !== lock.cudaRelease || JSON.stringify(info.gpuArchitectures) !== JSON.stringify(lock.gpuArchitectures)) throw new Error("CUDA build lock mismatch");
  } else if (info.cudaRelease !== null || !Array.isArray(info.gpuArchitectures) || info.gpuArchitectures.length !== 0) {
    throw new Error("CPU-only runtime unexpectedly declares CUDA");
  }
  const vocabulary = lock.offlineVocabulary;
  if (JSON.stringify(info.offlineVocabulary && {
    path: info.offlineVocabulary.path,
    sha256: info.offlineVocabulary.sha256,
    bytes: info.offlineVocabulary.bytes,
  }) !== JSON.stringify(vocabulary)) throw new Error("Offline vocabulary identity mismatch");
  const vocabularyPath = path.join(root, ...vocabulary.path.split("/"));
  if (!covered.has(vocabulary.path) || fileHash(vocabularyPath).toLowerCase() !== vocabulary.sha256 || fs.statSync(vocabularyPath).size !== vocabulary.bytes) throw new Error("Offline vocabulary is missing or corrupt");

  const inventory = JSON.parse(fs.readFileSync(path.join(root, "BUNDLED-COMPONENTS.json"), "utf8"));
  if (inventory.schemaVersion !== 1 || !Array.isArray(inventory.components) || inventory.components.length === 0) throw new Error("Missing component/license inventory");
  // The runtime revisions have the same COLMAP --help and upstream commit.
  // Check the linked dependency and the actual archive's CPU acceptance.
  const patch = lock.openImageIOPatchSha256;
  assertHashPin(patch, "OpenImageIO focal fix");
  const oiio = inventory.components.find(component => component.name.toLowerCase() === "openimageio");
  if (info.openImageIOPatch?.patchSha256 !== patch || oiio?.openImageIOPatch?.patchSha256 !== patch) {
    throw new Error("COLMAP runtime lacks verified native XMP focal support");
  }
  checkCpuValidation(platform, expected, info.cpuValidation);
  if (expected.runtimeRevision === 3) verifyIndexBuild(root, platform, expected, info, inventory.components);
  const runtimeFiles = new Set();
  for (const component of inventory.components) {
    if (!component.name || !Array.isArray(component.licenseFiles) || !Array.isArray(component.runtimeFiles)) throw new Error("Malformed component/license inventory");
    for (const relative of component.licenseFiles) {
      if (!relative.startsWith("licenses/") || !covered.has(relative)) throw new Error(`Missing component license file: ${relative}`);
    }
    for (const relative of component.runtimeFiles) {
      if (!covered.has(relative)) throw new Error(`Missing component runtime file: ${relative}`);
      runtimeFiles.add(relative);
    }
  }
  const binaryName = platform === "windows" ? "colmap.exe" : "colmap";
  for (const required of [`bin/${binaryName}`, vocabulary.path, "lib/validation/model/cameras.txt", "lib/validation/model/images.txt", "lib/validation/model/points3D.txt"]) {
    if (!covered.has(required) || !runtimeFiles.has(required)) throw new Error(`Required COLMAP runtime resource is not inventoried: ${required}`);
  }
  for (const file of filesUnder(root)) {
    const relative = path.relative(root, file).split(path.sep).join("/");
    if (/\.(?:dll|so(?:\..*)?|dylib)$/i.test(file) && !runtimeFiles.has(relative)) throw new Error(`Missing dependency license inventory: ${relative}`);
    const developmentDirectory = /(?:^|\/)(?:include|cmake|pkgconfig|tests)(?:\/|$)/i.test(relative) && !relative.startsWith("licenses/");
    const developmentFile = /(?:_test(?:\.exe)?|\.pdb)$/i.test(relative)
      || (!relative.startsWith("licenses/") && /(?:\.a|\.lib)$/i.test(relative));
    if (developmentDirectory || developmentFile) throw new Error(`Development artifact shipped: ${relative}`);
  }
}

// Manual COLMAP-only builders still validate freshly produced legacy metadata.
// Formal application setup additionally requires the reviewed fork schema.
function verifyBuilderMetadata(root, platform) {
  const info = JSON.parse(fs.readFileSync(path.join(root, "BUILD-INFO.json"), "utf8"));
  const source = info.colmap ?? info.sources?.find(item => item.name === "COLMAP");
  if (source?.commit !== buildLock.commit || source.version !== buildLock.version || source.sourceSha256 !== buildLock.sourceSha256) throw new Error("COLMAP source identity mismatch");
  if (info.platform !== platform) throw new Error("Runtime platform mismatch");
  const features = info.colmapFeatures;
  if (!features || buildLock.disabledFeatures.some(feature => features[feature] !== false)
    || features.CASPAR !== (platform !== "macos") || features.CUDA !== (platform !== "macos")
    || features.CERES !== true || features.CASPAR_USE_DOUBLE !== false) throw new Error("COLMAP feature policy mismatch");
  if (platform !== "macos") {
    if (info.cudaVersion !== buildLock.cudaVersion || JSON.stringify(info.cudaArchitectures) !== JSON.stringify(buildLock.cudaArchitectures)) throw new Error("CUDA build lock mismatch");
    const actual = info.cudaToolkit;
    if (!actual || actual.releaseVersion !== buildLock.cudaVersion) throw new Error("Missing actual CUDA toolkit identity");
    const metadata = { cuda: { version: actual.metadataVersion } };
    for (const [name, version] of Object.entries(actual.components ?? {})) metadata[name] = { version };
    validateCudaMetadata(platform, metadata, { log: () => {} });
  }
  const inventory = JSON.parse(fs.readFileSync(path.join(root, "BUNDLED-COMPONENTS.json"), "utf8"));
  if (!inventory.components?.length || !inventory.sourceLicenseFiles?.length) throw new Error("Missing component/license inventory");
}

export function verifyColmap(root, platform, pin, { run = true, requireRelease = false } = {}) {
  const covered = verifyIntegrity(root, pin);
  const info = JSON.parse(fs.readFileSync(path.join(root, "BUILD-INFO.json"), "utf8"));
  const forkBuild = info.repository === runtimeLock.repository && Object.hasOwn(info, "runtimeRevision");
  if (requireRelease && !forkBuild) throw new Error("COLMAP runtime is not the locked fork build");
  if (forkBuild) {
    assertReviewedColmapLock(runtimeLock);
    verifyReleaseMetadata(root, platform, covered, runtimeLock, pin);
  } else verifyBuilderMetadata(root, platform);

  const binary = path.join(root, "bin", platform === "windows" ? "colmap.exe" : "colmap");
  if (!covered.has(`bin/${path.basename(binary)}`)) throw new Error("COLMAP executable is not hash locked");
  if (!run) return;
  const environment = { ...process.env, PATH: platform === "windows" ? path.join(process.env.SystemRoot ?? "C:\\Windows", "System32") : "/usr/bin:/bin:/usr/sbin:/sbin" };
  delete environment.LD_LIBRARY_PATH;
  delete environment.DYLD_LIBRARY_PATH;
  delete environment.DYLD_FALLBACK_LIBRARY_PATH;
  for (const command of ["feature_extractor", "sequential_matcher", "exhaustive_matcher", "matches_importer", "mapper", "bundle_adjuster"]) {
    const result = spawnSync(binary, [command, "-h"], { encoding: "utf8", timeout: 15000, windowsHide: true, env: environment });
    const help = `${result.stdout ?? ""}\n${result.stderr ?? ""}`;
    if (result.error || result.status !== 0 || !isLockedColmapHelp(help)) throw new Error(`Wrong COLMAP executable or failed ${command}: ${result.error ?? help}`);
    if (command === "bundle_adjuster" && help.includes("--BundleAdjustmentCaspar.gpu_index") !== (platform !== "macos")) throw new Error("Wrong compiled Caspar capability");
    if (command === "bundle_adjuster" && !help.includes("--BundleAdjustmentCeres.use_gpu")) throw new Error("Missing Ceres fallback capability");
    if (command === "feature_extractor" && !help.includes("--FeatureExtraction.use_gpu")) throw new Error("Missing modern SIFT CLI");
    if (command === "feature_extractor" && /with cuda/i.test(help) !== (platform !== "macos")) throw new Error("Wrong compiled CUDA capability");
    if (command === "mapper" && !["--Mapper.ba_local_backend", "--Mapper.ba_global_backend", "--Mapper.ba_gpu_index"].every(flag => help.includes(flag))) throw new Error("Missing mapper backend options");
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [root, platform, pin, mode] = process.argv.slice(2);
  if (mode === "integrity") {
    verifyIntegrity(path.resolve(root), pin);
    console.log(`Verified hash-locked ${platform} runtime inventory.`);
  } else {
    if (mode === "release") colmapRelease(platform);
    verifyColmap(path.resolve(root), platform, pin, { requireRelease: mode === "release" });
    console.log(`Verified hash-locked COLMAP ${runtimeLock.colmapVersion} ${runtimeLock.sourceCommit} (${platform}).`);
  }
}
