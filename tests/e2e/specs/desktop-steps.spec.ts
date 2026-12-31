import { createHash, randomUUID } from 'node:crypto';
import { open, readdir, readFile, realpath, stat, writeFile } from 'node:fs/promises';
import path from 'node:path';
import type { DesktopSnapshot } from '../../../src/lib/desktopControl';
import { flags } from '../expected/recipes';
import { json, sha } from '../fixtures/lifecycle';
import { expect, test, type NativeApp, type Scenario, type Snapshot } from '../fixtures/native';
import {
  expandStep, expectCleanHistory, expectCollapsedSteps, expectControlBar, expectLogScope, expectStepParameter, expectTaskConfiguration,
  openProjectHistory, operationRow, projectIdPattern, projectRow, runSteps, stepButton, stepTimeline, stopAction,
} from './desktop-projects';

const photos: Scenario['inputs'] = [{ name: 'photos', kind: 'images', count: 30, width: 256, height: 256 }];
const current = 'ooosplat-e2e', legacy = 'splatstudio-e2e';
type Binary = typeof current | typeof legacy;
const device = ['--quality', 'fast', '--gpu', 'e2e-gpu-0'];
const digest = /^[0-9a-f]{64}$/;
const features = 'colmap:feature_extractor', exhaustive = 'colmap:exhaustive_matcher';
const sequential = 'colmap:sequential_matcher', mapper = 'colmap:mapper', train = 'brush:train';
const engines = (s: Snapshot) => s.calls.filter(c => c.operation !== 'help' && !c.operation.startsWith('check-'));
const desktop = (app: NativeApp): Promise<DesktopSnapshot> =>
  app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('desktop_snapshot'));
const from = (id: string) => ['--from-artifact', id];
const inProject = (id: string) => ['--project-id', id];
const newProject = (name: string) => ['--new-project', name];
const out = (app: NativeApp, name: string) => ['--output', path.join(app.root, name)];
const request = (id: string, args: string[]) => ['--request-id', id, ...args];

test.use({ scenario: { name: 'desktop-steps', inputs: photos } });
test.beforeEach(async ({ app }) => {
  await expect(app.page.locator('.projects-pane')).toBeVisible();
  await expect(app.page.locator('.projects-pane .new-task-group .project-row[data-draft-id][aria-pressed="true"]')).toBeVisible();
  expect(await desktop(app)).toMatchObject({ active: null, ready: true, operations: [] });
});

async function cli(app: NativeApp, args: string[], binary: Binary = current) {
  const reply = await app.runCli(['--json', ...args], binary);
  expect(reply.code, reply.output).toBe(0);
  return JSON.parse(reply.stdout);
}

async function refused(app: NativeApp, args: string[], code: string, exit = 1) {
  const reply = await app.runCli(['--json', ...args], current);
  expect(reply.code, reply.output).toBe(exit);
  expect(reply.stdout.trim()).toBe('');
  const error = JSON.parse(reply.stderr);
  expect(error).toMatchObject({ code, message: expect.stringMatching(/\S/) });
  return error;
}

const inspect = (app: NativeApp, id: string) => cli(app, ['artifact', 'inspect', id]);
const list = async (app: NativeApp) => (await cli(app, ['artifact', 'list'])).artifacts;
const projects = async (app: NativeApp) => (await cli(app, ['project', 'list'])).projects;
const inspectProject = (app: NativeApp, id: string) => cli(app, ['project', 'inspect', id]);
async function createProject(app: NativeApp, name: string): Promise<string> {
  const created = await cli(app, ['project', 'create', '--name', name]);
  expect(created).toMatchObject({ projectId: expect.stringMatching(projectIdPattern), name, projectPath: expect.any(String) });
  const { projectId, projectPath } = created;
  expect(path.isAbsolute(projectPath)).toBe(true);
  expect((await stat(projectPath)).isDirectory()).toBe(true);
  expect(await json(path.join(projectPath, 'project.json'))).toMatchObject({ id: projectId, name });
  expect(await inspectProject(app, projectId)).toMatchObject({ project: { id: projectId, name }, operations: [], artifacts: [] });
  return projectId;
}
async function projectFiles(app: NativeApp) {
  try {
    return (await readdir(path.join(app.root, 'app-data', 'projects'), { recursive: true })).sort();
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return null;
    throw error;
  }
}
const decide = (action: 'adopt' | 'reject', id: string, revision: number) =>
  ['artifact', action, id, '--revision', String(revision)];

async function record(app: NativeApp, id: string, projectId: string, kind: string, status: 'completed' | 'failed' | 'cancelled') {
  await expect.poll(() => desktop(app)).toMatchObject({ active: null, settling: false });
  const state = await desktop(app);
  const rows = state.operations.filter(row => row.operationId === id);
  expect(rows).toMatchObject([{
    operationId: id, kind, source: 'cli', status, taskId: null, projectId, runId: null,
    startedAt: expect.any(String), endedAt: expect.any(String),
    error: status === 'completed' ? null : expect.stringMatching(/\S/),
  }]);
  await openProjectHistory(app, projectId);
  const row = operationRow(app, id);
  await expect(row).toBeVisible();
  await expect(row).toHaveAttribute('data-stage', kind);
  await expect(row).toHaveAttribute('data-source', 'cli');
  await expect(row).toHaveAttribute('data-status', status);
  // e2e_snapshot enumerates generation tasks. Standalone projects live in the catalog.
  expect((await app.snapshot()).tasks).toEqual([]);
}

// Queries, preflights and failures before a project is bound cannot create a receipt.
async function readOnly(app: NativeApp, run: () => Promise<void>) {
  const before = await desktop(app), artifacts = await list(app), { calls } = await app.snapshot();
  const catalog = await projects(app), files = await projectFiles(app);
  await run();
  const state = await desktop(app);
  expect(state.operations).toEqual(before.operations);
  expect(state.catalogRevision).toBe(before.catalogRevision);
  expect(await list(app)).toEqual(artifacts);
  expect(await projects(app)).toEqual(catalog);
  expect(await projectFiles(app)).toEqual(files);
  const after = await app.snapshot();
  expect(after.calls).toEqual(calls);
  expect(after.tasks).toEqual([]);
}

async function preflight(app: NativeApp, args: string[], kind: string, reuse: string[], details: object) {
  await readOnly(app, async () => {
    const plan = await cli(app, ['--dry-run', ...args]);
    expect(plan).toMatchObject({ preflight: true, reuse, compute: [kind], affects: [kind], missing: [], details });
    if (args.includes('--new-project')) expect(plan.projectId).toBeNull();
    if (args.includes('--project-id')) expect(plan.projectId).toBe(args[args.indexOf('--project-id') + 1]);
    if (args.includes('--from-artifact')) expect(plan.projectId).toBe((await inspect(app, reuse[0])).project.projectId);
    const output = kind === 'extract' ? args[2] : args[args.indexOf('--output') + 1];
    await expect(stat(output)).rejects.toMatchObject({ code: 'ENOENT' });
  });
}

// A successful command must publish one independently verifiable artifact. Compare
// actual engine calls for this step, including any accidental upstream repeats.
async function step(app: NativeApp, kind: string, args: string[], dependencies: string[], expected: string[],
  binary: Binary = current) {
  const requestId = randomUUID(), before = await app.snapshot();
  const receipt = await cli(app, request(requestId, args), binary);
  const { operationId, projectId, result } = receipt;
  expect(projectId).toMatch(projectIdPattern);
  if (args.includes('--project-id')) expect(projectId).toBe(args[args.indexOf('--project-id') + 1]);
  expect(receipt).toMatchObject({ requestId, kind, source: 'cli', status: 'completed', progress: 100,
    result: { projectId, artifactId: expect.any(String), output: kind === 'extract' ? args[2] : args[args.indexOf('--output') + 1] } });
  await record(app, operationId, projectId, kind, 'completed');
  const info = await inspectProject(app, projectId);
  expect(info.project.id).toBe(projectId);
  if (args.includes('--new-project')) expect(info.project.name).toBe(args[args.indexOf('--new-project') + 1]);
  expect(info.operations).toContainEqual(expect.objectContaining({ operationId, projectId, kind, status: 'completed' }));
  for (const id of [...dependencies, result.artifactId]) {
    expect(info.artifacts).toContainEqual(expect.objectContaining({ id }));
  }
  const calls = engines(await app.snapshot()).slice(engines(before).length);
  expect(calls.map(c => c.engine + ':' + c.operation)).toEqual(expected);
  for (const call of calls) expect(call.outcome).toBe('success');
  const artifact = await inspect(app, result.artifactId);
  expect(artifact).toMatchObject({
    id: result.artifactId, operationId, stage: kind, project: { projectId }, status: 'candidate',
    valid: true, usable: true, verificationError: null, dependencies, revision: result.revision,
    identity: expect.stringMatching(digest), recipeIdentity: expect.stringMatching(digest),
    content: { directory: true, sha256: expect.stringMatching(digest) },
    engine: { engines: { stage: kind, sha256: expect.arrayContaining([expect.stringMatching(digest)]) } },
    parameters: { requested: { quality: 'fast' } },
  });
  expect(artifact.content.files).toBeGreaterThan(0);
  expect(await realpath(artifact.sourceOutput)).toBe(await realpath(result.output));
  expect(await realpath(artifact.output)).not.toBe(await realpath(result.output));
  if (kind !== 'extract') {
    expect(result.step).toBe(kind === 'training' ? 'train' : kind);
    expect(artifact.parameters.actual).toEqual(result.actualParameters);
    expect(artifact.engine.device).toEqual(result.device);
    expect(result.device.hardware).toBeTruthy();
  }
  return { requestId, receipt, result, artifact, calls };
}

const modelFiles = ['cameras.bin', 'images.bin', 'points3D.bin'];
const modelHashes = (root: string) => Promise.all(modelFiles.map(file => sha(path.join(root, 'sparse/0', file))));

test('raw inputs require a project before any stage can plan or launch', async ({ app }) => {
  const before = await app.snapshot(), [input] = before.inputs;
  const output = path.join(app.root, 'unbound');
  const commands = [
    ['extract', input, output], ['process', input, output],
    ['mask', path.join(input, 'image-0000.png'), output, '--foreground', '--target', 'person'],
    ...[['sfm'], ['sfm', 'features'], ['sfm', 'match'], ['sfm', 'map'], ['geometry'], ['train']]
      .map(command => [...command, '--input', input, '--output', output]),
  ];
  await readOnly(app, async () => {
    for (const command of commands) {
      await refused(app, ['--dry-run', ...command], 'PROJECT_REQUIRED');
      await refused(app, request(randomUUID(), command), 'PROJECT_REQUIRED');
    }
  });
  expect(await projects(app)).toEqual([]);
  expect(await list(app)).toEqual([]);
  expect((await app.snapshot()).calls).toEqual(before.calls);
  await expect(stat(output)).rejects.toMatchObject({ code: 'ENOENT' });
});

test('project create, list and inspect isolate identical inputs, registered paths, decisions and execution rows', async ({ app }) => {
  const [input] = (await app.snapshot()).inputs;
  const selected = app.page.locator('.projects-pane .new-task-group .project-row[data-draft-id][aria-pressed="true"]');
  const draftId = await selected.getAttribute('data-draft-id');
  const { revision } = await desktop(app);
  const a = await createProject(app, '工作室 A'), b = await createProject(app, '工作室 B');
  expect(a).not.toBe(b);
  const catalog = await projects(app);
  expect(catalog).toHaveLength(2);
  expect(catalog).toEqual(expect.arrayContaining([
    expect.objectContaining({ id: a, name: '工作室 A' }), expect.objectContaining({ id: b, name: '工作室 B' }),
  ]));
  // Project creation has no generation task or step receipt to trigger a UI update.
  // Both rows must arrive before a manual refresh, without changing control or selection.
  for (const id of [a, b]) await expect(projectRow(app, id)).toBeVisible();
  await expect(selected).toHaveAttribute('data-draft-id', draftId!);
  expect(await desktop(app)).toMatchObject({ revision, operations: [] });
  await app.page.locator('.projects-pane .pane-header').getByRole('button', { name: '刷新', exact: true }).click();
  for (const id of [a, b]) {
    await expect(projectRow(app, id)).toBeVisible();
    const history = await openProjectHistory(app, id);
    await expect(history.locator('.execution-row, li.pending')).toHaveCount(0);
    await expect(history.locator('.execution-empty')).toBeVisible();
  }
  const extract = (id: string, dest: string) =>
    ['extract', input, path.join(app.root, dest), '--quality', 'fast', ...inProject(id)];
  const first = await step(app, 'extract', extract(a, 'frames-a'), [], []);
  const other = await step(app, 'extract', extract(b, 'frames-b'), [], [], legacy);
  expect(other.artifact.id).not.toBe(first.artifact.id);
  expect(other.artifact.inputs).toEqual(first.artifact.inputs);
  expect(other.artifact.content).toEqual(first.artifact.content);
  for (const [own, foreign] of [[first, other], [other, first]]) {
    const id = own.receipt.projectId;
    const info = await inspectProject(app, id);
    expect(info).toMatchObject({
      project: { id }, operations: [{ projectId: id, operationId: own.receipt.operationId }],
      artifacts: [{ id: own.artifact.id, operationId: own.receipt.operationId }],
    });
    expect((await cli(app, ['artifact', 'list', ...inProject(id)])).artifacts).toEqual(info.artifacts);
    const history = await openProjectHistory(app, id);
    await expect(history.locator('.execution-row')).toHaveCount(1);
    const extraction = operationRow(app, own.receipt.operationId);
    await expect(extraction).toBeVisible();
    await expect(operationRow(app, foreign.receipt.operationId)).toHaveCount(0);
    await expectCollapsedSteps(app);
    await expectLogScope(app, '任务日志');
    const details = await expandStep(extraction);
    await expect(details).toContainText(path.basename(own.result.output));
    await expect(details).not.toContainText(path.basename(foreign.result.output));
    await expectLogScope(app, '步骤日志 · 视频抽帧');
  }

  const dest = out(app, 'features'), compute = ['sfm', 'features', ...dest, ...device];
  const byPath = [...compute, '--input', first.result.output];
  const byId = [...compute, ...from(first.artifact.id)];
  await readOnly(app, async () => {
    await refused(app, ['--dry-run', ...byPath], 'PROJECT_REQUIRED');
    await refused(app, request(randomUUID(), byPath), 'PROJECT_REQUIRED');
    for (const source of [byPath, byId]) {
      await refused(app, ['--dry-run', ...source, ...inProject(b)], 'PROJECT_MISMATCH');
      await refused(app, ['--dry-run', ...source, ...newProject('不应创建')], 'PROJECT_MISMATCH');
      await refused(app, request(randomUUID(), [...source, ...inProject(b)]), 'PROJECT_MISMATCH');
      await refused(app, request(randomUUID(), [...source, ...newProject('不应创建')]), 'PROJECT_MISMATCH');
    }
    await refused(app, ['--dry-run', ...byId, ...inProject(a), ...newProject('冲突')], 'INVALID_ARGUMENT', 2);
    const inside = path.join(first.result.output, 'nested');
    for (const args of [
      ['sfm', 'features', ...from(first.artifact.id), '--output', inside, ...device],
      ['extract', input, inside, '--quality', 'fast', ...inProject(b)],
      ['extract', input, inside, '--quality', 'fast', ...newProject('不应创建')],
    ]) {
      await refused(app, ['--dry-run', ...args], 'INVALID_OUTPUT');
      await refused(app, request(randomUUID(), args), 'INVALID_OUTPUT');
    }
    await expect(stat(inside)).rejects.toMatchObject({ code: 'ENOENT' });
    expect(await inspect(app, first.artifact.id)).toEqual(first.artifact);
    // Reusing the same request ID with just the project changed is a conflict.
    await refused(app, request(first.requestId, extract(b, 'frames-a')), 'REQUEST_ID_CONFLICT');
  });
  await expect(stat(dest[1])).rejects.toMatchObject({ code: 'ENOENT' });
  expect(await list(app)).toHaveLength(2);
  const untouched = await inspectProject(app, b);
  const choice = await cli(app, decide('adopt', first.artifact.id, first.artifact.revision));
  expect(choice).toMatchObject({ id: first.artifact.id, status: 'adopted', invalidated: [] });
  expect(await inspect(app, other.artifact.id)).toEqual(other.artifact);
  const inherited = await step(app, 'features', byId, [first.artifact.id], [features]);
  expect(inherited.receipt.projectId).toBe(a);
  expect(inherited.result.input).toBe(first.artifact.output);
  expect(await inspectProject(app, b)).toEqual(untouched);
  await expect(operationRow(app, other.receipt.operationId)).toHaveCount(0);
  await expect(operationRow(app, first.receipt.operationId)).toBeVisible();
  expect(await projects(app)).toHaveLength(2);
});

test.describe('individual video frame ownership', () => {
  test.use({ scenario: { name: 'desktop-frame-owner', maskFixture: true, inputs: [
    { name: 'clip', kind: 'video', width: 160, height: 96, fps: 2, duration: 1.5 },
  ] } });

  test('a delivered JPG is usable only by its project before and after preflight', async ({ app }) => {
    const [input] = (await app.snapshot()).inputs;
    const frames = path.join(app.root, 'frames'), output = path.join(app.root, 'mask');
    const extraction = await cli(app, request(randomUUID(), [
      'extract', input, frames, '--quality', 'fast', ...newProject('抽帧来源'),
    ]));
    const owner = extraction.projectId;
    expect(owner).toMatch(projectIdPattern);
    const other = await createProject(app, '其他项目');
    const jpg = path.join(frames, 'frame_0000000001.jpg');
    expect((await stat(jpg)).isFile()).toBe(true);
    const source = ['mask', jpg, output, '--foreground', '--target', 'person'];
    const own = [...source, ...inProject(owner)];
    await readOnly(app, async () => {
      for (const target of [inProject(other), newProject('不应创建')]) {
        await refused(app, ['--dry-run', ...source, ...target], 'PROJECT_MISMATCH');
        await refused(app, request(randomUUID(), [...source, ...target]), 'PROJECT_MISMATCH');
      }
      expect(await cli(app, ['--dry-run', ...own])).toMatchObject({ preflight: true, projectId: owner, compute: ['mask'] });
    });
    await expect(stat(output)).rejects.toMatchObject({ code: 'ENOENT' });
    const receipt = await cli(app, request(randomUUID(), own));
    expect(receipt).toMatchObject({ kind: 'mask', projectId: owner, status: 'completed',
      result: { output, projectId: owner, artifactId: expect.any(String) } });
    await record(app, receipt.operationId, owner, 'mask', 'completed');
    expect(await inspectProject(app, other)).toMatchObject({ operations: [], artifacts: [] });
    expect(await projects(app)).toHaveLength(2);
  });
});

async function registration(root: string, count: number) {
  const names = (await readdir(path.join(root, 'images'))).sort();
  expect(names).toHaveLength(30);
  const { registered, unregistered, report } = await json(path.join(root, 'registration.json'));
  expect(report).toMatchObject({ inputImages: 30, registeredImages: count, points3d: 32 });
  expect(report.registeredRatio).toBeCloseTo(count / 30);
  const counts = await Promise.all(modelFiles.map(async file =>
    Number((await readFile(path.join(root, 'sparse/0', file))).readBigUInt64LE())));
  expect(counts).toEqual([1, count, 32]);
  // The synthetic mapper registers the first N photos in image ID order,
  // with identity rotation and +0.1*i translation on the camera X axis.
  expect(registered).toHaveLength(count);
  for (const [i, name] of names.slice(0, count).entries()) {
    expect(registered[i]).toMatchObject({ name, imageId: i + 1, cameraId: 1 });
    const center = registered[i].center;
    expect(center).toHaveLength(3);
    expect(center[0]).toBeCloseTo(-0.1 * i, 10);
    expect(center[1]).toBeCloseTo(0);
    expect(center[2]).toBeCloseTo(0);
  }
  expect(unregistered).toEqual(names.slice(count).map((name, i) => ({
    name, imageId: count + i + 1, reason: 'notRegisteredByMapper',
  })));
  return names.slice(0, count);
}

async function trained(stepResult: Awaited<ReturnType<typeof step>>, source: string, names: string[], steps: number) {
  const { result, calls: [brush] } = stepResult;
  const dataset = path.join(result.output, 'dataset');
  // The working directory is renamed atomically on delivery. Check the Brush
  // input in the captured invocation and the log shipped with that very output.
  const staged = path.join(path.dirname(flags(brush.args)['--export-path']), 'dataset');
  expect(brush.args.map(arg => path.normalize(arg))).toContain(staged);
  expect(await readFile(path.join(result.output, 'logs/brush.log'), 'utf8')).toContain(staged);
  expect(brush.datasetInitFiles).toEqual([]);
  expect(flags(brush.args)['--total-train-iters']).toBe(String(steps));
  expect(result.actualParameters.steps).toBe(steps);
  expect((await readdir(path.join(dataset, 'images'))).sort()).toEqual(names);
  // Recompute the pre-launch dataset identity from the *chosen upstream*
  // model and registered photo bytes, independently of the training output.
  const identity = createHash('sha256');
  const model = [...modelFiles];
  if ((await readdir(path.join(source, 'sparse/0'))).includes('rigs.bin')) model.push('rigs.bin', 'frames.bin');
  for (const name of [...model, ...names]) {
    const file = path.join(model.includes(name) ? 'sparse/0' : 'images', name);
    const expected = await sha(path.join(source, file));
    expect(await sha(path.join(dataset, file))).toBe(expected);
    const size = Buffer.alloc(8);
    size.writeBigUInt64LE(BigInt(Buffer.byteLength(name)));
    identity.update(size).update(name).update(expected);
  }
  expect(result.datasetSha256).toBe(identity.digest('hex'));
  expect(result.finalPly).toBe(path.join(result.output, 'final.ply'));
  expect(result.splatCount).toBe(64);
  expect(await sha(result.finalPly)).toBe(result.sha256);
  expect((await stat(result.finalPly)).size).toBe(result.fileSize);
}

test.describe('photo steps and their dependencies', () => {
  test.use({ scenario: { name: 'desktop-photo-steps', inputs: photos, geometry: true, faults: [
    { operation: mapper, occurrence: 1, outcome: 'success', registered: 27 },
  ] } });

  test('process → features → match → map → geometry → train runs only each requested stage', async ({ app }) => {
    const [input] = (await app.snapshot()).inputs;
    const sequence = path.join(app.root, '照片 01');
    const process = ['process', input, sequence, '--quality', 'fast', ...newProject('照片处理 01')];
    await preflight(app, process, 'extract', [], { estimatedFrames: 30, retentionRatio: 1 });
    const frames = await step(app, 'extract', process, [], []);
    expect(frames.result).toMatchObject({ frameCount: 30, maskCount: 0 });
    const names = Array.from({ length: 30 }, (_, i) => 'frame_' + String(i + 1).padStart(6, '0') + '.png');
    expect((await readdir(sequence)).sort()).toEqual(names);
    const originals = (await readdir(input)).sort();
    for (const [i, name] of names.entries()) {
      expect(await sha(path.join(sequence, name))).toBe(await sha(path.join(input, originals[i])));
    }
    await readOnly(app, async () => {
      const alias = request(frames.requestId, ['extract', ...process.slice(1)]);
      expect(await cli(app, alias, legacy)).toEqual(frames.receipt);
      expect(await cli(app, ['task', 'wait', frames.receipt.operationId])).toEqual(frames.receipt);
    });

    const featureArgs = ['sfm', 'features', ...from(frames.artifact.id), ...out(app, 'f'), ...device,
      '--max-image-size', '1536', '--max-features', '6720'];
    await preflight(app, featureArgs, 'features', [frames.artifact.id], {
      maxImageSize: 1536, maxFeatures: 6720,
      step: 'features', compute: ['features'], inputImages: 30, reuse: [], affected: ['match', 'map', 'geometry', 'train'],
    });
    const f = await step(app, 'features', featureArgs, [frames.artifact.id], [features], legacy);
    expect(f.result.actualParameters).toMatchObject({ maxImageSize: 1536, maxFeatures: 6720 });
    expect(flags(f.calls[0].args)).toMatchObject({
      '--FeatureExtraction.max_image_size': '1536', '--SiftExtraction.max_num_features': '6720',
    });
    expect(f.result).toMatchObject({ verifiedPairs: 0, inputImages: 30, input: frames.artifact.output });
    expect(f.calls[0].inputLists?.['--image_list_path']).toEqual(names);
    const rawDb = await sha(f.result.database);

    // The path form also resolves to the immutable registered copy.
    const matchArgs = ['sfm', 'match', '--input', f.result.output, ...inProject(frames.receipt.projectId),
      '--matching', 'exhaustive', ...out(app, 'm'), ...device];
    await preflight(app, matchArgs, 'match', [f.artifact.id], {
      step: 'match', reuse: ['features'], compute: ['match'], affected: ['map', 'geometry', 'train'],
    });
    const m = await step(app, 'match', matchArgs, [f.artifact.id], [exhaustive]);
    expect(m.result).toMatchObject({ input: f.artifact.output, verifiedPairs: 435, actualParameters: { matching: 'exhaustive' } });
    const matchedDb = await sha(m.result.database);
    expect(matchedDb).not.toBe(rawDb);
    expect(await sha(f.result.database)).toBe(rawDb);

    const mapArgs = ['sfm', 'map', ...from(m.artifact.id), ...out(app, 'map'), ...device];
    await preflight(app, mapArgs, 'map', [m.artifact.id], {
      step: 'map', reuse: ['features', 'match'], compute: ['map'], affected: ['geometry', 'train'],
    });
    const map = await step(app, 'map', mapArgs, [m.artifact.id], [mapper], legacy);
    expect(map.result.reconstruction.registration).toBe(path.join(map.result.output, 'registration.json'));
    expect(path.normalize(map.result.reconstruction.model)).toBe(path.join(map.result.output, 'sparse/0'));
    expect(await sha(m.result.database)).toBe(matchedDb);
    const registered = await registration(map.result.output, 27);
    expect(await modelHashes(map.artifact.output)).toEqual(await modelHashes(map.result.output));

    const geometryArgs = ['geometry', ...from(map.artifact.id), ...out(app, 'g'), ...device];
    await preflight(app, geometryArgs, 'geometry', [map.artifact.id], {
      step: 'geometry', reuse: ['sfm'], compute: ['geometry'], registeredImages: 27, points3D: 32,
      undistort: true, normalsOnly: false,
    });
    const geo = await step(app, 'geometry', geometryArgs, [map.artifact.id], ['colmap:image_undistorter', 'inference:predict']);
    expect(geo.result.registeredImages).toBe(27);
    expect(geo.result.manifest).toBe(path.join(geo.result.output, 'geometry.json'));
    const manifest = await json(geo.result.manifest);
    expect(manifest).toMatchObject({
      quality: 'fast', resourceSha256: expect.stringMatching(digest), brushSha256: expect.stringMatching(digest),
      effective: { orientation: true, freeSpace: true, depthDistortion: true },
      prepared: { datasetRelative: 'dataset', maxResolution: 256, baseIdentity: expect.stringMatching(digest) },
    });
    for (const dir of ['images', 'depths', 'normals', 'free-space']) {
      expect((await readdir(path.join(geo.result.dataset, dir))).sort()).toEqual(registered);
    }
    const trainArgs = ['train', ...from(geo.artifact.id), ...out(app, 't'), ...device, '--steps', '2400'];
    await preflight(app, trainArgs, 'training', [geo.artifact.id], {
      step: 'train', reuse: ['sfm', 'geometry'], compute: ['train'], registeredImages: 27, steps: 2400, geometry: true,
    });
    const t = await step(app, 'training', trainArgs, [geo.artifact.id], [train], legacy);
    await trained(t, geo.result.dataset, registered, 2400);
    expect(flags(t.calls[0].args)['--geometry-supervision']).toBe('on');
    for (const [file, hash] of Object.entries(manifest.prepared.files)) {
      expect(await sha(path.join(t.result.output, file))).toBe(hash);
    }
    const stages = [frames, f, m, map, geo, t];
    expect(new Set(stages.map(s => s.receipt.projectId))).toEqual(new Set([frames.receipt.projectId]));
    expect(await projects(app)).toMatchObject([{ id: frames.receipt.projectId, name: '照片处理 01' }]);
    expect((await list(app)).map((a: { id: string }) => a.id)).toEqual(stages.map(s => s.artifact.id));
    expect((await desktop(app)).operations).toHaveLength(stages.length);
    const rows = stepTimeline(app).locator(':scope > li.execution-row');
    await expect.poll(() => rows.evaluateAll(nodes => nodes.map(row => row.getAttribute('data-operation-id'))))
      .toEqual(stages.map(s => s.receipt.operationId));
    await expect(stepTimeline(app).locator('li.pending, .by-agent')).toHaveCount(0);

    // Changing only matching leaves the observations reusable. Adoption
    // invalidates the precise transitive descendants, without recomputing them.
    const alternate = await step(app, 'match', ['sfm', 'match', ...from(f.artifact.id), '--image-order', 'sequential',
      ...out(app, 'm2'), ...device], [f.artifact.id], [sequential]);
    const priorCalls = engines(await app.snapshot());
    const changed = await cli(app, decide('adopt', alternate.artifact.id, alternate.artifact.revision));
    expect(changed.invalidated).toEqual([map.artifact.id, geo.artifact.id, t.artifact.id]);
    for (const { artifact } of [frames, f, alternate]) expect((await inspect(app, artifact.id)).usable).toBe(true);
    for (const { artifact } of [map, geo, t]) {
      expect(await inspect(app, artifact.id)).toMatchObject({ status: 'invalidated', usable: false });
    }
    await refused(app, ['--dry-run', 'train', ...from(geo.artifact.id), ...out(app, 'stale')], 'ARTIFACT_UNAVAILABLE');
    expect(engines(await app.snapshot())).toEqual(priorCalls);
    expect(await sha(t.result.finalPly)).toBe(t.result.sha256);
  });
});

test.describe('standalone SfM choices', () => {
  test.use({ scenario: { name: 'desktop-standalone-ab', inputs: photos, faults: [
    { operation: mapper, occurrence: 1, outcome: 'success', registered: 26 },
    { operation: mapper, occurrence: 2, outcome: 'success', registered: 29 },
  ] } });

  test('whole SfM, revision-checked B, rejection of A and two training lengths use exactly B', async ({ app }, info) => {
    const [input] = (await app.snapshot()).inputs;
    const sfm = (name: string, matching: string) =>
      ['sfm', '--input', input, ...out(app, name), ...device, '--matching', matching];
    const first = [...sfm('A', 'sequential'), ...newProject('同项目 A 和 B')];
    await preflight(app, first, 'sfm', [], {
      step: 'sfm', inputImages: 30, reuse: [], compute: ['features', 'match', 'map'], affected: ['geometry', 'train'],
    });
    const a = await step(app, 'sfm', first, [], [features, sequential, mapper], legacy);
    const second = [...sfm('B', 'exhaustive'), ...inProject(a.receipt.projectId)];
    const b = await step(app, 'sfm', second, [], [features, exhaustive, mapper]);
    expect(b.receipt.projectId).toBe(a.receipt.projectId);
    const A = a.artifact, B = b.artifact;
    expect(A.inputs).toHaveLength(1);
    expect(A.inputs).toEqual(B.inputs);
    expect(A.revision).toBe(B.revision);
    expect(A.recipeIdentity).not.toBe(B.recipeIdentity);
    expect(A.parameters.actual.matching).toBe('sequential');
    expect(B.parameters.actual.matching).toBe('exhaustive');
    await registration(a.result.output, 26);
    const registered = await registration(b.result.output, 29);
    const hashesA = await modelHashes(a.result.output), hashesB = await modelHashes(b.result.output);
    expect(hashesA[1]).not.toBe(hashesB[1]);
    expect((await app.snapshot()).calls.filter(c => c.operation === 'train')).toHaveLength(0);

    const chosen = await cli(app, decide('adopt', B.id, B.revision));
    expect(chosen).toMatchObject({ id: B.id, status: 'adopted', revision: B.revision + 1, invalidated: [] });
    const late = await refused(app, decide('adopt', A.id, A.revision), 'ARTIFACT_REVISION_MISMATCH');
    expect(late.details).toMatchObject({ id: A.id, revision: chosen.revision });
    await refused(app, decide('reject', A.id, A.revision), 'ARTIFACT_REVISION_MISMATCH');
    const old = ['train', ...from(A.id), ...out(app, 'unselected'), ...device];
    await refused(app, ['--dry-run', ...old], 'ARTIFACT_NOT_SELECTED');
    expect(await inspect(app, A.id)).toMatchObject({ valid: true, usable: false, status: 'candidate' });
    await cli(app, decide('reject', A.id, chosen.revision), legacy);
    expect(await inspect(app, A.id)).toMatchObject({
      status: 'rejected', valid: true, usable: false, decisions: [{ action: 'reject' }],
    });
    await refused(app, ['--dry-run', ...old], 'ARTIFACT_UNAVAILABLE');
    expect(await inspect(app, B.id)).toMatchObject({
      status: 'adopted', valid: true, usable: true, decisions: [{ action: 'adopt' }],
    });

    const run = async (steps: number, binary: Binary) => {
      const args = ['train', ...from(B.id), ...out(app, 'train-' + steps), ...device, '--steps', String(steps)];
      const t = await step(app, 'training', args, [B.id], [train], binary);
      expect(t.receipt.projectId).toBe(b.receipt.projectId);
      expect(t.result.input).toBe(B.output);
      await trained(t, b.result.output, registered, steps);
      return t;
    };
    const t1 = await run(2400, current), t2 = await run(3200, legacy);
    expect(t1.result.datasetSha256).toBe(t2.result.datasetSha256);
    expect(t1.artifact.recipeIdentity).not.toBe(t2.artifact.recipeIdentity);
    expect(await sha(t1.result.finalPly)).toBe(t1.result.sha256);
    expect(await modelHashes(A.output)).toEqual(hashesA);
    expect(await modelHashes(B.output)).toEqual(hashesB);
    expect(engines(await app.snapshot()).map(c => c.engine + ':' + c.operation)).toEqual([
      features, sequential, mapper, features, exhaustive, mapper, train, train,
    ]);
    const { projectId } = a.receipt;
    const { operations } = await desktop(app);
    expect(operations.every(op => op.projectId === projectId && op.source === 'cli')).toBe(true);
    const computations = operations.filter(op => op.kind === 'sfm' || op.kind === 'training');
    expect(computations.map(op => op.operationId).sort()).toEqual([a, b, t1, t2].map(s => s.receipt.operationId).sort());
    expect(operations.filter(op => !computations.includes(op)).map(op => [op.kind, op.status]).sort()).toEqual([
      ['adopt', 'completed'], ['adopt', 'failed'], ['reject', 'completed'], ['reject', 'failed'],
    ]);
    expect(await list(app)).toHaveLength(4);

    // Training alone must not publish a candidate as the project's model.
    const pending = await inspectProject(app, projectId);
    expect(pending.project).toMatchObject({ taskKind: 'steps', finalPly: null });
    expect(pending.project.adoptedArtifactId).toBeUndefined();
    expect(t1.result.sha256).not.toBe(t2.result.sha256);
    const adopted = await cli(app, decide('adopt', t2.artifact.id, t2.artifact.revision));
    expect(adopted).toMatchObject({ projectId, id: t2.artifact.id, status: 'adopted', invalidated: [] });
    const committed = await inspectProject(app, projectId);
    expect(committed.project).toMatchObject({ id: projectId, status: 'completed', adoptedArtifactId: t2.artifact.id,
      fileSize: t2.result.fileSize, splatCount: t2.result.splatCount });
    const { projectPath, finalPly } = committed.project;
    expect(path.dirname(path.dirname(finalPly))).toBe(projectPath);
    expect(await sha(finalPly)).toBe(t2.result.sha256);
    expect(await json(path.join(projectPath, 'project.json'))).toMatchObject({
      id: projectId, output: { finalPly }, steps: { current: { artifactId: t2.artifact.id, sha256: t2.result.sha256 } },
    });
    const adoption = committed.operations.filter((op: { kind: string }) => op.kind === 'adoptModel');
    expect(adoption).toMatchObject([{ projectId, source: 'cli', status: 'completed' }]);
    const priorCalls = engines(await app.snapshot());
    await app.stop();
    await app.start();
    expect(await inspectProject(app, projectId)).toEqual(committed);
    const history = await openProjectHistory(app, projectId);
    await expect(app.page.locator('.completed-task-group .project-row[data-project-id="' + projectId + '"]')).toBeVisible();
    await expect(projectRow(app, projectId).locator('.preview-link')).toBeEnabled();
    await expect(projectRow(app, projectId).locator('.resume-link, .reshoot-link')).toHaveCount(0);
    await expect(operationRow(app, adoption[0].operationId)).toHaveAttribute('data-status', 'completed');
    await expectCollapsedSteps(app);
    const trainings = history.locator('li.execution-row[data-stage="training"]');
    await expect(trainings.locator('.execution-title')).toHaveText(['Splat 训练', 'Splat 训练']);
    await expect(trainings.first()).toHaveAttribute('data-operation-id', t1.receipt.operationId);
    await expect(trainings.last()).toHaveAttribute('data-operation-id', t2.receipt.operationId);
    await expect(history.locator('li.execution-row').last()).toHaveAttribute('data-operation-id', adoption[0].operationId);
    await expect(history.locator('.by-agent, .version-actions')).toHaveCount(0);
    expect((await inspect(app, t2.artifact.id)).status).toBe('adopted');
    expect(await sha(finalPly)).toBe(t2.result.sha256);
    // Both versions came from the same reconstruction. Select via the exact
    // training operation and verify the new project copy by its bytes.
    const version = async ({ operationId, startedAt }: { operationId: string; startedAt: string }, steps: string) => {
      const row = operationRow(app, operationId);
      const details = await expandStep(row);
      await expect(details.locator('.step-head time')).toHaveAttribute('datetime', startedAt);
      await expectStepParameter(details, '训练步数', steps);
      const actions = details.locator('.version-actions');
      await expect(actions).toBeVisible();
      return actions;
    };
    const currentVersion = await version(t2.receipt, '3,200');
    await expect(currentVersion.locator('strong')).toHaveText('当前模型');
    const log = await expectLogScope(app, '步骤日志 · Splat 训练');
    await expect(log.locator('.log-line')).toHaveCount(2);
    await expect(log).not.toContainText(/相机重建|采用模型/);
    const earlier = await version(t1.receipt, '2,400');
    await expect(currentVersion).toHaveCount(0);
    await expectCleanHistory(app, projectId, t1.receipt.operationId, t2.receipt.operationId, t1.artifact.id, t2.artifact.id);
    await expect(earlier.locator('strong')).toHaveText('待采用');
    await earlier.getByRole('button', { name: '拒绝', exact: true }).click();
    const dialog = app.page.locator('dialog.step-confirm');
    await expect(dialog).toContainText('拒绝这个训练结果');
    await dialog.getByRole('button', { name: '取消', exact: true }).click();
    await expect(dialog).toHaveCount(0);
    expect(await inspectProject(app, projectId)).toEqual(committed);
    await earlier.getByRole('button', { name: '采用这个版本', exact: true }).click();
    await expect(dialog).toContainText('设为当前模型');
    await expect(dialog.locator('#version-name')).toContainText('train-2400 · Splat 训练');
    await info.attach('switch-trained-model', { body: await app.page.screenshot(), contentType: 'image/png' });
    expect(await inspectProject(app, projectId)).toEqual(committed);
    await dialog.getByRole('button', { name: '采用这个版本', exact: true }).click();
    await expect(dialog).toHaveCount(0);
    await expect((await version(t1.receipt, '2,400')).locator('strong')).toHaveText('当前模型');
    await expect((await version(t2.receipt, '3,200')).locator('strong')).toHaveText('历史版本');
    const switched = await inspectProject(app, projectId);
    expect(switched.project).toMatchObject({ id: projectId, status: 'completed', adoptedArtifactId: t1.artifact.id });
    expect(switched.operations).toHaveLength(committed.operations.length + 1);
    const change = switched.operations.find((op: { source: string }) => op.source === 'gui');
    expect(change).toMatchObject({ projectId, kind: 'adoptModel', status: 'completed' });
    const chosenVersion = operationRow(app, change.operationId);
    await expect(chosenVersion).toHaveAttribute('data-source', 'gui');
    await expect(chosenVersion).toHaveAttribute('data-stage', 'adoptModel');
    await expect(history.locator('li.execution-row').last()).toHaveAttribute('data-operation-id', change.operationId);
    await expect(stepButton(chosenVersion).locator('.execution-title')).toHaveText('采用模型');
    await expect(stepButton(chosenVersion).locator('.by-agent')).toHaveCount(0);
    const adoptedDetails = await expandStep(chosenVersion);
    await expectStepParameter(adoptedDetails, '训练步数', '2,400');
    await expect(adoptedDetails).toContainText('train-2400');
    await expectLogScope(app, '步骤日志 · 采用模型');
    expect(await realpath(change.output)).toBe(await realpath(t1.result.output));
    expect(switched.project.finalPly).not.toBe(finalPly);
    expect(await sha(switched.project.finalPly)).toBe(t1.result.sha256);
    expect(await json(path.join(projectPath, 'project.json'))).toMatchObject({
      id: projectId, output: { finalPly: switched.project.finalPly },
      steps: { current: { artifactId: t1.artifact.id, sha256: t1.result.sha256 } },
    });
    expect(await sha(finalPly)).toBe(t2.result.sha256);
    expect(await sha(t1.result.finalPly)).toBe(t1.result.sha256);
    expect(engines(await app.snapshot())).toEqual(priorCalls);
    expect((await app.snapshot()).tasks).toEqual([]);
  });
});

// Fault injection is limited to an existing, single-link file in this case.
// A path returned by an unexpected host must never be a write capability.
async function changeByte(app: NativeApp, file: string) {
  const resolved = await realpath(file);
  const relative = path.relative(await realpath(app.root), resolved);
  expect(path.isAbsolute(relative)).toBe(false);
  expect(relative.split(path.sep)).not.toContain('..');
  const handle = await open(resolved, 'r+');
  try {
    const info = await handle.stat();
    expect(info.isFile()).toBe(true);
    expect(info.nlink).toBe(1);
    const byte = Buffer.alloc(1);
    expect((await handle.read(byte, 0, 1, info.size - 1)).bytesRead).toBe(1);
    byte[0] ^= 1;
    expect((await handle.write(byte, 0, 1, info.size - 1)).bytesWritten).toBe(1);
  } finally {
    await handle.close();
  }
}

test('invalid parameters, missing and wrong upstreams, and edited input never trigger implicit work', async ({ app }) => {
  const [input] = (await app.snapshot()).inputs;
  const output = out(app, 'blocked');
  const projectId = await createProject(app, '上游检查');
  const scope = inProject(projectId);
  await readOnly(app, async () => {
    const capabilities = await cli(app, ['capabilities']);
    expect(capabilities.commands).toEqual(expect.arrayContaining(['project', 'extract', 'process', 'mask', 'sfm', 'geometry', 'train']));
    expect(capabilities.actions).toEqual(expect.arrayContaining(['project create', 'project list', 'project inspect']));
    expect(capabilities.limits.standaloneProject).toMatchObject({
      required: true, selectors: expect.arrayContaining(['--project-id', '--new-project']),
      inheritFrom: '--from-artifact', trainingRequiresExplicitAdoption: true, unownedArtifactsReadOnly: true,
    });
    expect(capabilities.dryRun).toMatchObject({ createsTask: false, createsProject: false, publishesOutput: false });
    for (const steps of ['0', '1000001']) {
      await refused(app, ['--dry-run', 'train', '--input', input, ...output, '--steps', steps, ...scope], 'INVALID_ARGUMENT', 2);
    }
    for (const command of [['sfm', 'match'], ['sfm', 'map'], ['geometry'], ['train']]) {
      await refused(app, ['--dry-run', ...command, '--input', input, ...output, ...scope], 'MISSING_UPSTREAM');
    }
    await refused(app, ['--dry-run', 'sfm', '--input', input, '--output', input, ...scope], 'OUTPUT_EXISTS');
  });
  const f = await step(app, 'features', ['sfm', 'features', '--input', input, ...out(app, 'f'), ...device, ...scope], [], [features]);
  const before = engines(await app.snapshot());
  const wrong = request(randomUUID(), ['sfm', 'map', ...from(f.artifact.id), ...output, ...scope]);
  const failure = await refused(app, wrong, 'MISSING_UPSTREAM');
  await record(app, failure.details.operationId, projectId, 'map', 'failed');
  expect(await refused(app, wrong, 'MISSING_UPSTREAM')).toEqual(failure);
  const match = ['sfm', 'match', ...from(f.artifact.id), ...output];
  await changeByte(app, path.join(input, 'image-0000.png'));
  expect(await inspect(app, f.artifact.id)).toMatchObject({ valid: false, verificationError: { code: 'INPUT_CHANGED' } });
  await refused(app, match, 'INPUT_CHANGED');
  expect(engines(await app.snapshot())).toEqual(before);
  expect(await list(app)).toHaveLength(1);
  expect((await desktop(app)).operations).toHaveLength(3);
  await expect(stat(output[1])).rejects.toMatchObject({ code: 'ENOENT' });
});

test('delivery edits fail path lookup and an inconsistent camera snapshot blocks adoption and training by ID', async ({ app }) => {
  const [input] = (await app.snapshot()).inputs;
  const sfm = await step(app, 'sfm', ['sfm', '--input', input, ...out(app, 's'), ...device, ...newProject('相机校验')],
    [], [features, exhaustive, mapper]);
  const { artifact, result } = sfm;
  const calls = engines(await app.snapshot());
  const destination = out(app, 'blocked');
  const byId = ['train', ...from(artifact.id), ...destination, ...device];
  const camera = 'sparse/0/cameras.bin';
  const frozen = path.join(artifact.output, camera), delivered = path.join(result.output, camera);
  const hash = await sha(frozen);
  expect(await sha(delivered)).toBe(hash);
  await readOnly(app, async () => {
    await refused(app, ['--dry-run', 'geometry', ...from(artifact.id), ...destination], 'GEOMETRY_UNAVAILABLE');
  });
  await changeByte(app, delivered);
  expect(await sha(frozen)).toBe(hash);
  await refused(app, ['train', '--input', result.output, ...destination, ...inProject(result.projectId)], 'INPUT_CHANGED');
  await preflight(app, byId, 'training', [artifact.id], { geometry: false, registeredImages: 30, reuse: ['sfm'] });
  // Published files are intentionally read-only. Simulate an interrupted
  // camera update with an extra, incomplete file in this fixture only.
  const resolved = await realpath(frozen);
  const inCase = path.relative(await realpath(app.root), resolved);
  expect(path.isAbsolute(inCase)).toBe(false);
  expect(inCase.split(path.sep)).not.toContain('..');
  const info = await stat(resolved);
  expect(info.isFile()).toBe(true);
  expect(info.mode & 0o222).toBe(0);
  await writeFile(resolved + '.partial', (await readFile(resolved)).subarray(0, 4), { flag: 'wx' });
  expect(await sha(frozen)).toBe(hash);
  expect(await inspect(app, artifact.id)).toMatchObject({
    valid: false, usable: false, verificationError: { code: 'ARTIFACT_INVALID' },
  });
  await refused(app, decide('adopt', artifact.id, artifact.revision), 'ARTIFACT_INVALID');
  await refused(app, ['--dry-run', ...byId], 'ARTIFACT_INVALID');
  const failure = await refused(app, byId, 'ARTIFACT_INVALID');
  await record(app, failure.details.operationId, result.projectId, 'training', 'failed');
  expect(await list(app)).toMatchObject([{ id: artifact.id, status: 'candidate', revision: artifact.revision }]);
  await expect(stat(destination[1])).rejects.toMatchObject({ code: 'ENOENT' });
  expect(engines(await app.snapshot())).toEqual(calls);
});

test.describe('Agent on a completed project', () => {
  const gate = 'agent-trains-on-original';
  test.use({ scenario: { name: 'agent-existing-project', inputs: [...photos, { ...photos[0], name: 'second' }],
    faults: [{ operation: train, occurrence: 3, outcome: 'success', trainingIteration: 1632, gate }] } });
  test('an Agent works on A without replacing its result or moving focus from B', async ({ app }, info) => {
    const { page } = app;
    const [first, second] = (await app.snapshot()).inputs;
    const generate = (input: string) => cli(app, request(randomUUID(), ['generate', input, ...device,
      '--geometry-assistance', 'false', '--projects-root', path.join(app.root, 'projects')]));
    const a = await generate(first);
    const b = await generate(second);
    const before = await inspectProject(app, a.projectId);
    const original = await sha(before.project.finalPly);
    const aRow = projectRow(app, a.projectId), bRow = projectRow(app, b.projectId);
    const completed = page.locator('.completed-task-group .project-row');
    await expect(completed).toHaveCount(2);
    await openProjectHistory(app, b.projectId, b.taskId);
    const order = () => completed.evaluateAll(rows => rows.map(row => row.getAttribute('data-project-id')));
    const initial = await order();
    const toggle = page.getByRole('button', { name: 'Agent 接管', exact: true });
    await toggle.click();
    await expect(toggle).toHaveAttribute('aria-pressed', 'true');
    const revision = String((await desktop(app)).revision);
    const { session } = await cli(app, ['control', 'connect', '--control-revision', revision]);
    const auth = ['--control-revision', revision, '--agent-session', session];
    const execute = (args: string[]) => cli(app, [...auth, ...request(randomUUID(), args)]);
    const mapped = await execute(['sfm', '--input', first, ...out(app, 'existing-sfm'), ...device, '--matching', 'exhaustive', ...inProject(a.projectId)]);
    const retrain = (name: string) => ['train', ...from(mapped.result.artifactId), ...out(app, name), ...device, '--steps', '2400'];
    const work = await execute(['--no-wait', ...retrain('first-attempt')]);
    await expect.poll(async () => (await app.snapshot()).pending).toContain(gate);
    const unchanged = async () => {
      expect(await order()).toEqual(initial);
      await expect(aRow).toHaveCount(1);
      await expect(aRow.locator('.preview-link')).toBeEnabled();
      await expect(aRow.locator('.status-copy')).toHaveText('已完成');
      const current = (await inspectProject(app, a.projectId)).project;
      expect(current.finalPly).toBe(before.project.finalPly);
      expect(current.completedAt).toBe(before.project.completedAt);
      expect(await sha(current.finalPly)).toBe(original);
    };
    await expect(bRow).toHaveAttribute('aria-pressed', 'true');
    await expect(aRow.locator('.project-activity')).toContainText('Agent');
    await expect(aRow.locator('.project-activity')).toContainText('Splat 训练');
    await expect(aRow.locator('.project-activity strong')).toHaveText('68.0%');
    await expect(aRow.locator('.project-stats dd').last()).toHaveText('自定义');
    await expect(bRow.locator('.project-stats dd').last()).toHaveText('快速');
    await expect(operationRow(app, work.operationId)).toHaveCount(0);
    await unchanged();
    await expectControlBar(app);
    await expect(aRow.locator('.project-select')).toHaveText(before.project.name);
    await expectTaskConfiguration(app, b.taskId, 'second', 'fast');
    const stop = stopAction(app);
    await expect(stop).toHaveCount(0);
    await openProjectHistory(app, a.projectId, a.taskId);
    await expectTaskConfiguration(app, a.taskId, 'photos', { agent: 'custom' });
    await expect(stepTimeline(app).locator('.step-retrain')).toHaveCount(0);
    const row = operationRow(app, work.operationId);
    const details = await expandStep(row);
    await expect(stepButton(row)).toBeFocused();
    await expect(row).toHaveAttribute('data-source', 'cli');
    await expect(row).toHaveAttribute('data-stage', 'training');
    await expect(row).toHaveAttribute('data-status', 'running');
    await expect(stepButton(row).locator('.execution-title')).toHaveText('Splat 训练');
    await expect(stepButton(row).locator('.by-agent')).toHaveText('Agent');
    await expect(row).toHaveClass(/\bactive\b/);
    await expect(stepButton(row).locator('.stage-percentage')).toHaveText('68.0%');
    await expect(details).toContainText('Agent 触发');
    await expect(page.locator('.live-process .live-heading .mono')).toHaveText('68.0%');
    await expect(page.locator('.live-process .current-phase b')).toHaveText('Splat 训练');
    await expect(page.locator('.live-process .current-phase')).not.toContainText('%');
    await expect(details.locator('.step-result')).toContainText('1,632 / 2,400');
    await expect(stepTimeline(app).locator('li.execution-row').last()).toHaveAttribute('data-operation-id', work.operationId);
    await expect(stepButton(operationRow(app, mapped.operationId)).locator('.by-agent')).toHaveText('Agent');
    await expect(runSteps(app, a).locator('.by-agent')).toHaveCount(0);
    const log = await expectLogScope(app, '步骤日志 · Splat 训练');
    await expect(log).toContainText('Splat 训练');
    await expect(log).not.toContainText(/相机重建|\[BrushGpu\]/);
    await expectCleanHistory(app, a.taskId, a.runId, a.projectId, work.operationId);
    await info.attach('agent-existing', { body: await page.screenshot(), contentType: 'image/png' });
    if (process.env.OOOSPLAT_E2E_REQUIRE_PREVIEW === '1') {
      await aRow.locator('.preview-link').click();
      await expect(page.locator('.preview-workspace')).toBeVisible();
      await page.getByRole('button', { name: '返回任务', exact: true }).click();
      await expect(page.locator('.preview-workspace')).toHaveCount(0);
      await expect(row).toHaveAttribute('data-status', 'running');
    }
    await openProjectHistory(app, b.projectId, b.taskId);
    await expectCollapsedSteps(app);
    await expectLogScope(app, '任务日志');
    await expect(row).toHaveCount(0);
    await expect(stop).toHaveCount(0);
    await openProjectHistory(app, a.projectId, a.taskId);
    await expect(row).toHaveAttribute('data-status', 'running');
    await expect(stop).toBeEnabled();
    await stop.click();
    await expect.poll(() => desktop(app)).toMatchObject({ active: null, settling: false });
    await expect(aRow).toHaveAttribute('aria-pressed', 'true');
    await expect(row).toHaveAttribute('data-status', 'cancelled');
    await expect(stop).toHaveCount(0);
    await unchanged();
    await expect(aRow.locator('.project-activity')).toHaveCount(0);
    await openProjectHistory(app, b.projectId, b.taskId);
    const candidate = await execute(retrain('second-attempt'));
    await expect(bRow).toHaveAttribute('aria-pressed', 'true');
    await unchanged();
    await openProjectHistory(app, a.projectId, a.taskId);
    await expect(row).toHaveAttribute('data-status', 'cancelled');
    await expect(stepButton(row).locator('.by-agent')).toHaveText('Agent');
    const next = operationRow(app, candidate.operationId);
    expect((await desktop(app)).operations.find(op => op.operationId === candidate.operationId)).toMatchObject({
      kind: 'training', source: 'cli', agentCreated: true, manualGeneration: false, published: false, trainingSteps: 2400,
    });
    await expect(stepButton(next).locator('.by-agent')).toHaveText('Agent');
    await expandStep(next);
    await expect(next.locator('.version-actions strong')).toHaveText('待采用');
    await expect(next.locator('.step-primary')).toBeDisabled();
    await expect(stepTimeline(app).locator('.step-retrain')).toHaveCount(0);
    expect((await inspectProject(app, b.projectId)).operations).toHaveLength(0);
    await page.getByRole('button', { name: '人工接管', exact: true }).click();
    await expect(next.locator('.step-primary')).toBeEnabled();
    await next.locator('.step-primary').click();
    await page.locator('dialog.step-confirm .step-primary').click();
    await expect(next.locator('.version-actions strong')).toHaveText('当前模型');
    await expect(page.locator('.project-model-summary')).toContainText('当前模型');
    const stats = aRow.locator('.project-stats');
    await expect(stats.locator('dt')).toHaveText(['PLY', '生成日期', '耗时', '档位']);
    // The adopted model must not inherit elapsed time or quality from the old generation.
    await expect(stats.locator('dd').nth(2)).toHaveText('—');
    await expect(stats.locator('dd').nth(3)).toHaveText('自定义');
    await expectCleanHistory(app, a.projectId, candidate.operationId);
    await expect(runSteps(app, a, 'trainingSplats')).toHaveAttribute('data-status', 'completed');
    const switched = (await inspectProject(app, a.projectId)).project;
    expect(switched.adoptedArtifactId).toBe(candidate.result.artifactId);
    expect(switched.finalPly).not.toBe(before.project.finalPly);
    expect(await sha(switched.finalPly)).toBe(candidate.result.sha256);
    expect(await sha(before.project.finalPly)).toBe(original);
    await app.stop();
    await app.start();
    await openProjectHistory(app, a.projectId, a.taskId);
    await expect(projectRow(app, a.projectId)).toHaveCount(1);
    await expect(app.page.locator('.completed-task-group .project-row')).toHaveCount(2);
    await expect(operationRow(app, work.operationId)).toHaveAttribute('data-status', 'cancelled');
    await expectTaskConfiguration(app, a.taskId, 'photos', { agent: 'custom' });
    // Control has returned to the person. Only the reusable reconstruction
    // and the current adopted model offer actions, never a cancelled attempt.
    const resume = operationRow(app, mapped.operationId).locator('.step-retrain');
    const again = operationRow(app, candidate.operationId).locator('.step-retrain');
    await expect(resume).toHaveText('继续训练');
    await expect(again).toHaveText('再次训练');
    await expect(stepTimeline(app).locator('.step-retrain')).toHaveCount(2);
    await expect(operationRow(app, work.operationId).locator('.step-retrain')).toHaveCount(0);
    const recordCount = (await desktop(app)).operations.length;
    await stepButton(operationRow(app, mapped.operationId)).hover();
    await resume.click();
    const dialog = app.page.getByRole('dialog', { name: '继续训练', exact: true });
    await expect(dialog).toBeVisible();
    await expect(dialog.locator('[data-engine-stage=sfm]')).toHaveCount(0);
    await expect(dialog.locator('[data-engine-stage=train]')).toHaveValue('brush');
    await dialog.getByRole('button', { name: '取消', exact: true }).click();
    await expect(dialog).toHaveCount(0);
    expect((await desktop(app)).operations).toHaveLength(recordCount);
    expect((await inspectProject(app, a.projectId)).operations).toContainEqual(expect.objectContaining({
      operationId: work.operationId, status: 'cancelled', current: 1632, total: 2400, progress: 68,
    }));
    await expect(app.page.locator('.project-model-summary')).toContainText('当前模型');
    expect((await inspectProject(app, a.projectId)).project.finalPly).toBe(switched.finalPly);
    expect(await sha(before.project.finalPly)).toBe(original);
  });
});

test.describe('standalone operation cancellation', () => {
  const gate = 'before-first-map-output';
  test.use({ scenario: { name: 'desktop-sfm-cancel', inputs: photos, faults: [
    { operation: mapper, occurrence: 1, outcome: 'success', gate },
  ] } });

  test('in-flight aliases share one operation; cancelling the mapper publishes nothing and replay stays cancelled', async ({ app }) => {
    const [input] = (await app.snapshot()).inputs;
    const output = out(app, 'stopped');
    const projectId = await createProject(app, '停止与重试');
    const args = ['sfm', '--input', input, ...output, ...device, '--matching', 'exhaustive', ...inProject(projectId)];
    const id = randomUUID();
    const run = request(id, ['--no-wait', ...args]);
    const started = await cli(app, run);
    const operationId = started.operationId;
    expect(started).toMatchObject({ kind: 'sfm', requestId: id, projectId, status: 'running', result: null });
    await expect.poll(async () => (await app.snapshot()).pending, { timeout: 30_000 }).toContain(gate);
    expect(await desktop(app)).toMatchObject({ active: operationId, operations: [{ operationId, projectId, status: 'running' }] });
    await expectControlBar(app);
    await openProjectHistory(app, projectId);
    await expect(app.page.locator('.new-task-group .project-row[data-project-id="' + projectId + '"]')).toBeVisible();
    const active = operationRow(app, operationId);
    await expandStep(active);
    await expect(stepButton(active)).toBeFocused();
    await expect(active).toHaveAttribute('data-stage', 'sfm');
    await expect(active).toHaveAttribute('data-status', 'running');
    await expectCleanHistory(app, projectId, operationId);
    await expect(stopAction(app)).toBeEnabled();
    expect(await cli(app, run.map(arg => arg === '--matching' ? '--image-order' : arg), legacy)).toEqual(started);
    expect(await cli(app, ['task', 'status', operationId])).toEqual(started);
    const changed = args.map(arg => arg === 'exhaustive' ? 'sequential' : arg);
    await refused(app, request(id, changed), 'REQUEST_ID_CONFLICT');
    const busy = await refused(app, request(randomUUID(), changed), 'TASK_BUSY');
    expect(busy.details.operationId).toBe(operationId);
    expect(await list(app)).toEqual([]);
    await expect(stat(output[1])).rejects.toMatchObject({ code: 'ENOENT' });

    // Cancellation signals the engine before reading its receipt. The worker
    // may already have persisted CANCELLED by the time that read completes.
    const stop = await app.runCli(['--json', 'task', 'cancel', operationId], legacy);
    if (stop.code === 0) {
      expect(JSON.parse(stop.stdout)).toMatchObject({ operationId, status: 'running' });
    } else {
      expect(stop.code, stop.output).toBe(1);
      expect(JSON.parse(stop.stderr)).toMatchObject({ code: 'CANCELLED', details: { operationId } });
    }
    const cancelled = await refused(app, ['task', 'wait', operationId], 'CANCELLED');
    expect(cancelled.details.operationId).toBe(operationId);
    await record(app, operationId, projectId, 'sfm', 'cancelled');
    await expect(stopAction(app)).toHaveCount(0);
    expect(await refused(app, run, 'CANCELLED')).toEqual(cancelled);
    const final = await app.snapshot();
    expect(final.pending).toEqual([]);
    expect(engines(final).map(c => [c.operation, c.outcome])).toEqual([
      ['feature_extractor', 'success'], ['exhaustive_matcher', 'success'], ['mapper', 'cancelled'],
    ]);
    expect(await list(app)).toEqual([]);
    expect((await cli(app, ['task', 'list'])).operations).toMatchObject([{ operationId, status: 'cancelled' }]);
    await expect(stat(output[1])).rejects.toMatchObject({ code: 'ENOENT' });
    expect((await readdir(app.root)).filter(name => name.startsWith('.ooo-'))).toEqual([]);

    // A fresh request can reserve the exact destination abandoned above.
    const fresh = await step(app, 'sfm', args, [], [features, exhaustive, mapper]);
    expect(fresh.receipt.operationId).not.toBe(operationId);
    await registration(fresh.result.output, 30);
    expect(await list(app)).toMatchObject([{ id: fresh.artifact.id }]);
    expect((await desktop(app)).operations).toHaveLength(2);
  });
});
