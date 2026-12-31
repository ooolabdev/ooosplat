import { execFile } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { lstat, mkdir, readFile, readdir, realpath, rename, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { promisify } from 'node:util';
import type { DesktopSnapshot } from '../../../src/lib/desktopControl';
import { flags } from '../expected/recipes';
import { completed, json, sha } from '../fixtures/lifecycle';
import { connectNativeMcp, McpClient } from '../fixtures/mcp';
import { e2eExecutable, expect, test, type NativeApp, type Scenario, type Snapshot, type TaskRef } from '../fixtures/native';
import {
  expandStep, expectCleanHistory, expectCollapsedSteps, expectControlBar, expectLogScope, expectPhotoTimeline,
  expectTaskConfiguration, lastRunStep, openProjectHistory, openTaskHistory, projectRow, runSteps, stepButton, stopAction,
} from './desktop-projects';

const photos: Scenario['inputs'][number] = { kind: 'images', name: 'photos', count: 30, width: 40, height: 32 };
const inputs = [photos, { ...photos, name: 'second' }];
test.use({ scenario: { name: 'desktop-boundaries', inputs } });

const desktop = (app: NativeApp): Promise<DesktopSnapshot> =>
  app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('desktop_snapshot'));
const idle = (app: NativeApp) => expect.poll(() => desktop(app), { timeout: 15_000 })
  .toMatchObject({ active: null, activeRunId: null, settling: false });
const trains = (s: Snapshot) => s.calls.filter(c => c.engine === 'brush' && c.operation === 'train');
const runArgs = (app: NativeApp, input: string) => [
  'generate', input, '--quality', 'fast', '--gpu', 'e2e-gpu-0', '--geometry-assistance', 'false',
  '--projects-root', path.join(app.root, 'projects'),
];
const bind = (ref: TaskRef) => ['--task-id', ref.taskId, '--run-id', ref.runId];
const request = (...args: string[]) => ['--request-id', randomUUID(), ...args];
async function cli(app: NativeApp, args: string[], legacy = false) {
  const reply = await app.runCli(['--json', ...args], legacy ? 'splatstudio-e2e' : 'ooosplat-e2e');
  expect(reply.code, reply.stderr).toBe(0);
  return JSON.parse(reply.stdout);
}
async function refused(app: NativeApp, args: string[], code: string) {
  const reply = await app.runCli(['--json', ...args], 'ooosplat-e2e');
  expect(reply.code).toBe(1);
  expect(reply.stdout.trim()).toBe('');
  expect(JSON.parse(reply.stderr).code).toBe(code);
}

test('CLI session errors stay private and unsupported project flags cannot create a duplicate', async ({ app }) => {
  const key = randomUUID();
  for (const command of ['ooosplat-e2e', 'splatstudio-e2e'] as const) {
    for (const json of [false, true]) {
      const reply = await app.runCli([...(json ? ['--json'] : []), '--lang', 'zh-CN', 'control', 'heartbeat',
        '--control-revision', '1', '--agent-session=' + key + ' '], command);
      expect(reply.code).toBe(2);
      expect(reply.stdout + reply.stderr).not.toContain(key);
      expect(reply.stderr).toContain('重新连接');
    }
  }
  for (const lang of ['en', 'zh-CN']) {
    const r = await app.runCli(['project', 'inspect', randomUUID(), '--lang', lang, '--json'], 'ooosplat-e2e');
    expect(r.code).toBe(1);
    expect(JSON.parse(r.stderr)).toMatchObject({ code: 'PROJECT_NOT_FOUND', details: { nextAction: 'project list' },
      message: expect.stringContaining(lang === 'en' ? 'Project not found' : '未找到项目') });
  }
  await refused(app, request('project', 'create', '--name', 'ignored'), 'INVALID_ARGUMENT');
  expect((await cli(app, ['project', 'list'])).projects).toEqual([]);
});

test('project inspect distinguishes an invalid ID, missing storage and missing metadata', async ({ app }) => {
  const malformed = await app.runCli(['--json', 'project', 'inspect', 'typo'], 'ooosplat-e2e');
  expect(malformed.code).toBe(2);
  expect(JSON.parse(malformed.stderr)).toMatchObject({
    code: 'INVALID_ARGUMENT', details: { reason: 'projectIdFormat', nextAction: 'project list' },
  });
  const { projectId, projectPath } = await cli(app, ['project', 'create', '--name', '临时项目']);
  const args = ['project', 'inspect', projectId];
  expect((await cli(app, args)).project.retraining).toMatchObject({ canRetrain: false, reason: 'STEP_PROJECT' });
  const relative = path.relative(await realpath(app.root), await realpath(projectPath));
  expect(relative && !path.isAbsolute(relative) && !relative.startsWith('..')).toBe(true);
  for (const [file, code] of [
    [path.join(projectPath, 'project.json'), 'PROJECT_INVALID'], [projectPath, 'PROJECT_UNAVAILABLE'],
  ] as const) {
    const parked = path.join(app.root, randomUUID());
    await rename(file, parked);
    try {
      await refused(app, args, code);
    } finally {
      await rename(parked, file);
    }
    expect((await cli(app, args)).project.id).toBe(projectId);
  }
});

test.describe('small photo set consent', () => {
  test.use({ scenario: { name: 'cli-small-photo-warning', inputs: [{ ...photos, count: 12 }] } });

  test('both entry points explain the count, alternative and explicit confirmation without creating a project', async ({ app }) => {
    const [input] = (await app.snapshot()).inputs;
    const generate = runArgs(app, input);
    const inspection = await cli(app, [...generate, '--inspect']);
    await refused(app, request(...generate, '--inspect'), 'INVALID_ARGUMENT');
    expect(inspection.smallPhotoSetConfirmation).toMatchObject({
      imageCount: 12, recommendedCount: 30, confirmationFlag: '--accept-small-image-warning',
    });
    const sfm = ['sfm', '--input', input, '--new-project', '少图预检', '--output', path.join(app.root, 'sfm')];
    for (const args of [['--dry-run', ...generate], request(...generate), ['--dry-run', ...sfm]]) {
      for (const lang of ['zh-CN', 'en']) {
        const reply = await app.runCli(['--json', '--lang', lang, ...args], 'ooosplat-e2e');
        expect(reply.code).toBe(1);
        const error = JSON.parse(reply.stderr);
        expect(error).toMatchObject({ code: 'CONFIRMATION_REQUIRED', details: {
          reason: 'smallImages', imageCount: 12, recommendedCount: 30,
          canContinueAfterConfirmation: true, confirmationFlag: '--accept-small-image-warning',
          vggtMu: { suggested: true, requiresCompatibilityCheck: true },
        } });
        expect(error.message).toContain(lang === 'en' ? 'consent' : '用户确认');
        expect(error.message).toContain('VGGT-μ');
        // A real submission also identifies the failed operation. It must
        // not change the confirmation data shared with the read-only paths.
        const { operationId, ...consent } = error.details;
        if (args.includes('--dry-run')) expect(operationId).toBeUndefined();
        else expect(operationId).toMatch(/^[0-9a-f-]{36}$/);
        expect(consent).toEqual(inspection.smallPhotoSetConfirmation);
      }
    }
    await cli(app, ['--dry-run', ...generate, '--accept-small-image-warning']);
    expect((await cli(app, ['project', 'list'])).projects).toEqual([]);
    expect((await cli(app, ['task', 'list'])).operations).toEqual([]);
    expect(trains(await app.snapshot())).toEqual([]);
  });
});

async function reopen(app: NativeApp) {
  await idle(app);
  await app.page.locator('.topbar .window-controls').getByRole('button', { name: '关闭', exact: true }).click();
  await expect.poll(() => app.process?.exitCode, { timeout: 15_000 }).toBe(0);
  await app.stop();
  await app.start();
  await idle(app);
}

test.describe('03-09 project and execution views', () => {
  test.use({ scenario: { name: 'desktop-project-history', inputs,
    barriers: [{ id: 'B', task: 2, operation: 'training', boundary: 'partial' }] } });
  test('a second CLI run preserves the focused alias and can be selected and stopped from its own detail', async ({ app }) => {
    const [first, second] = (await app.snapshot()).inputs;
    const a = await cli(app, request(...runArgs(app, first)));
    const root = app.project(await completed(app, a.taskId), a.taskId).path;
    const original = await sha(path.join(root, 'final.ply'));
    await app.selectTask(a.taskId);
    const row = projectRow(app, a.projectId);
    await expect(row).toHaveAttribute('data-task-id', a.taskId);
    await expect(app.page.locator('.completed-task-group .project-row[data-project-id="' + a.projectId + '"]')).toBeVisible();
    await row.getByRole('button', { name: '重命名', exact: true }).click();
    const edit = row.getByRole('textbox', { name: '记录名称', exact: true });
    const alias = 'A 尚未提交的名称';
    await edit.fill(alias);
    const b = await cli(app, request('--no-wait', ...runArgs(app, second)));
    const hit = await app.waitHit('B');
    expect(hit.scope).toMatchObject({ taskId: b.taskId, runId: b.runId });
    const secondId = app.task(await app.snapshot(), b.taskId).project_id;
    expect(secondId).not.toBe(a.projectId);
    await expect(app.page.locator('.new-task-group .project-row[data-task-id="' + b.taskId + '"]'))
      .toHaveAttribute('data-project-id', secondId);
    await expect(edit).toBeFocused();
    await expect(edit).toHaveValue(alias);
    await expect(row).toHaveAttribute('aria-pressed', 'true');
    await row.getByRole('button', { name: '保存', exact: true }).click();
    await expect(row.getByRole('button', { name: alias, exact: true })).toBeVisible();
    const onlyRun = async (ref: TaskRef, projectId: string, status: 'completed' | 'cancelled') => {
      const history = await openProjectHistory(app, projectId, ref.taskId);
      await expectPhotoTimeline(app, ref, status);
      await expectCollapsedSteps(app);
      await expect(history.locator('.by-agent')).toHaveCount(0);
      await expectLogScope(app, '任务日志');
    };
    await onlyRun(a, a.projectId, 'completed');
    await expectTaskConfiguration(app, a.taskId, 'photos', 'fast');
    await expandStep(runSteps(app, a, 'extractingFeatures'));
    const features = await expectLogScope(app, '步骤日志 · 特征提取');
    await expect(features).toContainText('正在提取画面信息');
    await expect(features).not.toContainText('[BrushGpu]');
    await expectControlBar(app);
    await expect(stopAction(app)).toHaveCount(0);
    const group = app.page.locator('.projects-pane .new-task-group .group-toggle');
    await group.click();
    await expect(projectRow(app, secondId)).toBeHidden();
    await openProjectHistory(app, secondId, b.taskId);
    await expect(group).toHaveAttribute('aria-expanded', 'true');
    await expectTaskConfiguration(app, b.taskId, 'second', 'fast');
    const running = runSteps(app, b, 'trainingSplats');
    await expect(running).toHaveClass(/\bactive\b/);
    await expandStep(running);
    await expect(stepButton(running)).toBeFocused();
    await expectPhotoTimeline(app, b, 'running');
    await expect(stepButton(running).locator('.by-agent')).toHaveCount(0);
    await expect(runSteps(app, a)).toHaveCount(0);
    const training = await expectLogScope(app, '步骤日志 · Splat 训练');
    await expect(training).toContainText('[BrushGpu]');
    await expect(training).not.toContainText('正在提取画面信息');
    await expectCleanHistory(app, b.taskId, b.runId, secondId);

    // Returning to A must never offer an action that stops B.
    await onlyRun(a, a.projectId, 'completed');
    await expect(runSteps(app, b)).toHaveCount(0);
    const stop = stopAction(app);
    await expect(stop).toHaveCount(0);
    await openProjectHistory(app, secondId, b.taskId);
    await expect(running).toHaveAttribute('data-status', 'running');
    await expect(stop).toHaveAccessibleName('取消任务并终止所有进程');
    await expect(stop).toBeEnabled();
    await stop.click();
    const done = await app.waitTerminal('cancelled', b.taskId);
    expect(app.task(done, a.taskId)).toMatchObject({ status: 'completed', run_id: a.runId });
    expect(done.lifecycle.hits.find(h => h.id === hit.id)?.disposition).toBe('cancelled');
    await expect(projectRow(app, secondId)).toHaveAttribute('aria-pressed', 'true');
    await expect(stop).toHaveCount(0);
    await expect(app.page.locator('.unfinished .project-row[data-project-id="' + secondId + '"]')).toBeVisible();
    await app.page.locator('.projects-pane .pane-header').getByRole('button', { name: '刷新', exact: true }).click();
    await onlyRun(b, secondId, 'cancelled');
    await app.page.reload();
    await expect(app.page.locator('.workspace[data-history-ready="true"]')).toBeVisible();
    await onlyRun(a, a.projectId, 'completed');
    await onlyRun(b, secondId, 'cancelled');
    await reopen(app);
    await onlyRun(b, secondId, 'cancelled');
    const cancelled = await expectTaskConfiguration(app, b.taskId, 'second', 'fast');
    await expect(cancelled.locator('.generation-gpu-value')).toContainText('E2E GPU 0');
    await onlyRun(a, a.projectId, 'completed');
    await expect(app.page.locator('.live-process .live-heading .mono')).toHaveText('100.0%');
    const taskLog = await expectLogScope(app, '任务日志');
    await expect(taskLog.locator('.log-line').first()).toBeVisible();
    await expect(taskLog).toContainText('正在提取画面信息');
    await expect(taskLog).toContainText('[BrushGpu]');
    await expect(runSteps(app, b)).toHaveCount(0);
    const restored = projectRow(app, a.projectId);
    await expect(restored.getByRole('button', { name: alias, exact: true })).toBeVisible();
    expect(await sha(path.join(root, 'final.ply'))).toBe(original);
  });
});

test('03-10 both isolated CLI names fail authentication before querying the desktop with a foreign token', async ({ app }) => {
  const owner = await readFile(path.join(app.root, '.owner'), 'utf8');
  expect(path.dirname(app.root)).toBe(path.resolve('.cache/e2e/runs'));
  expect(owner.length === 36 && path.basename(app.root).endsWith('-' + owner)).toBe(true);
  const foreign = randomUUID();
  expect(foreign !== owner).toBe(true);
  const temp = path.join(app.root, 'temp');
  const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^OOOSPLAT_/i.test(k)));
  const before = await desktop(app);
  // Both overrides are mandatory, even for a rejection test. No PATH fallback.
  for (const name of ['ooosplat-e2e', 'splatstudio-e2e'] as const) {
    const exe = e2eExecutable(name);
    expect(path.basename(exe)).toBe(name + '.exe');
    const result = await promisify(execFile)(exe, ['--json', 'task', 'list'], {
      cwd: app.root, windowsHide: true, encoding: 'utf8',
      env: { ...env, TEMP: temp, TMP: temp, TMPDIR: temp, OOOSPLAT_E2E_ROOT: app.root, OOOSPLAT_E2E_TOKEN: foreign },
    }).then(() => { throw new Error('Foreign CLI token was accepted'); },
      (error: { code: number; stdout: string; stderr: string }) => error);
    expect(result.code).toBe(1);
    expect(result.stdout).toBe('');
    expect(JSON.parse(result.stderr).code).toBe('CLIENT_AUTH_FAILED');
    expect(result.stderr.includes(owner) || result.stderr.includes(foreign)).toBe(false);
  }
  expect(await desktop(app)).toEqual(before);
  expect((await cli(app, ['task', 'list'])).tasks).toEqual([]);
});

test.describe('03-10 / 04-07 mask grant and checkpoint', () => {
  test.use({ scenario: { name: 'desktop-mask-scope', inputs: [
    photos, { ...photos, name: 'withdrawn-mask', alpha: true, transparent: true },
  ] } });
  test('retaining the photos alone does not grant access to the masked task or its frozen run', async ({ app }) => {
    const [source, mask] = (await app.snapshot()).inputs;
    const client = await connectNativeMcp(app);
    const visible = await cli(app, request(...runArgs(app, source), '--stop-after', 'masks'));
    expect(visible.status).toBe('waiting');
    const material = { mode: 'materials', items: [{
      id: 'photos', projection: 'perspective', source: { kind: 'imageFolder', path: source },
      masks: { background: null, foreground: { kind: 'external', source: { kind: 'imageFolder', path: mask } } },
    }] };
    const options = { inputs: material, quality: 'fast', generation_policy: { geometryAssistanceEnabled: false } };
    const inspection = await client.call('inspect_generation_input', options);
    const creation = {
      ...options, client_request_id: randomUUID(), stop_after: 'masks', answers: {},
      preflight_id: inspection.preflight_id, input_source_identity: inspection.input_source_identity,
      gpu_selection: { localDeviceId: 'e2e-gpu-0', deviceKind: 'discreteGpu', selectionConfidence: 'ordered' },
    };
    const created = await client.call('create_generation_task', creation);
    const query = { task_id: created.task_id };
    const run = await client.call('start_task', query);
    expect(run).toMatchObject({ ...query, accepted: true, run_id: expect.any(String) });
    await expect.poll(async () => app.task(await app.snapshot(), query.task_id).status, { timeout: 60_000 }).toBe('waiting');
    await idle(app);
    const before = await app.snapshot();
    const project = app.project(before, query.task_id);
    const prepared = project.state.inputs.sources[0].maskPreparation;
    expect(Object.keys(prepared.views)).toHaveLength(30);
    for (const name of project.state.inputs.sources[0].names) {
      expect(prepared.views[name].foregroundSha256).toMatch(/^[a-f0-9]{64}$/);
    }
    expect(await client.call('get_task_status', query)).toMatchObject({ run_id: run.run_id, status: 'waiting' });
    const state = path.join(project.path, 'state.json');
    const saved = await sha(state);
    const { settings } = await app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('get_mcp_settings'));
    const authorize = async (inputRoots: string[]) => {
      const result = await app.page.evaluate(settings =>
        (window as any).__TAURI_INTERNALS__.invoke('set_mcp_settings', { settings }),
      { enabled: true, port: settings.port, inputRoots });
      const endpoint = 'http://127.0.0.1:' + settings.port + '/mcp';
      expect(result).toMatchObject({ listening: true, address: endpoint });
      const next = new McpClient(endpoint);
      await next.initialize();
      return next;
    };
    const limited = await authorize([source]);
    const page = await limited.call('list_tasks', { limit: 1 });
    expect(page.tasks).toMatchObject([{ task_id: visible.taskId, run_id: visible.runId }]);
    expect(page).toMatchObject({ next_cursor: null, has_more: false });
    expect(JSON.stringify(page)).not.toContain(query.task_id);
    await expect(limited.call('list_tasks', { cursor: query.task_id })).rejects.toThrow(/INVALID_CURSOR/);
    const ids = { ...query, run_id: run.run_id };
    const resume = { ...query, expected_run_id: run.run_id };
    for (const [name, args] of [
      ['get_task_status', query], ['read_task_logs', ids], ['cancel_task', ids], ['resume_task', resume],
      ['start_task', { ...query, retry_failed_run_id: run.run_id }],
      ['create_generation_task', creation],
    ] as const) {
      const denial = await limited.call(name, args).then(() => { throw new Error(name + ' accepted a revoked task'); },
        (error: Error) => error.message);
      expect(denial).toContain('PATH_NOT_AUTHORIZED');
      expect(denial).not.toContain(path.basename(mask));
      expect(denial).not.toContain(path.basename(project.path));
    }
    expect(await sha(state)).toBe(saved);
    const blocked = await app.snapshot();
    expect(app.task(blocked, query.task_id)).toEqual(app.task(before, query.task_id));
    expect(blocked.calls).toEqual(before.calls);
    const restored = await authorize([source, mask]);
    const receipt = await restored.call('resume_task', resume);
    expect(receipt).toMatchObject({ ...query, accepted: true });
    expect(receipt.run_id).not.toBe(run.run_id);
    const done = await completed(app, query.task_id);
    expect(app.task(done, visible.taskId)).toMatchObject({ status: 'waiting', run_id: visible.runId });
    const after = app.project(done, query.task_id).state;
    expect(after.inputs.sources[0].maskPreparation).toEqual(prepared);
    expect(after.brushTraining.fineSplatBudget.effectivePixels).toBe(30 * 30 * 32);
    expect(trains(done)).toHaveLength(1);
    expect(trains(done)[0].args).toContain('--foreground-masks');
  });
});

test('03-11 / 04-09 an SPZ decision holds the slot, cancellation invalidates its confirmation and never retrains', async ({ app }) => {
  const [source, second] = (await app.snapshot()).inputs;
  const client = await connectNativeMcp(app);
  const a = await cli(app, request(...runArgs(app, source)));
  const before = await completed(app, a.taskId);
  const root = app.project(before, a.taskId).path;
  const model = path.join(root, 'final.ply'), digest = await sha(model);
  // Use a genuine saved edit beyond SPZ fixed-point range, not a synthetic
  // confirmation event. The private project and the original PLY stay distinct.
  const transform = { position: [5000, 0, 0], rotation: [0, 0, 0], scale: 1 };
  expect(await app.page.evaluate(payload =>
    (window as any).__TAURI_INTERNALS__.invoke('save_gaussian_transform', payload),
  { projectId: a.projectId, transform })).toEqual(transform);
  const requestA = { project_id: a.projectId, format: 'spz', client_request_id: randomUUID() };
  await expect.poll(async () => (await client.call('get_app_status', {})).model_export)
    .toMatchObject({ executor_ready: true, busy: false });
  const start = await client.call('start_model_export', requestA);
  const id = { export_id: start.export_id };
  const status = () => client.call('get_model_export_status', id);
  await expect.poll(status, { timeout: 30_000 }).toMatchObject({ phase: 'awaiting_confirmation' });
  const pending = await status();
  const confirm = { ...id, confirmation_id: pending.confirmation.confirmation_id, accepted: true };
  expect(Number.isSafeInteger(confirm.confirmation_id)).toBe(true);
  expect(await client.call('start_model_export', requestA)).toMatchObject({ ...id, phase: 'awaiting_confirmation' });
  const pendingExports = (await desktop(app)).operations.filter(o => o.kind === 'export');
  expect(pendingExports).toEqual([expect.objectContaining({
    projectId: a.projectId, source: 'mcp', status: 'running', summary: 'SPZ',
  })]);
  await refused(app, request('--no-wait', ...runArgs(app, second)), 'TASK_BUSY');
  await refused(app, request('--no-wait', 'export', '--project-id', a.projectId, '--format', 'ply'), 'TASK_BUSY');
  // The SPZ question is still a live operation even though its worker is idle.
  const material = app.project(before, a.taskId).state.inputs.request.items[0];
  expect(material.identity).toBeTruthy();
  const competing = await app.page.evaluate(async ({ reshoot, batch, controlRevision }) => {
    const core = (window as any).__TAURI_INTERNALS__;
    const channel = core.transformCallback(() => {});
    async function attempt(name: string, args: unknown) {
      try { await core.invoke(name, args); return 'unexpected success'; }
      catch (error) { return (error as {code?: string}).code; }
    }
    try {
      return await Promise.all([
        attempt('start_gui_reshoot', { request: reshoot, controlRevision }),
        attempt('mask_batch', { request: batch, onProgress: '__CHANNEL__:' + channel, controlRevision }),
      ]);
    } finally { core.unregisterCallback(channel); }
  }, {
    reshoot: { sourceProjectId: a.projectId, reshootPath: second, inputType: 'images',
      projectsRoot: path.join(app.root, 'projects'), quality: 'fast' },
    batch: { id: randomUUID(), session: randomUUID(), source: material.source, identity: material.identity,
      frames: [0, 1], recipe: { version: 1, positive: [[5000, 5000]], negative: [], strokes: [] }, foreground: true },
    controlRevision: (await desktop(app)).revision,
  });
  expect(competing).toEqual(['TASK_BUSY', 'TASK_BUSY']);
  expect((await app.snapshot()).calls).toEqual(before.calls);
  await expect(client.call('confirm_model_export', { ...confirm, confirmation_id: confirm.confirmation_id + 1 }))
    .rejects.toThrow(/STALE_CONFIRMATION/);
  expect(await status()).toEqual(pending);
  await client.call('cancel_model_export', id);
  await expect.poll(status).toMatchObject({ phase: 'cancelled', confirmation: null, result: null });
  await idle(app);
  await expect(client.call('confirm_model_export', confirm)).rejects.toThrow(/STALE_CONFIRMATION/);
  expect(await client.call('start_model_export', requestA)).toMatchObject({ ...id, phase: 'cancelled' });
  expect((await desktop(app)).operations.filter(o => o.kind === 'export')).toEqual([expect.objectContaining({
    projectId: a.projectId, operationId: pendingExports[0].operationId, source: 'mcp', status: 'cancelled',
  })]);
  const exports = path.join(root, 'exports');
  if ((await readdir(root)).includes('exports')) expect(await readdir(exports)).toEqual([]);
  const exported = await cli(app, request('export', '--project-id', a.projectId, '--format', 'ply'));
  expect(exported).toMatchObject({ status: 'completed', result: { format: 'ply', projectId: a.projectId, splatCount: 64 } });
  expect(path.dirname(exported.result.path)).toBe(exports);
  expect(await readdir(exports)).toEqual([path.basename(exported.result.path)]);
  const journal = await cli(app, ['project', 'inspect', a.projectId]);
  expect(journal.operations).toHaveLength(2);
  expect(journal.operations).toContainEqual(expect.objectContaining({
    operationId: exported.operationId, source: 'cli', status: 'completed', output: exported.result.path,
  }));
  expect(await sha(model)).toBe(digest);
  const after = await app.snapshot();
  expect(after.tasks).toEqual(before.tasks);
  expect(trains(after)).toEqual(trains(before));
});

const list = (app: NativeApp, ref: TaskRef) => cli(app, ['artifact', 'list', '--task-id', ref.taskId]);
const create = (ref: TaskRef) => ['artifact', 'create', ...bind(ref), '--matching', 'sequential'];
async function reconstructed(app: NativeApp) {
  const [source] = (await app.snapshot()).inputs;
  const ref = await cli(app, request(...runArgs(app, source), '--stop-after', 'reconstruction'));
  expect(ref.status).toBe('waiting');
  await idle(app);
  const root = app.project(await app.snapshot(), ref.taskId).path;
  const state = path.join(root, 'state.json');
  const camera = path.join(root, 'work/colmap/authoritative/cameras.bin');
  const base = await list(app, ref);
  expect(base).toMatchObject({ revision: 0, candidates: [{ status: 'active', id: base.active }] });
  return { ref, root, state, base, camera, digest: await sha(camera) };
}

test('04-08 a modified candidate receipt cannot be inspected or adopted over the verified reconstruction', async ({ app }) => {
  const { ref, root, state, camera, digest, base } = await reconstructed(app);
  const { result } = await cli(app, request(...create(ref)));
  expect(result).toMatchObject({ revision: 1, status: 'candidate' });
  await idle(app);
  const saved = await sha(state);
  const entries = (await json(state)).inputs.stageControl.candidates.entries;
  const record = entries.find((entry: { info: { id: string } }) => entry.info.id === result.id);
  expect(record.receipt).toMatch(/^[\da-f]{8}(-[\da-f]{4}){3}-[\da-f]{12}$/);
  const file = path.join(root, 'work', 'sfm-receipt-' + record.receipt.replaceAll('-', '') + '.json');
  const relative = path.relative(await realpath(app.root), await realpath(file));
  expect(!path.isAbsolute(relative) && relative.split(path.sep)[0] === 'projects').toBe(true);
  const stat = await lstat(file);
  expect(stat.isFile() && !stat.isSymbolicLink() && stat.nlink === 1).toBe(true);
  expect(await sha(file)).toBe(record.sha256);
  // Still valid JSON. The digest alone must prevent use of this private copy.
  await writeFile(file, '\n', { flag: 'a' });
  expect(await sha(file)).not.toBe(record.sha256);
  await refused(app, ['artifact', 'inspect', result.id, '--task-id', ref.taskId], 'ARTIFACT_INVALID');
  await refused(app, ['artifact', 'adopt', result.id, ...bind(ref), '--revision', '1'], 'ARTIFACT_INVALID');
  await idle(app);
  expect(await sha(state)).toBe(saved);
  expect(await sha(camera)).toBe(digest);
  const current = await app.snapshot();
  expect(app.task(current, ref.taskId)).toMatchObject({ status: 'waiting', substage: 'reconstruction', project_id: base.active });
  expect(current.calls.filter(c => c.operation === 'mapper')).toHaveLength(2);
  expect(trains(current)).toHaveLength(0);
  expect(await readdir(root)).not.toContain('final.ply');
});

test.describe('04-09 interrupted alternative', () => {
  test.use({ scenario: { name: 'desktop-cancel-candidate', inputs, faults: [
    { operation: 'colmap:mapper', occurrence: 2, outcome: 'success', gate: 'alternative' },
  ] } });
  test('stopping the alternative leaves the original waiting run usable after restart', async ({ app }) => {
    const { ref, state, base, camera, digest } = await reconstructed(app);
    const saved = await sha(state);
    const op = await cli(app, request('--no-wait', ...create(ref)));
    await expect.poll(async () => (await app.snapshot()).pending).toContain('alternative');
    expect(await desktop(app)).toMatchObject({ active: op.operationId });
    await cli(app, ['task', 'cancel', op.operationId]);
    await idle(app);
    expect((await desktop(app)).operations).toContainEqual(expect.objectContaining({
      operationId: op.operationId, kind: 'candidate', status: 'cancelled',
    }));
    const stopped = await app.snapshot();
    expect(stopped.pending).not.toContain('alternative');
    expect(trains(stopped)).toHaveLength(0);
    expect(await sha(state)).toBe(saved);
    expect(await sha(camera)).toBe(digest);
    await reopen(app);
    expect(await list(app, ref)).toEqual(base);
    expect(app.task(await app.snapshot(), ref.taskId)).toMatchObject({ run_id: ref.runId, status: 'waiting' });
    const result = await cli(app, request('task', 'resume', ref.taskId, '--run-id', ref.runId));
    expect(result.status).toBe('completed');
    const done = await completed(app, ref.taskId);
    expect(done.calls.filter(c => c.operation === 'mapper').map(c => c.outcome)).toEqual(['success', 'cancelled']);
    expect(trains(done)).toHaveLength(1);
    expect(await sha(camera)).toBe(digest);
  });
});

test.describe('03-12 CLI alias continuity', () => {
  test.use({ scenario: { name: 'desktop-cross-alias-oom', inputs, faults: [
    { operation: 'brush:train', occurrence: 1, outcome: 'oom' },
    { operation: 'brush:train', occurrence: 2, outcome: 'success', trainingIteration: 137, gate: 'retry-active' },
    { operation: 'brush:train', occurrence: 3, outcome: 'oom' },
  ] } });
  test('resuming under the new name cannot reset the device or replenish a consumed OOM retry', async ({ app }) => {
    const [source] = (await app.snapshot()).inputs;
    const ref = await cli(app, request('--no-wait', ...runArgs(app, source)), true);
    await expect.poll(async () => (await app.snapshot()).pending, { timeout: 60_000 }).toContain('retry-active');
    await cli(app, ['task', 'cancel', ref.taskId, '--run-id', ref.runId]);
    const stopped = await app.waitTerminal('cancelled', ref.taskId);
    const checkpoint = app.project(stopped, ref.taskId).state.brushTraining;
    expect(checkpoint).toMatchObject({ oomRetryUsed: true, oomRetryStarted: true, oomRetrySourceCount: 1000,
      resolved: { preset: { maxSplats: 800 } } });
    const first = app.task(stopped, ref.taskId);
    expect(first.gpu_selection.localDeviceId).toBe('e2e-gpu-0');
    await reopen(app);
    const next = await cli(app, request('--no-wait', 'task', 'resume', ref.taskId, '--run-id', ref.runId));
    expect(next.runId).not.toBe(ref.runId);
    const failed = await app.waitTerminal('failed', ref.taskId);
    await idle(app);
    const task = app.task(failed, ref.taskId);
    expect(task).toMatchObject({ run_id: next.runId, project_id: first.project_id, gpu_selection: first.gpu_selection });
    expect(task.runs.map((r: any) => r.run_observations.oomRetryStarts)).toEqual([1, 0]);
    const attempts = trains(failed);
    expect(attempts).toHaveLength(3);
    expect(flags(attempts[2].args)).toEqual(flags(attempts[1].args));
    expect(flags(attempts[2].args)['--max-splats']).toBe('800');
    const devices = attempts.map(c => Object.fromEntries(c.environment).CUBECL_WGPU_DEFAULT_DEVICE);
    expect(devices).toEqual(['DiscreteGpu(0)', 'DiscreteGpu(0)', 'DiscreteGpu(0)']);
    expect(failed.calls.filter(c => c.operation === 'mapper')).toHaveLength(1);
    const project = app.project(failed, ref.taskId);
    expect(project.state.brushTraining).toMatchObject({ oomRetryUsed: true, oomRetryStarted: true,
      resolved: checkpoint.resolved, oomRetrySourceCount: checkpoint.oomRetrySourceCount });
    expect(await readdir(project.path)).not.toContain('final.ply');
    const history = await openTaskHistory(app, ref.taskId);
    const training = history.locator('li.execution-row[data-stage="trainingSplats"]');
    await expectTaskConfiguration(app, ref.taskId, 'photos', 'fast');
    await expect.poll(() => training.evaluateAll(rows => rows.map(row => row.getAttribute('data-run-id'))))
      .toEqual([ref.runId, ref.runId, next.runId]);
    await expectCollapsedSteps(app);
    await expect(training.locator('.execution-title')).toHaveText(['Splat 训练', 'Splat 训练', 'Splat 训练']);
    for (const [run, status] of [[ref, 'cancelled'], [next, 'failed']] as const) {
      const last = lastRunStep(app, run);
      await expect(last).toHaveAttribute('data-stage', 'trainingSplats');
      await expect(last).toHaveAttribute('data-source', 'cli');
      await expect(last).toHaveAttribute('data-status', status);
    }
    const original = runSteps(app, ref, 'trainingSplats').first();
    const cancelled = runSteps(app, ref, 'trainingSplats').last();
    const failure = runSteps(app, next, 'trainingSplats');
    await expect(original).toHaveAttribute('data-status', 'interrupted');
    await expandStep(original);
    const oldLog = await expectLogScope(app, '步骤日志 · Splat 训练');
    // The retry announcement precedes the second Brush process. Only that
    // second process reports iteration 137. The third starts in a new run.
    await expect(oldLog).toContainText('[BrushRetry]');
    await expect(oldLog).not.toContainText('137/');
    await expandStep(cancelled);
    await expect(stepButton(original)).toHaveAttribute('aria-expanded', 'false');
    const retryLog = await expectLogScope(app, '步骤日志 · Splat 训练');
    await expect(retryLog).toContainText('137/');
    await expect(retryLog).not.toContainText('[BrushRetry]');
    await expandStep(failure);
    await expect(stepButton(cancelled)).toHaveAttribute('aria-expanded', 'false');
    const failedLog = await expectLogScope(app, '步骤日志 · Splat 训练');
    await expect(failedLog).toContainText('[BrushGpu]');
    await expect(failedLog).not.toContainText('[BrushRetry]');
    await expect(failedLog).not.toContainText('137/');
    await expectCleanHistory(app, ref.taskId, ref.runId, next.runId, first.project_id);
    await stepButton(failure).click();
    await expectCollapsedSteps(app);
    await expectLogScope(app, '任务日志');
    await expect(app.page.locator('.unfinished .project-row[data-task-id="' + ref.taskId + '"]')).toHaveCount(1);
  });
});

// Exercise the installed 0.9.2 wire shape (602411f), not just a different
// executable name. Only the private, stopped test client's copies are edited.
for (const ending of ['interrupted', 'cancelled'] as const) test.describe(`03-12 pre-desktop-control registry compatibility: ${ending}`, () => {
  test.use({ scenario: { name: `desktop-legacy-registry-${ending}`, inputs, faults: [
    { operation: 'brush:train', occurrence: 1, outcome: 'oom' },
    { operation: 'brush:train', occurrence: 2, outcome: 'success', gate: 'retry-active' },
    { operation: 'brush:train', occurrence: 3, outcome: 'oom' },
  ] } });
  test('reopens a legacy stopped writer without absorbing the independent CLI ledger or resetting training', async ({ app }) => {
    await app.chooseInputs([0], false);
    await app.quality('fast');
    await app.setGeometryAssistance(false);
    await app.generate(false);
    const ref = await app.reference();
    await expect.poll(async () => (await app.snapshot()).pending, { timeout: 60_000 }).toContain('retry-active');
    // The budget is committed before the second process. Its checkpoint
    // start bit is committed on return, independently of live observations.
    if (ending === 'cancelled') await app.cancelTask();
    const before = ending === 'cancelled' ? await app.waitTerminal('cancelled', ref.taskId) : await app.snapshot();
    const checkpoint = app.project(before, ref.taskId).state.brushTraining;
    expect(trains(before)).toHaveLength(2);
    expect(checkpoint).toMatchObject({ oomRetryUsed: true, oomRetryStarted: ending === 'cancelled',
      oomRetrySourceCount: 1000, resolved: { preset: { maxSplats: 800 } } });
    if (ending === 'interrupted') await app.crash();
    else await app.stop();

    const registryPath = path.join(app.root, 'app-data', 'tasks.json');
    const ledger = await json(registryPath);
    const task = ledger.tasks[ref.taskId];
    expect(task).toMatchObject({ run_id: ref.runId, source: 'gui' });
    expect(task.runs).toHaveLength(1);
    // A crash can race the registry flush of ProcessUpdate::Started. The
    // previous run must retain exactly the observation that reached disk.
    const savedRetryStarts = task.runs[0].run_observations.oomRetryStarts;
    expect(ending === 'cancelled' ? [1] : [0, 1]).toContain(savedRetryStarts);
    if (savedRetryStarts) expect(task.runs[0].run_observations.brushStarts).toBe(2);
    for (const key of ['agent_created', 'stop_after', 'requested_stop', 'delegation_revision']) delete task[key];
    for (const key of ['source', 'agent_created', 'stages', 'step_history', 'status', 'control_revision', 'operation_id']) {
      delete task.runs[0][key];
    }
    const project = await realpath(task.project_path);
    const relative = path.relative(await realpath(app.root), project);
    expect(relative.length > 0 && !path.isAbsolute(relative) && !relative.startsWith('..')).toBe(true);
    const stateFile = path.join(project, 'state.json');
    const source = await readFile(stateFile, 'utf8');
    const oldState = JSON.parse(source);
    expect(oldState.generationPolicy.version).toBe(9);
    expect(oldState.inputs.stageControl).toBeUndefined();
    expect(oldState.inputs.maskAwareGeometry).toBe(true);
    // Do not reserialize state via Number: the artifact identity covers
    // modifiedNanos (u64). Remove exactly one new flag, preserving every
    // byte of the original manifests and their timestamps.
    const legacyState = source.replace(/"maskAwareGeometry"\s*:\s*true\s*,/, '');
    delete oldState.inputs.maskAwareGeometry;
    expect(JSON.parse(legacyState)).toEqual(oldState);
    const legacyDir = path.join(path.dirname(project), '.cli-task-records');
    await mkdir(legacyDir);
    const legacyFile = path.join(legacyDir, 'tasks.json');
    const otherId = randomUUID();
    const foreign = { ...task, source: 'cli', task_id: otherId, client_request_id: 'old-cli-only' };
    await writeFile(legacyFile, JSON.stringify({ tasks: { [otherId]: foreign } }), { flag: 'wx' });
    const legacyHash = await sha(legacyFile);
    for (const [file, data] of [[registryPath, JSON.stringify(ledger)], [stateFile, legacyState]] as const) {
      expect((await lstat(file)).isFile()).toBe(true);
      await writeFile(file, data, { flag: 'w' });
    }
    await app.start();
    await idle(app);
    await expect.poll(async () => app.task(await app.snapshot(), ref.taskId).status).toBe(ending);
    const restored = await app.snapshot();
    expect(restored.tasks.map(t => t.task_id)).toEqual([ref.taskId]);
    const first = app.task(restored, ref.taskId);
    expect(first).toMatchObject({ source: 'gui', run_id: ref.runId, project_id: task.project_id, gpu_selection: task.gpu_selection });
    expect(trains(restored)).toHaveLength(2);
    expect(app.project(restored, ref.taskId).state.brushTraining).toEqual(checkpoint);
    const result = await cli(app, request('--no-wait', 'task', 'resume', ref.taskId, '--run-id', ref.runId));
    expect(result.runId).not.toBe(ref.runId);
    const final = await app.waitTerminal('failed', ref.taskId);
    await idle(app);
    expect(final.tasks.map(t => t.task_id)).toEqual([ref.taskId]);
    const current = app.task(final, ref.taskId);
    expect(current.gpu_selection).toEqual(task.gpu_selection);
    expect(current.runs.map((r: any) => r.run_observations.oomRetryStarts)).toEqual([
      savedRetryStarts, ending === 'cancelled' ? 0 : 1,
    ]);
    const calls = trains(final);
    expect(calls).toHaveLength(3);
    expect(flags(calls[2].args)).toEqual(flags(calls[1].args));
    expect(flags(calls[2].args)['--max-splats']).toBe('800');
    expect(final.calls.filter(c => c.operation === 'mapper')).toHaveLength(1);
    expect(await sha(legacyFile)).toBe(legacyHash);
    // Only an orderly stop guarantees the old journal contains both starts.
    // The 0.9.2 run has no saved step list, and the new run must stay separate.
    if (ending === 'cancelled') {
      const history = await openTaskHistory(app, ref.taskId);
      const training = history.locator('li.execution-row[data-stage="trainingSplats"]');
      await expect.poll(() => training.evaluateAll(rows => rows.map(row => row.getAttribute('data-run-id'))))
        .toEqual([ref.runId, ref.runId, result.runId]);
      await expect(lastRunStep(app, result)).toHaveAttribute('data-status', 'failed');
      await expectCollapsedSteps(app);
      await expandStep(runSteps(app, ref, 'trainingSplats').first());
      const legacyLog = await expectLogScope(app, '步骤日志 · Splat 训练');
      await expect(legacyLog).toContainText('[BrushRetry]');
      await expectCleanHistory(app, ref.taskId, ref.runId, result.runId, task.project_id);
    }
  });
});
