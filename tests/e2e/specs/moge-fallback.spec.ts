import { test, expect, expectStartupCapabilityChecks, type NativeApp, type Scenario, type Snapshot } from '../fixtures/native';
import { flags } from '../expected/recipes';
import { verifyReconstruction } from '../expected/lifecycle';
import { chmod, lstat, readFile, readdir, realpath, writeFile, rename, mkdir } from 'node:fs/promises';
import { createReadStream, existsSync } from 'node:fs';
import { createHash } from 'node:crypto';
import path from 'node:path';
import { omitRequestField, replaceField } from '../fixtures/checkpoint';

// Unlike the ordinary no-engine fixtures, these cases also verify the real
// installed package identities. A clean no-engine CI checkout has no pack.
// An explicitly requested package suite must not succeed by skipping it.
const hasPack = existsSync(path.resolve(process.env.OOOSPLAT_E2E_BUNDLED_ENGINES_ROOT ?? 'engines', 'inference/bundle/resources.json'));
if (process.env.OOOSPLAT_E2E_REQUIRE_BUNDLE === '1' && !hasPack) {
  throw new Error('MoGe packaged-resource E2E requires a prepared and verified local inference bundle.');
}
test.skip(!hasPack, 'Optional packaged-resource E2E: the no-engine checkout has no inference bundle.');

const warning = '深度与法线辅助未能正常运行，本次已按普通方式完成生成。';
const scenario: Scenario = { name: 'moge-bundled', geometry: true, geometryBundled: true,
  inputs: [{ name: 'alpha', kind: 'images', count: 30, width: 128, height: 96, alpha: true, transparent: true }] };
const operations = (s: Snapshot, op: string) => s.calls.filter(c => c.operation === op);
const json = async (p: string) => JSON.parse(await readFile(p, 'utf8'));
const sha256 = (bytes: Buffer) => createHash('sha256').update(bytes).digest('hex');
const historical = {
  '0.9.0': { manifest: 'e91c7b7952ede67be7ecd9fd5c85e11d9163162fee7a3d6d6b807bf74243c981',
    brush: '799cafcfc6b5fa8181520194977326c6a71c3bba927625830b87be31b2a373e7' },
  '0.9.1': { manifest: '44eec2986ccc0fb41f46e1aaaa2adfa0cf46bee4467209c2a63a637c6231fa85',
    brush: 'e82018b4c4075117b7222ad48e7ff837bb386ae9966b785e1cc7b88dfcf62ab4' },
} as const;
type HistoricalRelease = keyof typeof historical;

async function historicalBundle(release: HistoricalRelease, untrusted = false) {
  const official = await readFile(path.resolve(`tests/fixtures/moge/windows-${release}-resources.json`));
  expect(sha256(official)).toBe(historical[release].manifest);
  // The independently built earlier QA worker is deliberately untrusted as a
  // historical source, despite the rest of the 0.9.1 manifest being identical.
  const oldBytes = untrusted ? Buffer.from(replaceField(official.toString('utf8'), ['worker', 'sha256'],
    '06a1122fbf41b02ca5b5e98a71dd682b16899258a703f473486376e96bd49929')) : official;
  const oldHash = sha256(oldBytes);
  if (untrusted) expect(oldHash).toBe('6b9b214782507665d0a35a993dfa608868b693723f97809afa2a372872df82ef');
  const oldPack = JSON.parse(oldBytes.toString('utf8'));
  const oldBrush = historical[release].brush;
  expect(oldPack.brushSha256).toBe(oldBrush);
  return { oldHash, oldBrush, oldPack };
}

async function currentBundle(app: NativeApp, oldPack: any) {
  const lock = await json(path.resolve('engines/manifest.json'));
  const entries = lock.engines.filter((entry: { name: string }) => entry.name === 'Brush');
  expect(entries).toHaveLength(1);
  const [brush] = entries;
  expect(brush.target).toBe('x86_64-pc-windows-msvc');
  expect(brush.runtimeBinarySha256).toMatch(/^[a-f0-9]{64}$/i);
  const newBrush = (brush.runtimeBinarySha256 as string).toLowerCase();
  const releaseTag = brush.releaseTag as string;
  const digest = createHash('sha256');
  for await (const bytes of createReadStream(path.join(app.root, 'engines/brush/brush_app.exe'))) digest.update(bytes);
  expect(digest.digest('hex')).toBe(newBrush);
  if (releaseTag !== 'ooo-v1.2.0') expect(newBrush).not.toBe(historical['0.9.1'].brush);

  const manifest = path.join(app.root, 'engines/geometry/resources.json');
  const installed = await readFile(manifest);
  const pack = JSON.parse(installed.toString('utf8'));
  expect(pack.brushSha256).toBe(newBrush);
  expect(pack.worker.sha256).not.toBe(oldPack.worker.sha256);
  expect({ ...pack, brushSha256: oldPack.brushSha256, worker: { ...pack.worker, sha256: oldPack.worker.sha256 } }).toEqual(oldPack);
  return { manifest, currentHash: sha256(installed), newBrush, releaseTag };
}

function windows091Execution(state: string) {
  const train = JSON.parse(state).brushTraining;
  expect(train.executionOptions).toMatchObject({ version: 2 });
  const saved = replaceField(state, ['brushTraining', 'executionOptions', 'version'], 1);
  const protection = train.fineSplatBudget?.current?.protection;
  if (!protection || !Object.hasOwn(protection, 'storage')) return saved;
  // 0.9.1 used this FP32 limit, before the storage tag was serialized.
  // Keep the actual initial/retry recipes and every numerical limit.
  const { storage, ...oldProtection } = protection;
  expect(storage).toBe('fp32');
  return replaceField(saved, ['brushTraining', 'fineSplatBudget', 'current', 'protection'], oldProtection);
}

async function oldReleaseCheckpoint(app: NativeApp, before: Snapshot, release: HistoricalRelease = '0.9.0', untrusted = false) {
  const root = app.project(before).path;
  const file = path.join(root, 'state.json');
  const state = await readFile(file, 'utf8');
  const geometry = JSON.parse(state).brushTraining.geometry;
  const { oldHash, oldBrush, oldPack } = await historicalBundle(release, untrusted);
  const { manifest, currentHash, newBrush } = await currentBundle(app, oldPack);
  expect(await realpath(geometry.resourceManifest)).toBe(await realpath(manifest));
  expect(geometry.resourceSha256).toBe(currentHash);
  expect(geometry.brushSha256).toBe(newBrush);
  if (release === '0.9.0') expect(newBrush).not.toBe(oldBrush);
  // Model historical checkpoint and request formats in this isolated project.
  // The installed pack
  // and the project's real COLMAP and training manifests keep their bytes.
  for (const call of operations(before, 'predict')) {
    const request = await readFile(call.args[1], 'utf8');
    expect(JSON.parse(request).resourceSha256).toBe(geometry.resourceSha256);
    await writeFile(call.args[1], omitRequestField(replaceField(request, ['resourceSha256'], oldHash), 'webgpuBinding'));
  }
  // Reconstruct the historical on-disk probe evidence from the successful,
  // recorded isolated capability request. The current preflight's owned
  // temporary directory is deliberately not a persistent project cache.
  const probe = operations(before, 'check-probe').find(c => c.outcome === 'success'
    && c.capabilityRequest?.device.index === geometry.device.index)?.capabilityRequest;
  expect(probe).toBeDefined();
  const probeDir = path.join(root, 'logs/geometry-adapter-probe');
  await mkdir(probeDir, { recursive:true });
  await writeFile(path.join(probeDir, `${probe.jobId}.json`), omitRequestField(JSON.stringify({ ...probe, resourceSha256: oldHash }), 'webgpuBinding'));
  await writeFile(path.join(root, 'logs/geometry-adapter-probe.log'), JSON.stringify({
    event:'adapterQualified', version:1, jobId:probe.jobId, adapter:probe.expectedAdapter, index:probe.device.index,
  })+'\n');
  const source = release === '0.9.1' ? windows091Execution(state) : state;
  let saved = replaceField(
    replaceField(source, ['brushTraining','geometry','resourceSha256'], oldHash),
    ['brushTraining','geometry','brushSha256'], oldBrush,
  );
  if (release === '0.9.1' && JSON.parse(saved).brushTraining.capabilityRoute) {
    saved = replaceField(saved, ['brushTraining', 'capabilityRoute', 'resourceSha256'], oldHash);
  }
  await writeFile(file, saved);
  return { root, file, saved, oldHash, currentHash, oldBrush, newBrush };
}

function expectHistoricalFp32(call: Snapshot['calls'][number]) {
  expect(call.args).not.toContain('--sh-storage');
  expect(call.args).not.toContain('--compact-sh-gradients');
  expect(Object.fromEntries(call.environment).BRUSH_TILE_SORT_BUDGET_MIB).toBeUndefined();
}

async function start(app: NativeApp) {
  await app.chooseInputs(); await app.setGeometryAssistance(true); await app.quality('fast');
  const retry = app.page.locator('.planner-switch:not(.geometry-assistance-switch)');
  if (await retry.getAttribute('aria-checked') === 'true') await retry.click();
  await app.generate();
}
function verifyRgb(app: NativeApp, s: Snapshot) {
  const p = app.project(s), g = p.state.brushTraining.geometry;
  expect(p.state.generationPolicy).toMatchObject({ geometryAssistanceEnabled: true, autoRetryEnabled: false });
  expect(g).toMatchObject({ alphaChannelRestricted: true, prepared: null,
    effective: { orientation: false, freeSpace: false, depthDistortion: false, postCull: false },
    rgbFallback: { isolation: { complete: true, baseIdentity: p.state.brushTraining.datasetIdentity } } });
  const trains = operations(s, 'train');
  expect(trains.length).toBeGreaterThan(0);
  for (const train of trains) {
    expect(flags(train.args)['--geometry-supervision']).toBe('off');
    expect(train.args.map(a => path.normalize(a))).toContain(path.join(p.path, 'work/brush/dataset'));
    expect(train.datasetInitFiles).toEqual([]);
  }
  expect(p.state.brushTraining.oomRetryUsed).toBe(false);
  expect(s.calls.filter(c => c.engine === 'geometry')).toHaveLength(0);
  expect(operations(s, 'mapper')).toHaveLength(1);
}

for (const [outcome, device] of [['success', 'webgpu'], ['dxc', 'cpu'], ['queue_oom','cpu']] as const) {
  test.describe('bundled probe ' + outcome, () => {
    test.use({ scenario: { ...scenario, faults: [{ operation: 'inference:check-probe', occurrence: 1, outcome }] } });
    test('keeps verified normals and selected training GPU on ' + device, async ({ app }) => {
      await start(app); const s = await app.waitTerminal();
      const procs = s.calls.filter(c => c.engine === 'inference');
      expect(procs.map(c => c.operation)).toEqual(['check-probe', 'check-predict', 'predict']);
      const probe = procs[0].capabilityRequest, predict = await json(procs[2].args[1]);
      expect(probe.jobId).not.toBe(predict.jobId);
      expect(probe.device).toEqual({ kind: 'webgpu', index: 0 });
      expect(predict).toMatchObject({ device: { kind: device }, modelId: probe.modelId,
        model: { parameters: { normals: true } } });
      const p = app.project(s), train = operations(s, 'train')[0];
      expect(flags(train.args)).toMatchObject({ '--geometry-supervision': 'on', '--geometry-free-space': 'false' });
      expect(p.state.brushTraining.geometry.reason).toBe(outcome === 'dxc' ? 'webgpu_dxc_compile_failed' : outcome === 'queue_oom' ? 'moge_probe_resource_exhausted' : null);
      expect((app.task(s).result.warning ?? '')).not.toContain(warning);
      expect(app.task(s).runs.at(-1).run_observations).toMatchObject({ geometryRequested: true, geometryMode: 'normals_only', inference: { backend: device }, oomRetryStarts: 0 });
    });
  });
}

test.describe('runtime inference failure and committed publication', () => {
  test.use({ scenario: { ...scenario, faults: [
    { operation: 'inference:predict', occurrence: 1, outcome: 'webgpu_incompatible' },
    { operation: 'publication:committed', occurrence: 1, outcome: 'io' },
  ] } });
  test('skips CPU and restores the RGB warning from Commit without repeating work', async ({ app }) => {
    await start(app); const before = await app.waitTerminal('failed');
    verifyRgb(app, before);
    expect(operations(before,'predict')).toHaveLength(1);
    expect(app.project(before).state.brushTraining.geometry.reason).toBe('moge_inference_failed');
    expect(app.task(before).result).toBeNull();
    await app.stop(); await app.start();
    const restarted = await app.snapshot();
    expectStartupCapabilityChecks(before,restarted);
    let s = restarted;
    if (app.task(s).status !== 'completed') { await app.continueTask(); s = await app.waitTerminal(); }
    expect(app.task(s).result.warning).toContain(warning);
    expect(s.calls.filter(c => c.engine !== 'publication')).toEqual(restarted.calls.filter(c => c.engine !== 'publication'));
    const identity = (await json(path.join(app.project(s).path, 'work/publish-transaction.json'))).identity;
    expect(identity.geometry).toBeUndefined();
    expect(identity.rgbFallback).toBe(app.project(s).state.brushTraining.geometry.rgbFallback.isolation.archiveId);
  });
});

test.describe('CPU failure and restart', () => {
  test.use({ scenario: { ...scenario, faults: [
    { operation: 'inference:check-probe', occurrence: 1, outcome: 'fail_fast' },
    { operation: 'inference:predict', occurrence: 1, outcome: 'native_failed' },
    { operation: 'brush:train', occurrence: 1, outcome: 'success', gate: 'rgb' },
  ] } });
  test('isolates the auxiliary dataset, and continues in RGB after cancellation', async ({ app }) => {
    await start(app);
    await expect.poll(async () => (await app.snapshot()).pending).toContain('rgb');
    const before = await app.snapshot(); verifyRgb(app, before);
    const p = app.project(before), g = p.state.brushTraining.geometry;
    expect(g.rgbFallback).toMatchObject({ previousReason: 'webgpu_probe_fail_fast', failure: { kind: 'inference_failed' } });
    expect(g.rgbFallback.failure.detail).toContain('ORT dispatch failed');
    const archive = path.join(p.path, 'work/geometry-archive', g.rgbFallback.isolation.archiveId);
    expect(await readdir(archive)).toEqual(expect.arrayContaining(['geometry', 'geometry-inference']));
    await app.cancelTask(); const cancelled = await app.waitTerminal('cancelled'); await app.stop(); await app.start();
    const restarted = await app.snapshot();
    expectStartupCapabilityChecks(cancelled,restarted);
    await app.continueTask(); const s = await app.waitTerminal(); verifyRgb(app, s);
    expect(s.calls.filter(c => c.engine === 'inference')).toEqual(restarted.calls.filter(c => c.engine === 'inference'));
    expect(app.project(s).state.brushTraining.resolved).toEqual(p.state.brushTraining.resolved);
    expect(app.task(s).result.warning).toContain(warning);
  });
});

test.describe('actual inference crash', () => {
  test.use({ scenario: { ...scenario, faults: [
    { operation: 'inference:predict', occurrence: 1, outcome: 'crash' },
    { operation: 'brush:train', occurrence: 1, outcome: 'export' },
  ] } });
  test('keeps the original crash and reports the downstream training failure', async ({ app }) => {
    await start(app); const s = await app.waitTerminal('failed'); verifyRgb(app, s);
    expect(operations(s,'predict')).toHaveLength(1);
    expect(app.project(s).state.brushTraining.geometry.rgbFallback.failure.detail).toContain('0xC0000005');
    expect(app.task(s).result).toBeNull();
    expect(JSON.stringify(app.task(s).error)).not.toContain(warning);
  });
});

test.describe('RGB decision persistence', () => {
  test.use({ scenario: { ...scenario, faults: [{ operation: 'inference:predict', occurrence: 1, outcome: 'crash', gate: 'runtime-inference' }] } });
  test('a failed state replacement stops before training or moving caches', async ({ app }) => {
    await start(app); await expect.poll(async () => (await app.snapshot()).pending).toContain('runtime-inference');
    const p = app.project(await app.snapshot()), state = path.join(p.path, 'state.json');
    await chmod(state, 0o444);
    try {
      await app.release('runtime-inference'); const s = await app.waitTerminal('failed');
      expect(operations(s,'train')).toHaveLength(0);
      expect((await json(state)).brushTraining.geometry?.rgbFallback).toBeUndefined();
      expect(await readdir(path.join(p.path, 'work'))).not.toContain('geometry-archive');
      expect(app.task(s).result).toBeNull();
    } finally { await chmod(state, 0o666); }
  });
});

test.describe('unfinished release cache', () => {
  test.use({ scenario: { ...scenario, faults: [{ operation: 'inference:predict', occurrence: 1, outcome: 'success', gate: 'before-maps' }] } });
  for (const release of ['0.9.0', '0.9.1'] as const) test(release === '0.9.0'
    ? 'migrates only the official old identity and keeps its frozen recipe'
    : 'migrates the official 0.9.1 pending inference without changing its frozen recipe', async ({ app }) => {
    await start(app); await expect.poll(async () => (await app.snapshot()).pending).toContain('before-maps');
    await app.cancelTask(); const before = await app.waitTerminal('cancelled'); await app.stop();
    const { root, saved, oldHash, currentHash, oldBrush, newBrush } = await oldReleaseCheckpoint(app, before, release);
    const train = JSON.parse(saved).brushTraining;
    expect(train.geometry.brushSha256).toBe(oldBrush);
    const fragment = 'incomplete-map.tmp';
    await writeFile(path.join(root,'work/geometry-inference',fragment), 'interrupted old output');
    await app.start(); await app.continueTask();
    const s = await app.waitTerminal(), t = app.project(s).state.brushTraining;
    expect(t.geometry.bundleUpgrade).toMatchObject({ from: oldHash, to: currentHash, isolation: { complete: true } });
    const archive = path.join(root, 'work/geometry-archive', t.geometry.bundleUpgrade.isolation.archiveId);
    expect(await readFile(path.join(archive,'geometry-inference',fragment),'utf8')).toBe('interrupted old output');
    expect(await readdir(path.join(root,'work/geometry-inference'))).not.toContain(fragment);
    expect(t.geometry.resourceSha256).toBe(currentHash);
    expect(t.geometry.brushSha256).toBe(newBrush);
    expect(t.resolved).toEqual(train.resolved);
    expect(t.fineSplatBudget).toEqual(train.fineSplatBudget);
    expect(t.initialResolved).toEqual(train.initialResolved);
    expect(t.oomRetryUsed).toBe(train.oomRetryUsed);
    if (release === '0.9.1') {
      expect(t.executionOptions).toEqual(train.executionOptions);
      expectHistoricalFp32(operations(s, 'train')[0]);
    }
    expect(app.project(s).state.resolvedHardware).toEqual(JSON.parse(saved).resolvedHardware);
    expect(operations(s,'mapper')).toHaveLength(1);
    expect(operations(s,'probe')).toHaveLength(1);
    expect(operations(s,'predict')).toHaveLength(2);
    expect(app.task(s).result.warning ?? '').not.toContain(warning);
  });

  test('rejects a privately rebuilt 0.9.1 worker as a historical bundle source', async ({ app }) => {
    await start(app); await expect.poll(async () => (await app.snapshot()).pending).toContain('before-maps');
    await app.cancelTask(); const before = await app.waitTerminal('cancelled'); await app.stop();
    const { root, file, oldHash } = await oldReleaseCheckpoint(app, before, '0.9.1', true);
    const request = operations(before, 'predict')[0].args[1];
    const bytes = await readFile(request);
    await app.start(); await app.continueTask(); const refused = await app.waitTerminal('failed');
    expect(JSON.stringify(app.task(refused).error)).toContain('unrecognized release identity');
    expect(app.task(refused).result).toBeNull();
    for (const op of ['mapper', 'probe', 'predict', 'train']) expect(operations(refused, op)).toEqual(operations(before, op));
    expect((await json(file)).brushTraining.geometry.resourceSha256).toBe(oldHash);
    expect(await readdir(path.join(root, 'work'))).not.toContain('geometry-archive');
    expect(await readFile(request)).toEqual(bytes);
  });

  test('rejects changed devices, recipe, base and missing reconstruction evidence before rebinding or moving data', async ({ app }) => {
    test.slow();
    await start(app);
    await expect.poll(async () => (await app.snapshot()).pending).toContain('before-maps');
    await app.cancelTask(); const before = await app.waitTerminal('cancelled'); await app.stop();
    const { root, file, saved } = await oldReleaseCheckpoint(app, before);
    const signature = path.join(root,'work/brush/dataset/inputs-dataset.json');
    const original = await readFile(signature);
    const manifest = JSON.parse(saved).artifactManifests.entries;
    const mutations: [string[], unknown][] = [
      [['resolvedHardware','brushDevice'], 'DiscreteGpu(1)'],
      [['brushTraining','geometry','expectedAdapter'], 'E2E GPU 1'],
      [['brushTraining','geometry','device','index'], 1],
      [['brushTraining','datasetIdentity'], 'replacement-key'],
      [['brushTraining','resolved','preset','totalSteps'], 1],
      [['brushTraining','fineSplatBudget','effectivePixels'], 1],
      [['artifactManifests','entries','trainingDataset','artifactIdentity'], '0'.repeat(64)],
      [['artifactManifests','entries','reconstruction','artifactIdentity'], 'f'.repeat(64)],
      [['brushTraining','geometry','resourceSha256'], '1'.repeat(64)],
      [['brushTraining','geometry','brushSha256'], '2'.repeat(64)],
    ];
    expect(manifest.reconstruction).toBeDefined();
    for (const mutation of [...mutations, null]) {
      const changed = mutation ? replaceField(saved, mutation[0], mutation[1]) : saved;
      await writeFile(file, changed);
      if (!mutation) await rename(signature, signature + '.held');
      try {
        await app.start(); await app.continueTask(); const failed = await app.waitTerminal('failed');
        expect(app.task(failed).result).toBeNull();
        for (const op of ['probe','predict','mapper','train']) {
          expect(operations(failed,op)).toEqual(operations(before,op));
        }
        const terminal = await readFile(file,'utf8');
        const stage = JSON.parse(terminal).stage;
        expect(['failed', 'cancelled']).toContain(stage.toLowerCase());
        expect(terminal).toBe(replaceField(changed, ['stage'], stage));
        expect(await readdir(path.join(root,'work'))).not.toContain('geometry-archive');
        expect(await readFile(mutation ? signature : signature + '.held')).toEqual(original);
        await app.stop();
      } finally { if (!mutation) await rename(signature + '.held', signature); }
    }
  });
});

for (const probeOutcome of ['success', 'crash'] as const) {
  test.describe('interrupted official bundle upgrade: ' + probeOutcome, () => {
    test.use({ scenario: { ...scenario, faults: [
      { operation: 'inference:predict', occurrence: 1, outcome: 'success', gate: 'before-maps' },
      { operation: 'inference:probe', occurrence: 1, outcome: probeOutcome },
    ], barriers: [{ id: 'upgrade-archived', operation: 'mogeBundleUpgrade', boundary: 'checkpoint', task: 1 }] } });
    test('replays the durable qualification and archive without rebinding the old pending recipe', async ({ app }) => {
      await start(app);
      await expect.poll(async () => (await app.snapshot()).pending).toContain('before-maps');
      await app.cancelTask(); const before = await app.waitTerminal('cancelled'); await app.stop();
      const { root, file, saved, oldHash, currentHash, oldBrush, newBrush } = await oldReleaseCheckpoint(app, before);
      const original = JSON.parse(saved);
      const fragment = 'old-partial.tmp';
      await writeFile(path.join(root,'work/geometry-inference',fragment), 'old inference');
      await app.start(); const migrating = await app.continueTask(); await app.waitHit('upgrade-archived');
      const pending = await json(file), checkpoint = pending.brushTraining.geometry;
      expect(checkpoint).toMatchObject({ resourceSha256: oldHash, brushSha256: oldBrush,
        bundleUpgrade: { from: oldHash, to: currentHash, isolation: { complete: false } } });
      const archive = path.join(root,'work/geometry-archive',checkpoint.bundleUpgrade.isolation.archiveId);
      expect(await readFile(path.join(archive,'geometry-inference',fragment),'utf8')).toBe('old inference');
      const archived = await app.snapshot();
      expect(operations(archived,'predict')).toHaveLength(1);
      expect(operations(archived,'train')).toHaveLength(0);
      const originalProbe = operations(archived,'probe');
      expect(originalProbe).toHaveLength(1);
      // The harness records a simulated crash as a failed process with the
      // signed Windows exit code for STATUS_ACCESS_VIOLATION (0xC0000005).
      const expectedExit = probeOutcome === 'crash'
        ? { outcome: 'failed', exitCode: -1073741819 }
        : { outcome: 'success', exitCode: 0 };
      expect(originalProbe[0]).toMatchObject({ engine: 'inference', scope: migrating, ...expectedExit });
      await app.crash(); await app.start(); const resumed = await app.continueTask();
      expect(resumed.runId).not.toBe(migrating.runId);
      const done = await app.waitTerminal(), state = app.project(done).state, g = state.brushTraining.geometry;
      expect(g).toMatchObject({ resourceSha256: currentHash, brushSha256: newBrush,
        bundleUpgrade: { from: oldHash, to: currentHash, isolation: { complete: true, archiveId: checkpoint.bundleUpgrade.isolation.archiveId } } });
      expect(state.generationPolicy).toEqual(original.generationPolicy);
      expect(state.resolvedHardware).toEqual(original.resolvedHardware);
      expect(state.brushTraining.oomRetryUsed).toBe(original.brushTraining.oomRetryUsed);
      expect(operations(done,'mapper')).toHaveLength(1);
      // A failed upgrade decision stays final. A success still needs a live
      // binding in the new process: a persisted Dawn ordinal is not proof.
      expect(g.bundleUpgrade.qualification).toEqual(checkpoint.bundleUpgrade.qualification);
      const probes = operations(done,'probe');
      expect(probes[0]).toEqual(originalProbe[0]);
      if (probeOutcome === 'success') {
        expect(probes).toHaveLength(2);
        expect(probes[1]).toMatchObject({engine:'inference', scope:resumed, outcome:'success'});
        expect(probes[1].sequence).toBeLessThan(operations(done,'predict').at(-1)!.sequence);
      } else {
        expect(probes).toHaveLength(1);
      }
      expect(await readFile(path.join(archive,'geometry-inference',fragment),'utf8')).toBe('old inference');
      if (probeOutcome === 'crash') {
        verifyRgb(app, done);
        expect(operations(done,'predict')).toHaveLength(1);
        expect(g.rgbFallback.failure.kind).toBe('probe_failed');
        expect(app.task(done).result.warning).toContain(warning);
      } else {
        expect(operations(done,'predict')).toHaveLength(2);
        expect(g.rgbFallback).toBeUndefined();
        expect(state.brushTraining.resolved).toEqual(original.brushTraining.resolved);
        expect(await json(operations(done,'predict')[1].args[1])).toMatchObject({ resourceSha256: currentHash, device: checkpoint.device });
      }
    });
  });
}

test.describe('operational inference failure', () => {
  test.use({ scenario: { ...scenario, faults: [{ operation: 'inference:predict', occurrence: 1, outcome: 'io_then_incompatible' }] } });
  test('an actual I/O error takes precedence over the final compatibility exit', async ({ app }) => {
    await start(app); const s = await app.waitTerminal('failed');
    expect(operations(s,'predict')).toHaveLength(1);
    expect(operations(s,'train')).toHaveLength(0);
    expect(app.project(s).state.brushTraining.geometry.rgbFallback).toBeUndefined();
    expect(app.task(s).result).toBeNull();
    const log = await readFile(path.join(app.project(s).path,'logs/geometry-inference.log'),'utf8');
    expect(log).toContain('access is denied');
    expect(log).toContain('webgpuIncompatible');
  });
});

test.describe('two physical adapters', () => {
  test.use({ scenario: { ...scenario, multipleGpus: true } });
  test('qualifies the selected GPU after rejecting the other Dawn index', async ({ app }) => {
    await app.chooseInputs(); await app.quality('fast');
    await app.selectGpu('e2e-gpu-1');
    await app.setGeometryAssistance(true);
    await app.generate();
    const s = await app.waitTerminal();
    const probes = operations(s,'check-probe').map(c=>c.capabilityRequest).filter(r=>r.expectedAdapter==='E2E GPU 1');
    expect(probes.map(p => p.device.index)).toEqual([0,1]);
    expect(probes.map(p => p.expectedAdapter)).toEqual(['E2E GPU 1','E2E GPU 1']);
    expect(await json(operations(s,'predict')[0].args[1])).toMatchObject({device:{kind:'webgpu', index:1}, expectedAdapter:'E2E GPU 1'});
    expect(Object.fromEntries(operations(s,'train')[0].environment).CUBECL_WGPU_DEFAULT_DEVICE).toBe('DiscreteGpu(1)');
    expect(app.project(s).state.resolvedHardware.colmapGpuIndex).toBe(1);
    expect(app.task(s).result.warning ?? '').not.toContain(warning);
  });
});

test.describe('0.9.1 admitted route before the geometry checkpoint', () => {
  test.use({ scenario: { ...scenario, legacyBrush: true, bundledBrushQuant16M8: true,
    barriers: [{ id: 'admitted-091', operation: 'registeredViews',
    boundary: 'checkpoint', task: 1 }] } });

  for (const untrusted of [false, true]) test(untrusted
    ? 'rejects an unofficial 0.9.1 capability route before prediction or training'
    : 'continues an official 0.9.1 capability route with the locked Brush and FP32', async ({ app }, info) => {
    await start(app);
    const ref = await app.reference();
    const hit = await app.waitHit('admitted-091');
    expect(hit.scope).toMatchObject({ taskId: ref.taskId, runId: ref.runId });
    await app.cancelTask(ref.taskId);
    const before = await app.waitTerminal('cancelled', ref.taskId);
    const { path: root } = app.project(before, ref.taskId);
    await app.stop();
    const file = path.join(root, 'state.json');
    const original = await readFile(file, 'utf8');
    const checkpoint = JSON.parse(original);
    const training = checkpoint.brushTraining;
    const route = training.capabilityRoute;
    const { reconstruction, trainingDataset } = checkpoint.artifactManifests.entries;
    const { oldHash, oldPack } = await historicalBundle('0.9.1', untrusted);
    const bundle = await currentBundle(app, oldPack);
    const { manifest, currentHash, newBrush, releaseTag } = bundle;
    expect(['ooo-v1.2.0', 'ooo-v1.3.0']).toContain(releaseTag);
    const compareQuantized = !untrusted && releaseTag === 'ooo-v1.3.0';

    // This is a real durable checkpoint before the training recipe and any
    // project inference request exist. Only its historical format/identity is substituted.
    expect(checkpoint.generationPolicy).toMatchObject({ version: 9, geometryAssistanceEnabled: true });
    expect(reconstruction.artifactIdentity).toBe(hit.evidence.artifactIdentity);
    expect(reconstruction.expectedCount).toBe(30);
    const authority = await verifyReconstruction(root, original, ref.runId, 30, null);
    expect(app.task(before, ref.taskId)).toMatchObject({ run_id: ref.runId, status: 'cancelled',
      runs: [{ kind: 'generation', run_id: ref.runId }] });
    expect(operations(before, 'mapper')).toMatchObject([{ engine: 'colmap', outcome: 'success', scope: ref }]);
    expect(trainingDataset).toBeUndefined();
    expect(training.geometry).toBeUndefined();
    expect(training.resolved).toBeUndefined();
    expect(training.initialResolved).toBeUndefined();
    expect(training.fineSplatBudget).toBeUndefined();
    expect(training).toMatchObject({ oomRetryUsed: false, oomRetryStarted: false });
    expect(route).toMatchObject({ resourceSha256: currentHash, device: { kind: 'webgpu', index: 0 },
      expectedAdapter: 'E2E GPU 0', selection: checkpoint.resolvedHardware.selection });
    expect(currentHash).not.toBe(oldHash);
    for (const op of ['probe', 'predict', 'train']) expect(operations(before, op)).toHaveLength(0);

    const saved = replaceField(windows091Execution(original), ['brushTraining', 'capabilityRoute', 'resourceSha256'], oldHash);
    const legacy = JSON.parse(saved).brushTraining;
    await writeFile(file, saved);
    if (compareQuantized) {
      const fixture = path.join(app.root, 'scenario.json');
      const legacyFixture = await readFile(fixture, 'utf8');
      expect(JSON.parse(legacyFixture)).toMatchObject({ legacyBrush: true, bundledBrushQuant16M8: true });
      await writeFile(fixture, replaceField(legacyFixture, ['legacyBrush'], false));
    } else if (!untrusted) {
      info.annotations.push({ type: 'Brush release coverage',
        description: 'The locked 1.2.0 bundle verifies historical FP32 continuation. The quantized new-task comparison applies to the locked 1.3.0 bundle.' });
    }
    await app.start();
    const resumedPid = app.process?.pid;
    const resumed = await app.continueTask(ref.taskId);
    expect(resumed.taskId).toBe(ref.taskId);
    expect(resumed.runId).not.toBe(ref.runId);
    const done = await app.waitTerminal(untrusted ? 'failed' : 'completed', ref.taskId);
    expect(app.task(done, ref.taskId)).toMatchObject({ run_id: resumed.runId, runs: [
      { kind: 'generation', run_id: ref.runId },
      { kind: 'continue', run_id: resumed.runId, continued_from_status: 'cancelled' },
    ] });
    const continued = await readFile(file, 'utf8');
    const state = JSON.parse(continued);
    const latest = state.brushTraining;
    // A fresh validation owns the receipt, but never changes the model or its lineage.
    expect(await verifyReconstruction(root, continued, resumed.runId, 30, null))
      .toEqual({ ...authority, attemptId: resumed.runId });
    expect(state.artifactManifests.entries.reconstruction).toEqual({ ...reconstruction, attemptId: resumed.runId });
    expect(state.artifactManifests.entries.trainingDataset.upstreamIdentity).toBe(reconstruction.artifactIdentity);
    expect(state.generationPolicy).toEqual(checkpoint.generationPolicy);
    expect(state.resolvedHardware).toEqual(checkpoint.resolvedHardware);
    expect(latest.executionOptions).toEqual(legacy.executionOptions);
    expect(latest).toMatchObject({ oomRetryUsed: false, oomRetryStarted: false });
    expect(latest.oomRetrySourceCount).toBeUndefined();
    for (const op of ['feature_extractor', 'mapper', 'pose_prior_mapper']) expect(operations(done, op)).toEqual(operations(before, op));
    expect(await readdir(path.join(root, 'work'))).not.toContain('geometry-archive');
    expect(sha256(await readFile(manifest))).toBe(currentHash);

    if (untrusted) {
      expect(JSON.stringify(app.task(done, ref.taskId).error)).toContain('Admitted geometry resource or device identity changed');
      expect(app.task(done, ref.taskId).result).toBeNull();
      expect(latest.capabilityRoute).toEqual(legacy.capabilityRoute);
      expect(latest.geometry).toBeUndefined();
      for (const op of ['probe', 'predict', 'train']) expect(operations(done, op)).toHaveLength(0);
      await expect(lstat(path.join(root, 'work/publish-transaction.json'))).rejects.toMatchObject({ code: 'ENOENT' });
      return;
    }

    expect(latest.capabilityRoute).toBeUndefined();
    expect(latest.geometry).toMatchObject({ resourceSha256: currentHash, brushSha256: newBrush,
      device: route.device, expectedAdapter: route.expectedAdapter, prepared: expect.any(Object),
      effective: { orientation: true, freeSpace: false, depthDistortion: false, postCull: false } });
    expect(latest.geometry.rgbFallback).toBeUndefined();
    expect(latest.fineSplatBudget.current.protection.storage).toBeUndefined();
    const predictions = operations(done, 'predict');
    const trains = operations(done, 'train');
    expect(predictions).toHaveLength(1);
    expect(trains).toHaveLength(1);
    for (const call of [...predictions, ...trains]) {
      expect(call.scope).toMatchObject({ taskId: ref.taskId, runId: resumed.runId });
    }
    expect(await json(predictions[0].args[1])).toMatchObject({ resourceSha256: currentHash,
      device: route.device, expectedAdapter: route.expectedAdapter });
    expectHistoricalFp32(trains[0]);
    expect(flags(trains[0].args)).toMatchObject({ '--total-train-iters': '8000', '--geometry-supervision': 'on',
      '--geometry-free-space': 'false' });
    expect(Object.fromEntries(trains[0].environment).CUBECL_WGPU_DEFAULT_DEVICE).toBe('DiscreteGpu(0)');
    expect(trains[0].gpuProof).toContainEqual(expect.objectContaining({ event: 'brushAdapterObserved',
      adapter: 'E2E GPU 0', adapterPciBusId: '0000:01:00.0' }));
    expect(app.task(done, ref.taskId).runs.at(-1).run_observations).toMatchObject({ brushStarts: 1, oomRetryStarts: 0 });
    expect(app.task(done, ref.taskId).result.warning ?? '').not.toContain(warning);
    expect((await json(path.join(root, 'work/publish-transaction.json'))).phase).toBe('reconciled');

    if (compareQuantized) await test.step('a fresh task in the same 1.3.0 process uses quant16-m8 and 32 MiB tiles', async () => {
      expect(resumedPid).toBeDefined();
      expect(app.process?.pid).toBe(resumedPid);
      await app.page.locator('.projects-pane .new-task-group .group-add-action').click();
      await start(app);
      const fresh = await app.reference(ref.taskId);
      expect(fresh.taskId).not.toBe(ref.taskId);
      expect(fresh.runId).not.toBe(resumed.runId);
      const completed = await app.waitTerminal('completed', fresh.taskId);
      expect(app.process?.pid).toBe(resumedPid);
      expect(operations(completed, 'mapper').filter(c => c.scope?.taskId === ref.taskId)).toEqual(operations(before, 'mapper'));
      const calls = operations(completed, 'train').filter(call => call.scope?.taskId === fresh.taskId);
      expect(calls).toHaveLength(1);
      const [train] = calls;
      expect(train).toMatchObject({ outcome: 'success', scope: fresh });
      expect(flags(train.args)).toMatchObject({ '--sh-storage': 'quant16-m8', '--geometry-supervision': 'on' });
      expect(Object.fromEntries(train.environment)).toMatchObject({ CUBECL_WGPU_DEFAULT_DEVICE: 'DiscreteGpu(0)',
        BRUSH_TILE_SORT_BUDGET_MIB: '32' });
      const modern = app.project(completed, fresh.taskId).state;
      expect(modern.generationPolicy).toEqual(state.generationPolicy);
      expect(modern.resolvedHardware).toEqual(state.resolvedHardware);
      expect(modern.brushTraining).toMatchObject({ executionOptions: { version: 2 },
        geometry: { resourceSha256: currentHash, brushSha256: newBrush },
        fineSplatBudget: { current: { protection: { storage: 'quant16-m8' } } }, oomRetryUsed: false });
      expect((await json(file)).brushTraining).toEqual(latest);
      expect(await currentBundle(app, oldPack)).toEqual(bundle);
    });
  });
});

test.describe('pre-checkpoint probe failure', () => {
  test.use({ scenario: { ...scenario, barriers: [{ id:'pre-probe', operation:'trainingDatasetFiles', boundary:'written', task:1 }] } });
  test('an old probe failure can bind its verified base once and retry the probe after restart', async ({ app }) => {
    await start(app); await app.waitHit('pre-probe'); await app.cancelTask();
    const before = await app.waitTerminal('cancelled');
    const project = app.project(before);
    expect(project.state.brushTraining.geometry).toBeUndefined();
    await app.stop();
    const state = path.join(project.path, 'state.json');
    const original = await readFile(state, 'utf8');
    const signature = path.join(project.path, 'work/brush/dataset/inputs-dataset.json');
    const evidence = await readFile(signature);
    let legacy = original;
    if ('datasetIdentity' in JSON.parse(legacy).brushTraining) legacy = replaceField(legacy, ['brushTraining','datasetIdentity'], null);
    if ('capabilityRoute' in JSON.parse(legacy).brushTraining) legacy = replaceField(legacy, ['brushTraining','capabilityRoute'], null);
    await writeFile(state, legacy);
    await app.start(); await app.continueTask();
    const s = await app.waitTerminal();
    expect(app.project(s).state.brushTraining.datasetIdentity).toBe(JSON.parse(evidence.toString())[0]);
    expect(await readFile(signature)).toEqual(evidence);
    expect(operations(s,'mapper')).toHaveLength(1);
    expect(operations(s,'probe')).toHaveLength(1);
    expect(operations(s,'predict')).toHaveLength(1);
    expect(app.task(s).result.warning ?? '').not.toContain(warning);
  });
});

test.describe('complete normals cache', () => {
  test.use({ scenario: { ...scenario, faults: [{ operation: 'brush:train', occurrence: 1, outcome: 'success', gate: 'prepared' }] } });
  test('a verified prepared dataset starts Brush after restart without repeating inference or SfM', async ({ app }) => {
    await start(app); await expect.poll(async () => (await app.snapshot()).pending).toContain('prepared');
    await app.cancelTask(); const before = await app.waitTerminal('cancelled');
    const prepared = app.project(before).state.brushTraining.geometry.prepared;
    expect(Object.keys(prepared.files).length).toBeGreaterThan(0);
    await app.stop(); await app.start(); await app.continueTask();
    const s = await app.waitTerminal();
    expect(app.project(s).state.brushTraining.geometry.prepared).toEqual(prepared);
    for (const op of ['mapper','probe','predict']) expect(operations(s, op)).toEqual(operations(before, op));
    expect(app.task(s).result.warning ?? '').not.toContain(warning);
  });
  test('refuses a corrupted complete old cache before changing either identity', async ({ app }) => {
    await start(app); await expect.poll(async () => (await app.snapshot()).pending).toContain('prepared');
    await app.cancelTask(); const before = await app.waitTerminal('cancelled'); await app.stop();
    const { root, saved, oldHash, oldBrush } = await oldReleaseCheckpoint(app, before);
    const old = JSON.parse(saved).brushTraining.geometry;
    const map = Object.keys(old.prepared.files).find(name => name.replaceAll('\\','/').includes('/normals/'))!;
    const file = path.join(root, map);
    expect(sha256(await readFile(file))).toBe(old.prepared.files[map]);
    await writeFile(file, 'corrupted saved normal');
    await app.start(); await app.continueTask();
    const failed = await app.waitTerminal('failed'), g = app.project(failed).state.brushTraining.geometry;
    expect(g).toMatchObject({ resourceSha256: oldHash, brushSha256: oldBrush, prepared: old.prepared });
    for (const op of ['mapper','probe','predict','train']) expect(operations(failed,op)).toEqual(operations(before,op));
    expect(await readdir(path.join(root,'work'))).not.toContain('geometry-archive');
  });
});

for (const release of ['0.9.0', '0.9.1'] as const) test.describe(release === '0.9.0'
  ? 'complete official old cache with a consumed retry'
  : 'complete official 0.9.1 cache on the same card without CUDA', () => {
  test.use({ scenario: { ...scenario, inputs: [{ ...scenario.inputs[0], width: 256, height: 256 }], faults: [
    { operation: 'brush:train', occurrence: 1, outcome: 'oom' },
    { operation: 'brush:train', occurrence: 2, outcome: 'success', gate: 'prepared-retry' },
    { operation: 'brush:train', occurrence: 3, outcome: 'success', gate: 'after-rebind' },
  ], ...(release === '0.9.1' ? { gpuAdaptersAfterRestart: [{
    id: 'e2e-gpu-0', name: 'E2E GPU 0', vendorId: 0x10de, deviceId: 1, kind: 'discreteGpu' as const,
    pciBusId: '0000:01:00.0', brushIndex: 0, dawnIndex: 0, preferredDawnIndex: 0, recommended: true,
  }] } : {}) } });
  test(release === '0.9.0'
    ? 'reuses the original maps and reduced recipe across the official Brush upgrade'
    : 'reuses verified 0.9.1 maps and the spent OOM allowance after CUDA becomes unavailable', async ({ app }) => {
    await app.chooseInputs(); await app.setGeometryAssistance(true); await app.quality('fast'); await app.generate();
    await expect.poll(async () => (await app.snapshot()).pending).toContain('prepared-retry');
    await app.cancelTask(); const before = await app.waitTerminal('cancelled'); await app.stop();
    const { root, saved, oldHash, currentHash, oldBrush, newBrush } = await oldReleaseCheckpoint(app, before, release);
    const original = JSON.parse(saved), train = original.brushTraining, old = train.geometry;
    expect(old.brushSha256).toBe(oldBrush);
    expect(train.oomRetryUsed).toBe(true);
    // The retry process actually started before the cancellation. Its spent
    // attempt must remain recorded across the official runtime upgrade.
    expect(train.oomRetryStarted).toBe(true);
    if (release === '0.9.1') {
      expect(train.executionOptions.version).toBe(1);
      expect(train.fineSplatBudget.current.protection.storage).toBeUndefined();
      for (const call of operations(before, 'train')) expectHistoricalFp32(call);
    }
    expect(app.task(before).runs.at(-1).run_observations).toMatchObject({
      brushStarts: 2, oomRetryStarts: 1, oom: [{ retryCap: 800, retryStarted: true }],
    });
    const request = operations(before,'predict')[0].args[1];
    const requestBytes = await readFile(request);
    const fileHashes = old.prepared.files as Record<string,string>;
    await app.start();
    if (release === '0.9.1') {
      const hardware = await app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('get_gpu_settings', { refresh: false }));
      expect(hardware.inventory.devices).toEqual([expect.objectContaining({ localDeviceId: 'e2e-gpu-0',
        name: 'E2E GPU 0', colmapCompatible: false })]);
      expect(original.resolvedHardware.colmapGpuIndex).toBe(0);
    }
    await app.continueTask();
    await expect.poll(async () => (await app.snapshot()).pending).toContain('after-rebind');
    const rebound = app.project(await app.snapshot()).state.brushTraining;
    expect(rebound.geometry).toMatchObject({ brushSha256: newBrush, resourceSha256: oldHash, prepared: old.prepared });
    expect(rebound.resolved).toEqual(train.resolved);
    expect(rebound.initialResolved).toEqual(train.initialResolved);
    expect(rebound.fineSplatBudget).toEqual(train.fineSplatBudget);
    expect(rebound.executionOptions).toEqual(train.executionOptions);
    expect(rebound.oomRetryUsed).toBe(train.oomRetryUsed);
    expect(rebound.oomRetryStarted).toBe(train.oomRetryStarted);
    expect(rebound.oomRetrySourceCount).toBe(train.oomRetrySourceCount);
    await app.cancelTask(); const interrupted = await app.waitTerminal('cancelled');
    expect(app.task(interrupted).runs.at(-1).run_observations).toMatchObject({ brushStarts: 1, oomRetryStarts: 0 });
    await app.stop();
    await app.start(); await app.continueTask();
    const done = await app.waitTerminal(), state = app.project(done).state, current = state.brushTraining;
    expect(current.geometry).toMatchObject({ brushSha256: newBrush, resourceSha256: oldHash,
      resourceManifest: old.resourceManifest, device: old.device, prepared: old.prepared, effective: old.effective });
    expect(current.geometry.bundleUpgrade).toBeUndefined();
    expect(current.resolved).toEqual(train.resolved);
    expect(current.initialResolved).toEqual(train.initialResolved);
    expect(current.fineSplatBudget).toEqual(train.fineSplatBudget);
    expect(current.executionOptions).toEqual(train.executionOptions);
    expect(current.oomRetryUsed).toBe(train.oomRetryUsed);
    expect(current.oomRetryStarted).toBe(train.oomRetryStarted);
    expect(current.oomRetrySourceCount).toBe(train.oomRetrySourceCount);
    expect(app.task(done).runs.map((run: any) => run.run_observations.brushStarts)).toEqual([2, 1, 1]);
    expect(app.task(done).runs.map((run: any) => run.run_observations.oomRetryStarts)).toEqual([1, 0, 0]);
    expect(state.generationPolicy).toEqual(original.generationPolicy);
    expect(state.resolvedHardware).toEqual(original.resolvedHardware);
    for (const op of ['mapper','probe','predict']) expect(operations(done,op)).toEqual(operations(before,op));
    expect(operations(done,'train')).toHaveLength(4);
    if (release === '0.9.1') {
      expect(done.calls.filter(c => c.engine === 'colmap')).toEqual(before.calls.filter(c => c.engine === 'colmap'));
      for (const call of operations(done, 'train')) expectHistoricalFp32(call);
      expect(operations(done,'train').at(-1)!.gpuProof).toContainEqual(expect.objectContaining({
        event: 'brushAdapterObserved', adapterPciBusId: '0000:01:00.0', adapter: 'E2E GPU 0',
      }));
    }
    expect(flags(operations(done,'train').at(-1)!.args)).toEqual(flags(operations(before,'train').at(-1)!.args));
    expect(operations(done,'train').at(-1)!.datasetInitFiles).toEqual(operations(before,'train').at(-1)!.datasetInitFiles);
    expect(await readFile(request)).toEqual(requestBytes);
    for (const [relative, expected] of Object.entries(fileHashes)) {
      expect(sha256(await readFile(path.join(root,relative)))).toBe(expected);
    }
    expect(sha256(await readFile(old.resourceManifest))).toBe(currentHash);
    expect(app.task(done).result.warning ?? '').not.toContain(warning);
  });
});

test.describe('assistance disabled by the user', () => {
  test.use({ scenario });
  test('publishes with ordinary settings and no fallback warning', async ({ app }) => {
    await app.chooseInputs(); await app.setGeometryAssistance(false); await app.quality('fast'); await app.generate();
    const s = await app.waitTerminal();
    expect(operations(s,'predict')).toHaveLength(0);
    expect(flags(operations(s,'train')[0].args)['--geometry-supervision']).toBe('off');
    expect(app.task(s).result.warning ?? '').not.toContain(warning);
    expect((await json(path.join(app.project(s).path,'work/publish-transaction.json'))).identity.rgbFallback).toBeUndefined();
  });
});
