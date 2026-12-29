import { randomUUID } from 'node:crypto';
import path from 'node:path';
import { completed } from '../fixtures/lifecycle';
import { connectNativeMcp, McpClient } from '../fixtures/mcp';
import { expect, test, type BarrierRule, type Hit, type NativeApp, type Snapshot, type TaskRef } from '../fixtures/native';
import type { InputsInspection, MaterialInput } from '../../../src/types/inputs';
import type { StartReceipt } from '../../../src/types/tasks';

const entries = ['gui', 'cli', 'mcp'] as const;
type Entry = typeof entries[number];
type Attempt = TaskRef | { code: 'TASK_BUSY' };
interface Request {
  entry: Entry;
  taskId?: string;
  submit: () => Promise<Attempt>;
}

const phases = {
  preparing: [{ id: 'held', operation: 'creationIntent', boundary: 'checkpoint' }],
  running: [{ id: 'held', operation: 'training', boundary: 'partial' }],
  cancelling: [
    { id: 'training', operation: 'training', boundary: 'partial' },
    { id: 'held', operation: 'cancelling', boundary: 'entered' },
  ],
  publishing: [{ id: 'held', operation: 'publication:installed', boundary: 'written' }],
} satisfies Record<string, BarrierRule[]>;

function scenario(name: string, barriers: BarrierRule[], count: number) {
  return { name, barriers, inputs: Array.from({ length: count }, (_, n) => ({
    name: `photos-${n}`, kind: 'images' as const, count: 30, width: 256, height: 192,
  })) };
}

const startButton = (app: NativeApp) => app.page.getByRole('button', { name: '开始生成', exact: true });
const desktop = (app: NativeApp) => app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('desktop_snapshot'));
const gpu = { localDeviceId: 'e2e-gpu-0', deviceKind: 'discreteGpu', selectionConfidence: 'ordered' };

function busy(error: unknown): Attempt {
  expect(error).toMatchObject({ code: 'TASK_BUSY' });
  return { code: 'TASK_BUSY' };
}

function started(receipt: StartReceipt, taskId: string): TaskRef {
  expect(receipt).toMatchObject({ accepted: true, task_id: taskId, run_id: expect.any(String) });
  return { taskId, runId: receipt.run_id! };
}

function cli(app: NativeApp, input: string): Request {
  return { entry: 'cli', async submit() {
    // Every invocation is a new CLI process with a new request, including the
    // explicit submission after the previous owner has released the desktop.
    const result = await app.runCli([
      '--request-id', randomUUID(), '--json', 'generate', input, '--no-wait',
      '--quality', 'fast', '--geometry-assistance', 'false', '--gpu', gpu.localDeviceId,
      '--projects-root', path.join(app.root, 'cli-projects'),
    ], 'ooosplat-e2e');
    if (result.code !== 0) {
      expect(result.code, result.output).toBe(1);
      expect(result.stdout.trim()).toBe('');
      return busy(JSON.parse(result.stderr));
    }
    const receipt = JSON.parse(result.stdout);
    expect(receipt).toMatchObject({
      operationId: expect.any(String), taskId: expect.any(String), runId: expect.any(String),
      status: expect.stringMatching(/^(starting|running)$/),
    });
    return { taskId: receipt.taskId, runId: receipt.runId };
  } };
}

async function mcp(client: McpClient, input: string): Promise<Request> {
  const source = { input_path: input, quality: 'fast', generation_policy: { geometryAssistanceEnabled: false } };
  const inspection = await client.call('inspect_generation_input', source);
  const task = await client.call('create_generation_task', {
    ...source, client_request_id: randomUUID(), preflight_id: inspection.preflight_id,
    input_source_identity: inspection.input_source_identity, gpu_selection: gpu, answers: {},
  });
  const taskId: string = task.task_id;
  return { entry: 'mcp', taskId, async submit() {
    try {
      return started(await client.call('start_task', { task_id: taskId }), taskId);
    } catch (error) {
      const prefix = 'MCP tool rejected request: ';
      if (!(error instanceof Error) || !error.message.startsWith(prefix)) throw error;
      const result = JSON.parse(error.message.slice(prefix.length));
      return busy(result.structuredContent.error);
    }
  } };
}

async function gui(app: NativeApp, index: number, input: string): Promise<Request> {
  await app.chooseInputs([index]);
  await app.quality('fast');
  await expect(startButton(app)).toBeEnabled();
  const taskId = await app.page.locator('.project-row[data-draft-id][aria-pressed=true]').getAttribute('data-draft-id');
  const id = await app.page.locator('.material-item[data-material-id]').getAttribute('data-material-id');
  if (!taskId || !id) throw new Error('Missing GUI draft or material');
  // Prepare a valid native submission while idle, before a disabled button
  // could hide a failure of the shared back-end admission check.
  const item: MaterialInput = { id, source: { kind: 'imageFolder', path: input },
    projection: 'perspective', imageMatchingStrategy: 'exhaustive', confirmedSmallImages: true };
  const args = { inputs: { mode: 'materials', items: [item] }, quality: 'fast',
    generationPolicy: { version: 9, autoRetryEnabled: true, geometryAssistanceEnabled: false,
      frameSamplingRatio: null, frameSamplingFps: null } };
  const inspection: InputsInspection = await app.page.evaluate(request =>
    (window as any).__TAURI_INTERNALS__.invoke('inspect_material_inputs', request), args);
  expect(inspection.errors).toEqual({});
  item.identity = inspection.materials.find(m => m.id === id)?.identity;
  expect(item.identity).toBeTruthy();
  return { entry: 'gui', taskId, async submit() {
    const result = await app.page.evaluate(async request => {
      try {
        return { receipt: await (window as any).__TAURI_INTERNALS__.invoke('start_gui_inputs', request) as StartReceipt };
      } catch (error) {
        return { error };
      }
    }, { ...args, projectsRoot: path.join(app.root, 'app-data', 'projects'), workspaceTaskId: taskId,
      gpuSelection: { ...gpu, selectionConfidence: 'uniqueModel' }, sourceProjectId: null, reshootOptions: null });
    return result.receipt ? started(result.receipt, taskId) : busy(result.error);
  } };
}

// All setup, including both independent MCP sessions and pre-created tasks,
// precedes admission. There is no second create call hidden in a busy test.
async function prepare(app: NativeApp, order: readonly Entry[]) {
  const { inputs } = await app.snapshot();
  const requests: Request[] = [];
  for (const [index, entry] of order.entries()) {
    if (entry === 'cli') requests.push(cli(app, inputs[index]));
    if (entry === 'gui') {
      if (requests.some(r => r.entry === 'gui')) await app.page.locator('.projects-pane .new-task-group .group-add-action').click();
      requests.push(await gui(app, index, inputs[index]));
    }
    if (entry === 'mcp') {
      let client: McpClient;
      if (requests.some(r => r.entry === 'mcp')) {
        const connection = await app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('get_mcp_settings'));
        expect(connection).toMatchObject({ listening: true, settings: { enabled: true } });
        client = new McpClient(`http://127.0.0.1:${connection.settings.port}/mcp`);
        await client.initialize();
      } else {
        client = await connectNativeMcp(app);
      }
      requests.push(await mcp(client, inputs[index]));
    }
  }
  const idle = await app.snapshot();
  expect(idle.tasks.map(t => t.task_id).sort()).toEqual(requests.filter(r => r.entry === 'mcp').map(r => r.taskId).sort());
  expect(idle.tasks.every(t => !t.run_id && !t.runs.length)).toBe(true);
  expect(await desktop(app)).toMatchObject({ active: null, activeRunId: null, ready: true });
  return { requests, idle };
}

function owner(hit: Hit): TaskRef {
  const { taskId, runId } = hit.scope;
  if (!taskId || !runId) throw new Error('Expected a run-scoped lifecycle barrier');
  return { taskId, runId };
}

function assertRuns(snapshot: Snapshot, idle: Snapshot, runs: (TaskRef & { entry: Entry })[]) {
  const ids = new Set([...idle.tasks.map(t => t.task_id), ...runs.map(r => r.taskId)]);
  expect(snapshot.tasks.map(t => t.task_id).sort()).toEqual([...ids].sort());
  for (const task of snapshot.tasks) {
    const expected = runs.find(r => r.taskId === task.task_id);
    if (!expected) {
      expect(task).toMatchObject({ status: 'created', run_id: null, runs: [] });
    } else {
      expect(task).toMatchObject({ run_id: expected.runId, runs: [{ run_id: expected.runId, source: expected.entry }] });
    }
  }
  for (const call of snapshot.calls) {
    if (!call.scope?.runId) continue;
    expect(runs.some(r => r.taskId === call.scope!.taskId && r.runId === call.scope!.runId)).toBe(true);
  }
}

async function finish(app: NativeApp, ref: TaskRef, cancelled = false) {
  if (cancelled) await app.waitTerminal('cancelled', ref.taskId);
  else await completed(app, ref.taskId);
  await expect.poll(async () => (await desktop(app)).active).toBeNull();
  return app.snapshot();
}

async function compete(app: NativeApp, first: Entry, second: Entry, phase: keyof typeof phases) {
  const { requests: [leader, challenger], idle } = await prepare(app, [first, second]);
  let receipt: Attempt | undefined;
  if (leader.entry === 'gui') {
    await app.selectTask(leader.taskId!);
    await app.generate(false);
  } else {
    receipt = await leader.submit();
    expect(receipt).toHaveProperty('runId');
  }
  const cancelling = phase === 'cancelling';
  const start = await app.waitHit(cancelling ? 'training' : 'held');
  const ref = owner(start);
  if (receipt) expect(receipt).toEqual(ref);
  else expect(ref.taskId).toBe(leader.taskId);
  if (second === 'gui') await app.selectTask(challenger.taskId!);
  // Keep the first writer parked. The real cancellation command persists the
  // new status before signalling the writer. Release only the cancellation hit.
  const cancel = cancelling ? app.page.evaluate(args =>
    (window as any).__TAURI_INTERNALS__.invoke('cancel_shared_task', args), ref) : undefined;
  const held = cancelling ? await app.waitHit('held') : start;
  try {
    expect(owner(held)).toEqual(ref);
    const before = await app.snapshot();
    assertRuns(before, idle, [{ ...ref, entry: first }]);
    if (cancelling) expect(app.task(before, ref.taskId).status).toBe('cancelling');
    if (phase === 'running') expect(held.evidence.written).toBeLessThan(held.evidence.total);
    if (phase === 'publishing') expect(held.evidence.output).toBeTruthy();
    if (second === 'gui') {
      // Send a real pointer click, even when native HTML disabled handling
      // suppresses it. Always also require a structured error from Tauri.
      const button = startButton(app);
      await expect(button).toBeVisible();
      await button.click({ force: true });
    }
    expect(await challenger.submit()).toEqual({ code: 'TASK_BUSY' });
    const after = await app.snapshot();
    expect(after.lifecycle.hits).toContainEqual(held);
    expect(after.calls.map(c => c.sequence)).toEqual(before.calls.map(c => c.sequence));
    expect(after.projects.map(p => p.path)).toEqual(before.projects.map(p => p.path));
    assertRuns(after, idle, [{ ...ref, entry: first }]);
    expect(await desktop(app)).toMatchObject({ active: ref.taskId, activeRunId: ref.runId, operations: [] });
  } finally {
    await app.releaseHit(held);
    await cancel;
  }
  const settled = await finish(app, ref, cancelling);
  assertRuns(settled, idle, [{ ...ref, entry: first }]);
  expect(settled.calls.filter(c => c.operation === 'train')).toHaveLength(1);
  // Only this explicit new request may take the released slot. MCP still
  // targets the same unstarted task, and GUI uses the same checked draft.
  const next = await challenger.submit();
  if ('code' in next) throw new Error('The previous owner did not release the desktop');
  expect(next.taskId).not.toBe(ref.taskId);
  expect(next.runId).not.toBe(ref.runId);
  const done = await finish(app, next);
  assertRuns(done, idle, [{ ...ref, entry: first }, { ...next, entry: second }]);
  expect(done.calls.filter(c => c.operation === 'train')).toHaveLength(2);
}

for (const first of entries) for (const second of entries) {
  for (const phase of Object.keys(phases) as (keyof typeof phases)[]) {
    const name = `03-03 ${first} then ${second} while ${phase}`;
    test.describe(name, () => {
      test.use({ scenario: scenario(name, phases[phase], 2) });
      test('rejects the second start until a fresh request after release', async ({ app }) => {
        await compete(app, first, second, phase);
      });
    });
  }
}

test.describe('03-03 simultaneous GUI, CLI and MCP starts from idle', () => {
  test.use({ scenario: scenario('desktop-three-way', phases.running, 3) });
  test('accepts exactly one of three independent requests', async ({ app }) => {
    const { requests: [draft, consoleRequest, remote], idle } = await prepare(app, entries);
    await app.selectTask(draft.taskId!);
    await expect(startButton(app)).toBeEnabled();
    // Do not wait for an admission response before sending the other starts.
    const [, consoleResult, remoteResult] = await Promise.all([
      startButton(app).click({ force: true }), consoleRequest.submit(), remote.submit(),
    ]);
    const held = await app.waitHit('held');
    const ref = owner(held);
    const entry = ref.taskId === draft.taskId ? 'gui' : ref.taskId === remote.taskId ? 'mcp' : 'cli';
    try {
      const rejected = { code: 'TASK_BUSY' };
      expect(consoleResult).toEqual(entry === 'cli' ? ref : rejected);
      expect(remoteResult).toEqual(entry === 'mcp' ? ref : rejected);
      // The button may have become disabled before the pointer event arrived.
      if (entry !== 'gui') expect(await draft.submit()).toEqual(rejected);
      expect(await desktop(app)).toMatchObject({ active: ref.taskId, activeRunId: ref.runId, operations: [] });
      assertRuns(await app.snapshot(), idle, [{ ...ref, entry }]);
    } finally {
      await app.releaseHit(held);
    }
    const done = await finish(app, ref);
    assertRuns(done, idle, [{ ...ref, entry }]);
    expect(done.calls.filter(c => c.operation === 'train')).toHaveLength(1);
    expect(done.projects).toHaveLength(1);
  });
});
