import { expect, test } from '../fixtures/native';
import { componentGpu } from './desktop-projects';

const photos = { name: '摄影样本', kind: 'images' as const, width: 160, height: 96 };

for (const sample of [
  { name: 'alpha', input: { ...photos, count: 12, alpha: true, transparent: true }, offer: 'input', reason: /透明通道/ },
  { name: 'unvalidated', input: { ...photos, count: 18 }, offer: 'device', reason: /8\.6.*8\.9/ },
  { name: 'missing', input: { ...photos, count: 29 }, offer: 'missing', reason: /组件管理/ },
  { name: 'thirty', input: { ...photos, count: 30 }, offer: undefined, reason: undefined },
] as const) {
  test.describe('small sample: ' + sample.name, () => {
    test.use({ scenario: {
      name: 'engine-eligibility-' + sample.name, inputs: [sample.input],
      gpuAdapters: [{ ...componentGpu, computeCapability: sample.offer === 'device' ? '8.9' : '8.6' }],
      gpuMemoryMib: [sample.offer === 'device' ? 24576 : 8192],
    } });
    test('only actionable suggestions, and the original preset stays available', async ({ app }) => {
      await app.chooseInputs();
      await app.quality('fast');
      await app.generate();
      const dialog = app.page.getByRole('dialog', { name: '图片数量较少' });
      if (sample.offer) {
        const advice = dialog.locator('.preflight-vggt');
        await expect(advice).toHaveAttribute('data-offer', sample.offer);
        await expect(advice).toContainText(sample.reason);
        await expect(advice.locator('ol, .use-vggt')).toHaveCount(0);
        await expect(advice.locator('.manage-vggt')).toHaveCount(sample.offer === 'missing' ? 1 : 0);
        expect((await app.snapshot()).tasks).toHaveLength(0);
        if (sample.offer === 'input') {
          await dialog.getByRole('button', { name: '取消' }).click();
          await expect(dialog).toHaveCount(0);
          expect((await app.snapshot()).tasks).toHaveLength(0);
          return;
        }
        await dialog.getByRole('checkbox').check();
        await dialog.locator('.primary-action').click();
      }
      await app.waitCompleted(1);
      await expect(dialog).toHaveCount(0);
      expect((await app.snapshot()).tasks).toMatchObject([{ status: 'completed', quality: 'fast' }]);
    });
  });
}
