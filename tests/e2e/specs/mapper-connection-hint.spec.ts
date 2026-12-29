import { test, expect } from '../fixtures/native';
import {
  expandStep, expectCollapsedSteps, expectStepParameter, expectTaskConfiguration, lastRunStep,
  openSavedSampling, runSteps, stepTimeline,
} from './desktop-projects';

for (const outcome of ['mapper_bad_pair', 'geometry', 'io'] as const) {
  test.describe(`terminal mapper failure: ${outcome}`, () => {
    test.use({ scenario: { name: `mapper-hint-${outcome}`, inputs: [{ name: 'photos', kind: 'images' }],
      faults: [1, 2, 3, 4].map(occurrence => ({ operation: 'colmap:mapper', occurrence, outcome })) } });
    test('only shows a run-bound proven pair, not a guessed failed pair', async ({ app }) => {
      await app.chooseInputs(); await app.quality('fast'); await app.generate();
      const failed = await app.waitTerminal('failed');
      expect(failed.calls.filter(call => call.operation === 'train')).toHaveLength(0);
      const panel = app.page.locator('.failure-guidance-dialog .mapper-connection-hint');
      const task = app.task(failed);
      // Verify the local command independently of the failure UI.
      const hint = await app.page.evaluate(({taskId, runId}) => (window as any).__TAURI_INTERNALS__.invoke('get_mapper_connection_hint', {taskId, runId}), {taskId: task.task_id, runId: task.run_id});
      if (outcome === 'mapper_bad_pair') {
        expect(hint).toMatchObject({ taskId: task.task_id, runId: task.run_id, kind: 'initialization', views: [ { name: 'image-0000.png' }, { name: 'image-0001.png' } ] });
        await expect(panel).toBeVisible();
        await expect(panel.locator('img')).toHaveCount(2);
        await expect(panel).toContainText('尝试使用这两张画面建立场景未成功。');
        await expect.poll(() => panel.locator('img').evaluateAll(images => images.every(img => (img as HTMLImageElement).naturalWidth > 0))).toBe(true);
      } else {
        expect(hint).toBeNull(); await expect(panel).toHaveCount(0);
      }
    });
  });
}

test.describe('first confirmed video connection gap', () => {
  test.use({ scenario: { name: 'video-multiple-gaps', inputs: [{ name: 'clip.mp4', kind: 'video', fps: 10, duration: 1, timestamps: Array.from({length: 10}, (_, i) => i / 10) }],
    faults: [ { operation: 'colmap:sequential_matcher', occurrence: 1, outcome: 'disconnected_matches' },
      ...[1, 2, 3, 4].map(occurrence => ({ operation: 'colmap:mapper', occurrence, outcome: 'geometry' as const })) ] } });
  test('uses actual source timestamps and the first attempted gap between disconnected components', async ({ app }) => {
    await app.chooseInputs(); await app.quality('fast');
    // Hold the real JPEG decode so the loading state can be asserted without
    // relying on a slow machine or changing the native engine's evidence.
    await app.page.evaluate(() => {
      const decode = HTMLImageElement.prototype.decode;
      let release!: () => void;
      const gate = new Promise<void>(resolve => { release = resolve; });
      HTMLImageElement.prototype.decode = function () {
        return this.src.startsWith('data:image/jpeg;base64,') ? gate.then(() => decode.call(this)) : decode.call(this);
      };
      (window as Window & { releaseMapperThumbnails?: () => void }).releaseMapperThumbnails = () => {
        HTMLImageElement.prototype.decode = decode;
        release();
      };
    });
    const firstVisibleFrame = app.page.evaluate(() => new Promise<{count:number; ready:boolean}>(resolve => {
      const sample = () => {
        const dialog = document.querySelector('.failure-guidance-dialog');
        if (dialog && dialog.getBoundingClientRect().width > 0 && getComputedStyle(dialog).visibility !== 'hidden') {
          const images = [...dialog.querySelectorAll<HTMLImageElement>('.mapper-connection-hint img')];
          resolve({count:images.length,ready:images.every(image=>image.complete && image.naturalWidth > 0)});
        } else requestAnimationFrame(sample);
      };
      requestAnimationFrame(sample);
    }));
    try {
      await app.generate();
      const loading = app.page.locator('.failure-guidance-loading');
      await expect(loading).toBeVisible({ timeout: 30_000 });
      await expect(loading).toHaveText('');
      await expect(loading.locator('svg.spin')).toBeVisible();
      await expect(loading).toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
      await expect(loading).toHaveCSS('box-shadow', 'none');
      await expect(app.page.locator('.failure-guidance-loading-backdrop')).toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
      await expect(app.page.locator('.failure-guidance-loading-backdrop')).toHaveCSS('backdrop-filter', 'blur(3px)');
      await expect(app.page.locator('.failure-guidance-dialog')).toHaveCount(0);
      await expect(app.page.locator('.failure-guidance-backdrop')).toBeFocused();
      await app.page.keyboard.press('Tab');
      await expect(app.page.locator('.failure-guidance-backdrop')).toBeFocused();
    } finally {
      await app.page.evaluate(() => (window as Window & { releaseMapperThumbnails?: () => void }).releaseMapperThumbnails?.());
    }
    const failed = await app.waitTerminal('failed');
    const task = app.task(failed);
    const hint = await app.page.evaluate(({taskId, runId}) => (window as any).__TAURI_INTERNALS__.invoke('get_mapper_connection_hint', {taskId, runId}), { taskId: task.task_id, runId: task.run_id });
    expect(hint).toMatchObject({ kind: 'gap', views: [{ name: 'clip.mp4', timestampMs: 200 }, { name: 'clip.mp4', timestampMs: 300 }] });
    const panel = app.page.locator('.failure-guidance-dialog .mapper-connection-hint');
    await expect(app.page.locator('.failure-guidance-loading')).toHaveCount(0);
    await expect(panel).toContainText('建议在两处拍摄位置之间补拍连续、相互重叠的画面。');
    await expect(panel.locator('img')).toHaveCount(2);
    expect(await firstVisibleFrame).toEqual({count:2,ready:true});
    expect(failed.calls.filter(c => c.operation === 'train')).toHaveLength(0);
  });
});

test.describe('successful Mapper process with rejected intrinsics', () => {
  test.use({ scenario: { name: 'mapper-exit-zero-rejection', inputs: [{ name: 'clip.mp4', kind: 'video', fps: 10, duration: 1, timestamps: Array.from({length: 10}, (_, i) => i / 10) }],
    faults: [ { operation: 'colmap:mapper', occurrence: 1, outcome: 'mapper_rejected_success' },
      ...[2,3,4].map(occurrence => ({ operation: 'colmap:mapper', occurrence, outcome: 'geometry' as const })) ] } });
  test('preserves the first explicit pair when the exit-0 model is rejected and later attempts have no pair', async ({ app }) => {
    await app.chooseInputs(); await app.quality('fast'); await app.generate();
    const failed = await app.waitTerminal('failed');
    const task = app.task(failed);
    const mapperCalls = failed.calls.filter(c => c.operation === 'mapper');
    expect(mapperCalls).toHaveLength(4);
    expect(mapperCalls[0].outcome).toBe('success');
    expect(failed.calls.filter(c => c.operation === 'train')).toHaveLength(0);
    const hint = await app.page.evaluate(({taskId, runId}) => (window as any).__TAURI_INTERNALS__.invoke('get_mapper_connection_hint', {taskId, runId}), {taskId: task.task_id, runId: task.run_id});
    expect(hint).toMatchObject({taskId: task.task_id, runId: task.run_id, kind: 'initialization', views: [{name:'clip.mp4'}, {name:'clip.mp4'}]});
    const dialog = app.page.locator('.failure-guidance-dialog');
    await expect(dialog.locator('.mapper-connection-hint img')).toHaveCount(2);
    await expect(app.page.locator('.failure-guidance-backdrop')).toBeFocused();
    await app.page.keyboard.press('Enter');
    await expect(dialog).toBeVisible();
    await expect(dialog.getByRole('button', { name: '继续生成', exact: true })).toHaveCount(0);
    const close = dialog.locator('.failure-guidance-actions .primary');
    await expect(close).toHaveText('关闭');
    await close.click();
    await expect(dialog).toHaveCount(0);
    await app.selectTask(task.task_id);
    const detail = app.page.locator('.shared-task-detail');
    await expect(detail.getByRole('button', { name: '继续生成', exact: true })).toBeVisible();
    await expect(detail.locator('.task-failure-detail .mapper-connection-hint img')).toHaveCount(2);
    await expect(detail.locator('.task-failure-detail')).toContainText('尝试使用这两张画面建立场景未成功。');
    const error=detail.locator('.task-failure-detail > .detail-error');
    await expect(error).toHaveCSS('border-top-color','rgba(0, 0, 0, 0)');
    await expect(error).toHaveCSS('border-bottom-color','rgba(0, 0, 0, 0)');
    const ref = { taskId: task.task_id, runId: task.run_id };
    await expect(lastRunStep(app, ref)).toHaveAttribute('data-stage', 'reconstructing');
    await expect(lastRunStep(app, ref)).toHaveAttribute('data-status', 'failed');
    await expectCollapsedSteps(app);
    await expect(stepTimeline(app).locator('li.pending[data-stage="trainingSplats"] > button')).toBeDisabled();
    await expect(runSteps(app, ref, 'trainingSplats')).toHaveCount(0);
    const config = await expectTaskConfiguration(app, task.task_id, 'clip.mp4', 'fast');
    expect(await detail.evaluate(element => {
      const banner = element.querySelector('.task-failure-detail')!;
      const divider = element.querySelector('.project-configuration-detail > .form-section')!;
      const timeline = element.querySelector('.live-process .project-executions')!;
      return banner.getBoundingClientRect().bottom <= divider.getBoundingClientRect().top
        && getComputedStyle(divider).borderTopColor !== 'rgba(0, 0, 0, 0)'
        && divider.getBoundingClientRect().bottom <= timeline.getBoundingClientRect().top;
    })).toBe(true);
    await expect(config.locator('.generation-gpu-value')).toContainText('E2E GPU 0');
    const savedRate = await openSavedSampling(config);
    const frames = await expandStep(runSteps(app, ref, 'extractingFrames').last());
    const rate = app.project(failed).state.inputs.sources[0].frames.samplingFps;
    expect(rate).toBeGreaterThan(0);
    await expect(savedRate).toHaveText(`${rate} FPS`);
    await expect(frames.locator('.step-sampling')).toContainText(`${rate} FPS`);
    await expectStepParameter(frames, '抽帧频率', `${rate} FPS`);
    await expect(frames.locator('input, select, [role="slider"]')).toHaveCount(0);
    await expect(detail).not.toContainText('错误分类为启发式判断');
  });
});

test.describe('successful recovery after an invalid successful Mapper', () => {
  test.use({ scenario: { name: 'mapper-exit-zero-recovery', inputs: [{ name: 'photos-with-a-very-long-historical-task-title', kind: 'images' }],
    faults: [{ operation: 'colmap:mapper', occurrence: 1, outcome: 'mapper_rejected_success' }] } });
  test('continues a valid seed result without a failure hint', async ({app}) => {
    await app.chooseInputs(); await app.quality('fast'); await app.generate();
    const completed = await app.waitTerminal('completed');
    const task = app.task(completed);
    expect(completed.calls.filter(c => c.operation === 'mapper').length).toBeGreaterThan(1);
    expect(completed.calls.filter(c => c.operation === 'train')).toHaveLength(1);
    const hint = await app.page.evaluate(({taskId, runId}) => (window as any).__TAURI_INTERNALS__.invoke('get_mapper_connection_hint', {taskId, runId}), {taskId: task.task_id, runId: task.run_id});
    expect(hint).toBeNull();
    await app.selectTask(task.task_id);
    await expectTaskConfiguration(app, task.task_id, 'photos-with-a-very-long-historical-task-title', 'fast');
    const training = runSteps(app, { taskId: task.task_id, runId: task.run_id }, 'trainingSplats');
    const details = await expandStep(training);
    await expect(app.page.locator('.shared-task-detail .generation-hardware-states')).toHaveCount(0);
    await expect(app.page.locator('.mapper-connection-hint')).toHaveCount(0);
    await expect(details.locator('.step-notes')).toContainText('E2E GPU 0');
    const state = app.page.locator('.control-pane > .pane-header > .run-state');
    await expect(state).toHaveCSS('white-space', 'nowrap');
    await expect(state).toHaveCSS('flex-shrink', '0');
  });
});
