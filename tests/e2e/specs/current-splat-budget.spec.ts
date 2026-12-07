import { test, expect } from '../fixtures/native';
import { flags } from '../expected/recipes';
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
  test('a saved disabled switch removes the former memory cap when continuing actual training', async ({ app }) => {
    await app.chooseInputs(); await app.quality('high'); await app.selectGpu('e2e-gpu-1');
    const retry = app.page.locator('.planner-switch:not(.geometry-assistance-switch)');
    await retry.click(); await expect(retry).toHaveAttribute('aria-checked','false');
    await app.generate();
    await expect.poll(async () => (await app.snapshot()).pending).toContain('old-v3-training');
    await app.cancelTask(); const cancelled = await app.waitTerminal('cancelled');
    const project = app.project(cancelled);
    await app.stop();
    const statePath = path.join(project.path, 'state.json');
    const state = JSON.parse(await readFile(statePath, 'utf8'));
    expect(state.generationPolicy.autoRetryEnabled).toBe(false);
    const old = state.brushTraining;
    expect(old.fineSplatBudget.current.protection.hardwareCap).toBeNull();
    // Reconstruct the former v3 snapshot, when protection was independent of
    // the switch. No trusted training result has committed in this task.
    old.fineSplatBudget.current.protection.hardwareCap = 976;
    old.fineSplatBudget.current.protection.effectiveMaxSplats = 976;
    for (const recipe of [old.initialResolved, old.resolved]) recipe.preset.maxSplats = 976;
    await writeFile(statePath, JSON.stringify(state));
    await app.start(); await app.continueTask();
    const completed = await app.waitTerminal();
    const calls = completed.calls.filter(c => c.operation === 'train');
    expect(calls).toHaveLength(2);
    expect(flags(calls[1].args)['--max-splats']).toBe('12385');
    expect(Object.fromEntries(calls[1].environment).CUBECL_WGPU_DEFAULT_DEVICE).toBe('DiscreteGpu(1)');
    expect(completed.calls.filter(c => c.operation === 'mapper')).toHaveLength(1);
    const latest = app.project(completed).state;
    expect(latest.generationPolicy.autoRetryEnabled).toBe(false);
    expect(latest.brushTraining.fineSplatBudget.current.protection).toMatchObject({hardwareCap:null,effectiveMaxSplats:12385});
    expect(latest.brushTraining.oomRetryUsed).toBe(false);
  });
});

test.describe('old task current point limit', () => {
  test.use({ scenario: { name: 'legacy-budget-resume', inputs: [{ name: 'photos', kind: 'images' }], faults: [{ operation: 'brush:train', occurrence: 1, outcome: 'success', gate: 'old-training' }] } });
  test('an incomplete v8 task recalculates point budget without rerunning SfM', async ({ app }) => {
    await app.chooseInputs(); await app.quality('balanced'); await app.generate();
    await expect.poll(async () => (await app.snapshot()).pending).toContain('old-training');
    await app.cancelTask(); const cancelled = await app.waitTerminal('cancelled');
    const project = app.project(cancelled);
    await app.stop();
    const statePath = path.join(project.path, 'state.json');
    const taskState = JSON.parse(await readFile(statePath, 'utf8'));
    // Reconstruct the exact formerly allowed v8 budget; no candidate has
    // committed, and the unchanged authoritative SfM cache remains reusable.
    const old = taskState.brushTraining;
    taskState.generationPolicy.version = 8;
    old.fineSplatBudget.version = 2;
    old.fineSplatBudget.coefficient = .4;
    old.fineSplatBudget.requestedMaxSplats = 12385;
    delete old.fineSplatBudget.current;
    for (const recipe of [old.initialResolved, old.resolved]) {
      recipe.configuredMaxSplats = 12385;
      recipe.preset.maxSplats = 12385;
    }
    await writeFile(statePath, JSON.stringify(taskState));
    await app.start(); await app.continueTask();
    const completed = await app.waitTerminal();
    const calls = completed.calls.filter(c => c.operation === 'train');
    expect(calls).toHaveLength(2);
    expect(flags(calls[1].args)['--max-splats']).toBe('9289');
    expect(completed.calls.filter(c => c.operation === 'mapper')).toHaveLength(1);
    const latest = app.project(completed).state;
    expect(latest.generationPolicy.version).toBe(8);
    expect(latest.brushTraining.fineSplatBudget.version).toBe(3);
    expect(latest.brushTraining.fineSplatBudget.coefficient).toBe(.3);
    expect(latest.brushTraining.oomRetryUsed).toBe(false);
  });
});
