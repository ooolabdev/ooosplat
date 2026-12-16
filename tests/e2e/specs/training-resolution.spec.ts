import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { test, expect, type NativeApp, type Media, type Snapshot } from '../fixtures/native';
import { flags, ordinary, panorama } from '../expected/recipes';

// Deliberately above BOTH ordinary limits. The previous 96px/256px inputs
// cannot reveal the accidental use of the working long edge.
const photos: Media = { name: 'photos', kind: 'images', count: 3, width: 2048, height: 1280 };
const clip: Media = { name: 'clip.mp4', kind: 'video', width: 2048, height: 1280, duration: 1.5, fps: 2 };
const erp: Media = { name: 'erp.mp4', kind: 'video', width: 4608, height: 2304, duration: 1.5, fps: 2, erp: true };
type Tier = keyof typeof ordinary;
const expected = {
  fast: { edge: 1600, height: 1000, face: 512, erpWidth: 2048 },
  balanced: { edge: 1920, height: 1200, face: 768, erpWidth: 3072 },
  high: { edge: 2048, height: 1280, face: 1152, erpWidth: 4608 },
} as const;

async function acceptSmallSets(app: NativeApp, count: number) {
  for (let n = 0; n < count; n++) {
    const dialog = app.page.locator('.preflight-dialog');
    await expect(dialog.locator('input[type=checkbox]')).toBeVisible();
    await dialog.locator('input[type=checkbox]').check();
    await dialog.locator('button.primary-action').click();
  }
}

function verifyRecipe(app: NativeApp, result: Snapshot, quality: Tier, edge: number, withErp: boolean, pixelArea?: number) {
  const project = app.project(result);
  const calls = result.calls.filter(c => c.operation === 'train' && c.runId === app.task(result).run_id);
  expect(calls.length).toBeGreaterThan(0);
  for (const call of calls) {
    expect(Number(flags(call.args)['--max-resolution'])).toBe(edge);
    expect(flags(call.args)['--sh-storage']).toBe('quant16-m8');
    expect(Object.fromEntries(call.environment).BRUSH_TILE_SORT_BUDGET_MIB).toBe('32');
  }
  const actual = flags(calls.at(-1)!.args);
  const resolved = project.state.brushTraining.resolved;
  expect(project.state.generationPolicy.version).toBe(9);
  expect(resolved.preset.maxResolution).toBe(edge);
  expect(project.state.brushTraining.initialResolved.preset.maxResolution).toBe(edge);
  expect(Number(actual['--total-train-iters'])).toBe(withErp ? panorama[quality].steps : ordinary[quality].steps);
  const budget = project.state.brushTraining.fineSplatBudget;
  // Independent physical-view statistics. The 92° face border overlaps its
  // neighbors; count only pixel centers in the central 90° square.
  const face = expected[quality].face;
  const focal = face / (2 * Math.tan(46 * Math.PI / 180));
  const core = Math.ceil(face / 2 + focal - .5) - Math.ceil(face / 2 - focal - .5);
  const views = project.metadata.output.registeredImages;
  const erpViews = withErp ? 3 : 0;
  const ordinaryPixels = (pixelArea ?? 0) * (views - erpViews);
  const erpPixels = erpViews * 6 * core * core;
  const ko = ordinary[quality].coefficient, ke = panorama[quality].coefficient;
  const requested = Math.round(Math.sqrt(2462476 * .063362106 * (ko * ko * ordinaryPixels + ke * ke * erpPixels) / views));
  // Unknown capacity on the ordered adapter does not clip the formula.
  expect(budget.version).toBe(3);
  expect(budget.effectivePixels).toBe(ordinaryPixels + erpPixels);
  expect(budget.registeredImages).toBe(views);
  expect(budget.meanTrackLength).toBe(views);
  expect(budget.current).toMatchObject({ ordinaryPixels, erpPixels, erpViews, erpFaces: erpViews * 6, ordinaryCoefficient: ko, erpCoefficient: ke, protection: { storage: 'quant16-m8', hardwareCap: null, memoryMib: null, effectiveMaxSplats: requested } });
  expect(budget.requestedMaxSplats).toBe(requested);
  expect(budget.trainingMaxResolution).toBe(edge);
  expect(Number(actual['--max-splats'])).toBe(requested);
  return project;
}

async function verifyGeometryRasters(project: ReturnType<NativeApp['project']>, quality: Tier, edge: number) {
  const prepared = project.state.brushTraining.geometry.prepared;
  expect(prepared.maxResolution).toBe(edge);
  const files = Object.keys(prepared.files as Record<string, string>).filter(file => file.replaceAll('\\', '/').includes('/free-space/'));
  expect(files.length).toBeGreaterThan(0);
  for (const file of files) {
    const png = await readFile(path.join(project.path, file));
    const [w, h] = [png.readUInt32BE(16), png.readUInt32BE(20)];
    const limit = expected[quality];
    const face = file.replaceAll('\\', '/').includes('/free-space/erp/');
    expect([w, h]).toEqual(face
      ? [Math.ceil(limit.face / 4), Math.ceil(limit.face / 4)]
      : [Math.ceil(limit.edge / 4), Math.ceil(limit.height / 4)]);
  }
}

for (const quality of ['fast', 'balanced', 'high'] as const) {
  const limit = expected[quality];
  for (const geometry of [false, true]) {
    test.describe(`large photos ${quality}, geometry=${geometry}`, () => {
      test.use({ scenario: { name: `resolution-photo-${quality}-${geometry}`, inputs: [photos, { ...photos, name: 'reshoot' }], geometry } });
      test('uses the real tier cap and pixel budget on generation and warm reshoot', async ({ app }) => {
        await app.chooseInputs(); await app.quality(quality); await app.generate(); await acceptSmallSets(app, 1);
        const first = await app.waitTerminal();
        const project = verifyRecipe(app, first, quality, limit.edge, false, limit.edge * limit.height);
        expect(project.state.resolutionPlan.workingWidth).toBe(2048);
        if (geometry) await verifyGeometryRasters(project, quality, limit.edge);
        await app.reshoot(); await app.chooseInputs([1]); await app.quality(quality); await app.generate();
        await app.answerReshoot('good', 'same');
        const child = await app.waitCompleted(2);
        const derived = verifyRecipe(app, child, quality, limit.edge, false, limit.edge * limit.height);
        const train = child.calls.filter(c => c.operation === 'train').at(-1)!;
        expect(train.datasetInitFiles).toEqual(['init.ply']);
        if (geometry) await verifyGeometryRasters(derived, quality, limit.edge);
      });
    });
  }
  test.describe(`large video ${quality}`, () => {
    test.use({ scenario: { name: `resolution-video-${quality}`, inputs: [clip] } });
    test('video preparation and Brush use the existing retained resolution', async ({ app }) => {
      await app.chooseInputs(); await app.quality(quality); await app.generate();
      const result = await app.waitTerminal();
      const project = verifyRecipe(app, result, quality, limit.edge, false, limit.edge * limit.height);
      expect(project.state.inputs.sources[0].workingDimensions).toEqual([limit.edge, limit.height]);
      expect(project.state.inputs.sources[0].frames.initialExtractedFrames).toBe(3);
    });
  });
  test.describe(`large ERP ${quality}`, () => {
    test.use({ scenario: { name: `resolution-erp-${quality}`, inputs: [erp] } });
    test('uses actual cube-face sizes, not sphere image width or the ordinary limit', async ({ app }) => {
      await app.chooseInputs(); await app.quality(quality); await app.generate();
      const result = await app.waitTerminal();
      const project = verifyRecipe(app, result, quality, limit.face, true);
      expect(project.state.inputs.sources[0].workingDimensions).toEqual([limit.erpWidth, limit.erpWidth / 2]);
    });
  });
  test.describe(`mixed large photos and ERP ${quality}`, () => {
    test.use({ scenario: { name: `resolution-mixed-${quality}`, inputs: [photos, erp], geometry: true } });
    test('does not clamp ordinary images to cube faces or use unrestricted original images', async ({ app }) => {
      // The real CPU cube-face conversion runs twice for this geometry
      // fixture (base and pinhole training datasets); allow the larger case
      // to finish, while still requiring a real terminal status.
      test.setTimeout(180_000);
      await app.chooseInputs([0, 1]); await app.setGeometryAssistance(true); await app.quality(quality); await app.generate();
      await expect(app.page.locator('.preflight-dialog')).toHaveCount(0);
      await expect.poll(async () => (await app.snapshot()).tasks.find(task => task.task_id === app.taskId)?.status, { timeout: 120_000 }).toMatch(/^(completed|failed|cancelled)$/);
      const result = await app.waitTerminal();
      const project = verifyRecipe(app, result, quality, limit.edge, true, limit.edge * limit.height);
      await verifyGeometryRasters(project, quality, limit.edge);
    });
  });
}

test.describe('large geometry training continuation after OOM', () => {
  test.use({ scenario: { name: 'resolution-continue', inputs: [photos], geometry: true,
    faults: [
      { operation: 'brush:train', occurrence: 1, outcome: 'oom' },
      { operation: 'brush:train', occurrence: 2, outcome: 'success', gate: 'reduced-training' },
    ],
  } });
  test('keeps the exact raster and consumed retry across interruption and restart', async ({ app }) => {
    await app.chooseInputs(); await app.setGeometryAssistance(true); await app.quality('fast'); await app.generate(); await acceptSmallSets(app, 1);
    await expect.poll(async () => (await app.snapshot()).pending).toContain('reduced-training');
    const before = await app.snapshot();
    const recipe = app.project(before).state.brushTraining;
    expect(recipe.resolved.preset).toMatchObject({ maxResolution: 1600, maxSplats: 800 });
    expect(recipe.geometry.prepared.maxResolution).toBe(1600);
    await app.cancelTask(); await app.waitTerminal('cancelled'); await app.stop(); await app.start();
    await app.continueTask(); const after = await app.waitTerminal();
    const trains = after.calls.filter(c => c.operation === 'train');
    expect(trains).toHaveLength(3);
    expect(trains.map(c => flags(c.args)['--max-resolution'])).toEqual(['1600', '1600', '1600']);
    expect(trains.slice(1).map(c => flags(c.args)['--max-splats'])).toEqual(['800', '800']);
    expect(after.calls.filter(c => c.operation === 'mapper')).toHaveLength(1);
    expect(after.calls.filter(c => c.operation === 'predict')).toHaveLength(1);
    const project = app.project(after);
    expect(project.state.brushTraining.initialResolved).toEqual(recipe.initialResolved);
    expect(project.state.brushTraining.fineSplatBudget).toEqual(recipe.fineSplatBudget);
    expect(project.state.brushTraining.oomRetryUsed).toBe(true);
    await verifyGeometryRasters(project, 'fast', 1600);
  });
});

test.describe('large geometry preparation checkpoint', () => {
  test.use({ scenario: { name: 'resolution-before-inference', inputs: [photos], geometry: true,
    faults: [{ operation: 'inference:predict', occurrence: 1, outcome: 'success', gate: 'geometry-inference' }],
  } });
  test('persists the final resolution and budget before inference and preserves them on continue', async ({ app }) => {
    await app.chooseInputs(); await app.setGeometryAssistance(true); await app.quality('balanced'); await app.generate(); await acceptSmallSets(app, 1);
    await expect.poll(async () => (await app.snapshot()).pending).toContain('geometry-inference');
    const before = await app.snapshot();
    const recipe = app.project(before).state.brushTraining;
    expect(recipe.resolved.preset.maxResolution).toBe(1920);
    expect(recipe.fineSplatBudget.trainingMaxResolution).toBe(1920);
    expect(recipe.geometry.prepared).toBeNull();
    expect(before.calls.filter(c => c.operation === 'train')).toHaveLength(0);
    await app.cancelTask(); await app.waitTerminal('cancelled'); await app.stop(); await app.start();
    await app.continueTask(); const after = await app.waitTerminal();
    const project = verifyRecipe(app, after, 'balanced', 1920, false, 1920 * 1200);
    expect(project.state.brushTraining.resolved).toEqual(recipe.resolved);
    expect(project.state.brushTraining.fineSplatBudget).toEqual(recipe.fineSplatBudget);
    expect(after.calls.filter(c => c.operation === 'mapper')).toHaveLength(1);
    await verifyGeometryRasters(project, 'balanced', 1920);
  });
});
