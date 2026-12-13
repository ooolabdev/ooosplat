import { createHash } from 'node:crypto';
import { existsSync } from 'node:fs';
import { lstat, readFile, readdir, realpath, writeFile } from 'node:fs/promises';
import path from 'node:path';
import ts from 'typescript';
import { test, expect, type Call, type GpuFixture, type NativeApp, type Snapshot } from '../fixtures/native';
import { flags } from '../expected/recipes';
import { omitRequestField } from '../fixtures/checkpoint';

const photos = { name: 'gpu-photos', kind: 'images' as const, count: 30, width: 128, height: 96 };
const twinA: GpuFixture = { id: 'qa-rtx-a', name: 'RTX Fixture Twin', vendorId: 0x10de, deviceId: 0x2489,
  pciBusId: '0000:08:00.0', kind: 'discreteGpu', brushIndex: 0, cudaIndex: 1, dawnIndex: 0,
  preferredDawnIndex: 0, probeFailure: 'dxc' };
const twinB: GpuFixture = { id: 'qa-rtx-b', name: 'RTX Fixture Twin', vendorId: 0x10de, deviceId: 0x2489,
  pciBusId: '0000:09:00.0', kind: 'discreteGpu', brushIndex: 1, cudaIndex: 0, dawnIndex: 2,
  preferredDawnIndex: 0, recommended: true };
const integrated: GpuFixture = { id: 'qa-intel', name: 'Intel Fixture', vendorId: 0x8086, deviceId: 0x4680,
  pciBusId: '0000:00:02.0', kind: 'integratedGpu', brushIndex: 0, dawnIndex: 1, preferredDawnIndex: 1 };
const virtual: GpuFixture = { id: 'qa-virtual', name: 'Virtual Fixture', vendorId: 0x1414, deviceId: 0x008c, dawnIndex: 3 };
const topology = [twinA, twinB, integrated, virtual];

const forTask = (s: Snapshot, id: string, op?: string) => s.calls.filter(c => c.scope?.taskId === id && (!op || c.operation === op));
const proof = (call: Call, event: NonNullable<Call['gpuProof']>[number]['event']) => call.gpuProof?.find(p => p.event === event);
const gpuRequest = async (call: Call) => JSON.parse(await readFile(call.args[1], 'utf8'));
const hardware = (app: NativeApp) => app.page.locator('.generation-hardware');
const assist = (app: NativeApp) => app.page.getByRole('switch', { name: '深度与法线辅助', exact: true });
const bundledRoot = process.env.OOOSPLAT_E2E_BUNDLED_ENGINES_ROOT ?? path.resolve('engines');
const hasPack = existsSync(path.join(bundledRoot, 'inference/bundle/resources.json'));
if (process.env.OOOSPLAT_E2E_REQUIRE_BUNDLE === '1' && !hasPack) {
  throw new Error('Physical GPU E2E requires the verified bundle');
}

function expectBrush(call: Call, selector: string, pci: string) {
  expect(Object.fromEntries(call.environment).CUBECL_WGPU_DEFAULT_DEVICE).toBe(selector);
  expect(proof(call, 'brushAdapterObserved')).toMatchObject({ adapterPciBusId: pci, backend: 'Vulkan' });
}

// Keep the saved intent, run history and Rust timestamp text byte-for-byte
// while removing optional GPU fields from one historical record.
function omitGpuFields(text: string, keys: (string | number)[], fields: string[]): string {
  const source = ts.parseJsonText('legacy-record.json', text);
  const statement = source.statements[0];
  if (!statement || !ts.isExpressionStatement(statement)) throw new Error('Expected legacy record');
  let value: ts.Expression = statement.expression;
  for (const key of keys) {
    if (typeof key === 'number' && ts.isArrayLiteralExpression(value) && value.elements[key]) {
      value = value.elements[key];
      continue;
    }
    if (!ts.isObjectLiteralExpression(value)) throw new Error(`Missing object at ${key}`);
    const property = value.properties.find(p => ts.isPropertyAssignment(p) && ts.isStringLiteral(p.name) && p.name.text === key);
    if (!property || !ts.isPropertyAssignment(property)) throw new Error(`Missing legacy field ${key}`);
    value = property.initializer;
  }
  const start = value.getStart(source);
  const updated = fields.reduce(omitRequestField, text.slice(start, value.end));
  return text.slice(0, start) + updated + text.slice(value.end);
}

async function ownedRecord(app: NativeApp, file: string): Promise<string> {
  const target = await realpath(file);
  const relative = path.relative(await realpath(app.root), target);
  const entry = await lstat(file);
  expect(relative && !relative.startsWith('..') && !path.isAbsolute(relative)).toBe(true);
  expect(entry.isFile() && !entry.isSymbolicLink() && entry.nlink === 1).toBe(true);
  return target;
}

test.describe('bundled physical GPU binding', () => {
  test.skip(!hasPack, 'Packaged-resource test requires the prepared inference bundle');
  test.use({ scenario: { name: 'gpu-physical-binding', inputs: [photos], gpuAdapters: topology,
    geometry: true, geometryBundled: true, geometryCompute: true,
    gpuAdaptersAfterRestart: [
      { ...twinA, brushIndex: 1, cudaIndex: 0, dawnIndex: 0 },
      { ...twinB, brushIndex: 0, cudaIndex: 1, dawnIndex: 1 },
      { ...integrated, dawnIndex: 2 }, virtual,
    ], barriers: [{ id: 'initial-maps', operation: 'inference:predict', boundary: 'entered', task: 1 }] } });

  test('binds independent engine ordinals to the selected twin and retains its physical card after restart', async ({ app }) => {
    await app.chooseInputs([0], false);
    await expect(app.gpuSelector()).toHaveAttribute('data-device-id', 'qa-rtx-b');
    await app.gpuSelector().click();
    const menu = app.page.getByRole('listbox', { name: '使用显卡', exact: true });
    const options = menu.getByRole('option');
    await expect(options).toHaveCount(3);
    expect(await options.evaluateAll(nodes => nodes.map(node => node.getAttribute('data-device-id')))).toEqual(
      expect.arrayContaining(['qa-rtx-a', 'qa-rtx-b', 'qa-intel']));
    await app.gpuSelector().press('Escape');
    await app.setGeometryAssistance(true); await app.quality('fast'); await app.generate(false);
    const task = await app.reference(); await app.waitHit('initial-maps');
    const admitted = await app.snapshot();
    const checks = admitted.calls.filter(c => c.operation === 'check-probe');
    expect(checks.map(c => proof(c, 'dawnAdapterObserved')?.index)).toEqual([0, 1, 2]);
    expect(checks.map(c => c.outcome)).toEqual(['failed', 'failed', 'success']);
    for (const call of checks) {
      expect(proof(call, 'dawnAdapterObserved')).toMatchObject({ count: 4 });
      expect(call.capabilityRequest.webgpuBinding.pciBusId).toBe('0000:09:00.0');
      expect(call.scope?.taskId).toBeNull();
    }
    expect(proof(checks[0], 'dawnAdapterObserved')).toMatchObject({ adapterPciBusId: '0000:08:00.0' });
    expect(proof(checks[2], 'adapterQualified')).toMatchObject({ adapterPciBusId: '0000:09:00.0', index: 2,
      bindingEvidence: 'processNode', gpuComputeNodes: 1 });
    const features = forTask(admitted, task.taskId, 'feature_extractor');
    expect(features).not.toHaveLength(0);
    for (const call of features) {
      expect(flags(call.args)['--FeatureExtraction.gpu_index']).toBe('0');
      expect(proof(call, 'colmapAdapterObserved')).toMatchObject({ index: 0, adapterPciBusId: '0000:09:00.0' });
    }
    const compute = admitted.calls.filter(c => c.operation === 'check-pair');
    expect(compute).toHaveLength(1);
    expect(compute[0].gpuProof).toEqual([
      expect.objectContaining({ event: 'geometryAdapterObserved', adapterPciBusId: '0000:09:00.0', backend: 'Vulkan' }),
      expect.objectContaining({ event: 'geometryAdapterObserved', adapterPciBusId: '0000:09:00.0', backend: 'Vulkan' }),
    ]);
    const original = forTask(admitted, task.taskId, 'predict');
    expect(original).toHaveLength(1);
    expect(await gpuRequest(original[0])).toMatchObject({ device: { kind: 'webgpu', index: 2 },
      expectedAdapter: 'RTX Fixture Twin', webgpuBinding: { adapterIndex: 2, pciBusId: '0000:09:00.0' } });
    await app.cancelTask(task.taskId); const cancelled = await app.waitTerminal('cancelled', task.taskId);
    const frozen = app.project(cancelled, task.taskId).state;
    await app.stop(); await app.start();
    const resumed = await app.continueTask(task.taskId);
    const done = await app.waitTerminal('completed', task.taskId);
    expect(resumed.runId).not.toBe(task.runId);
    const fresh = forTask(done, task.taskId).filter(c => c.scope?.runId === resumed.runId);
    expect(fresh.filter(c => c.engine === 'colmap')).toHaveLength(0);
    const maps = fresh.filter(c => c.operation === 'predict');
    expect(maps).toHaveLength(1);
    expect(await gpuRequest(maps[0])).toMatchObject({ device: { kind: 'webgpu', index: 2 },
      expectedAdapter: 'RTX Fixture Twin', webgpuBinding: { adapterIndex: 1, pciBusId: '0000:09:00.0' } });
    expect(proof(maps[0], 'backendVerified')).toMatchObject({ provider: 'WebGPU', index: 1,
      adapterPciBusId: '0000:09:00.0', bindingEvidence: 'processNode', gpuComputeNodes: 1 });
    const train = fresh.filter(c => c.operation === 'train');
    expect(train).toHaveLength(1);
    expectBrush(train[0], 'DiscreteGpu(0)', '0000:09:00.0');
    const final = app.project(done, task.taskId).state;
    expect(final.generationPolicy).toEqual(frozen.generationPolicy);
    expect(final.resolvedHardware.selection.localDeviceId).toBe('qa-rtx-b');
    expect(final.brushTraining.geometry.device).toEqual(frozen.brushTraining.geometry.device);
    expect(final.brushTraining.geometry.effective).toEqual(frozen.brushTraining.geometry.effective);
  });
});

test.describe('bundled CPU recovery deadline', () => {
  test.skip(!hasPack, 'Packaged-resource test requires the prepared inference bundle');
  test.use({ scenario: { name: 'gpu-preflight-cpu-deadline', inputs: [photos], geometry: true,
    geometryBundled: true, geometryCompute: true, startupWhileChecking: true,
    gpuAdapters: [{ ...twinB, brushIndex: 0, dawnIndex: 0 }], faults: [
      { operation: 'inference:check-probe', occurrence: 1, outcome: 'success', gate: 'candidate-times-out' },
      { operation: 'inference:check-predict', occurrence: 1, outcome: 'success', cpuPreflightMs: 9000 },
    ] } });

  test('keeps CPU preflight alive beyond ten seconds and uses it for the admitted task', async ({ app }) => {
    await app.chooseInputs([0], false);
    await expect.poll(async () => (await app.snapshot()).calls
      .find(call => call.operation === 'check-predict')?.outcome).toBe('running');
    await expect(assist(app)).toBeDisabled();
    await expect(assist(app)).toHaveAttribute('aria-checked', 'false');
    await expect(assist(app)).toBeEnabled({ timeout: 20_000 });
    await expect(assist(app)).toHaveAttribute('aria-checked', 'false');
    await expect(hardware(app)).toContainText('仅可使用 CPU，计算速度较慢');

    const before = await app.snapshot();
    const preflight = before.calls.filter(call => call.operation.startsWith('check-'));
    const candidates = preflight.filter(call => call.operation === 'check-probe');
    expect(candidates.map(call => call.capabilityRequest.webgpuBinding.adapterIndex)).toEqual([0, 1]);
    expect(candidates.map(call => call.outcome)).toEqual(['cancelled', 'failed']);
    expect(before.pending).not.toContain('candidate-times-out');
    const inference = preflight.filter(call => call.operation === 'check-predict');
    expect(inference).toHaveLength(1);
    expect(inference[0]).toMatchObject({ outcome: 'success', capabilityRequest: { device: { kind: 'cpu' } } });
    const elapsed = inference[0].finishedAtMs! - candidates[0].startedAtMs!;
    expect(elapsed, 'Time from the first probe to successful CPU preflight').toBeGreaterThan(10_000);
    expect(elapsed).toBeLessThan(20_000);
    expect(preflight.filter(call => call.operation === 'check-pair')).toHaveLength(0);
    expect(preflight.every(call => call.scope?.taskId === null && call.scope?.runId === null)).toBe(true);
    expect(before.tasks).toHaveLength(0);
    expect(before.calls.filter(call => call.operation === 'predict' || call.operation === 'train')).toHaveLength(0);

    await app.setGeometryAssistance(true); await app.quality('fast'); await app.generate(false);
    const ref = await app.reference(); const done = await app.waitTerminal('completed', ref.taskId);
    expect(done.calls.filter(call => call.operation.startsWith('check-'))).toEqual(preflight);
    const predict = forTask(done, ref.taskId, 'predict');
    expect(predict).toHaveLength(1);
    expect(await gpuRequest(predict[0])).toMatchObject({ device: { kind: 'cpu' } });
    expect(forTask(done, ref.taskId, 'probe')).toHaveLength(0);
    expect(forTask(done, ref.taskId).filter(call => call.engine === 'geometry')).toHaveLength(0);
    const train = forTask(done, ref.taskId, 'train');
    expect(train).toHaveLength(1);
    expectBrush(train[0], 'DiscreteGpu(0)', '0000:09:00.0');
    expect(flags(train[0].args)).toMatchObject({ '--geometry-supervision': 'on', '--geometry-free-space': 'true' });
    const project = app.project(done, ref.taskId);
    const saved = project.state;
    expect(saved.generationPolicy.geometryAssistanceEnabled).toBe(true);
    expect(saved.brushTraining.geometry).toMatchObject({ device: { kind: 'cpu' }, computeBackend: 'cpu',
      effective: { orientation: true, freeSpace: true, depthDistortion: true } });
    const prepared = saved.brushTraining.geometry.prepared;
    const components = (relative: string) => relative.split(/[\\/]/);
    const datasetParts = components(prepared.datasetRelative);
    const dataset = path.join(project.path, ...datasetParts);
    const images = await readdir(path.join(dataset, 'images'), { withFileTypes: true });
    expect(images).toHaveLength(photos.count);
    expect(images.every(image => image.isFile())).toBe(true);
    const expectedNames = images.map(image => path.parse(image.name).name + '.png').sort();
    const freeSpaceParts = [...datasetParts, 'free-space'];
    const freeSpace = path.join(project.path, ...freeSpaceParts);
    const recorded = Object.entries(prepared.files as Record<string, string>)
      .filter(([relative]) => components(relative).includes('free-space'))
      .map(([relative, digest]) => [components(relative).join('/'), digest] as const);
    expect(recorded.map(([relative]) => relative).sort()).toEqual(expectedNames.map(name => [...freeSpaceParts, name].join('/')));
    expect((await readdir(freeSpace)).sort()).toEqual(expectedNames);
    const hashes = new Map(recorded);
    for (const name of expectedNames) {
      const png = await readFile(path.join(freeSpace, name));
      expect(png.subarray(0, 8).toString('hex')).toBe('89504e470d0a1a0a');
      expect(createHash('sha256').update(png).digest('hex')).toBe(hashes.get([...freeSpaceParts, name].join('/')));
    }
  });
});

test.describe('physical adapter removed while interrupted', () => {
  test.use({ scenario: { name: 'gpu-replaced', inputs: [photos], gpuAdapters: topology,
    gpuAdaptersAfterRestart: [twinA, { ...twinB, id: 'qa-rtx-replacement', pciBusId: '0000:0a:00.0' }, integrated, virtual],
    barriers: [{ id: 'original-sfm', operation: 'colmap:feature_extractor', boundary: 'entered', task: 1 }] } });
  test('refuses a same-model replacement at the saved ordinals', async ({ app }) => {
    await app.chooseInputs(); await app.generate(); const ref = await app.reference();
    await app.waitHit('original-sfm'); await app.cancelTask(ref.taskId);
    const cancelled = await app.waitTerminal('cancelled', ref.taskId);
    const hardwareBefore = app.project(cancelled, ref.taskId).state.resolvedHardware;
    expect(hardwareBefore.selection.localDeviceId).toBe('qa-rtx-b');
    const callsBefore = forTask(cancelled, ref.taskId).filter(c => c.engine !== 'publication');
    const liveAtStop = callsBefore.filter(c => c.outcome === 'running');
    expect(liveAtStop).toHaveLength(1);
    expect(liveAtStop[0]).toMatchObject({ operation: 'feature_extractor', scope: { runId: ref.runId } });
    await app.stop(); await app.start();
    const restarted = await app.snapshot();
    const callsBeforeContinue = forTask(restarted, ref.taskId).filter(c => c.engine !== 'publication');
    expect(callsBeforeContinue).toEqual(callsBefore.map(c => c.sequence === liveAtStop[0].sequence
      ? { ...c, outcome: 'interrupted' } : c));
    expect(app.project(restarted, ref.taskId).state.resolvedHardware).toEqual(hardwareBefore);
    await app.continueTask(ref.taskId);
    const refused = await app.waitTerminal('failed', ref.taskId);
    expect(app.task(refused, ref.taskId).result).toBeNull();
    expect(JSON.stringify(app.task(refused, ref.taskId).error)).toMatch(/GPU_SELECTION_UNAVAILABLE|所选显卡不可用/);
    expect(forTask(refused, ref.taskId).filter(c => c.engine !== 'publication')).toEqual(callsBeforeContinue);
    expect(app.project(refused, ref.taskId).state.resolvedHardware).toEqual(hardwareBefore);
    expect(app.project(refused, ref.taskId).state.resolvedHardware.selection.localDeviceId).toBe('qa-rtx-b');
  });
});

test.describe('historical work order without a saved GPU', () => {
  test.use({ scenario: { name: 'gpu-first-legacy-selection', inputs: [photos], gpuAdapters: topology,
    barriers: [{ id: 'prepared-before-sfm', operation: 'prepared', boundary: 'checkpoint', task: 1 }] } });

  test('binds a legacy unbound project to the non-recommended GPU chosen on continuation', async ({ app }) => {
    const draft = app.page.locator('.project-row[data-draft-id][aria-pressed="true"]');
    const id = (await draft.getAttribute('data-draft-id'))!;
    const { inputs } = await app.snapshot();
    // In the 0.9.1 single-path GUI entry point, omitting gpuSelection used
    // automatic acceleration and saved neither GPU field (de28d4e).
    const initial = await app.page.evaluate(async ({ id, input, root, selection }) => {
      const invoke = (window as any).__TAURI_INTERNALS__.invoke;
      await invoke('set_gpu_settings', { hardware: { defaultGpu: selection, askOnMultipleGpus: false } });
      const task = await invoke('create_gui_task', { path: input, quality: 'fast', projectsRoot: root, workspaceTaskId: id,
        generationPolicy: { version: 9, autoRetryEnabled: true, geometryAssistanceEnabled: false } });
      return invoke('start_gui_task', { taskId: task.task_id });
    }, { id, input: inputs[0], root: path.join(app.root, 'projects'), selection: {
      localDeviceId: 'qa-rtx-b', deviceKind: 'discreteGpu', selectionConfidence: 'pciIdentity',
    } });
    app.taskId = id;
    const hit = await app.waitHit('prepared-before-sfm');
    expect(hit.scope).toMatchObject({ taskId: id, runId: initial.run_id });
    await app.cancelTask(id);
    const stopped = await app.waitTerminal('cancelled', id);
    const task = app.task(stopped, id);
    const project = app.project(stopped, id);
    expect(task.project_id).toBe(project.metadata.id);
    expect(task.request_parameters.gpuSelection).toBeNull();
    expect(task.runs).toHaveLength(1);
    expect(project.state).toMatchObject({ inputs: { prepared: true }, featuresComplete: false, matchingComplete: false, reconstructionComplete: false,
      resolvedHardware: { selection: { localDeviceId: 'qa-rtx-b' } } });
    expect(forTask(stopped, id, 'train')).toHaveLength(0);
    expect(forTask(stopped, id, 'feature_extractor')).toHaveLength(0);
    await app.stop();

    const stateFile = await ownedRecord(app, path.join(project.path, 'state.json'));
    const taskFile = await ownedRecord(app, path.join(app.root, 'app-data/tasks.json'));
    const state = await readFile(stateFile, 'utf8');
    const registry = await readFile(taskFile, 'utf8');
    const oldState = omitGpuFields(state, [], ['gpuSelection', 'resolvedHardware']);
    const oldRegistry = omitGpuFields(omitGpuFields(registry, ['tasks', id], ['gpu_selection', 'resolved_hardware']),
      ['tasks', id, 'runs', 0], ['resolved_hardware']);
    expect(JSON.parse(oldRegistry).tasks[id].request_parameters).toEqual(task.request_parameters);
    expect(JSON.parse(oldRegistry).tasks[id].creation_intent).toEqual(task.creation_intent);
    expect(JSON.parse(oldState).creation).toEqual(project.state.creation);
    await writeFile(stateFile, oldState); await writeFile(taskFile, oldRegistry);

    await app.start(); await app.selectTask(id);
    const restored = await app.snapshot();
    expect(app.task(restored, id).gpu_selection).toBeUndefined();
    expect(app.task(restored, id).resolved_hardware).toBeUndefined();
    expect(app.project(restored, id).state.gpuSelection).toBeUndefined();
    expect(app.project(restored, id).state.resolvedHardware).toBeUndefined();
    await expect(app.gpuSelector()).toHaveAttribute('data-device-id', 'qa-rtx-b');
    await app.selectGpu('qa-rtx-a');
    const continued = await app.continueTask(id);
    expect(continued.runId).not.toBe(initial.run_id);
    const done = await app.waitTerminal('completed', id);
    const calls = forTask(done, id).filter(call => call.scope?.runId === continued.runId);
    const features = calls.filter(call => call.operation === 'feature_extractor');
    expect(features.length).toBeGreaterThan(0);
    for (const call of features) {
      expect(flags(call.args)['--FeatureExtraction.gpu_index']).toBe('1');
      expect(proof(call, 'colmapAdapterObserved')).toMatchObject({ index: 1, adapterPciBusId: '0000:08:00.0' });
    }
    const training = calls.filter(call => call.operation === 'train');
    expect(training).toHaveLength(1);
    expectBrush(training[0], 'DiscreteGpu(0)', '0000:08:00.0');
    const choice = { localDeviceId: 'qa-rtx-a', deviceKind: 'discreteGpu', selectionConfidence: 'pciIdentity' };
    const persisted = JSON.parse(await readFile(taskFile, 'utf8')).tasks[id];
    expect(app.task(done, id).gpu_selection).toEqual(choice);
    expect(persisted.gpu_selection).toEqual(choice);
    expect(persisted.resolved_hardware).toMatchObject({ selection: choice, colmapGpuIndex: 1, brushDevice: 'DiscreteGpu(0)' });
    expect(persisted.creation_intent).toEqual(task.creation_intent);
    expect(JSON.parse(await readFile(stateFile, 'utf8'))).toMatchObject({ gpuSelection: choice,
      resolvedHardware: { selection: choice, colmapGpuIndex: 1, brushDevice: 'DiscreteGpu(0)' } });
  });
});

test.describe('preflight switch and explicit refresh', () => {
  test.use({ scenario: { name: 'gpu-preflight-switch', inputs: [photos], gpuAdapters: topology,
    geometry: true, startupWhileChecking: true, faults: [
      { operation: 'inference:check-predict', occurrence: 1, outcome: 'success', gate: 'initial-check' },
      { operation: 'inference:check-predict', occurrence: 2, outcome: 'crash' },
    ] } });
  test('cancels an old card check and refreshes only the newly selected card', async ({ app }) => {
    await app.chooseInputs([0], false);
    await expect.poll(async () => (await app.snapshot()).pending).toContain('initial-check');
    await expect(app.gpuSelector()).toHaveAttribute('data-device-id', 'qa-rtx-b');
    await app.selectGpu('qa-intel');
    await expect(hardware(app)).toContainText('深度与法线辅助不可用');
    await expect(assist(app)).toBeDisabled();
    const rejected = await app.snapshot();
    expect(rejected.pending).not.toContain('initial-check');
    expect(rejected.calls.filter(c => c.operation === 'check-predict').map(c => c.outcome)).toEqual(['cancelled', 'failed']);
    await hardware(app).getByRole('button', { name: '重新检测', exact: true }).click();
    await expect(assist(app)).toBeEnabled();
    await expect(app.gpuSelector()).toHaveAttribute('data-device-id', 'qa-intel');
    expect((await app.snapshot()).calls.filter(c => c.operation === 'check-predict').map(c => c.outcome)).toEqual(
      ['cancelled', 'failed', 'success']);
    await app.setGeometryAssistance(true); await app.quality('fast'); await app.generate(false);
    const done = await app.waitTerminal();
    const train = forTask(done, app.taskId, 'train');
    expect(train).toHaveLength(1);
    expectBrush(train[0], 'IntegratedGpu(0)', '0000:00:02.0');
    expect(app.project(done).state.resolvedHardware.colmapBackend).toBe('cpu');
  });
});

test.describe('automatic queue with per-draft GPU choices', () => {
  test.use({ scenario: { name: 'gpu-auto-queue', inputs: [photos, { ...photos, name: 'queued-photos' }],
    gpuAdapters: topology, geometry: true, geometryCompute: true,
    faults: [{ operation: 'inference:check-predict', occurrence: 3, outcome: 'success', gate: 'queued-refresh' }],
    barriers: [{ id: 'first-brush', operation: 'brush:train', boundary: 'entered', task: 1 }] } });
  test('keeps the queued cards and requested assistance independent', async ({ app }) => {
    const draft = app.page.locator('.project-row[data-draft-id][aria-pressed="true"]');
    await app.chooseInputs([0], false); await app.quality('fast');
    const first = (await draft.getAttribute('data-draft-id'))!;
    await app.page.locator('.new-task-group .group-add-action').click();
    await app.chooseInputs([1], false); await app.selectGpu('qa-rtx-a'); await app.quality('fast');
    await app.setGeometryAssistance(true);
    const second = (await draft.getAttribute('data-draft-id'))!;
    expect(second).not.toBe(first);
    expect((await app.snapshot()).calls.filter(c => c.operation === 'check-predict').map(c => c.outcome)).toEqual(['success', 'success']);
    await hardware(app).getByRole('button', { name: '重新检测', exact: true }).click();
    await expect.poll(async () => (await app.snapshot()).pending).toContain('queued-refresh');
    await app.page.getByRole('switch', { name: '自动执行下一个任务', exact: true }).click();
    await app.selectTask(first); await app.generate(false);
    const started = await app.waitHit('first-brush');
    expect(started.scope.taskId).toBe(first);
    const predecessor = await app.snapshot();
    expect(predecessor.pending).not.toContain('queued-refresh');
    expect(predecessor.calls.filter(c => c.operation === 'check-predict').map(c => c.outcome)).toEqual(['success', 'success', 'cancelled']);
    expect(forTask(predecessor, second)).toHaveLength(0);
    await app.releaseHit(started);
    await app.waitTerminal('completed', first);
    const done = await app.waitTerminal('completed', second);
    const firstTrain = forTask(done, first, 'train'), secondTrain = forTask(done, second, 'train');
    expect(firstTrain).toHaveLength(1); expect(secondTrain).toHaveLength(1);
    expectBrush(firstTrain[0], 'DiscreteGpu(1)', '0000:09:00.0');
    expectBrush(secondTrain[0], 'DiscreteGpu(0)', '0000:08:00.0');
    const admitted = done.calls.filter(c => c.operation === 'check-predict' && c.sequence > firstTrain[0].sequence
      && c.sequence < secondTrain[0].sequence);
    expect(admitted).toHaveLength(1);
    expect(admitted[0]).toMatchObject({ outcome: 'success', capabilityRequest: { device: { kind: 'cpu' } } });
    expect(flags(firstTrain[0].args)['--geometry-supervision']).toBe('off');
    expect(flags(secondTrain[0].args)['--geometry-supervision']).toBe('on');
    expect(app.project(done, second).state.generationPolicy.geometryAssistanceEnabled).toBe(true);
    expect(app.project(done, second).state.brushTraining.geometry.device.kind).toBe('cpu');
    for (const call of forTask(done, second).filter(c => c.engine === 'geometry')) {
      expect(proof(call, 'geometryAdapterObserved')).toMatchObject({ adapterPciBusId: '0000:08:00.0' });
    }
  });
});
