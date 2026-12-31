import type { DesktopSnapshot } from '../../../src/lib/desktopControl';
import { expect, test, type NativeApp } from '../fixtures/native';
import { componentGpu, openProjectHistory, operationRow, stepButton } from './desktop-projects';

const desktop = (app: NativeApp): Promise<DesktopSnapshot> =>
  app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('desktop_snapshot'));

async function published(app: NativeApp, count: number) {
  await expect.poll(async () => {
    const state = await desktop(app);
    return state.active || state.settling ? [] : state.operations.map(op => op.status);
  }, { timeout: 45_000 }).toEqual(Array(count).fill('completed'));
  const { operations } = await desktop(app);
  expect(operations[0]).toMatchObject({ published: true, manualGeneration: true, kind: 'training' });
  return operations;
}

async function openAction(app: NativeApp, id: string, action: 'extract' | 'sfm', keyboard = false) {
  const row = operationRow(app, id);
  const trigger = row.locator(`:scope > button.step-retrain[data-action="${action}"]`);
  const name = action === 'extract' ? '继续重建' : '继续训练';
  await app.page.mouse.move(30, 14);
  await expect(trigger).toHaveText(name);
  await expect(trigger).toHaveCSS('opacity', '0');
  const wasExpanded = await stepButton(row).getAttribute('aria-expanded');
  const height = await row.evaluate(el => el.getBoundingClientRect().height);
  if (keyboard) {
    await stepButton(row).focus();
    await app.page.keyboard.press('Tab');
    await expect(trigger).toBeFocused();
  } else {
    await stepButton(row).hover();
  }
  await expect(trigger).toHaveCSS('opacity', '1');
  await expect(trigger).toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
  expect(await row.evaluate(el => el.getBoundingClientRect().height)).toBeCloseTo(height, 2);
  if (keyboard) await app.page.keyboard.press('Enter');
  else await trigger.click();
  const dialog = app.page.getByRole('dialog', { name, exact: true });
  await expect(dialog).toBeVisible();
  await expect(stepButton(row)).toHaveAttribute('aria-expanded', wasExpanded!);
  await expect(dialog.locator('[data-engine-stage=sfm]')).toHaveCount(action === 'extract' ? 1 : 0);
  await expect(dialog.locator('[data-engine-stage=train]')).toHaveValue('brush');
  await expect(dialog.getByRole('combobox', { name: '使用显卡' })).toBeEnabled();
  const button = dialog.getByRole('button', { name: action === 'extract' ? '开始重建并训练' : '开始训练', exact: true });
  await expect(button).toBeEnabled();
  return { dialog, button };
}

test.describe('continuing from an exact node', () => {
  test.use({
    scenario: {
      name: 'engine-branches', gpuAdapters: [componentGpu],
      inputs: [{ name: 'clip.mp4', kind: 'video', fps: 30, duration: 10, width: 160, height: 96 }]
    }
  });
  test('reuses extracted views, then an earlier reconstruction even after another branch', async ({ app }, info) => {
    await app.chooseInputs();
    await app.quality('custom');
    await app.page.locator('[data-engine=colmap] input[value=high]').check();
    await app.page.locator('[data-engine=brush] input[value=fast]').check();
    await app.generate(false);
    const first = await published(app, 3);
    const [initial, original, frames] = first;
    expect(frames.kind).toEqual('extract');
    await openProjectHistory(app, initial.projectId!);
    const frameRow = operationRow(app, frames.operationId);
    await stepButton(frameRow).click();
    await expect(stepButton(frameRow)).toHaveAttribute('aria-expanded', 'true');
    const opening = await openAction(app, frames.operationId, 'extract', true);
    await expect(opening.dialog.locator('[data-engine=colmap] input[value=high]')).toBeChecked();
    await expect(opening.dialog.locator('[data-engine=brush] input[value=fast]')).toBeChecked();
    await info.attach('continue-reconstruction-light', { body: await app.page.screenshot(), contentType: 'image/png' });
    await app.page.keyboard.press('Escape');
    await expect(opening.dialog).toHaveCount(0);
    expect((await desktop(app)).operations).toEqual(first);
    await stepButton(frameRow).click();
    const second = await openAction(app, frames.operationId, 'extract');
    await second.dialog.locator('[data-engine=colmap] input[value=fast]').check();
    await second.dialog.locator('[data-engine=brush] input[value=high]').check();
    await second.button.click();
    const [next, newSfm] = await published(app, 5);
    expect(newSfm).toMatchObject({ kind: 'sfm', projectId: initial.projectId, fromArtifact: frames.artifactId });
    expect(next.fromArtifact).toEqual(newSfm.artifactId);
    expect(newSfm.artifactId).not.toEqual(original.artifactId);
    await openProjectHistory(app, initial.projectId!);
    await expect(operationRow(app, frames.operationId)).toHaveAttribute('data-branch', 'start');
    await expect(operationRow(app, newSfm.operationId)).toHaveAttribute('data-branch', 'end');
    await app.page.setViewportSize({ width: 1100, height: 680 });
    await app.page.getByRole('button', { name: '设置', exact: true }).click();
    await app.page.getByRole('combobox', { name: '外观', exact: true }).selectOption('dark');
    await expect(app.page.locator('html')).toHaveAttribute('data-theme', 'dark');
    await app.page.getByRole('button', { name: '关闭设置', exact: true }).click();
    await app.page.locator('.zoom-trigger').click();
    for (let i = 0; i < 4; i++) await app.page.locator('.zoom-controls > button').last().click();
    await expect(app.page.locator('.zoom-trigger')).toHaveText('140%');
    await app.page.locator('.zoom-trigger').click();
    const previous = await openAction(app, original.operationId, 'sfm');
    await expect(previous.dialog.locator('[data-engine=brush] input[value=fast]')).toBeChecked();
    await expect(previous.button).toBeInViewport();
    expect(await previous.dialog.evaluate(dialog => {
      const rect = dialog.getBoundingClientRect();
      const body = dialog.querySelector('.retrain-body')!;
      return rect.left >= -1 && rect.top >= -1 && rect.right <= innerWidth + 1
        && rect.bottom <= innerHeight + 1 && body.scrollWidth <= body.clientWidth + 1;
    })).toBe(true);
    await info.attach('continue-training-dark', { body: await app.page.screenshot(), contentType: 'image/png' });
    await previous.button.click();
    const history = await published(app, 6);
    expect(history[0].fromArtifact).toEqual(original.artifactId);
    expect(history.every(item => item.projectId === initial.projectId)).toBe(true);
    const snapshot = await app.snapshot();
    expect(snapshot.calls.filter(call => call.operation === 'extract')).toHaveLength(1);
    expect(snapshot.calls.filter(call => call.operation === 'mapper')).toHaveLength(2);
    expect(snapshot.calls.filter(call => call.operation === 'train')).toHaveLength(3);
  });
});
