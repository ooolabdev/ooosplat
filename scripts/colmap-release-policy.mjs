import { isDeepStrictEqual } from "node:util";

// These checks describe a release. Admission to setup also requires the
// independently reviewed lock digest in colmap-runtime.mjs.
const targets = {
  windows: { architecture: "x64", destination: "engines/colmap", suffix: "zip" },
  // Retain the reviewed control archives independently of the runtime.3 reports.
  linux: {
    architecture: "x64", destination: "engines/linux/colmap", suffix: "tar.xz",
    openmp: "libgomp", blas: "OpenBLAS", symbolCheck: "static-openblas",
    runtime2Sha256: "3a4f3c3196e0884d4051e04230407a35765de106eb8c95d18bad8f6662b630e5",
  },
  macos: {
    architecture: "arm64", destination: "engines/macos/arm64/colmap", suffix: "tar.xz",
    openmp: "libomp", blas: "Accelerate", symbolCheck: "weak-threading-accelerate",
    runtime2Sha256: "b8941b0573d4f00e0523dedc92ab5b93759d92266b65918d8ea5bdbbb3b075e7",
  },
};

export function assertHashPin(hash, label) {
  if (typeof hash !== "string" || !/^[a-f0-9]{64}$/i.test(hash) || /^0+$/.test(hash)) throw new Error(`${label} is not hash-locked`);
}

function checkPatch(platform, patch, commit) {
  const id = `colmap-4.2.1-${platform}-vocab-index-${platform === "windows" ? "v4" : "v1"}`;
  const filename = platform === "windows" ? id : "colmap-4.2.1-unix-vocab-index-v1";
  if (patch?.id !== id || patch.target !== "colmap/source" || patch.upstreamCommit !== commit
    || patch.patch !== `patches/${filename}.patch` || patch.file !== "src/colmap/retrieval/visual_index.cc"
    || !isDeepStrictEqual(patch.platforms, [platform]) || !isDeepStrictEqual(patch.requiredChecks, ["vocab-index-parity"])
    || patch.beforeSha256 === patch.afterSha256) throw new Error(`${platform} COLMAP source patch mismatch`);
  for (const key of ["patchSha256", "beforeSha256", "afterSha256", "stagedTreeSha256", "versionSha256"]) {
    assertHashPin(patch[key], `${platform} patch ${key}`);
  }
}

export function checkPlatformLock(platform, lock) {
  if (!Object.hasOwn(targets, platform)) throw new Error(`Unsupported COLMAP runtime platform: ${platform}`);
  const target = targets[platform];
  const expected = lock.platforms?.[platform];
  const run = /-run([1-9]\d*)-attempt([1-9]\d*)\.(?:zip|tar\.xz)$/.exec(expected?.archiveName);
  if (!run || lock.schemaVersion !== 2 || lock.repository !== "ooolabdev/ooosplat-colmap" || lock.colmapVersion !== "4.2.1"
    || typeof expected.scriptCommit !== "string" || !/^[a-f0-9]{40}$/.test(expected.scriptCommit)
    || expected.architecture !== target.architecture || expected.destination !== target.destination
    || expected.cuda !== (platform !== "macos") || expected.caspar !== expected.cuda
    || !(expected.runtimeRevision === 3 || (platform !== "windows" && expected.runtimeRevision === 2))) {
    throw new Error(`Unexpected ${platform} COLMAP runtime identity`);
  }
  const [, runId, runAttempt] = run;
  const tag = `colmap-${lock.colmapVersion}-runtime.${expected.runtimeRevision}`;
  const name = `${tag}-${platform}-${target.architecture}-${expected.scriptCommit.slice(0, 8)}-run${runId}-attempt${runAttempt}.${target.suffix}`;
  if (expected.releaseTag !== tag || expected.archiveName !== name
    || expected.sourceUrl !== `https://github.com/${lock.repository}/releases/download/${tag}/${name}`) {
    throw new Error(`Unexpected ${platform} COLMAP runtime identity`);
  }
  for (const key of ["archiveSha256", "integritySha256", "buildInfoSha256"]) assertHashPin(expected[key], `${platform} COLMAP ${key}`);
  if (expected.runtimeRevision === 3) {
    assertHashPin(expected.vocabIndex?.indexSha256, `${platform} CPU index`);
    assertHashPin(expected.vocabIndex?.candidatesSha256, `${platform} CPU candidates`);
    if (platform === "windows") {
      assertHashPin(expected.openBlasSha256, "Windows OpenBLAS");
    } else {
      const native = expected.vocabBuild;
      if (native?.platform !== platform || native.faissVersion !== "1.14.1" || native.openmp !== target.openmp || native.blas !== target.blas) {
        throw new Error(`Unexpected ${platform} COLMAP vocabulary build`);
      }
      assertHashPin(native.executableSha256, `${platform} vocabulary executable`);
    }
  }
  return { runId, runAttempt, scriptCommit: expected.scriptCommit };
}

export function checkUnifiedColmapLock(lock) {
  if (Object.keys(lock.platforms ?? {}).length !== 3 || !Object.keys(targets).every(platform => lock.platforms[platform]?.runtimeRevision === 3)) {
    throw new Error("Expected exactly three COLMAP runtime.3 platforms");
  }
  const build = checkPlatformLock("windows", lock);
  for (const platform of Object.keys(targets)) {
    const identity = checkPlatformLock(platform, lock);
    const expected = lock.platforms[platform];
    if (!isDeepStrictEqual(identity, build)) {
      throw new Error("All three COLMAP runtime.3 assets must come from the same build and attempt");
    }
    checkPatch(platform, expected.sourcePatch, lock.sourceCommit);
    assertHashPin(expected.manifestSha256, `${platform} release manifest`);
  }
  if (lock.platforms.linux.sourcePatch.patchSha256 !== lock.platforms.macos.sourcePatch.patchSha256) {
    throw new Error("Linux and macOS must use the same COLMAP Unix source patch");
  }
  assertHashPin(lock.resolvedProfileSha256, "COLMAP resolved profile");
  assertHashPin(lock.toolchainLockSha256, "COLMAP toolchain lock");
}

export function checkUnixBuild(platform, expected, build, executableSha256) {
  const target = targets[platform];
  if (build?.symbolCheck !== target.symbolCheck || build.runtime2?.sha256 !== target.runtime2Sha256
    || executableSha256 !== expected.vocabBuild.executableSha256
    || !Object.entries(expected.vocabBuild).every(([key, value]) => isDeepStrictEqual(build[key], value))) {
    throw new Error(`${platform} COLMAP vocabulary build or executable mismatch`);
  }
  for (const key of ["faissIndexIVFSha256", "visualCompileSha256", "faissCompileSha256", "linkSha256", "archiveSha256"]) {
    assertHashPin(build[key], `${platform} vocabulary build ${key}`);
  }
}

// Shared by the archived BUILD-INFO and the separate extraction manifest.
export function checkReleaseIdentity(platform, lock, record) {
  const { runId, runAttempt, scriptCommit } = checkPlatformLock(platform, lock);
  const expected = lock.platforms[platform];
  if (record.platform !== platform || record.architecture !== expected.architecture) throw new Error("Runtime platform/architecture mismatch");
  if (record.schemaVersion !== 1 || record.repository !== lock.repository || record.sourceCommit !== lock.sourceCommit
    || record.scriptCommit !== scriptCommit || record.runId !== runId || record.runAttempt !== runAttempt
    || record.runtimeRevision !== expected.runtimeRevision || record.profileId !== `${lock.colmapVersion}-runtime.${expected.runtimeRevision}`
    || record.compatibilityAdapter !== "colmap_4_2") throw new Error("COLMAP release identity mismatch");
  if (expected.runtimeRevision !== 3) return;
  if (record.sourceRepository !== "https://github.com/colmap/colmap.git"
    || (lock.resolvedProfileSha256 && (record.resolvedProfileSha256 !== lock.resolvedProfileSha256
      || record.toolchainLockSha256 !== lock.toolchainLockSha256))) throw new Error("COLMAP resolved profile identity mismatch");
  checkPatch(platform, record.sourcePatch, lock.sourceCommit);
  // The Windows #33 lock predates the full sourcePatch record.
  const matches = lock.resolvedProfileSha256 ? isDeepStrictEqual(record.sourcePatch, expected.sourcePatch)
    : expected.sourcePatch && Object.entries(expected.sourcePatch).every(([key, value]) => isDeepStrictEqual(record.sourcePatch[key], value));
  if (!matches) {
    throw new Error(`${platform} COLMAP vocabulary index patch mismatch`);
  }
}

export function checkCpuValidation(platform, expected, report) {
  if (report?.passed !== true || !Array.isArray(report.checks) || !report.checks.includes("xmp-rational-focal-length")
    || report.xmpFocalLength?.passed !== true
    || !["binary-exif-jpeg", "rational", "zero-denominator", "explicit-precedence"].every(name =>
      report.xmpFocalLength.cases?.some(test => test.name === name && test.passed === true))) {
    throw new Error("COLMAP runtime lacks verified native XMP focal support");
  }
  if (expected.runtimeRevision !== 3) return;
  const windows = platform === "windows";
  if (windows && (!report.checks.includes("openblas-workspace-locking") || !isDeepStrictEqual(report.vocabOpenBLAS, {
    config: "OpenBLAS 0.3.33 NO_LAPACK NO_LAPACKE NO_AFFINITY USE_LOCKING generic SINGLE_THREADED",
    core: "generic", parallel: 0, threads: 1, sha256: expected.openBlasSha256,
  }))) throw new Error("Windows COLMAP requires the verified single-threaded OpenBLAS with workspace locking");
  const parity = report.vocabIndex;
  const target = parity?.["-1"]?.autoBudget?.target;
  const modes = windows ? ["1", "2", "-1"] : ["1", "2", "-1", "reference", "runtime2"];
  if (report.environment?.cudaVisibleDevices !== "-1" || report.environment.developmentSearchPathsRemoved !== true
    || typeof report.environment.testedSystem !== "string" || !report.environment.testedSystem.trim()
    || !report.checks.includes("vocab-index-parity") || (!windows && !report.checks.includes("vocab-native-parity"))
    || !Number.isInteger(target) || target < 1 || target > 12
    || !modes.every(mode => parity[mode]?.indexSha256 === expected.vocabIndex.indexSha256
      && parity[mode].candidatesSha256 === expected.vocabIndex.candidatesSha256)) {
    throw new Error(`${platform} COLMAP CPU vocabulary index or candidate parity mismatch`);
  }
  if (!windows) {
    const native = report.vocabNative;
    const workers = native?.workers?.["2"];
    // The explicit two-thread trial must have observed a real parallel frame.
    // Each sample records the actual worker team, IVF slices and descriptor rows.
    if (native?.runtime2Sha256 !== targets[platform].runtime2Sha256 || native.executableSha256 !== expected.vocabBuild.executableSha256
      || !Array.isArray(workers) || !workers.some(sample => Array.isArray(sample) && sample.length === 3
        && sample[0] === 2 && sample[1] === 2 && Number.isInteger(sample[2]) && sample[2] >= 2)) {
      throw new Error(`${platform} COLMAP native vocabulary parity evidence mismatch`);
    }
  }
}
