import { mkdir, readFile, realpath, rename, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { test, expect, type NativeApp, type Scenario, type Snapshot } from '../fixtures/native';
import { completed, json } from '../fixtures/lifecycle';
import { flags, ordinary, panorama, brushOptions } from '../expected/recipes';
import { assertSampling } from '../expected/contracts';
import {
  expandStep, expectCollapsedSteps, expectLogScope, expectStepParameter, expectTaskConfiguration,
  openSavedSampling, runSteps, stepButton,
} from './desktop-projects';

for (const quality of ['fast', 'balanced', 'high'] as const) {
  test.describe(`ordinary video ${quality}`, () => {
    test.use({ scenario: { name: `video-${quality}`, inputs: [{ name: 'clip.mp4', kind: 'video', fps: 30, duration: 10 }] } });
    test('retained FPS, exact extraction mapping and training recipe agree', async ({ app }) => {
      await app.chooseInputs(); await app.quality(quality);
      await app.page.getByRole('button', { name: '更多设置', exact: true }).click();
      await expect(app.page.locator('.frame-sampling-head output')).toHaveText(`${{ fast: 6, balanced: 8, high: 12 }[quality]} FPS`);
      await app.generate(); const snapshot = await app.waitTerminal();
      const source = app.project(snapshot).state.inputs.sources[0];
      assertSampling(source.frames, { fast: 6, balanced: 8, high: 12 }[quality], { fast: 60, balanced: 80, high: 120 }[quality]);
      expect(source.frames.initialExtractedFrames).toBe({ fast: 60, balanced: 80, high: 120 }[quality]);
      const calls = snapshot.calls.filter(c => c.operation === 'train');
      expect(calls).toHaveLength(1);
      expect(Number(flags(calls[0].args)['--total-train-iters'])).toBe(ordinary[quality].steps);
      expect(snapshot.calls.filter(c => c.operation === 'extract')).toHaveLength(1);
      expect(snapshot.calls.filter(c => c.operation === 'sequential_matcher').length).toBeGreaterThan(0);
    });
  });
  test.describe(`panorama ${quality}`, () => {
    test.use({ scenario: { name: `erp-${quality}`, inputs: [{ name: 'erp.mp4', kind: 'video', fps: 30, duration: 2, width: 128, height: 64, erp: true }] } });
    test('spherical reconstruction and six-face training use the panorama recipe', async ({ app }) => {
      await app.chooseInputs(); await app.quality(quality); await app.generate();
      const snapshot = await app.waitTerminal();
      const train = snapshot.calls.find(c => c.operation === 'train')!;
      const actual = flags(train.args), expected = panorama[quality];
      const normalized = { ...actual }; delete normalized['--export-path'];
      expect(normalized).toEqual(brushOptions(quality, true));
      expect(Number(actual['--total-train-iters'])).toBe(expected.steps);
      expect(Number(actual['--growth-grad-threshold'])).toBeCloseTo(expected.gradient, 10);
      expect(Number(actual['--growth-select-fraction'])).toBeCloseTo(expected.fraction, 10);
      expect(Number(actual['--growth-stop-iter'])).toBe(expected.stop);
      expect(app.project(snapshot).state.inputs.sources[0].names).toHaveLength(30);
      expect(Number(actual['--max-splats'])).toBe(expected.cap);
      const budget = app.project(snapshot).state.brushTraining.fineSplatBudget;
      expect(budget.version).toBe(3);
      expect(budget.current).toMatchObject({ erpViews: 30, erpFaces: 180, ordinaryPixels: 0, erpPixels: 30 * 6 * 30 * 30, erpCoefficient: expected.coefficient });
      expect(budget.meanTrackLength).toBe(30);
      expect(snapshot.calls.filter(c => c.operation === 'mapper').every(c => flags(c.args)['--Mapper.ba_global_backend'] === 'CERES')).toBe(true);
    });
  });
}
test.describe('short video', () => {
  test.use({ scenario: { name: 'short', inputs: [{ name: 'short.mp4', kind: 'video', fps: 15, duration: 1 }] } });
  test('source below 30 frames retains every frame and cannot backfill', async ({ app }) => {
    await app.chooseInputs(); await app.quality('fast'); await app.generate();
    const s = await app.waitTerminal();
    expect(app.project(s).state.inputs.sources[0].names).toHaveLength(15);
    expect(s.calls.filter(c => c.operation === 'extract')).toHaveLength(1);
  });
});

test.describe('29.97 FPS with nonzero VFR timestamps', () => {
  const timestamps = Array.from({ length: 300 }, (_, n) => 4 + n / 29.97 + (n % 2 ? .002 : 0));
  test.use({ scenario: { name: 'vfr', inputs: [{ name: 'vfr.mp4', kind: 'video', fps: 29.97, duration: 10, timestamps }] } });
  test('keeps precise source endpoint and validates actual PTS mappings', async ({ app }) => {
    await app.chooseInputs(); await app.quality('balanced');
    await app.page.getByRole('button', { name: '更多设置', exact: true }).click();
    await expect(app.page.locator('.frame-sampling-head output')).toHaveText('8 FPS');
    await expect(app.page.locator('.frame-sampling-track-row > span').last()).toHaveText('29.97 FPS');
    await app.generate(); const s = await app.waitTerminal();
    expect(app.project(s).state.inputs.sources[0].frames.initialExtractedFrames).toBe(80);
    const extraction = s.calls.find(c => c.operation === 'extract')!;
    expect(extraction.args.filter(arg => arg === 'passthrough')).toHaveLength(1);
    expect(extraction.args).toContain('-stats_enc_pre');
    await app.selectTask();
    const ref = await app.reference();
    // The collection may prepare inputs before probing this video. The last
    // extraction is the one that actually invokes FFmpeg for this source.
    const frames = runSteps(app, ref, 'extractingFrames').last();
    await expectCollapsedSteps(app);
    const config = await expectTaskConfiguration(app, ref.taskId, 'vfr.mp4', 'balanced');
    const savedRate = await openSavedSampling(config);
    await expect(savedRate).toHaveText('8 FPS');
    await expect(stepButton(frames).locator('.execution-title')).toHaveText('视频抽帧');
    const details = await expandStep(frames);
    await expect(details.locator('.step-sampling')).toContainText('8 FPS');
    await expectStepParameter(details, '抽帧频率', '8 FPS');
    await expectStepParameter(details, '抽取帧数', '80');
    await expect(details.locator('input, select, [role="slider"]')).toHaveCount(0);
    await expect(savedRate).toHaveText('8 FPS');
    const log = await expectLogScope(app, '步骤日志 · 视频抽帧');
    await expect(log).toContainText('FFmpeg 开始提取画面');
    await expect(log).not.toContainText('正在提取画面信息');
    await app.page.locator('.language-action').click();
    await expect(stepButton(frames).locator('.execution-title')).toHaveText('Video frame extraction');
    await expectStepParameter(details, 'Sampling rate', '8 FPS');
    await expectStepParameter(details, 'Frames extracted', '80');
    const englishLog = await expectLogScope(app, 'Step log · Video frame extraction');
    await expect(englishLog).toContainText('FFmpeg started extracting frames');
    await expect(englishLog).not.toContainText('FFmpeg 开始提取画面');
    await app.page.locator('.language-action').click();
    await stepButton(frames).click();
    await expectCollapsedSteps(app);
    const all = await expectLogScope(app, '任务日志');
    await expect(all).toContainText('FFmpeg 开始提取画面');
    await expect(all).toContainText('正在提取画面信息');
  });
});
test.describe('all frames', () => {
  test.use({ scenario: { name: 'all-frames', inputs: [{ name: 'all.mp4', kind: 'video', duration: 10 }] } });
  test('maximum slider value stores zero removal and preserves every source frame', async ({ app }) => {
    await app.chooseInputs();
    await app.page.getByRole('button', { name: '更多设置', exact: true }).click();
    const slider = app.page.locator('.frame-sampling-track input');
    await slider.focus(); await slider.press('End');
    await expect(app.page.locator('.frame-sampling-head output')).toHaveText('30 FPS');
    await expect(app.page.locator('.frame-sampling-foot')).toContainText('保留 100% 帧');
    await app.generate(); const s = await app.waitTerminal();
    expect(app.project(s).state.inputs.request.items[0].frameRemovalFps).toBe(0);
    expect(app.project(s).state.inputs.sources[0].names).toHaveLength(300);
  });
});

test.describe('initial video frame shortfall', () => {
  const missing = [10, 20, 30, 40, 50, 60, 70, 80, 90, 99];
  test.use({ scenario: { name: 'initial-video-shortfall', inputs: [{ name: 'shortfall.mov', kind: 'video', fps: 10, duration: 10, alpha: true, transparent: true, reportedFrameCount: 120, missingFrames: missing }] } });
  test('corrects the reported count and adopts the actual 90 paired frames without re-extraction', async ({ app }) => {
    await app.chooseInputs();
    await app.page.getByRole('button', { name: '更多设置', exact: true }).click();
    const slider = app.page.locator('.frame-sampling-track input');
    await slider.focus(); await slider.press('End');
    await app.generate(); const snapshot = await app.waitTerminal();
    const source = app.project(snapshot).state.inputs.sources[0];
    const expected = Array.from({ length: 100 }, (_, n) => n).filter(n => !missing.includes(n));
    expect(source.video.totalFrames).toBe(100);
    expect(source.frames.initialExtractedFrames).toBe(90);
    expect(source.names).toHaveLength(90);
    expect(source.frames.selectedFrames.map((frame: any) => frame.sourceFrameIndex)).toEqual(expected);
    expect(source.panoramaRecords.map((frame: any) => frame.sourceIndex)).toEqual(expected);
    expect(source.panoramaRecords.map((frame: any) => frame.pts)).toEqual(expected.map(n => n * 100_000));
    expect(snapshot.calls.filter(call => call.operation === 'timestamps')).toHaveLength(1);
    expect(snapshot.calls.filter(call => call.operation === 'extract')).toHaveLength(1);
  });
});

interface PreparedVideoSource {
  identity: string;
  originals: string[];
  names: string[];
  video: { totalFrames: number };
  frames: {
    initialExtractedFrames: number;
    hasAlpha: boolean;
    maskCount: number;
    selectedFrames: { sourceFrameIndex: number }[];
  };
  panoramaRecords: { sourceIndex: number; preparedName: string; pts: number | null; timestampSeconds: number | null }[];
}

function preparedVideo(project: ReturnType<NativeApp['project']>, name: string): PreparedVideoSource {
  const sources: PreparedVideoSource[] = project.state.inputs.sources;
  const source = sources.find(item => item.originals.some(original => path.basename(original) === name));
  if (!source) throw new Error(`Missing prepared video ${name}`);
  return source;
}

test.describe('incomplete ordinary video probe timestamps', () => {
  test.use({ scenario: {
    name: 'ordinary-video-incomplete-probe-timestamps',
    inputs: [
      {
        name: 'alpha.mov', kind: 'video', fps: 30, duration: 2, alpha: true, transparent: true,
        reportedFrameCount: 64,
        timestamps: Array.from({ length: 60 }, (_, n) => 4 + n * 0.033 + (n % 2 ? 0.007 : 0)),
        probeTimestampOverrides: { 1: { kind: 'missing' }, 8: { kind: 'unavailable' }, 14: { kind: 'seconds', seconds: 3 } },
      },
      {
        name: 'reference.mp4', kind: 'video', fps: 15, duration: 2,
        timestamps: Array.from({ length: 30 }, (_, n) => 12 + n * 0.066),
      },
    ],
    barriers: [{ id: 'reconstruction-ready', operation: 'reconstruction', boundary: 'checkpoint', task: 1 }],
  } });

  test('keeps source ordinals and alpha pairs across restart with missing and regressing PTS', async ({ app }) => {
    await app.chooseInputs([0, 1]);
    await app.quality('fast');
    await app.generate();
    const ref = await app.reference();
    const hit = await app.waitHit('reconstruction-ready');
    expect(hit.scope).toMatchObject({ taskId: ref.taskId, runId: ref.runId });
    await app.cancelTask(ref.taskId);
    const cancelled = await app.waitTerminal('cancelled', ref.taskId);
    const project = app.project(cancelled, ref.taskId);
    const alpha = preparedVideo(project, 'alpha.mov');
    const reference = preparedVideo(project, 'reference.mp4');
    const alphaIndices = [0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28,
      30, 32, 34, 36, 38, 40, 42, 44, 46, 48, 50, 52, 54, 56, 58];
    expect(project.state.inputs.sources).toHaveLength(2);
    expect(alpha.video.totalFrames).toBe(60);
    expect(alpha.frames).toMatchObject({ initialExtractedFrames: 30, hasAlpha: true, maskCount: 30 });
    expect(alpha.frames.selectedFrames.map(frame => frame.sourceFrameIndex)).toEqual(alphaIndices);
    expect(alpha.panoramaRecords.map(frame => frame.sourceIndex)).toEqual(alphaIndices);
    expect(alpha.panoramaRecords.map(frame => frame.preparedName)).toEqual(alpha.names);
    expect(alpha.panoramaRecords).toEqual(expect.arrayContaining([
      expect.objectContaining({ sourceIndex: 2, pts: 4_066_000, timestampSeconds: 4.066 }),
      expect.objectContaining({ sourceIndex: 8, pts: null, timestampSeconds: null }),
      expect.objectContaining({ sourceIndex: 10, pts: 4_330_000, timestampSeconds: 4.330 }),
      expect.objectContaining({ sourceIndex: 14, pts: null, timestampSeconds: null }),
      expect.objectContaining({ sourceIndex: 16, pts: 4_528_000, timestampSeconds: 4.528 }),
    ]));
    expect(reference.video.totalFrames).toBe(30);
    expect(reference.panoramaRecords.map(frame => frame.sourceIndex)).toEqual(Array.from({ length: 30 }, (_, n) => n));
    expect(reference.panoramaRecords[8]).toMatchObject({ sourceIndex: 8, pts: 12_528_000, timestampSeconds: 12.528 });

    const preparationOperations = ['timestamps', 'extract', 'feature_extractor', 'mapper'];
    const beforeCalls = cancelled.calls.filter(call => preparationOperations.includes(call.operation));
    expect(beforeCalls.filter(call => call.operation === 'timestamps')).toHaveLength(2);
    const extractions = beforeCalls.filter(call => call.operation === 'extract');
    expect(extractions).toHaveLength(2);
    const alphaExtraction = extractions.find(call => path.basename(call.args[call.args.indexOf('-i') + 1]) === 'alpha.mov');
    if (!alphaExtraction) throw new Error('Missing alpha extraction');
    const statsIndex = alphaExtraction.args.indexOf('-stats_enc_pre');
    expect(statsIndex).toBeGreaterThanOrEqual(0);
    const stats = alphaExtraction.args[statsIndex + 1];
    const mapFile = path.join(path.dirname(stats), 'frame-extraction-map.json');
    const extraction = await json(mapFile);
    expect(extraction).toMatchObject({ mappingValid: true, outputFrameCount: 30, outputMaskCount: 30 });
    expect(extraction.emittedFrames.map((frame: { sourceFrameIndex: number }) => frame.sourceFrameIndex)).toEqual(alphaIndices);
    expect(extraction.emittedFrames[4]).toMatchObject({ outputSequence: 4, sourceFrameIndex: 8, inputPts: 4_264_000 });
    expect(extraction.emittedFrames[7]).toMatchObject({ outputSequence: 7, sourceFrameIndex: 14, inputPts: 4_462_000 });
    expect(extraction.emittedMasks).toEqual(extraction.emittedFrames);
    expect(beforeCalls.filter(call => call.operation === 'mapper')).toHaveLength(1);

    await app.stop();
    await app.start();
    const next = await app.continueTask(ref.taskId);
    expect(next.runId).not.toBe(ref.runId);
    const done = await completed(app, ref.taskId);
    const restored = app.project(done, ref.taskId);
    for (const [name, before] of [['alpha.mov', alpha], ['reference.mp4', reference]] as const) {
      expect(preparedVideo(restored, name)).toMatchObject({
        identity: before.identity, names: before.names, frames: before.frames, panoramaRecords: before.panoramaRecords,
      });
    }
    expect(await json(mapFile)).toEqual(extraction);
    expect(done.calls.filter(call => preparationOperations.includes(call.operation))).toEqual(beforeCalls);
  });
});

test.describe('incomplete ERP probe timestamps', () => {
  test.use({ scenario: { name: 'erp-video-incomplete-probe-timestamps', inputs: [
    { name: 'erp.mp4', kind: 'video', fps: 30, duration: 2, width: 128, height: 64, erp: true,
      probeTimestampOverrides: { 1: { kind: 'missing' } } },
  ] } });

  test('rejects an ERP timeline with a missing timestamp outside the selected frames', async ({ app }) => {
    await app.chooseInputs();
    await app.quality('fast');
    await app.generate();
    const snapshot = await app.waitTerminal('failed');
    const probes = snapshot.calls.filter(call => call.engine === 'ffprobe' && call.operation === 'timestamps');
    expect(probes).toHaveLength(1);
    expect(probes[0].outcome).toBe('success');
    expect(app.task(snapshot).error).toMatchObject({ failed_stage: 'extractingFrames' });
    expect(snapshot.calls.filter(call => ['extract', 'feature_extractor', 'mapper', 'train'].includes(call.operation))).toHaveLength(0);
  });
});

const frozenVideoName = 'frozen-shortfall.mov';
const frozenVideoFixture = {
  inputs: [{
    name: frozenVideoName, kind: 'video', fps: 20, duration: 2,
    missingFrames: [5, 15, 25, 35],
    probeTimestampOverrides: { 8: { kind: 'unavailable' } },
  }],
  barriers: [{ id: 'adopted-frames', operation: 'prepared', boundary: 'checkpoint', task: 1 }],
} satisfies Pick<Scenario, 'inputs' | 'barriers'>;
const adoptedIndices = [
  0, 1, 2, 3, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 18, 19, 20, 21,
  22, 23, 24, 26, 27, 28, 29, 30, 31, 32, 33, 34, 36, 37, 38, 39,
];

function videoPreparationCalls(snapshot: Snapshot) {
  return snapshot.calls.filter(call =>
    (call.engine === 'ffprobe' && ['probe', 'timestamps'].includes(call.operation))
    || (call.engine === 'ffmpeg' && call.operation === 'extract'));
}

function extractionArg(args: string[], option: string) {
  const index = args.indexOf(option);
  if (index < 0 || !args[index + 1]) throw new Error('Missing extraction argument ' + option);
  return args[index + 1];
}

async function ownedExistingPath(app: NativeApp, file: string) {
  const resolved = await realpath(file);
  const relative = path.relative(await realpath(app.root), resolved);
  if (!relative || path.isAbsolute(relative) || relative === '..' || relative.startsWith('..' + path.sep)) {
    throw new Error('Path is outside this test fixture: ' + file);
  }
  return resolved;
}

async function holdAdoptedVideoFrame(app: NativeApp) {
  await app.chooseInputs();
  await app.quality('fast');
  await app.page.getByRole('button', { name: '更多设置', exact: true }).click();
  const slider = app.page.locator('.frame-sampling-track input');
  await slider.focus();
  await slider.press('End');
  await app.generate();
  const ref = await app.reference();
  const prepared = await app.waitHit('adopted-frames');
  expect(prepared.scope).toMatchObject({ taskId: ref.taskId, runId: ref.runId });
  await app.cancelTask(ref.taskId);
  const before = await app.waitTerminal('cancelled', ref.taskId);
  const project = app.project(before, ref.taskId);
  const frozen = preparedVideo(project, frozenVideoName);
  expect(project.state.inputs.prepared).toBe(true);
  expect((await json(path.join(project.path, 'state.json'))).inputs).toEqual(project.state.inputs);
  expect(frozen.frames.initialExtractedFrames).toBe(36);
  expect(frozen.frames.selectedFrames.map(frame => frame.sourceFrameIndex)).toEqual(adoptedIndices);
  expect(frozen.panoramaRecords.map(frame => frame.sourceIndex)).toEqual(adoptedIndices);
  const missing = frozen.panoramaRecords.find(frame => frame.sourceIndex === 8);
  if (!missing) throw new Error('Missing adopted frame 8');
  expect(missing).toMatchObject({ pts: null, timestampSeconds: null });
  expect(path.basename(missing.preparedName)).toBe(missing.preparedName);

  const calls = videoPreparationCalls(before);
  const extractions = calls.filter(call => call.engine === 'ffmpeg');
  expect(extractions).toHaveLength(1);
  expect(calls.filter(call => call.operation === 'timestamps')).toHaveLength(1);
  const stats = extractionArg(extractions[0].args, '-stats_enc_pre');
  const map = await json(path.join(path.dirname(stats), 'frame-extraction-map.json'));
  expect(map).toMatchObject({
    mappingValid: true, plannedCount: 40, outputFrameCount: 36, missingSourceIndices: [5, 15, 25, 35],
  });

  await app.stop();
  const evidence = path.join(await realpath(app.root), 'frozen-video-evidence');
  await mkdir(evidence);
  const frame = await ownedExistingPath(app, path.join(project.path, 'work/frames', missing.preparedName));
  const frameBytes = await readFile(frame);
  const heldFrame = path.join(evidence, 'adopted-frame-8.jpg');
  await rename(frame, heldFrame);
  await expect(readFile(frame)).rejects.toMatchObject({ code: 'ENOENT' });
  expect(await readFile(heldFrame)).toEqual(frameBytes);
  return { ref, frozen, calls, frame, heldFrame, frameBytes, evidence };
}

test.describe('frozen ordinary video recovery with intact input', () => {
  test.use({ scenario: {
    ...frozenVideoFixture,
    name: 'frozen-shortfall-frame-recovery',
    barriers: [...frozenVideoFixture.barriers,
      { id: 'recovered-extraction', operation: 'ffmpeg:extract', boundary: 'written', task: 1, occurrence: 2 }],
  } });

  test('restores missing adopted video frames from the frozen shortfall selection', async ({ app }) => {
    const held = await holdAdoptedVideoFrame(app);
    await app.start();
    const resumed = await app.continueTask(held.ref.taskId);
    expect(resumed.runId).not.toBe(held.ref.runId);
    const hit = await app.waitHit('recovered-extraction');
    expect(hit.scope).toMatchObject({ taskId: resumed.taskId, runId: resumed.runId });
    const extraction = (await app.snapshot()).calls.find(call => call.sequence === hit.evidence.sequence);
    if (!extraction) throw new Error('Missing recovery FFmpeg invocation');
    expect(extraction).toMatchObject({ engine: 'ffmpeg', operation: 'extract' });
    expect(await realpath(extractionArg(extraction.args, '-i'))).toBe(await realpath(held.frozen.originals[0]));
    const script = await readFile(extractionArg(extraction.args, '-filter_script:v'), 'utf8');
    const requested = Array.from(script.matchAll(/eq\(n\\,(\d+)\)/g), match => Number(match[1]));
    expect(requested.sort((a, b) => a - b)).toEqual(adoptedIndices);
    const stats = await readFile(extractionArg(extraction.args, '-stats_enc_pre'), 'utf8');
    const emitted = stats.trimEnd().split(/\r?\n/).map(row => row.split('\t').slice(0, 2).map(Number));
    expect(emitted).toEqual(adoptedIndices.map((sourceIndex, outputSequence) => [outputSequence, sourceIndex]));

    await app.releaseHit(hit);
    const done = await completed(app, held.ref.taskId);
    const restored = preparedVideo(app.project(done, held.ref.taskId), frozenVideoName);
    expect(restored).toMatchObject({
      identity: held.frozen.identity, frames: held.frozen.frames, names: held.frozen.names,
      panoramaRecords: held.frozen.panoramaRecords,
    });
    const calls = videoPreparationCalls(done);
    expect(calls.filter(call => call.engine === 'ffprobe')).toEqual(held.calls.filter(call => call.engine === 'ffprobe'));
    expect(calls.filter(call => call.engine === 'ffmpeg').map(call => [call.sequence, call.outcome])).toEqual([
      ...held.calls.filter(call => call.engine === 'ffmpeg').map(call => [call.sequence, call.outcome]),
      [extraction.sequence, 'success'],
    ]);
    expect(await readFile(held.frame)).toEqual(held.frameBytes);
    expect(await readFile(held.heldFrame)).toEqual(held.frameBytes);
  });
});

test.describe('frozen ordinary video recovery with replaced input', () => {
  test.use({ scenario: { ...frozenVideoFixture, name: 'frozen-shortfall-changed-input' } });

  test('rejects frozen video recovery when the original input identity changes', async ({ app }) => {
    const held = await holdAdoptedVideoFrame(app);
    const source = await ownedExistingPath(app, path.join(app.root, 'fixtures', frozenVideoName));
    expect(await realpath(held.frozen.originals[0])).toBe(source);
    const original = await readFile(source);
    const heldInput = path.join(held.evidence, 'original-input.mov');
    await rename(source, heldInput);
    // The saved material identity includes file size. Change it at the same path.
    await writeFile(source, Buffer.concat([original, Buffer.from('\nreplaced E2E input')]), { flag: 'wx' });
    expect((await readFile(source)).length).toBeGreaterThan(original.length);

    await app.start();
    const resumed = await app.continueTask(held.ref.taskId);
    expect(resumed.runId).not.toBe(held.ref.runId);
    const failed = await app.waitTerminal('failed', held.ref.taskId);
    expect(app.task(failed, held.ref.taskId).error).toMatchObject({
      code: 'pipeline_failed', message: expect.stringContaining('INPUT_CHANGED'),
    });
    expect(videoPreparationCalls(failed)).toEqual(held.calls);
    await expect(readFile(held.frame)).rejects.toMatchObject({ code: 'ENOENT' });
    expect(await readFile(held.heldFrame)).toEqual(held.frameBytes);
    expect(await readFile(heldInput)).toEqual(original);
  });
});
