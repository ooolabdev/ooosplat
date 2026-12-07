import { test, expect } from '../fixtures/native';

for (const outcome of ['mapper_bad_pair', 'geometry', 'io'] as const) {
  test.describe(`terminal mapper failure: ${outcome}`, () => {
    test.use({ scenario: { name: `mapper-hint-${outcome}`, inputs: [{ name: 'photos', kind: 'images' }],
      faults: [1, 2, 3, 4].map(occurrence => ({ operation: 'colmap:mapper', occurrence, outcome })) } });
    test('only shows a run-bound proven pair, not a guessed failed pair', async ({ app }) => {
      await app.chooseInputs(); await app.quality('fast'); await app.generate();
      const failed = await app.waitTerminal('failed');
      expect(failed.calls.filter(call => call.operation === 'train')).toHaveLength(0);
      const panel = app.page.locator('.mapper-connection-hint');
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
    await app.chooseInputs(); await app.quality('fast'); await app.generate();
    const failed = await app.waitTerminal('failed');
    const task = app.task(failed);
    const hint = await app.page.evaluate(({taskId, runId}) => (window as any).__TAURI_INTERNALS__.invoke('get_mapper_connection_hint', {taskId, runId}), { taskId: task.task_id, runId: task.run_id });
    expect(hint).toMatchObject({ kind: 'gap', views: [{ name: 'clip.mp4', timestampMs: 200 }, { name: 'clip.mp4', timestampMs: 300 }] });
    const panel = app.page.locator('.mapper-connection-hint');
    await expect(panel).toContainText('建议在两处拍摄位置之间补拍连续、相互重叠的画面。');
    await expect(panel.locator('img')).toHaveCount(2);
    expect(failed.calls.filter(c => c.operation === 'train')).toHaveLength(0);
  });
});
