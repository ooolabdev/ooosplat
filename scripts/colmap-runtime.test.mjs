import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawn } from "node:child_process";
import { archiveEntriesSafe, commitColmapRuntime, normalizeMacosRuntimePermissions, renameRuntimeDirectory } from "./setup-colmap-runtime.mjs";
import { assertHashPin, assertReviewedColmapLock, colmapRelease, fileHash, filesUnder, isLockedColmapHelp, runtimeLock, sha256, verifyIntegrity, verifyColmap, verifyReleaseMetadata } from "./colmap-runtime.mjs";
import { checkUnifiedColmapLock } from "./colmap-release-policy.mjs";
import { checkColmapArtifacts } from "./verify-colmap-lock.mjs";

const originalArchives = {
  windows: "87935f48e15690e9dd97793c1fabdcaaa721d398da4c577db9be5458fecf260e",
  linux: "3a4f3c3196e0884d4051e04230407a35765de106eb8c95d18bad8f6662b630e5",
  macos: "b8941b0573d4f00e0523dedc92ab5b93759d92266b65918d8ea5bdbbb3b075e7",
};
const otherScript = runtimeLock.platforms.linux.scriptCommit === runtimeLock.platforms.windows.scriptCommit
  ? "f".repeat(40) : runtimeLock.platforms.linux.scriptCommit;

function patchFixture(platform) {
  const windows = platform === "windows";
  const id = `colmap-4.2.1-${platform}-vocab-index-${windows ? "v4" : "v1"}`;
  const patch = windows ? `patches/${id}.patch` : "patches/colmap-4.2.1-unix-vocab-index-v1.patch";
  return {
    id, target: "colmap/source", upstreamCommit: runtimeLock.sourceCommit, platforms: [platform], patch,
    file: "src/colmap/retrieval/visual_index.cc", requiredChecks: ["vocab-index-parity"],
    patchSha256: sha256(patch), beforeSha256: sha256("fixture before"), afterSha256: sha256(`fixture after ${patch}`),
    stagedTreeSha256: sha256(`fixture tree ${patch}`), versionSha256: sha256("fixture version"),
  };
}

// Synthetic review candidates stay on the metadata-only path. The production
// verifier always uses the independent, checked-in approval.
function unifiedLockFixture() {
  const lock = structuredClone(runtimeLock);
  lock.resolvedProfileSha256 = sha256("fixture profile");
  lock.toolchainLockSha256 = sha256("fixture toolchain");
  for (const [platform, entry] of Object.entries(lock.platforms)) {
    const windows = platform === "windows";
    const releaseTag = "colmap-4.2.1-runtime.3";
    const archiveName = `${releaseTag}-${platform}-${entry.architecture}-aaaaaaaa-run123-attempt2.${windows ? "zip" : "tar.xz"}`;
    const sourcePatch = patchFixture(platform);
    Object.assign(entry, {
      runtimeRevision: 3, releaseTag, scriptCommit: "a".repeat(40), archiveName, sourcePatch,
      sourceUrl: `https://github.com/${lock.repository}/releases/download/${releaseTag}/${archiveName}`,
      archiveSha256: sha256(`fixture archive ${platform}`), buildInfoSha256: sha256(`fixture info ${platform}`),
      integritySha256: sha256(`fixture integrity ${platform}`), manifestSha256: sha256(`fixture manifest ${platform}`),
      vocabIndex: { indexSha256: sha256(`index ${platform}`), candidatesSha256: sha256(`candidates ${platform}`) },
    });
    if (windows) entry.openBlasSha256 = sha256("locked single-threaded BLAS");
    else entry.vocabBuild = {
      platform, faissVersion: "1.14.1", openmp: platform === "linux" ? "libgomp" : "libomp",
      blas: platform === "linux" ? "OpenBLAS" : "Accelerate", executableSha256: sha256(`colmap ${sourcePatch.id}\0`),
    };
  }
  return lock;
}

function releaseFixture(t, platform = "linux", lock = structuredClone(runtimeLock)) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "ooosplat-colmap-release-test-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const write = (name, contents) => {
    const target = path.join(root, ...name.split("/"));
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, contents);
  };
  const binary = `bin/${platform === "windows" ? "colmap.exe" : "colmap"}`;
  const shared = platform === "windows" ? "bin/runtime.dll" : platform === "macos" ? "lib/runtime.dylib" : "lib/runtime.so.1";
  const vocabulary = "lib/colmap/vocab_tree_faiss_flickr100K_words256K.bin";
  const models = ["lib/validation/model/cameras.txt", "lib/validation/model/images.txt", "lib/validation/model/points3D.txt"];
  const expected = lock.platforms[platform];
  write(binary, expected.sourcePatch ? `colmap ${expected.sourcePatch.id}\0` : "colmap");
  write(shared, "runtime");
  write(vocabulary, "vocabulary");
  for (const model of models) write(model, "model");
  write("licenses/COLMAP/0-COPYING.txt", "BSD-3-Clause");

  lock.offlineVocabulary = { path: vocabulary, sha256: fileHash(path.join(root, ...vocabulary.split("/"))), bytes: 10 };
  const [, runId, runAttempt] = /-run(\d+)-attempt(\d+)/.exec(expected.archiveName);
  const info = {
    schemaVersion: 1,
    platform,
    architecture: expected.architecture,
    sourceCommit: lock.sourceCommit,
    scriptCommit: expected.scriptCommit,
    repository: lock.repository,
    runId, runAttempt,
    resolvedProfileSha256: lock.resolvedProfileSha256,
    toolchainLockSha256: lock.toolchainLockSha256,
    runtimeRevision: expected.runtimeRevision,
    profileId: `${lock.colmapVersion}-runtime.${expected.runtimeRevision}`,
    compatibilityAdapter: "colmap_4_2",
    openImageIOPatch: { patchSha256: lock.openImageIOPatchSha256 },
    cpuValidation: { passed: true, checks: ["xmp-rational-focal-length"], xmpFocalLength: {
      passed: true, cases: ["binary-exif-jpeg", "rational", "zero-denominator", "explicit-precedence"].map(name => ({ name, passed: true })),
    } },
    colmapVersion: lock.colmapVersion,
    features: {
      ...Object.fromEntries(lock.disabledFeatures.map(feature => [feature, false])),
      cpuSift: true,
      ceresCpuBA: true,
      offlineLoopDetection: true,
      vocabTreeMatching: true,
      CUDA_ENABLED: expected.cuda,
      CASPAR_ENABLED: expected.caspar,
      CASPAR_USE_DOUBLE: false,
    },
    cudaRelease: expected.cuda ? lock.cudaRelease : null,
    gpuArchitectures: expected.cuda ? [...lock.gpuArchitectures] : [],
    offlineVocabulary: { ...lock.offlineVocabulary },
  };
  const runtimeFiles = [binary, shared, vocabulary, ...models];
  const inventory = { schemaVersion: 1, components: [{ name: "COLMAP", licenseFiles: ["licenses/COLMAP/0-COPYING.txt"], runtimeFiles }] };
  inventory.components.push({ name: "openimageio", openImageIOPatch: { ...info.openImageIOPatch }, licenseFiles: [], runtimeFiles: [] });
  if (expected.runtimeRevision === 3) {
    info.sourceRepository = "https://github.com/colmap/colmap.git";
    info.sourcePatch = { ...patchFixture(platform), ...structuredClone(expected.sourcePatch) };
    inventory.components[0].sourcePatch = structuredClone(info.sourcePatch);
    info.cpuValidation.checks.push("vocab-index-parity");
    info.cpuValidation.environment = { cudaVisibleDevices: "-1", developmentSearchPathsRemoved: true, testedSystem: platform };
    info.cpuValidation.vocabIndex = {
      1: { ...expected.vocabIndex }, 2: { ...expected.vocabIndex }, "-1": { ...expected.vocabIndex, autoBudget: { target: 1 } },
    };
    if (platform !== "windows") {
      const executableSha256 = fileHash(path.join(root, binary));
      expected.vocabBuild.executableSha256 = executableSha256;
      info.vocabBuild = {
        ...structuredClone(expected.vocabBuild), runtime2: { sha256: originalArchives[platform] },
        symbolCheck: platform === "linux" ? "static-openblas" : "weak-threading-accelerate",
        faissIndexIVFSha256: sha256("FAISS source"), visualCompileSha256: sha256("compile retrieval"),
        faissCompileSha256: sha256("compile FAISS"), linkSha256: sha256("link"), archiveSha256: sha256("lib"),
      };
      info.cpuValidation.vocabNative = {
        executableSha256, runtime2Sha256: originalArchives[platform], workers: { 2: [[2, 2, 512]] },
      };
      info.cpuValidation.checks.push("vocab-native-parity");
      info.cpuValidation.vocabIndex.reference = { ...expected.vocabIndex };
      info.cpuValidation.vocabIndex.runtime2 = { ...expected.vocabIndex };
    }
  }
  if (platform === "windows") {
    write("bin/openblas.dll", "locked single-threaded BLAS");
    write("licenses/openblas/0-copyright", "BSD");
    expected.openBlasSha256 = fileHash(path.join(root, "bin", "openblas.dll"));
    inventory.components.push({ name: "openblas", version: "0.3.33", licenseFiles: ["licenses/openblas/0-copyright"], runtimeFiles: ["bin/openblas.dll"] });
    info.vocabOpenBLAS = {
      config: "OpenBLAS 0.3.33 NO_LAPACK NO_LAPACKE NO_AFFINITY USE_LOCKING generic SINGLE_THREADED",
      core: "generic", parallel: 0, threads: 1, sha256: expected.openBlasSha256,
    };
    info.cpuValidation.checks.push("openblas-workspace-locking");
    info.cpuValidation.vocabOpenBLAS = { ...info.vocabOpenBLAS };
  }
  const writeMetadata = () => {
    write("BUILD-INFO.json", `${JSON.stringify(info)}\n`);
    lock.platforms[platform].buildInfoSha256 = fileHash(path.join(root, "BUILD-INFO.json"));
    write("BUNDLED-COMPONENTS.json", `${JSON.stringify(inventory)}\n`);
  };
  const reseal = () => {
    writeMetadata();
    write("SHA256SUMS", `${filesUnder(root).filter(file => path.basename(file) !== "SHA256SUMS").map(file => `${fileHash(file)}  ${path.relative(root, file).split(path.sep).join("/")}`).join("\n")}\n`);
    expected.integritySha256 = fileHash(path.join(root, "SHA256SUMS"));
    return expected.integritySha256;
  };
  const verify = (pin = reseal()) => verifyReleaseMetadata(root, platform, verifyIntegrity(root, pin), lock, pin);
  return { root, lock, info, inventory, write, reseal, verify };
}

test("formal setup pins the original Windows #33 and Unix runtime.2 assets until a unified release is approved", () => {
  assert.equal(runtimeLock.repository, "ooolabdev/ooosplat-colmap");
  assert.equal(runtimeLock.sourceCommit, "bd1fcf654d2dd8fefa1466999c190a246f83f4b9");
  const mixed = runtimeLock.platforms.linux.runtimeRevision === 2;
  if (!mixed) checkUnifiedColmapLock(runtimeLock);
  for (const [platform, hash] of Object.entries(originalArchives)) {
    const runtime = colmapRelease(platform);
    const revision = platform === "windows" || !mixed ? 3 : 2;
    if (mixed) assert.equal(runtime.archiveSha256, hash);
    assertHashPin(runtime.integritySha256, `${platform} inventory`);
    assert.equal(runtime.runtimeRevision, revision);
    assert.equal(runtime.releaseTag, `colmap-4.2.1-runtime.${revision}`);
    assert.equal(runtime.sourceUrl, `https://github.com/ooolabdev/ooosplat-colmap/releases/download/${runtime.releaseTag}/${runtime.archiveName}`);
  }
  assert.throws(() => colmapRelease("other"), /Unsupported/);
});

test("setup rejects mismatched manifest fields before using a cached installation or archive", () => {
  const original = JSON.parse(fs.readFileSync(new URL("../engines/manifest.json", import.meta.url), "utf8"));
  for (const mutate of [
    e => { e.releaseTag = "colmap-4.2.1-runtime.2"; },
    e => { e.runtimeRevision = 2; },
    e => { e.buildScriptCommit = otherScript; },
    e => { e.install.archiveName = "runtime-github.zip"; },
    e => { e.sourceUrl += "?temporary=1"; },
    ...["archiveSha256", "integritySha256", "buildInfoSha256"].map(key => e => { e[key] = "0".repeat(64); }),
  ]) {
    const manifest = structuredClone(original);
    mutate(manifest.engines.find(e => e.name === "COLMAP"));
    assert.throws(() => colmapRelease("windows", manifest), /manifest differs/);
  }
  original.requiredFiles.find(f => f.path === "engines/colmap/SHA256SUMS").sha256 = "0".repeat(64);
  assert.throws(() => colmapRelease("windows", original), /requiredFiles/);
});

test("COLMAP identity accepts the locked full or standard short commit only", () => {
  assert.equal(isLockedColmapHelp(`COLMAP ${runtimeLock.colmapVersion} (Commit ${runtimeLock.sourceCommit})`), true);
  assert.equal(isLockedColmapHelp("COLMAP 4.2.1 (Commit bd1fcf6 on 2026-09-29 with CUDA)"), true);
  assert.equal(isLockedColmapHelp("COLMAP 4.2.1 (Commit bd1fcf60 on 2026-09-29 with CUDA)"), false);
  assert.equal(isLockedColmapHelp("COLMAP 4.1.0 (Commit bd1fcf6)"), false);
});

test("new Release metadata validates for all three platform policies", t => {
  for (const platform of ["windows", "linux", "macos"]) {
    const fixture = releaseFixture(t, platform);
    assert.doesNotThrow(() => fixture.verify());
  }
});

test("resealed releases and caller-supplied lock values cannot authorize installation", t => {
  assert.doesNotThrow(() => assertReviewedColmapLock(runtimeLock));
  for (const platform of Object.keys(originalArchives)) {
    for (const key of ["archiveSha256", "buildInfoSha256", "integritySha256"]) {
      const modified = structuredClone(runtimeLock);
      modified.platforms[platform][key] = sha256("replaced");
      assert.throws(() => assertReviewedColmapLock(modified), /reviewed release/);
    }
    const f = releaseFixture(t, platform, unifiedLockFixture());
    const pin = f.reseal();
    assert.doesNotThrow(() => checkUnifiedColmapLock(f.lock));
    assert.doesNotThrow(() => f.verify(pin));
    assert.throws(() => assertReviewedColmapLock(f.lock), /reviewed release/);
    assert.throws(() => verifyColmap(f.root, platform, pin, { run: false, requireRelease: true, releaseLock: f.lock }), /integrity pin/);
  }
});

test("runtime.3 candidates require three canonical assets from the same full script commit, run and attempt", () => {
  const rename = (entry, from, to) => {
    entry.archiveName = entry.archiveName.replace(from, to);
    entry.sourceUrl = entry.sourceUrl.replace(from, to);
  };
  for (const [mutate, reason] of [
    [l => { delete l.platforms.macos; }, /three/],
    [l => { l.platforms.extra = l.platforms.linux; }, /three/],
    [l => { l.platforms.linux.runtimeRevision = 2; }, /runtime.3/],
    [l => { l.repository = "other/ooosplat-colmap"; }, /identity/],
    [l => { l.platforms.macos.architecture = "x64"; }, /identity/],
    [l => { l.platforms.linux.destination = "engines/colmap"; }, /identity/],
    [l => { l.platforms.windows.scriptCommit = "a".repeat(39) + "b"; }, /same build/],
    [l => { rename(l.platforms.macos, "run123", "run124"); }, /same build/],
    [l => { rename(l.platforms.linux, "attempt2", "attempt3"); }, /same build/],
    [l => { rename(l.platforms.linux, "attempt2", "attempt02"); }, /identity/],
    [l => { rename(l.platforms.windows, ".zip", ".tar.xz"); }, /identity/],
    [l => { l.platforms.macos.sourceUrl += "?redirect"; }, /identity/],
    [l => { delete l.resolvedProfileSha256; }, /profile/],
    [l => { delete l.toolchainLockSha256; }, /toolchain/],
    [l => { delete l.platforms.macos.manifestSha256; }, /manifest/],
    [l => { delete l.platforms.windows.openBlasSha256; }, /OpenBLAS/],
    [l => { l.platforms.linux.sourcePatch = l.platforms.macos.sourcePatch; }, /patch/],
    [l => { l.platforms.macos.sourcePatch.patch = "patches/colmap-4.2.1-macos-vocab-index-v1.patch"; }, /patch/],
    [l => { l.platforms.macos.sourcePatch.patchSha256 = sha256("different source"); }, /patch/],
    [l => { l.platforms.windows.sourcePatch.id = "colmap-4.2.1-windows-vocab-index-v3"; }, /patch/],
    [l => { l.platforms.linux.vocabIndex.candidatesSha256 = ["a".repeat(64)]; }, /candidates/],
    [l => { l.platforms.macos.vocabBuild.blas = "OpenBLAS"; }, /build/],
    [l => { l.platforms.linux.vocabBuild.openmp = "libomp"; }, /build/],
    [l => { l.platforms.linux.vocabBuild.faissVersion = "1.14.0"; }, /build/],
  ]) {
    const lock = unifiedLockFixture();
    mutate(lock);
    assert.throws(() => checkUnifiedColmapLock(lock), reason);
  }
});

test("BUILD-INFO must identify the locked workflow, resolved profile and platform-specific patch", t => {
  for (const platform of Object.keys(originalArchives)) {
    for (const [mutate, reason] of [
      [f => { f.info.runId = "124"; }, /identity/],
      [f => { f.info.runAttempt = 2; }, /identity/],
      [f => { f.info.profileId = "4.2.1-runtime.2"; }, /identity/],
      [f => { f.info.resolvedProfileSha256 = sha256("other"); }, /profile/],
      [f => { delete f.info.toolchainLockSha256; }, /profile/],
      [f => { delete f.info.sourcePatch; }, /patch/],
      [f => {
        f.info.sourcePatch.beforeSha256 = sha256("drift");
        f.inventory.components[0].sourcePatch = structuredClone(f.info.sourcePatch);
      }, /patch/],
      [f => { delete f.inventory.components[0].sourcePatch; }, /patch/],
      [f => { f.write(platform === "windows" ? "bin/colmap.exe" : "bin/colmap", "stock executable"); }, /marker/],
      [f => { f.info.cpuValidation.environment.testedSystem = " "; }, /parity/],
    ]) {
      const f = releaseFixture(t, platform, unifiedLockFixture());
      mutate(f);
      assert.throws(() => f.verify(), reason);
    }
  }
});

test("Unix runtime.3 needs matching native build evidence, two controls and real parallel work", t => {
  for (const platform of ["linux", "macos"]) {
    for (const [mutate, reason] of [
      [f => { delete f.info.vocabBuild; }, /build/],
      [f => { f.info.vocabBuild.openmp = "other"; }, /build/],
      [f => { delete f.info.vocabBuild.faissCompileSha256; }, /build/],
      [f => { delete f.info.vocabBuild.linkSha256; }, /build/],
      [f => { delete f.info.vocabBuild.symbolCheck; }, /build/],
      [f => { f.info.vocabBuild.executableSha256 = sha256("other"); }, /build/],
      [f => { f.write("bin/colmap", `other ${f.info.sourcePatch.id}\0`); }, /executable/],
      [f => { f.info.cpuValidation.checks.pop(); }, /parity/],
      [f => { delete f.info.cpuValidation.vocabNative; }, /parity/],
      [f => { f.info.cpuValidation.vocabNative.workers[2] = [[1, 2, 512]]; }, /parity/],
      [f => { f.info.cpuValidation.vocabNative.executableSha256 = sha256("other"); }, /parity/],
      [f => {
        f.info.vocabBuild.runtime2.sha256 = sha256("self-reported control");
        f.info.cpuValidation.vocabNative.runtime2Sha256 = f.info.vocabBuild.runtime2.sha256;
      }, /parity/],
      [f => { f.info.cpuValidation.vocabIndex["-1"].autoBudget.target = 1.5; }, /parity/],
      [f => { f.info.cpuValidation.vocabIndex["-1"].autoBudget.target = 0; }, /parity/],
      [f => { delete f.info.cpuValidation.vocabIndex.reference; }, /parity/],
      [f => { delete f.info.cpuValidation.vocabIndex.runtime2; }, /parity/],
      [f => { f.info.cpuValidation.vocabIndex.runtime2.indexSha256 = sha256("other"); }, /parity/],
      [f => { f.info.cpuValidation.vocabIndex.reference.candidatesSha256 = sha256("other order"); }, /parity/],
      [f => {
        for (const result of Object.values(f.info.cpuValidation.vocabIndex)) result.candidatesSha256 = sha256("all drifted");
      }, /parity/],
    ]) {
      const f = releaseFixture(t, platform, unifiedLockFixture());
      mutate(f);
      assert.throws(() => f.verify(), reason);
    }
  }
});

test("offline release review compares three sidecars and adjacent archive bytes with their independent pins", t => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "ooosplat-colmap-artifacts-"));
  t.after(() => fs.rmSync(directory, { recursive: true, force: true }));
  const lock = unifiedLockFixture();
  const artifacts = {};
  for (const [platform, entry] of Object.entries(lock.platforms)) {
    const f = releaseFixture(t, platform, lock);
    f.verify();
    const { info } = f;
    const folder = path.join(directory, platform);
    fs.mkdirSync(folder);
    const archive = path.join(folder, entry.archiveName);
    const file = path.join(folder, entry.archiveName.split("-attempt2.")[0] + "-attempt2.manifest.json");
    fs.writeFileSync(archive, `fixture archive ${platform}`);
    const manifest = {
      schemaVersion: 1, verified: true, platform, architecture: entry.architecture, version: lock.colmapVersion,
      repository: lock.repository, runtimeRevision: 3, profileId: info.profileId, compatibilityAdapter: info.compatibilityAdapter,
      resolvedProfileSha256: lock.resolvedProfileSha256, toolchainLockSha256: lock.toolchainLockSha256,
      scriptCommit: entry.scriptCommit, sourceCommit: lock.sourceCommit, sourceRepository: info.sourceRepository,
      runId: info.runId, runAttempt: info.runAttempt, sourcePatch: info.sourcePatch, validation: info.cpuValidation,
      archive: entry.archiveName, sha256: entry.archiveSha256, compressedBytes: fs.statSync(archive).size, buildInfoSha256: entry.buildInfoSha256,
    };
    const seal = data => {
      fs.writeFileSync(file, JSON.stringify(data));
      entry.manifestSha256 = fileHash(file);
    };
    seal(manifest);
    artifacts[platform] = { archive, file, manifest, seal };
  }
  const verify = () => checkColmapArtifacts(directory, lock);
  assert.doesNotThrow(verify);
  if (runtimeLock.platforms.linux.runtimeRevision === 2) assert.throws(() => checkColmapArtifacts(directory, runtimeLock), /runtime.3/);
  for (const [platform, mutate, reason] of [
    ["windows", m => { m.verified = false; }, /manifest/],
    ["windows", m => { m.validation.vocabOpenBLAS.threads = 2; }, /OpenBLAS/],
    ["linux", m => { m.runId = "124"; }, /identity/],
    ["linux", m => { m.validation.passed = false; }, /focal/],
    ["linux", m => { m.validation.vocabIndex.runtime2.candidatesSha256 = sha256("drift"); }, /parity/],
    ["linux", m => { m.sha256 = sha256("substitute"); }, /manifest/],
    ["macos", m => { m.runAttempt = "1"; }, /identity/],
    ["macos", m => { m.sourcePatch = null; }, /patch/],
    ["macos", m => { m.buildInfoSha256 = sha256("substitute"); }, /manifest/],
    ["macos", m => { m.archive = "../other.tar.xz"; }, /manifest/],
    ["macos", m => { m.validation.vocabNative.workers = {}; }, /parity/],
  ]) {
    const { manifest, seal } = artifacts[platform];
    const modified = structuredClone(manifest);
    mutate(modified);
    seal(modified);
    assert.throws(verify, reason);
    seal(manifest);
  }
  const { archive, file, manifest, seal } = artifacts.linux;
  fs.appendFileSync(file, " ");
  assert.throws(verify, /manifest hash/);
  seal(manifest);
  fs.writeFileSync(archive, "fixture archive wrong");
  assert.throws(verify, /archive mismatch/);
  fs.writeFileSync(archive, "fixture archive linux");
  fs.copyFileSync(file, path.join(directory, path.basename(file)));
  assert.throws(verify, /three COLMAP release manifests/);
});

test("Windows rejects old, mismatched or unproven index builds even after inventory resealing", t => {
  for (const [mutate, reason] of [
    [f => { f.info.runtimeRevision = 2; f.info.profileId = "4.2.1-runtime.2"; }, /identity/],
    [f => { f.info.scriptCommit = otherScript; }, /identity/],
    [f => { f.info.profileId = "4.2.1-runtime.2"; }, /identity/],
    [f => { delete f.info.sourcePatch; }, /patch/],
    [f => { f.inventory.components[0].sourcePatch.patchSha256 = "0".repeat(64); }, /patch/],
    [f => {
      f.info.sourcePatch.stagedTreeSha256 = "0".repeat(64);
      f.inventory.components[0].sourcePatch = structuredClone(f.info.sourcePatch);
    }, /patch/],
    [f => { f.info.cpuValidation.xmpFocalLength.passed = false; }, /focal/],
    [f => { f.info.cpuValidation.checks = ["xmp-rational-focal-length", "vocab-index-parity"]; }, /OpenBLAS/],
    [f => {
      f.info.vocabOpenBLAS.config = f.info.vocabOpenBLAS.config.replace("USE_LOCKING ", "");
      f.info.cpuValidation.vocabOpenBLAS = { ...f.info.vocabOpenBLAS };
    }, /OpenBLAS/],
    [f => { f.info.cpuValidation.vocabOpenBLAS.threads = 2; }, /OpenBLAS/],
    [f => { f.inventory.components[2].version = "0.3.32"; }, /OpenBLAS/],
    [f => { f.write("bin/openblas.dll", "old unlocked library"); }, /OpenBLAS/],
    [f => { f.info.cpuValidation.checks = ["xmp-rational-focal-length", "openblas-workspace-locking"]; }, /parity/],
    [f => { f.info.cpuValidation.environment.cudaVisibleDevices = "0"; }, /parity/],
    [f => { delete f.info.cpuValidation.vocabIndex["-1"]; }, /parity/],
    [f => { f.info.cpuValidation.vocabIndex["-1"].autoBudget.target = 13; }, /parity/],
    [f => { f.info.cpuValidation.vocabIndex[1].indexSha256 = "0".repeat(64); }, /parity/],
    [f => { f.info.cpuValidation.vocabIndex[2].candidatesSha256 = "0".repeat(64); }, /parity/],
    [f => { for (const result of Object.values(f.info.cpuValidation.vocabIndex)) result.indexSha256 = "0".repeat(64); }, /parity/],
  ]) {
    const f = releaseFixture(t, "windows");
    mutate(f);
    assert.throws(() => f.verify(), reason);
  }
});

test("release verification cannot substitute a supplied inventory pin or another platform's revision", t => {
  for (const platform of ["windows", "linux", "macos"]) {
    const f = releaseFixture(t, platform);
    const pin = f.reseal();
    const expected = f.lock.platforms[platform];
    const check = () => f.verify(pin);
    expected.integritySha256 = "0".repeat(64);
    assert.throws(check, /integrity pin/);
    expected.integritySha256 = pin;
    expected.runtimeRevision = expected.runtimeRevision === 3 ? 2 : 3;
    assert.throws(check, /identity/);
  }
});

test("identity, feature, platform and vocabulary drift are rejected", t => {
  for (const mutate of [
    fixture => { fixture.info.sourceCommit = "0".repeat(40); },
    fixture => { fixture.info.features.ONNX_ENABLED = true; },
    fixture => { fixture.info.architecture = "arm64"; },
    fixture => { fixture.info.offlineVocabulary.sha256 = "0".repeat(64); },
  ]) {
    const fixture = releaseFixture(t);
    mutate(fixture);
    assert.throws(() => fixture.verify(), /identity|feature|architecture|vocabulary/i);
  }
});

test("unchanged COLMAP banner cannot admit runtime.1, a missing OIIO fix or failed focal acceptance", t => {
  for (const mutate of [
    f => { f.info.runtimeRevision = 1; },
    f => { delete f.info.openImageIOPatch; },
    f => { f.inventory.components[1].openImageIOPatch.patchSha256 = "0".repeat(64); },
    f => { f.info.cpuValidation.xmpFocalLength.cases[1].passed = false; },
  ]) {
    const f = releaseFixture(t);
    mutate(f);
    assert.throws(() => f.verify(), /identity|focal/i);
  }
});

test("inventory requires every dependency, license, model and vocabulary", t => {
  const fixture = releaseFixture(t);
  fixture.inventory.components[0].runtimeFiles = fixture.inventory.components[0].runtimeFiles.filter(file => file !== "lib/runtime.so.1");
  assert.throws(() => fixture.verify(), /license inventory/);
});

test("changed, unlisted and traversal files are rejected", t => {
  const fixture = releaseFixture(t), pin = fixture.reseal();
  fixture.write("bin/colmap", "tampered");
  assert.throws(() => verifyIntegrity(fixture.root, pin), /hash mismatch/);
  const extra = releaseFixture(t), extraPin = extra.reseal();
  extra.write("bin/surprise.dll", "extra");
  assert.throws(() => verifyIntegrity(extra.root, extraPin), /Unverified runtime file/);
  extra.write("SHA256SUMS", `${"0".repeat(64)}  ../secret\n`);
  assert.throws(() => verifyIntegrity(extra.root, fileHash(path.join(extra.root, "SHA256SUMS"))), /Unsafe integrity path/);
});

test("archive listing accepts direct roots and rejects traversal or absolute paths", () => {
  assert.equal(archiveEntriesSafe("bin/\nbin/colmap\nBUILD-INFO.json\n"), true);
  for (const listing of ["", "../escape\n", "/absolute\n", "C:/absolute\n", "bin/../../escape\n"]) assert.equal(archiveEntriesSafe(listing), false);
});

test("macOS runtime permissions make read-only library copies replaceable", { skip: process.platform === "win32" }, t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "ooosplat-colmap-permissions-test-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const library = path.join(root, "lib", "runtime.dylib");
  fs.mkdirSync(path.dirname(library));
  fs.writeFileSync(library, "runtime", { mode: 0o444 });
  fs.chmodSync(library, 0o444);

  normalizeMacosRuntimePermissions(root);

  assert.equal(fs.statSync(library).mode & 0o200, 0o200);
  fs.writeFileSync(library, "replacement");
  assert.equal(fs.readFileSync(library, "utf8"), "replacement");
});

function commitFixture(t, previous = true) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "ooosplat-colmap-commit-test-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 }));
  const destination = path.join(root, "installed"), staged = path.join(root, "transaction", "runtime");
  if (previous) {
    fs.mkdirSync(destination, { recursive: true });
    fs.writeFileSync(path.join(destination, "identity"), "previous");
  }
  fs.mkdirSync(staged, { recursive: true });
  fs.writeFileSync(path.join(staged, "identity"), "candidate");
  return { root, destination, staged, backup: path.join(root, "transaction", "previous-runtime") };
}

test("failed installation verification restores the previous runtime", t => {
  const { destination, staged } = commitFixture(t);
  assert.throws(() => commitColmapRuntime(staged, destination, () => { throw new Error("candidate rejected"); }), /candidate rejected/);
  assert.equal(fs.readFileSync(path.join(destination, "identity"), "utf8"), "previous");
});

test("Windows runtime rename retries temporary sharing/access errors", () => {
  for (const code of ["EPERM", "EACCES", "EBUSY"]) {
    const waits = [], calls = [];
    renameRuntimeDirectory("staged", "installed", {
      platform: "win32",
      wait: milliseconds => waits.push(milliseconds),
      rename: (from, to) => {
        calls.push([from, to]);
        if (calls.length <= 2) throw Object.assign(new Error("temporarily locked"), { code });
      },
    });
    assert.deepEqual(waits, [100, 200]);
    assert.deepEqual(calls, Array.from({ length: 3 }, () => ["staged", "installed"]));
  }
});

test("permanent Windows locks exhaust a finite retry budget and retain the original error", () => {
  const failure = Object.assign(new Error("access denied"), { code: "EPERM" });
  const waits = [];
  let calls = 0;
  assert.throws(() => renameRuntimeDirectory("staged", "installed", {
    platform: "win32", wait: milliseconds => waits.push(milliseconds),
    rename: () => { calls++; throw failure; },
  }), error => error === failure);
  assert.equal(calls, 9);
  assert.equal(waits.reduce((sum, value) => sum + value, 0), 9100);
});

test("other errors and platforms fail immediately without retries", () => {
  for (const [platform, code] of [["win32", "ENOENT"], ["win32", "EXDEV"], ["win32", "ENOTEMPTY"], ["linux", "EPERM"], ["darwin", "EBUSY"]]) {
    const failure = Object.assign(new Error("rename failed"), { code });
    let calls = 0;
    assert.throws(() => renameRuntimeDirectory("staged", "installed", {
      platform, wait: () => assert.fail("Unexpected retry"),
      rename: () => { calls++; throw failure; },
    }), error => error === failure);
    assert.equal(calls, 1);
  }
});

test("Windows publication retries keep one verified installation transaction", t => {
  const { destination, staged, backup } = commitFixture(t);
  const failures = new Set([destination, staged]);
  let verified = 0;
  commitColmapRuntime(staged, destination, installed => {
    verified++;
    assert.equal(fs.readFileSync(path.join(installed, "identity"), "utf8"), "candidate");
  }, (from, to) => renameRuntimeDirectory(from, to, {
    platform: "win32", wait: () => {},
    rename: (source, target) => {
      if (failures.delete(source)) throw Object.assign(new Error("sharing violation"), { code: "EPERM" });
      fs.renameSync(source, target);
    },
  }));
  assert.equal(verified, 1);
  assert.equal(failures.size, 0);
  assert.equal(fs.readFileSync(path.join(backup, "identity"), "utf8"), "previous");
  assert.equal(fs.existsSync(staged), false);
});

test("permanent publication failure restores the previous runtime without verification", t => {
  const { destination, staged, backup } = commitFixture(t);
  const failure = Object.assign(new Error("publication denied"), { code: "EPERM" });
  assert.throws(() => commitColmapRuntime(staged, destination, () => assert.fail("Candidate was not installed"),
    (from, to) => renameRuntimeDirectory(from, to, {
      platform: "win32", wait: () => {},
      rename: (source, target) => {
        if (source === staged) throw failure;
        fs.renameSync(source, target);
      },
    })), error => error === failure);
  assert.equal(fs.readFileSync(path.join(destination, "identity"), "utf8"), "previous");
  assert.equal(fs.readFileSync(path.join(staged, "identity"), "utf8"), "candidate");
  assert.equal(fs.existsSync(backup), false);
});

test("rollback also retries temporary Windows locks", t => {
  const { destination, staged } = commitFixture(t);
  let rejected = false, retries = 0;
  assert.throws(() => commitColmapRuntime(staged, destination, () => {
    rejected = true;
    throw new Error("candidate rejected");
  }, (from, to) => renameRuntimeDirectory(from, to, {
    platform: "win32", wait: () => { retries++; },
    rename: (source, target) => {
      if (rejected) {
        rejected = false;
        throw Object.assign(new Error("sharing violation during rollback"), { code: "EBUSY" });
      }
      fs.renameSync(source, target);
    },
  })), /candidate rejected/);
  assert.equal(retries, 1);
  assert.equal(fs.readFileSync(path.join(destination, "identity"), "utf8"), "previous");
});

test("rollback failure preserves the previous runtime and both error causes", t => {
  const { destination, staged, backup } = commitFixture(t);
  const failure = new Error("candidate rejected"), rollbackFailure = new Error("restore denied");
  assert.throws(() => commitColmapRuntime(staged, destination, () => { throw failure; }, (from, to) => {
    if (from === backup) throw rollbackFailure;
    fs.renameSync(from, to);
  }), error => {
    assert.match(error.message, /candidate rejected.*restore denied.*recover the previous runtime/);
    assert.ok(error.message.includes(backup));
    assert.deepEqual(error.cause.errors, [failure, rollbackFailure]);
    return true;
  });
  assert.equal(fs.readFileSync(path.join(backup, "identity"), "utf8"), "previous");
});

test("Windows installation survives a real temporary file handle lock", { skip: process.platform !== "win32", timeout: 20_000 }, async t => {
  const { destination, staged } = commitFixture(t, false);
  const child = spawn("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", `
    $ErrorActionPreference = 'Stop'
    $stream = [System.IO.File]::Open($env:OOOSPLAT_TEST_LOCK_FILE, 'Open', 'Read', 'Read')
    try {
      [Console]::WriteLine('locked')
      [Console]::Out.Flush()
      [Console]::ReadLine() | Out-Null
      [System.Threading.Thread]::Sleep(500)
    } finally { $stream.Dispose() }
  `], {
    windowsHide: true, timeout: 15_000,
    env: { ...process.env, OOOSPLAT_TEST_LOCK_FILE: path.join(staged, "identity") },
    stdio: ["pipe", "pipe", "pipe"],
  });
  t.after(() => { if (child.exitCode === null) child.kill(); });
  let diagnostics = "";
  child.stderr.on("data", data => { diagnostics += data; });
  const exited = new Promise((resolve, reject) => {
    child.once("error", reject);
    child.once("exit", (code, signal) => resolve({ code, signal }));
  });
  const ready = new Promise(resolve => child.stdout.once("data", data => resolve(String(data))));
  const output = await Promise.race([ready, exited.then(result => { throw new Error(`Lock process exited before readiness: ${JSON.stringify(result)} ${diagnostics}`); })]);
  assert.match(output, /locked/);
  assert.throws(() => fs.renameSync(staged, destination), error => ["EPERM", "EACCES", "EBUSY"].includes(error.code));
  child.stdin.end("release\n");
  let verified = 0;
  commitColmapRuntime(staged, destination, installed => {
    verified++;
    assert.equal(fs.readFileSync(path.join(installed, "identity"), "utf8"), "candidate");
  });
  assert.equal(verified, 1);
  assert.deepEqual(await exited, { code: 0, signal: null }, diagnostics);
});
