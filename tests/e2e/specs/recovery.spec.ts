import { test, expect } from '../fixtures/native';
import { flags } from '../expected/recipes';
import { readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';

test.describe('OOM retries', () => {
  test.use({ scenario: { name: 'oom', inputs: [{ name: 'photos', kind: 'images' }], faults: [{ operation: 'brush:train', occurrence: 1, outcome: 'oom' }] } });
  test('only the ceiling changes and the task records its one controlled retry', async ({ app }) => {
    await app.chooseInputs(); await app.quality('fast'); await app.generate();
    const s = await app.waitTerminal();
    const runs = s.calls.filter(c => c.operation === 'train'); expect(runs).toHaveLength(2);
    const first = flags(runs[0].args), second = flags(runs[1].args);
    expect(second['--max-splats']).toBe('800');
    expect(app.project(s).state.brushTraining.oomRetrySourceCount).toBe(1000);
    expect(app.task(s).runs.at(-1).run_observations).toMatchObject({
      brushStarts:2,oomRetryStarts:1,oom:[{attempt:1,confirmedFailureSplats:1000,failedCap:Number(first['--max-splats']),retryCap:800,retryStarted:true}],
    });
    delete first['--max-splats']; delete second['--max-splats'];
    expect(first).toEqual(second);
    expect(app.task(s).automatically_retried).toBe(true);
  });
  test('disabled automatic retry fails after exactly one launch', async ({ app }) => {
    await app.chooseInputs(); await app.quality('fast');
    await app.page.locator('.planner-switch:not(.geometry-assistance-switch)').click(); await app.generate();
    const s = await app.waitTerminal('failed');
    expect(s.calls.filter(c => c.operation === 'train')).toHaveLength(1);
    expect(app.project(s).state.brushTraining.oomRetryUsed).toBe(false);
    expect(app.task(s).runs.at(-1).run_observations).toMatchObject({
      brushStarts:1,oomRetryStarts:0,oom:[{confirmedFailureSplats:1000,retryStarted:false,retryCap:null}],
    });
  });
});
for (const outcome of ['oom_unknown', 'oom_legacy'] as const) {
  test.describe(outcome, () => {
    test.use({ scenario: { name: outcome, inputs: [{ name: 'photos', kind: 'images' }], faults: [{ operation: 'brush:train', occurrence: 1, outcome }] } });
    test('OOM without a terminal confirmed count neither relaunches nor consumes a retry', async ({ app }) => {
      await app.chooseInputs(); await app.quality('fast'); await app.generate();
      const s = await app.waitTerminal('failed');
      expect(s.calls.filter(c => c.operation === 'train')).toHaveLength(1);
      const checkpoint = app.project(s).state.brushTraining;
      expect(checkpoint.oomRetryUsed).toBe(false);
      expect(checkpoint.oomRetrySourceCount ?? null).toBeNull();
      expect(app.task(s).runs.at(-1).run_observations.oom).toMatchObject([{confirmedFailureSplats:null,retryStarted:false}]);
    });
  });
}
test.describe('spent OOM retry', () => {
  test.use({ scenario: { name: 'spent-oom', inputs: [{ name: 'photos', kind: 'images' }], faults: [
    { operation: 'brush:train', occurrence: 1, outcome: 'oom' },
    { operation: 'brush:train', occurrence: 2, outcome: 'oom' },
  ] } });
  test('continuing a historical retry uses its saved ceiling, not a new estimate or allowance', async ({ app }) => {
    await app.chooseInputs(); await app.quality('fast'); await app.generate();
    const failed = await app.waitTerminal('failed');
    expect(failed.calls.filter(c => c.operation === 'train')).toHaveLength(2);
    const project = app.project(failed);
    const statePath = path.join(project.path, 'state.json');
    await app.stop();
    // Historical observation and effective recipe may differ (legacy profile rules).
    const state = JSON.parse(await readFile(statePath, 'utf8'));
    expect(state.brushTraining.oomRetryUsed).toBe(true);
    state.brushTraining.oomRetrySourceCount = 700;
    await writeFile(statePath, JSON.stringify(state));
    await app.start(); await app.continueTask();
    const done = await app.waitTerminal();
    const attempts = done.calls.filter(c => c.operation === 'train');
    expect(attempts).toHaveLength(3);
    expect(flags(attempts[2].args)).toEqual(flags(attempts[1].args));
    expect(flags(attempts[2].args)['--max-splats']).toBe('800');
    expect(app.project(done).state.brushTraining.oomRetrySourceCount).toBe(700);
    expect(app.task(done).runs.at(-1).run_observations).toMatchObject({brushStarts:1,oomRetryStarts:0});
  });
});
test.describe('pending OOM retry and cancellation', () => {
  test.use({ scenario: { name: 'pending-oom-retry', inputs: [{ name: 'photos', kind: 'images' }], faults: [
    { operation: 'brush:train', occurrence: 1, outcome: 'oom' },
    { operation: 'brush:train', occurrence: 2, outcome: 'success', gate: 'pending-retry-started' },
  ], barriers: [{ id: 'oom-budget-saved', operation: 'oomConsumed', boundary: 'checkpoint', task: 1 }] } });
  test('records only the first actual retry launch even when it is cancelled', async ({ app }) => {
    await app.chooseInputs(); await app.quality('fast'); await app.generate();
    await app.waitHit('oom-budget-saved');
    await app.cancelTask(); const reserved = await app.waitTerminal('cancelled');
    const checkpoint = app.project(reserved).state.brushTraining;
    expect(checkpoint.oomRetryUsed).toBe(true);
    expect(checkpoint.oomRetryStarted).toBe(false);
    expect(checkpoint.resolved.preset.maxSplats).toBe(800);
    expect(reserved.calls.filter(c => c.operation === 'train')).toHaveLength(1);
    expect(app.task(reserved).runs.at(-1).run_observations).toMatchObject({ brushStarts: 1, oomRetryStarts: 0 });
    await app.stop(); await app.start(); await app.continueTask();
    await expect.poll(async () => (await app.snapshot()).pending).toContain('pending-retry-started');
    await app.cancelTask(); const started = await app.waitTerminal('cancelled');
    expect(app.project(started).state.brushTraining.oomRetryStarted).toBe(true);
    expect(app.task(started).runs.at(-1).run_observations).toMatchObject({ brushStarts: 1, oomRetryStarts: 1 });
    await app.stop(); await app.start(); await app.continueTask();
    const done = await app.waitTerminal();
    const train = app.project(done).state.brushTraining;
    expect(train).toMatchObject({ oomRetryUsed: true, oomRetryStarted: true, resolved: checkpoint.resolved,
      initialResolved: checkpoint.initialResolved, oomRetrySourceCount: checkpoint.oomRetrySourceCount });
    const attempts = done.calls.filter(c => c.operation === 'train');
    expect(attempts).toHaveLength(3);
    expect(flags(attempts[2].args)).toEqual(flags(attempts[1].args));
    expect(flags(attempts[2].args)['--max-splats']).toBe('800');
    expect(done.calls.filter(c => c.operation === 'mapper')).toHaveLength(1);
    expect(app.task(done).runs.map((run: any) => run.run_observations.oomRetryStarts)).toEqual([0, 1, 0]);
    expect(app.task(done).automatically_retried).toBe(true);
  });
});
test.describe('cancel and restart', () => {
  test.use({ scenario: { name: 'continue', inputs: [{ name: 'photos', kind: 'images' }], faults: [{ operation: 'brush:train', occurrence: 1, outcome: 'success', gate: 'first-training' }] } });
  test('continuation retains the recipe and reuses reconstruction across application restart', async ({ app }) => {
    await app.chooseInputs(); await app.quality('fast'); await app.generate();
    await expect.poll(async () => (await app.snapshot()).pending).toContain('first-training');
    const before = await app.snapshot();
    await app.cancelTask();
    await app.waitTerminal('cancelled');
    await app.stop(); await app.start();
    await app.continueTask();
    const after = await app.waitTerminal();
    expect(after.calls.filter(c => c.operation === 'mapper')).toHaveLength(1);
    const train = after.calls.filter(c => c.operation === 'train'); expect(train).toHaveLength(2);
    expect(flags(train[0].args)).toEqual(flags(train[1].args));
    expect(app.project(after).state.generationPolicy).toEqual(app.project(before).state.generationPolicy);
  });
});
