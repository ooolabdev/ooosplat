import { randomUUID } from 'node:crypto';
import { readFile, readdir, rename, stat } from 'node:fs/promises';
import path from 'node:path';
import type { DesktopSnapshot } from '../../../src/lib/desktopControl';
import { flags } from '../expected/recipes';
import { completed, json, sha } from '../fixtures/lifecycle';
import { connectNativeMcp } from '../fixtures/mcp';
import { expect, test, type NativeApp, type Snapshot, type TaskRef } from '../fixtures/native';
import { lastRunStep, openTaskHistory, operationRow, projectIdPattern } from './desktop-projects';

const width = 96, height = 64, count = 30, index = 7;
const inputs = [{ name: 'photos', kind: 'images' as const, count, width, height, alpha: false, jpeg: false }];
test.use({ scenario: { name: 'desktop-correction', inputs, maskFixture: true, faults: [
  // Make a wrong model observable even if both reconstructions have the same camera intrinsics.
  { operation: 'colmap:mapper', occurrence: 2, outcome: 'success', registered: 29 },
] } });
test.beforeEach(() => test.setTimeout(120_000));

const desktop = (app: NativeApp): Promise<DesktopSnapshot> =>
  app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('desktop_snapshot'));
const idle = (app: NativeApp) => expect.poll(() => desktop(app), { timeout: 15_000 })
  .toMatchObject({ active: null, settling: false });
const request = (...args: string[]) => ['--request-id', randomUUID(), ...args];
const bind = (ref: TaskRef) => ['--task-id', ref.taskId, '--run-id', ref.runId];
const resume = (ref: TaskRef, ...args: string[]) => request('task', 'resume', ref.taskId, '--run-id', ref.runId, ...args);
const create = (ref: TaskRef, mask: string, view: string) =>
  ['artifact', 'create', ...bind(ref), '--mask-artifact', mask, '--view', view];
const decide = (ref: TaskRef, action: 'adopt' | 'reject', id: string, revision: number) =>
  ['artifact', action, id, ...bind(ref), '--revision', String(revision)];
const list = (app: NativeApp, ref: TaskRef) => cli(app, ['artifact', 'list', '--task-id', ref.taskId]);
const inspect = (app: NativeApp, ref: TaskRef, id: string) =>
  cli(app, ['artifact', 'inspect', id, '--task-id', ref.taskId]);
const names = (info: { registered: { name: string }[] }) => info.registered.map(v => v.name).sort();
const engines = (s: Snapshot) => s.calls.filter(c =>
  c.engine !== 'publication' && c.operation !== 'help' && !c.operation.startsWith('check-'));
const sfm = ['colmap:feature_extractor', 'colmap:exhaustive_matcher', 'colmap:mapper'];
const inference = async (app: NativeApp) => (await readdir(app.root)).filter(n => /^mask-call-.*\.json$/.test(n));

async function cli(app: NativeApp, args: string[]) {
  const reply = await app.runCli(['--json', ...args], 'ooosplat-e2e');
  expect(reply.code, reply.output).toBe(0);
  return JSON.parse(reply.stdout);
}

async function refused(app: NativeApp, args: string[], code: string) {
  const reply = await app.runCli(['--json', ...args], 'ooosplat-e2e');
  expect(reply.code, reply.output).toBe(1);
  expect(reply.stdout.trim()).toBe('');
  const error = JSON.parse(reply.stderr);
  expect(error).toMatchObject({ code, message: expect.stringMatching(/\S/) });
  return error;
}

async function files(dir: string) {
  return readdir(dir).then(entries => entries.sort(), error => {
    if (error.code === 'ENOENT') return [] as string[];
    throw error;
  });
}

async function hashes(dir: string) {
  const entries = await readdir(dir);
  return Object.fromEntries(await Promise.all(entries.map(async n => [n, await sha(path.join(dir, n))] as const)));
}

async function original(work: string) {
  return {
    model: await hashes(path.join(work, 'colmap/authoritative')), database: await sha(path.join(work, 'colmap/database.db')),
    frames: await hashes(path.join(work, 'frames')), rgb: await hashes(path.join(work, 'colmap_frames')),
    masks: await files(path.join(work, 'masks')), foreground: await files(path.join(work, 'foreground_masks')),
  };
}

// Decode in the real WebView. Compare every pixel independently of the Rust image and receipt writers.
async function rgba(app: NativeApp, file: string) {
  const png = await readFile(file);
  expect([png.readUInt32BE(16), png.readUInt32BE(20)], file).toEqual([width, height]);
  return Buffer.from(await app.page.evaluate(async data => {
    const image = new Image();
    image.src = 'data:image/png;base64,' + data;
    await image.decode();
    const canvas = document.createElement('canvas');
    canvas.width = image.width;
    canvas.height = image.height;
    const ctx = canvas.getContext('2d')!;
    ctx.drawImage(image, 0, 0);
    return [...ctx.getImageData(0, 0, image.width, image.height).data];
  }, png.toString('base64')));
}

async function generate(app: NativeApp, step: 'masks' | 'reconstruction'): Promise<TaskRef> {
  const [input] = (await app.snapshot()).inputs;
  const ref = await cli(app, request('generate', input, '--quality', 'fast', '--gpu', 'e2e-gpu-0',
    '--geometry-assistance', 'false', '--projects-root', path.join(app.root, 'projects'), '--stop-after', step));
  expect(ref).toMatchObject({ status: 'waiting', taskId: expect.any(String), runId: expect.any(String),
    projectId: expect.stringMatching(projectIdPattern) });
  expect(ref.projectId).toBe(app.task(await app.snapshot(), ref.taskId).project_id);
  return { taskId: ref.taskId, runId: ref.runId };
}

async function waiting(app: NativeApp, ref: TaskRef, step = 'reconstruction') {
  await expect.poll(async () => app.task(await app.snapshot(), ref.taskId), { timeout: 60_000 })
    .toMatchObject({ status: 'waiting', run_id: ref.runId, substage: step });
  await idle(app);
  const s = await app.snapshot(), project = app.project(s, ref.taskId);
  const entries = project.state.artifactManifests.entries;
  expect(project.state.inputs.stageControl.waiting).toEqual({
    step, identity: entries[step === 'masks' ? 'prepared' : 'reconstruction'].artifactIdentity,
  });
  expect(entries.trainingDataset).toBeUndefined();
  expect(s.calls.filter(c => c.operation === 'train')).toHaveLength(0);
  expect(await readdir(project.path)).not.toContain('final.ply');
  return project;
}

async function evidence(app: NativeApp, root: string) {
  await idle(app);
  return {
    state: await sha(path.join(root, 'state.json')), metadata: await sha(path.join(root, 'project.json')),
    work: await files(path.join(root, 'work')),
    calls: (await app.snapshot()).calls, inference: await inference(app),
    operations: (await desktop(app)).operations, artifacts: await cli(app, ['artifact', 'list']),
  };
}

async function maskPhoto(app: NativeApp, project: Snapshot['projects'][number]) {
  const source = project.state.inputs.sources[0];
  const view: string = source.names[index], input = (await app.snapshot()).inputs[0];
  const photo = path.join(input, 'image-' + String(index).padStart(4, '0') + '.png'), output = path.join(app.root, 'foreground');
  expect(path.isAbsolute(photo)).toBe(true);
  expect(path.basename(source.originals[index])).toBe(path.basename(photo));
  expect(view).toMatch(/^[^/\\]+\.png$/);
  expect(view).not.toBe(path.basename(photo));
  expect((await readFile(photo))[25], 'fixture must be a truecolor PNG without alpha').toBe(2);
  expect(await sha(path.join(project.path, 'work/frames', view))).toBe(await sha(photo));
  const pixels = await rgba(app, photo), validity = Buffer.alloc(pixels.length, 255), feature = Buffer.from(pixels);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width / 4; x++) {
      const i = 4 * (y * width + x);
      // --foreground removes the selection. Only the SfM RGB image is premultiplied.
      validity.fill(0, i, i + 3);
      feature.fill(0, i, i + 3);
    }
  }

  const projectId: string = project.metadata.id;
  expect(projectId).toMatch(projectIdPattern);
  const args = ['mask', photo, output, '--foreground', '--target', 'person', '--project-id', projectId];
  const before = await evidence(app, project.path);
  expect(before.inference).toEqual([]);
  expect(await cli(app, ['--dry-run', ...args])).toMatchObject({
    preflight: true, projectId, compute: ['mask'], details: { output, frame: 0, recipe: { target: 'person' } },
  });
  await expect(stat(output)).rejects.toMatchObject({ code: 'ENOENT' });
  expect(await evidence(app, project.path)).toEqual(before);
  const command = request(...args), receipt = await cli(app, command);
  expect(receipt).toMatchObject({ kind: 'mask', source: 'cli', status: 'completed', projectId,
    result: { projectId, artifactId: expect.any(String), output, version: 1, foreground: true, frame: 0, width, height } });
  expect(await cli(app, command)).toEqual(receipt);
  const { result } = receipt;
  const artifact = await cli(app, ['artifact', 'inspect', result.artifactId]);
  expect(artifact).toMatchObject({ id: result.artifactId, operationId: receipt.operationId, stage: 'mask',
    project: { projectId }, valid: true, usable: true, status: 'candidate', revision: result.revision,
    parameters: { requested: { foreground: true, target: 'person', frame: 0 } } });
  expect(artifact.output).not.toBe(output);
  const bundle = await hashes(artifact.output);
  expect(Object.keys(bundle).sort()).toEqual(['mask.png', 'original.png', 'preview.png', 'receipt.json']);
  expect(await hashes(output)).toEqual(bundle);
  const proof = await json(path.join(artifact.output, 'receipt.json'));
  expect(proof).toMatchObject({ version: 1, foreground: true, frame: 0, width, height, recipe: { target: 'person' },
    originalSha256: bundle['original.png'], maskSha256: bundle['mask.png'], previewSha256: bundle['preview.png'] });
  expect(result).toMatchObject(proof);
  expect((await rgba(app, path.join(output, 'original.png'))).equals(pixels)).toBe(true);
  expect((await rgba(app, path.join(output, 'mask.png'))).equals(validity)).toBe(true);
  const calls = await inference(app);
  expect(calls).toHaveLength(1);
  expect(await json(path.join(app.root, calls[0]))).toEqual({ width, height, selectedColumns: width / 4 });
  expect((await app.snapshot()).calls).toEqual(before.calls);
  return { view, photo, artifact, bundle, pixels, feature, validity, calls };
}

async function makeAlternative(app: NativeApp) {
  const ref = await generate(app, 'reconstruction');
  const project = await waiting(app, ref), work = path.join(project.path, 'work');
  const { active, revision } = await list(app, ref);
  expect(revision).toBe(0);
  const a = await inspect(app, ref, active), all = names(a);
  expect(a).toMatchObject({ status: 'active', inputImages: count, registeredImages: count });
  expect(a.correction).toBeUndefined();
  expect(all).toEqual([...project.state.inputs.sources[0].names].sort());
  const initial = await original(work);
  expect(Object.keys(initial.frames).sort()).toEqual(all);
  expect(initial.rgb).toEqual(initial.frames);
  expect(initial.masks).toEqual([]);
  expect(initial.foreground).toEqual([]);
  expect(all).toContain(project.state.inputs.sources[0].names[index]);
  const mask = await maskPhoto(app, project);
  const { artifact, view, bundle } = mask;
  const args = create(ref, artifact.id, view);
  const before = await evidence(app, project.path);
  expect(await cli(app, ['--dry-run', ...args])).toMatchObject({
    preflight: true, projectId: project.metadata.id, compute: ['candidate'], missing: [],
    details: { ...ref, maskArtifact: artifact.id, view, overrides: {} },
  });
  expect(await evidence(app, project.path)).toEqual(before);
  const receipt = await cli(app, request(...args));
  expect(receipt).toMatchObject({ kind: 'candidate', source: 'cli', status: 'completed', projectId: project.metadata.id,
    result: { id: expect.any(String), revision: 1, status: 'candidate', inputImages: count, registeredImages: 29 } });
  const b = await inspect(app, ref, receipt.result.id);
  expect(receipt.result).toEqual({ ...b, projectId: project.metadata.id });
  expect(b.id).not.toBe(a.id);
  expect(b.artifactIdentity).not.toBe(a.artifactIdentity);
  expect(b.preparedIdentity).not.toBe(a.preparedIdentity);
  expect(b.correction).toEqual({
    generation: b.id, baseId: a.id, basePreparedIdentity: a.preparedIdentity, artifactId: artifact.id,
    view, preparedView: view, foreground: true, sourceSha256: initial.frames[view],
    receiptSha256: bundle['receipt.json'], maskSha256: bundle['mask.png'], originalSha256: bundle['original.png'],
  });
  expect(names(b)).toContain(view);
  expect(b.unregistered).toHaveLength(1);
  expect([...names(b), ...b.unregistered].sort()).toEqual(all);
  const catalog = await list(app, ref);
  expect(catalog).toMatchObject({ active: a.id, revision: 1, candidates: [
    { id: a.id, status: 'active' }, { id: b.id, status: 'candidate', correction: b.correction },
  ] });
  const client = await connectNativeMcp(app), ids = { task_id: ref.taskId, run_id: ref.runId };
  expect(await client.call('list_candidates', ids)).toEqual(catalog);
  expect(await client.call('inspect_candidate', { ...ids, candidate_id: b.id, expected_revision: 1 })).toEqual(b);

  const pending = await waiting(app, ref);
  expect(pending.state.artifactManifests).toEqual(project.state.artifactManifests);
  expect(pending.state.inputs.sources).toEqual(project.state.inputs.sources);
  expect(pending.state.inputs.stageControl.correction).toBeUndefined();
  expect(await original(work)).toEqual(initial);
  const dir = path.join(work, 'colmap-' + b.id.replaceAll('-', '')), prepared = path.join(dir, 'prepared');
  const model = await hashes(path.join(dir, 'authoritative'));
  expect(model['images.bin']).not.toBe(initial.model['images.bin']);
  const calls = engines(await app.snapshot());
  expect(calls.map(c => c.engine + ':' + c.operation)).toEqual([...sfm, ...sfm]);
  for (const call of calls) expect(call.outcome).toBe('success');
  expect(flags(calls[0].args)['--ImageReader.mask_path']).toBeUndefined();
  expect(calls[3].inputLists?.['--image_list_path']?.slice().sort()).toEqual(all);
  const extractor = flags(calls[3].args);
  expect(path.normalize(extractor['--image_path'])).toBe(path.join(prepared, 'colmap_frames'));
  expect(path.normalize(extractor['--ImageReader.mask_path'])).toBe(path.join(prepared, 'masks'));
  expect(path.normalize(flags(calls[5].args)['--image_path'])).toBe(path.join(prepared, 'colmap_frames'));
  for (const call of calls.slice(3)) {
    expect(path.normalize(flags(call.args)['--database_path'])).toBe(path.join(dir, 'database.db'));
  }
  expect(await hashes(path.join(prepared, 'correction'))).toEqual({
    'receipt.json': bundle['receipt.json'], 'original.png': bundle['original.png'], 'mask.png': bundle['mask.png'],
  });
  const frames = await hashes(path.join(prepared, 'frames')), rgb = await hashes(path.join(prepared, 'colmap_frames'));
  expect(frames).toEqual({ ...initial.frames, [view]: frames[view] });
  expect(rgb).toEqual({ ...initial.rgb, [view]: rgb[view] });
  expect((await rgba(app, path.join(prepared, 'frames', view))).equals(mask.pixels)).toBe(true);
  expect((await rgba(app, path.join(prepared, 'colmap_frames', view))).equals(mask.feature)).toBe(true);
  // COLMAP requires white padding for the rest of the group. Brush requires only the corrected view.
  const featureMasks = path.join(prepared, 'masks'), foreground = path.join(prepared, 'foreground_masks');
  const group = await hashes(featureMasks), sidecar = view + '.png';
  expect(Object.keys(group).sort()).toEqual(all.map(n => n + '.png'));
  const other = all.filter(n => n !== view).map(n => n + '.png');
  expect(new Set(other.map(n => group[n])).size).toBe(1);
  expect((await rgba(app, path.join(featureMasks, other[0]))).every(v => v === 255)).toBe(true);
  expect((await rgba(app, path.join(featureMasks, sidecar))).equals(mask.validity)).toBe(true);
  expect(await files(foreground)).toEqual([sidecar]);
  expect((await rgba(app, path.join(foreground, sidecar))).equals(mask.validity)).toBe(true);
  expect(await inference(app)).toEqual(mask.calls);
  return { ref, project, work, initial, a, b, dir, prepared, frames, model, mask, calls };
}

// COLMAP images.bin stores a 64-byte pose header, a C string and (x, y, point ID) triples.
// The simulator places all 32 observations at x = 8..15, inside the ignored quarter.
async function cameraRows(dir: string) {
  const bytes = await readFile(path.join(dir, 'images.bin')), rows = [];
  let offset = 8;
  for (let i = 0; i < Number(bytes.readBigUInt64LE()); i++) {
    const end = bytes.indexOf(0, offset + 64);
    expect(end).toBeGreaterThan(offset + 64);
    const name = bytes.toString('utf8', offset + 64, end);
    const pose = bytes.toString('hex', offset, offset + 64);
    expect(bytes.readBigUInt64LE(end + 1)).toBe(32n);
    offset = end + 9;
    const points = Array.from({ length: 32 }, (_, j) => bytes.readBigInt64LE(offset + 24 * j + 16));
    rows.push({ name, pose, points });
    offset += 24 * points.length;
  }
  expect(offset).toBe(bytes.length);
  return rows;
}

async function train(app: NativeApp, pair: Awaited<ReturnType<typeof makeAlternative>>, corrected: boolean) {
  const { ref, work, initial, a, b, dir, mask } = pair;
  const chosen = corrected ? b : a, registered = names(chosen);
  const authority = path.join(corrected ? dir : path.join(work, 'colmap'), 'authoritative');
  const expected = await cameraRows(authority);
  expect(expected.map(r => r.name).sort()).toEqual(registered);
  const done = await cli(app, resume(ref));
  expect(done).toMatchObject({ taskId: ref.taskId, status: 'completed' });
  expect(done.runId).not.toBe(ref.runId);
  const s = await completed(app, ref.taskId), project = app.project(s, ref.taskId);
  expect(app.task(s, ref.taskId).run_id).toBe(done.runId);
  expect(project.path).toBe(pair.project.path);
  expect(project.metadata.output.registeredImages).toBe(registered.length);
  const { inputs, artifactManifests, brushTraining } = project.state;
  expect(inputs.stageControl.selected).toBe(corrected ? b.id : undefined);
  expect(inputs.stageControl.correction).toEqual(chosen.correction);
  expect(artifactManifests.entries.reconstruction.artifactIdentity).toBe(chosen.artifactIdentity);
  expect(artifactManifests.entries.prepared.artifactIdentity).toBe(chosen.preparedIdentity);
  expect(brushTraining.fineSplatBudget).toMatchObject({
    registeredImages: registered.length, effectivePixels: width * height * (registered.length - (corrected ? 0.25 : 0)),
    sparsePoints: 32, observations: 32 * (registered.length - Number(corrected)),
  });
  const calls = engines(s), dataset = path.join(work, 'brush/dataset');
  expect(calls.slice(0, pair.calls.length)).toEqual(pair.calls);
  expect(calls.slice(pair.calls.length)).toMatchObject([{ engine: 'brush', operation: 'train', outcome: 'success' }]);
  const args = calls.at(-1)!.args;
  expect(args.map(arg => path.normalize(arg))).toContain(dataset);
  expect(args.filter(arg => arg === '--foreground-masks')).toHaveLength(Number(corrected));
  expect(await files(path.join(dataset, 'images'))).toEqual(registered);
  const trainingFrames = corrected ? pair.frames : initial.frames;
  expect(await hashes(path.join(dataset, 'images'))).toEqual(Object.fromEntries(registered.map(n => [n, trainingFrames[n]])));
  const sparse = path.join(dataset, 'sparse/0');
  expect(await sha(path.join(sparse, 'cameras.bin'))).toBe(await sha(path.join(authority, 'cameras.bin')));
  expect(await cameraRows(sparse)).toEqual(expected.map(row =>
    corrected && row.name === mask.view ? { ...row, points: Array(32).fill(-1n) } : row));
  const sidecar = mask.view + '.png', foreground = path.join(dataset, 'foreground_masks');
  expect(await files(foreground)).toEqual(corrected ? [sidecar] : []);
  expect(await files(path.join(dataset, 'masks'))).toEqual([]);
  const [, signature] = await json(path.join(dataset, 'inputs-dataset.json'));
  if (corrected) {
    expect(args).not.toContain('--alpha-mode');
    const file = path.join(foreground, sidecar);
    expect((await rgba(app, file)).equals(mask.validity)).toBe(true);
    expect(signature.mask_training.foreground).toEqual({ [mask.view]: await sha(file) });
    expect(signature.mask_training.excluded).toEqual([]);
    expect(signature.mask_training.views).toEqual(Object.fromEntries(registered.map(n => [n, n])));
  } else {
    expect(signature.mask_training ?? null).toBeNull();
    expect(await hashes(sparse)).toEqual(initial.model);
  }
  expect(await original(work)).toEqual(initial);
  expect(await hashes(path.join(dir, 'authoritative'))).toEqual(pair.model);
  expect(await hashes(mask.artifact.output)).toEqual(mask.bundle);
  expect(await sha(mask.photo)).toBe(initial.frames[mask.view]);
  expect(await inference(app)).toEqual(mask.calls);
}

test('04-06 switching back to A and rejecting B restores every original view and trains without a mask', async ({ app }) => {
  const pair = await makeAlternative(app);
  const { ref, a, b, project, initial, work } = pair;
  expect(await cli(app, decide(ref, 'adopt', b.id, 1))).toMatchObject({ revision: 2, status: 'active', id: b.id });
  expect((await waiting(app, ref)).state.inputs.stageControl.correction).toEqual(b.correction);
  expect(await cli(app, decide(ref, 'adopt', a.id, 2))).toMatchObject({ revision: 3, status: 'active', id: a.id });
  expect(await cli(app, decide(ref, 'reject', b.id, 3))).toMatchObject({ revision: 4, status: 'rejected', id: b.id });
  await refused(app, decide(ref, 'adopt', b.id, 4), 'INVALID_STAGE');
  expect(await list(app, ref)).toMatchObject({ revision: 4, active: a.id, candidates: [
    { id: a.id, status: 'active' }, { id: b.id, status: 'rejected' },
  ] });
  const restored = await waiting(app, ref);
  expect(restored.state.artifactManifests).toEqual(project.state.artifactManifests);
  expect(restored.state.inputs.sources).toEqual(project.state.inputs.sources);
  expect(restored.state.inputs.maskBindings).toBeUndefined();
  expect(restored.state.inputs.stageControl.correction).toBeUndefined();
  expect(await original(work)).toEqual(initial);
  await train(app, pair, false);
});

test('04-08 a missing B foreground mask never consumes the waiting run or the ability to adopt A', async ({ app }) => {
  const pair = await makeAlternative(app);
  const { ref, a, b, mask, prepared } = pair;
  await cli(app, decide(ref, 'adopt', b.id, 1));
  const selected = await waiting(app, ref);
  const before = await app.snapshot();
  const file = path.join(prepared, 'foreground_masks', mask.view + '.png');
  expect(path.resolve(file).startsWith(path.resolve(app.root) + path.sep)).toBe(true);
  await rename(file, path.join(app.root, 'saved-' + randomUUID() + '.png'));
  await refused(app, ['--dry-run', ...resume(ref)], 'ARTIFACT_INVALID');
  await refused(app, resume(ref), 'ARTIFACT_INVALID');
  await idle(app);
  await openTaskHistory(app, ref.taskId);
  const panel = app.page.locator('.shared-task-detail');
  await panel.getByRole('button', {name: '继续生成', exact: true}).click();
  await panel.getByRole('button', {name: '查看可用版本', exact: true}).click();
  const alternative = panel.locator('[data-candidate-id="' + a.id + '"]');
  await expect(alternative.locator('details[open] svg')).toBeVisible();
  await expect(alternative.locator('summary')).toBeFocused();
  await expect(alternative.locator('.candidate-overview')).toContainText('原始重建');
  await expect(panel.locator('[data-status="active"] .candidate-overview')).toContainText('修改前景遮罩');
  await expect(panel.locator('[data-status="active"] .candidate-overview')).toContainText('不可用');
  await expect(panel.locator('.detail-error')).toContainText('前景遮罩文件缺失');
  await expect(panel.locator('.candidate-decision')).toHaveCount(0);
  await idle(app);
  expect((await waiting(app, ref)).state).toEqual(selected.state);
  expect(engines(await app.snapshot())).toEqual(engines(before));
  expect(await cli(app, decide(ref, 'adopt', a.id, 2))).toMatchObject({ revision: 3, status: 'active', id: a.id });
  await train(app, pair, false);
});

test('04-06 adopting B trains once on its registered cameras and exactly one foreground mask', async ({ app }) => {
  const pair = await makeAlternative(app);
  const { ref, b, mask, work, initial, prepared } = pair;
  expect(await cli(app, decide(ref, 'adopt', b.id, 1))).toMatchObject({ id: b.id, status: 'active', revision: 2 });
  const selected = await waiting(app, ref);
  expect(selected.state.inputs.stageControl).toMatchObject({ selected: b.id, correction: b.correction });
  const source = selected.state.inputs.sources[0], views = source.maskPreparation.views;
  expect(selected.state.inputs.maskBindings).toEqual({ [source.id]: source.maskPreparation.binding });
  expect(Object.keys(views).sort()).toEqual(names(pair.a));
  expect(Object.keys(views).filter(n => views[n].foregroundSha256)).toEqual([mask.view]);
  expect(views[mask.view]).toMatchObject({
    dimensions: [width, height], usablePixels: width * height * 0.75, backgroundTransparent: false,
    frameSha256: pair.frames[mask.view], foregroundSha256: await sha(path.join(prepared, 'foreground_masks', mask.view + '.png')),
  });
  expect(await original(work)).toEqual(initial);
  await train(app, pair, true);
});

// After binding the waiting project a failed correction gets one failed
// execution record. Neither it nor the dry run may create a private SfM attempt.
async function blocked(app: NativeApp, root: string, args: string[], code: string) {
  const before = await evidence(app, root);
  await refused(app, ['--dry-run', ...args], code);
  expect(await evidence(app, root)).toEqual(before);
  const error = await refused(app, request(...args), code);
  const after = await evidence(app, root);
  expect(after.operations).toHaveLength(before.operations.length + 1);
  expect(after.operations.find(row => row.operationId === error.details.operationId))
    .toMatchObject({ source: 'cli', kind: 'candidate', status: 'failed' });
  expect({ ...after, operations: after.operations.filter(row => row.operationId !== error.details.operationId) })
    .toEqual(before);
  return error.details;
}

test('a valid mask cannot correct another waiting project even when its registered photo is identical', async ({ app }) => {
  const first = await generate(app, 'reconstruction'), owner = await waiting(app, first);
  const { view, artifact, calls } = await maskPhoto(app, owner);
  const second = await generate(app, 'reconstruction'), target = await waiting(app, second);
  expect(target.metadata.id).not.toBe(owner.metadata.id);
  // Preparation names include a unique batch ID. Use the target's own
  // registered name so ownership, not a missing view, causes the refusal.
  const targetView: string = target.state.inputs.sources[0].names[index];
  expect(targetView.replace(/^b[0-9a-f]{32}_/, '')).toBe(view.replace(/^b[0-9a-f]{32}_/, ''));
  const catalog = await list(app, second);
  expect(names(await inspect(app, second, catalog.active))).toContain(targetView);
  const work = path.join(target.path, 'work'), before = await original(work);
  expect(before.frames[targetView]).toBe(await sha(path.join(owner.path, 'work/frames', view)));
  const source = await cli(app, ['project', 'inspect', owner.metadata.id]);
  expect(source.artifacts).toMatchObject([{ id: artifact.id }]);
  const failure = await blocked(app, target.path, create(second, artifact.id, targetView), 'PROJECT_MISMATCH');
  expect(failure.projectId).toBe(target.metadata.id);
  expect(await list(app, second)).toEqual(catalog);
  expect(await original(work)).toEqual(before);
  expect(await cli(app, ['project', 'inspect', owner.metadata.id])).toEqual(source);
  expect(await cli(app, ['project', 'inspect', target.metadata.id])).toMatchObject({
    artifacts: [], operations: [{ operationId: failure.operationId, projectId: target.metadata.id, kind: 'candidate', status: 'failed' }],
  });
  expect(await inference(app)).toEqual(calls);
  expect(engines(await app.snapshot()).map(c => c.engine + ':' + c.operation)).toEqual([...sfm, ...sfm]);
  await waiting(app, first);
  await waiting(app, second);
  await openTaskHistory(app, second.taskId);
  await expect(lastRunStep(app, second)).toHaveAttribute('data-stage', 'reconstructing');
  await expect(lastRunStep(app, second)).toHaveAttribute('data-status', 'waiting');
  await expect(operationRow(app, failure.operationId)).toHaveAttribute('data-status', 'failed');
  await expect(operationRow(app, artifact.operationId)).toHaveCount(0);
  await openTaskHistory(app, first.taskId);
  await expect(lastRunStep(app, first)).toHaveAttribute('data-stage', 'reconstructing');
  await expect(lastRunStep(app, first)).toHaveAttribute('data-status', 'waiting');
  await expect(operationRow(app, artifact.operationId)).toHaveAttribute('data-status', 'completed');
  await expect(operationRow(app, failure.operationId)).toHaveCount(0);
});

test('04-06 correction rejects the wrong stage, artifact kind, registered pixels and withdrawn mask before SfM', async ({ app }) => {
  const first = await generate(app, 'masks'), project = await waiting(app, first, 'masks');
  const { view, artifact, pixels, calls } = await maskPhoto(app, project);
  const root = project.path, work = path.join(root, 'work');
  // A masks checkpoint cannot bind a reconstruction candidate. The desktop
  // rejects both forms before creating an execution record.
  const premature = create(first, artifact.id, view), before = await evidence(app, root);
  for (const args of [['--dry-run', ...premature], request(...premature)]) {
    await refused(app, args, 'INVALID_STAGE');
    expect(await evidence(app, root)).toEqual(before);
  }
  expect(engines(await app.snapshot())).toEqual([]);

  const ref = await cli(app, resume(first, '--stop-after', 'reconstruction'));
  const mapped = await waiting(app, ref), initial = await original(work);
  const catalog = await list(app, ref), a = await inspect(app, ref, catalog.active);
  const wrong: string = mapped.state.inputs.sources[0].names[index + 1];
  expect(names(a)).toEqual(expect.arrayContaining([view, wrong]));
  expect((await rgba(app, path.join(work, 'frames', wrong))).equals(pixels)).toBe(false);
  await blocked(app, root, create(ref, artifact.id, wrong), 'ARTIFACT_INVALID');
  await blocked(app, root, create(ref, artifact.id, view.toUpperCase()), 'ARTIFACT_INVALID');
  const [input] = (await app.snapshot()).inputs;
  const projectId = project.metadata.id;
  const other = await cli(app, request('process', input, path.join(app.root, 'sequence'), '--quality', 'fast',
    '--project-id', projectId));
  expect(other).toMatchObject({ kind: 'extract', status: 'completed', projectId,
    result: { projectId, artifactId: expect.any(String) } });
  await blocked(app, root, create(ref, other.result.artifactId, view), 'INVALID_ARGUMENT');
  expect(await cli(app, ['artifact', 'reject', artifact.id, '--revision', String(artifact.revision)]))
    .toMatchObject({ id: artifact.id, status: 'rejected' });
  expect(await cli(app, ['artifact', 'inspect', artifact.id]))
    .toMatchObject({ valid: true, usable: false, status: 'rejected' });
  await blocked(app, root, create(ref, artifact.id, view), 'ARTIFACT_UNAVAILABLE');
  expect(await list(app, ref)).toEqual(catalog);
  expect(await original(work)).toEqual(initial);
  expect(await inference(app)).toEqual(calls);
  expect(engines(await app.snapshot()).map(c => c.engine + ':' + c.operation)).toEqual(sfm);
  await waiting(app, ref);
});
