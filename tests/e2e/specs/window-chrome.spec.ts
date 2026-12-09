import { test, expect, type NativeApp } from '../fixtures/native';

const nativeState = (app: NativeApp, command: 'is_decorated' | 'is_resizable' | 'is_maximized' | 'is_minimized') =>
  app.page.evaluate(command => (window as any).__TAURI_INTERNALS__.invoke(`plugin:window|${command}`, { label: 'main' }), command);

test('one titlebar retains native window actions, scaled layout and preview controls', async ({ app }, info) => {
  const header = app.page.locator('.topbar');
  const controls = header.locator('.window-controls');
  await expect(header).toHaveCount(1);
  await expect(controls.getByRole('button')).toHaveCount(3);
  await expect(header.locator('.brand-name')).toHaveText('OOOSplat');
  await expect(header.locator('.version-tag')).not.toContainText('LOCAL');
  await expect(header.locator('.brand-mark, .brand-lockup img')).toHaveCount(0);
  expect(await nativeState(app, 'is_decorated')).toBe(false);
  expect(await nativeState(app, 'is_resizable')).toBe(true);
  const assertLayout = async () => {
    const layout = await header.evaluate(element => {
      const headerRect = element.getBoundingClientRect();
      const brand = element.querySelector('.brand-lockup')!.getBoundingClientRect();
      const actions = element.querySelector('.topbar-actions')!.getBoundingClientRect();
      const buttons = element.querySelector('.window-controls')!.getBoundingClientRect();
      const frame = element.closest('.interface-frame')!;
      const scale = Number.parseFloat(getComputedStyle(frame).getPropertyValue('--ui-scale'));
      const frameRect = frame.getBoundingClientRect();
      const workspace = frame.querySelector('.workspace')!.getBoundingClientRect();
      const taskTitle = frame.querySelector('.control-pane > .pane-header > h1')!.getBoundingClientRect();
      return { fits: brand.left >= headerRect.left - 1 && brand.right <= actions.left + 1
        && actions.right <= buttons.left + 1 && buttons.right <= headerRect.right + 1,
        clickable: [...element.querySelectorAll('.window-controls button')].every(button => {
          const bounds = button.getBoundingClientRect();
          return bounds.width >= 28 && bounds.height >= 38 * scale - 1;
        }),
        standardHeight: Math.abs(headerRect.height - 40 * scale) < 1,
        brandAligned: Math.abs(brand.left - taskTitle.left) < 1,
        backgroundMatches: getComputedStyle(element).backgroundColor === getComputedStyle(frame.querySelector('.control-pane')!).backgroundColor,
        verticalFits: [brand, actions, buttons].every(bounds => bounds.top >= headerRect.top - 1 && bounds.bottom <= headerRect.bottom + 1),
        workspaceFills: Math.abs(workspace.top - headerRect.bottom) < 1 && Math.abs(workspace.bottom - frameRect.bottom) < 1 };
    });
    expect(layout).toEqual({ fits: true, clickable: true, standardHeight: true, brandAligned: true, backgroundMatches: true, verticalFits: true, workspaceFills: true });
  };
  await assertLayout();
  await info.attach('integrated-titlebar', { body:await app.page.screenshot(), contentType:'image/png' });
  await app.page.locator('.zoom-trigger').click();
  for (let n=0; n<4; n++) await app.page.locator('.zoom-controls > button').last().click();
  await expect(app.page.locator('.zoom-trigger')).toHaveText('140%');
  await assertLayout();
  for (let n=0; n<6; n++) await app.page.locator('.zoom-controls > button').first().click();
  await expect(app.page.locator('.zoom-trigger')).toHaveText('80%');
  await assertLayout();
  await app.page.locator('.zoom-reset').click();
  await app.page.locator('.zoom-trigger').click();

  if (await nativeState(app, 'is_maximized')) await controls.getByRole('button', { name:'还原', exact:true }).click();
  await expect.poll(() => nativeState(app, 'is_maximized')).toBe(false);
  await controls.getByRole('button', { name:'最大化', exact:true }).click();
  await expect.poll(() => nativeState(app, 'is_maximized')).toBe(true);
  await controls.getByRole('button', { name:'还原', exact:true }).click();
  await expect.poll(() => nativeState(app, 'is_maximized')).toBe(false);
  // Tauri's real drag-region handler owns double-click maximize. Dispatch its
  // second mouse-down directly to avoid moving the machine's physical cursor.
  await header.locator('.titlebar-drag-space').dispatchEvent('mousedown', { button:0, detail:2, bubbles:true });
  await expect.poll(() => nativeState(app, 'is_maximized')).toBe(true);
  await controls.getByRole('button', { name:'还原', exact:true }).click();
  await expect.poll(() => nativeState(app, 'is_maximized')).toBe(false);

  await app.chooseInputs(); await app.quality('fast'); await app.generate(); await app.waitTerminal();
  await app.page.locator(`.project-row[data-task-id="${app.taskId}"] .preview-link`).click();
  const preview = app.page.locator('.preview-header');
  await expect(preview).toBeVisible({ timeout:30_000 });
  await expect(header).toHaveCount(0);
  await expect(preview.locator('.window-controls button')).toHaveCount(3);
  await preview.locator('.window-controls').getByRole('button', { name:'最大化', exact:true }).click();
  await expect.poll(() => nativeState(app, 'is_maximized')).toBe(true);
  await preview.locator('.window-controls').getByRole('button', { name:'还原', exact:true }).click();
  await expect.poll(() => nativeState(app, 'is_maximized')).toBe(false);
  await preview.locator('.window-controls').getByRole('button', { name:'关闭', exact:true }).click();
  await expect.poll(() => app.process?.exitCode, { timeout:15_000 }).toBe(0);
});

test('the caption minimizes the owned native window', async ({ app }) => {
  expect(await nativeState(app, 'is_minimized')).toBe(false);
  await app.page.locator('.topbar .window-controls').getByRole('button', { name:'最小化', exact:true }).click();
  await expect.poll(() => nativeState(app, 'is_minimized')).toBe(true);
});
