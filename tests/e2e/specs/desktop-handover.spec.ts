import { randomUUID } from 'node:crypto';
import { readdir } from 'node:fs/promises';
import path from 'node:path';
import type { DesktopSnapshot } from '../../../src/lib/desktopControl';
import { expect, test, type NativeApp, type Scenario, type TaskRef } from '../fixtures/native';
import {
  expectCleanHistory, expectControlBar, expectPhotoTimeline, expectTaskConfiguration, openProjectHistory,
  openTaskHistory, operationRow, projectIdPattern, projectRow, stepButton,
} from './desktop-projects';

const inputs: Scenario['inputs'] = [
  { name: 'photos-a', kind: 'images', count: 30 },
  { name: 'photos-b', kind: 'images', count: 30, width: 120, height: 80 },
  { name: 'photos-c', kind: 'images', count: 30, portrait: true },
  { name: '片段 01.mp4', kind: 'video', width: 160, height: 96, fps: 2, duration: 1.5 },
];
test.use({ scenario: { name: 'desktop-handover', inputs } });

type Lease = { session: string; revision: number; expiresInSeconds: number };
type Reply = Awaited<ReturnType<NativeApp['runCli']>>;
const top = (app: NativeApp) => app.page.locator('.topbar-actions').getByRole('group', { name: '全局控制权' });
const side = (app: NativeApp, agent: boolean) =>
  top(app).getByRole('button', { name: agent ? 'Agent 接管' : '人工接管', exact: true });
const snapshot = (app: NativeApp): Promise<DesktopSnapshot> =>
  app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('desktop_snapshot'));

async function selected(app: NativeApp, agent: boolean, revision: number) {
  await expect(side(app, agent)).toHaveAttribute('aria-pressed', 'true');
  await expect(side(app, !agent)).toHaveAttribute('aria-pressed', 'false');
  await expect(top(app)).toHaveAttribute('aria-busy', 'false');
  expect(await snapshot(app)).toMatchObject({ agent, revision });
}

async function switchIdle(app: NativeApp, agent: boolean) {
  const before = await snapshot(app);
  expect(before).toMatchObject({ agent: !agent, active: null, settling: false });
  await side(app, agent).click();
  await selected(app, agent, before.revision + 1);
  return before.revision + 1;
}

function success(reply: Reply) {
  expect(reply.code, reply.stderr).toBe(0);
  return JSON.parse(reply.stdout);
}

function rejected(reply: Reply, code: string) {
  expect(reply.code).toBe(1);
  expect(reply.stdout.trim()).toBe('');
  expect(JSON.parse(reply.stderr).code).toBe(code);
}

const cli = (app: NativeApp, args: string[], legacy = false) =>
  app.runCli(['--json', ...args], legacy ? 'splatstudio-e2e' : 'ooosplat-e2e');
const auth = (lease: Lease) => ['--agent-session', lease.session, '--control-revision', String(lease.revision)];
const connectArgs = (revision: number) => ['control', 'connect', '--control-revision', String(revision)];
const write = (args: string[], lease?: Lease, id: string = randomUUID()) =>
  ['--request-id', id, '--no-wait', ...(lease ? auth(lease) : []), ...args];

async function connect(app: NativeApp, revision: number) {
  const lease: Lease = success(await cli(app, connectArgs(revision)));
  expect(lease.revision).toBe(revision);
  expect(lease.expiresInSeconds).toBeGreaterThan(0);
  expect(typeof lease.session === 'string' && lease.session.length > 0).toBe(true);
  await expect(top(app)).toHaveAccessibleDescription(/Agent 已连接/);
  return lease;
}

async function disconnect(app: NativeApp, lease: Lease) {
  const result = await cli(app, ['control', 'disconnect', ...auth(lease)]);
  expect(result.code, result.stderr).toBe(0);
  await expect(top(app)).toHaveAccessibleDescription(/Agent 已离线/);
  expect(await snapshot(app)).toMatchObject({ agent: true, connected: false, offline: true, revision: lease.revision });
}

async function extractArgs(app: NativeApp, output: string) {
  return ['extract', (await app.snapshot()).inputs[3], path.join(app.root, output), '--quality', 'fast',
    '--new-project', '片段抽帧'];
}

async function generateArgs(app: NativeApp, index: number, lease?: Lease, extra: string[] = []) {
  return write(['generate', (await app.snapshot()).inputs[index], '--quality', 'fast',
    '--geometry-assistance', 'false', '--gpu', 'e2e-gpu-0', '--projects-root', path.join(app.root, 'projects'), ...extra], lease);
}

async function generate(app: NativeApp, index: number, lease?: Lease, extra: string[] = []): Promise<TaskRef> {
  const receipt = success(await cli(app, await generateArgs(app, index, lease, extra)));
  expect(receipt).toMatchObject({ taskId: expect.stringMatching(/\S/), runId: expect.stringMatching(/\S/) });
  return { taskId: receipt.taskId, runId: receipt.runId };
}

const command = (action: 'resume' | 'cancel', task: TaskRef) =>
  ['task', action, task.taskId, '--run-id', task.runId];

async function settled(app: NativeApp, task: TaskRef, status: 'completed' | 'cancelled' | 'waiting') {
  await expect.poll(async () => app.task(await app.snapshot(), task.taskId).status, { timeout: 60_000 }).toBe(status);
  await expect.poll(() => snapshot(app)).toMatchObject({ active: null, activeRunId: null, settling: false });
  const s = await app.snapshot();
  expect(app.task(s, task.taskId).run_id).toBe(task.runId);
  return s;
}

test('03-14 only the latest topbar choice grants a single connection, even across CLI names', async ({ app }) => {
  const initial = await snapshot(app);
  await selected(app, false, initial.revision);
  const extract = await extractArgs(app, 'denied');
  rejected(await cli(app, connectArgs(initial.revision)), 'CONTROL_NOT_GRANTED');
  const waiting = await switchIdle(app, true);
  await expect(top(app)).toHaveAccessibleDescription(/等待 Agent 连接/);
  rejected(await cli(app, write(extract), true), 'CONTROL_NOT_GRANTED');
  await switchIdle(app, false);
  rejected(await cli(app, connectArgs(waiting)), 'CONTROL_CHANGED');

  // A second click on the selected side must not create another epoch.
  await side(app, true).dblclick();
  const revision = waiting + 2;
  await selected(app, true, revision);
  const attempts = await Promise.all([false, true].map(legacy => cli(app, connectArgs(revision), legacy)));
  expect(attempts.map(r => r.code).sort()).toEqual([0, 1]);
  rejected(attempts.find(r => r.code === 1)!, 'AGENT_CONNECTED');
  const lease: Lease = success(attempts.find(r => r.code === 0)!);
  expect(lease.revision).toBe(revision);
  expect(success(await cli(app, ['control', 'status']))).toMatchObject({ agent: true, connected: true, revision });
  rejected(await cli(app, write(extract)), 'CONTROL_NOT_GRANTED');
  await disconnect(app, lease);
  const next = await connect(app, revision);
  expect(next.session === lease.session).toBe(false);
  rejected(await cli(app, write(extract, lease)), 'CONTROL_NOT_GRANTED');
  await switchIdle(app, false);
  await switchIdle(app, true);
  rejected(await cli(app, write(extract, next), true), 'CONTROL_CHANGED');
  expect(await snapshot(app)).toMatchObject({ active: null, operations: [], connected: false });
  const s = await app.snapshot();
  expect(s.tasks).toEqual([]);
  expect(s.projects).toEqual([]);
  expect(success(await cli(app, ['project', 'list'])).projects).toEqual([]);
  expect(s.calls.filter(c => ['extract', 'train', 'mapper'].includes(c.operation))).toEqual([]);
  expect(await readdir(app.root)).not.toContain('denied');
});

test('03-13 both choices remain usable at 140% in the minimum content viewport', async ({ app }) => {
  // Constrain only this WebView. Do not resize the system desktop or change its DPI.
  await app.page.setViewportSize({ width: 1100, height: 680 });
  await app.page.locator('.zoom-trigger').click();
  for (let n = 0; n < 4; n++) await app.page.locator('.zoom-controls > button').last().click();
  await expect(app.page.locator('.zoom-trigger')).toHaveText('140%');
  await app.page.locator('.zoom-trigger').click();
  for (const theme of ['light', 'dark']) {
    if (theme === 'dark') {
      await app.page.getByRole('button', { name: '设置', exact: true }).click();
      await app.page.getByRole('combobox', { name: '外观', exact: true }).selectOption('dark');
      await app.page.getByRole('button', { name: '关闭设置', exact: true }).click();
    }
    await expect(app.page.locator('html')).toHaveAttribute('data-theme', theme);
    for (const lang of ['zh-CN', 'en']) {
      await expect(app.page.locator('html')).toHaveAttribute('lang', lang);
      await expectControlBar(app);
      const pair = app.page.locator('.topbar-actions').getByRole('group', {
        name: lang === 'en' ? 'App control' : '全局控制权',
      });
      await expect(pair.getByRole('button')).toHaveCount(2);
      expect(await pair.evaluate(element => [...element.querySelectorAll('button')].every(button => {
        const rect = button.getBoundingClientRect();
        return innerWidth === 1100 && rect.left >= 0 && rect.right <= innerWidth
          && button.scrollWidth <= button.clientWidth + 1
          && button.contains(document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2));
      }))).toBe(true);
      await app.page.locator('.language-action').click();
    }
    await switchIdle(app, true);
    await switchIdle(app, false);
  }
});

test('03-13/15 one grant spans projects and standalone work, survives refresh but not restart', async ({ app }) => {
  const initial = await snapshot(app);
  expect((await app.snapshot()).tasks).toEqual([]);
  const revision = initial.revision + 1;
  await side(app, false).focus();
  await side(app, false).press('ArrowRight');
  await expect(side(app, true)).toBeFocused();
  await side(app, true).press('Space');
  await selected(app, true, revision);
  const lease = await connect(app, revision);
  const tasks: TaskRef[] = [];
  for (const index of [0, 1, 2]) {
    const task = await generate(app, index, lease);
    tasks.push(task);
    const state = await settled(app, task, 'completed');
    expect(app.task(state, task.taskId)).toMatchObject({ source: 'cli', agent_created: true });
    await app.selectTask(task.taskId);
    const config = await expectTaskConfiguration(app, task.taskId, inputs[index].name, { agent: 'fast' });
    await expect(config.locator('.generation-gpu-value')).toContainText('E2E GPU 0');
    await expect(config.locator('.generation-hardware-states, .generation-hardware-section [role="combobox"]')).toHaveCount(0);
    await selected(app, true, revision);
  }
  await app.page.locator('.language-action').click();
  const english = app.page.locator('.topbar-actions').getByRole('group', { name: 'App control' });
  await expect(english.getByRole('button', { name: 'Agent control', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await expect(english.getByRole('button', { name: 'Manual control', exact: true })).toBeVisible();
  await app.page.locator('.language-action').click();
  await selected(app, true, revision);

  // Let the no-wait caller exit, then recover the record via the other binary.
  const id = randomUUID();
  const args = write(await extractArgs(app, 'extracted'), lease, id);
  const receipt = success(await cli(app, args));
  expect(receipt.operationId).toMatch(/\S/);
  await expect.poll(() => snapshot(app)).toMatchObject({
    agent: true, revision, connected: true, active: null,
    operations: [{ operationId: receipt.operationId, source: 'cli', kind: 'extract', status: 'completed' }],
  });
  const done = await app.snapshot();
  expect(done.calls.filter(c => c.engine === 'ffmpeg' && c.operation === 'extract')).toHaveLength(1);
  const replay = success(await cli(app, args, true));
  const { projectId } = replay;
  expect(projectId).toMatch(projectIdPattern);
  expect(replay).toMatchObject({ operationId: receipt.operationId, status: 'completed', result: { projectId } });
  const projectIds = tasks.map(task => app.task(done, task.taskId).project_id);
  expect(new Set([...projectIds, projectId]).size).toBe(4);
  rejected(await cli(app, write(await extractArgs(app, 'conflict'), lease, id)), 'REQUEST_ID_CONFLICT');
  expect(await readdir(app.root)).not.toContain('conflict');
  expect((await app.snapshot()).calls).toEqual(done.calls);

  for (const task of tasks) {
    const history = await openTaskHistory(app, task.taskId);
    const stages = await expectPhotoTimeline(app, task, 'completed');
    await expect(history.locator('li.execution-row > button .by-agent')).toHaveText(stages.map(() => 'Agent'));
    await expect(operationRow(app, receipt.operationId)).toHaveCount(0);
  }
  const checkExtraction = async () => {
    const history = await openProjectHistory(app, projectId);
    await expect(history.locator('.execution-row')).toHaveCount(1);
    const row = operationRow(app, receipt.operationId);
    await expect(row).toBeVisible();
    await expect(row).toHaveAttribute('data-status', 'completed');
    await expect(row).toHaveAttribute('data-source', 'cli');
    await expect(row).toHaveAttribute('data-stage', 'extract');
    await expect(stepButton(row).locator('.by-agent')).toHaveText('Agent');
    await expectCleanHistory(app, projectId, receipt.operationId);
  };
  await checkExtraction();
  await app.page.reload();
  await expect(app.page.locator('.workspace[data-history-ready="true"]')).toBeVisible();
  await selected(app, true, revision);
  await checkExtraction();
  expect(await snapshot(app)).toMatchObject({ connected: true, offline: false });
  await app.stop();
  await app.start();
  const restarted = await snapshot(app);
  expect(restarted.revision).not.toBe(revision);
  expect(restarted).toMatchObject({ agent: false, connected: false, offline: false, active: null });
  await selected(app, false, restarted.revision);
  await checkExtraction();
  rejected(await cli(app, args), 'CONTROL_CHANGED');
  const restored = await app.snapshot();
  expect(restored.tasks).toHaveLength(3);
  for (const task of tasks) {
    expect(app.task(restored, task.taskId)).toMatchObject({ run_id: task.runId, status: 'completed', agent_created: true });
  }
  expect(restored.calls.filter(c => c.operation === 'train')).toHaveLength(3);
  expect(restored.calls.filter(c => c.operation === 'extract')).toHaveLength(1);
  const current = await connect(app, await switchIdle(app, true));
  const recover = write(await extractArgs(app, 'extracted'), current, id);
  expect(success(await cli(app, recover))).toEqual(replay);
  rejected(await cli(app, write(await extractArgs(app, 'conflict'), current, id)), 'REQUEST_ID_CONFLICT');
  rejected(await cli(app, args), 'CONTROL_CHANGED');
  expect((await app.snapshot()).calls).toEqual(restored.calls);
});

const trainGate = { operation: 'brush:train', occurrence: 1, outcome: 'success', gate: 'training' } as const;

async function atTrain(app: NativeApp, task: TaskRef) {
  await expect.poll(async () => (await app.snapshot()).pending, { timeout: 60_000 }).toContain(trainGate.gate);
  expect(await snapshot(app)).toMatchObject({ active: task.taskId, activeRunId: task.runId });
  expect((await app.snapshot()).calls.filter(c => c.operation === 'train' && c.outcome === 'running'))
    .toMatchObject([{ scope: { taskId: task.taskId, runId: task.runId } }]);
  // Bind the existing release helper to the running task, independently of
  // which row the desktop user is viewing.
  app.taskId = task.taskId;
}

async function takeBack(app: NativeApp, stop: boolean, revision: number) {
  const manual = side(app, false);
  await expect(manual).toHaveAttribute('aria-haspopup', 'dialog');
  await manual.click();
  const choice = app.page.getByRole('dialog', { name: '人工接管' });
  const finish = choice.getByRole('button', { name: '完成当前步骤后接管' });
  await expect(finish).toBeFocused();
  await (stop ? choice.getByRole('button', { name: '立即停止并接管' }) : finish).click();
  await selected(app, false, revision + 1);
  expect(await snapshot(app)).toMatchObject({ agent: false, connected: false, offline: false });
}

test.describe('03-14 simultaneous reclaim and launch', () => {
  test.use({ scenario: { name: 'handover-launch', inputs, faults: [trainGate] } });

  test('a stale idle click cannot take over a new run and a revoked session cannot start one', async ({ app }) => {
    const lease = await connect(app, await switchIdle(app, true));
    const args = await generateArgs(app, 0, lease);
    const [launch] = await Promise.all([cli(app, args), side(app, false).click()]);
    if (launch.code === 1) {
      rejected(launch, 'CONTROL_CHANGED');
      await selected(app, false, lease.revision + 1);
      expect(await snapshot(app)).toMatchObject({ active: null, operations: [] });
      const empty = await app.snapshot();
      expect(empty.tasks).toEqual([]);
      expect(empty.projects).toEqual([]);
      expect(empty.calls.filter(c => ['feature_extractor', 'mapper', 'train'].includes(c.operation))).toEqual([]);
    } else {
      // The launch won. Either the stale idle target was rejected, or the
      // click opened a confirmation. Neither is permission to cancel.
      const { taskId, runId } = success(launch);
      const task = { taskId, runId };
      await atTrain(app, task);
      await selected(app, true, lease.revision);
      expect(await snapshot(app)).toMatchObject({ connected: true, settling: false });
      await app.release(trainGate.gate);
      const done = await settled(app, task, 'completed');
      expect(done.tasks).toHaveLength(1);
      expect(done.calls.filter(c => c.operation === 'train')).toHaveLength(1);
      await expect(side(app, false)).not.toHaveAttribute('aria-haspopup', 'dialog');
      await switchIdle(app, false);
    }
    rejected(await cli(app, args, true), 'CONTROL_CHANGED');
  });
});

test.describe('03-07/15 global takeover during a partial training write', () => {
  test.use({ scenario: { name: 'handover-writing', inputs,
    barriers: [{ id: 'partial', task: 2, operation: 'training', boundary: 'partial' }],
    faults: [{ ...trainGate, task: 3 }],
  } });

  for (const stop of [false, true]) {
    test(stop ? 'stop A now from B while offline' : 'finish only the current step of A from B', async ({ app }) => {
      const lease = await connect(app, await switchIdle(app, true));
      const b = await generate(app, 1, lease, ['--stop-after', 'reconstruction']);
      const paused = await settled(app, b, 'waiting');
      expect(app.task(paused, b.taskId).substage).toBe('reconstruction');
      const stateB = app.project(paused, b.taskId).state;
      const a = await generate(app, 0, lease);
      const hit = await app.waitHit('partial');
      expect(hit.scope).toMatchObject({ ...a });
      expect(hit.evidence.written).toBeLessThan(hit.evidence.total);
      await app.selectTask(b.taskId);
      await expect(app.page.locator('.project-row[data-task-id="' + b.taskId + '"]')).toHaveAttribute('aria-pressed', 'true');
      if (stop) await disconnect(app, lease);
      expect(await snapshot(app)).toMatchObject({ active: a.taskId, activeRunId: a.runId });
      await takeBack(app, stop, lease.revision);
      const denied = await extractArgs(app, 'denied');
      if (!stop) {
        expect(await snapshot(app)).toMatchObject({ active: a.taskId, activeRunId: a.runId, settling: true });
        await expect(top(app)).toHaveAccessibleDescription(/正在完成当前步骤/);
        rejected(await cli(app, write(denied)), 'TASK_BUSY');
        rejected(await cli(app, [...auth(lease), ...command('cancel', a)]), 'CONTROL_CHANGED');
        await app.releaseHit(hit);
      }
      const end = await settled(app, a, stop ? 'cancelled' : 'waiting');
      expect(end.lifecycle.hits.find(h => h.id === hit.id)?.disposition).toBe(stop ? 'cancelled' : 'released');
      expect(app.task(end, a.taskId).result).toBeNull();
      if (!stop) {
        expect(app.task(end, a.taskId).substage).toBe('training');
        expect(app.project(end, a.taskId).state.inputs.stageControl.waiting.step).toBe('training');
      }
      expect(end.calls.filter(c => c.engine === 'publication')).toEqual([]);
      expect(app.task(end, b.taskId)).toMatchObject({ status: 'waiting', run_id: b.runId });
      expect(app.project(end, b.taskId).state).toEqual(stateB);

      rejected(await cli(app, write(command('resume', a), lease)), 'CONTROL_CHANGED');
      rejected(await cli(app, write(command('resume', b), lease), true), 'CONTROL_CHANGED');
      // A stale caller must fail authorization even before candidate lookup.
      rejected(await cli(app, [...auth(lease), 'artifact', 'adopt', randomUUID(), '--revision', '1',
        '--task-id', b.taskId, '--run-id', b.runId]), 'CONTROL_CHANGED');
      rejected(await cli(app, write(denied, lease)), 'CONTROL_CHANGED');
      expect(await readdir(app.root)).not.toContain('denied');
      expect((await app.snapshot()).calls).toEqual(end.calls);

      const c = await generate(app, 2);
      await atTrain(app, c);
      rejected(await cli(app, [...auth(lease), ...command('cancel', a)]), 'CONTROL_CHANGED');
      rejected(await cli(app, [...auth(lease), ...command('cancel', c)]), 'CONTROL_CHANGED');
      expect(await snapshot(app)).toMatchObject({ active: c.taskId, activeRunId: c.runId, settling: false });
      await app.release(trainGate.gate);
      const final = await settled(app, c, 'completed');
      expect(final.tasks).toHaveLength(3);
      expect(app.task(final, a.taskId)).toMatchObject({ run_id: a.runId, status: stop ? 'cancelled' : 'waiting' });
      expect(app.task(final, b.taskId)).toMatchObject({ run_id: b.runId, status: 'waiting' });
      expect(final.calls.filter(call => call.operation === 'train')).toHaveLength(2);
    });
  }
});

test.describe('03-08 automatic GUI queue with external work and takeover', () => {
  test.use({ scenario: { name: 'handover-queue', inputs, faults: [trainGate] } });

  const toggle = (app: NativeApp) => app.page.getByRole('switch', { name: '自动执行下一个任务', exact: true });
  async function drafts(app: NativeApp) {
    const ids: string[] = [];
    for (const input of [0, 1]) {
      if (input) await app.page.locator('.projects-pane .new-task-group .group-add-action').click();
      await app.chooseInputs([input]);
      await app.quality('fast');
      ids.push((await app.page.locator('.project-row[data-draft-id][aria-pressed=true]').getAttribute('data-draft-id'))!);
    }
    await toggle(app).click();
    await expect(toggle(app)).toHaveAttribute('aria-checked', 'true');
    await app.selectTask(ids[0]);
    return ids;
  }

  for (const action of ['complete', 'cancel', 'pause'] as const) {
    test('external ' + action + ' never advances ready GUI drafts', async ({ app }) => {
      const ids = await drafts(app);
      const task = await generate(app, 2, undefined, action === 'pause' ? ['--stop-after', 'training'] : []);
      await atTrain(app, task);
      await expectControlBar(app);
      const projectId = app.task(await app.snapshot(), task.taskId).project_id;
      const activity = projectRow(app, projectId).locator('.project-activity');
      await expect(activity).toBeVisible();
      await expect(activity).toContainText('Splat 训练');
      await expect(activity).not.toContainText(/CLI|MCP|Agent/);
      await expect(app.page.locator('.project-row[data-draft-id="' + ids[0] + '"]')).toHaveAttribute('aria-pressed', 'true');
      expect((await app.snapshot()).tasks).toHaveLength(1);
      if (action === 'cancel') {
        // Only computations accept submission flags. A rejected cancel must
        // leave this exact run active until the synchronous command succeeds.
        rejected(await cli(app, write(command('cancel', task))), 'INVALID_ARGUMENT');
        expect(await snapshot(app)).toMatchObject({ active: task.taskId, activeRunId: task.runId });
        const reply = await cli(app, command('cancel', task));
        expect(reply.code, reply.stderr).toBe(0);
      } else {
        await app.release(trainGate.gate);
      }
      const status = action === 'pause' ? 'waiting' : action === 'cancel' ? 'cancelled' : 'completed';
      await settled(app, task, status);
      await expect(projectRow(app, projectId)).toHaveCount(1);
      await expect(activity).toHaveCount(0);
      for (const id of ids) await expect(app.page.locator('.project-row[data-draft-id="' + id + '"]')).toBeVisible();
      const final = await app.snapshot();
      expect(final.tasks).toMatchObject([{ task_id: task.taskId, status, source: 'cli', agent_created: false }]);
      expect(final.calls.filter(c => c.operation === 'train')).toHaveLength(1);
    });
  }

  test('switching a running GUI queue to Agent revokes the next draft even after release', async ({ app }) => {
    const [first, next] = await drafts(app);
    await app.generate();
    const task = await app.reference();
    expect(task.taskId).toBe(first);
    await atTrain(app, task);
    const revision = (await snapshot(app)).revision;
    await side(app, true).click();
    await selected(app, true, revision + 1);
    expect(await snapshot(app)).toMatchObject({ active: first, settling: true, connected: false });
    await app.release(trainGate.gate);
    const end = await settled(app, task, 'waiting');
    expect(app.task(end, first).substage).toBe('training');
    await switchIdle(app, false);
    await expect(toggle(app)).toHaveAttribute('aria-checked', 'false');
    await expect(app.page.locator('.project-row[data-draft-id="' + next + '"]')).toBeVisible();
    const final = await app.snapshot();
    expect(final.tasks).toMatchObject([{ task_id: first, run_id: task.runId, status: 'waiting' }]);
    expect(final.calls.filter(c => c.operation === 'train')).toHaveLength(1);
  });
});
