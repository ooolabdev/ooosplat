import { randomUUID } from 'node:crypto';
import { readFile, readdir, realpath, rename, writeFile } from 'node:fs/promises';
import path from 'node:path';
import type { Locator } from '@playwright/test';
import {
  MemoryReadFileSystem, WorkerQueue, WebPCodec, readFile as decodeModel, readFileInfo,
  bakeTransform, Transform, materializeToDataTable, createChunkDataPool,
} from '@playcanvas/splat-transform';
import { flags } from '../expected/recipes';
import { sha } from '../fixtures/lifecycle';
import { connectNativeMcp } from '../fixtures/mcp';
import { expectFileManagerTarget } from './project-location';
import { expect, test, type NativeApp, type Scenario, type Snapshot, type TaskRef } from '../fixtures/native';
import {
  expandStep, expectCleanHistory, expectStepParameter, expectTaskConfiguration, lastRunStep,
  openTaskHistory, operationRow, projectRow, runSteps, stepButton,
} from './desktop-projects';

const inputs: Scenario['inputs'] = [{ name: 'ordinary', kind: 'images', count: 30 }];
test.use({ scenario: { name: 'desktop-stages', inputs } });
test.beforeEach(() => test.setTimeout(120_000));

const invoke = (app: NativeApp, args: string[]) => app.runCli(['--json', ...args], 'ooosplat-e2e');
async function cli(app: NativeApp, args: string[]) {
  const reply = await invoke(app, args);
  expect(reply.code, reply.stderr).toBe(0);
  return JSON.parse(reply.stdout);
}
async function refused(app: NativeApp, args: string[], code: string) {
  const reply = await invoke(app, args);
  expect(reply.code).toBe(1);
  expect(reply.stdout.trim()).toBe('');
  expect(JSON.parse(reply.stderr).code).toBe(code);
}
const write = (...args: string[]) => ['--request-id', randomUUID(), ...args];
const resume = (ref: TaskRef, ...args: string[]) => write('task', 'resume', ref.taskId, '--run-id', ref.runId, ...args);
const list = (app: NativeApp, ref: TaskRef) => cli(app, ['artifact', 'list', '--task-id', ref.taskId]);
const binding = (ref: TaskRef) => ['--task-id', ref.taskId, '--run-id', ref.runId];
const decision = (ref: TaskRef, action: 'adopt' | 'reject', id: string, revision: number) =>
  ['artifact', action, id, ...binding(ref), '--revision', String(revision)];
const calls = (s: Snapshot, operation: string) => s.calls.filter(c => c.operation === operation);
const stopKeys = { masks: 'prepared', reconstruction: 'reconstruction', training: 'brushCandidate' };

async function generate(app: NativeApp, ...args: string[]) {
  return cli(app, write('generate', (await app.snapshot()).inputs[0], '--quality', 'fast', '--gpu', 'e2e-gpu-0',
    '--geometry-assistance', 'false', '--projects-root', path.join(app.root, 'projects'), ...args));
}

async function idle(app: NativeApp) {
  await expect.poll(() => app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('desktop_snapshot')))
    .toMatchObject({ active: null, settling: false });
}

async function reopenWaitingProject(app: NativeApp) {
  await idle(app);
  await app.page.locator('.topbar .window-controls').getByRole('button', { name: '关闭', exact: true }).click();
  await expect.poll(() => app.process?.exitCode, { timeout: 15_000 }).toBe(0);
  await app.stop();
  await app.start();
}

async function waiting(app: NativeApp, ref: TaskRef, step: keyof typeof stopKeys) {
  await expect.poll(async () => (await app.snapshot()).tasks.find(t => t.task_id === ref.taskId)?.status,
    { timeout: 60_000 }).toBe('waiting');
  await idle(app);
  const s = await app.snapshot(), project = app.project(s, ref.taskId);
  expect(app.task(s, ref.taskId)).toMatchObject({ status: 'waiting', run_id: ref.runId, substage: step });
  const identity = project.state.artifactManifests.entries[stopKeys[step]].artifactIdentity;
  expect(identity).toMatch(/^[a-f0-9]{64}$/);
  expect(project.state.inputs.stageControl.waiting).toEqual({ step, identity });
  expect(await readdir(project.path)).not.toContain('final.ply');
  return { s, project, identity };
}

async function history(app: NativeApp, ref: TaskRef | string, source: string, status: string) {
  const row = typeof ref === 'string' ? operationRow(app, ref) : lastRunStep(app, ref);
  await expect(row).toBeVisible();
  await expect(row).toHaveAttribute('data-source', source);
  await expect(row).toHaveAttribute('data-status', status);
}

test.describe('durable stop precedes task receipt', () => {
  test.use({ scenario: { name: 'stage-wait-crash', inputs, barriers: [
    { id: 'waiting', task: 1, operation: 'stageWait', boundary: 'written' },
  ] } });
  test('04-09 an exit before the task view commit recovers the exact reconstruction checkpoint', async ({app}) => {
    const ref = await generate(app, '--stop-after', 'reconstruction', '--no-wait');
    const hit = await app.waitHit('waiting');
    expect(hit.scope).toMatchObject({ taskId: ref.taskId, runId: ref.runId });
    const before = await app.snapshot();
    const state = app.project(before, ref.taskId).state;
    expect(state.inputs.stageControl.waitingRun).toBe(ref.runId);
    expect(app.task(before, ref.taskId).status).toBe('running');
    await app.crash();
    await app.start();
    const restored = await waiting(app, ref, 'reconstruction');
    expect(restored.identity).toBe(state.inputs.stageControl.waiting.identity);
    expect(await cli(app, ['task', 'status', ref.operationId])).toMatchObject({
      status: 'waiting', runId: ref.runId, taskId: ref.taskId,
    });
    expect(calls(restored.s, 'train')).toHaveLength(0);
    expect((await list(app, ref)).candidates).toHaveLength(1);
    expect(await cli(app, resume(ref))).toMatchObject({ status: 'completed', taskId: ref.taskId });
    const result = await app.waitTerminal('completed', ref.taskId);
    expect(calls(result, 'mapper')).toEqual(calls(before, 'mapper'));
    expect(calls(result, 'train')).toHaveLength(1);
  });
});

test('masks, reconstruction and training checkpoints survive restart and publish only the chosen attempt', async ({ app }) => {
  const first = await generate(app, '--stop-after', 'masks');
  expect(first.status).toBe('waiting');
  const masks = await waiting(app, first, 'masks');
  expect(calls(masks.s, 'feature_extractor')).toHaveLength(0);
  await reopenWaitingProject(app);
  const reopened = await waiting(app, first, 'masks');
  expect(reopened.identity).toBe(masks.identity);
  await app.selectTask(first.taskId);
  const mapped = await cli(app, resume(first, '--stop-after', 'reconstruction'));
  expect(mapped).toMatchObject({ taskId: first.taskId, status: 'waiting' });
  const reconstruction = await waiting(app, mapped, 'reconstruction');
  expect(reconstruction.project.state.artifactManifests.entries.prepared.artifactIdentity).toBe(masks.identity);
  expect(calls(reconstruction.s, 'mapper')).toHaveLength(1);
  expect(calls(reconstruction.s, 'train')).toHaveLength(0);

  // Preflight cannot consume the waiting run or alter already-built inputs.
  const beforePreflight = await cli(app, ['task', 'list']);
  const projection = { taskId: mapped.taskId, runId: mapped.runId, projectId: mapped.projectId,
    executionState: 'waiting', waitingReason: 'checkpoint' };
  expect(beforePreflight.tasks[0]).toMatchObject({ ...projection, task_id: mapped.taskId, run_id: mapped.runId });
  expect((await cli(app, ['project', 'list'])).projects[0]).toMatchObject(projection);
  expect((await cli(app, ['project', 'inspect', mapped.projectId])).project).toMatchObject(projection);
  const changed = await invoke(app, ['--dry-run', '--lang', 'en', ...resume(mapped, '--matching', 'sequential')]);
  expect(changed.code).toBe(1);
  expect(JSON.parse(changed.stderr)).toMatchObject({ code: 'INVALID_STAGE', message: expect.stringContaining('--matching'),
    details: { stage: 'reconstruction', conflicts: ['--matching'], allowed: expect.arrayContaining(['--steps']),
      nextAction: 'artifact create', requiresExplicitAdoption: true } });
  await refused(app, ['--dry-run', ...resume(mapped, '--max-features', '16384')], 'INVALID_STAGE');
  await refused(app, ['--dry-run', ...resume(mapped, '--max-splats', '1')], 'INVALID_ARGUMENT');
  await refused(app, ['--dry-run', 'control', 'connect', '--control-revision', '1'], 'INVALID_ARGUMENT');
  await cli(app, ['--dry-run', ...resume(mapped, '--steps', '2400')]);
  expect(await cli(app, ['task', 'list'])).toEqual(beforePreflight);
  const afterPreflight = await waiting(app, mapped, 'reconstruction');
  expect(afterPreflight.identity).toBe(reconstruction.identity);
  expect(afterPreflight.s.calls).toEqual(reconstruction.s.calls);

  // Unlike preflight, an actual rejected CLI request has its own receipt.
  // It must not consume the waiting run, edit the project or start an engine.
  await refused(app, resume(mapped, '--max-splats', '1'), 'INVALID_ARGUMENT');
  const rejected = await cli(app, ['task', 'list']);
  expect(rejected.tasks).toEqual(beforePreflight.tasks);
  expect(rejected.operations).toHaveLength(beforePreflight.operations.length + 1);
  expect(rejected.operations).toContainEqual(expect.objectContaining({
    kind: 'resume', status: 'failed', error: 'INVALID_ARGUMENT', taskId: null, runId: null, projectId: mapped.projectId,
  }));
  const failedResume = rejected.operations.find((entry: {kind:string}) => entry.kind === 'resume');
  expect((await cli(app, ['project', 'inspect', mapped.projectId])).operations).toContainEqual(failedResume);
  await history(app, failedResume.operationId, 'cli', 'failed');
  const stillWaiting = await waiting(app, mapped, 'reconstruction');
  expect(stillWaiting.project.state).toEqual(reconstruction.project.state);
  expect(stillWaiting.s.calls).toEqual(reconstruction.s.calls);

  const trained = await cli(app, resume(mapped, '--stop-after', 'training'));
  const one = await waiting(app, trained, 'training');
  expect(calls(one.s, 'train')).toHaveLength(1);
  const prior = flags(calls(one.s, 'train')[0].args)['--export-path'];
  const priorFile = path.join(prior, 'final.ply.tmp'), priorHash = await sha(priorFile);
  expect(one.project.state.artifactManifests.entries.brushCandidate.files[0].sha256).toBe(priorHash);
  await refused(app, ['--dry-run', ...resume(trained, '--max-splats', '1')], 'INVALID_ARGUMENT');
  await refused(app, resume(trained, '--max-splats', '1'), 'INVALID_ARGUMENT');
  const unchanged = await waiting(app, trained, 'training');
  expect(unchanged.identity).toBe(one.identity);
  expect(unchanged.project.state).toEqual(one.project.state);
  expect(await sha(priorFile)).toBe(priorHash);
  expect(calls(unchanged.s, 'train')).toHaveLength(1);
  const again = await cli(app, resume(trained, '--stop-after', 'training', '--steps', '2400'));
  const two = await waiting(app, again, 'training');
  const training = calls(two.s, 'train');
  expect(training).toHaveLength(2);
  expect(flags(training[1].args)['--total-train-iters']).toBe('2400');
  expect(flags(training[1].args)['--export-path']).not.toBe(prior);
  const nextHash = await sha(path.join(flags(training[1].args)['--export-path'], 'final.ply.tmp'));
  expect(two.project.state.artifactManifests.entries.brushCandidate.files[0].sha256).toBe(nextHash);
  expect(nextHash).not.toBe(priorHash);
  expect(two.identity).not.toBe(one.identity);
  expect(two.project.state.artifactManifests.entries.reconstruction.artifactIdentity).toBe(reconstruction.identity);
  const done = await cli(app, resume(again));
  expect(done).toMatchObject({ taskId: first.taskId, status: 'completed' });
  expect(new Set([first, mapped, trained, again, done].map(r => r.runId)).size).toBe(5);
  const s = await app.waitTerminal('completed', first.taskId);
  expect(app.task(s, first.taskId).run_id).toBe(done.runId);
  expect(calls(s, 'feature_extractor')).toHaveLength(1);
  expect(calls(s, 'mapper')).toHaveLength(1);
  expect(calls(s, 'train')).toEqual(training);
  expect(await sha(path.join(masks.project.path, 'final.ply'))).toBe(nextHash);
  expect(await sha(priorFile)).toBe(priorHash);

  // A manual override belongs to that training step. The task keeps the
  // original quality and each previous run keeps its own launch parameters.
  const timeline = await openTaskHistory(app, first.taskId);
  await history(app, done, 'cli', 'completed');
  const config = await expectTaskConfiguration(app, first.taskId, 'ordinary', 'fast');
  await expect(timeline.locator('.by-agent')).toHaveCount(0);
  const initialSteps = Number(flags(training[0].args)['--total-train-iters']);
  expect(initialSteps).not.toBe(2400);
  for (const [run, steps] of [[trained, initialSteps], [again, 2400]] as const) {
    const detail = await expandStep(runSteps(app, run, 'trainingSplats'));
    await expectStepParameter(detail, '训练步数', steps.toLocaleString('zh-CN'));
    await expect(detail.locator('.execution-status')).toHaveText('已完成');
    await expect(detail.locator('.step-locate')).toHaveCount(run === again ? 1 : 0);
    await expect(config.getByRole('radio', { checked: true }).locator('strong')).toHaveText('快速');
  }
});

const modelHashes = (dir: string) => Promise.all(['cameras.bin', 'images.bin', 'points3D.bin'].map(f => sha(path.join(dir, f))));
const authority = (root: string, id?: string) =>
  path.join(root, 'work', id ? 'colmap-' + id.replaceAll('-', '') : 'colmap', 'authoritative');

async function alternatives(app: NativeApp, ref: TaskRef, auth: string[] = []) {
  const { project, identity } = await waiting(app, ref, 'reconstruction');
  const original = await list(app, ref);
  expect(original).toMatchObject({ revision: 0, candidates: [
    { id: original.active, status: 'active', registeredImages: 30, artifactIdentity: identity },
  ] });
  const base = await modelHashes(authority(project.path));
  const create = async (matching: string, count: number, revision: number) => {
    const request = write('artifact', 'create', ...binding(ref), '--matching', matching);
    const receipt = await cli(app, [...auth, ...request]);
    expect(receipt).toMatchObject({ status: 'completed', result: {
      status: 'candidate', revision, overrides: { matching }, inputImages: 30, registeredImages: count,
      preparedIdentity: original.candidates[0].preparedIdentity,
    } });
    const info = await cli(app, ['artifact', 'inspect', receipt.result.id, '--task-id', ref.taskId]);
    expect(info).toMatchObject({ id: receipt.result.id, revision, artifactIdentity: receipt.result.artifactIdentity });
    expect(info.registered).toHaveLength(count);
    expect(info.unregistered).toHaveLength(30 - count);
    for (const v of info.registered) {
      expect(v.center).toHaveLength(3);
      expect(v.center.every(Number.isFinite)).toBe(true);
    }
    return { ...info, operationId: receipt.operationId, request };
  };
  const a = await create('sequential', 29, 1);
  const aFiles = await modelHashes(authority(project.path, a.id));
  const b = await create('exhaustive', 28, 2);
  const bFiles = await modelHashes(authority(project.path, b.id));
  expect(new Set([base[1], aFiles[1], bFiles[1]]).size).toBe(3);
  expect(new Set([original.active, a.id, b.id]).size).toBe(3);
  expect(await list(app, ref)).toMatchObject({ revision: 2, active: original.active });
  expect((await waiting(app, ref, 'reconstruction')).identity).toBe(identity);
  const s = await app.snapshot();
  expect(calls(s, 'feature_extractor')).toHaveLength(1);
  expect(calls(s, 'sequential_matcher')).toHaveLength(1);
  expect(calls(s, 'mapper')).toHaveLength(3);
  expect(calls(s, 'train')).toHaveLength(0);
  return { a, b, base, aFiles, bFiles, root: project.path };
}

async function expectCandidateStats(scope: Locator, candidate: { registeredImages: number; inputImages: number; points3D: number }) {
  await expect(scope.locator('.candidate-stats b')).toHaveText([
    `${candidate.registeredImages}/${candidate.inputImages}`, candidate.points3D.toLocaleString('zh-CN'),
  ]);
}

async function trainedOnB(app: NativeApp, ref: TaskRef, pair: Awaited<ReturnType<typeof alternatives>>) {
  const { a, b, base, aFiles, bFiles, root } = pair;
  const s = await app.waitTerminal('completed', ref.taskId);
  const project = app.project(s, ref.taskId);
  expect(app.task(s, ref.taskId).run_id).toBe(ref.runId);
  expect(project.path).toBe(root);
  expect(project.metadata.output.registeredImages).toBe(28);
  expect(project.state.inputs.stageControl.selected).toBe(b.id);
  expect(project.state.artifactManifests.entries.reconstruction.artifactIdentity).toBe(b.artifactIdentity);
  expect(calls(s, 'train')).toHaveLength(1);
  const dataset = path.join(root, 'work/brush/dataset');
  expect(calls(s, 'train')[0].args.map(arg => path.normalize(arg))).toContain(dataset);
  expect(await modelHashes(path.join(dataset, 'sparse/0'))).toEqual(bFiles);
  const registered = b.registered.map((view: { name: string }) => view.name).sort();
  expect((await readdir(path.join(dataset, 'images'))).sort()).toEqual(registered);
  for (const name of registered) {
    expect(path.basename(name)).toBe(name);
    expect(await sha(path.join(dataset, 'images', name))).toBe(await sha(path.join(root, 'work/frames', name)));
  }
  expect(await modelHashes(authority(root))).toEqual(base);
  expect(await modelHashes(authority(root, a.id))).toEqual(aFiles);
  expect(await modelHashes(authority(root, b.id))).toEqual(bFiles);
}

const control = (app: NativeApp) => app.page.locator('.topbar-actions').getByRole('group', { name: '全局控制权' });
async function switchControl(app: NativeApp, agent: boolean) {
  await idle(app);
  const button = control(app).getByRole('button', { name: agent ? 'Agent 接管' : '人工接管', exact: true });
  await button.click();
  await expect(button).toHaveAttribute('aria-pressed', 'true');
  await expect(control(app)).toHaveAttribute('aria-busy', 'false');
}

test('an effective Agent training override stays custom through manual publication and restart', async ({ app }) => {
  const mapped = await generate(app, '--stop-after', 'reconstruction');
  const { taskId } = mapped;
  const original = await waiting(app, mapped, 'reconstruction');
  const projectId = app.task(original.s, taskId).project_id;
  await openTaskHistory(app, taskId);
  await expectTaskConfiguration(app, taskId, 'ordinary', 'fast');
  await switchControl(app, true);
  const { revision } = await cli(app, ['control', 'status']);
  const lease = await cli(app, ['control', 'connect', '--control-revision', String(revision)]);
  const trained = await cli(app, ['--agent-session', lease.session, '--control-revision', String(revision),
    ...resume(mapped, '--steps', '2400', '--stop-after', 'training')]);
  const paused = await waiting(app, trained, 'training');
  const brush = calls(paused.s, 'train');
  expect(brush).toHaveLength(1);
  expect(flags(brush[0].args)['--total-train-iters']).toBe('2400');
  const recorded = async (published = false) => {
    const views = await app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('get_shared_tasks'));
    expect(views).toMatchObject([{ task_id: taskId, quality: 'fast', custom_training: true }]);
    await openTaskHistory(app, taskId);
    await expectTaskConfiguration(app, taskId, 'ordinary', { agent: 'custom' });
    await expect(projectRow(app, projectId).locator('.project-stats dd').last()).toHaveText('自定义');
    const step = runSteps(app, trained, 'trainingSplats');
    await expect(stepButton(step).locator('.by-agent')).toHaveText('Agent');
    const details = await expandStep(step);
    await expectStepParameter(details, '训练步数', '2,400');
    await expect(details.locator('.execution-status')).toHaveText(published ? '已完成' : '等待确认');
    await expect(details.locator('.step-preview')).toHaveCount(published ? 1 : 0);
    if (published) {
      const { project } = await cli(app, ['project', 'inspect', projectId]);
      await expectFileManagerTarget(app, details.locator('.step-locate'), project.finalPly, 'model');
      await expect(runSteps(app, mapped, 'reconstructing')).toHaveAttribute('data-status', 'completed');
    } else await expect(details.locator('.step-locate')).toHaveCount(0);
  };
  await recorded();
  await switchControl(app, false);
  const published = await cli(app, resume(trained));
  expect(published).toMatchObject({ taskId, status: 'completed' });
  await recorded(true);
  await expect(stepButton(lastRunStep(app, published)).locator('.by-agent')).toHaveCount(0);
  await idle(app);
  await app.stop();
  await app.start();
  await recorded(true);
  const after = await app.snapshot();
  expect(calls(after, 'mapper')).toEqual(calls(original.s, 'mapper'));
  expect(calls(after, 'train')).toEqual(brush);
});

test('project retrain reuses a native project and switches the model only after explicit Agent adoption', async ({ app }) => {
  const first = await generate(app);
  await idle(app);
  const id = first.projectId;
  const inspect = () => cli(app, ['project', 'inspect', id]);
  const before = await inspect();
  expect(before.project).toMatchObject({ id, executionState: 'completed', retraining: {
    canRetrain: true, requiresAdoption: true, trainers: expect.arrayContaining([
      expect.objectContaining({ engine: 'brush', options: expect.arrayContaining(['max-resolution', 'max-splats']) })]),
  } });
  const oldModel = before.project.finalPly;
  const originalHash = await sha(oldModel);
  const initialCalls = (await app.snapshot()).calls;
  await switchControl(app, true);
  const { revision } = await cli(app, ['control', 'status']);
  const lease = await cli(app, ['control', 'connect', '--control-revision', String(revision)]);
  const auth = ['--agent-session', lease.session, '--control-revision', String(revision)];
  const command = ['project', 'retrain', id, '--steps', '2400', '--gpu', 'e2e-gpu-0',
    '--max-resolution', '1024', '--max-splats', '500000'];
  await refused(app, [...auth, '--dry-run', ...command, '--engine', 'instantgs'], 'INVALID_ARGUMENT');
  const plan = await cli(app, [...auth, ...command, '--dry-run']);
  expect(plan).toMatchObject({ projectId: id, reuse: ['trainingDataset'], compute: ['training'],
    details: { retraining: true, engine: 'brush', requiresAdoption: true, autoPublish: false,
      parameters: { steps: 2400, maxResolution: 1024, maxSplats: 500000 } } });
  expect((await inspect()).operations).toEqual(before.operations);
  const once = [...auth, ...write(...command)];
  const done = await cli(app, once);
  await idle(app);
  expect(done).toMatchObject({ status: 'completed', projectId: id, kind: 'training',
    result: { artifactId: expect.any(String), retraining: true, requiresAdoption: true,
      actualParameters: { steps: 2400 } } });
  expect((await cli(app, once)).operationId).toBe(done.operationId);
  const candidate = done.result.artifactId;
  const version = () => cli(app, ['artifact', 'inspect', candidate]);
  expect(await version()).toMatchObject({ valid: true, isCurrent: false, canAdopt: true, canUseAsInput: false });
  expect((await inspect()).project.finalPly).toBe(oldModel);
  expect(await sha(oldModel)).toBe(originalHash);
  await openTaskHistory(app, first.taskId);
  const node = operationRow(app, done.operationId);
  await expect(node.locator('.branch-rail.end')).toBeVisible();
  await expandStep(node);
  await expect(node.locator('.version-actions strong')).toHaveText('待采用');
  await cli(app, [...auth, 'artifact', 'adopt', candidate, '--revision', String(done.result.revision)]);
  await idle(app);
  expect(await version()).toMatchObject({ isCurrent: true, canAdopt: false });
  const current = (await inspect()).project;
  expect(current.adoptedArtifactId).toBe(candidate);
  expect(current.finalPly).not.toBe(oldModel);
  expect(await sha(current.finalPly)).toBe(await sha(path.join(done.result.output, 'final.ply')));
  await app.stop();
  await app.start();
  expect((await cli(app, ['project', 'list'])).projects).toHaveLength(1);
  expect((await inspect()).project).toMatchObject({ adoptedArtifactId: candidate, finalPly: current.finalPly });
  expect(await sha(oldModel)).toBe(originalHash);
  const activity = (await app.snapshot()).calls.slice(initialCalls.length);
  expect(activity.filter(c => c.operation === 'train')).toHaveLength(1);
  expect(activity.filter(c => ['mapper', 'feature_extractor', 'exhaustive_matcher', 'extract'].includes(c.operation))).toEqual([]);
});

test.describe('cancelling native project retraining', () => {
  const gate = 'before-agent-retrain-output';
  test.use({ scenario: { name: 'agent-cancel-retrain', inputs, faults: [
    { operation: 'brush:train', occurrence: 2, outcome: 'success', gate },
  ] } });

  test('retraining rejects an original data change between the snapshot and delivery', async ({ app }) => {
    const first = await generate(app);
    await idle(app);
    const inspect = () => cli(app, ['project', 'inspect', first.projectId]);
    const before = await inspect();
    const model = before.project.finalPly;
    const hash = await sha(model);
    const images = path.join(before.project.projectPath, 'work', 'brush', 'dataset', 'images');
    const image = path.join(images, (await readdir(images))[0]);
    const relative = path.relative(await realpath(app.root), await realpath(image));
    expect(relative && !path.isAbsolute(relative) && !relative.startsWith('..')).toBe(true);
    const changed = await readFile(image);
    changed[changed.length - 1] ^= 1;
    await switchControl(app, true);
    const { revision } = await cli(app, ['control', 'status']);
    const { session } = await cli(app, ['control', 'connect', '--control-revision', String(revision)]);
    const auth = ['--agent-session', session, '--control-revision', String(revision)];
    const args = ['project', 'retrain', first.projectId, '--gpu', 'e2e-gpu-0'];
    const { operationId } = await cli(app, [...auth, ...write('--no-wait', ...args)]);
    await expect.poll(async () => (await app.snapshot()).pending, { timeout: 30_000 }).toContain(gate);
    // The project came from the CLI, not a click on the selected GUI draft.
    app.taskId = first.taskId;
    expect(calls(await app.snapshot(), 'train').at(-1)?.scope).toMatchObject({
      taskId: first.taskId, runId: first.runId,
    });
    // Move the original aside: even if the fixture links two source files,
    // this substitutes only a private dataset entry, never the other copy.
    const saved = path.join(app.root, randomUUID());
    await rename(image, saved);
    try {
      await writeFile(image, changed, { flag: 'wx' });
      await app.release(gate);
      await refused(app, ['task', 'wait', operationId], 'INPUT_CHANGED');
      await idle(app);
      await refused(app, [...auth, '--dry-run', ...args], 'INPUT_CHANGED');
    } finally {
      await rename(saved, image);
    }
    const after = await inspect();
    expect(after.artifacts).toEqual(before.artifacts);
    expect(after.project).toMatchObject({ finalPly: model, executionState: 'completed' });
    expect(await sha(model)).toBe(hash);
    expect(calls(await app.snapshot(), 'mapper')).toHaveLength(1);
    expect((await cli(app, [...auth, '--dry-run', ...args])).reuse).toEqual(['trainingDataset']);
  });

  test('a cancelled Agent branch survives replay and never replaces or duplicates the native project', async ({ app }) => {
    const first = await generate(app);
    await idle(app);
    const id = first.projectId;
    const inspect = () => cli(app, ['project', 'inspect', id]);
    const before = await inspect();
    const hash = await sha(before.project.finalPly);
    const command = ['project', 'retrain', id, '--gpu', 'e2e-gpu-0'];
    await switchControl(app, true);
    const { revision } = await cli(app, ['control', 'status']);
    const { session } = await cli(app, ['control', 'connect', '--control-revision', String(revision)]);
    const auth = ['--agent-session', session, '--control-revision', String(revision)];
    await refused(app, [...auth, '--dry-run', ...command, '--max-splats', '1'], 'INVALID_ARGUMENT');
    await refused(app, [...auth, '--dry-run', 'project', 'retrain', id, '--gpu', 'removed-gpu'], 'GPU_SELECTION_UNAVAILABLE');
    expect((await inspect()).operations).toEqual(before.operations);
    const once = [...auth, ...write('--no-wait', ...command)];
    const operation = await cli(app, once);
    const { operationId } = operation;
    expect(operation).toMatchObject({ projectId: id, kind: 'training', status: 'running' });
    await expect.poll(async () => (await app.snapshot()).pending, { timeout: 30_000 }).toContain(gate);
    const active = (await inspect()).project;
    expect(active).toMatchObject({ executionState: 'running', activeOperationId: operationId, finalPly: before.project.finalPly });
    const stop = await invoke(app, [...auth, 'task', 'cancel', operationId]);
    if (stop.code === 0) expect(JSON.parse(stop.stdout)).toMatchObject({ operationId });
    else expect(JSON.parse(stop.stderr)).toMatchObject({ code: 'CANCELLED', details: { operationId } });
    await refused(app, ['task', 'wait', operationId], 'CANCELLED');
    await idle(app);
    await refused(app, once, 'CANCELLED');
    await app.stop();
    await app.start();
    const current = await inspect();
    expect(current.project).toMatchObject({ executionState: 'completed', finalPly: before.project.finalPly });
    expect(await sha(current.project.finalPly)).toBe(hash);
    expect(current.operations.filter((r: any) => r.operationId === operationId)).toMatchObject([{ status: 'cancelled' }]);
    expect((await cli(app, ['project', 'list'])).projects).toHaveLength(1);
    expect(calls(await app.snapshot(), 'train')).toHaveLength(2);
    expect(calls(await app.snapshot(), 'mapper')).toHaveLength(1);
  });
});

test.describe('ordinary reconstruction alternatives', () => {
  // Distinguish the original, A and B even if two matchers use the same image set.
  test.use({ scenario: { name: 'desktop-candidates', inputs, faults: [
    { operation: 'colmap:mapper', occurrence: 2, outcome: 'success', registered: 29 },
    { operation: 'colmap:mapper', occurrence: 3, outcome: 'success', registered: 28 },
  ] } });

  test('CLI rejects stale or rejected selections, persists B and trains on B after restart', async ({ app }) => {
    const ref = await generate(app, '--stop-after', 'reconstruction');
    const pair = await alternatives(app, ref);
    const { a, b, root } = pair;
    const before = await sha(path.join(root, 'state.json'));
    await refused(app, decision(ref, 'adopt', a.id, a.revision), 'STALE_REVISION');
    expect(await sha(path.join(root, 'state.json'))).toBe(before);
    expect(await cli(app, decision(ref, 'reject', a.id, b.revision)))
      .toMatchObject({ id: a.id, status: 'rejected', revision: 3 });
    await refused(app, decision(ref, 'adopt', a.id, 3), 'INVALID_STAGE');
    expect(await cli(app, decision(ref, 'adopt', b.id, 3)))
      .toMatchObject({ id: b.id, status: 'active', revision: 4 });
    await refused(app, decision(ref, 'reject', b.id, 4), 'INVALID_STAGE');
    const chosen = await list(app, ref);
    expect(chosen).toMatchObject({ active: b.id, revision: 4 });
    expect(calls(await app.snapshot(), 'train')).toHaveLength(0);
    await reopenWaitingProject(app);
    expect(await list(app, ref)).toEqual(chosen);
    expect((await waiting(app, ref, 'reconstruction')).identity).toBe(b.artifactIdentity);
    const done = await cli(app, resume(ref));
    expect(done).toMatchObject({ status: 'completed', taskId: ref.taskId });
    expect(done.runId).not.toBe(ref.runId);
    await trainedOnB(app, done, pair);
  });

  test('GUI decisions require confirmation and revoke a delegated writer before adoption', async ({ app }, info) => {
    const ref = await generate(app, '--stop-after', 'reconstruction');
    const { a, b, root } = await alternatives(app, ref);
    await app.selectTask(ref.taskId);
    const panel = app.page.locator('.reconstruction-candidates');
    const row = (id: string) => panel.locator('[data-candidate-id="' + id + '"]');
    await panel.locator('header button').click();
    await app.page.screenshot({ path: info.outputPath('alternatives.png') });
    for (const candidate of [a, b]) {
      const item = row(candidate.id);
      await expect(item).toHaveAttribute('data-status', 'candidate');
      await expectCandidateStats(item, candidate);
      await expect(item.locator('svg')).toHaveCount(0);
      await item.locator('summary').click();
      const names: string[] = candidate.registered.map((v: { name: string }) => candidate.sourceNames[v.name]);
      const absent: string[] = candidate.unregistered.map((name: string) => candidate.sourceNames[name]);
      expect([...names, ...absent].sort()).toEqual((await readdir((await app.snapshot()).inputs[0])).sort());
      const svg = item.locator('svg[role="img"]');
      await expect(svg).toBeVisible();
      await expect(svg.locator('circle')).toHaveCount(names.length);
      expect((await svg.locator('circle title').allTextContents()).sort()).toEqual([...names].sort());
      const lists = item.locator('details ul');
      await expect(lists).toHaveCount(2);
      const registered = lists.first().locator('li');
      await expect(registered).toHaveCount(names.length);
      expect((await registered.allTextContents()).map(v => v.split(' · ')[0]).sort()).toEqual([...names].sort());
      await expect(lists.last().locator('li')).toHaveText(absent);
      await item.locator('summary').click();
    }
    await row(a.id).locator('[data-candidate-action="reject"]').click();
    const dialog = app.page.locator('.candidate-decision[role=dialog]');
    await expectCandidateStats(dialog, a);
    await expect(dialog.locator('[data-confirm-candidate]')).toHaveText('拒绝');
    await app.page.screenshot({ path: info.outputPath('reject.png') });
    await dialog.locator('button:not([data-confirm-candidate])').click();
    await expect(dialog).toHaveCount(0);
    expect((await list(app, ref)).revision).toBe(2);
    await switchControl(app, true);
    const revision = (await cli(app, ['control', 'status'])).revision;
    const lease = await cli(app, ['control', 'connect', '--control-revision', String(revision)]);
    await expect(control(app)).toHaveAccessibleDescription(/Agent 已连接/);
    await switchControl(app, false);
    const before = await sha(path.join(root, 'state.json'));
    for (const args of [decision(ref, 'reject', b.id, 2), decision(ref, 'adopt', a.id, 2), resume(ref)]) {
      await refused(app, ['--agent-session', lease.session, '--control-revision', String(revision), ...args], 'CONTROL_CHANGED');
    }
    expect(await sha(path.join(root, 'state.json'))).toBe(before);
    for (const [candidate, action, rev] of [[a, 'reject', 2], [b, 'adopt', 3]] as const) {
      const { id } = candidate;
      await row(id).locator('[data-candidate-action="' + action + '"]').click();
      await expectCandidateStats(dialog, candidate);
      await expect(dialog.locator('[data-confirm-candidate]')).toHaveText(action === 'reject' ? '拒绝' : '采用');
      expect((await list(app, ref)).revision).toBe(rev);
      await dialog.locator('[data-confirm-candidate]').click();
      await expect(dialog).toHaveCount(0);
      await expect(row(id)).toHaveAttribute('data-status', action === 'reject' ? 'rejected' : 'active');
      await expect.poll(() => list(app, ref)).toMatchObject({ revision: rev + 1, candidates: expect.arrayContaining([
        expect.objectContaining({ id, status: action === 'reject' ? 'rejected' : 'active' }),
      ]) });
    }
    expect((await list(app, ref)).active).toBe(b.id);
    expect((await waiting(app, ref, 'reconstruction')).identity).toBe(b.artifactIdentity);
    expect(calls(await app.snapshot(), 'train')).toHaveLength(0);
    await openTaskHistory(app, ref.taskId);
    await history(app, ref, 'cli', 'waiting');
    for (const candidate of [a, b]) await history(app, candidate.operationId, 'cli', 'completed');
  });

  test('MCP stops at reconstruction, adopts CLI B under delegation and hands training back to manual control', async ({ app }) => {
    const client = await connectNativeMcp(app);
    const source = { input_path: (await app.snapshot()).inputs[0], quality: 'fast',
      generation_policy: { geometryAssistanceEnabled: false } };
    const inspection = await client.call('inspect_generation_input', source);
    const created = await client.call('create_generation_task', {
      ...source, preflight_id: inspection.preflight_id, input_source_identity: inspection.input_source_identity,
      client_request_id: randomUUID(), answers: {}, stop_after: 'reconstruction',
      gpu_selection: { localDeviceId: 'e2e-gpu-0', deviceKind: 'discreteGpu', selectionConfidence: 'ordered' },
    });
    const start = await client.call('start_task', { task_id: created.task_id });
    expect(start).toMatchObject({ accepted: true, task_id: created.task_id, run_id: expect.any(String) });
    const ref = { taskId: start.task_id, runId: start.run_id };
    const pair = await alternatives(app, ref);
    const ids = { task_id: ref.taskId, run_id: ref.runId };
    expect(await client.call('list_candidates', ids)).toEqual(await list(app, ref));
    await app.selectTask(ref.taskId);
    await history(app, ref, 'mcp', 'waiting');
    await expectTaskConfiguration(app, ref.taskId, 'ordinary', 'fast');
    await switchControl(app, true);
    // Switching control alone does not make a manual MCP run an Agent run.
    await expectTaskConfiguration(app, ref.taskId, 'ordinary', 'fast');
    const controlRevision = (await client.call('get_app_status', {})).control.revision;
    const lease = await cli(app, ['control', 'connect', '--via', 'mcp', '--control-revision', String(controlRevision)]);
    expect(lease.revision).toBe(controlRevision);
    const auth = { control_revision: controlRevision, agent_session: lease.session };
    const pick = { ...ids, candidate_id: pair.b.id, expected_revision: 2 };
    await expect(client.call('adopt_candidate', pick)).rejects.toThrow(/CONTROL_NOT_GRANTED/);
    await expect(client.call('adopt_candidate', { ...pick, ...auth, expected_revision: 1 })).rejects.toThrow(/STALE_REVISION/);
    expect(await client.call('adopt_candidate', { ...pick, ...auth }))
      .toMatchObject({ id: pair.b.id, revision: 3, status: 'active' });
    expect(await client.call('reject_candidate', { ...ids, ...auth, candidate_id: pair.a.id, expected_revision: 3 }))
      .toMatchObject({ id: pair.a.id, revision: 4, status: 'rejected' });
    expect(await client.call('list_candidates', ids)).toMatchObject({ active: pair.b.id, revision: 4 });
    expect(calls(await app.snapshot(), 'train')).toHaveLength(0);

    const next = { task_id: ref.taskId, expected_run_id: ref.runId, stop_after: 'training' };
    const resumed = await client.call('resume_task', { ...next, ...auth });
    expect(resumed).toMatchObject({ accepted: true, task_id: ref.taskId, run_id: expect.any(String) });
    expect(resumed.run_id).not.toBe(ref.runId);
    const trained = { taskId: ref.taskId, runId: resumed.run_id };
    await waiting(app, trained, 'training');
    await openTaskHistory(app, ref.taskId);
    await history(app, ref, 'mcp', 'completed');
    await history(app, trained, 'mcp', 'waiting');
    await switchControl(app, false);
    const publish = { task_id: trained.taskId, expected_run_id: trained.runId };
    const state = path.join(pair.root, 'state.json'), digest = await sha(state);
    await expect(client.call('resume_task', { ...publish, ...auth })).rejects.toThrow(/CONTROL_CHANGED/);
    expect(await sha(state)).toBe(digest);
    const final = await cli(app, resume(trained));
    expect(final).toMatchObject({ status: 'completed', taskId: ref.taskId });
    await trainedOnB(app, final, pair);
    await openTaskHistory(app, ref.taskId);
    await history(app, ref, 'mcp', 'completed');
    await history(app, trained, 'mcp', 'completed');
    await history(app, final, 'cli', 'completed');
    const result = await expandStep(runSteps(app, trained, 'trainingSplats'));
    await expect(result.locator('.step-preview')).toHaveCount(1);
    const { project } = await cli(app, ['project', 'inspect', final.projectId]);
    await expectFileManagerTarget(app, result.locator('.step-locate'), project.finalPly, 'model');
    // Delegation was granted only for the middle run, even though the first
    // two runs share the same transport and all three share a task.
    await expect(stepButton(lastRunStep(app, ref)).locator('.by-agent')).toHaveCount(0);
    await expect(stepButton(lastRunStep(app, trained)).locator('.by-agent')).toHaveText('Agent');
    await expect(stepButton(lastRunStep(app, final)).locator('.by-agent')).toHaveCount(0);
    const config = await expectTaskConfiguration(app, ref.taskId, 'ordinary', { agent: 'fast' });
    const hardware = config.locator('.generation-hardware-section');
    await expect(hardware.locator('.generation-gpu-value')).toContainText('E2E GPU 0');
    await expect(hardware.locator('.generation-hardware-states, [role="combobox"]')).toHaveCount(0);
    await expect(hardware.locator('.generation-gpu-icon')).toHaveCount(1);
    const layout = await hardware.evaluate(element => {
      const label = element.querySelector<HTMLElement>('.generation-gpu-label')!.getBoundingClientRect();
      const value = element.querySelector<HTMLElement>('.generation-gpu-value')!.getBoundingClientRect();
      const icon = element.querySelector<HTMLElement>('.generation-gpu-icon')!.getBoundingClientRect();
      return { delta: Math.abs(label.left - value.left), iconLeft: icon.right <= label.left };
    });
    expect(layout.delta).toBeLessThanOrEqual(1);
    expect(layout.iconLeft).toBe(true);
    await expectCleanHistory(app, ref.taskId, ref.runId, trained.runId, final.runId);
  });

  test('04-13 revoke the delegated candidate writer from a different project before any decision', async ({ app }) => {
    const original = await generate(app, '--stop-after', 'reconstruction');
    const other = await generate(app, '--stop-after', 'masks');
    const parked = await waiting(app, other, 'masks');
    const parkedFile = path.join(parked.project.path, 'state.json');
    const parkedHash = await sha(parkedFile);
    expect(other.taskId).not.toBe(original.taskId);

    await app.selectTask(original.taskId);
    await switchControl(app, true);
    const { revision } = await cli(app, ['control', 'status']);
    const lease = await cli(app, ['control', 'connect', '--control-revision', String(revision)]);
    const auth = ['--agent-session', lease.session, '--control-revision', String(revision)];
    const pair = await alternatives(app, original, auth);
    const { b, root } = pair;
    const choices = await list(app, original);
    const before = await sha(path.join(root, 'state.json'));
    const prior = await readdir(root);
    const projectId = app.task(await app.snapshot(), original.taskId).project_id!;

    await app.selectTask(other.taskId);
    await expect(control(app).getByRole('button', { name: 'Agent 接管' })).toHaveAttribute('aria-pressed', 'true');
    await switchControl(app, false);
    const adopt = decision(original, 'adopt', b.id, choices.revision);
    for (const args of [
      adopt, decision(original, 'reject', b.id, choices.revision), b.request,
      resume(original), write('export', '--project-id', projectId, '--format', 'ply'),
    ]) {
      await refused(app, [...auth, ...args], 'CONTROL_CHANGED');
    }
    // Granting control again, even for the same work, cannot revive the old lease.
    await switchControl(app, true);
    await refused(app, [...auth, ...adopt], 'CONTROL_CHANGED');
    await switchControl(app, false);
    expect(await list(app, original)).toEqual(choices);
    expect(await sha(path.join(root, 'state.json'))).toBe(before);
    expect(await readdir(root)).toEqual(prior);
    expect(await sha(parkedFile)).toBe(parkedHash);
    expect(calls(await app.snapshot(), 'mapper')).toHaveLength(3);

    await app.selectTask(original.taskId);
    const panel = app.page.locator('.reconstruction-candidates');
    await panel.locator('header button').click();
    await panel.locator('[data-candidate-id="' + b.id + '"] [data-candidate-action="adopt"]').click();
    const dialog = app.page.locator('.candidate-decision[role=dialog]');
    await expectCandidateStats(dialog, b);
    await expect(dialog.locator('[data-confirm-candidate]')).toHaveText('采用');
    await dialog.locator('[data-confirm-candidate]').click();
    await expect(dialog).toHaveCount(0);
    await expect.poll(() => list(app, original)).toMatchObject({ active: b.id, revision: choices.revision + 1 });
    expect((await waiting(app, original, 'reconstruction')).identity).toBe(b.artifactIdentity);
    expect(calls(await app.snapshot(), 'train')).toHaveLength(0);
    const done = await cli(app, resume(original));
    await trainedOnB(app, done, pair);
    expect((await waiting(app, other, 'masks')).identity).toBe(parked.identity);
    expect(await sha(parkedFile)).toBe(parkedHash);
  });
});

// The host publishes to exports/. Decode the actual delivery independently of
// the WebView encoder, in the same PLY basis as the original project model.
async function positions(bytes: Buffer, format: 'ply' | 'sog' | 'spz') {
  WorkerQueue.maxWorkers = 0;
  WebPCodec.wasmUrl = path.resolve('node_modules/@playcanvas/splat-transform/lib/webp.wasm');
  const fileSystem = new MemoryReadFileSystem(), filename = 'delivery.' + format;
  fileSystem.set(filename, bytes);
  const options = { filename, inputFormat: format, fileSystem };
  const info = await readFileInfo(options);
  const sources = await decodeModel(options), pool = createChunkDataPool({ maxPooledBytes: 0 });
  try {
    expect(sources).toHaveLength(1);
    const table = await materializeToDataTable(bakeTransform(sources[0], Transform.PLY), pool, new Set(['position']));
    const x = Array.from(table.getColumnByName('x')!.data).sort((a, b) => a - b);
    expect(x).toHaveLength(info.numGaussians);
    expect(x.every(Number.isFinite)).toBe(true);
    return { sh: info.shBands, x };
  } finally {
    await Promise.all(sources.map(source => source.close()));
    pool.destroy();
  }
}

async function delivery(app: NativeApp, done: TaskRef, format: string, ...args: string[]) {
  const s = await app.snapshot(), project = app.project(s, done.taskId);
  const projectId = app.task(s, done.taskId).project_id;
  const render = format === 'png';
  const receipt = await cli(app, write(render ? 'render' : 'export', '--project-id', projectId,
    ...(render ? args : ['--format', format])));
  expect(receipt).toMatchObject({ status: 'completed', projectId, result: {
    projectId, format, splatCount: project.metadata.output.splatCount, editRevision: expect.any(Number),
  } });
  const result = receipt.result;
  expect(path.dirname(result.path)).toBe(path.join(project.path, 'exports'));
  expect(path.basename(result.path)).toMatch(render ? /^render-[\da-f-]+\.png$/ : /^cli-[\da-f-]+\.(ply|sog|spz)$/);
  expect(path.extname(result.path)).toBe('.' + format);
  const bytes = await readFile(result.path);
  expect(bytes.length).toBe(result.fileSize);
  return { receipt, bytes };
}

test('CLI exports PLY, SOG and SPZ from the completed desktop project without another training run', async ({ app }) => {
  const done = await generate(app);
  const s = await app.waitTerminal('completed', done.taskId);
  const root = app.project(s, done.taskId).path;
  const file = path.join(root, 'final.ply'), digest = await sha(file);
  const original = await positions(await readFile(file), 'ply');
  expect(original.x.length).toBeGreaterThan(0);
  const operations = new Set<string>();
  for (const format of ['ply', 'sog', 'spz'] as const) {
    const { bytes, receipt } = await delivery(app, done, format);
    const decoded = await positions(bytes, format);
    expect(decoded.sh).toBe(original.sh);
    expect(decoded.x).toHaveLength(original.x.length);
    for (const [i, x] of decoded.x.entries()) expect(x).toBeCloseTo(original.x[i], 2);
    operations.add(receipt.operationId);
  }
  expect(operations.size).toBe(3);
  expect(await sha(file)).toBe(digest);
  expect(calls(await app.snapshot(), 'train')).toEqual(calls(s, 'train'));
  const timeline = await openTaskHistory(app, done.taskId);
  await history(app, done, 'cli', 'completed');
  for (const id of operations) await history(app, id, 'cli', 'completed');
  const exports = timeline.locator('li.execution-row[data-stage="export"][data-operation-id]');
  await expect(exports.locator('.execution-title')).toHaveText(['导出 PLY', '导出 SOG', '导出 SPZ']);
  expect(await exports.evaluateAll(rows => rows.map(row => row.getAttribute('data-operation-id')))).toEqual([...operations]);
  await expect(exports.locator('.by-agent')).toHaveCount(0);
  await expectCleanHistory(app, done.taskId, done.runId, ...operations);
});

test('CLI render rejects a degenerate camera and produces distinct decoded views at the requested size', async ({ app }) => {
  test.skip(process.env.OOOSPLAT_E2E_REQUIRE_PREVIEW !== '1', 'Requires native viewport acceptance');
  const done = await generate(app);
  const s = await app.waitTerminal('completed', done.taskId);
  const root = app.project(s, done.taskId).path;
  const file = path.join(root, 'final.ply'), digest = await sha(file);
  const before = await readdir(root);
  await refused(app, ['--dry-run', 'render', '--project-id', done.projectId, '--eye', '0,0,0', '--target', '0,0,0'],
    'INVALID_ARGUMENT');
  expect(await readdir(root)).toEqual(before);
  const pixels: string[] = [];
  for (const x of [0, 1]) {
    const { bytes, receipt } = await delivery(app, done, 'png', '--eye', [x, 0, 4].join(','),
      '--target', [x, 0, 0].join(','), '--width', '320', '--height', '180', '--fov', '60');
    expect(receipt.result.view).toEqual({ eye: [x, 0, 4], target: [x, 0, 0], up: [0, 1, 0], width: 320, height: 180, fov: 60 });
    expect(bytes.subarray(0, 8).toString('hex')).toBe('89504e470d0a1a0a');
    const view = await app.page.evaluate(async encoded => {
      const png = Uint8Array.from(atob(encoded), c => c.charCodeAt(0));
      const bitmap = await createImageBitmap(new Blob([png], { type: 'image/png' }));
      const { width, height } = bitmap;
      const canvas = document.createElement('canvas');
      canvas.width = width;
      canvas.height = height;
      const ctx = canvas.getContext('2d')!;
      ctx.drawImage(bitmap, 0, 0);
      bitmap.close();
      const data = ctx.getImageData(0, 0, width, height).data;
      return { width, height, colors: new Set(new Uint32Array(data.buffer)).size,
        hash: Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', new Uint8Array(data)))).join(',') };
    }, bytes.toString('base64'));
    expect(view).toMatchObject({ width: 320, height: 180 });
    expect(view.colors).toBeGreaterThan(1);
    pixels.push(view.hash);
  }
  expect(pixels[0]).not.toBe(pixels[1]);
  expect(await sha(file)).toBe(digest);
  expect(calls(await app.snapshot(), 'train')).toEqual(calls(s, 'train'));
});
