import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { workspace, colmapRelease, fileHash, verifyColmap } from "./colmap-runtime.mjs";

export function archiveEntriesSafe(listing) {
  const entries = listing.split(/\r?\n/).filter(Boolean);
  return entries.length > 0 && entries.every(entry => {
    const normalized = entry.replace(/\\/g, "/").replace(/\/$/, "");
    return normalized && !normalized.startsWith("/") && !/^[a-z]:/i.test(normalized)
      && !normalized.split("/").some(part => !part || part === "." || part === "..");
  });
}

// Tauri copies resources more than once while Cargo builds tests and the final
// application. Some macOS runtime libraries are intentionally archived 0444;
// preserving that mode makes the first copy read-only and the next copy fails
// with EACCES. Keep the published bytes and checksums unchanged, but make the
// installed staging tree owner-writable before Tauri consumes it.
export function normalizeMacosRuntimePermissions(root) {
  const visit = directory => {
    for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
      const target = path.join(directory, entry.name);
      if (entry.isDirectory()) {
        fs.chmodSync(target, fs.statSync(target).mode | 0o700);
        visit(target);
      } else if (entry.isFile()) {
        fs.chmodSync(target, fs.statSync(target).mode | 0o200);
      }
    }
  };
  fs.chmodSync(root, fs.statSync(root).mode | 0o700);
  visit(root);
}

function run(command, args, options = {}) {
  const result = spawnSync(command, args, { windowsHide: true, ...options });
  if (result.error || result.status !== 0) throw new Error(`${command} failed: ${result.error?.message ?? result.stderr ?? result.status}`);
  return result;
}

function safeDestination(relative) {
  const root = path.resolve(workspace, "engines");
  const destination = path.resolve(workspace, relative);
  if (!destination.startsWith(`${root}${path.sep}`)) throw new Error("Unsafe runtime destination");
  return destination;
}

// Windows can briefly deny a directory rename after extraction or CLI probes
// while runtime files are still being scanned/closed. Retry only sharing/access
// errors, with a finite budget; never fall back to copying an unverified tree.
const windowsRenameDelays = [100, 200, 400, 800, 1600, 2000, 2000, 2000];
export function renameRuntimeDirectory(from, to, {
  platform = process.platform,
  rename = fs.renameSync,
  wait = milliseconds => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, milliseconds),
} = {}) {
  for (let attempt = 0; ; attempt++) {
    try {
      rename(from, to);
      return;
    } catch (error) {
      if (platform !== "win32" || !["EPERM", "EACCES", "EBUSY"].includes(error.code)
        || attempt >= windowsRenameDelays.length) throw error;
      wait(windowsRenameDelays[attempt]);
    }
  }
}

export function commitColmapRuntime(staged, destination, verify, rename = renameRuntimeDirectory) {
  const temporary = path.dirname(staged);
  const backup = path.join(temporary, "previous-runtime");
  const failed = path.join(temporary, "failed-runtime");
  let installed = false;
  if (fs.existsSync(destination)) rename(destination, backup);
  try {
    rename(staged, destination);
    installed = true;
    verify(destination);
  } catch (error) {
    try {
      if (installed && fs.existsSync(destination)) rename(destination, failed);
      if (fs.existsSync(backup)) rename(backup, destination);
    } catch (rollbackError) {
      throw new Error(`COLMAP installation failed (${error.message}) and rollback failed (${rollbackError.message}); recover the previous runtime from ${backup}`, {
        cause: new AggregateError([error, rollbackError]),
      });
    }
    throw error;
  }
}

export function installColmapRuntime(platform, { localArchive = process.env.OOOSPLAT_COLMAP_ENGINE_ARCHIVE } = {}) {
  const expected = colmapRelease(platform);
  const destination = safeDestination(expected.destination);
  try {
    verifyColmap(destination, platform, expected.integritySha256, { requireRelease: true });
    if (platform === "macos") normalizeMacosRuntimePermissions(destination);
    console.log(`Ready: locked COLMAP ${expected.releaseTag} runtime`);
    return destination;
  } catch { /* Install the reviewed archive; never use PATH or a stale runtime. */ }

  const cache = path.join(workspace, ".cache", "engines", "colmap", platform);
  fs.mkdirSync(cache, { recursive: true });
  const archive = path.join(cache, expected.archiveName);
  if (localArchive) {
    const source = path.resolve(localArchive);
    if (source !== path.resolve(archive)) fs.copyFileSync(source, archive);
  } else if (!fs.existsSync(archive) || fileHash(archive).toLowerCase() !== expected.archiveSha256) {
    const download = `${archive}.download`;
    try {
      run(process.platform === "win32" ? "curl.exe" : "curl", ["--fail", "--location", "--retry", "3", "--connect-timeout", "20", expected.sourceUrl, "--output", download], { stdio: "inherit", timeout: 20 * 60_000 });
      if (fileHash(download).toLowerCase() !== expected.archiveSha256) throw new Error("COLMAP archive SHA-256 mismatch");
      fs.rmSync(archive, { force: true });
      fs.renameSync(download, archive);
    } finally {
      if (fs.existsSync(download)) fs.rmSync(download, { force: true });
    }
  }
  if (fileHash(archive).toLowerCase() !== expected.archiveSha256) throw new Error("COLMAP archive SHA-256 mismatch");
  const listing = run("tar", ["-tf", archive], { encoding: "utf8", timeout: 2 * 60_000 }).stdout;
  if (!archiveEntriesSafe(listing)) throw new Error("Unsafe or empty COLMAP archive layout");

  const temporary = fs.mkdtempSync(path.join(cache, "install-"));
  const staged = path.join(temporary, "runtime");
  let committed = false;
  try {
    fs.mkdirSync(staged);
    run("tar", ["-xf", archive, "-C", staged], { stdio: "inherit", timeout: 10 * 60_000 });
    verifyColmap(staged, platform, expected.integritySha256, { requireRelease: true });
    if (platform === "macos") normalizeMacosRuntimePermissions(staged);
    const readme = path.join(destination, "README.md");
    if (fs.existsSync(readme)) fs.copyFileSync(readme, path.join(staged, "README.md"));
    fs.mkdirSync(path.dirname(destination), { recursive: true });
    commitColmapRuntime(staged, destination, installedRoot => verifyColmap(installedRoot, platform, expected.integritySha256, { requireRelease: true }));
    committed = true;
    console.log(`Installed verified ${expected.releaseTag} into ${expected.destination}`);
    return destination;
  } finally {
    // A failed rollback must not let cleanup delete the only previous runtime.
    if (committed || !fs.existsSync(path.join(temporary, "previous-runtime"))) {
      fs.rmSync(temporary, { recursive: true, force: true });
    } else {
      console.error(`COLMAP rollback incomplete; installation files retained in ${temporary}`);
    }
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  installColmapRuntime(process.argv[2]);
}
