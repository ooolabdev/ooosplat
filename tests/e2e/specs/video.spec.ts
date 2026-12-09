import { test, expect } from '../fixtures/native';
import { flags, ordinary, panorama, brushOptions } from '../expected/recipes';
import { assertSampling } from '../expected/contracts';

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
    await app.page.locator('.shared-task-detail .more-settings-button').click();
    const fps=app.page.locator('.shared-task-detail .frame-sampling-control.disabled');
    await expect(fps.locator('.frame-sampling-head strong')).toHaveText('调整帧率');
    const gray=await fps.locator('output').evaluate(element=>getComputedStyle(element).color);
    await expect(fps.locator('.frame-sampling-head strong')).toHaveCSS('color',gray);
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
