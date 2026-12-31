import { test, expect, type NativeApp, type Media, type Snapshot } from '../fixtures/native';
import { flags } from '../expected/recipes';
import { readFile, readdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { createHash } from 'node:crypto';

const photos: Media = { name: 'photos', kind: 'images', width: 256, height: 256, count: 30 };
const alpha: Media = { ...photos, name: 'alpha', alpha: true, transparent: true };
const switchFor = (app: NativeApp) => app.page.getByRole('switch', { name: '深度与法线辅助', exact: true });
const trains = (snapshot: Snapshot) => snapshot.calls.filter(c => c.engine === 'brush' && c.operation === 'train');

test.describe('unrecognized old Brush executable', () => {
  test.use({ scenario: { name: 'geometry-runtime-upgrade', geometry: true, inputs: [alpha],
    faults: [{ operation: 'brush:train', occurrence: 1, outcome: 'success', gate: 'before-upgrade' }] } });
  test('a self-declared old manifest cannot authorize a new runtime for saved normals', async ({ app }) => {
    await app.chooseInputs(); await app.setGeometryAssistance(true); await app.quality('fast'); await app.generate();
    await expect.poll(async () => (await app.snapshot()).pending).toContain('before-upgrade');
    await app.cancelTask(); const before = await app.waitTerminal('cancelled');
    const project = app.project(before);
    const statePath = path.join(project.path, 'state.json');
    await app.stop();
    const state = JSON.parse(await readFile(statePath, 'utf8'));
    const saved = state.brushTraining.geometry;
    const official = saved.brushSha256;
    const old = createHash('sha256').update('retired local Brush (no executable installed)').digest('hex');
    expect(old).not.toBe(official);
    const manifest = JSON.parse(await readFile(saved.resourceManifest, 'utf8'));
    manifest.brushSha256 = old;
    const oldBytes = JSON.stringify(manifest);
    saved.brushSha256 = old;
    saved.resourceManifest = path.join(path.dirname(saved.resourceManifest), 'saved-resources-v1.json');
    saved.resourceSha256 = createHash('sha256').update(oldBytes).digest('hex');
    await writeFile(saved.resourceManifest, oldBytes, { flag: 'wx' });
    await writeFile(statePath, JSON.stringify(state));
    await app.start(); await app.continueTask();
    const after = await app.waitTerminal('failed'); const current = app.project(after).state.brushTraining;
    expect(trains(after)).toEqual(trains(before));
    for (const op of ['mapper', 'predict']) {
      expect(after.calls.filter(c => c.operation === op)).toEqual(before.calls.filter(c => c.operation === op));
    }
    expect(JSON.stringify(app.task(after).error)).toContain('Saved MoGe Brush identity changed');
    expect(current.resolved).toEqual(state.brushTraining.resolved);
    expect(current.oomRetryUsed).toBe(false);
    expect(current.geometry).toMatchObject({ brushSha256: old, effective: saved.effective,
      alphaChannelRestricted: true, resourceManifest: saved.resourceManifest, resourceSha256: saved.resourceSha256,
      device: saved.device, prepared: saved.prepared });
    expect(await readFile(saved.resourceManifest, 'utf8')).toBe(oldBytes);
  });
});

async function assertMode(app: NativeApp, snapshot: Snapshot, mode: 'off' | 'normals' | 'full', taskId = app.taskId) {
  const project = app.project(snapshot, taskId);
  const state = project.state;
  const checkpoint = state.brushTraining.geometry;
  const facts = app.task(snapshot, taskId).runs.at(-1).run_observations;
  expect(facts.geometryRequested).toBe(mode !== 'off');
  expect(facts.geometryMode).toBe(mode === 'normals' ? 'normals_only' : mode);
  if (mode === 'off') expect(facts.inference).toBeNull();
  if (mode === 'normals') {
    expect(facts.alphaRestricted).toBe(true);
    expect(facts.freeSpace).toBeNull();
  }
  expect(state.generationPolicy.geometryAssistanceEnabled).toBe(mode !== 'off');
  expect(app.task(snapshot, taskId).generation_policy.geometryAssistanceEnabled).toBe(mode !== 'off');
  expect(checkpoint.effective).toMatchObject({
    orientation: mode !== 'off',
    freeSpace: mode === 'full',
    depthDistortion: mode === 'full',
    postCull: mode === 'full',
  });
  const attempt = trains(snapshot).at(-1)!;
  const recipe = flags(attempt.args);
  expect(recipe['--geometry-supervision']).toBe(mode === 'off' ? 'off' : 'on');
  if (mode !== 'off') {
    expect(checkpoint.alphaChannelRestricted).toBe(mode === 'normals');
    expect(recipe).toMatchObject({
      '--geometry-orientation': 'true',
      '--geometry-orientation-weight': '0.05',
      '--geometry-free-space': String(mode === 'full'),
      '--geometry-depth-distortion': String(mode === 'full'),
    });
    const prepared = checkpoint.prepared;
    expect(prepared).toBeTruthy();
    const files = Object.keys(prepared.files).map(name => name.replaceAll('\\', '/'));
    expect(files.some(name => name.includes('/normals/'))).toBe(true);
    expect(files.some(name => name.includes('/free-space/'))).toBe(mode === 'full');
    expect(files.some(name => name.endsWith('depth-calibration.json'))).toBe(mode === 'full');
  } else {
    expect(checkpoint.prepared).toBeNull();
    expect(snapshot.calls.filter(call => call.operation === 'predict')).toHaveLength(0);
    expect(await readdir(path.join(project.path, 'work'))).not.toContain('geometry-training-preparation');
  }
  const transaction = JSON.parse(await readFile(path.join(project.path, 'work/publish-transaction.json'), 'utf8'));
  if (mode !== 'full') {
    expect(transaction.identity.geometry ?? null).toBeNull();
    expect(checkpoint.raw ?? null).toBeNull();
    expect(state.validatedOutput.splatCount).toBe(64);
    expect(project.metadata.output.splatCount).toBe(64);
    const culling = await app.page.evaluate(async projectId => {
      const invoke = (window as any).__TAURI_INTERNALS__.invoke;
      const descriptor = await invoke('prepare_gaussian_preview', { projectId });
      await invoke('release_gaussian_preview', { projectId });
      return descriptor.culling ?? null;
    }, app.task(snapshot, taskId).project_id);
    expect(culling).toBeNull();
  }
  return project;
}

test.describe('independent assistance disabled', () => {
  test.use({ scenario: { name: 'geometry-disabled', inputs: [photos], geometry: true } });
  test('new tasks default to ordinary training even when assistance is available', async ({ app }) => {
    await app.chooseInputs([0], false);
    await expect(switchFor(app)).toBeEnabled();
    await expect(switchFor(app)).toHaveAttribute('aria-checked', 'false');
    await app.quality('fast'); await app.generate(false);
    await assertMode(app, await app.waitTerminal(), 'off');
  });
  test('uses the original training dataset and explicitly switches modern Brush off', async ({ app }) => {
    await expect(switchFor(app)).toHaveAttribute('aria-checked', 'false');
    await app.chooseInputs(); await app.setGeometryAssistance(true); await app.setGeometryAssistance(false);
    await app.quality('fast');
    await expect(switchFor(app)).toHaveAttribute('aria-checked', 'false');
    await app.generate();
    const snapshot = await app.waitTerminal();
    await assertMode(app, snapshot, 'off');
  });
});

test.describe('unavailable assistance', () => {
  test.use({ scenario: { name: 'geometry-unavailable', inputs: [photos] } });
  test('disables the unavailable switch before generating and leaves standard generation usable', async ({ app }) => {
    await app.chooseInputs();
    await expect(switchFor(app)).toHaveAttribute('aria-checked', 'false');
    await expect(switchFor(app)).toBeDisabled();
    await expect(app.page.locator('.generation-hardware')).toContainText('模型资源不完整');
    const rejected = await app.snapshot();
    expect(rejected.tasks).toHaveLength(0);
    expect(rejected.calls.filter(c => c.operation === 'mapper' || c.operation === 'train' || c.engine === 'inference')).toHaveLength(0);
    await app.generate(); const completed = await app.waitTerminal();
    expect(flags(trains(completed)[0].args)['--geometry-supervision']).toBeUndefined();
    expect(completed.calls.filter(c => c.operation === 'predict')).toHaveLength(0);
  });
});

test.describe('invalid assistance manifest', () => {
  test.use({ scenario: { name: 'geometry-invalid-manifest', inputs: [photos], geometry: true } });
  test('checks the resources on admission and does not require them for RGB-only work', async ({ app }) => {
    await app.chooseInputs(); await app.setGeometryAssistance(true);
    await writeFile(path.join(app.root, 'engines/geometry/resources.json'), '{}');
    await app.generate();
    await expect(app.page.locator('.detail-error')).toContainText('深度与法线辅助暂不可用');
    const hardware = app.page.locator('.generation-hardware');
    await expect(switchFor(app)).toHaveAttribute('aria-checked', 'true');
    await expect(hardware).toContainText('辅助检测未完成，请重新检测');
    await hardware.getByRole('button', { name: '重新检测', exact: true }).click();
    await expect(hardware).toContainText('模型资源不完整');
    await expect(app.page.locator('.engine-summary')).toHaveAttribute('data-engines-ready', 'true');
    const denied = await app.snapshot();
    expect(denied.tasks).toHaveLength(0);
    expect(denied.calls.filter(call => call.operation === 'predict' || call.operation === 'train')).toHaveLength(0);
    await app.setGeometryAssistance(false);
    await app.generate(); const completed = await app.waitTerminal();
    expect(completed.calls.filter(c => c.operation === 'predict')).toHaveLength(0);
    expect(app.project(completed).state.brushTraining.geometry.effective).toMatchObject({ orientation: false, freeSpace: false, depthDistortion: false, postCull: false });
  });
});

for (const [label, inputs] of [
  ['transparent photos', [alpha]],
  ['all-opaque alpha photos', [{ ...alpha, transparent: false }]],
  ['transparent video', [{ name: 'alpha.mov', kind: 'video', width: 256, height: 256, alpha: true, transparent: true, fps: 10, duration: 3 }]],
  ['mixed RGB and alpha sources', [photos, { ...alpha, transparent: false }]],
] as [string, Media[]][]) {
  test.describe(label, () => {
    test.use({ scenario: { name: 'geometry-alpha', inputs, geometry: true } });
    test('runs only normal assistance, with no calibration, free-space maps or post-culling', async ({ app }) => {
      await app.chooseInputs(inputs.map((_, index) => index)); await app.setGeometryAssistance(true); await app.quality('fast'); await app.generate();
      const snapshot = await app.waitTerminal();
      await assertMode(app, snapshot, 'normals');
      expect(snapshot.calls.filter(c => c.operation === 'predict')).toHaveLength(1);
    });
  });
}

test.describe('opaque ERP', () => {
  test.use({ scenario: { name: 'geometry-opaque-erp', geometry: true, inputs: [
    { name: 'erp.mp4', kind: 'video', width: 128, height: 64, fps: 15, duration: 1, erp: true },
  ] } });
  test('does not mistake the generated cube-face format for source alpha', async ({ app }) => {
    await app.chooseInputs(); await app.setGeometryAssistance(true); await app.quality('fast'); await app.generate();
    const snapshot = await app.waitTerminal();
    await assertMode(app, snapshot, 'full');
  });
});

test.describe('inherited alpha across reshoots', () => {
  test.use({ scenario: { name: 'geometry-alpha-reshoot', geometry: true, inputs: [
    { ...alpha, transparent: false }, photos, { ...photos, name: 'third' },
  ], barriers: [{ id: 'reshoot-resource-refresh', operation: 'geometryModelHealth', boundary: 'entered', occurrence: 2 }] } });
  test('reuses frozen source channel metadata even when the original task disabled assistance', async ({ app }) => {
    await app.chooseInputs(); await app.setGeometryAssistance(false); await app.quality('fast');
    await app.generate(); let snapshot = await app.waitTerminal();
    await assertMode(app, snapshot, 'off');
    let parent = app.taskId;
    for (const [round, condition] of [[1, 'good'], [2, 'appearance']] as const) {
      await app.reshoot(parent);
      await expect(switchFor(app)).toHaveAttribute('aria-checked', 'false');
      await app.chooseInputs([round]); await app.setGeometryAssistance(true);
      if (round === 1) {
        const start = app.page.getByRole('button', { name: '开始生成', exact: true });
        await expect(start).toBeEnabled();
        await app.page.locator('.generation-hardware').getByRole('button', { name: '重新检测', exact: true }).click();
        const hit = await app.waitHit('reshoot-resource-refresh');
        expect(hit.evidence).toEqual({ refresh: true });
        await expect(switchFor(app)).toHaveAttribute('aria-checked', 'true');
        await expect(start).toBeDisabled();
        const waiting = await app.snapshot();
        expect(waiting.tasks.map(t => [t.task_id, t.run_id, t.status])).toEqual(snapshot.tasks.map(t => [t.task_id, t.run_id, t.status]));
        expect(trains(waiting)).toEqual(trains(snapshot));
        await app.releaseHit(hit);
        await expect(start).toBeEnabled();
        await expect(switchFor(app)).toHaveAttribute('aria-checked', 'true');
      }
      await app.generate(); await app.answerReshoot(condition, 'same');
      snapshot = await app.waitCompleted(round + 1);
      const derived = await assertMode(app, snapshot, 'normals');
      const context = JSON.parse(await readFile(path.join(derived.path, 'work/reshoot-snapshot-v3/source/context.json'), 'utf8'));
      expect(context.sourceBatches.some((batch: any) => batch.alphaChannel === true)).toBe(true);
      parent = app.taskId;
    }
  });
});

test.describe('alpha OOM and continuation', () => {
  test.use({ scenario: { name: 'geometry-alpha-oom', inputs: [alpha], geometry: true, faults: [
    { operation: 'brush:train', occurrence: 1, outcome: 'oom' },
    { operation: 'brush:train', occurrence: 2, outcome: 'success', gate: 'reduced-normal-training' },
  ] } });
  test('retains the normal-only recipe across OOM and restart without calibrating or culling', async ({ app }) => {
    await app.chooseInputs(); await app.setGeometryAssistance(true); await app.quality('fast'); await app.generate();
    await expect.poll(async () => (await app.snapshot()).pending).toContain('reduced-normal-training');
    const before = await app.snapshot();
    const checkpoint = app.project(before).state.brushTraining.geometry;
    expect(checkpoint.effective.postCull).toBe(false);
    await app.cancelTask(); const cancelled = await app.waitTerminal('cancelled');
    expect(app.project(cancelled).state.brushTraining.oomRetryStarted).toBe(true);
    expect(app.task(cancelled).runs.at(-1).run_observations).toMatchObject({ brushStarts: 2, oomRetryStarts: 1 });
    await app.stop(); await app.start(); await app.continueTask();
    const snapshot = await app.waitTerminal();
    const project = await assertMode(app, snapshot, 'normals');
    expect(project.state.brushTraining.geometry.effective).toEqual(checkpoint.effective);
    expect(project.state.brushTraining.oomRetryUsed).toBe(true);
    expect(project.state.brushTraining.oomRetryStarted).toBe(true);
    expect(app.task(snapshot).runs.at(-1).run_observations).toMatchObject({ brushStarts: 1, oomRetryStarts: 0 });
    expect(snapshot.calls.filter(c => c.operation === 'predict')).toHaveLength(1);
    expect(trains(snapshot).map(call => flags(call.args)['--geometry-free-space'])).toEqual(['false', 'false', 'false']);
    expect(trains(snapshot).slice(1).map(call => flags(call.args)['--max-splats'])).toEqual(['800', '800']);
  });
});

test.describe('alpha reshoot warm fallback', () => {
  test.use({ scenario: { name: 'geometry-alpha-warm-fallback', inputs: [alpha, photos], geometry: true, faults: [
    { operation: 'brush:train', occurrence: 2, outcome: 'zero' },
  ] } });
  test('changes only initialization when an authorized warm fallback occurs', async ({ app }) => {
    await app.chooseInputs(); await app.setGeometryAssistance(false); await app.quality('fast');
    await app.generate(); await app.waitTerminal();
    await app.reshoot(); await app.chooseInputs([1]);
    await app.setGeometryAssistance(true); await app.generate(); await app.answerReshoot('good', 'same');
    const snapshot = await app.waitTerminal();
    const project = await assertMode(app, snapshot, 'normals');
    const attempts = trains(snapshot).slice(1);
    expect(attempts).toHaveLength(2);
    expect(attempts[0].datasetInitFiles).toEqual(['init.ply']);
    expect(attempts[1].datasetInitFiles).toEqual([]);
    for (const attempt of attempts) {
      expect(flags(attempt.args)).toMatchObject({ '--geometry-supervision': 'on', '--geometry-orientation': 'true', '--geometry-free-space': 'false', '--geometry-depth-distortion': 'false' });
    }
    expect(project.state.reshoot.recipe.trainingFallbacks).toBe(1);
    expect(app.task(snapshot).automatically_retried).toBe(true);
    expect(snapshot.calls.filter(c => c.operation === 'predict')).toHaveLength(1);
  });
});
