import { stat } from 'node:fs/promises';
import path from 'node:path';
import { completed, generate, sha } from '../fixtures/lifecycle';
import { test, expect, type NativeApp, type Snapshot } from '../fixtures/native';

const nativeState = (app: NativeApp, command: 'is_decorated' | 'is_resizable' | 'is_maximized' | 'is_minimized') =>
  app.page.evaluate(command => (window as any).__TAURI_INTERNALS__.invoke(`plugin:window|${command}`, { label: 'main' }), command);

test('engine status stays compact and row diagnostics are independent of the component shortcut', async ({ app }) => {
  const trigger = app.page.locator('.topbar .engine-summary');
  const panel = app.page.locator('.engine-diagnostics-panel');
  const components = app.page.locator('#settings-panel-components');
  await trigger.hover();
  await expect(panel).toBeVisible();
  await expect(panel.locator('.engine-diagnostics-item')).toHaveCount(5);
  await expect(panel.locator('.engine-item-diagnostics')).toHaveCount(0);
  expect(await panel.evaluate(el => el instanceof HTMLElement && el.scrollHeight <= el.clientHeight && el.offsetHeight <= 215)).toBe(true);
  const colmap = panel.locator('section[aria-label="COLMAP"]');
  const row = colmap.getByRole('button');
  await row.click();
  await expect(row).toHaveAttribute('aria-expanded', 'true');
  await expect(colmap.locator('.engine-item-path dd')).toContainText(/colmap/i);
  await expect(colmap.locator('.engine-item-detail')).toBeVisible();
  await expect(panel.locator('.engine-item-diagnostics')).toHaveCount(1);
  await expect(components).toHaveCount(0);
  await row.press('Space');
  await expect(row).toHaveAttribute('aria-expanded', 'false');
  await row.press('Enter');
  await expect(row).toHaveAttribute('aria-expanded', 'true');
  await row.press('Escape');
  await expect(trigger).toBeFocused();
  await expect(panel).toHaveCount(0);
  await trigger.hover();
  await expect(panel).toBeVisible();
  await expect(panel.locator('.engine-item-diagnostics')).toHaveCount(0);
  await trigger.click();
  await expect(panel).toHaveCount(0);
  await expect(components).toBeVisible();
});

test('one titlebar retains native window actions, scaled layout and preview controls', async ({ app }, info) => {
  const header = app.page.locator('.topbar');
  const controls = header.locator('.window-controls');
  const language = header.locator('.language-action');
  const settings = (locale: 'zh-CN' | 'en') => header.getByRole('button', { name: locale === 'zh-CN' ? '设置' : 'Settings', exact: true });
  const engine = header.locator('.engine-summary');
  await expect(header).toHaveCount(1);
  await expect(controls.getByRole('button')).toHaveCount(3);
  await expect(header.locator('.brand-name')).toHaveText('OOOSplat');
  await expect(header.locator('.version-tag')).not.toContainText('LOCAL');
  await expect(header.locator('.brand-mark, .brand-lockup img')).toHaveCount(0);
  expect(await nativeState(app, 'is_decorated')).toBe(false);
  expect(await nativeState(app, 'is_resizable')).toBe(true);
  const assertLayout = async (locale: 'zh-CN' | 'en' = 'zh-CN') => {
    const { scale, ...layout } = await header.evaluate(element => {
      const headerRect = element.getBoundingClientRect();
      const brand = element.querySelector('.brand-lockup')!.getBoundingClientRect();
      const actions = element.querySelector('.topbar-actions')!.getBoundingClientRect();
      const buttons = element.querySelector('.window-controls')!.getBoundingClientRect();
      const frame = element.closest('.interface-frame')!;
      const scale = Number.parseFloat(getComputedStyle(frame).getPropertyValue('--ui-scale'));
      const frameRect = frame.getBoundingClientRect();
      const workspace = frame.querySelector('.workspace')!.getBoundingClientRect();
      const taskTitle = frame.querySelector('.control-pane > .pane-header > h1')!.getBoundingClientRect();
      return { scale, fits: brand.left >= headerRect.left - 1 && brand.right <= actions.left + 1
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
    const icons = await Promise.all([language, settings(locale), engine].map(button => button.evaluate(element => {
      const bounds = element.getBoundingClientRect();
      const glyph = element.querySelector('svg')!.getBoundingClientRect();
      return { left: bounds.left, right: bounds.right, width: bounds.width, height: bounds.height,
        glyphWidth: glyph.width, glyphHeight: glyph.height };
    })));
    for (const icon of icons) {
      expect(Math.abs(icon.width - 32 * scale)).toBeLessThan(1);
      expect(Math.abs(icon.height - 32 * scale)).toBeLessThan(1);
      expect(Math.abs(icon.glyphWidth - 16 * scale)).toBeLessThan(1);
      expect(Math.abs(icon.glyphHeight - 16 * scale)).toBeLessThan(1);
    }
    expect(Math.abs(icons[1].left - icons[0].right - 4 * scale)).toBeLessThan(1);
    expect(Math.abs(icons[2].left - icons[1].right - 4 * scale)).toBeLessThan(1);
  };
  await assertLayout();
  await info.attach('integrated-titlebar', { body:await app.page.screenshot(), contentType:'image/png' });
  await expect(header.locator('.update-notice-action')).toHaveCount(0);
  await expect(language).toHaveAccessibleName(/\S/);
  await expect(engine).toHaveAttribute('data-engines-ready', 'true');
  await expect(engine).toHaveAccessibleName('引擎就绪');
  const beforeKeyboard = await nativeState(app, 'is_maximized');
  await language.press('Enter');
  await expect(app.page.locator('html')).toHaveAttribute('lang', 'en');
  await expect(engine).toHaveAccessibleName('Engines ready');
  await assertLayout('en');
  await language.focus();
  await app.page.keyboard.press('Tab');
  await expect(settings('en')).toBeFocused();
  await app.page.keyboard.press('Enter');
  const settingsDialog = app.page.getByRole('dialog', { name: 'Settings', exact: true });
  await expect(settingsDialog).toBeVisible();
  await settingsDialog.getByRole('button', { name: 'Close settings', exact: true }).press('Enter');
  await expect(settingsDialog).toHaveCount(0);
  await language.press('Enter');
  await expect(app.page.locator('html')).toHaveAttribute('lang', 'zh-CN');
  await settings('zh-CN').focus();
  await app.page.keyboard.press('Tab');
  await expect(engine).toBeFocused();
  await expect(engine).toHaveAttribute('aria-expanded', 'true');
  await expect(header.locator('.engine-diagnostics-panel')).toBeVisible();
  await app.page.keyboard.press('Escape');
  await expect(engine).toBeFocused();
  await expect(engine).toHaveAttribute('aria-expanded', 'false');
  expect(await nativeState(app, 'is_maximized')).toBe(beforeKeyboard);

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

test('keeps a local project alias across refresh and restart and restores the original name', async ({ app }, info) => {
  const { taskId } = await generate(app);
  const before = await completed(app, taskId);
  const task = app.task(before, taskId);
  const project = app.project(before, taskId);
  const original: string = project.metadata.name;
  const alias = '门厅 Sample A-01 · 样片';
  const row = () => app.page.locator(`.project-row[data-task-id="${taskId}"]`);
  const title = (name: string) => row().getByRole('button', { name, exact: true });
  const input = () => row().getByRole('textbox', { name: '记录名称', exact: true });
  const rename = () => row().getByRole('button', { name: '重命名', exact: true });
  const save = () => row().getByRole('button', { name: '保存', exact: true });
  const cancel = () => row().locator('.record-name-editor').getByRole('button', { name: '取消', exact: true });
  const storedAlias = () => app.page.evaluate(id => localStorage.getItem('ooo-splat-project-alias-v1:' + id), task.project_id);
  const detail = () => app.page.locator('.control-pane > .pane-header').getByRole('heading', { level: 1 });
  const taskCalls = (snapshot: Snapshot) => snapshot.calls.filter(call => call.scope?.taskId === taskId && call.engine !== 'publication');
  const files = ['project.json', 'state.json', 'final.ply'].map(file => path.join(project.path, file));
  files.push(path.join(app.root, 'app-data', 'tasks.json'));
  const fingerprints = () => Promise.all(files.map(async file => ({
    sha256: await sha(file), modifiedMs: (await stat(file)).mtimeMs,
  })));
  const originalFiles = await fingerprints();
  const assertIdentity = async () => {
    const snapshot = await app.snapshot();
    expect(app.task(snapshot, taskId)).toEqual(task);
    expect(app.project(snapshot, taskId)).toEqual(project);
    expect(taskCalls(snapshot)).toEqual(taskCalls(before));
    expect(await fingerprints()).toEqual(originalFiles);
  };

  await app.selectTask(taskId);
  await expect(title(original)).toBeVisible();
  await expect(detail()).toHaveText(original);
  await expect(rename()).toBeVisible();
  await title(original).press('F2');
  await expect(input()).toBeFocused();
  await expect(input()).toHaveValue(original);
  await expect.poll(() => input().evaluate(element => {
    const field = element as HTMLInputElement;
    return [field.selectionStart, field.selectionEnd];
  })).toEqual([0, original.length]);
  await input().fill(`  ${alias}  `);
  await expect(detail()).toHaveText(original);
  await input().press('Enter');
  await expect(title(alias)).toBeFocused();
  await expect(detail()).toHaveText(alias);

  // Wait for the actual catalog response to replace the listing in the frontend.
  const refreshed = await app.page.evaluateHandle(async () => {
    const storeModule = '/src/stores/appStore.ts';
    const { useAppStore } = await import(storeModule);
    const previous = useAppStore.getState().projects;
    return () => useAppStore.getState().projects !== previous;
  });
  try {
    await app.page.getByRole('button', { name: '刷新', exact: true }).click();
    await expect.poll(() => refreshed.evaluate(changed => changed())).toBe(true);
  } finally {
    await refreshed.dispose();
  }
  await expect(title(alias)).toBeVisible();
  await expect(detail()).toHaveText(alias);
  await assertIdentity();

  await app.stop();
  await app.start();
  await app.selectTask(taskId);
  await expect(title(alias)).toBeVisible();
  await expect(detail()).toHaveText(alias);
  await assertIdentity();
  await info.attach('project-alias-after-restart', { body: await app.page.screenshot(), contentType: 'image/png' });

  await rename().click();
  await expect(row().locator('.record-name-editor button')).toHaveCount(2);
  await expect(input()).toHaveValue(alias);
  await input().fill('点击外部放弃');
  await detail().click();
  await expect(input()).toHaveCount(0);
  await expect(title(alias)).toBeVisible();
  await expect(title(alias)).not.toBeFocused();
  await expect(detail()).toHaveText(alias);
  expect(await storedAlias()).toBe(JSON.stringify(alias));

  await rename().click();
  await expect(input()).toHaveValue(alias);
  await input().fill('移出焦点放弃');
  await input().press('Tab');
  await expect(save()).toBeFocused();
  await save().press('Tab');
  await expect(cancel()).toBeFocused();
  await expect(input()).toHaveValue('移出焦点放弃');
  await cancel().press('Tab');
  await expect(input()).toHaveCount(0);
  await expect(title(alias)).not.toBeFocused();
  expect(await storedAlias()).toBe(JSON.stringify(alias));
  await assertIdentity();

  await rename().click();
  await expect(input()).toHaveValue(alias);
  await input().fill(original);
  await expect(detail()).toHaveText(alias);
  await save().click();
  await expect(title(original)).toBeFocused();
  await expect(detail()).toHaveText(original);
  expect(await storedAlias()).toBeNull();
  await app.page.reload();
  await expect(app.page.locator('.workspace[data-history-ready="true"]')).toBeVisible();
  await app.selectTask(taskId);
  await expect(title(original)).toBeVisible();
  await expect(detail()).toHaveText(original);
  await assertIdentity();
});
