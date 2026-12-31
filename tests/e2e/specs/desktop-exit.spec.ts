import { spawn } from 'node:child_process';
import { openTaskHistory } from './desktop-projects';
import { expectFileManagerTarget } from './project-location';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, readFile, readdir, rename, writeFile } from 'node:fs/promises';
import path from 'node:path';
import type { DesktopSnapshot } from '../../../src/lib/desktopControl';
import type { InputsInspection, MaterialInput } from '../../../src/types/inputs';
import { completed, json, sha } from '../fixtures/lifecycle';
import { connectNativeMcp, McpClient } from '../fixtures/mcp';
import { e2eExecutable, expect, test, type NativeApp, type Snapshot, type TaskRef } from '../fixtures/native';

test.use({ scenario: {
  name: 'desktop-exit',
  inputs: [{ name: 'photos', kind: 'images', count: 30 }],
  barriers: [{ id: 'half', task: 1, operation: 'training', boundary: 'partial' }],
} });

const desktop = (app: NativeApp): Promise<DesktopSnapshot> =>
  app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('desktop_snapshot'));
const minimized = (app: NativeApp) =>
  app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('plugin:window|is_minimized', { label: 'main' }));
const caption = (app: NativeApp, name: string) =>
  app.page.locator('.topbar .window-controls').getByRole('button', { name, exact: true });
const train = (s: Snapshot) => s.calls.filter(c => c.engine === 'brush' && c.operation === 'train');

async function argsFor(app: NativeApp) {
  return ['--json', '--request-id', randomUUID(), 'generate', (await app.snapshot()).inputs[0],
    '--quality', 'fast', '--gpu', 'e2e-gpu-0', '--geometry-assistance', 'false',
    '--projects-root', path.join(app.root, 'projects')];
}

async function cli(app: NativeApp, args: string[]) {
  const reply = await app.runCli(args, 'ooosplat-e2e');
  expect(reply.code, reply.stderr).toBe(0);
  return JSON.parse(reply.stdout);
}

async function held(app: NativeApp, ref: TaskRef) {
  const hit = await app.waitHit('half');
  expect(hit.scope).toMatchObject({ taskId: ref.taskId, runId: ref.runId });
  expect(hit.evidence.written).toBeGreaterThan(0);
  expect(hit.evidence.written).toBeLessThan(hit.evidence.total);
  expect(await desktop(app)).toMatchObject({ active: ref.taskId, activeRunId: ref.runId, settling: false });
  const s = await app.snapshot();
  expect(s.tasks).toMatchObject([{ task_id: ref.taskId, run_id: ref.runId, status: 'running' }]);
  expect(await readdir(app.project(s, ref.taskId).path)).not.toContain('final.ply');
  return hit;
}

async function finished(app: NativeApp, ref: TaskRef) {
  const s = await completed(app, ref.taskId);
  await expect.poll(() => desktop(app)).toMatchObject({ active: null, activeRunId: null, settling: false });
  expect(s.tasks).toMatchObject([{ task_id: ref.taskId, run_id: ref.runId, runs: [{ run_id: ref.runId }] }]);
  expect(train(s)).toHaveLength(1);
  expect(s.lifecycle.hits).toMatchObject([{ ruleId: 'half', disposition: 'released' }]);
  return s;
}

async function requestClose(app: NativeApp) {
  await caption(app, '关闭').click();
  const dialog = app.page.getByRole('dialog', { name: '停止当前执行并退出 OOOSplat？', exact: true });
  await expect(dialog).toBeVisible();
  expect(app.process?.exitCode).toBeNull();
  return dialog;
}

// Only reconnect after confirming a normal window exit. Never turn a timeout
// into a passing shutdown by terminating the desktop in this check.
async function reopen(app: NativeApp) {
  const child = app.process!;
  await expect.poll(() => child.exitCode, { timeout: 20_000 }).toBe(0);
  expect(child.signalCode).toBeNull();
  await app.stop();
  await app.start();
  await expect.poll(() => desktop(app)).toMatchObject({ active: null, activeRunId: null, settling: false });
}

test('03-05 losing the waiting CLI after acceptance does not cancel or duplicate the desktop run', async ({ app }) => {
  const args = await argsFor(app);
  const token = await readFile(path.join(app.root, '.owner'), 'utf8');
  expect(path.dirname(app.root)).toBe(path.resolve('.cache/e2e/runs'));
  expect(/^\d+-[\da-f-]{36}$/.test(path.basename(app.root)) && path.basename(app.root).endsWith('-' + token)
    && token.length === 36).toBe(true);
  const temp = path.join(app.root, 'temp');
  const exe = e2eExecutable('ooosplat-e2e');
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^OOOSPLAT_/i.test(key)));
  // Deliberately omit --no-wait. Keep the original child handle, never look up
  // a process by its executable name or terminate a PID obtained from a receipt.
  const child = spawn(exe, args, { cwd: app.root, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'],
    env: { ...env, OOOSPLAT_E2E_ROOT: app.root, OOOSPLAT_E2E_TOKEN: token, TEMP: temp, TMP: temp, TMPDIR: temp } });
  let stdout = '';
  child.stdout.setEncoding('utf8').on('data', chunk => { stdout += chunk; });
  child.stderr.resume();
  await once(child, 'spawn');
  await expect.poll(async () => (await app.snapshot()).lifecycle.hits.some(h =>
    h.ruleId === 'half' && h.disposition === 'pending')).toBe(true);
  const replay = [...args, '--no-wait'];
  const receipt = await cli(app, replay);
  expect(receipt).toMatchObject({ requestId: args[2], status: 'running', operationId: expect.any(String) });
  const ref = { taskId: receipt.taskId, runId: receipt.runId };
  const hit = await held(app, ref);
  expect(child.spawnfile).toBe(exe);
  expect(child.pid).toBeGreaterThan(0);
  expect(child.pid).not.toBe(app.process!.pid);
  expect(child.exitCode).toBeNull();
  expect(child.signalCode).toBeNull();
  expect((await readFile(path.join(app.root, '.owner'), 'utf8')) === token).toBe(true);
  const closed = once(child, 'close');
  expect(child.kill()).toBe(true);
  await closed;
  expect(stdout).toBe('');
  expect(await cli(app, replay)).toMatchObject({ ...ref, operationId: receipt.operationId, status: 'running' });
  expect(await desktop(app)).toMatchObject({ active: ref.taskId, activeRunId: ref.runId, settling: false });
  await app.releaseHit(hit);
  const done = await finished(app, ref);
  expect(await cli(app, args)).toMatchObject({ ...ref, operationId: receipt.operationId, status: 'completed' });
  expect(train(await app.snapshot())).toEqual(train(done));
});

test('03-05 disable MCP mid-run, reconnect with narrower input scope and recover the missed completion', async ({ app }) => {
  const client = await connectNativeMcp(app);
  const connection = await app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('get_mcp_settings'));
  const port: number = connection.settings.port;
  const endpoint = 'http://127.0.0.1:' + port + '/mcp';
  expect(connection).toMatchObject({ listening: true, address: endpoint });
  const configure = (enabled: boolean, inputRoots: string[] = []) => app.page.evaluate(settings =>
    (window as any).__TAURI_INTERNALS__.invoke('set_mcp_settings', { settings }), { enabled, port, inputRoots });
  const source = { input_path: (await app.snapshot()).inputs[0], quality: 'fast',
    generation_policy: { geometryAssistanceEnabled: false } };
  const inspection = await client.call('inspect_generation_input', source);
  const control = app.page.locator('.topbar-actions').getByRole('group', { name: '全局控制权' });
  const button = control.getByRole('button', { name: 'Agent 接管', exact: true });
  await button.click();
  await expect(button).toHaveAttribute('aria-pressed', 'true');
  const revision = (await desktop(app)).revision;
  const connect = () => cli(app, ['--json', 'control', 'connect', '--via', 'mcp', '--control-revision', String(revision)]);
  const lease = await connect();
  const auth = { control_revision: revision, agent_session: lease.session };
  const created = await client.call('create_generation_task', {
    ...source, ...auth, client_request_id: randomUUID(), preflight_id: inspection.preflight_id,
    input_source_identity: inspection.input_source_identity, answers: {},
    gpu_selection: { localDeviceId: 'e2e-gpu-0', deviceKind: 'discreteGpu', selectionConfidence: 'ordered' },
  });
  const request = { task_id: created.task_id };
  const started = await client.call('start_task', { ...request, ...auth });
  expect(started).toMatchObject({ ...request, accepted: true, run_id: expect.any(String) });
  const ref = { taskId: created.task_id, runId: started.run_id };
  const hit = await held(app, ref);
  const active = await client.call('get_task_status', request);
  expect(active).toMatchObject({ ...request, run_id: ref.runId, status: 'running' });
  // A running task's overall estimate must not be replaced by the measured
  // percentage of its current stage, even when the latter is indeterminate.
  const watch = await cli(app, ['--json', 'task', 'status', ref.taskId]);
  expect(active.estimated_progress).toEqual(expect.any(Number));
  expect(watch).toMatchObject({
    ...ref, status: 'running', stage: active.stage, progress: active.progress,
    estimatedProgress: active.estimated_progress, current: active.current, total: active.total, unit: active.unit,
  });
  expect(await client.call('disconnect_agent', auth)).toMatchObject({
    active: ref.taskId, activeRunId: ref.runId, connected: false, offline: true, settling: false,
  });
  const next = await connect();
  expect(next.session !== lease.session).toBe(true);
  expect(await desktop(app)).toMatchObject({ connected: true, active: ref.taskId, activeRunId: ref.runId });
  await expect(client.call('cancel_task', { ...request, ...auth, run_id: ref.runId }))
    .rejects.toThrow(/CONTROL_NOT_GRANTED/);

  // Close only this owned listener. Do not send a request to a released port.
  expect(await configure(false)).toMatchObject({ listening: false, settings: { enabled: false } });
  expect(await desktop(app)).toMatchObject({
    active: ref.taskId, activeRunId: ref.runId, agent: true, connected: false, offline: true, settling: false,
  });
  await app.releaseHit(hit);
  const done = await finished(app, ref);
  expect(await configure(true)).toMatchObject({ listening: true, address: endpoint, settings: { inputRoots: [] } });
  const reconnected = new McpClient(endpoint);
  await reconnected.initialize();
  await expect(reconnected.call('inspect_generation_input', source)).rejects.toThrow(/PATH_NOT_AUTHORIZED/);
  await expect(reconnected.call('cancel_task', { ...request, run_id: ref.runId,
    control_revision: next.revision, agent_session: next.session }))
    .rejects.toThrow(/CONTROL_NOT_GRANTED/);
  await expect(reconnected.call('get_task_status', request)).rejects.toThrow(/PATH_NOT_AUTHORIZED/);
  expect((await reconnected.call('list_tasks', {})).tasks).toEqual([]);
  // A fresh HTTP session cannot recover the missed event until the input
  // itself has been explicitly authorized again by this desktop.
  expect(await configure(true, [path.join(app.root, 'fixtures')])).toMatchObject({ listening: true, address: endpoint });
  const restored = new McpClient(endpoint);
  await restored.initialize();
  const result = await restored.call('get_task_status', request);
  expect(result).toMatchObject({ ...request, run_id: ref.runId, status: 'completed' });
  expect(result.estimated_progress).toBe(100);
  expect(await cli(app, ['--json', 'task', 'status', ref.taskId])).toMatchObject({
    ...ref, status: 'completed', estimatedProgress: result.estimated_progress,
  });
  expect(result.estimated_progress).toBeGreaterThanOrEqual(active.estimated_progress ?? 0);
  expect(result.revision).toBeGreaterThan(active.revision);
  expect(await configure(false)).toMatchObject({ listening: false });
  expect(train(await app.snapshot())).toEqual(train(done));
});

test('03-06 staying in the app and minimizing both preserve the same active CLI calculation', async ({ app }) => {
  const ref = await cli(app, [...await argsFor(app), '--no-wait']);
  const hit = await held(app, ref);
  const dialog = await requestClose(app);
  await dialog.getByRole('button', { name: '留在应用', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  expect(await desktop(app)).toMatchObject({ active: ref.taskId, activeRunId: ref.runId, settling: false });
  expect(await minimized(app)).toBe(false);
  await caption(app, '最小化').click();
  await expect.poll(() => minimized(app)).toBe(true);
  await app.releaseHit(hit);
  await finished(app, ref);
  expect(await minimized(app)).toBe(true);
  expect(app.process?.exitCode).toBeNull();
});

test('03-06 stop and exit cancels the partial writer before exit and never publishes it on reopen', async ({ app }) => {
  const ref = await cli(app, [...await argsFor(app), '--no-wait']);
  const hit = await held(app, ref);
  const root = app.project(await app.snapshot(), ref.taskId).path;
  const dialog = await requestClose(app);
  await dialog.getByRole('button', { name: '停止并退出', exact: true }).click();
  await expect.poll(() => app.process?.exitCode, { timeout: 20_000 }).toBe(0);
  // Assert the original disposition on disk before startup can reconcile it.
  const ledger = await json(path.join(app.root, 'lifecycle.json'));
  expect(ledger.hits).toMatchObject([{ id: hit.id, disposition: 'cancelled' }]);
  const registry = await json(path.join(app.root, 'app-data/tasks.json'));
  expect(registry.tasks[ref.taskId]).toMatchObject({ run_id: ref.runId, status: 'cancelled', result: null });
  expect(await readdir(root)).not.toContain('final.ply');
  const before: Snapshot['calls'] = await json(path.join(app.root, 'invocations.json'));
  expect(before.filter(c => c.outcome === 'running')).toEqual([]);
  expect(before.filter(c => c.engine === 'brush' && c.operation === 'train'))
    .toMatchObject([{ outcome: 'cancelled', scope: { taskId: ref.taskId, runId: ref.runId } }]);
  await reopen(app);
  const s = await app.snapshot();
  expect(s.tasks).toMatchObject([{ task_id: ref.taskId, run_id: ref.runId, status: 'cancelled', result: null }]);
  expect(s.pending).toEqual([]);
  expect(s.lifecycle.hits).toEqual(ledger.hits);
  expect(train(s)).toEqual(before.filter(c => c.engine === 'brush' && c.operation === 'train'));
  expect(s.calls.filter(c => c.engine === 'publication')).toEqual([]);
  expect(await readdir(root)).not.toContain('final.ply');
});

test('03-06 ordinary close after commit retains one durable CLI result on restart and replay', async ({ app }) => {
  const args = await argsFor(app);
  const ref = await cli(app, [...args, '--no-wait']);
  await app.releaseHit(await held(app, ref));
  const s = await finished(app, ref);
  const root = app.project(s, ref.taskId).path;
  const file = path.join(root, 'final.ply'), digest = await sha(file);
  const transaction = await json(path.join(root, 'work/publish-transaction.json'));
  await caption(app, '关闭').click();
  await reopen(app);
  const receipt = await cli(app, args);
  expect(receipt).toMatchObject({ status: 'completed', operationId: ref.operationId, taskId: ref.taskId,
    runId: ref.runId, result: { splatCount: 64 } });
  const restored = await finished(app, ref);
  expect(restored.projects).toHaveLength(1);
  expect(train(restored)).toEqual(train(s));
  expect(await sha(file)).toBe(digest);
  expect(await json(path.join(root, 'work/publish-transaction.json'))).toEqual(transaction);
});

test('a lost committed model invalidates its matching CLI receipt and never replays training', async ({app}) => {
  const args = await argsFor(app);
  const ref = await cli(app, [...args, '--no-wait']);
  await app.releaseHit(await held(app, ref));
  const before = await finished(app, ref);
  const file = path.join(app.project(before, ref.taskId).path, 'final.ply');
  const saved = path.join(app.root, 'saved-' + randomUUID() + '.ply');
  const digest = await sha(file);
  await app.stop();
  expect(path.resolve(file).startsWith(path.resolve(app.root) + path.sep)).toBe(true);
  await rename(file, saved);
  await app.start();
  await expect.poll(() => desktop(app)).toMatchObject({ active: null, settling: false, ready: true });
  for (const query of [['--json', 'task', 'status', ref.operationId], args]) {
    const response = await app.runCli(query, 'ooosplat-e2e');
    expect(response.code, response.stdout).toBe(1);
    expect(JSON.parse(response.stderr)).toMatchObject({ code: 'ARTIFACT_UNAVAILABLE',
      task_id: ref.taskId, run_id: ref.runId });
  }
  await openTaskHistory(app, ref.taskId);
  await expectFileManagerTarget(app, app.page.getByRole('button', { name: '检查成品位置', exact: true }), path.dirname(file), 'output');
  const after = await app.snapshot();
  expect(after.tasks).toMatchObject([{ task_id: ref.taskId, run_id: ref.runId, status: 'interrupted', result: null }]);
  expect(train(after)).toEqual(train(before));
  expect(await sha(saved)).toBe(digest);
  expect(await readdir(path.dirname(file))).not.toContain('final.ply');
});

async function closedAdmission(app: NativeApp, client: McpClient, code: 'CLIENT_EXITING' | 'CLIENT_NOT_READY') {
  const snap = await app.snapshot();
  const args = [...await argsFor(app), '--no-wait'];
  for (const binary of ['ooosplat-e2e', 'splatstudio-e2e'] as const) {
    const r = await app.runCli(args, binary);
    expect(r.code, r.stdout + r.stderr).toBe(1);
    expect(JSON.parse(r.stderr)).toMatchObject({ code });
    expect(r.stdout.trim()).toBe('');
  }
  await expect(client.call('create_generation_task', {
    input_path: snap.inputs[0], quality: 'fast', client_request_id: randomUUID(),
  })).rejects.toThrow(new RegExp(code));
  const after = await app.snapshot();
  expect(after.tasks.map(t => t.task_id)).toEqual(snap.tasks.map(t => t.task_id));
  expect(after.calls).toEqual(snap.calls);
}

test.describe('03-01 failed startup recovery', () => {
  test.use({ startClosed: true, scenario: { name: 'desktop-unready', inputs: [{ name: 'photos', kind: 'images', count: 30 }] } });
  test('a desktop which cannot read a receipt refuses all three command routes', async ({ app }) => {
    await app.start();
    await app.chooseInputs([0], false);
    await app.quality('fast');
    const start = () => app.page.getByRole('button', { name: '开始生成', exact: true });
    await expect(start()).toBeEnabled();
    const taskId = await app.page.locator('.project-row[data-draft-id][aria-pressed=true]').getAttribute('data-draft-id');
    const id = await app.page.locator('.material-item[data-material-id]').getAttribute('data-material-id');
    if (!taskId || !id) throw new Error('Missing GUI draft');
    const item: MaterialInput = { id, source: { kind: 'imageFolder', path: (await app.snapshot()).inputs[0] },
      projection: 'perspective', imageMatchingStrategy: 'exhaustive', confirmedSmallImages: true };
    const args = { inputs: { mode: 'materials', items: [item] }, quality: 'fast',
      generationPolicy: { version: 9, autoRetryEnabled: true, geometryAssistanceEnabled: false,
        frameSamplingRatio: null, frameSamplingFps: null } };
    const checked: InputsInspection = await app.page.evaluate(request =>
      (window as any).__TAURI_INTERNALS__.invoke('inspect_material_inputs', request), args);
    expect(checked.errors).toEqual({});
    item.identity = checked.materials.find(m => m.id === id)?.identity;
    expect(item.identity).toBeTruthy();
    await caption(app, '关闭').click();
    await expect.poll(() => app.process?.exitCode, { timeout: 20_000 }).toBe(0);
    await app.stop();
    // A deliberately incomplete receipt keeps the real startup path unready
    // without timing assumptions, delays or changes to application code.
    const dir = path.join(app.root, 'app-data', 'desktop-operations-v1');
    await mkdir(dir, { recursive: true });
    const receipt = path.join(dir, randomUUID() + '.json');
    await writeFile(receipt, '{', { flag: 'wx' });
    await app.start(false);
    expect(await desktop(app)).toMatchObject({ ready: false, active: null });
    await expect(start()).toBeDisabled();
    await expect(app.page.getByRole('button', { name: '添加文件夹', exact: true })).toBeDisabled();
    // Replay the valid form through the old (unversioned) GUI command.
    const error = await app.page.evaluate(async request => {
      try {
        await (window as any).__TAURI_INTERNALS__.invoke('start_gui_inputs', request);
        return null;
      } catch (e) { return e; }
    }, { ...args, projectsRoot: path.join(app.root, 'app-data', 'projects'), workspaceTaskId: taskId,
      gpuSelection: { localDeviceId: 'e2e-gpu-0', deviceKind: 'discreteGpu', selectionConfidence: 'uniqueModel' },
      sourceProjectId: null, reshootOptions: null });
    expect(error).toMatchObject({ code: 'CLIENT_NOT_READY' });
    const client = await connectNativeMcp(app);
    await closedAdmission(app, client, 'CLIENT_NOT_READY');
    expect(await readFile(receipt, 'utf8')).toBe('{');
    expect((await app.snapshot()).tasks).toHaveLength(0);
  });
});

test.describe('03-01 leaving the app', () => {
  test.use({ scenario: { name: 'desktop-exiting', inputs: [{ name: 'photos', kind: 'images', count: 30 }],
    barriers: [
      { id: 'half', task: 1, operation: 'training', boundary: 'partial' },
      { id: 'closing', task: 1, operation: 'desktopExit', boundary: 'entered' },
    ] } });
  test('writes cannot start while the desktop is still closing the current run', async ({ app }) => {
    const client = await connectNativeMcp(app);
    const ref = await cli(app, [...await argsFor(app), '--no-wait']);
    await held(app, ref);
    const dialog = await requestClose(app);
    await dialog.getByRole('button', { name: '停止并退出', exact: true }).click();
    const closing = await app.waitHit('closing');
    expect(closing.scope.runId).toBe(ref.runId);
    await closedAdmission(app, client, 'CLIENT_EXITING');
    // The last release permits an immediate native exit. Its durable
    // acknowledgement can win the race with WebView2 delivering the reply.
    const pid = app.process!.pid;
    await app.releaseHit(closing).catch(error => {
      if (!String(error).includes('Target page, context or browser has been closed')) throw error;
    });
    await expect.poll(() => app.process?.exitCode, { timeout: 20_000 }).toBe(0);
    expect(app.process?.pid).toBe(pid);
    expect(app.process?.signalCode).toBeNull();
    const lifecycle = await json(path.join(app.root, 'lifecycle.json'));
    expect(lifecycle.hits.filter((h: { id: string }) => h.id === closing.id))
      .toEqual([{ ...closing, disposition: 'released' }]);
    const ledger = await json(path.join(app.root, 'app-data/tasks.json'));
    expect(Object.keys(ledger.tasks)).toEqual([ref.taskId]);
    expect(ledger.tasks[ref.taskId]).toMatchObject({ run_id: ref.runId, status: 'cancelled', result: null });
  });
});
