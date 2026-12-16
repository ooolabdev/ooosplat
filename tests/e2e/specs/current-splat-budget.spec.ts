import { test, expect } from '../fixtures/native';
import { replaceField } from '../fixtures/checkpoint';
import { brushOptions, flags } from '../expected/recipes';
import { readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';

test.describe('selected physical device point limit', () => {
  test.use({ scenario: { name: 'selected-memory-limit', multipleGpus: true, gpuMemoryMib: [8192, 2], inputs: [{ name: 'photos', kind: 'images' }] } });
  test('keeps the selected GPU and the formula ceiling even with automatic retry enabled', async ({ app }) => {
    await app.chooseInputs(); await app.quality('high');
    await app.selectGpu('e2e-gpu-1');
    await app.generate(); const result = await app.waitTerminal();
    const call = result.calls.find(c => c.operation === 'train')!;
    expect(Object.fromEntries(call.environment).CUBECL_WGPU_DEFAULT_DEVICE).toBe('DiscreteGpu(1)');
    expect(flags(call.args)).toMatchObject({ '--max-splats': '12385', '--sh-storage': 'quant16-m8' });
    expect(Object.fromEntries(call.environment).BRUSH_TILE_SORT_BUDGET_MIB).toBe('32');
    const state = app.project(result).state;
    expect(state.generationPolicy.autoRetryEnabled).toBe(true);
    expect(state.brushTraining.executionOptions.version).toBe(2);
    const budget = state.brushTraining.fineSplatBudget;
    expect(budget.requestedMaxSplats).toBe(12385);
    expect(budget.current.protection).toMatchObject({ memoryMib: 2, storage: 'quant16-m8', hardwareCap: null, initialPoints: 32, effectiveMaxSplats: 12385 });
  });
  test('disabling automatic retry preserves the formula request on the same small-memory device', async ({ app }) => {
    await app.chooseInputs(); await app.quality('high');
    await app.selectGpu('e2e-gpu-1');
    const retry = app.page.locator('.planner-switch:not(.geometry-assistance-switch)');
    await expect(retry).toHaveAttribute('aria-checked','true');
    await retry.click();
    await expect(retry).toHaveAttribute('aria-checked','false');
    await app.generate(); const result = await app.waitTerminal();
    const runs = result.calls.filter(c => c.operation === 'train');
    expect(runs).toHaveLength(1);
    expect(Object.fromEntries(runs[0].environment).CUBECL_WGPU_DEFAULT_DEVICE).toBe('DiscreteGpu(1)');
    expect(flags(runs[0].args)).toMatchObject({ '--max-splats': '12385', '--sh-storage': 'quant16-m8' });
    expect(Object.fromEntries(runs[0].environment).BRUSH_TILE_SORT_BUDGET_MIB).toBe('32');
    const train = app.project(result).state.brushTraining;
    expect(train.fineSplatBudget.requestedMaxSplats).toBe(12385);
    expect(train.fineSplatBudget.current.protection).toMatchObject({ memoryMib: 2, hardwareCap: null, initialPoints: 32, effectiveMaxSplats: 12385 });
    expect(train.oomRetryUsed).toBe(false);
  });
});

test.describe('frozen quantized training', () => {
  test.use({ scenario: { name: 'brush-downgrade', legacyBrush: false, inputs: [{ name: 'photos', kind: 'images' }],
    faults: [{ operation: 'brush:train', occurrence: 1, outcome: 'success', gate: 'quantized-training' }] } });
  test('a downgraded engine cannot silently resume a low-memory job in FP32', async ({ app }) => {
    await app.chooseInputs(); await app.quality('high'); await app.generate();
    const ref = await app.reference();
    await expect.poll(async () => (await app.snapshot()).pending).toContain('quantized-training');
    await app.cancelTask(ref.taskId);
    const cancelled = await app.waitTerminal('cancelled', ref.taskId);
    const budget = app.project(cancelled, ref.taskId).state.brushTraining.fineSplatBudget;
    expect(budget.current.protection).toMatchObject({ storage: 'quant16-m8', hardwareCap: null });
    await app.stop();
    const scenario = path.join(app.root, 'scenario.json');
    await writeFile(scenario, replaceField(await readFile(scenario, 'utf8'), ['legacyBrush'], true));
    await app.start();
    const resumed = await app.continueTask(ref.taskId);
    const failed = await app.waitTerminal('failed', ref.taskId);
    const calls = failed.calls.filter(c => c.scope?.runId === resumed.runId);
    expect(calls.filter(c => c.engine === 'brush').map(c => c.args)).toEqual([['--help']]);
    expect(failed.calls.filter(c => c.operation === 'train')).toHaveLength(1);
    expect(app.project(failed, ref.taskId).state.brushTraining).toMatchObject({
      fineSplatBudget: budget, oomRetryUsed: false,
    });
  });
});

test.describe('previous unconditional v3 protection', () => {
  test.use({ scenario: { name: 'old-v3-protection-off', legacyBrush: true, multipleGpus: true, gpuMemoryMib: [8192, 2], inputs: [{ name: 'photos', kind: 'images' }],
    faults: [{ operation: 'brush:train', occurrence: 1, outcome: 'success', gate: 'old-v3-training' }] } });
  test('keeps the historical v3 launch cap when the saved retry switch is off', async ({ app }) => {
    await app.chooseInputs(); await app.quality('high'); await app.selectGpu('e2e-gpu-1');
    await expect(app.page.locator('.planner-switch:not(.geometry-assistance-switch)')).toHaveAttribute('aria-checked', 'true');
    await app.generate();
    const ref = await app.reference();
    await expect.poll(async () => (await app.snapshot()).pending).toContain('old-v3-training');
    await app.cancelTask(ref.taskId);
    const cancelled = await app.waitTerminal('cancelled', ref.taskId);
    const project = app.project(cancelled, ref.taskId);
    const [initial] = cancelled.calls.filter(c => c.scope?.taskId === ref.taskId && c.operation === 'train');
    expect(initial.scope?.runId).toBe(ref.runId);
    expect(flags(initial.args)['--max-splats']).toBe('976');
    expect(flags(initial.args)['--sh-storage']).toBeUndefined();
    expect(Object.fromEntries(initial.environment).BRUSH_TILE_SORT_BUDGET_MIB).toBeUndefined();
    const old = project.state.brushTraining;
    expect(old.fineSplatBudget.current.protection.storage).toBe('fp32');
    expect(old.fineSplatBudget).toMatchObject({
      version: 3, requestedMaxSplats: 12385,
      current: { protection: { memoryMib: 2, hardwareCap: 976, initialPoints: 32, effectiveMaxSplats: 976 } },
    });
    expect(old.oomRetryUsed).toBe(false);
    await app.stop();
    const statePath = path.join(project.path, 'state.json');
    // Keep the real FP32 launch limits and model the old receipt format.
    let saved = replaceField(await readFile(statePath, 'utf8'), ['generationPolicy', 'autoRetryEnabled'], false);
    saved = replaceField(saved, ['brushTraining', 'executionOptions', 'version'], 1);
    delete old.fineSplatBudget.current.protection.storage;
    saved = replaceField(saved, ['brushTraining', 'fineSplatBudget', 'current', 'protection'], old.fineSplatBudget.current.protection);
    await writeFile(statePath, saved);
    // A newer engine must not upgrade a historical FP32 receipt.
    const scenario = path.join(app.root, 'scenario.json');
    await writeFile(scenario, replaceField(await readFile(scenario, 'utf8'), ['legacyBrush'], false));
    await app.start();
    const resumed = await app.continueTask(ref.taskId);
    expect(resumed.runId).not.toBe(ref.runId);
    const completed = await app.waitTerminal('completed', ref.taskId);
    const calls = completed.calls.filter(c => c.scope?.taskId === ref.taskId && c.operation === 'train');
    expect(calls).toHaveLength(2);
    expect(calls[1].scope?.runId).toBe(resumed.runId);
    expect(flags(calls[1].args)).toEqual(flags(initial.args));
    expect(Object.fromEntries(calls[1].environment).BRUSH_TILE_SORT_BUDGET_MIB).toBeUndefined();
    expect(calls[1].datasetInitSha256).toEqual(initial.datasetInitSha256);
    expect(Object.fromEntries(calls[1].environment).CUBECL_WGPU_DEFAULT_DEVICE).toBe('DiscreteGpu(1)');
    expect(completed.calls.filter(c => c.operation === 'mapper')).toHaveLength(1);
    const latest = app.project(completed, ref.taskId).state;
    expect(latest.generationPolicy.autoRetryEnabled).toBe(false);
    expect(latest.brushTraining).toMatchObject({
      fineSplatBudget: old.fineSplatBudget, initialResolved: old.initialResolved, resolved: old.resolved, oomRetryUsed: false,
    });
    expect(app.task(completed, ref.taskId).runs.at(-1).run_observations).toMatchObject({ brushStarts: 1, oomRetryStarts: 0 });
  });
});

const v8Photos = { name: 'photos', kind: 'images', count: 30, width: 96, height: 64 } as const;
const v8Policy = {
  version: 8, autoRetryEnabled: true, geometryAssistanceEnabled: false, frameSamplingRatio: null, frameSamplingFps: null,
};
// 0.9.0 (882d863) tier-v2 layout and formula. All 30 images track each
// of the 32 sparse points, at 96x64. The historical Balanced coefficient
// is 0.4, so round(0.4 * sqrt(2462476 * 0.063362106 * 184320 / 30)) = 12385.
const v8Budget = {
  version: 2, coefficient: 0.4, registeredImages: 30, effectivePixels: 184320,
  sparsePoints: 32, trackedPoints: 32, observations: 960, meanTrackLength: 30,
  requestedMaxSplats: 12385, quality: 'balanced', trainingMaxResolution: 96,
};

test.describe('old task current point limit', () => {
  test.use({ scenario: { name: 'legacy-budget-resume', inputs: [v8Photos], faults: [{ operation: 'brush:train', occurrence: 1, outcome: 'success', gate: 'old-training' }] } });
  test('keeps the resolved v8 point budget without rerunning SfM', async ({ app }) => {
    await app.chooseInputs(); await app.quality('balanced'); await app.generate();
    const ref = await app.reference();
    await expect.poll(async () => (await app.snapshot()).pending).toContain('old-training');
    await app.cancelTask(ref.taskId);
    const cancelled = await app.waitTerminal('cancelled', ref.taskId);
    const project = app.project(cancelled, ref.taskId);
    expect(project.state.brushTraining.fineSplatBudget).toMatchObject({
      registeredImages: 30, effectivePixels: 184320, sparsePoints: 32, trackedPoints: 32,
      observations: 960, meanTrackLength: 30, trainingMaxResolution: 96,
    });
    await app.stop();
    const statePath = path.join(project.path, 'state.json');
    let saved = replaceField(await readFile(statePath, 'utf8'), ['generationPolicy'], v8Policy);
    saved = replaceField(saved, ['brushTraining', 'executionOptions', 'version'], 1);
    saved = replaceField(saved, ['brushTraining', 'fineSplatBudget'], v8Budget);
    // Keep all real SfM and dataset receipts when modelling the old work order.
    for (const receipt of ['initialResolved', 'resolved']) {
      saved = replaceField(saved, ['brushTraining', receipt, 'configuredMaxSplats'], 12385);
      saved = replaceField(saved, ['brushTraining', receipt, 'preset', 'maxSplats'], 12385);
    }
    await writeFile(statePath, saved);
    await app.start();
    const resumed = await app.continueTask(ref.taskId);
    expect(resumed.runId).not.toBe(ref.runId);
    const completed = await app.waitTerminal('completed', ref.taskId);
    const calls = completed.calls.filter(c => c.scope?.taskId === ref.taskId && c.operation === 'train');
    expect(calls).toHaveLength(2);
    expect(calls[1].scope?.runId).toBe(resumed.runId);
    const original = flags(calls[0].args);
    expect(original['--sh-storage']).toBe('quant16-m8');
    delete original['--sh-storage'];
    expect(flags(calls[1].args)).toEqual({ ...original, '--max-splats': '12385' });
    expect(Object.fromEntries(calls[1].environment).BRUSH_TILE_SORT_BUDGET_MIB).toBeUndefined();
    expect(calls[1].datasetInitSha256).toEqual(calls[0].datasetInitSha256);
    expect(completed.calls.filter(c => c.operation === 'mapper')).toHaveLength(1);
    const latest = app.project(completed, ref.taskId).state;
    const historical = JSON.parse(saved).brushTraining;
    expect(latest.generationPolicy).toEqual(v8Policy);
    expect(latest.brushTraining).toMatchObject({
      initialResolved: historical.initialResolved, resolved: historical.resolved, oomRetryUsed: false,
    });
    expect(latest.brushTraining.fineSplatBudget).toEqual(v8Budget);
    expect(app.task(completed, ref.taskId).runs.at(-1).run_observations).toMatchObject({ brushStarts: 1, oomRetryStarts: 0 });
  });
});

test.describe('unresolved v8 training policy', () => {
  test.use({ scenario: { name: 'legacy-budget-unresolved', inputs: [v8Photos],
    barriers: [{ id: 'before-training-recipe', operation: 'reconstruction', boundary: 'checkpoint', task: 1 }],
  } });

  test('resolves the saved v8 policy using the historical coefficient on first launch', async ({ app }) => {
    await app.chooseInputs(); await app.quality('balanced'); await app.generate();
    const ref = await app.reference();
    const hit = await app.waitHit('before-training-recipe');
    expect(hit.scope).toMatchObject({ taskId: ref.taskId, runId: ref.runId });
    await app.cancelTask(ref.taskId);
    const cancelled = await app.waitTerminal('cancelled', ref.taskId);
    expect(cancelled.calls.filter(c => c.operation === 'train')).toHaveLength(0);
    const project = app.project(cancelled, ref.taskId);
    expect(project.state.brushTraining.resolved ?? null).toBeNull();
    expect(project.state.brushTraining.fineSplatBudget ?? null).toBeNull();
    await app.stop();
    const statePath = path.join(project.path, 'state.json');
    const saved = replaceField(await readFile(statePath, 'utf8'), ['generationPolicy'], v8Policy);
    await writeFile(statePath, replaceField(saved, ['brushTraining', 'executionOptions', 'version'], 1));

    await app.start();
    const resumed = await app.continueTask(ref.taskId);
    expect(resumed.runId).not.toBe(ref.runId);
    const completed = await app.waitTerminal('completed', ref.taskId);
    const calls = completed.calls.filter(c => c.scope?.taskId === ref.taskId && c.operation === 'train');
    expect(calls).toHaveLength(1);
    expect(calls[0].scope?.runId).toBe(resumed.runId);
    expect(flags(calls[0].args)).toMatchObject({ ...brushOptions('balanced', false, 'legacy'), '--max-splats': '12385' });
    expect(flags(calls[0].args)['--sh-storage']).toBeUndefined();
    expect(completed.calls.filter(c => c.operation === 'mapper')).toHaveLength(1);
    const latest = app.project(completed, ref.taskId).state;
    expect(latest.generationPolicy).toEqual(v8Policy);
    expect(latest.brushTraining.fineSplatBudget).toEqual(v8Budget);
    expect(latest.brushTraining.resolved).toMatchObject({
      configuredMaxSplats: 12385, preset: { maxSplats: 12385, maxResolution: 96 },
    });
    expect(app.task(completed, ref.taskId).runs.at(-1).run_observations).toMatchObject({ brushStarts: 1, oomRetryStarts: 0 });
  });
});
