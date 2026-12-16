import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { workspace, buildLock, runtimeLock, assertHashPin, colmapRelease, filesUnder, fileHash, sha256 } from "./colmap-runtime.mjs";
import { checkCpuValidation, checkReleaseIdentity, checkUnifiedColmapLock } from "./colmap-release-policy.mjs";

// The fork publishes <stem>.manifest.json beside <stem>.zip or <stem>.tar.xz.
// Compare the original bytes of both artifacts with the application lock.
export function checkColmapArtifacts(directory, lock) {
  checkUnifiedColmapLock(lock);
  const manifests = filesUnder(directory).filter(file => file.endsWith(".manifest.json"));
  if (manifests.length !== 3) throw new Error("Expected exactly three COLMAP release manifests");
  for (const [platform, expected] of Object.entries(lock.platforms)) {
    const name = expected.archiveName.replace(/\.(?:zip|tar\.xz)$/, ".manifest.json");
    const file = manifests.find(candidate => path.basename(candidate) === name);
    if (!file) throw new Error(`Missing COLMAP release manifest: ${name}`);
    const bytes = fs.readFileSync(file);
    if (sha256(bytes) !== expected.manifestSha256) throw new Error(`${platform} COLMAP release manifest hash mismatch`);
    const manifest = JSON.parse(bytes);
    checkReleaseIdentity(platform, lock, manifest);
    if (manifest.verified !== true || manifest.version !== lock.colmapVersion || manifest.archive !== expected.archiveName
      || manifest.sha256 !== expected.archiveSha256 || manifest.buildInfoSha256 !== expected.buildInfoSha256) {
      throw new Error(`${platform} COLMAP release manifest differs from the runtime lock`);
    }
    checkCpuValidation(platform, expected, manifest.validation);
    const archive = path.join(path.dirname(file), expected.archiveName);
    if (fs.statSync(archive).size !== manifest.compressedBytes || fileHash(archive) !== expected.archiveSha256) {
      throw new Error(`${platform} COLMAP release archive mismatch`);
    }
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [directory, ...extra] = process.argv.slice(2);
  if (extra.length) throw new Error("Usage: node scripts/verify-colmap-lock.mjs [release-directory]");
  assertHashPin(buildLock.sourceSha256, "COLMAP source");
  if (buildLock.cudaVersion !== runtimeLock.cudaRelease || JSON.stringify(buildLock.cudaArchitectures) !== JSON.stringify(runtimeLock.gpuArchitectures)) throw new Error("Builder and runtime CUDA policies differ");
  assertHashPin(runtimeLock.openImageIOPatchSha256, "OpenImageIO focal fix");

  const manifests = ["manifest.json", "manifest.linux.json", "manifest.macos.json"].map(name => JSON.parse(fs.readFileSync(path.join(workspace, "engines", name), "utf8")));
  const releases = [];
  for (const [index, platform] of ["windows", "linux", "macos"].entries()) {
    const expected = colmapRelease(platform, manifests[index]);
    releases.push(`${platform} ${expected.releaseTag}`);
  }
  if (manifests[1].systemEngines.includes("colmap")) throw new Error("Linux system COLMAP is forbidden");
  for (const entry of [manifests[0].engines.find(engine => engine.name === "COLMAP"), manifests[1].colmap]) {
    const cuda = entry.cudaCompatibility;
    if (cuda.toolkitVersion !== runtimeLock.cudaRelease || cuda.architecturePolicy !== runtimeLock.gpuArchitectures.join(";")
      || cuda.minimumComputeCapability !== buildLock.minimumComputeCapability
      || (cuda.minimumDriver ?? cuda.minimumWindowsDriver) !== buildLock.minimumDriver) throw new Error("Platform CUDA lock differs");
  }
  if (directory !== undefined) checkColmapArtifacts(path.resolve(directory), runtimeLock);
  console.log(`Verified source builder and COLMAP runtime locks (${releases.join(", ")}).`);
}
