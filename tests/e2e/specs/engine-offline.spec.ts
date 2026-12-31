import { constants } from 'node:fs';
import { copyFile, mkdir, mkdtemp, readFile, readdir, realpath, rmdir, stat, statfs, unlink, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { expect, test, type NativeApp } from '../fixtures/native';
import { componentGpu } from './desktop-projects';

test.use({ scenario: { name: 'offline-engines', inputs: [{ name: 'photos', kind: 'images' }], gpuAdapters: [componentGpu] } });

async function invoke(app: NativeApp, command: string, args: Record<string, unknown> = {}) {
  return app.page.evaluate(async ({ command, args }) => {
    try { return await (window as any).__TAURI_INTERNALS__.invoke(command, args); }
    catch (error) { return { error }; }
  }, { command, args });
}

async function settings(app: NativeApp) {
  const { page } = app;
  await page.getByRole('button', { name: '设置', exact: true }).click();
  await page.locator('#settings-tab-components').click();
  const panel = page.locator('#settings-panel-components');
  await panel.locator('.part-choice').filter({ hasText: '相机重建' }).click();
  await expect(panel.locator('.part-batch')).toBeEnabled();
  return panel;
}

async function pick(app: NativeApp, ...answers: (boolean | string | null)[]) {
  await app.page.evaluate(values => (window as any).__e2eDialogResults.push(...values), answers);
}

test('the Windows component share works without an update server and never auto-downloads', async ({ app }) => {
  const catalog = await invoke(app, 'component_catalog', { refresh: false });
  const update = await invoke(app, 'check_app_update', { force: true });
  expect(update.release).toBeNull();
  expect(catalog.bundledDownload).toMatchObject({
    quark: expect.stringMatching(/^https:\/\/pan\.quark\.cn\/s\/[A-Za-z0-9]+$/),
    quarkCode: null,
  });
  expect(update.componentDownload).toEqual(catalog.bundledDownload);
  const panel = await settings(app);
  await expect(panel).not.toContainText('组件链接暂未提供');
  for (const label of ['智能抠图', '目标识别']) {
    await panel.locator('.part-choice').filter({ hasText: label }).click();
    const open = panel.getByRole('button', { name: '前往夸克网盘下载' });
    await expect(open).toBeEnabled();
    await expect(panel.getByRole('alert')).toHaveCount(0);
    await open.click();
    // The isolated host deliberately refuses to launch an external browser.
    await expect(panel.getByRole('alert')).toContainText('组件链接暂未提供');
    await expect(panel.locator('.part-batch')).toBeEnabled();
  }
  expect(await readdir(path.join(app.root, 'app-data'))).not.toContain('engine-components');
  expect(await invoke(app, 'desktop_snapshot')).toMatchObject({ active: null, operations: [] });
});

test('manual delivery handles incomplete and unrelated files without activation', async ({ app }) => {
  const source = path.join(app.root, '网盘下载');
  await mkdir(source);
  await writeFile(path.join(source, 'gpu-runtime (1).ooc'), 'partial');
  await writeFile(path.join(source, 'flashsfm.ooc.part'), 'partial');
  await writeFile(path.join(source, 'instantgs（2）.OOC'), 'incomplete');
  await writeFile(path.join(source, 'index.json'), '{"url":"https://example.invalid"}');
  const panel = await settings(app);
  const flash = panel.locator('[data-component="flashsfm"]');
  await expect(panel).not.toContainText('组件链接暂未提供');
  await expect(flash.locator('.part-quark')).toBeVisible();
  expect(await flash.locator('.part-quark').isEnabled()).toBe(
    await flash.getByRole('button', { name: '导入离线包' }).isEnabled());
  await expect(flash.locator('.part-packages')).toContainText('gpu-runtime.ooc');
  await expect(flash.locator('.part-packages')).toContainText('flashsfm.ooc');
  expect(await invoke(app, 'open_component_share', { id: 'flashsfm' }))
    .toMatchObject({ error: { code: 'COMPONENT_SHARE_UNAVAILABLE', message: '测试环境不打开外部网页' } });
  expect(await invoke(app, 'manage_component', { action: 'install', id: 'flashsfm' }))
    .toMatchObject({ error: { code: 'COMPONENT_OFFLINE_ONLY' } });
  await pick(app, source);
  await panel.locator('.part-batch').click();
  const dialog = panel.locator('dialog.part-import-dialog');
  await expect(dialog).toBeVisible();
  await expect(dialog.locator('[data-package="gpu-runtime"]')).toContainText('文件大小不符');
  await expect(dialog.locator('[data-package="instantgs"]')).toContainText('文件大小不符');
  await expect(dialog.locator('[data-package="flashsfm"]')).toContainText('未找到');
  await expect(dialog.locator('input:enabled')).toHaveCount(0);
  await expect(dialog.locator('.part-primary')).toBeDisabled();
  await app.page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect(panel).toBeVisible();
  await expect(panel.locator('.part-batch')).toBeFocused();
  await pick(app, source, true);
  await flash.getByRole('button', { name: '导入离线包' }).click();
  await expect(panel.getByRole('alert')).toContainText('gpu-runtime.ooc 大小不符');
  await panel.locator('.part-choice').filter({ hasText: '视频读取' }).click();
  await expect(panel.locator('.parts-detail').getByRole('switch')).toHaveCount(0);
  await expect(panel.locator('[data-component="ffmpeg"]')).toContainText('随应用安装');
  await expect(panel.getByRole('alert')).toHaveCount(0);
  await panel.locator('.part-choice').filter({ hasText: '智能抠图' }).click();
  await pick(app, source, true);
  await panel.locator('.part-add-button').click();
  await panel.locator('.part-options').getByRole('button', { name: '导入离线包' }).click();
  await expect(panel.getByRole('alert')).toContainText('缺少 sam.ooc');
  await panel.locator('.part-choice').filter({ hasText: '目标识别' }).click();
  await expect(panel.getByRole('alert')).toHaveCount(0);
  const root = (await invoke(app, 'component_catalog', { refresh: false })).root;
  expect(await invoke(app, 'import_component_packages', { path: source, ids: ['flashsfm'], expectedRoot: root }))
    .toMatchObject({ error: { code: 'COMPONENT_MISSING', details: { packageId: 'gpu-runtime' } } });
  expect(await invoke(app, 'import_component_packages', { path: source, ids: ['gpu-runtime'], expectedRoot: app.root }))
    .toMatchObject({ error: { code: 'COMPONENT_LOCATION_CHANGED' } });
  expect(await readFile(path.join(source, 'gpu-runtime (1).ooc'), 'utf8')).toBe('partial');
  expect(await readdir(path.join(app.root, 'app-data'))).not.toContain('engine-components');
  expect(await invoke(app, 'desktop_snapshot')).toMatchObject({ active: null, operations: [] });
});

const modelSource = process.env.OOOSPLAT_MASK_PACKAGES_QA;
if (modelSource) {
  test('real mask archives: batch import without a runtime, restart and re-import a single model', async ({ app }) => {
    test.setTimeout(180_000);
    const dir = await realpath(modelSource);
    const disk = await statfs(app.root);
    expect(disk.bavail * disk.bsize).toBeGreaterThan(3 * 1024 ** 3);
    const source = await mkdtemp(path.join(app.root, '离线模型-'));
    const names = ['sam', 'dino'];
    const copies: string[] = [];
    try {
      for (const id of names) {
        const file = await realpath(path.join(dir, id + '.ooc'));
        expect(path.dirname(file)).toBe(dir);
        const local = path.join(source, id + (id === 'sam' ? ' (1).ooc' : '.ooc'));
        await copyFile(file, local, constants.COPYFILE_EXCL);
        copies.push(local);
      }
      const panel = await settings(app);
      const choose = async (label: string) => panel.locator('.part-choice').filter({ hasText: label }).click();
      await choose('智能抠图');
      await pick(app, source);
      await panel.locator('.part-batch').click();
      const dialog = panel.locator('.part-import-dialog');
      await expect(dialog.locator('input:checked')).toHaveCount(2, { timeout: 40_000 });
      await expect(dialog.locator('[data-package="gpu-runtime"] input')).not.toBeChecked();
      await dialog.locator('.part-primary').click();
      await expect(panel.locator('.part-success')).toContainText('Grounding DINO', { timeout: 75_000 });
      await expect(panel.locator('[data-component="sam"]')).toContainText('已安装');
      await choose('视频读取');
      await expect(panel.locator('.part-success')).toHaveCount(0);
      await choose('目标识别');
      await expect(panel.locator('[data-component="dino"]')).toContainText('已安装');
      await expect(panel.locator('.part-success')).toHaveCount(0);
      await app.stop();
      await app.start();
      const reopened = await settings(app);
      await reopened.locator('.part-choice').filter({ hasText: '智能抠图' }).click();
      await pick(app, true);
      await reopened.locator('.part-remove').click();
      await expect(reopened.locator('.part-add-button')).toBeEnabled({ timeout: 15_000 });
      await pick(app, source, true);
      await reopened.locator('.part-add-button').click();
      await reopened.locator('.part-options').getByRole('button', { name: '导入离线包' }).click();
      await expect(reopened.locator('[data-component="sam"]')).toContainText('已安装', { timeout: 45_000 });
      expect(await readdir(path.join(app.root, 'app-data'))).not.toContain('engine-components');
      const models = await invoke(app, 'desktop_mask_models');
      for (const id of names) expect(models).toContainEqual(
        expect.objectContaining({ model: expect.objectContaining({ id }), state: 'installed' }));
    } finally {
      for (const model of await invoke(app, 'desktop_mask_models')) {
        if (model.state !== 'missing' && names.includes(model.model.id)) {
          await invoke(app, 'remove_mask_model', { id: model.model.id, revision: model.model.version });
        }
      }
      for (const target of copies) await unlink(target);
      await rmdir(source);
    }
  });
}

// Explicit opt-in: use the exact four archives pinned by this test build.
// Source files never reach the WebView or the installation IPC directly.
const archiveSource = process.env.OOOSPLAT_OFFLINE_BATCH_QA;
if (archiveSource) {
  test('real archives: select, import, restart, reuse the runtime and remove within one isolated profile', async ({ app }) => {
    test.setTimeout(480_000);
    const ids = ['gpu-runtime', 'flashsfm', 'instantgs', 'vggt-mu'];
    const cache = await realpath(path.resolve('.cache'));
    const archives = await realpath(archiveSource);
    expect(archives.startsWith(cache + path.sep), 'Use pre-staged QA packages, not a live user folder').toBe(true);
    const catalog = () => invoke(app, 'component_catalog', { refresh: false });
    const initial = await catalog();
    const packages = initial.items.filter((p: { id: string }) => ids.includes(p.id));
    expect(packages).toHaveLength(4);
    const disk = await statfs(app.root);
    const bytes = packages.reduce((n: number, p: { downloadBytes: number; requiredBytes: number }) =>
      n + p.downloadBytes + p.requiredBytes, 0);
    expect(disk.bavail * disk.bsize, 'Free disk required for a private copy and installation').toBeGreaterThan(bytes + 2 * 1024 ** 3);
    const source = await mkdtemp(path.join(app.root, '云盘-'));
    const copies: string[] = [];
    try {
      for (const id of ids) {
        const name = id === 'flashsfm' ? 'FlashSfM (1).OOC' : id + '.ooc';
        const target = path.join(source, name);
        const file = await realpath(path.join(archives, id + '.ooc'));
        expect(path.dirname(file)).toBe(archives);
        await copyFile(file, target, constants.COPYFILE_EXCL);
        copies.push(target);
      }
      const panel = await settings(app);
      await pick(app, source);
      await panel.locator('.part-batch').click();
      const dialog = panel.locator('dialog.part-import-dialog');
      await expect(dialog).toBeVisible({ timeout: 120_000 });
      await expect(dialog.locator('input:checked')).toHaveCount(4);
      await expect(dialog.locator('[data-package="gpu-runtime"] input')).toBeDisabled();
      await expect(dialog.locator('[data-package="flashsfm"]')).toContainText('FlashSfM (1).OOC');
      await dialog.locator('[data-package="instantgs"] input').uncheck();
      await expect(dialog.locator('input:checked')).toHaveCount(3);
      await dialog.locator('.part-primary').click();
      await expect(panel.locator('.part-import-progress')).toBeVisible();
      await expect(panel.locator('.part-success')).toContainText('FlashSfM', { timeout: 240_000 });
      await expect(panel.locator('.part-success')).not.toContainText('InstantGS');
      await expect(panel.getByRole('alert')).toHaveCount(0);
      await app.stop();
      await app.start();
      const rebooted = await catalog();
      for (const id of ids) expect(rebooted.items.find((p: { id: string }) => p.id === id))
        .toMatchObject({ installed: id !== 'instantgs', invalid: false });
      // The next folder deliberately contains no runtime. The client must reuse it.
      const train = await settings(app);
      await train.locator('.part-choice').filter({ hasText: '模型训练' }).click();
      const row = train.locator('[data-component="instantgs"]');
      await expect(row.locator('.part-packages')).not.toContainText('gpu-runtime.ooc');
      const next = await mkdtemp(path.join(app.root, '再导入-'));
      const only = path.join(next, 'instantgs.ooc');
      await copyFile(path.join(source, 'instantgs.ooc'), only, constants.COPYFILE_EXCL);
      try {
        await pick(app, next, true);
        await row.getByRole('button', { name: '导入离线包' }).click();
        await expect(train.locator('.part-success')).toContainText('InstantGS', { timeout: 30_000 });
        await expect(train.locator('.part-success')).not.toContainText('GPU runtime');
      } finally {
        await unlink(only);
        await rmdir(next);
      }
      expect((await catalog()).items.filter((p: { id: string; installed: boolean }) => ids.includes(p.id) && p.installed))
        .toHaveLength(4);
      expect(await invoke(app, 'manage_component', { id: 'gpu-runtime', action: 'remove' }))
        .toMatchObject({ error: { code: 'COMPONENT_IN_USE' } });
      expect(await invoke(app, 'desktop_snapshot')).toMatchObject({ active: null, operations: [] });
      for (const [i, id] of ids.entries()) {
        expect((await stat(copies[i])).size).toBe(packages.find((p: { id: string }) => p.id === id).downloadBytes);
      }
    } finally {
      // Clean up only this test's installed generations and private copies.
      for (const id of [...ids].reverse()) {
        await invoke(app, 'manage_component', { id, action: 'remove' }).catch(() => undefined);
      }
      for (const target of copies) await unlink(target);
      await rmdir(source);
    }
    expect((await catalog()).items.filter((p: { id: string; installed: boolean }) => ids.includes(p.id) && p.installed))
      .toEqual([]);
  });
}
