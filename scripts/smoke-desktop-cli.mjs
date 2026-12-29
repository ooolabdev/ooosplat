// Run on a clean CI desktop (Linux uses Xvfb). The inference worker has its
// own independent smoke test. A failed client launch must fail this check.
import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { once } from 'node:events';
import { constants, realpathSync } from 'node:fs';
import { access, lstat, mkdir, mkdtemp, readFile, readdir, realpath, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { desktopBinaries, e2eBinaries } from './desktop-binaries.mjs';

const execute = promisify(execFile);
const roles = ['cli', 'legacyCli'];
const uuid = /^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/;

export function cleanEnvironment(env) {
  const entries = Object.entries(env).filter(([key]) =>
    !/^(OOOSPLAT_|ORT_|CUBECL_|LD_LIBRARY_PATH$|LD_PRELOAD$|DYLD_LIBRARY_PATH$|DYLD_INSERT_LIBRARIES$)/i.test(key));
  return { ...Object.fromEntries(entries), RUST_LOG: 'off' };
}

export async function installedBinaries(directory, packaged) {
  const suffix = process.platform === 'win32' ? '.exe' : '';
  const files = {};
  for (const [role, name] of Object.entries(desktopBinaries)) {
    const file = path.resolve(directory, name + suffix);
    const stat = await lstat(file);
    assert.ok(stat.isFile() && stat.size > 0, 'Missing or invalid executable: ' + name);
    await access(file, constants.X_OK);
    files[role] = file;
  }
  if (packaged) {
    const entries = (await readdir(directory)).map(name => name.toLowerCase());
    for (const name of Object.values(e2eBinaries)) {
      assert.ok(!entries.includes(name + suffix), 'Test binary in release package: ' + name);
    }
  }
  return files;
}

async function invoke(file, args, options) {
  try {
    return { code: 0, ...await execute(file, args, { ...options, timeout: 120_000 }) };
  } catch (error) {
    if (!Number.isInteger(error.code) || error.signal) throw error;
    return { code: error.code, stdout: error.stdout, stderr: error.stderr };
  }
}

function failure(result) {
  if (result.code === 0) return null;
  const text = result.stderr.trim() || result.stdout.trim();
  try {
    const value = JSON.parse(text);
    return value.code ?? value.error?.code ?? 'UNKNOWN';
  } catch {
    return text.match(/^([A-Z_]+)(?::|$)/)?.[1] ?? 'UNKNOWN';
  }
}

function success(result, name) {
  assert.equal(result.code, 0, name + ' failed: ' + result.stderr.slice(-2000));
  return result.stdout;
}

async function launchDesktop(file, options) {
  const child = spawn(file, [], { ...options, stdio: 'ignore' });
  await once(child, 'spawn');
  const exited = once(child, 'exit');
  const running = () => child.exitCode === null && child.signalCode === null;
  return {
    pid: child.pid,
    check() { assert.ok(running(), 'Smoke-test desktop exited early: ' + (child.exitCode ?? child.signalCode)); },
    async stop() {
      if (!running()) return;
      // Only stop the desktop we started, never an existing instance.
      child.kill();
      if (!await Promise.race([exited, delay(10_000, null, { ref: false })])) {
        child.kill('SIGKILL');
        await exited;
        throw new Error('Timed out stopping the smoke-test desktop');
      }
    },
  };
}

export async function checkDesktopCli({ expectedBrush, call, launch, work, report, wait = delay }) {
  const closed = async role => {
    const health = await call(role, role === 'cli' ? ['health', '--json'] : ['health']);
    assert.equal(failure(health), 'CLIENT_NOT_RUNNING', role + ' must reject health with no desktop');
    if (role === 'cli') {
      assert.equal(health.stdout.trim(), '');
      assert.equal(JSON.parse(health.stderr).code, 'CLIENT_NOT_RUNNING');
    }
  };
  report.phase = 'beforeLaunch';
  for (const role of roles) await closed(role);
  report.closedBeforeLaunch = true;
  report.phase = 'launch';
  const desktop = await launch();
  report.desktopPid = desktop.pid;
  try {
    const deadline = Date.now() + 120_000;
    for (const role of roles) {
      report.phase = role + '.health';
      let health;
      do {
        desktop.check();
        health = await call(role, ['health']);
        if (!['CLIENT_NOT_RUNNING', 'CLIENT_NOT_READY'].includes(failure(health))) break;
        assert.ok(Date.now() < deadline, 'Desktop did not become ready');
        await wait(250);
      } while (true);
      desktop.check();
      const status = JSON.parse(success(health, role + ' health'));
      assert.ok(Array.isArray(status) && status.length, 'Missing engine health report');
      const brush = status.find(engine => engine.kind === 'brush');
      const installedResourceDiscovery = brush?.geometryModel?.state === 'ready';
      if (expectedBrush) {
        assert.ok(installedResourceDiscovery, role + ' could not discover the installed inference pack');
        assert.equal(await realpath(brush.path), await realpath(expectedBrush), role + ' connected to another package');
      }
      report[role] = { installedResourceDiscovery };
    }
    for (const role of roles) {
      desktop.check();
      // The desktop and terminal have different working directories.
      const argument = name => role === 'cli' ? name : path.join(work, name);
      const input = argument('素材 video.mp4');
      const output = path.join(work, role, 'frames');
      await mkdir(path.dirname(output));
      report.phase = role + '.probe';
      const video = JSON.parse(success(await call(role, ['probe', input]), role + ' probe'));
      assert.deepEqual([video.width, video.height, video.fps], [320, 240, 10], role + ' probe returned unexpected metadata');
      report.phase = role + '.extract';
      const args = ['extract', input, argument(path.join(role, 'frames')), '--quality', 'fast'];
      if (role === 'cli') args.push('--new-project', 'CLI smoke', '--json');
      else args.push('--project-id', report.cli.projectId);
      const stdout = success(await call(role, args), role + ' extract');
      const frames = (await readdir(output)).filter(name => name.endsWith('.jpg'));
      assert.ok(frames.length > 0, role + ' extracted no JPEG frames');
      for (const name of frames) {
        const bytes = await readFile(path.join(output, name));
        assert.ok(bytes.length > 4 && bytes.readUInt16BE() === 0xffd8 && bytes.readUInt16BE(bytes.length - 2) === 0xffd9,
          role + ' produced an incomplete JPEG');
      }
      report[role].frames = frames.length;
      desktop.check();
      if (role === 'cli') {
        const receipt = JSON.parse(stdout);
        assert.equal(receipt.status, 'completed');
        assert.equal(receipt.result.frameCount, frames.length, 'Extraction receipt does not match files on disk');
        assert.equal(await realpath(receipt.result.output), await realpath(output));
        assert.match(receipt.operationId, uuid);
        assert.match(receipt.projectId, uuid, 'Extraction receipt must identify its project');
        assert.equal(receipt.result.projectId, receipt.projectId, 'Extraction result belongs to another project');
        report.cli.operationId = receipt.operationId;
        report.cli.projectId = receipt.projectId;
        report.phase = 'legacyCli.status';
        const query = ['task', 'status', receipt.operationId, '--json'];
        const replay = JSON.parse(success(await call('legacyCli', query), 'legacyCli task status'));
        assert.equal(replay.operationId, receipt.operationId, 'Legacy CLI read another operation');
        assert.equal(replay.projectId, receipt.projectId, 'Legacy CLI read another project');
        assert.equal(replay.status, receipt.status);
        assert.deepEqual(replay.result, receipt.result, 'Legacy CLI did not read the same extraction result');
      } else {
        // Without --json the client prints the completed result directly.
        const result = JSON.parse(stdout);
        assert.equal(result.projectId, report.cli.projectId, 'Legacy CLI extracted into another project');
      }
    }
    assert.equal(report.cli.frames, report.legacyCli.frames, 'The CLI names extracted different frame counts');
    report.phase = 'shutdown';
  } finally {
    await desktop.stop();
  }
  for (const role of roles) await closed(role);
  report.closedAfterShutdown = true;
  report.phase = 'complete';
}

async function main([mode, directory, engines, ...extra]) {
  const packaged = mode === 'package';
  assert.ok(directory && !extra.length && (packaged ? engines : mode === 'source' && !engines),
    'Usage: node scripts/smoke-desktop-cli.mjs package <bin directory> <engines directory> | source <bin directory>');
  const cache = path.resolve('.cache/desktop-cli');
  await mkdir(cache, { recursive: true });
  const root = await mkdtemp(path.join(cache, 'smoke-'));
  const report = { mode, platform: process.platform, phase: 'installation', passed: false };
  try {
    const files = await installedBinaries(directory, packaged);
    const expectedBrush = packaged ? path.resolve(engines, {
      win32: 'brush/brush_app.exe', darwin: 'macos/arm64/bin/brush_app', linux: 'linux/brush/brush_app',
    }[process.platform]) : null;
    const work = path.join(root, 'CLI 中文');
    await mkdir(work);
    const options = { env: cleanEnvironment(process.env), windowsHide: true, cwd: work };
    const ffmpeg = {
      win32: path.resolve(directory, 'engines/ffmpeg/ffmpeg.exe'),
      darwin: path.resolve(directory, '../Resources/engines/macos/arm64/bin/ffmpeg'),
      linux: 'ffmpeg',
    }[process.platform];
    report.phase = 'ffmpeg';
    success(await invoke(ffmpeg, ['-hide_banner', '-loglevel', 'error', '-f', 'lavfi', '-i',
      'testsrc=size=320x240:rate=10', '-t', '2', '-c:v', 'mpeg4', '素材 video.mp4'], options), 'FFmpeg');
    await checkDesktopCli({
      expectedBrush, work, report,
      call: (role, args) => invoke(files[role], args, options),
      launch: () => launchDesktop(files.gui, { ...options, cwd: root }),
    });
    report.passed = true;
    console.log(JSON.stringify(report));
  } finally {
    await writeFile(path.join(root, 'report.json'), JSON.stringify(report, null, 2), { flag: 'wx' });
  }
}

if (process.argv[1] && realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url))) {
  await main(process.argv.slice(2));
}
