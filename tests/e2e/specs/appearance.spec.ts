import { mkdir, readFile, rmdir } from 'node:fs/promises';
import path from 'node:path';
import { test, expect, type NativeApp } from '../fixtures/native';

async function openAppearance(app: NativeApp) {
  await app.page.getByRole('button', { name: '设置', exact: true }).click();
  return app.page.getByRole('combobox', { name: '外观', exact: true });
}

async function expectStartupTheme(app: NativeApp, scheme: 'light' | 'dark', background: number[]) {
  await expect.poll(() => app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('e2e_startup_appearance'))).toEqual({
    pageScheme: scheme,
    windowTheme: scheme,
    visibleBeforeShow: false,
    background,
  });
  await expect.poll(() => app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('plugin:window|is_visible', { label: 'main' }))).toBe(true);
  await expect(app.page.locator('html')).toHaveAttribute('data-theme', scheme);
  await expect(app.page.locator('body')).toHaveCSS('background-color', `rgb(${background.slice(0, 3).join(', ')})`);
}

test('the topbar shares the task detail panel background in both themes', async ({ app }) => {
  const expectMatchedBackground = async (theme: 'light' | 'dark', color: string) => {
    await expect(app.page.locator('html')).toHaveAttribute('data-theme', theme);
    await expect(app.page.locator('.control-pane')).toHaveCSS('background-color', color);
    await expect(app.page.locator('.topbar')).toHaveCSS('background-color', color);
  };
  await expectMatchedBackground('light', 'rgb(247, 248, 250)');
  const appearance = await openAppearance(app);
  await appearance.selectOption('dark');
  await expectMatchedBackground('dark', 'rgb(20, 23, 29)');
  await appearance.selectOption('light');
  await expectMatchedBackground('light', 'rgb(247, 248, 250)');
});

test('appearance switches by keyboard and restores dark before the Windows window is shown', async ({ app }, info) => {
  await expectStartupTheme(app, 'light', [238, 241, 245, 255]);
  await app.chooseInputs();
  await expect(app.page.locator('.material-item')).toHaveCount(1);
  await info.attach('light-workspace', { body: await app.page.screenshot(), contentType: 'image/png' });

  const appearance = await openAppearance(app);
  await expect(appearance).toHaveValue('light');
  await appearance.focus();
  await appearance.press('ArrowDown');
  await expect(appearance).toHaveValue('dark');
  await expect(appearance).toBeFocused();
  await expect(app.page.locator('html')).toHaveCSS('color-scheme', 'dark');
  // The settings rail uses --paper; the body is the raised dialog surface.
  const settings = app.page.getByRole('dialog', { name: '设置中心', exact: true });
  await expect(settings.locator('.settings-rail')).toHaveCSS('background-color', 'rgb(24, 27, 33)');
  await expect(settings).toHaveCSS('background-color', 'rgb(28, 32, 40)');
  await expect.poll(() => app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('plugin:window|theme', { label: 'main' }))).toBe('dark');
  expect(JSON.parse(await readFile(path.join(app.root, 'app-data', 'appearance.json'), 'utf8'))).toEqual({ mode: 'dark' });
  await info.attach('dark-settings', { body: await app.page.screenshot(), contentType: 'image/png' });

  await app.page.getByRole('button', { name: '关闭设置', exact: true }).click();
  await expect(app.page.locator('.material-item')).toHaveCount(1);
  await info.attach('dark-workspace', { body: await app.page.screenshot(), contentType: 'image/png' });
  await app.stop();
  await app.start();
  await expectStartupTheme(app, 'dark', [16, 18, 22, 255]);
  await expect(await openAppearance(app)).toHaveValue('dark');
});

test('appearance keeps the committed choice after a failed save and uses the Windows theme in system mode', async ({ app }) => {
  const preference = path.join(app.root, 'app-data', 'appearance.json');
  await mkdir(preference, { recursive: true });
  const appearance = await openAppearance(app);
  const settings = app.page.getByRole('dialog', { name: '设置中心', exact: true });
  await appearance.selectOption('dark');
  await expect(settings.getByRole('alert')).toHaveText('无法保存外观设置，请重试。');
  await expect(appearance).toHaveValue('light');
  await expect(app.page.locator('html')).toHaveAttribute('data-theme', 'light');
  const currentWindowTheme = () => app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('plugin:window|theme', { label: 'main' }));
  expect(await currentWindowTheme()).toBe('light');
  await rmdir(preference);

  await appearance.selectOption('system');
  await expect(appearance).toHaveValue('system');
  await expect(settings.getByRole('alert')).toHaveCount(0);
  const nativeTheme = await currentWindowTheme();
  expect(['light', 'dark']).toContain(nativeTheme);
  await expect(app.page.locator('html')).toHaveAttribute('data-theme', nativeTheme);
  expect(JSON.parse(await readFile(preference, 'utf8'))).toEqual({ mode: 'system' });

  // Force the opposite window theme first so returning to system mode changes
  // the native theme and delivers a real event without changing OS settings.
  const opposite = nativeTheme === 'dark' ? 'light' : 'dark';
  await appearance.selectOption(opposite);
  await expect(appearance).toHaveValue(opposite);
  await expect.poll(currentWindowTheme).toBe(opposite);
  const events = await app.page.evaluateHandle(async () => {
    const received: string[] = [];
    const api = (window as any).__TAURI_INTERNALS__;
    await api.invoke('plugin:event|listen', {
      event: 'appearance-system-changed',
      target: { kind: 'AnyLabel', label: 'main' },
      handler: api.transformCallback(({ payload }: { payload: string }) => { received.push(payload); }),
    });
    return received;
  });
  await appearance.selectOption('system');
  await expect(appearance).toHaveValue('system');
  await expect.poll(() => events.jsonValue()).toContain(nativeTheme);
  await expect(app.page.locator('html')).toHaveAttribute('data-theme', nativeTheme);
});
