import { createHash, randomUUID } from 'node:crypto';
import { createReadStream } from 'node:fs';
import { lstat, mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { isDeepStrictEqual } from 'node:util';
import { e2eBinaries } from './desktop-binaries.mjs';

export function newReportRunId() {
  return new Date().toISOString().replace(/[^0-9]/g, '') + '-' + randomUUID();
}

// Never serialize filesystem errors, paths or environment values into reports.
async function identity(file, { capture, embedded } = {}) {
  const stat = () => lstat(file, { bigint: true });
  let start;
  try {
    start = await stat();
  } catch (error) {
    return { status: error.code === 'ENOENT' ? 'missing' : 'unreadable' };
  }
  if (!start.isFile()) return { status: 'unreadable' };
  if (start.size === 0n) return { status: 'empty' };
  try {
    const hash = createHash('sha256');
    let overlap;
    let found = false;
    for await (const chunk of createReadStream(file)) {
      hash.update(chunk);
      capture?.push(chunk);
      // Check the exact include_bytes! payload even across stream boundaries.
      // Never buffer an entire debug executable or write its contents to JSON.
      if (embedded && !found) {
        const window = overlap ? Buffer.concat([overlap, chunk]) : chunk;
        found = window.includes(embedded.bytes);
        overlap = window.subarray(Math.max(0, window.length - embedded.bytes.length + 1));
      }
    }
    const end = await stat();
    if (['dev', 'ino', 'size', 'mtimeNs', 'ctimeNs'].some(key => start[key] !== end[key])) {
      return { status: 'changed-during-read' };
    }
    return {
      status: 'present', sha256: hash.digest('hex'), size: Number(end.size), mtimeNs: String(end.mtimeNs),
      ...(embedded && { embeddedManifestSha256: found ? embedded.sha256 : null }),
    };
  } catch {
    return { status: 'unreadable' };
  }
}

// Preserve the primary failure even if shutdown or the final evidence check fails too.
export async function runAndFinish(run, finish) {
  const errors = [];
  try { await run(); } catch (error) { errors.push(error); }
  try { await finish(errors.length === 0); } catch (error) { errors.push(error); }
  if (errors.length === 1) throw errors[0];
  if (errors.length) throw new AggregateError(errors, 'E2E run and finalization both failed');
}

// Consume the runner's snapshots, including its actual CARGO_TARGET_DIR.
// Re-hashing a hard-coded target/debug path here could certify a stale build.
export async function readBuildEvidence(directory, runId) {
  const read = async phase => JSON.parse(await readFile(path.join(directory, 'build-' + phase + '.json'), 'utf8'));
  const before = await read('before');
  const after = await read('after');
  const { files } = after;
  const roles = Object.keys(e2eBinaries);
  const digest = key => files[key]?.status === 'present' && /^[a-f0-9]{64}$/.test(files[key].sha256);
  if (before.runId !== runId || after.runId !== runId || before.phase !== 'before' || after.phase !== 'after'
      || !isDeepStrictEqual(before.failures, []) || !isDeepStrictEqual(after.failures, [])
      || !isDeepStrictEqual(before.files, files) || before.manifestSource !== after.manifestSource
      || ![...roles, 'cargoLock', 'packageLock'].every(digest)
      || !(files.manifest?.status === 'missing' && after.manifestSource === 'default'
        || digest('manifest') && roles.every(key => files[key].embeddedManifestSha256 === files.manifest.sha256))) {
    throw new Error('Inconsistent native build evidence');
  }
  return {
    runPassed: after.runPassed === true,
    binariesSha256: Object.fromEntries(roles.map(key => [key, files[key].sha256])),
    manifestSha256: files.manifest.sha256 ?? null,
  };
}

export function matchesCaseManifest(cases, outcomes, config) {
  const keys = list => list.map(({ file, line, title }) => JSON.stringify([file, line, title])).sort();
  return config.workers === 1 && config.projects.length === 1
    && config.projects[0].retries === 0 && config.projects[0].repeatEach === 1
    && cases.length > 0 && isDeepStrictEqual(keys(cases), keys(outcomes))
    && outcomes.every(({ status, expectedStatus, attempts }) => status === 'expected' && expectedStatus === 'passed'
      && attempts.length === 1 && attempts[0].status === 'passed');
}

export async function withBuildEvidence(root, runId, env, run) {
  if (!/^[a-zA-Z0-9-]+$/.test(runId)) throw new Error('Invalid E2E report identity');
  const artifacts = path.join(root, '.cache/e2e/artifacts');
  const directory = path.join(artifacts, runId);
  try {
    await mkdir(artifacts, { recursive: true });
    await mkdir(directory);
  } catch {
    throw new Error('Could not reserve a fresh E2E report directory');
  }

  // Match tests/e2e/fixtures/native.ts and the manifest embedded by build.rs.
  const debug = path.resolve(root, env.CARGO_TARGET_DIR || 'src-tauri/target', 'debug');
  const bundle = env.OOOSPLAT_E2E_BUNDLED_ENGINES_ROOT;
  const expected = env.OOOSPLAT_E2E_BUNDLED_MANIFEST_SHA256;
  const explicit = bundle !== undefined || expected !== undefined;
  const valid = !explicit || (bundle && path.isAbsolute(bundle)
    && (process.platform !== 'win32' || /^[A-Za-z]:[\\/]/.test(bundle)) && /^[a-f0-9]{64}$/.test(expected));
  const optional = !explicit && env.OOOSPLAT_E2E_REQUIRE_BUNDLE !== '1';
  async function snapshot(phase, before, runPassed) {
    const chunks = [];
    const manifest = valid
      ? await identity(path.join(bundle ?? path.join(root, 'engines'), 'inference/bundle/resources.json'), { capture: chunks })
      : { status: 'invalid-declaration' };
    const embedded = manifest.status === 'present' ? { bytes: Buffer.concat(chunks), sha256: manifest.sha256 } : undefined;
    const binaries = {};
    for (const [role, name] of Object.entries(e2eBinaries)) {
      binaries[role] = await identity(path.join(debug, name + '.exe'), { embedded });
    }
    const files = {
      ...binaries,
      cargoLock: await identity(path.join(root, 'src-tauri/Cargo.lock')),
      packageLock: await identity(path.join(root, 'package-lock.json')),
      manifest,
    };
    const failures = Object.keys(files).filter(key => {
      const file = files[key];
      if (before && !isDeepStrictEqual(file, before[key])) return true;
      if (key === 'manifest' && optional && file.status === 'missing') return false;
      if (embedded && Object.hasOwn(binaries, key) && file.embeddedManifestSha256 !== manifest.sha256) return true;
      return file.status !== 'present' || (key === 'manifest' && explicit && file.sha256 !== expected);
    });
    const evidence = {
      runId, phase, capturedAt: new Date().toISOString(), runPassed,
      manifestSource: explicit ? 'explicit' : 'default', files, failures,
    };
    try {
      await writeFile(path.join(directory, 'build-' + phase + '.json'), JSON.stringify(evidence, null, 2), { flag: 'wx' });
    } catch {
      throw new Error('Could not save E2E ' + phase + ' evidence');
    }
    if (failures.length) throw new Error('E2E build identity check failed (' + phase + '): ' + failures.join(', '));
    return files;
  }

  const before = await snapshot('before');
  await runAndFinish(run, passed => snapshot('after', before, passed));
}
