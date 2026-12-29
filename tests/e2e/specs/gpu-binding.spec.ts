import { createHash } from 'node:crypto';
import { existsSync } from 'node:fs';
import { lstat, readFile, readdir, realpath, writeFile } from 'node:fs/promises';
import path from 'node:path';
import ts from 'typescript';
import { test, expect, brushRecheck, expectBrushHelp, expectCapabilitySequence, type Call, type GpuFixture, type NativeApp, type Scenario, type Snapshot } from '../fixtures/native';
import { flags } from '../expected/recipes';
import { omitRequestField } from '../fixtures/checkpoint';
import { connectNativeMcp } from '../fixtures/mcp';
import { expectTaskConfiguration } from './desktop-projects';

const photos = { name: 'gpu-photos', kind: 'images' as const, count: 30, width: 128, height: 96 };
const twinA: GpuFixture = { id: 'qa-rtx-a', name: 'RTX Fixture Twin', vendorId: 0x10de, deviceId: 0x2489,
  pciBusId: '0000:08:00.0', luid: 0x106001, kind: 'discreteGpu', brushIndex: 0, cudaIndex: 1, dawnIndex: 0,
  preferredDawnIndex: 0, probeFailure: 'dxc' };
const twinB: GpuFixture = { id: 'qa-rtx-b', name: 'RTX Fixture Twin', vendorId: 0x10de, deviceId: 0x2489,
  pciBusId: '0000:09:00.0', luid: 0x106002, kind: 'discreteGpu', brushIndex: 1, cudaIndex: 0, dawnIndex: 2,
  preferredDawnIndex: 0, recommended: true };
const integrated: GpuFixture = { id: 'qa-intel', name: 'Intel Fixture', vendorId: 0x8086, deviceId: 0x4680,
  pciBusId: '0000:00:02.0', luid: 0x106003, kind: 'integratedGpu', brushIndex: 0, dawnIndex: 1, preferredDawnIndex: 1 };
const virtual: GpuFixture = { id: 'qa-virtual', name: 'Virtual Fixture', vendorId: 0x1414, deviceId: 0x008c, dawnIndex: 3 };
const topology = [twinA, twinB, integrated, virtual];
const singleGpu: GpuFixture = { ...twinB, id: 'qa-rtx-single', name: 'RTX Fixture Single', brushIndex: 0, dawnIndex: 0 };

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
    faults: [{ operation: 'inference:check-probe', occurrence: 3, outcome: 'success', gpuProbeMs: 2_400 }],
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
    expect(checks[2].finishedAtMs! - checks[2].startedAtMs!).toBeGreaterThan(1_800);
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

test.describe('bundled single physical GPU', () => {
  test.skip(!hasPack, 'Packaged-resource test requires the prepared inference bundle');
  test.use({ scenario: { name: 'gpu-preflight-single', inputs: [photos], geometry: true,
    geometryBundled: true, geometryCompute: true, gpuAdapters: [singleGpu] } });

  test('qualifies the sole physically verified GPU with one model request and reuses that proof', async ({ app }) => {
    await app.chooseInputs([0], false);
    await expect(app.gpuSelector()).toHaveAttribute('data-device-id', 'qa-rtx-single');
    await expect(hardware(app)).toContainText('深度与法线辅助可用');
    const before = await app.snapshot();
    const inference = before.calls.filter(call => call.engine === 'inference');
    expect(inference.map(call => [call.operation, call.outcome])).toEqual([['check-predict', 'success']]);
    const check = inference[0];
    expect(check.args[0]).toBe('--request');
    expect(check.scope).toMatchObject({ taskId: null, runId: null });
    expect(check.capabilityRequest).toMatchObject({ device: { kind: 'webgpu', index: 0 },
      expectedAdapter: 'RTX Fixture Single', webgpuBinding: { adapterIndex: 0, pciBusId: '0000:09:00.0', vendorId: 4318, deviceId: 9353 } });
    expect(proof(check, 'backendVerified')).toMatchObject({ provider: 'WebGPU', index: 0,
      adapter: 'RTX Fixture Single', adapterPciBusId: '0000:09:00.0', bindingEvidence: 'processNode', gpuComputeNodes: 1 });
    const compute = before.calls.filter(call => call.operation === 'check-pair');
    expect(compute).toHaveLength(1);
    expect(compute[0].gpuProof?.map(item => item.adapterPciBusId)).toEqual(['0000:09:00.0', '0000:09:00.0']);
    expectCapabilitySequence(before, ['success']);

    await app.setGeometryAssistance(true); await app.quality('fast'); await app.generate(false);
    const done = await app.waitTerminal();
    const calls = done.calls.filter(call => call.engine === 'inference');
    expect(calls.map(call => [call.operation, call.outcome])).toEqual([['check-predict', 'success'], ['predict', 'success']]);
    const maps = forTask(done, app.taskId, 'predict');
    expect(maps).toHaveLength(1);
    expect(await gpuRequest(maps[0])).toMatchObject({ device: check.capabilityRequest.device,
      webgpuBinding: check.capabilityRequest.webgpuBinding });
    expect(proof(maps[0], 'backendVerified')).toMatchObject({ adapterPciBusId: '0000:09:00.0', index: 0 });
    const train = forTask(done, app.taskId, 'train');
    expect(train).toHaveLength(1);
    expectBrush(train[0], 'DiscreteGpu(0)', '0000:09:00.0');
    expect(flags(train[0].args)['--geometry-supervision']).toBe('on');
    expect(app.project(done).state.brushTraining.geometry).toMatchObject({ device: { kind: 'webgpu', index: 0 }, computeBackend: 'webgpu' });
    expect(done.calls.filter(call => call.operation === 'check-pair')).toEqual(compute);
    expect(done.brushChangeIdentityAvailable).toBe(before.brushChangeIdentityAvailable);
    expect(done.calls.slice(0, before.calls.length)).toEqual(before.calls);
    const execution = done.calls.slice(before.calls.length).filter(c => c.engine === 'brush' || c.engine === 'inference');
    expect(execution.map(c => `${c.engine}:${c.operation}`)).toEqual([...brushRecheck(before), 'inference:predict', 'brush:train']);
    for (const call of execution) {
      expect(call.scope).toMatchObject({ taskId: app.taskId, runId: app.task(done).run_id });
      if (call.operation === 'help') expectBrushHelp(call);
    }
  });
});

test.describe('bundled CPU recovery after an unconfirmed adapter', () => {
  test.skip(!hasPack, 'Packaged-resource test requires the prepared inference bundle');
  test.use({ scenario: { name: 'gpu-preflight-cpu-recovery', inputs: [photos], geometry: true,
    geometryBundled: true, geometryCompute: true, startupWhileChecking: true,
    gpuAdapters: [{ ...singleGpu, dawnPciBusId: '0000:0a:00.0' }], faults: [
      { operation: 'inference:check-predict', occurrence: 2, outcome: 'success', cpuPreflightMs: 22_000 },
      { operation: 'geometry:check-pair', occurrence: 1, outcome: 'geometry_incompatible' },
    ] } });

  test('rejects the wrong physical GPU and admits a CPU preflight taking more than twenty seconds', async ({ app }, info) => {
    await app.chooseInputs([0], false);
    await expect.poll(async () => (await app.snapshot()).calls
      .find(call => call.operation === 'check-predict' && call.capabilityRequest.device.kind === 'cpu')?.outcome).toBe('running');
    await expect(hardware(app)).toContainText('正在检测辅助能力');
    await expect(assist(app)).toBeDisabled();
    await expect(assist(app)).toHaveAttribute('aria-checked', 'false');
    await expect(assist(app)).toBeEnabled({ timeout: 37_000 });
    await expect(assist(app)).toHaveAttribute('aria-checked', 'false');
    await expect(hardware(app)).toContainText('辅助计算将使用 CPU');

    const before = await app.snapshot();
    const preflight = before.calls.filter(call => call.operation.startsWith('check-'));
    const candidates = preflight.filter(call => call.operation === 'check-probe');
    expect(candidates.map(call => call.capabilityRequest.webgpuBinding)).toEqual([
      expect.objectContaining({ adapterIndex: 0, pciBusId: '0000:09:00.0' }),
    ]);
    expect(candidates.map(call => [call.outcome, call.exitCode])).toEqual([['failed', 78]]);
    expect(proof(candidates[0], 'adapterQualified')).toBeUndefined();
    const inference = preflight.filter(call => call.operation === 'check-predict');
    expect(inference.map(call => [call.capabilityRequest.device.kind, call.outcome])).toEqual([['webgpu', 'failed'], ['cpu', 'success']]);
    expect(inference[0].sequence).toBeLessThan(candidates[0].sequence);
    expect(inference[0]).toMatchObject({ exitCode: 78,
      capabilityRequest: { webgpuBinding: { adapterIndex: 0, pciBusId: '0000:09:00.0' } },
      webgpuIncompatible: { event: 'webgpuIncompatible', reason: 'adapter_unconfirmed' } });
    expect(proof(inference[0], 'dawnAdapterObserved')).toMatchObject({ index: 0, count: 1, adapterPciBusId: '0000:0a:00.0' });
    expect(proof(inference[0], 'backendVerified')).toBeUndefined();
    expect(inference[1].finishedAtMs! - inference[1].startedAtMs!).toBeGreaterThan(20_000);
    expect(preflight.filter(call => call.operation === 'check-pair').map(call => call.outcome)).toEqual(['failed']);
    expect(preflight.every(call => call.scope?.taskId === null && call.scope?.runId === null)).toBe(true);
    expect(before.tasks).toHaveLength(0);
    expect(before.calls.filter(call => call.operation === 'predict' || call.operation === 'train')).toHaveLength(0);

    const logFile = path.join(app.root, 'app-data', 'logs', 'geometry-probe-latest.log');
    await expect.poll(async () => await readFile(logFile, 'utf8').catch(() => ''))
      .toMatch(/stage=full result=[a-z_-]+ elapsed_ms=\d+\r?\n/);
    const log = await readFile(await ownedRecord(app, logFile), 'utf8');
    const timings = log.trimEnd().split(/\r?\n/).map(line => {
      const timing = /^\d{4}-\d{2}-\d{2}T[\d:.+Z-]+ stage=([a-z_-]+) result=([a-z_-]+) elapsed_ms=(\d+)$/.exec(line);
      expect(timing, 'Diagnostic lines contain only timestamp, phase, result and duration').not.toBeNull();
      return { stage: timing![1], result: timing![2], elapsedMs: Number(timing![3]) };
    });
    expect(timings.map(item => item.stage)).toEqual(expect.arrayContaining(['core', 'resources', 'inference', 'geometry', 'full']));
    expect(timings.find(item => item.stage === 'inference' && item.result === 'verified')?.elapsedMs).toBeGreaterThan(20_000);
    await info.attach('geometry-probe-timings', { body: log, contentType: 'text/plain' });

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
    gpuAdaptersAfterRestart: [twinA, { ...twinB, id: 'qa-rtx-replacement', pciBusId: '0000:0a:00.0', luid: 0x106004 }, integrated, virtual],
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
  const scenario: Scenario = { name: 'gpu-first-legacy-selection', inputs: [photos], gpuAdapters: topology,
    barriers: [{ id: 'prepared-before-sfm', operation: 'prepared', boundary: 'checkpoint', task: 1 }] };
  test.use({ scenario });
  const choice = { localDeviceId: twinA.id, deviceKind: 'discreteGpu', selectionConfidence: 'pciIdentity' };

  async function restoreUnboundProject(app: NativeApp, secondRunBarrier?: string) {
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
    let task = app.task(stopped, id);
    const project = app.project(stopped, id);
    expect(task.project_id).toBe(project.metadata.id);
    expect(task.request_parameters.gpuSelection).toBeNull();
    expect(task.runs).toHaveLength(1);
    expect(project.state).toMatchObject({ inputs: { prepared: true }, featuresComplete: false, matchingComplete: false, reconstructionComplete: false,
      resolvedHardware: { selection: { localDeviceId: 'qa-rtx-b' } } });
    expect(forTask(stopped, id, 'train')).toHaveLength(0);
    expect(forTask(stopped, id, 'feature_extractor')).toHaveLength(0);
    if (secondRunBarrier) {
      const next = await app.continueTask(id);
      const hit = await app.waitHit(secondRunBarrier);
      expect(next.runId).not.toBe(initial.run_id);
      expect(hit.scope).toMatchObject({ taskId: id, runId: next.runId });
      await app.cancelTask(id);
      const secondStop = await app.waitTerminal('cancelled', id);
      task = app.task(secondStop, id);
      expect(task.run_id).toBe(next.runId);
      expect(task.runs.map((run: { run_id: string }) => run.run_id)).toEqual([initial.run_id, next.runId]);
      expect(forTask(secondStop, id, 'train')).toHaveLength(0);
    }
    await app.stop();

    const stateFile = await ownedRecord(app, path.join(project.path, 'state.json'));
    const taskFile = await ownedRecord(app, path.join(app.root, 'app-data/tasks.json'));
    const state = await readFile(stateFile, 'utf8');
    const registry = await readFile(taskFile, 'utf8');
    const oldState = omitGpuFields(state, [], ['gpuSelection', 'resolvedHardware']);
    let oldRegistry = omitGpuFields(registry, ['tasks', id], ['gpu_selection', 'resolved_hardware']);
    for (let index = 0; index < task.runs.length; index += 1) {
      oldRegistry = omitGpuFields(oldRegistry, ['tasks', id, 'runs', index], ['resolved_hardware']);
    }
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
    const config = await expectTaskConfiguration(app, id, photos.name, 'fast');
    const selector = config.getByRole('combobox', { name: '使用显卡', exact: true });
    await expect(selector).toBeEnabled();
    await expect(selector).toHaveAttribute('data-device-id', 'qa-rtx-b');
    return { id, firstRunId: initial.run_id as string, task, stateFile, taskFile };
  }

  async function expectCompletedBinding(app: NativeApp, legacy: Awaited<ReturnType<typeof restoreUnboundProject>>, runId: string) {
    const { id, task, stateFile, taskFile } = legacy;
    const done = await app.waitTerminal('completed', id);
    const calls = forTask(done, id).filter(call => call.scope?.runId === runId);
    const features = calls.filter(call => call.operation === 'feature_extractor');
    expect(features.length).toBeGreaterThan(0);
    for (const call of features) {
      expect(flags(call.args)['--FeatureExtraction.gpu_index']).toBe('1');
      expect(proof(call, 'colmapAdapterObserved')).toMatchObject({ index: 1, adapterPciBusId: '0000:08:00.0' });
    }
    const training = calls.filter(call => call.operation === 'train');
    expect(training).toHaveLength(1);
    expectBrush(training[0], 'DiscreteGpu(0)', '0000:08:00.0');
    const persisted = JSON.parse(await readFile(taskFile, 'utf8')).tasks[id];
    expect(app.task(done, id).gpu_selection).toEqual(choice);
    expect(persisted.gpu_selection).toEqual(choice);
    expect(persisted.resolved_hardware).toMatchObject({ selection: choice, colmapGpuIndex: 1, brushDevice: 'DiscreteGpu(0)' });
    expect(persisted.creation_intent).toEqual(task.creation_intent);
    expect(JSON.parse(await readFile(stateFile, 'utf8'))).toMatchObject({ gpuSelection: choice,
      resolvedHardware: { selection: choice, colmapGpuIndex: 1, brushDevice: 'DiscreteGpu(0)' } });
    return done;
  }

  test('binds a legacy unbound project to the non-recommended GPU chosen on continuation', async ({ app }) => {
    const legacy = await restoreUnboundProject(app);
    await app.selectGpu('qa-rtx-a');
    const continued = await app.continueTask(legacy.id);
    expect(continued.runId).not.toBe(legacy.firstRunId);
    await expectCompletedBinding(app, legacy, continued.runId);
  });

  test.describe('native MCP continuation', () => {
    const secondRunBarrier = 'second-run-before-sfm-write';
    test.use({ scenario: { ...scenario, name: 'gpu-first-legacy-mcp-selection', barriers: [
      ...(scenario.barriers ?? []),
      { id: secondRunBarrier, operation: 'colmap:feature_extractor', boundary: 'entered', task: 1 },
    ] } });

    test('rejects a stale MCP GPU resume without writes and binds a legacy task exactly once', async ({ app }) => {
      const legacy = await restoreUnboundProject(app, secondRunBarrier);
      const { id, firstRunId, task, stateFile, taskFile } = legacy;
      const client = await connectNativeMcp(app);
      const before = await app.snapshot();
      const beforeTask = app.task(before, id);
      const readRecords = () => Promise.all([taskFile, stateFile].map(async file => ({
        text: await readFile(file, 'utf8'), mtime: (await lstat(file)).mtimeMs,
      })));
      const originalRecords = await readRecords();
      expect(beforeTask.run_id).not.toBe(firstRunId);
      expect(JSON.parse(originalRecords[0].text).tasks[id].gpu_selection).toBeUndefined();
      expect(JSON.parse(originalRecords[1].text).gpuSelection).toBeUndefined();

      await expect(client.call('resume_task', {
        task_id: id, expected_run_id: firstRunId, gpu_selection: choice,
      })).rejects.toThrow(/^MCP tool rejected request: .*"code":"STALE_RUN_ID"/);
      const refused = await app.snapshot();
      expect(app.task(refused, id)).toEqual(beforeTask);
      expect(forTask(refused, id)).toEqual(forTask(before, id));
      expect(await readRecords()).toEqual(originalRecords);

      const resumed = await client.call('resume_task', {
        task_id: id, expected_run_id: beforeTask.run_id, gpu_selection: choice,
      });
      expect(resumed).toMatchObject({ accepted: true, task_id: id, run_id: expect.any(String) });
      expect(resumed.run_id).not.toBe(beforeTask.run_id);
      expect(resumed.run_id).not.toBe(firstRunId);
      const done = await expectCompletedBinding(app, legacy, resumed.run_id);
      const completed = app.task(done, id);
      const persistedRecords = await readRecords();
      const saved = JSON.parse(persistedRecords[0].text).tasks[id];
      expect(saved.request_parameters).toEqual(task.request_parameters);
      expect(saved.runs.map((run: { run_id: string }) => run.run_id)).toEqual([firstRunId, beforeTask.run_id, resumed.run_id]);
      expect(forTask(done, id, 'train')).toHaveLength(1);

      const duplicate = await client.call('start_task', { task_id: id, gpu_selection: choice });
      expect(duplicate).toMatchObject({ accepted: false, task_id: id, run_id: resumed.run_id, status: 'completed', revision: completed.revision });
      const after = await app.snapshot();
      expect(app.task(after, id)).toEqual(completed);
      expect(forTask(after, id)).toEqual(forTask(done, id));
      expect(await readRecords()).toEqual(persistedRecords);
    });
  });
});

test.describe('preflight switch and explicit refresh', () => {
  test.use({ scenario: { name: 'gpu-preflight-switch', inputs: [photos], gpuAdapters: topology,
    geometry: true, geometryCompute: true, startupWhileChecking: true, faults: [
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
    expectCapabilitySequence(rejected, ['cancelled', 'failed']);
    await hardware(app).getByRole('button', { name: '重新检测', exact: true }).click();
    await expect(assist(app)).toBeEnabled();
    await expect(app.gpuSelector()).toHaveAttribute('data-device-id', 'qa-intel');
    const refreshed = await app.snapshot();
    expectCapabilitySequence(refreshed, ['cancelled', 'failed', 'success']);
    const refreshedPairs = refreshed.calls.filter(c => c.operation === 'check-pair');
    expect(refreshedPairs.map(c => c.gpuProof?.map(item => item.adapterPciBusId))).toEqual([['0000:00:02.0', '0000:00:02.0']]);
    await app.selectGpu('qa-rtx-b');
    await expect(assist(app)).toBeEnabled();
    const replayed = await app.snapshot();
    expectCapabilitySequence(replayed, ['cancelled', 'failed', 'success', 'success']);
    expect(replayed.calls.filter(c => c.operation === 'check-pair').map(c => c.gpuProof?.map(item => item.adapterPciBusId)))
      .toEqual([['0000:00:02.0', '0000:00:02.0'], ['0000:09:00.0', '0000:09:00.0']]);
    await app.selectGpu('qa-intel');
    await expect(assist(app)).toBeEnabled();
    expect((await app.snapshot()).calls).toEqual(replayed.calls);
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
    await app.page.locator('.projects-pane .new-task-group .group-add-action').click();
    await app.chooseInputs([1], false); await app.selectGpu('qa-rtx-a'); await app.quality('fast');
    await app.setGeometryAssistance(true);
    const second = (await draft.getAttribute('data-draft-id'))!;
    expect(second).not.toBe(first);
    expect((await app.snapshot()).calls.filter(c => c.operation === 'check-predict').map(c => c.outcome)).toEqual(['success', 'success']);
    await hardware(app).getByRole('button', { name: '重新检测', exact: true }).click();
    await expect.poll(async () => (await app.snapshot()).pending).toContain('queued-refresh');
    await expect(assist(app)).toHaveAttribute('aria-checked', 'true');
    await expect(app.page.getByRole('button', { name: '开始生成', exact: true })).toBeDisabled();
    expect(forTask(await app.snapshot(), second)).toHaveLength(0);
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
