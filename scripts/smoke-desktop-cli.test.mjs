import assert from 'node:assert/strict';
import { mkdir, mkdtemp, rename, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { checkDesktopCli, cleanEnvironment, installedBinaries } from './smoke-desktop-cli.mjs';

async function temporary(t) {
  const dir = await mkdtemp(path.join(tmpdir(), 'desktop-cli-'));
  t.after(() => rm(dir, { recursive: true, force: true }));
  return dir;
}

test('package discovery requires both CLI names beside the desktop and excludes test executables', async t => {
  const directory = await temporary(t);
  const file = name => path.join(directory, name + (process.platform === 'win32' ? '.exe' : ''));
  const expected = { gui: file('ooo-splat'), cli: file('ooosplat'), legacyCli: file('splatstudio') };
  for (const name of Object.values(expected)) await writeFile(name, 'fixture', { mode: 0o755 });
  assert.deepEqual(await installedBinaries(directory, true), expected);
  for (const name of Object.values(expected)) {
    await rename(name, name + '.missing');
    await assert.rejects(installedBinaries(directory, true), { code: 'ENOENT' });
    await rename(name + '.missing', name);
  }
  for (const name of ['ooo-splat-e2e', 'ooosplat-e2e', 'splatstudio-e2e']) {
    await writeFile(file(name), 'test');
    await assert.rejects(installedBinaries(directory, true), /Test binary in release package/);
    assert.deepEqual(await installedBinaries(directory, false), expected);
    await rm(file(name));
  }
});

test('desktop and clients use the installed resources without development or test overrides', () => {
  assert.deepEqual(cleanEnvironment({
    DISPLAY: ':1', PATH: 'system', RUST_LOG: 'debug', OOOSPLAT_BRUSH: 'other', ooosplat_engine_dir: 'other',
    OOOSPLAT_E2E_TOKEN: 'secret', OOOSPLAT_E2E_ROOT: 'case', ORT_LIB: 'other', CUBECL_A: 'other',
    LD_LIBRARY_PATH: 'other', DYLD_LIBRARY_PATH: 'other', LD_PRELOAD: 'other', DYLD_INSERT_LIBRARIES: 'other',
  }), { DISPLAY: ':1', PATH: 'system', RUST_LOG: 'off' });
});

const ok = data => ({ code: 0, stdout: JSON.stringify(data), stderr: '' });
const fail = code => ({ code: 1, stdout: '', stderr: JSON.stringify({ code }) });
const projectId = '98765432-4321-4321-8321-abcdef123456';

// Synthetic responses only. This suite must not start a desktop, CLI or engine.
async function fixture(t, fault) {
  const work = await temporary(t);
  const expectedBrush = path.join(work, 'brush_app');
  const otherBrush = path.join(work, 'other');
  await writeFile(expectedBrush, 'installed');
  await writeFile(otherBrush, 'wrong installation');
  const calls = [];
  const report = {};
  let running = false;
  let ready = 0;
  let receipt;
  const check = () => checkDesktopCli({
    work, report, expectedBrush: fault === 'source' ? null : expectedBrush,
    wait: async () => { calls.push('wait'); },
    launch: async () => {
      calls.push('start');
      running = true;
      return {
        pid: 12,
        check() { assert.ok(running && fault !== 'desktop-exited', 'desktop exited'); },
        async stop() { running = false; calls.push('stop'); },
      };
    },
    call: async (role, [command, input, output, ...rest]) => {
      calls.push(role + ' ' + command);
      if (!running) {
        assert.equal(command, 'health');
        assert.equal(input, role === 'cli' ? '--json' : undefined);
        if (fault === 'offline-success' || fault === 'lingering' && calls.includes('stop')) return ok([]);
        if (fault === 'offline-auth') return fail('CLIENT_AUTH_FAILED');
        return role === 'cli' ? fail('CLIENT_NOT_RUNNING')
          : { code: 1, stdout: '', stderr: 'CLIENT_NOT_RUNNING: CLIENT_NOT_RUNNING\n' };
      }
      if (command === 'health') {
        if (fault === 'auth') return fail('CLIENT_AUTH_FAILED');
        if (ready++ === 0) return fail('CLIENT_NOT_RUNNING');
        if (ready === 2) return fail('CLIENT_NOT_READY');
        const wrong = role === 'legacyCli' && fault === 'wrong-package';
        const missing = fault === 'source' || role === 'legacyCli' && fault === 'no-model';
        return ok([{ kind: 'brush', path: wrong ? otherBrush : expectedBrush,
          geometryModel: { state: missing ? 'missing' : 'ready' } }]);
      }
      if (command === 'task') {
        assert.equal(role, 'legacyCli');
        assert.deepEqual([input, output, ...rest], ['status', receipt.operationId, '--json']);
        if (fault === 'wrong-project') return ok({ ...receipt, projectId: 'unrelated' });
        return ok(fault === 'wrong-record' ? { ...receipt, operationId: 'unrelated' } : receipt);
      }
      assert.equal(input, role === 'cli' ? '素材 video.mp4' : path.join(work, '素材 video.mp4'));
      if (command === 'probe') return ok({ width: fault === 'bad-probe' ? 0 : 320, height: 240, fps: 10 });
      assert.equal(command, 'extract');
      assert.deepEqual(rest, role === 'cli'
        ? ['--quality', 'fast', '--new-project', 'CLI smoke', '--json']
        : ['--quality', 'fast', '--project-id', projectId]);
      assert.equal(output, role === 'cli' ? path.join(role, 'frames') : path.join(work, role, 'frames'));
      output = path.resolve(work, output);
      if (fault === 'busy') return fail('TASK_BUSY');
      await mkdir(output);
      const frame = Buffer.from([0xff, 0xd8, 42, 0xff, 0xd9]);
      if (fault !== 'empty') await writeFile(path.join(output, '1.jpg'), fault === 'partial' ? frame.subarray(0, 3) : frame);
      if (fault === 'different' && role === 'legacyCli') await writeFile(path.join(output, '2.jpg'), frame);
      const result = { output, frameCount: fault === 'wrong-count' ? 2 : 1, projectId };
      if (role === 'legacyCli') {
        return ok(fault === 'wrong-output-project' ? { ...result, projectId: 'unrelated' } : result);
      }
      if (fault === 'wrong-result-project') result.projectId = 'unrelated';
      receipt = { operationId: '12345678-1234-1234-1234-123456789abc', status: 'completed',
        projectId: fault === 'missing-project' ? null : projectId, result };
      return ok(receipt);
    },
  });
  return { calls, report, check };
}

test('both names require one live desktop and extract independent JPEG outputs in the same project', async t => {
  for (const mode of ['package', 'source']) {
    const { calls, report, check } = await fixture(t, mode);
    await check();
    assert.deepEqual(calls, [
      'cli health', 'legacyCli health', 'start', 'cli health', 'wait', 'cli health', 'wait',
      'cli health', 'legacyCli health', 'cli probe', 'cli extract', 'legacyCli task', 'legacyCli probe', 'legacyCli extract',
      'stop', 'cli health', 'legacyCli health',
    ]);
    assert.equal(report.desktopPid, 12);
    assert.equal(report.closedBeforeLaunch, true);
    assert.equal(report.closedAfterShutdown, true);
    assert.equal(report.phase, 'complete');
    assert.deepEqual(report.legacyCli, { installedResourceDiscovery: mode === 'package', frames: 1 });
    assert.deepEqual(report.cli, { ...report.legacyCli, operationId: '12345678-1234-1234-1234-123456789abc', projectId });
  }
});

test('an already active client or a different rejection cannot pass the closed-client check', async t => {
  for (const fault of ['offline-success', 'offline-auth']) {
    const { calls, check } = await fixture(t, fault);
    await assert.rejects(check(), /CLIENT_NOT_RUNNING/);
    assert.deepEqual(calls, ['cli health']);
  }
});

test('auth, health, ownership and frame failures fail the run and stop only the launched desktop', async t => {
  for (const [fault, message] of [
    ['auth', /CLIENT_AUTH_FAILED/], ['desktop-exited', /desktop exited/], ['wrong-package', /another package/],
    ['no-model', /inference pack/], ['bad-probe', /unexpected metadata/], ['busy', /TASK_BUSY/], ['empty', /no JPEG/],
    ['wrong-record', /another operation/], ['wrong-count', /files on disk/],
    ['missing-project', /identify its project/], ['wrong-project', /read another project/],
    ['wrong-result-project', /result belongs to another project/], ['wrong-output-project', /extracted into another project/],
    ['partial', /incomplete JPEG/], ['different', /different frame counts/], ['lingering', /CLIENT_NOT_RUNNING/],
  ]) {
    const { calls, check } = await fixture(t, fault);
    await assert.rejects(check(), message);
    assert.equal(calls.filter(name => name === 'stop').length, 1);
    if (fault === 'auth') assert.ok(!calls.includes('wait'));
    if (fault === 'busy') assert.equal(calls.filter(name => name.endsWith(' extract')).length, 1);
  }
});
