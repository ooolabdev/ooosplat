import { createHash, randomUUID } from 'node:crypto';
import { readFile, readdir, realpath } from 'node:fs/promises';
import path from 'node:path';
import { flags } from '../expected/recipes';
import { completed, sha } from '../fixtures/lifecycle';
import { connectNativeMcp, McpClient } from '../fixtures/mcp';
import { expect, test, type NativeApp } from '../fixtures/native';

const width = 96, height = 64, count = 30;
const goal = 'Check the subject, registration and rendered detail before publishing.';
const digest = /^[a-f0-9]{64}$/;
const gpu_selection = { localDeviceId: 'e2e-gpu-0', deviceKind: 'discreteGpu', selectionConfidence: 'ordered' };
const inputs = [{ name: 'photos', kind: 'images' as const, count, width, height, alpha: false, jpeg: false }];
test.use({ scenario: { name: 'agent-review-mcp', inputs, maskFixture: true } });
test.beforeEach(() => test.setTimeout(150_000));

type Auth = { control_revision: number; agent_session: string };
type EvidenceImage = { file: string; sha256: string; width: number; height: number };
const ids = (task_id: string, run_id: string) => ({ task_id, run_id });
const status = (client: McpClient, task_id: string) => client.call('get_task_status', { task_id });

async function connectAgent(app: NativeApp, client: McpClient): Promise<Auth> {
  const passive = await client.call('get_app_status', { capabilities_only: true });
  expect(Object.keys(passive).sort()).toEqual(['app_version', 'capabilities_only', 'control', 'desktop_capabilities']);
  expect(passive.desktop_capabilities).toMatchObject({ requiresDesktop:true, commands:expect.arrayContaining(['review','generate']) });
  const { control } = passive;
  expect(control).toMatchObject({ agent: true, connected: false });
  const result = await app.runCli(['--json', 'control', 'connect', '--via', 'mcp',
    '--control-revision', String(control.revision)], 'ooosplat-e2e');
  expect(result.code, result.stderr).toBe(0);
  const lease = JSON.parse(result.stdout);
  expect(lease.revision).toBe(control.revision);
  const heartbeat = await client.call('get_app_status', { capabilities_only:true, control_revision:lease.revision, agent_session:lease.session });
  expect(heartbeat.control).toMatchObject({ connected:true, revision:lease.revision });
  expect(JSON.stringify(heartbeat)).not.toContain(lease.session);
  return { control_revision: lease.revision, agent_session: lease.session };
}

async function create(app: NativeApp, masks = false) {
  const client = await connectNativeMcp(app);
  const [input] = (await app.snapshot()).inputs;
  const material = { id: 'photos', source: { kind: 'imageFolder', path: input }, projection: 'perspective',
    masks: { foreground: { kind: 'ai', recipe: { version: 1, target: 'person' } } } };
  const source = { quality: 'fast', generation_policy: { geometryAssistanceEnabled: false },
    ...(masks ? { inputs: { mode: 'materials', items: [material] } } : { input_path: input }) };
  const inspection = await client.call('inspect_generation_input', source);
  expect(inspection.questions).toEqual([]);
  const request = { ...source, preflight_id: inspection.preflight_id, input_source_identity: inspection.input_source_identity,
    client_request_id: randomUUID(), gpu_selection, answers: {}, review: { goal } };
  await expect(client.call('create_generation_task', request)).rejects.toThrow(/AGENT_REQUIRED/);
  expect((await client.call('list_tasks', {})).tasks).toHaveLength(0);
  const controls = app.page.locator('.topbar-actions').getByRole('group', { name: '全局控制权' });
  const button = controls.getByRole('button', { name: 'Agent 接管', exact: true });
  await button.click();
  await expect(button).toHaveAttribute('aria-pressed', 'true');
  await expect(controls).toHaveAttribute('aria-busy', 'false');
  const auth = await connectAgent(app, client);
  const created = await client.call('create_generation_task', { ...request, ...auth });
  const task_id: string = created.task_id;
  expect(created).toMatchObject({ status: 'created', source: 'mcp', run_id: null,
    review: { goal, maxRetries: 2, timeoutMinutes: 30, output: 'ply', closed: false, history: [], pending: null } });
  const replay = await client.call('create_generation_task', { ...request, ...auth,
    review: { goal, maxRetries: 2, timeoutMinutes: 30, output: 'ply' } });
  expect(replay.task_id).toBe(task_id);
  await expect(client.call('create_generation_task', { ...request, ...auth, review: { goal, maxRetries: 1 } }))
    .rejects.toThrow(/REQUEST_ID_CONFLICT/);
  expect((await client.call('list_tasks', {})).tasks).toHaveLength(1);
  const start = await client.call('start_task', { task_id, ...auth });
  expect(start).toMatchObject({ task_id, accepted: true, run_id: expect.any(String) });
  return { client, auth, task_id, run_id: start.run_id as string };
}

async function waiting(app: NativeApp, client: McpClient, task_id: string, run_id: string, stage: string) {
  await expect.poll(() => status(client, task_id), { timeout: 60_000 }).toMatchObject({
    task_id, run_id, status: 'waiting', substage: stage, result: null,
    review: { goal, pending: stage, closed: false, deadline: expect.any(String) },
  });
  await expect.poll(() => app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('desktop_snapshot')))
    .toMatchObject({ active: null, settling: false });
  const snapshot = await app.snapshot();
  const project = app.project(snapshot, task_id);
  expect(await readdir(project.path)).not.toContain('final.ply');
  return project;
}

async function verifyPng(app: NativeApp, image: EvidenceImage) {
  expect(path.isAbsolute(image.file)).toBe(true);
  const file = await realpath(image.file);
  expect(path.dirname(path.dirname(file))).toBe(await realpath(path.join(app.root, 'app-data')));
  expect(path.basename(path.dirname(file))).toMatch(/^review-/);
  const png = await readFile(file);
  expect(png.subarray(0, 8).toString('hex')).toBe('89504e470d0a1a0a');
  expect([png.readUInt32BE(16), png.readUInt32BE(20)]).toEqual([image.width, image.height]);
  expect(createHash('sha256').update(png).digest('hex')).toBe(image.sha256);
}

test('only a current inspection can advance reconstruction and publish the reviewed PLY', async ({ app }) => {
  const { client, auth, task_id, run_id } = await create(app);
  const project = await waiting(app, client, task_id, run_id, 'reconstruction');
  const ref = ids(task_id, run_id);
  await expect(client.call('inspect_agent_review', ref)).rejects.toThrow(/AGENT_REQUIRED/);
  await expect(client.call('inspect_agent_review', { ...ref, ...auth, run_id: randomUUID() }))
    .rejects.toThrow(/STALE_RUN_ID/);
  await expect(client.call('resume_task', { task_id, expected_run_id: run_id, ...auth }))
    .rejects.toThrow(/REVIEW_REQUIRED/);
  const inspect = () => client.call('inspect_agent_review', { ...ref, ...auth });
  const first = await inspect();
  expect(first).toMatchObject({ taskId: task_id, runId: run_id, stage: 'reconstruction', evidence: expect.stringMatching(digest),
    registeredImages: count, inputImages: count, points3D: 32, thresholds: { minimumPoints3D: 240 },
    reasons: expect.arrayContaining(['sparse_points']), remainingRetries: 2 });
  expect(first.trajectory).toHaveLength(count);
  const second = await inspect();
  expect(second.evidence).not.toBe(first.evidence);
  const approve = { ...ref, ...auth, decision: 'approve', reason: 'All fixture cameras registered in order.' };
  await expect(client.call('decide_agent_review', { ...approve, evidence: first.evidence })).rejects.toThrow(/STALE_EVIDENCE/);
  expect((await app.snapshot()).calls.filter(c => c.operation === 'train')).toHaveLength(0);
  const training = await client.call('decide_agent_review', { ...approve, evidence: second.evidence });
  expect(training).toMatchObject({ taskId: task_id, runId: expect.any(String), accepted: true });
  expect(training.runId).not.toBe(run_id);
  await waiting(app, client, task_id, training.runId, 'delivery');
  await expect(client.call('decide_agent_review', { ...approve, evidence: second.evidence })).rejects.toThrow(/STALE_RUN_ID/);
  const delivery = { ...ids(task_id, training.runId), ...auth };
  const proof = await client.call('inspect_agent_review', delivery);
  expect(proof).toMatchObject({ taskId: task_id, runId: training.runId, stage: 'delivery', evidence: expect.stringMatching(digest),
    sha256: expect.stringMatching(digest), layout: { left: 'trainingImage', right: 'render' } });
  expect(proof.images).toHaveLength(3);
  const pending = await status(client, task_id);
  expect(pending.review).toEqual(proof.review);
  const publicStatus = JSON.stringify(pending);
  expect(publicStatus).not.toContain(proof.evidence);
  expect(publicStatus).not.toContain(auth.agent_session);
  for (const image of proof.images) {
    expect(image).toMatchObject({ width: width * 2, height });
    expect(image.coveredPixels).toBeGreaterThan(0);
    expect(publicStatus).not.toContain(JSON.stringify(image.file));
    await verifyPng(app, image);
  }
  const decision = { ...delivery, evidence: proof.evidence, decision: 'approve', reason: 'Compared all three pairs.' };
  await expect(client.call('decide_agent_review', decision)).rejects.toThrow(/VISUAL_REVIEW_REQUIRED/);
  expect(await readdir(project.path)).not.toContain('final.ply');
  const publication = await client.call('decide_agent_review', { ...decision, visual: true });
  expect(publication).toMatchObject({ taskId: task_id, accepted: true });
  expect(publication.runId).not.toBe(training.runId);
  const done = await completed(app, task_id);
  expect(await sha(path.join(project.path, 'final.ply'))).toBe(proof.sha256);
  expect(done.calls.filter(c => c.operation === 'train')).toHaveLength(1);
  const result = await status(client, task_id);
  expect(result).toMatchObject({ run_id: publication.runId, status: 'completed', review: { pending: null, history: [
    { runId: run_id, stage: 'reconstruction', decision: 'approve' },
    { runId: training.runId, stage: 'delivery', decision: 'approve' },
  ] } });
  expect(JSON.stringify(result)).not.toContain(proof.evidence);
  for (const image of proof.images) expect(JSON.stringify(result)).not.toContain(JSON.stringify(image.file));
  expect(JSON.stringify(result)).not.toContain(auth.agent_session);
});

test.describe('normal 256-point registration', () => {
  test.use({ scenario: { name: 'agent-review-mcp-normal', inputs, reviewFixture: true } });

  test('healthy reconstruction goes directly to delivery and a training retry requires new evidence', async ({ app }) => {
    const { client, auth, task_id, run_id } = await create(app);
    const project = await waiting(app, client, task_id, run_id, 'delivery');
    const points = await readFile(path.join(project.path, 'work/colmap/authoritative/points3D.bin'));
    expect(Number(points.readBigUInt64LE(0))).toBe(256);
    const ref = { ...ids(task_id, run_id), ...auth };
    const first = await client.call('inspect_agent_review', ref);
    expect(first).toMatchObject({ stage: 'delivery', remainingRetries: 2, review: { history: [] } });
    expect(first.images).toHaveLength(3);
    for (const image of first.images) await verifyPng(app, image);
    const retry = { ...ref, decision: 'retry', visual: true, evidence: first.evidence,
      reason: 'Check detail after changing the training duration.' };
    await expect(client.call('decide_agent_review', { ...retry, overrides: { maxFeatures: 8192 } }))
      .rejects.toThrow(/INVALID_ARGUMENT/);
    const next = await client.call('decide_agent_review', { ...retry, overrides: { trainingSteps: 2400 } });
    expect(next).toMatchObject({ accepted: true, taskId: task_id, runId: expect.any(String) });
    expect(next.runId).not.toBe(run_id);
    await waiting(app, client, task_id, next.runId, 'delivery');
    const secondRef = { ...ids(task_id, next.runId), ...auth };
    const second = await client.call('inspect_agent_review', secondRef);
    expect(second).toMatchObject({ stage: 'delivery', remainingRetries: 1,
      review: { history: [{ decision: 'retry', stage: 'delivery', runId: run_id }] } });
    expect(second.evidence).not.toBe(first.evidence);
    expect(second.sha256).not.toBe(first.sha256);
    expect(second.images).toHaveLength(3);
    for (const image of second.images) await verifyPng(app, image);
    const approve = { ...secondRef, decision: 'approve', visual: true, reason: 'Compared all updated views.' };
    await expect(client.call('decide_agent_review', { ...approve, evidence: first.evidence })).rejects.toThrow(/STALE_EVIDENCE/);
    expect(await client.call('decide_agent_review', { ...approve, evidence: second.evidence })).toMatchObject({ accepted: true });
    const done = await completed(app, task_id);
    expect(done.calls.filter(c => c.operation === 'mapper')).toHaveLength(1);
    const steps = done.calls.filter(c => c.operation === 'train').map(c => flags(c.args)['--total-train-iters']);
    expect(steps).toEqual(['8000', '2400']);
    expect(await sha(path.join(project.path, 'final.ply'))).toBe(second.sha256);
  });
});

test('MCP mask crops and a local correction require fresh visual evidence before rejection', async ({ app }) => {
  const { client, auth, task_id, run_id } = await create(app, true);
  const project = await waiting(app, client, task_id, run_id, 'masks');
  const ref = { ...ids(task_id, run_id), ...auth };
  const inspect = (options: object) => client.call('inspect_agent_review', { ...ref, ...options });
  const inference = async () => (await readdir(app.root)).filter(file => /^mask-call-.*\.json$/.test(file)).sort();
  const before = await inference();
  expect(before.length).toBeGreaterThan(0);
  const crop = { x: 0, y: 0, width: 16, height: 16 };
  for (const invalid of [{ crop }, { limit: 33 }, { file: path.join(app.root, '.owner') }]) {
    await expect(inspect(invalid)).rejects.toThrow(/INVALID_ARGUMENT/);
  }
  const page = await inspect({ offset: 0, limit: 1 });
  expect(page).toMatchObject({ taskId: task_id, runId: run_id, stage: 'masks', total: count, nextOffset: 1,
    views: [{ view: expect.stringMatching(digest), role: 'foreground', editable: true, excludedPixels: width * height / 4 }] });
  const view = page.views[0].view;
  const pair = await inspect({ view, crop });
  expect(pair.images).toMatchObject([{ kind: 'original', view, width: 16, height: 16 }, { kind: 'overlay', view, width: 16, height: 16 }]);
  for (const image of pair.images) await verifyPng(app, image);
  expect(pair.images[0].sha256).not.toBe(pair.images[1].sha256);
  const patch = { view, strokes: [{ mode: 'restore', radius: 2, points: [[8, 8]] }] };
  const correction = { ...ref, decision: 'correct', reason: 'Restore the small excluded area in the top-left corner.',
    visual: true, patch, evidence: pair.evidence };
  const receipt = await client.call('decide_agent_review', correction);
  expect(receipt).toMatchObject({ taskId: task_id, runId: run_id, status: 'waiting', stage: 'masks', requiresInspection: true,
    result: { view, previousIdentity: pair.identity, changedPixels: 13 } });
  await expect(client.call('decide_agent_review', correction)).rejects.toThrow(/STALE_EVIDENCE/);
  const revised = await inspect({ view, crop });
  expect(revised.remainingRetries).toBe(1);
  expect(revised.identity).not.toBe(pair.identity);
  expect(revised.identity).toBe(receipt.result.identity);
  expect(revised.views[0].excludedPixels).toBe(width * height / 4 - 13);
  expect(revised.images[0].sha256).toBe(pair.images[0].sha256);
  expect(revised.images[1].sha256).not.toBe(pair.images[1].sha256);
  for (const image of revised.images) await verifyPng(app, image);
  expect(await inference()).toEqual(before);
  const rejected = await client.call('decide_agent_review', { ...ref, evidence: revised.evidence,
    decision: 'reject', visual: true, reason: 'The remaining excluded region still covers the subject.' });
  expect(rejected).toMatchObject({ taskId: task_id, runId: run_id, status: 'failed', code: 'REVIEW_REJECTED' });
  await expect(inspect({})).rejects.toThrow(/REVIEW_CLOSED/);
  expect(await status(client, task_id)).toMatchObject({ status: 'failed', result: null, review: {
    closed: true, pending: null, history: [{ decision: 'correct' }, { decision: 'reject' }],
  } });
  expect((await app.snapshot()).calls.filter(c => ['mapper', 'train'].includes(c.operation))).toHaveLength(0);
  expect(await readdir(project.path)).not.toContain('final.ply');
});

test('replacing a listener revokes the session and a narrower grant cannot read or decide the old checkpoint', async ({ app }) => {
  const { client, auth, task_id, run_id } = await create(app);
  await waiting(app, client, task_id, run_id, 'reconstruction');
  const ref = ids(task_id, run_id);
  const proof = await client.call('inspect_agent_review', { ...ref, ...auth });
  const decision = { ...ref, evidence: proof.evidence, decision: 'reject', reason: 'Reject this generation.' };
  const connection = await app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('get_mcp_settings'));
  const replace = async (inputRoots: string[]) => {
    const result = await app.page.evaluate(settings =>
      (window as any).__TAURI_INTERNALS__.invoke('set_mcp_settings', { settings }),
    { enabled: true, port: connection.settings.port, inputRoots });
    expect(result).toMatchObject({ listening: true, address: connection.address });
    const next = new McpClient(result.address);
    await next.initialize();
    return next;
  };
  const restricted = await replace([]);
  await expect(restricted.call('inspect_agent_review', { ...ref, ...auth })).rejects.toThrow(/CONTROL_NOT_GRANTED/);
  const limited = await connectAgent(app, restricted);
  await expect(status(restricted, task_id)).rejects.toThrow(/PATH_NOT_AUTHORIZED/);
  expect((await restricted.call('list_tasks', {})).tasks).toHaveLength(0);
  await expect(restricted.call('inspect_agent_review', { ...ref, ...limited })).rejects.toThrow(/PATH_NOT_AUTHORIZED/);
  await expect(restricted.call('decide_agent_review', { ...decision, ...limited })).rejects.toThrow(/PATH_NOT_AUTHORIZED/);
  const restored = await replace([path.join(app.root, 'fixtures')]);
  const current = await connectAgent(app, restored);
  await expect(restored.call('decide_agent_review', { ...decision, ...current })).rejects.toThrow(/STALE_EVIDENCE/);
  expect(await status(restored, task_id)).toMatchObject({ status: 'waiting', run_id, review: { history: [] } });
  const fresh = await restored.call('inspect_agent_review', { ...ref, ...current });
  expect(fresh.evidence).not.toBe(proof.evidence);
  expect(await restored.call('decide_agent_review', { ...decision, ...current, evidence: fresh.evidence }))
    .toMatchObject({ status: 'failed', code: 'REVIEW_REJECTED' });
});
