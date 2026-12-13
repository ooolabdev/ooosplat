import { test, expect } from '../fixtures/native';
import { replaceField } from '../fixtures/checkpoint';
import { brushOptions, flags } from '../expected/recipes';
import { readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';

test.describe('selected physical device point limit', () => {
  test.use({ scenario: { name: 'selected-memory-limit', multipleGpus: true, gpuMemoryMib: [8192, 2], inputs: [{ name: 'photos', kind: 'images' }] } });
  test('takes the cap from the selected device instead of the recommended device', async ({ app }) => {
    await app.chooseInputs(); await app.quality('high');
    await app.selectGpu('e2e-gpu-1');
    await app.generate(); const result = await app.waitTerminal();
    const call = result.calls.find(c => c.operation === 'train')!;
    expect(Object.fromEntries(call.environment).CUBECL_WGPU_DEFAULT_DEVICE).toBe('DiscreteGpu(1)');
    expect(flags(call.args)['--max-splats']).toBe('976'); // floor(2 MiB * 500000 / 1024)
    const budget = app.project(result).state.brushTraining.fineSplatBudget;
    expect(budget.requestedMaxSplats).toBe(12385);
    expect(budget.current.protection).toMatchObject({ memoryMib: 2, hardwareCap: 976, initialPoints: 32, effectiveMaxSplats: 976 });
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
    expect(flags(runs[0].args)['--max-splats']).toBe('12385');
    const train = app.project(result).state.brushTraining;
    expect(train.fineSplatBudget.requestedMaxSplats).toBe(12385);
    expect(train.fineSplatBudget.current.protection).toMatchObject({ memoryMib: 2, hardwareCap: null, initialPoints: 32, effectiveMaxSplats: 12385 });
    expect(train.oomRetryUsed).toBe(false);
  });
});

test.describe('previous unconditional v3 protection', () => {
  test.use({ scenario: { name: 'old-v3-protection-off', multipleGpus: true, gpuMemoryMib: [8192, 2], inputs: [{ name: 'photos', kind: 'images' }],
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
    const old = project.state.brushTraining;
    expect(old.fineSplatBudget).toMatchObject({
      version: 3, requestedMaxSplats: 12385,
      current: { protection: { memoryMib: 2, hardwareCap: 976, initialPoints: 32, effectiveMaxSplats: 976 } },
    });
    expect(old.oomRetryUsed).toBe(false);
    await app.stop();
    const statePath = path.join(project.path, 'state.json');
    // Model a stored v3 cap predating the switch rule using the actual launch
    // receipt above. Only the historical policy flag needs a fixture edit.
    await writeFile(statePath, replaceField(await readFile(statePath, 'utf8'), ['generationPolicy', 'autoRetryEnabled'], false));
    await app.start();
    const resumed = await app.continueTask(ref.taskId);
    expect(resumed.runId).not.toBe(ref.runId);
    const completed = await app.waitTerminal('completed', ref.taskId);
    const calls = completed.calls.filter(c => c.scope?.taskId === ref.taskId && c.operation === 'train');
    expect(calls).toHaveLength(2);
    expect(calls[1].scope?.runId).toBe(resumed.runId);
    expect(flags(calls[1].args)).toEqual(flags(initial.args));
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
    expect(flags(calls[1].args)).toEqual({ ...flags(calls[0].args), '--max-splats': '12385' });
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
    await writeFile(statePath, replaceField(await readFile(statePath, 'utf8'), ['generationPolicy'], v8Policy));

    await app.start();
    const resumed = await app.continueTask(ref.taskId);
    expect(resumed.runId).not.toBe(ref.runId);
    const completed = await app.waitTerminal('completed', ref.taskId);
    const calls = completed.calls.filter(c => c.scope?.taskId === ref.taskId && c.operation === 'train');
    expect(calls).toHaveLength(1);
    expect(calls[0].scope?.runId).toBe(resumed.runId);
    expect(flags(calls[0].args)).toMatchObject({ ...brushOptions('balanced'), '--max-splats': '12385' });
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
