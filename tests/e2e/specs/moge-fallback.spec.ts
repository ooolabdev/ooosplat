import { test, expect, type NativeApp, type Scenario, type Snapshot } from '../fixtures/native';
import { flags } from '../expected/recipes';
import { chmod, readFile, readdir, writeFile, rename, mkdir } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { createHash } from 'node:crypto';
import path from 'node:path';
import ts from 'typescript';

// Unlike the ordinary no-engine fixtures, these cases also verify the real
// installed package identities. A clean no-engine CI checkout has no pack.
// An explicitly requested package suite must not succeed by skipping it.
const hasPack = existsSync(path.resolve('engines/inference/bundle/resources.json'));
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

// Replace one token in the on-disk fixture. JSON.stringify on the entire
// document rounds the Rust u128 nanosecond timestamps in its artifact manifests.
function replaceField(text: string, keys: string[], value: unknown): string {
  const source = ts.parseJsonText('checkpoint.json', text);
  const statement = source.statements[0];
  if (!ts.isExpressionStatement(statement)) throw new Error('Expected a JSON object');
  let node: ts.Expression = statement.expression;
  for (const key of keys) {
    if (!ts.isObjectLiteralExpression(node)) throw new Error('Missing object at ' + key);
    const property = node.properties.find(p => ts.isPropertyAssignment(p) && ts.isStringLiteral(p.name) && p.name.text === key);
    if (!property || !ts.isPropertyAssignment(property)) throw new Error('Missing field ' + key);
    node = property.initializer;
  }
  return text.slice(0, node.getStart(source)) + JSON.stringify(value) + text.slice(node.end);
}

async function oldReleaseCheckpoint(app: NativeApp, before: Snapshot) {
  const root = app.project(before).path;
  const file = path.join(root, 'state.json');
  const state = await readFile(file, 'utf8');
  const geometry = JSON.parse(state).brushTraining.geometry;
  const oldBytes = await readFile(path.resolve('tests/fixtures/moge/windows-0.9.0-resources.json'));
  const oldHash = sha256(oldBytes);
  expect(oldHash).toBe('e91c7b7952ede67be7ecd9fd5c85e11d9163162fee7a3d6d6b807bf74243c981');
  const installed = await readFile(geometry.resourceManifest);
  expect(sha256(installed)).toBe(geometry.resourceSha256);
  const oldPack = JSON.parse(oldBytes.toString()), pack = JSON.parse(installed.toString());
  expect(pack.worker.sha256).not.toBe(oldPack.worker.sha256);
  expect({ ...pack, worker: { ...pack.worker, sha256: oldPack.worker.sha256 } }).toEqual(oldPack);
  // Model a 0.9.0 checkpoint in the isolated test project, including the
  // request associated with its logged qualification. The installed pack
  // and the project's real COLMAP and training manifests keep their bytes.
  for (const call of operations(before, 'predict')) {
    const request = await readFile(call.args[1], 'utf8');
    expect(JSON.parse(request).resourceSha256).toBe(geometry.resourceSha256);
    await writeFile(call.args[1], replaceField(request, ['resourceSha256'], oldHash));
  }
  // Reconstruct the historical on-disk probe evidence from the successful,
  // recorded isolated capability request. The current preflight's owned
  // temporary directory is deliberately not a persistent project cache.
  const probe = operations(before, 'check-probe').find(c => c.outcome === 'success'
    && c.capabilityRequest?.device.index === geometry.device.index)?.capabilityRequest;
  expect(probe).toBeDefined();
  const probeDir = path.join(root, 'logs/geometry-adapter-probe');
  await mkdir(probeDir, { recursive:true });
  await writeFile(path.join(probeDir, `${probe.jobId}.json`), JSON.stringify({ ...probe, resourceSha256: oldHash }));
  await writeFile(path.join(root, 'logs/geometry-adapter-probe.log'), JSON.stringify({
    event:'adapterQualified', version:1, jobId:probe.jobId, adapter:probe.expectedAdapter, index:probe.device.index,
  })+'\n');
  const saved = replaceField(state, ['brushTraining','geometry','resourceSha256'], oldHash);
  await writeFile(file, saved);
  return { root, file, saved, oldHash, currentHash: geometry.resourceSha256 };
}

async function start(app: NativeApp) {
  await app.chooseInputs(); await app.quality('fast');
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
    let s = await app.snapshot();
    if (app.task(s).status !== 'completed') { await app.continueTask(); s = await app.waitTerminal(); }
    expect(app.task(s).result.warning).toContain(warning);
    expect(s.calls.filter(c => c.engine !== 'publication')).toEqual(before.calls.filter(c => c.engine !== 'publication'));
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
    await app.cancelTask(); await app.waitTerminal('cancelled'); await app.stop(); await app.start();
    await app.continueTask(); const s = await app.waitTerminal(); verifyRgb(app, s);
    expect(s.calls.filter(c => c.engine === 'inference')).toEqual(before.calls.filter(c => c.engine === 'inference'));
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
  test('migrates only the official old identity and keeps its frozen recipe', async ({ app }) => {
    await start(app); await expect.poll(async () => (await app.snapshot()).pending).toContain('before-maps');
    await app.cancelTask(); const before = await app.waitTerminal('cancelled'); await app.stop();
    const { root, saved, oldHash, currentHash } = await oldReleaseCheckpoint(app, before);
    const train = JSON.parse(saved).brushTraining;
    const fragment = 'incomplete-map.tmp';
    await writeFile(path.join(root,'work/geometry-inference',fragment), 'interrupted old output');
    await app.start(); await app.continueTask();
    const s = await app.waitTerminal(), t = app.project(s).state.brushTraining;
    expect(t.geometry.bundleUpgrade).toMatchObject({ from: oldHash, to: currentHash, isolation: { complete: true } });
    const archive = path.join(root, 'work/geometry-archive', t.geometry.bundleUpgrade.isolation.archiveId);
    expect(await readFile(path.join(archive,'geometry-inference',fragment),'utf8')).toBe('interrupted old output');
    expect(await readdir(path.join(root,'work/geometry-inference'))).not.toContain(fragment);
    expect(t.geometry.resourceSha256).toBe(currentHash);
    expect(t.resolved).toEqual(train.resolved);
    expect(t.fineSplatBudget).toEqual(train.fineSplatBudget);
    expect(t.initialResolved).toEqual(train.initialResolved);
    expect(t.oomRetryUsed).toBe(train.oomRetryUsed);
    expect(app.project(s).state.resolvedHardware).toEqual(JSON.parse(saved).resolvedHardware);
    expect(operations(s,'mapper')).toHaveLength(1);
    expect(operations(s,'probe')).toHaveLength(1);
    expect(operations(s,'predict')).toHaveLength(2);
    expect(app.task(s).result.warning ?? '').not.toContain(warning);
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
