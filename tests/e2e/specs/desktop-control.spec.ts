import { randomUUID } from 'node:crypto';
import { mkdir, readdir, readFile, stat, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { expect, test, type NativeApp } from '../fixtures/native';
import {
  expandStep, expectCleanHistory, expectCollapsedSteps, expectLogScope, expectStepParameter, openProjectHistory,
  operationRow, projectIdPattern, stepButton,
} from './desktop-projects';

const clip = '样片 01.mp4';
test.use({ scenario: { name: 'desktop-cli', inputs: [
  { name: clip, kind: 'video', width: 160, height: 96, fps: 2, duration: 1.5 },
] } });

test.describe('desktop not running', () => {
  test.use({ startClosed: true });

  test('both CLI names refuse extraction without bootstrapping a desktop or test harness', async ({ app }) => {
    // A real input path keeps a missing-file error from satisfying this test.
    const input = path.join(app.root, 'temp', clip);
    await writeFile(input, 'E2E video placeholder', { flag: 'wx' });
    const args = ['extract', input, path.join(app.root, '输出 帧'), '--quality', 'fast', '--new-project', '离线抽帧'];
    const before = (await readdir(app.root)).sort();
    for (const binary of ['ooosplat-e2e', 'splatstudio-e2e'] as const) {
      const json = binary === 'ooosplat-e2e';
      const result = await app.runCli(json ? ['--json', ...args] : args, binary);
      expect(result.code, result.output).toBe(1);
      expect(result.stdout.trim()).toBe('');
      if (json) {
        expect(JSON.parse(result.stderr)).toMatchObject({
          code: 'CLIENT_NOT_RUNNING', message: expect.stringMatching(/\S/),
        });
      } else {
        expect(result.stderr).toContain('CLIENT_NOT_RUNNING');
      }
      expect((await readdir(app.root)).sort()).toEqual(before);
      expect(await readdir(path.dirname(input))).toEqual([clip]);
    }
  });
});

async function desktop(app: NativeApp) {
  const mcp = await app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('get_mcp_settings'));
  expect(mcp).toMatchObject({ settings: { enabled: false }, listening: false });
  return app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('desktop_snapshot'));
}

async function fileIdentity(file: string) {
  const { ino, mtimeNs } = await stat(file, { bigint: true });
  return { ino, mtimeNs };
}

async function readFrames(output: string) {
  const names = (await readdir(output)).sort();
  expect(names).toEqual(['frame_0000000000.jpg', 'frame_0000000001.jpg', 'frame_0000000002.jpg']);
  return Promise.all(names.map(async name => {
    const file = path.join(output, name);
    const bytes = await readFile(file);
    expect(bytes.readUInt16BE(0)).toBe(0xffd8);
    expect(bytes.readUInt16BE(bytes.length - 2)).toBe(0xffd9);
    return { bytes, ...await fileIdentity(file) };
  }));
}

test('CLI extract and legacy replay share one desktop operation with MCP off', async ({ app }, info) => {
  const before = await app.snapshot();
  expect(await desktop(app)).toMatchObject({ agent: false, active: null, operations: [] });
  // testing::initialize always rewrites lifecycle.json, even with no barriers.
  const ledger = path.join(app.root, 'lifecycle.json');
  const initialLedger = await fileIdentity(ledger);
  const output = path.join(app.root, '中文 目录', '抽帧 结果');
  await mkdir(path.dirname(output));
  const name = '中文抽帧 01';
  const args = ['--request-id', randomUUID(), '--json', 'extract', before.inputs[0], output, '--quality', 'fast',
    '--new-project', name];
  const first = await app.runCli(args, 'ooosplat-e2e');
  expect(first.code, first.output).toBe(0);
  const receipt = JSON.parse(first.stdout);
  expect(receipt).toMatchObject({
    operationId: expect.stringMatching(/\S/), status: 'completed', projectId: expect.stringMatching(projectIdPattern),
    result: { projectId: receipt.projectId, frameCount: 3, output, artifactId: expect.any(String) },
  });
  const frames = await readFrames(output);
  const state = await desktop(app);
  expect(state).toMatchObject({ agent: false, active: null, operations: [{
    operationId: receipt.operationId, source: 'cli', kind: 'extract', status: 'completed',
    startedAt: expect.any(String), endedAt: expect.any(String), error: null,
    taskId: null, runId: null, projectId: receipt.projectId,
  }] });
  const done = await app.snapshot();
  const extracted = done.calls.slice(before.calls.length).filter(c => c.engine === 'ffmpeg' && c.operation === 'extract');
  expect(extracted).toHaveLength(1);
  expect(extracted[0].outcome).toBe('success');
  expect(extracted[0].args).toContain(before.inputs[0]);
  expect(done.tasks).toEqual([]);
  const catalog = async () => {
    const reply = await app.runCli(['--json', 'project', 'list'], 'ooosplat-e2e');
    expect(reply.code, reply.output).toBe(0);
    return JSON.parse(reply.stdout).projects;
  };
  const projects = await catalog();
  expect(projects).toMatchObject([{ id: receipt.projectId, name }]);
  const history = await openProjectHistory(app, receipt.projectId);
  await expect(history.locator(':scope > li')).toHaveCount(1);
  const row = operationRow(app, receipt.operationId);
  await expect(row).toHaveAttribute('data-stage', 'extract');
  await expect(row).toHaveAttribute('data-status', 'completed');
  await expect(row).toHaveAttribute('data-source', 'cli');
  await expectCollapsedSteps(app);
  const toggle = stepButton(row);
  await expect(toggle.locator('.execution-title')).toHaveText('视频抽帧');
  await expect(toggle.locator('.by-agent')).toHaveCount(0);
  await expect(row).toHaveClass(/\bdone\b/);
  const seconds = Math.floor((Date.parse(state.operations[0].endedAt) - Date.parse(receipt.startedAt)) / 1000);
  expect(seconds).toBeGreaterThanOrEqual(0);
  await expect(toggle.locator('.step-duration')).toHaveText(seconds < 60
    ? seconds + ' 秒' : Math.floor(seconds / 60) + ' 分 ' + seconds % 60 + ' 秒');
  await expect(toggle.locator('.stage-percentage')).toHaveCount(0);
  await expectLogScope(app, '任务日志');
  const details = await expandStep(row);
  await expect(details.locator('.execution-status')).toHaveText('已完成');
  await expect(details.locator('.step-head time')).toHaveAttribute('datetime', receipt.startedAt);
  await expect(details.locator('.step-head')).toContainText('手动触发');
  expect(receipt.result.samplingFps).toBeGreaterThan(0);
  await expectStepParameter(details, '抽取帧数', '3');
  await expectStepParameter(details, '抽帧频率', `${receipt.result.samplingFps.toLocaleString('zh-CN')} FPS`);
  await expect(details.locator('.execution-output')).toContainText('抽帧 结果');
  await expectCleanHistory(app, receipt.operationId, receipt.projectId, receipt.result.artifactId);
  const scoped = await expectLogScope(app, '步骤日志 · 视频抽帧');
  await expect(scoped.locator('.log-line p')).toHaveText(['视频抽帧 · 运行中', '视频抽帧 · 已完成']);
  await toggle.click();
  await expectCollapsedSteps(app);
  const taskLog = await expectLogScope(app, '任务日志');
  await expect(taskLog.locator('.log-line')).toHaveCount(2);
  expect(await fileIdentity(ledger)).toEqual(initialLedger);
  const callsFile = path.join(app.root, 'invocations.json');
  const callsIdentity = await fileIdentity(callsFile);

  const replay = await app.runCli(args, 'splatstudio-e2e');
  expect(replay.code, replay.output).toBe(0);
  const repeated = JSON.parse(replay.stdout);
  expect(repeated).toEqual(receipt);
  const after = await desktop(app);
  expect(after.operations).toEqual(state.operations);
  expect(after.active).toBeNull();
  const snapshot = await app.snapshot();
  expect(snapshot.calls).toEqual(done.calls);
  expect(snapshot.tasks).toEqual([]);
  expect(await catalog()).toEqual(projects);
  await expect(history.locator('.execution-row')).toHaveCount(1);
  expect(await fileIdentity(ledger)).toEqual(initialLedger);
  expect(await fileIdentity(callsFile)).toEqual(callsIdentity);
  expect(await readFrames(output)).toEqual(frames);
  await info.attach('desktop-extract-replay', {
    body: JSON.stringify({ receipt, repeated, projects, operations: after.operations }), contentType: 'application/json',
  });
});
