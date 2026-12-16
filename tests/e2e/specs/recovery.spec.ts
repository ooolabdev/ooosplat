import { test, expect, brushRecheck, expectBrushHelp, type Snapshot } from '../fixtures/native';
import { replaceField } from '../fixtures/checkpoint';
import { completed, generate, json, sha } from '../fixtures/lifecycle';
import { brushOptions, flags } from '../expected/recipes';
import { lstat, mkdir, readFile, readdir, realpath, rename, writeFile } from 'node:fs/promises';
import path from 'node:path';

test.describe('OOM retries', () => {
  test.use({ scenario: { name: 'oom', inputs: [{ name: 'photos', kind: 'images' }], faults: [{ operation: 'brush:train', occurrence: 1, outcome: 'oom' }] } });
  test('only the ceiling changes and the task records its one controlled retry', async ({ app }) => {
    await app.chooseInputs(); await app.quality('fast'); await app.generate();
    const s = await app.waitTerminal();
    const runs = s.calls.filter(c => c.operation === 'train'); expect(runs).toHaveLength(2);
    const first = flags(runs[0].args), second = flags(runs[1].args);
    expect(first['--sh-storage']).toBe('quant16-m8');
    for (const call of runs) expect(Object.fromEntries(call.environment).BRUSH_TILE_SORT_BUDGET_MIB).toBe('32');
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
    const state = await readFile(statePath, 'utf8');
    expect(JSON.parse(state).brushTraining.oomRetryUsed).toBe(true);
    await writeFile(statePath, replaceField(state, ['brushTraining', 'oomRetrySourceCount'], 700));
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

async function holdResumeInput(root: string, evidence: string, source: string, name: string) {
  const resolved = await realpath(source);
  const relative = path.relative(root, resolved);
  if (!relative || path.isAbsolute(relative) || relative === '..' || relative.startsWith('..' + path.sep)) {
    throw new Error('Recovery fixture path is outside its isolated case: ' + source);
  }
  const held = path.join(evidence, name);
  await rename(resolved, held);
  await expect(lstat(resolved)).rejects.toMatchObject({ code: 'ENOENT' });
  return held;
}

function resumedEngineCalls(snapshot: Snapshot, taskId: string, runId: string) {
  return snapshot.calls.filter(call => call.scope?.taskId === taskId && call.scope.runId === runId && call.engine !== 'publication');
}

// A new process has no CLI cache. Resolving storage and validating quant16-m8
// are separate lookups, while a frozen recipe needs only the latter.
function resumedBrush(snapshot: Snapshot, taskId: string, runId: string, recipe: 'resolve' | 'frozen') {
  const calls = resumedEngineCalls(snapshot, taskId, runId);
  expect(calls.map(c => `${c.engine}:${c.operation}`)).toEqual([
    'brush:help', ...(recipe === 'resolve' ? brushRecheck(snapshot) : []), 'brush:train',
  ]);
  for (const help of calls.slice(0, -1)) expectBrushHelp(help);
  const train = calls.at(-1)!;
  expect(train.outcome).toBe('success');
  return train;
}

async function expectMissingVideoAndDatabase(original: string, database: string) {
  await expect(lstat(original)).rejects.toMatchObject({ code: 'ENOENT' });
  await expect(lstat(database)).rejects.toMatchObject({ code: 'ENOENT' });
}

test.describe('retained authoritative reconstruction before training preparation', () => {
  test.use({ keepMissingVideos: true, scenario: { name: 'resume-authority-without-original-or-db',
    inputs: [{ name: 'source.mp4', kind: 'video', fps: 15, duration: 2, width: 96, height: 64 }],
    barriers: [{ id: 'registered-views', operation: 'registeredViews', boundary: 'checkpoint', task: 1 }],
  } });

  test('builds a training dataset from the retained reconstruction without reopening the original or database', async ({ app }, info) => {
    const ref = await generate(app);
    const hit = await app.waitHit('registered-views');
    expect(hit.scope).toMatchObject({ taskId: ref.taskId, runId: ref.runId });
    expect(hit.boundary).toBe('checkpoint');
    await app.cancelTask(ref.taskId);
    const before = await app.waitTerminal('cancelled', ref.taskId);
    const project = app.project(before, ref.taskId);
    const state = await json(path.join(project.path, 'state.json'));
    const { reconstruction, trainingDataset } = state.artifactManifests.entries;
    const dataset = path.join(project.path, 'work/brush/dataset');
    expect(state.reconstructionComplete).toBe(true);
    expect(reconstruction.artifactIdentity).toBe(hit.evidence.artifactIdentity);
    expect(reconstruction.expectedCount).toBe(30);
    expect(state.inputs.sourceAdoption).toMatchObject([{ preparedFrames: 30, registeredFrames: 30, adopted: true }]);
    expect(state.inputs.referenceImage ?? null).toBeNull();
    expect(trainingDataset).toBeUndefined();
    expect(state.brushTraining.resolved ?? null).toBeNull();
    await expect(lstat(dataset)).rejects.toMatchObject({ code: 'ENOENT' });
    const firstRun = resumedEngineCalls(before, ref.taskId, ref.runId);
    expect(firstRun.filter(call => call.operation === 'mapper')).toHaveLength(1);
    expect(firstRun.filter(call => call.operation === 'train')).toHaveLength(0);

    const authority = ['cameras.bin', 'images.bin', 'points3D.bin'].map(file => `work/colmap/authoritative/${file}`);
    const authorityHashes = Object.fromEntries(await Promise.all(authority.map(async file => [file, await sha(path.join(project.path, file))])));
    expect(reconstruction.files.map((file: { relativePath: string }) => file.relativePath).sort()).toEqual(authority);
    for (const file of reconstruction.files) expect(file.sha256).toBe(authorityHashes[file.relativePath]);
    expect((await readFile(path.join(project.path, authority[1]))).readBigUInt64LE()).toBe(30n);
    const names = (await readdir(path.join(project.path, 'work/frames'))).sort();
    expect(names).toEqual([...state.inputs.sources[0].names].sort());
    expect(names).toHaveLength(30);
    const preparedHashes = await Promise.all(names.map(name => sha(path.join(project.path, 'work/frames', name))));
    const original = before.inputs.find(input => path.basename(input) === 'source.mp4');
    if (!original) throw new Error('Missing isolated source fixture');
    const database = path.join(project.path, 'work/colmap/database.db');
    const originalHashes = [await sha(original), await sha(database)];
    await app.stop();
    const root = await realpath(app.root);
    const evidence = path.join(root, 'resume-evidence');
    await mkdir(evidence);
    const heldSource = await holdResumeInput(root, evidence, original, 'source.mp4');
    const heldDatabase = await holdResumeInput(root, evidence, database, 'database.db');
    await info.attach('retained-reconstruction', {
      body: JSON.stringify({ heldSource, heldDatabase, authorityHashes, originalHashes, registeredNames: names }),
      contentType: 'application/json',
    });
    await expectMissingVideoAndDatabase(original, database);

    await app.start();
    expect(app.task(await app.snapshot(), ref.taskId).status).toBe('cancelled');
    await expectMissingVideoAndDatabase(original, database);
    const resumed = await app.continueTask(ref.taskId);
    expect(resumed.runId).not.toBe(ref.runId);
    const done = await completed(app, ref.taskId);
    const training = resumedBrush(done, ref.taskId, resumed.runId, 'resolve');
    expect(flags(training.args)).toMatchObject(brushOptions('fast'));
    const datasetArgs = training.args.filter(arg => path.isAbsolute(arg) && path.basename(arg) === 'dataset');
    expect(datasetArgs).toHaveLength(1);
    expect(await realpath(datasetArgs[0])).toBe(await realpath(dataset));

    const latest = app.project(done, ref.taskId).state;
    expect(latest.generationPolicy).toEqual(state.generationPolicy);
    expect(latest.artifactManifests.entries.reconstruction.artifactIdentity).toBe(reconstruction.artifactIdentity);
    const produced = latest.artifactManifests.entries.trainingDataset;
    expect(produced).toMatchObject({ upstreamIdentity: reconstruction.artifactIdentity, expectedCount: 30 });
    expect(latest.brushTraining.datasetIdentity).toBeTruthy();
    expect(await readdir(path.join(dataset, 'images')).then(files => files.sort())).toEqual(names);
    expect(await Promise.all(names.map(name => sha(path.join(dataset, 'images', name))))).toEqual(preparedHashes);
    for (const file of authority) expect(await sha(path.join(project.path, file))).toBe(authorityHashes[file]);
    await expectMissingVideoAndDatabase(original, database);
    expect([await sha(heldSource), await sha(heldDatabase)]).toEqual(originalHashes);
    expect(done.lifecycle.hits.filter(item => item.ruleId === 'registered-views')).toHaveLength(1);
  });
});

for (const damaged of [false, true]) {
  test.describe(`independent training dataset (${damaged ? 'damaged' : 'intact'})`, () => {
    test.use({ keepMissingVideos: true, scenario: { name: `resume-standalone-training-${damaged ? 'damaged' : 'intact'}`,
      inputs: [{ name: 'source.mp4', kind: 'video', fps: 15, duration: 2 }],
      faults: [{ operation: 'brush:train', occurrence: 1, outcome: 'success', gate: 'first-dataset-use' }],
    } });

    test(damaged ? 'rejects a damaged training image when its upstream cannot be rebuilt'
      : 'reuses the complete training dataset after the original and SfM files disappear', async ({ app }, info) => {
      const ref = await generate(app);
      await expect.poll(async () => (await app.snapshot()).pending).toContain('first-dataset-use');
      const running = await app.snapshot();
      const [first] = resumedEngineCalls(running, ref.taskId, ref.runId).filter(c => c.operation === 'train');
      expect(first.outcome).toBe('running');
      await app.cancelTask(ref.taskId);
      const before = await app.waitTerminal('cancelled', ref.taskId);
      const project = app.project(before, ref.taskId);
      const saved = project.state.brushTraining;
      const manifest = project.state.artifactManifests.entries.trainingDataset;
      expect(saved.datasetIdentity).toBeTruthy();
      expect(saved.resolved).toBeTruthy();
      const images: string[] = manifest.files
        .map((file: { relativePath: string }) => file.relativePath)
        .filter((file: string) => file.startsWith('work/brush/dataset/images/'));
      expect(images).toHaveLength(30);
      const datasetFiles: string[] = manifest.files.map((file: { relativePath: string }) => file.relativePath);
      const datasetHashes = async () => Object.fromEntries(await Promise.all(datasetFiles.map(async file => {
        const absolute = path.join(project.path, file);
        expect((await lstat(absolute)).isFile()).toBe(true);
        return [file, await sha(absolute)];
      })));
      const originalDataset = await datasetHashes();

      await app.stop();
      const root = await realpath(app.root);
      const evidence = path.join(root, 'resume-evidence');
      await mkdir(evidence);
      const original = before.inputs.find(input => path.basename(input) === 'source.mp4');
      if (!original) throw new Error('Missing isolated source fixture');
      const database = path.join(project.path, 'work/colmap/database.db');
      const originalHashes = [await sha(original), await sha(database)];
      const held: Record<string, string> = {
        source: await holdResumeInput(root, evidence, original, 'source.mp4'),
      };
      for (const entry of ['colmap/database.db', 'colmap/authoritative', 'frames', 'colmap_frames', 'inputs']) {
        held[entry] = await holdResumeInput(root, evidence, path.join(project.path, 'work', entry), path.basename(entry));
      }
      expect(await datasetHashes()).toEqual(originalDataset);
      if (damaged) {
        // Replacing the directory entry leaves a held hard-linked image intact.
        const image = path.join(project.path, images[0]);
        const bytes = await readFile(image);
        const old = await holdResumeInput(root, evidence, image, 'original-training-image.jpg');
        await writeFile(image, Buffer.alloc(bytes.length, 0x5a), { flag: 'wx' });
        expect(await sha(old)).toBe(originalDataset[images[0]]);
        expect(await sha(image)).not.toBe(originalDataset[images[0]]);
      }
      await info.attach('resume-dependencies', {
        body: JSON.stringify({ held, originalHashes, datasetIdentity: saved.datasetIdentity, originalDataset, damagedImage: damaged ? images[0] : null }),
        contentType: 'application/json',
      });
      await expectMissingVideoAndDatabase(original, database);
      await app.start();
      expect(app.task(await app.snapshot(), ref.taskId).status).toBe('cancelled');
      await expectMissingVideoAndDatabase(original, database);
      const resumed = await app.continueTask(ref.taskId);
      expect(resumed.runId).not.toBe(ref.runId);
      if (damaged) {
        const failed = await app.waitTerminal('failed', ref.taskId);
        expect(app.task(failed, ref.taskId).result).toBeNull();
        expect(resumedEngineCalls(failed, ref.taskId, resumed.runId)).toEqual([]);
      } else {
        const done = await completed(app, ref.taskId);
        const training = resumedBrush(done, ref.taskId, resumed.runId, 'frozen');
        expect(flags(training.args)).toEqual(flags(first.args));
        expect(training.datasetInitSha256).toEqual(first.datasetInitSha256);
        expect(training.environment).toEqual(first.environment);
        const current = app.project(done, ref.taskId).state;
        expect(current.brushTraining).toMatchObject({
          resolved: saved.resolved, initialResolved: saved.initialResolved, datasetIdentity: saved.datasetIdentity,
          oomRetryUsed: saved.oomRetryUsed, oomRetryStarted: saved.oomRetryStarted,
        });
        expect(current.artifactManifests.entries.trainingDataset.artifactIdentity).toBe(manifest.artifactIdentity);
        expect(await datasetHashes()).toEqual(originalDataset);
      }
      await expectMissingVideoAndDatabase(original, database);
      expect([await sha(held.source), await sha(held['colmap/database.db'])]).toEqual(originalHashes);
    });
  });
}

test.describe('working database required before reconstruction', () => {
  test.use({ scenario: { name: 'resume-required-database-damaged', inputs: [{ name: 'photos', kind: 'images' }],
    barriers: [{ id: 'before-reconstruction', operation: 'matching', boundary: 'checkpoint', task: 1 }],
  } });

  test('rebuilds a damaged working database from retained preparation before starting the mapper', async ({ app }) => {
    const ref = await generate(app);
    const hit = await app.waitHit('before-reconstruction');
    expect(hit.scope).toMatchObject({ taskId: ref.taskId, runId: ref.runId });
    await app.cancelTask(ref.taskId);
    const before = await app.waitTerminal('cancelled', ref.taskId);
    const project = app.project(before, ref.taskId);
    expect(project.state.matchingComplete).toBe(true);
    expect(project.state.reconstructionComplete).toBe(false);
    const prepared = project.state.artifactManifests.entries.prepared;
    const savedDatabase = project.state.artifactManifests.entries.matching.files
      .find((file: { relativePath: string }) => file.relativePath === 'work/colmap/database.db');
    expect(savedDatabase?.sha256).toBeTruthy();
    const database = path.join(project.path, 'work/colmap/database.db');
    expect(await sha(database)).toBe(savedDatabase.sha256);
    await app.stop();
    const root = await realpath(app.root);
    const evidence = path.join(root, 'resume-evidence');
    await mkdir(evidence);
    const held = await holdResumeInput(root, evidence, database, 'original-database.db');
    await writeFile(database, 'not a database', { flag: 'wx' });

    await app.start();
    const resumed = await app.continueTask(ref.taskId);
    expect(resumed.runId).not.toBe(ref.runId);
    const done = await completed(app, ref.taskId);
    const calls = resumedEngineCalls(done, ref.taskId, resumed.runId);
    expect(calls.map(call => call.operation)).toContain('feature_extractor');
    const extractor = calls.find(call => call.operation === 'feature_extractor')!;
    const mapper = calls.find(call => call.operation === 'mapper')!;
    expect(extractor.outcome).toBe('success');
    expect(mapper.outcome).toBe('success');
    expect(extractor.sequence).toBeLessThan(mapper.sequence);
    expect(calls.filter(c => c.operation === 'train')).toHaveLength(1);
    expect(calls.filter(c => c.engine === 'ffprobe' || c.engine === 'ffmpeg')).toEqual([]);
    const latest = app.project(done, ref.taskId).state;
    expect(latest.artifactManifests.entries.prepared.artifactIdentity).toBe(prepared.artifactIdentity);
    expect(latest.artifactManifests.entries.matching.files).toEqual(expect.arrayContaining([
      expect.objectContaining({ relativePath: 'work/colmap/database.db', sha256: await sha(database) }),
    ]));
    expect((await readFile(database)).subarray(0, 16).toString()).toBe('SQLite format 3\0');
    expect(await sha(held)).toBe(savedDatabase.sha256);
  });
});
