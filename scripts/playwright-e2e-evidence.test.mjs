import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, mkdtemp, readFile, readdir, rename, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test, { afterEach } from 'node:test';
import { cargoBinArgs, desktopBinaries, e2eBinaries } from './desktop-binaries.mjs';
import { matchesCaseManifest, newReportRunId, readBuildEvidence, runAndFinish, withBuildEvidence } from './playwright-e2e-evidence.mjs';

const sha = bytes => createHash('sha256').update(bytes).digest('hex');
const bundleKey = 'OOOSPLAT_E2E_BUNDLED_ENGINES_ROOT';
const digestKey = 'OOOSPLAT_E2E_BUNDLED_MANIFEST_SHA256';
const manifest = '{"bundled":true}';
const roles = ['gui', 'cli', 'legacyCli'];
const roots = [];
afterEach(async () => {
  for (const root of roots.splice(0)) await rm(root, { recursive: true, force: true });
});

async function fixture(target = 'default', pack = 'none') {
  const root = await mkdtemp(path.join(tmpdir(), 'e2e-identity-'));
  roots.push(root);
  const env = { PRIVATE_TOKEN: 'secret-value' };
  if (target === 'relative') env.CARGO_TARGET_DIR = 'private-target';
  if (target === 'absolute') env.CARGO_TARGET_DIR = path.join(root, 'private-target');
  const debug = path.join(root, target === 'default' ? 'src-tauri/target' : 'private-target', 'debug');
  const engines = path.join(root, pack === 'explicit' ? 'private-bundle' : 'engines');
  if (pack === 'explicit') {
    env[bundleKey] = engines;
    env[digestKey] = sha(manifest);
  }
  const files = {
    gui: path.join(debug, 'ooo-splat-e2e.exe'), cli: path.join(debug, 'ooosplat-e2e.exe'),
    legacyCli: path.join(debug, 'splatstudio-e2e.exe'),
    cargoLock: path.join(root, 'src-tauri/Cargo.lock'), packageLock: path.join(root, 'package-lock.json'),
    manifest: path.join(engines, 'inference/bundle/resources.json'),
  };
  for (const [key, file] of Object.entries(files)) {
    if (key === 'manifest' && pack === 'none') continue;
    await mkdir(path.dirname(file), { recursive: true });
    const payload = roles.includes(key) && pack !== 'none' ? key + manifest : key;
    await writeFile(file, key === 'manifest' ? manifest : payload);
  }
  const directory = path.join(root, '.cache/e2e/artifacts/synthetic-1');
  const run = work => withBuildEvidence(root, 'synthetic-1', env, work);
  const read = async phase => {
    const text = await readFile(path.join(directory, 'build-' + phase + '.json'), 'utf8');
    assert.doesNotMatch(text, /e2e-identity-|secret-value|PRIVATE_TOKEN|private-target|private-bundle|private-error/);
    return JSON.parse(text);
  };
  return { env, files, directory, run, read };
}

test('Cargo builds the desktop and both CLI names separately for ordinary and native tests', () => {
  assert.deepEqual(cargoBinArgs(desktopBinaries), ['--bin', 'ooo-splat', '--bin', 'ooosplat', '--bin', 'splatstudio']);
  assert.deepEqual(cargoBinArgs(e2eBinaries), ['--bin', 'ooo-splat-e2e', '--bin', 'ooosplat-e2e', '--bin', 'splatstudio-e2e']);
});

test('concurrent rounds receive distinct report identities', () => {
  const ids = Array.from({ length: 10 }, () => newReportRunId());
  assert.equal(new Set(ids).size, ids.length);
  for (const id of ids) assert.match(id, /^[0-9]{17}-[0-9a-f-]{36}$/);
});

test('no-engine CI records all three binaries and locks outside Playwright output and refuses reuse', async () => {
  const f = await fixture();
  let before;
  await f.run(async () => {
    before = await f.read('before');
    assert.equal(before.runId, 'synthetic-1');
    assert.deepEqual(before.files.manifest, { status: 'missing' });
    for (const key of [...roles, 'cargoLock', 'packageLock']) {
      assert.equal(before.files[key].sha256, sha(key));
      assert.equal(before.files[key].size, key.length);
      assert.match(before.files[key].mtimeNs, /^\d+$/);
    }
  });
  const after = await f.read('after');
  assert.deepEqual(after.files, before.files);
  assert.deepEqual(after.failures, []);
  assert.equal(after.runPassed, true);
  assert.deepEqual((await readdir(f.directory)).sort(), ['build-after.json', 'build-before.json']);
  await assert.rejects(f.run(assert.fail), /fresh E2E report/);
  assert.deepEqual(await f.read('before'), before);
});

test('relative and absolute Cargo targets use the actual rebuilt files and selected manifest', async () => {
  for (const [target, pack] of [['relative', 'default'], ['absolute', 'explicit']]) {
    const f = await fixture(target, pack);
    const relinked = Buffer.concat([Buffer.alloc(65530, 42), Buffer.from(manifest + 'relinked')]);
    await writeFile(f.files.gui, relinked);
    await f.run(async () => {});
    const after = await f.read('after');
    assert.equal(after.files.gui.sha256, sha(relinked));
    for (const role of roles) assert.equal(after.files[role].embeddedManifestSha256, sha(manifest));
    assert.equal(after.manifestSource, pack);
    assert.equal(after.files.manifest.sha256, sha(manifest));
  }
});

test('a missing target or stale embedded manifest stops launch for each of the three roles', async () => {
  for (const role of roles) {
    const missing = await fixture();
    await rename(missing.files[role], missing.files[role] + '.moved');
    await assert.rejects(missing.run(assert.fail), /before/);
    assert.deepEqual((await missing.read('before')).failures, [role]);
    const stale = await fixture('absolute', 'explicit');
    await writeFile(stale.files[role], role + '{"bundled":null}');
    await assert.rejects(stale.run(assert.fail), /before/);
    const before = await stale.read('before');
    assert.deepEqual(before.failures, [role]);
    assert.equal(before.files[role].embeddedManifestSha256, null);
  }
});

test('lifecycle evidence uses the assigned report and rejects old two-binary or inconsistent snapshots', async () => {
  for (const pack of ['none', 'explicit']) {
    const f = await fixture('absolute', pack);
    await f.run(async () => {});
    const after = await f.read('after');
    const summary = await readBuildEvidence(f.directory, after.runId);
    assert.equal(summary.runPassed, true);
    assert.equal(summary.manifestSha256, pack === 'none' ? null : sha(manifest));
    assert.deepEqual(summary.binariesSha256, Object.fromEntries(roles.map(key => [key, after.files[key].sha256])));
    await assert.rejects(readBuildEvidence(f.directory, 'another-run'), /Inconsistent/);
    for (const phase of ['after', 'before']) {
      const snapshot = await f.read(phase);
      delete snapshot.files.legacyCli;
      await writeFile(path.join(f.directory, 'build-' + phase + '.json'), JSON.stringify(snapshot));
      await assert.rejects(readBuildEvidence(f.directory, after.runId), /Inconsistent/);
    }
  }
});

test('the full native run must match every discovered case exactly once without skips or retries', () => {
  const config = { workers: 1, projects: [{ retries: 0, repeatEach: 1 }] };
  const cases = ['closed client', 'connected'].map((title, line) => ({ file: 'entry.spec.ts', line, title }));
  const passed = cases.map(item => ({ ...item, status: 'expected', expectedStatus: 'passed', attempts: [{ status: 'passed' }] }));
  assert.equal(matchesCaseManifest(cases, passed.toReversed(), config), true);
  assert.equal(matchesCaseManifest([], [], config), false);
  assert.equal(matchesCaseManifest(cases, [passed[0], passed[0]], config), false);
  for (const change of [{ workers: 2 }, { projects: [{ retries: 1, repeatEach: 1 }] }, { projects: [{ retries: 0, repeatEach: 2 }] }]) {
    assert.equal(matchesCaseManifest(cases, passed, { ...config, ...change }), false);
  }
  for (const change of [{ line: 17 }, { title: 'other' }, { status: 'skipped' }, { expectedStatus: 'failed' },
    { attempts: [] }, { attempts: [{ status: 'interrupted' }] }, { attempts: [{ status: 'failed' }, { status: 'passed' }] }]) {
    assert.equal(matchesCaseManifest(cases, [passed[0], { ...passed[1], ...change }], config), false);
  }
});

test('incomplete declarations, bad digests and missing required bundles stop before launch', async () => {
  for (const change of ['rootOnly', 'shaOnly', 'relative', 'mismatch', 'missing', 'required']) {
    const f = await fixture('default', change === 'required' ? 'none' : 'explicit');
    if (change === 'rootOnly') delete f.env[digestKey];
    if (change === 'shaOnly') delete f.env[bundleKey];
    if (change === 'relative') f.env[bundleKey] = 'private-bundle';
    if (change === 'mismatch') f.env[digestKey] = '0'.repeat(64);
    if (change === 'missing') await rename(f.files.manifest, f.files.manifest + '.moved');
    if (change === 'required') f.env.OOOSPLAT_E2E_REQUIRE_BUNDLE = '1';
    await assert.rejects(f.run(assert.fail), /before.*manifest/);
    assert.deepEqual((await f.read('before')).failures, ['manifest']);
  }
});

test('empty executables, locks and present manifests are invalid even in optional mode', async () => {
  for (const key of [...roles, 'cargoLock', 'packageLock', 'manifest']) {
    const f = await fixture('default', 'default');
    await writeFile(f.files[key], '');
    await assert.rejects(f.run(assert.fail), /before/);
    const before = await f.read('before');
    assert.deepEqual(before.failures, [key]);
    assert.equal(before.files[key].status, 'empty');
  }
});

test('post-run evidence rejects a missing file and same-size edits to binaries, locks or bundle', async () => {
  const f = await fixture('relative', 'default');
  await assert.rejects(f.run(async () => {
    await rename(f.files.gui, f.files.gui + '.moved');
    for (const key of ['cli', 'legacyCli', 'cargoLock', 'packageLock', 'manifest']) {
      const old = await readFile(f.files[key]);
      await writeFile(f.files[key], Buffer.alloc(old.length, 42));
    }
  }), /after/);
  const after = await f.read('after');
  assert.equal(after.files.gui.status, 'missing');
  assert.deepEqual(after.failures, Object.keys(f.files));
});

test('startup or test failures still produce evidence and survive a second failure', async () => {
  const primary = new Error('private-error');
  const startup = await fixture();
  await assert.rejects(startup.run(() => { throw primary; }), error => error === primary);
  assert.equal((await startup.read('after')).runPassed, false);
  const changed = await fixture();
  await assert.rejects(changed.run(async () => {
    await writeFile(changed.files.cli, 'changed');
    throw primary;
  }), error => error instanceof AggregateError && error.errors[0] === primary && /after.*cli/.test(error.errors[1].message));
  assert.deepEqual((await changed.read('after')).failures, ['cli']);
  const shutdown = new Error('shutdown');
  await assert.rejects(runAndFinish(() => { throw primary; }, () => { throw shutdown; }),
    error => error.errors[0] === primary && error.errors[1] === shutdown);
});
