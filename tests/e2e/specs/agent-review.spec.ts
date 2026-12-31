import { createHash, randomUUID } from 'node:crypto';
import { lstat, readFile, readdir, realpath, writeFile } from 'node:fs/promises';
import path from 'node:path';
import type { DesktopSnapshot } from '../../../src/lib/desktopControl';
import { flags } from '../expected/recipes';
import { completed, json, sha } from '../fixtures/lifecycle';
import { expect, test, type NativeApp, type Scenario, type Snapshot, type TaskRef } from '../fixtures/native';

const width = 96, height = 64, count = 30;
const inputs: Scenario['inputs'] = [{ name: 'photos', kind: 'images', count, width, height, alpha: false, jpeg: false }];
const goal = 'Check registration and compare the rendered subject with the training photos.';
const digest = /^[a-f0-9]{64}$/;
test.use({ scenario: { name: 'agent-review', inputs, reviewFixture: true } });
test.beforeEach(() => test.setTimeout(150_000));

type Lease = { session: string; revision: number };
type Stage = 'masks' | 'reconstruction' | 'delivery';
type Image = { file: string; view: string; width: number; height: number; sha256: string };
type Comparison = Image & { sourceSha256: string; projectedSplats: number; coveredPixels: number };
type Proof = TaskRef & { evidence: string; identity: string };
const auth = (lease: Lease) => ['--agent-session', lease.session, '--control-revision', String(lease.revision)];
const bind = (ref: TaskRef) => [ref.taskId, '--run-id', ref.runId];
const resume = (ref: TaskRef) => ['--request-id', randomUUID(), 'task', 'resume', ...bind(ref)];
const inspect = (ref: TaskRef, ...args: string[]) => ['review', 'inspect', ...bind(ref), ...args];
const decide = (proof: Proof, action: 'approve' | 'retry' | 'correct' | 'reject', reason: string, ...args: string[]) =>
  ['review', 'decide', ...bind(proof), '--evidence', proof.evidence, '--decision', action, '--reason', reason, ...args];
const approve = (proof: Proof) => decide(proof, 'approve', 'Compared the three image pairs.', '--visual');
const calls = (s: Snapshot, operation: string) => s.calls.filter(c => c.operation === operation);
const desktop = (app: NativeApp): Promise<DesktopSnapshot> =>
  app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('desktop_snapshot'));
const idle = (app: NativeApp) => expect.poll(() => desktop(app)).toMatchObject({ active: null, settling: false });
const controls = (app: NativeApp) => app.page.locator('.topbar-actions').getByRole('group', { name: '全局控制权' });
const invoke = (app: NativeApp, args: string[], lease?: Lease) =>
  app.runCli(['--json', ...(lease ? auth(lease) : []), ...args], 'ooosplat-e2e');

async function cli(app: NativeApp, args: string[], lease?: Lease) {
  const reply = await invoke(app, args, lease);
  expect(reply.code, reply.stderr).toBe(0);
  return JSON.parse(reply.stdout);
}

async function refused(app: NativeApp, args: string[], code: string, lease?: Lease) {
  const reply = await invoke(app, args, lease);
  expect(reply.code, reply.output).toBe(1);
  expect(reply.stdout.trim()).toBe('');
  expect(JSON.parse(reply.stderr)).toMatchObject({ code, message: expect.stringMatching(/\S/) });
}

async function transfer(app: NativeApp, agent: boolean) {
  await idle(app);
  const button = controls(app).getByRole('button', { name: agent ? 'Agent 接管' : '人工接管', exact: true });
  await button.click();
  await expect(button).toHaveAttribute('aria-pressed', 'true');
  await expect(controls(app)).toHaveAttribute('aria-busy', 'false');
  expect(await desktop(app)).toMatchObject({ agent, connected: false });
}

async function connect(app: NativeApp): Promise<Lease> {
  const { revision } = await cli(app, ['control', 'status']);
  const lease = await cli(app, ['control', 'connect', '--control-revision', String(revision)]);
  expect(lease).toMatchObject({ revision, session: expect.stringMatching(/\S/) });
  await expect(controls(app)).toHaveAccessibleDescription(/Agent 已连接/);
  return lease;
}

async function delegate(app: NativeApp) {
  await transfer(app, true);
  return connect(app);
}

async function generateArgs(app: NativeApp, manifest?: string) {
  const source = manifest ? ['--input-manifest', manifest] : [(await app.snapshot()).inputs[0]];
  return ['--request-id', randomUUID(), 'generate', ...source, '--quality', 'fast', '--gpu', 'e2e-gpu-0',
    '--geometry-assistance', 'false', '--projects-root', path.join(app.root, 'projects')];
}

async function generate(app: NativeApp, lease: Lease, options: string[] = [], manifest?: string): Promise<TaskRef> {
  const result = await cli(app, [...await generateArgs(app, manifest), '--review-goal', goal, ...options], lease);
  expect(result).toMatchObject({ taskId: expect.any(String), runId: expect.any(String), status: 'waiting',
    executionState: 'waitingForReview', waitingReason: 'review' });
  return { taskId: result.taskId, runId: result.runId };
}

// A decision acknowledges admission. Only the new task run can report the next checkpoint or publication.
async function advance(app: NativeApp, lease: Lease, previous: TaskRef, args: string[]): Promise<TaskRef> {
  const result = await cli(app, args, lease);
  expect(result).toMatchObject({ taskId: previous.taskId, runId: expect.any(String), accepted: true });
  expect(result.runId).not.toBe(previous.runId);
  return { taskId: result.taskId, runId: result.runId };
}

async function unpublished(root: string) {
  expect(await readdir(root)).not.toContain('final.ply');
  expect(await readdir(path.join(root, 'work'))).not.toContain('publish-transaction.json');
}

async function waiting(app: NativeApp, lease: Lease, ref: TaskRef, stage: Stage) {
  const task = await cli(app, ['task', 'wait', ref.taskId], lease);
  expect(task).toMatchObject({ ...ref, status: 'waiting', substage: stage, result: null,
    review: { goal, pending: stage, closed: false, deadline: expect.any(String) },
    actions: expect.arrayContaining(['review.inspect', 'review.approve', 'review.reject']) });
  expect(task.actions).not.toContain('resume');
  await idle(app);
  const s = await app.snapshot(), project = app.project(s, ref.taskId);
  expect(app.task(s, ref.taskId)).toMatchObject({ status: 'waiting', run_id: ref.runId, substage: stage });
  expect(project.state.inputs.stageControl).toMatchObject({ waitingRun: ref.runId, review: { waiting: stage } });
  await unpublished(project.path);
  return { task, project, s };
}

async function evidence(app: NativeApp, lease: Lease, ref: TaskRef, stage: Stage, ...args: string[]) {
  const proof = await cli(app, inspect(ref, ...args), lease);
  expect(proof).toMatchObject({ ...ref, stage, identity: expect.stringMatching(digest),
    evidence: expect.stringMatching(digest), review: { goal, pending: stage } });
  expect(proof.evidence).not.toBe(proof.identity);
  return proof;
}

async function png(app: NativeApp, image: Image) {
  expect(path.isAbsolute(image.file)).toBe(true);
  const file = await realpath(image.file);
  expect(path.dirname(path.dirname(file))).toBe(path.join(await realpath(app.root), 'app-data'));
  expect(path.basename(path.dirname(file))).toMatch(/^review-/);
  const info = await lstat(image.file);
  expect(info.isFile() && info.nlink === 1).toBe(true);
  const data = await readFile(file);
  expect(data.subarray(0, 8).toString('hex')).toBe('89504e470d0a1a0a');
  expect([data.readUInt32BE(16), data.readUInt32BE(20)]).toEqual([image.width, image.height]);
  expect(createHash('sha256').update(data).digest('hex')).toBe(image.sha256);
  return { file, data };
}

// Decode both PNGs in WebView2 and compare the actual left panel pixel for pixel.
// The right panel must contain rendered pixels. No assertion rates visual quality.
async function comparePanels(app: NativeApp, pair: Buffer, source: Buffer) {
  const result = await app.page.evaluate(async encoded => {
    const canvas = document.createElement('canvas');
    const ctx = canvas.getContext('2d')!;
    const decode = async (value: string) => {
      const bytes = Uint8Array.from(atob(value), c => c.charCodeAt(0));
      return createImageBitmap(new Blob([bytes], { type: 'image/png' }));
    };
    const [photo, comparison] = await Promise.all(encoded.map(decode));
    const { width, height } = photo;
    canvas.width = width * 2;
    canvas.height = height;
    ctx.drawImage(comparison, 0, 0);
    const left = ctx.getImageData(0, 0, width, height).data;
    const right = ctx.getImageData(width, 0, width, height).data;
    ctx.drawImage(photo, 0, 0);
    const original = ctx.getImageData(0, 0, width, height).data;
    photo.close();
    comparison.close();
    const hash = await crypto.subtle.digest('SHA-256', new Uint8Array(right));
    return { width, height, renderHash: Array.from(new Uint8Array(hash)).join(','),
      matches: left.every((v, i) => v === original[i]),
      rendered: right.some((v, i) => i % 4 !== 3 && v > 0), distinct: right.some((v, i) => v !== left[i]) };
  }, [source.toString('base64'), pair.toString('base64')]);
  expect(result).toMatchObject({ width, height, matches: true, rendered: true, distinct: true });
  return result.renderHash;
}

async function delivery(app: NativeApp, lease: Lease, ref: TaskRef, registered = count) {
  const { task, project, s } = await waiting(app, lease, ref, 'delivery');
  const receipt = project.state.inputs.stageControl.review.delivery;
  expect(project.state.stage).toBe('exporting');
  expect(receipt.training).toEqual(project.state.inputs.stageControl.waiting);
  const train = calls(s, 'train').at(-1)!;
  expect(train).toMatchObject({ engine: 'brush', outcome: 'success' });
  const index = train.args.indexOf('--export-path');
  expect(index).toBeGreaterThanOrEqual(0);
  const candidate = path.join(train.args[index + 1], 'final.ply.tmp');
  expect(await realpath(path.join(project.path, receipt.relativePath))).toBe(await realpath(candidate));
  const identity = await sha(candidate);
  expect(receipt).toMatchObject({ approved: false, sha256: identity });
  expect(project.state.artifactManifests.entries.brushCandidate.files).toMatchObject([{ sha256: identity }]);
  const proof = await evidence(app, lease, ref, 'delivery');
  expect(proof).toMatchObject({ identity, sha256: identity, splatCount: 64, registeredViews: registered,
    layout: { left: 'trainingImage', right: 'render' } });
  const images: Comparison[] = proof.images;
  expect(images).toHaveLength(3);
  for (const field of ['file', 'view', 'sha256', 'sourceSha256'] as const) {
    expect(new Set(images.map(i => i[field])).size, field).toBe(3);
  }
  const files: Awaited<ReturnType<typeof png>>[] = [], renders = new Set<string>();
  for (const image of images) {
    expect(image).toMatchObject({ width: width * 2, height });
    expect(image.projectedSplats).toBeGreaterThan(0);
    expect(image.coveredPixels).toBeGreaterThan(0);
    expect(path.basename(image.view)).toBe(image.view);
    const file = await png(app, image);
    const source = await readFile(path.join(project.path, 'work/brush/dataset/images', image.view));
    expect(createHash('sha256').update(source).digest('hex')).toBe(image.sourceSha256);
    renders.add(await comparePanels(app, file.data, source));
    files.push(file);
  }
  expect(renders.size).toBe(3);
  await unpublished(project.path);
  return { task, project, s, proof, files, candidate, identity };
}

async function publish(app: NativeApp, lease: Lease, proof: Proof) {
  const command = approve(proof);
  const ref = await advance(app, lease, proof, command);
  const task = await cli(app, ['task', 'wait', ref.taskId], lease);
  expect(task).toMatchObject({ ...ref, status: 'completed', review: { pending: null, deadline: null } });
  await idle(app);
  const s = await completed(app, ref.taskId), project = app.project(s, ref.taskId);
  const final = path.join(project.path, 'final.ply'), transaction = path.join(project.path, 'work/publish-transaction.json');
  expect(await sha(final)).toBe(proof.identity);
  const published = await json(transaction);
  expect(published).toMatchObject({ phase: 'reconciled', destinationRelativePath: 'final.ply',
    candidateSha256: proof.identity, outputSha256: proof.identity });
  await refused(app, command, 'STALE_RUN_ID', lease);
  await idle(app);
  const after = await app.snapshot();
  expect(after.calls).toEqual(s.calls);
  expect(after.tasks).toHaveLength(1);
  expect(app.task(after, ref.taskId).runs).toEqual(app.task(s, ref.taskId).runs);
  expect(await sha(final)).toBe(proof.identity);
  expect(await json(transaction)).toEqual(published);
  return { task, s, project };
}

test('review requires both desktop delegation and a session, and remains opt-in for a connected CLI', async ({ app }) => {
  expect(await desktop(app)).toMatchObject({ agent: false, connected: false });
  const plan = await cli(app, ['--dry-run', ...await generateArgs(app), '--review-goal', goal]);
  expect(plan).toMatchObject({ preflight: true, missing: ['agent_session'], details: { review: { goal } } });
  expect(plan.compute).toEqual(['features', 'matching', 'reconstruction', 'trainingDataset', 'training']);
  expect(plan.affects).toEqual([...plan.compute, 'publication']);
  const stopped = await cli(app, ['--dry-run', '--stop-after', 'reconstruction', ...await generateArgs(app)]);
  expect(stopped.compute).toEqual(['features', 'matching', 'reconstruction']);
  expect(stopped.affects).toEqual(plan.affects);
  await refused(app, [...await generateArgs(app), '--review-goal', goal], 'AGENT_REQUIRED');
  await transfer(app, true);
  await refused(app, [...await generateArgs(app), '--review-goal', goal], 'CONTROL_NOT_GRANTED');
  const before = await app.snapshot();
  expect(before.tasks).toEqual([]);
  expect(before.projects).toEqual([]);
  expect(before.calls.filter(c => ['feature_extractor', 'mapper', 'train'].includes(c.operation))).toEqual([]);

  const lease = await connect(app);
  const plain = await cli(app, await generateArgs(app), lease);
  expect(plain.status).toBe('completed');
  expect(await cli(app, ['task', 'status', plain.taskId])).toMatchObject({ review: null, status: 'completed' });
  const done = await completed(app, plain.taskId);
  expect(done.tasks).toHaveLength(1);
  expect(calls(done, 'train')).toHaveLength(1);
});

test('30 registered photos go straight to delivery, with fresh evidence required after a takeover', async ({ app }) => {
  const lease = await delegate(app), ref = await generate(app, lease);
  const first = await delivery(app, lease, ref);
  const { task, project, s, proof, identity, files } = first;
  expect(task.review).toMatchObject({ maxRetries: 2, timeoutMinutes: 30, output: 'ply', history: [] });
  expect(task.actions).toContain('review.retry');
  expect(proof.remainingRetries).toBe(2);
  expect(app.task(s, ref.taskId)).toMatchObject({ source: 'cli', agent_created: true });
  expect(app.task(s, ref.taskId).runs).toHaveLength(1);
  expect(project.state.brushTraining.fineSplatBudget).toMatchObject({ registeredImages: count, sparsePoints: 256 });
  expect(calls(s, 'mapper')).toHaveLength(1);
  expect(calls(s, 'train')).toHaveLength(1);
  await refused(app, ['--dry-run', ...resume(ref)], 'REVIEW_REQUIRED', lease);
  await refused(app, resume(ref), 'REVIEW_REQUIRED', lease);
  await refused(app, inspect(ref), 'AGENT_REQUIRED');
  await refused(app, decide(proof, 'approve', 'No visual declaration.'), 'VISUAL_REVIEW_REQUIRED', lease);
  await refused(app, approve({ ...proof, evidence: identity }), 'STALE_EVIDENCE', lease);

  // Substitute a different valid PNG with the same dimensions from this test's private evidence directory.
  await writeFile(files[0].file, files[1].data);
  expect(await sha(files[0].file)).toBe(proof.images[1].sha256);
  await refused(app, approve(proof), 'STALE_EVIDENCE', lease);
  const replacement = await evidence(app, lease, ref, 'delivery');
  expect(replacement.identity).toBe(identity);
  expect(replacement.evidence).not.toBe(proof.evidence);
  await refused(app, approve(proof), 'STALE_EVIDENCE', lease);

  await transfer(app, false);
  await refused(app, approve(replacement), 'CONTROL_CHANGED', lease);
  await refused(app, resume(ref), 'AGENT_REQUIRED');
  const next = await delegate(app);
  expect(next.revision).toBeGreaterThan(lease.revision);
  await refused(app, approve(replacement), 'STALE_EVIDENCE', next);
  const fresh = await delivery(app, next, ref);
  expect(fresh.identity).toBe(identity);
  expect(fresh.proof.evidence).not.toBe(replacement.evidence);
  expect(fresh.task.review).toEqual(task.review);
  expect(fresh.s.calls).toEqual(s.calls);
  const registry = await readFile(path.join(app.root, 'app-data/tasks.json'), 'utf8');
  for (const secret of [lease.session, next.session, proof.evidence, fresh.proof.evidence]) {
    expect(registry.includes(secret)).toBe(false);
  }
  const done = await publish(app, next, fresh.proof);
  expect(done.task.review.history).toMatchObject([{ stage: 'delivery', decision: 'approve', runId: ref.runId }]);
  expect(calls(done.s, 'train')).toEqual(calls(s, 'train'));
  expect(calls(done.s, 'mapper')).toEqual(calls(s, 'mapper'));
  expect(app.task(done.s, ref.taskId).runs).toHaveLength(2);
});

async function closed(app: NativeApp, lease: Lease, ref: TaskRef, code: string) {
  await idle(app);
  const task = await cli(app, ['task', 'status', ref.taskId]);
  expect(task).toMatchObject({ ...ref, status: 'failed', result: null, error: { code }, actions: ['status'],
    review: { closed: true, pending: null, deadline: null } });
  const before = await app.snapshot(), root = app.project(before, ref.taskId).path;
  expect(app.task(before, ref.taskId)).toMatchObject({ status: 'failed', run_id: ref.runId, error: { code } });
  await refused(app, inspect(ref), 'REVIEW_CLOSED', lease);
  await refused(app, resume(ref), 'REVIEW_CLOSED', lease);
  const registry = await json(path.join(app.root, 'app-data/tasks.json'));
  expect(registry.tasks[ref.taskId]).toMatchObject({ status: 'failed', run_id: ref.runId,
    review: { closed: true, history: task.review.history }, error: { code } });
  await unpublished(root);
  expect((await app.snapshot()).calls).toEqual(before.calls);
  return task;
}

test('a new session at the same control revision must inspect again, and rejection retains an unpublished project', async ({ app }) => {
  const lease = await delegate(app), ref = await generate(app, lease);
  const first = await delivery(app, lease, ref);
  await cli(app, ['control', 'disconnect'], lease);
  const next = await connect(app);
  expect(next.revision).toBe(lease.revision);
  expect(next.session).not.toBe(lease.session);
  await refused(app, approve(first.proof), 'CONTROL_NOT_GRANTED', lease);
  await refused(app, approve(first.proof), 'STALE_EVIDENCE', next);
  const proof = await evidence(app, next, ref, 'delivery');
  expect(proof.identity).toBe(first.identity);
  const reason = 'The mock submission does not meet the requested goal.';
  const reject = decide(proof, 'reject', reason);
  expect(await cli(app, reject, next)).toMatchObject({ ...ref, status: 'failed', code: 'REVIEW_REJECTED' });
  await refused(app, reject, 'REVIEW_CLOSED', next);
  const task = await closed(app, next, ref, 'REVIEW_REJECTED');
  expect(task.review.history).toMatchObject([{ stage: 'delivery', decision: 'reject', runId: ref.runId, reason }]);
  expect(await sha(first.candidate)).toBe(first.identity);
  expect((await app.snapshot()).calls).toEqual(first.s.calls);
});

test.describe('approval crossing a desktop restart', () => {
  test.use({ scenario: { name: 'agent-review-transition', inputs, reviewFixture: true, barriers: [
    { id: 'approved-before-runner', operation: 'creationIntent', boundary: 'checkpoint', occurrence: 2 },
  ] } });

  test('an unconsumed approval restores the same deadline and requires a new inspection', async ({ app }) => {
    const lease = await delegate(app);
    const original = await generate(app, lease);
    const before = await delivery(app, lease, original);
    const accepted = await advance(app, lease, original, approve(before.proof));
    const hit = await app.waitHit('approved-before-runner');
    expect(hit.scope.runId).toBe(accepted.runId);
    await unpublished(before.project.path);
    await app.crash();
    await app.start();
    await expect(controls(app)).toBeVisible();
    const reopened = await cli(app, ['task', 'status', accepted.taskId]);
    expect(reopened).toMatchObject({ ...accepted, status: 'waiting', substage: 'delivery',
      review: { pending: 'delivery', deadline: before.task.review.deadline } });
    await unpublished(before.project.path);
    const next = await delegate(app);
    await refused(app, approve({ ...before.proof, ...accepted }), 'STALE_EVIDENCE', next);
    const renewed = await evidence(app, next, accepted, 'delivery');
    expect(renewed.identity).toBe(before.identity);
    expect(renewed.evidence).not.toBe(before.proof.evidence);
    const done = await publish(app, next, renewed);
    expect(calls(done.s, 'train')).toHaveLength(1);
  });
});

for (const timing of ['before-consume', 'after-checkpoint'] as const) {
  test.describe(`cancellation ${timing}`, () => {
    test.use({ scenario: { name: `agent-review-cancel-${timing}`, inputs, reviewFixture: true, barriers: [
      timing === 'before-consume'
        ? { id: 'cancel-review', operation: 'creationIntent', boundary: 'checkpoint', occurrence: 2 }
        : { id: 'cancel-review', operation: 'stageWait', boundary: 'written', occurrence: 1 },
    ] } });

    test('a durable review is recoverable after cancelling the writer', async ({ app }) => {
      const lease = await delegate(app);
      let ref: TaskRef, deadline: string | undefined, previous: Proof | undefined;
      if (timing === 'before-consume') {
        const original = await generate(app, lease);
        const before = await delivery(app, lease, original);
        deadline = before.task.review.deadline;
        previous = before.proof;
        ref = await advance(app, lease, original, approve(before.proof));
      } else {
        const submitted = await cli(app, ['--no-wait', ...await generateArgs(app), '--review-goal', goal], lease);
        ref = { taskId: submitted.taskId, runId: submitted.runId };
      }
      const hit = await app.waitHit('cancel-review');
      expect(hit.scope.runId).toBe(ref.runId);
      await cli(app, ['task', 'cancel', ref.taskId, '--run-id', ref.runId], lease);
      await idle(app);
      const reopened = await cli(app, ['task', 'status', ref.taskId], lease);
      expect(reopened).toMatchObject({ ...ref, status: 'waiting', substage: 'delivery',
        review: { pending: 'delivery', deadline: deadline ?? expect.any(String) } });
      await unpublished(app.project(await app.snapshot(), ref.taskId).path);
      if (previous) await refused(app, approve({ ...previous, ...ref }), 'STALE_EVIDENCE', lease);
      await app.stop();
      await app.start();
      await expect(controls(app)).toBeVisible();
      expect(await cli(app, ['task', 'status', ref.taskId])).toMatchObject({
        ...ref, status: 'waiting', review: { pending: 'delivery', deadline: reopened.review.deadline },
      });
      const next = await delegate(app);
      const renewed = await evidence(app, next, ref, 'delivery');
      const done = await publish(app, next, renewed);
      expect(calls(done.s, 'train')).toHaveLength(1);
    });
  });
}

test('an unanswered delivery expires even with an active CLI session and a valid inspection', async ({ app }) => {
  const lease = await delegate(app), ref = await generate(app, lease, ['--review-timeout-minutes', '1']);
  const first = await delivery(app, lease, ref);
  expect(first.task.review.timeoutMinutes).toBe(1);
  const deadline = Date.parse(first.task.review.deadline);
  expect(deadline).toBeGreaterThan(Date.now());
  // Exercise the desktop deadline watcher without changing the machine clock or the task registry.
  await expect.poll(() => cli(app, ['task', 'status', ref.taskId], lease),
    { intervals: [5_000], timeout: 80_000 }).toMatchObject({ ...ref, status: 'failed', error: { code: 'REVIEW_TIMEOUT' } });
  await refused(app, approve(first.proof), 'REVIEW_CLOSED', lease);
  const task = await closed(app, lease, ref, 'REVIEW_TIMEOUT');
  expect(task.review.history).toMatchObject([{ stage: 'delivery', decision: 'timeout', runId: ref.runId }]);
  expect(Date.parse(task.review.history[0].at)).toBeGreaterThanOrEqual(deadline);
  expect((await app.snapshot()).calls).toEqual(first.s.calls);
});

for (const exhaust of [false, true]) {
  test(exhaust ? 'a second retry exhausts the budget without another Brush run'
    : 'a --steps retry reuses SfM and publishes only the newly inspected training attempt', async ({ app }) => {
    const lease = await delegate(app), ref = await generate(app, lease, ['--review-retries', '1']);
    const first = await delivery(app, lease, ref);
    expect(first.proof.remainingRetries).toBe(1);
    const reason = 'Compare a shorter training recipe.';
    await refused(app, decide(first.proof, 'retry', reason, '--steps', '2400'), 'VISUAL_REVIEW_REQUIRED', lease);
    await refused(app, decide(first.proof, 'retry', reason, '--visual', '--matching', 'sequential'), 'INVALID_ARGUMENT', lease);
    const retry = decide(first.proof, 'retry', reason, '--visual', '--steps', '2400');
    const trained = await advance(app, lease, ref, retry);
    const second = await delivery(app, lease, trained);
    expect(second.project.path).toBe(first.project.path);
    expect(second.proof.remainingRetries).toBe(0);
    expect(second.task.actions).not.toContain('review.retry');
    expect(second.task.review.history).toMatchObject([{ stage: 'delivery', decision: 'retry', runId: ref.runId, reason }]);
    expect(second.proof.evidence).not.toBe(first.proof.evidence);
    expect(second.candidate).not.toBe(first.candidate);
    expect(second.identity).not.toBe(first.identity);
    expect(await sha(first.candidate)).toBe(first.identity);
    const training = calls(second.s, 'train');
    expect(training).toHaveLength(2);
    expect(flags(training[1].args)['--total-train-iters']).toBe('2400');
    expect(calls(second.s, 'mapper')).toEqual(calls(first.s, 'mapper'));
    expect(calls(second.s, 'feature_extractor')).toEqual(calls(first.s, 'feature_extractor'));
    await refused(app, retry, 'STALE_RUN_ID', lease);
    await refused(app, approve({ ...second.proof, evidence: first.proof.evidence }), 'STALE_EVIDENCE', lease);

    if (exhaust) {
      const extra = decide(second.proof, 'retry', 'Try a third recipe.', '--visual', '--steps', '3200');
      expect(await cli(app, extra, lease)).toMatchObject({ ...trained, status: 'failed', code: 'REVIEW_EXHAUSTED' });
      const task = await closed(app, lease, trained, 'REVIEW_EXHAUSTED');
      expect(task.review.history).toMatchObject([
        { decision: 'retry', runId: ref.runId }, { decision: 'exhausted', runId: trained.runId },
      ]);
      expect(await sha(second.candidate)).toBe(second.identity);
      expect((await app.snapshot()).calls).toEqual(second.s.calls);
    } else {
      const done = await publish(app, lease, second.proof);
      expect(done.task.review.history).toMatchObject([
        { decision: 'retry', runId: ref.runId }, { decision: 'approve', runId: trained.runId },
      ]);
      expect(calls(done.s, 'train')).toEqual(training);
      expect(await sha(first.candidate)).toBe(first.identity);
    }
  });
}

test.describe('sparse reconstruction', () => {
  // The ordinary simulator has only 32 points. A second matcher deliberately registers one fewer camera.
  test.use({ scenario: { name: 'agent-review-sparse', inputs, reviewFixture: false, faults: [
    { operation: 'colmap:mapper', occurrence: 2, outcome: 'success', registered: 29 },
  ] } });

  test('an anomalous SfM result pauses before Brush and a newly adopted candidate requires reinspection', async ({ app }) => {
    const lease = await delegate(app), ref = await generate(app, lease);
    const first = await waiting(app, lease, ref, 'reconstruction');
    expect(first.task.actions).toEqual(expect.arrayContaining(['review.retry', 'artifact.list']));
    expect(calls(first.s, 'train')).toHaveLength(0);
    const proof = await evidence(app, lease, ref, 'reconstruction');
    expect(proof).toMatchObject({ inputImages: count, registeredImages: count, points3D: 32,
      registeredRatio: 1, thresholds: { minimumPoints3D: 240 }, reasons: ['sparse_points'], unregistered: [] });
    expect(proof.trajectory).toHaveLength(count);
    await refused(app, resume(ref), 'REVIEW_REQUIRED', lease);
    const binding = ['--task-id', ref.taskId, '--run-id', ref.runId];
    await refused(app, ['artifact', 'create', ...binding, '--matching', 'sequential'], 'REVIEW_REQUIRED', lease);
    const retry = decide(proof, 'retry', 'Check an alternative sequential match.', '--matching', 'sequential');
    const alternative = await cli(app, retry, lease);
    expect(alternative).toMatchObject({ ...ref, status: 'waiting', stage: 'reconstruction', requiresInspection: true,
      result: { status: 'candidate', inputImages: count, registeredImages: 29, overrides: { matching: 'sequential' } } });
    await refused(app, retry, 'STALE_EVIDENCE', lease);
    const original = await evidence(app, lease, ref, 'reconstruction');
    expect(original).toMatchObject({ identity: proof.identity, remainingRetries: 1, registeredImages: count });
    const { id, revision, artifactIdentity } = alternative.result;
    expect(original.candidateRevision).toBe(revision);
    const adopt = (target: string, version: number) =>
      cli(app, ['artifact', 'adopt', target, ...binding, '--revision', String(version)], lease);
    const second = await adopt(id, revision);
    expect(second).toMatchObject({ id, status: 'active' });
    await refused(app, decide(original, 'approve', 'This inspection predates adoption.'), 'STALE_EVIDENCE', lease);
    const again = await adopt(original.candidateId, second.revision);
    await refused(app, decide(original, 'approve', 'Same model, but a different selection.'), 'STALE_EVIDENCE', lease);
    await adopt(id, again.revision);
    const selected = await evidence(app, lease, ref, 'reconstruction');
    expect(selected.identity).not.toBe(original.identity);
    expect(selected).toMatchObject({ registeredImages: 29, points3D: 32, remainingRetries: 1 });
    expect(selected.trajectory).toHaveLength(29);
    expect(selected.unregistered).toHaveLength(1);
    expect(calls(await app.snapshot(), 'train')).toHaveLength(0);
    const trained = await advance(app, lease, ref, decide(selected, 'approve', 'Accept the reviewed camera path.'));
    const result = await delivery(app, lease, trained, 29);
    expect(result.project.state.artifactManifests.entries.reconstruction.artifactIdentity).toBe(artifactIdentity);
    expect(result.proof.remainingRetries).toBe(2);
    expect(result.task.review.history).toMatchObject([
      { stage: 'reconstruction', decision: 'retry' }, { stage: 'reconstruction', decision: 'approve' },
    ]);
    expect(calls(result.s, 'sequential_matcher')).toHaveLength(1);
    expect(calls(result.s, 'mapper')).toHaveLength(2);
    expect(calls(result.s, 'train')).toHaveLength(1);
    await publish(app, lease, result.proof);
  });
});

test.describe('AI foreground mask review', () => {
  test.use({ scenario: { name: 'agent-review-masks', inputs, maskFixture: true, reviewFixture: true } });

  test('a local repair changes only the selected mask and reaches Brush after a fresh inspection', async ({ app }) => {
    const lease = await delegate(app), [source] = (await app.snapshot()).inputs;
    const manifest = path.join(app.root, 'review-inputs.json');
    await writeFile(manifest, JSON.stringify({ mode: 'materials', items: [
      { id: 'photos', source: { kind: 'imageFolder', path: source }, projection: 'perspective',
        masks: { foreground: { kind: 'ai', recipe: { version: 1, target: 'person' } } } },
    ] }), { flag: 'wx' });
    const preflight = await cli(app, ['--dry-run', ...await generateArgs(app, manifest), '--review-goal', goal], lease);
    expect(preflight).toMatchObject({ missing: [], compute: ['masks'] });
    expect(preflight.affects).toContain('publication');
    expect((await app.snapshot()).tasks).toEqual([]);
    const ref = await generate(app, lease, [], manifest);
    const first = await waiting(app, lease, ref, 'masks');
    expect(first.task.actions).toContain('review.correct');
    expect(calls(first.s, 'feature_extractor')).toHaveLength(0);
    const inference = async () => (await readdir(app.root)).filter(n => /^mask-call-.*\.json$/.test(n)).sort();
    const initialCalls = await inference();
    expect(initialCalls.length).toBeGreaterThan(0);
    const page = await evidence(app, lease, ref, 'masks', '--offset', '7', '--limit', '1');
    expect(page).toMatchObject({ total: count, nextOffset: 8, coordinates: 'preparedPixels',
      views: [{ view: expect.stringMatching(digest), role: 'foreground', frame: 7, editable: true,
        width, height, excludedPixels: width * height / 4 }] });
    const view = page.views[0].view;
    const crop = ['--view', view, '--crop', '4,4,16,16'];
    const pair = await evidence(app, lease, ref, 'masks', ...crop);
    expect(pair.identity).toBe(page.identity);
    expect(pair.evidence).not.toBe(page.evidence);
    expect(pair.images).toMatchObject([
      { kind: 'original', view, width: 16, height: 16 }, { kind: 'overlay', view, width: 16, height: 16 },
    ]);
    for (const image of pair.images) await png(app, image);
    expect(pair.images[0].sha256).not.toBe(pair.images[1].sha256);
    await refused(app, decide(page, 'approve', 'Superseded page.', '--visual'), 'STALE_EVIDENCE', lease);

    // The simulated worker excludes the first quarter. Restore the 13 pixels in a radius-two disk.
    const patch = { view, strokes: [{ mode: 'restore', radius: 2, points: [[12, 12]] }] };
    const correction = (visual: boolean) => decide(pair, 'correct', 'Restore the small excluded patch.',
      '--patch', JSON.stringify(patch), ...(visual ? ['--visual'] : []));
    await refused(app, correction(false), 'VISUAL_REVIEW_REQUIRED', lease);
    for (const strokes of [[], [{ mode: 'restore', radius: 2, points: [[width, height]] }]]) {
      await refused(app, decide(pair, 'correct', 'Invalid stroke; keep my budget.', '--patch',
        JSON.stringify({ view, strokes }), '--visual'), 'INVALID_ARGUMENT', lease);
    }
    const receipt = await cli(app, correction(true), lease);
    expect(receipt).toMatchObject({ ...ref, status: 'waiting', stage: 'masks', requiresInspection: true,
      result: { view, previousIdentity: pair.identity, changedPixels: 13 } });
    await refused(app, correction(true), 'STALE_EVIDENCE', lease);
    const other = await evidence(app, lease, ref, 'masks', '--offset', '8', '--limit', '1');
    expect(other.remainingViews).toEqual([view]);
    await refused(app, decide(other, 'approve', 'A different frame was inspected.', '--visual'),
      'INSUFFICIENT_EVIDENCE', lease);
    const revised = await evidence(app, lease, ref, 'masks', ...crop);
    expect(revised.remainingViews).toEqual([]);
    expect(revised.identity).toBe(receipt.result.identity);
    expect(revised.identity).not.toBe(pair.identity);
    expect(revised.remainingRetries).toBe(1);
    expect(revised.views[0]).toMatchObject({ view, excludedPixels: width * height / 4 - 13 });
    for (const image of revised.images) await png(app, image);
    expect(revised.images[0].sha256).toBe(pair.images[0].sha256);
    expect(revised.images[1].sha256).not.toBe(pair.images[1].sha256);
    const pending = await waiting(app, lease, ref, 'masks');
    expect(calls(pending.s, 'feature_extractor')).toHaveLength(0);
    expect(calls(pending.s, 'train')).toHaveLength(0);
    const original = first.project.state.inputs.sources[0], updated = pending.project.state.inputs.sources[0];
    const name = original.panoramaRecords.find((r: { sourceIndex: number }) => r.sourceIndex === 7).preparedName;
    const before = original.maskPreparation.views, after = updated.maskPreparation.views;
    expect(after).toEqual({ ...before, [name]: after[name] });
    expect(after[name].foregroundSha256).not.toBe(before[name].foregroundSha256);
    const work = path.join(first.project.path, 'work'), sidecar = name + '.png';
    expect(await sha(path.join(work, 'foreground_masks', sidecar))).toBe(before[name].foregroundSha256);
    const neighbor = await evidence(app, lease, ref, 'masks', '--offset', '8', '--limit', '1');
    expect(neighbor.remainingViews).toEqual([]);
    const trained = await advance(app, lease, ref, decide(neighbor, 'approve', 'Compared the corrected overlay and its neighbor.', '--visual'));
    const result = await delivery(app, lease, trained);
    expect(result.task.review.history).toMatchObject([
      { stage: 'masks', decision: 'correct' }, { stage: 'masks', decision: 'approve' },
    ]);
    expect(result.proof.remainingRetries).toBe(2);
    expect(calls(result.s, 'train')).toHaveLength(1);
    expect(calls(result.s, 'train')[0].args).toContain('--foreground-masks');
    const mask = await readFile(path.join(work, 'brush/dataset/foreground_masks', sidecar));
    expect(createHash('sha256').update(mask).digest('hex')).toBe(after[name].foregroundSha256);
    // A crop is just a view. The brush center stays at (12,12) in the full training image.
    const mismatches = await app.page.evaluate(async encoded => {
      const bytes = Uint8Array.from(atob(encoded), c => c.charCodeAt(0));
      const bitmap = await createImageBitmap(new Blob([bytes], { type: 'image/png' }));
      const canvas = document.createElement('canvas');
      canvas.width = bitmap.width;
      canvas.height = bitmap.height;
      const ctx = canvas.getContext('2d')!;
      ctx.drawImage(bitmap, 0, 0);
      bitmap.close();
      const pixels = ctx.getImageData(0, 0, canvas.width, canvas.height).data;
      let wrong = 0;
      for (let y = 0; y < canvas.height; y++) for (let x = 0; x < canvas.width; x++) {
        const keep = x >= canvas.width / 4 || (x - 12) ** 2 + (y - 12) ** 2 <= 4;
        if (pixels[4 * (y * canvas.width + x)] !== (keep ? 255 : 0)) wrong++;
      }
      return { width: canvas.width, height: canvas.height, wrong };
    }, mask.toString('base64'));
    expect(mismatches).toEqual({ width, height, wrong: 0 });
    expect(await inference()).toEqual(initialCalls);
    await publish(app, lease, result.proof);
  });
});
