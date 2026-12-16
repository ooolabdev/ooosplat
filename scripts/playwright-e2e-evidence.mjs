import { createHash } from 'node:crypto';
import { createReadStream } from 'node:fs';
import { lstat, mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { isDeepStrictEqual } from 'node:util';

// Never serialize filesystem errors, paths or environment values into reports.
async function identity(file) {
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
    for await (const chunk of createReadStream(file)) hash.update(chunk);
    const end = await stat();
    if (['dev', 'ino', 'size', 'mtimeNs', 'ctimeNs'].some(key => start[key] !== end[key])) {
      return { status: 'changed-during-read' };
    }
    return { status: 'present', sha256: hash.digest('hex'), size: Number(end.size), mtimeNs: String(end.mtimeNs) };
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
    const files = {
      gui: await identity(path.join(debug, 'ooo-splat-e2e.exe')),
      cli: await identity(path.join(debug, 'splatstudio-e2e.exe')),
      cargoLock: await identity(path.join(root, 'src-tauri/Cargo.lock')),
      packageLock: await identity(path.join(root, 'package-lock.json')),
      manifest: valid
        ? await identity(path.join(bundle ?? path.join(root, 'engines'), 'inference/bundle/resources.json'))
        : { status: 'invalid-declaration' },
    };
    const failures = Object.keys(files).filter(key => {
      const file = files[key];
      if (before && !isDeepStrictEqual(file, before[key])) return true;
      if (key === 'manifest' && optional && file.status === 'missing') return false;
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
