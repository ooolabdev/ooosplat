import { readdir, stat } from 'node:fs/promises';
import path from 'node:path';
import type { Locator } from '@playwright/test';
import { expect, test, type NativeApp } from '../fixtures/native';
import { componentGpu } from './desktop-projects';

const images = [{ name: '引擎样本', kind: 'images' as const, count: 32, width: 160, height: 96 }];
test.use({ scenario: { name: 'component-unsupported', inputs: images } });

async function invoke(app: NativeApp, command: string, args: Record<string, unknown> = {}) {
  return app.page.evaluate(async ({ command, args }) => {
    try { return await (window as any).__TAURI_INTERNALS__.invoke(command, args); }
    catch (error) { return { error }; }
  }, { command, args });
}

async function cli(app: NativeApp, args: string[], code = 0) {
  const result = await app.runCli(['--json', ...args], 'ooosplat-e2e');
  expect(result.code, result.output).toBe(code);
  return JSON.parse(code ? result.stderr : result.stdout);
}

async function pristine(app: NativeApp) {
  const data = await readdir(path.join(app.root, 'app-data'));
  expect(data).not.toContain('engine-components');
  expect(data).not.toContain('component-storage.json');
  expect(await invoke(app, 'desktop_snapshot')).toMatchObject({ active: null, operations: [] });
}

async function customQuality(app: NativeApp) {
  const { page } = app;
  const group = page.getByRole('radiogroup', { name: '生成质量', exact: true });
  await expect(page.locator('.engine-toggle')).toHaveCount(0);
  await expect(page.getByRole('button', { name: '引擎设置' })).toHaveCount(0);
  await expect(group.getByRole('radio')).toHaveCount(4);
  await expect(group.getByRole('radio').locator('strong')).toHaveText(['快速', '平衡', '精细', '自定义']);
  await expect(page.locator('select[data-engine-stage]')).toHaveCount(0);
  await app.quality('custom');
  await expect(group.getByRole('radio', { checked: true }).locator('strong')).toHaveText('自定义');
  const panel = page.locator('.engine-panel');
  await expect(panel.locator('section[data-engine]')).toHaveCount(2);
  const sfm = panel.locator('select[data-engine-stage="sfm"]');
  const train = panel.locator('select[data-engine-stage="train"]');
  await expect(sfm).toHaveAccessibleName('相机重建');
  await expect(train).toHaveAccessibleName('模型训练');
  await expect(sfm).toHaveValue('colmap');
  await expect(train).toHaveValue('brush');
  await expect(panel.locator('textarea, [data-option]')).toHaveCount(0);
  await expect(panel.locator('.engine-fine-toggle')).toHaveCount(2);
  return { panel, sfm, train };
}

async function preciseControls(section: Locator, name: '重建质量' | '训练质量') {
  const choices = ['快速', '平衡', '精细'];
  const options = section.getByRole('radiogroup', { name, exact: true }).getByRole('radio');
  await expect(options).toHaveCount(3);
  for (const [index, label] of choices.entries()) await expect(options.nth(index)).toHaveAccessibleName(label);
  await expect(options.nth(1)).toBeChecked();
  const toggle = section.locator('.engine-fine-toggle');
  await expect(toggle).toHaveText('精确调整');
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  await expect(section.locator('[data-option]')).toHaveCount(0);
  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-expanded', 'true');
  const reset = section.locator('.engine-reset');
  await expect(reset).toHaveCount(0);
  return { options, reset, toggle };
}

test('discovery, desktop navigation and a driver refusal cannot transfer a package', async ({ app }) => {
  const catalog = await cli(app, ['component', 'list']);
  expect(catalog).not.toHaveProperty('root');
  expect(catalog).not.toHaveProperty('modelStorage');
  expect(catalog).not.toHaveProperty('bundledDownload');
  expect(catalog.items.map((item: any) => item.id)).toEqual(expect.arrayContaining([
    'flashsfm', 'vggt-mu', 'instantgs', 'gpu-runtime', 'sam', 'dino', 'moge', 'brush', 'colmap', 'ffmpeg'
  ]));
  for (const item of catalog.items) {
    expect(item.compatibility).not.toHaveProperty('detectedGpus');
    expect(item.description.zh.trim().length).toBeGreaterThan(5);
    expect(item.description.en.trim().length).toBeGreaterThan(5);
    if (!['flashsfm', 'vggt-mu', 'instantgs', 'gpu-runtime'].includes(item.id)) continue;
    expect(item).toMatchObject({ usable: false, installed: false, compatibility: {
      reason: 'COMPONENT_DRIVER_UNVALIDATED', compatibleGpus: []
    } });
    expect(await invoke(app, 'manage_component', { id: item.id, action: 'install' }))
      .toMatchObject({ error: { code: 'COMPONENT_DRIVER_UNVALIDATED' } });
    expect(await invoke(app, 'open_component_share', { id: item.id }))
      .toMatchObject({ error: { code: 'COMPONENT_DRIVER_UNVALIDATED' } });
  }
  expect(await cli(app, ['component', 'install', 'flashsfm'])).toMatchObject({
    requiresApproval: true, status: 'awaitingUser', component: 'sfm'
  });
  const panel = app.page.locator('#settings-panel-components');
  await expect(panel).toBeVisible();
  await expect(panel.locator('.part-batch')).toBeDisabled();
  for (const id of ['colmap', 'flashsfm', 'vggt-mu']) {
    const card = panel.locator('[data-component="' + id + '"]');
    await expect(card).toBeVisible();
    await expect(card.locator('.part-description')).not.toBeEmpty();
    if (id !== 'colmap') {
      await expect(card.locator('.part-warning').first()).toBeVisible();
      await expect(card.locator('.part-actions button:enabled')).toHaveCount(0);
    }
  }
  await panel.locator('.part-storage-link').click();
  await expect(panel.locator('.part-runtime')).not.toHaveAttribute('open');
  await panel.locator('.part-runtime summary').click();
  await expect(panel.locator('[data-component="gpu-runtime"]')).toBeVisible();
  await panel.locator('.part-choice').filter({ hasText: '智能抠图' }).click();
  await expect(panel.locator('.part-batch')).toBeEnabled();
  await expect(panel.locator('[data-component="sam"] .part-packages')).toContainText('sam.ooc');
  await pristine(app);
});

test('bad optional recipes fail before creating a project or reserving a delivery', async ({ app }) => {
  const before = await app.snapshot();
  const output = path.join(app.root, '不应创建');
  const common = ['--new-project', '坏参数', '--output', output, '--input', before.inputs[0]];
  for (const args of [
    ['sfm', '--engine', 'flashsfm', '--matching', 'sequential'],
    ['sfm', '--engine', 'vggt-mu', '--engine-args', '--image-size 255'],
    ['sfm', 'features', '--engine', 'flashsfm'],
    ['sfm', '--engine', 'colmap', '--engine-args', '--opt-pp']
  ]) {
    expect(await cli(app, [...args, ...common], 1)).toMatchObject({ code: 'INVALID_ARGUMENT' });
  }
  await expect(stat(output)).rejects.toMatchObject({ code: 'ENOENT' });
  expect((await app.snapshot()).projects).toEqual(before.projects);
  await pristine(app);
});

test.describe('eligible adapter without packages', () => {
  test.use({ scenario: { name: 'component-eligible', inputs: images, gpuAdapters: [componentGpu] } });
  test('checks dependencies, rejects incomplete import, opens the correct group without installing', async ({ app }) => {
    const snapshot = await app.snapshot();
    const item = await cli(app, ['component', 'inspect', 'instantgs']);
    expect(item).toMatchObject({ dependencies: ['gpu-runtime'], installed: false, usable: false,
      compatibility: { state: 'supported', compatibleGpus: ['e2e-gpu-0'] } });
    expect(item.parameters.iterations.minimum).toBe(751);
    if (item.available) {
      const unavailable = ['sfm', '--engine', 'flashsfm', '--input', snapshot.inputs[0],
        '--new-project', '未安装不建项目', '--output', path.join(app.root, '未安装不写入')];
      expect(await cli(app, unavailable, 1)).toMatchObject({ code: 'COMPONENT_MISSING' });
      await expect(stat(path.join(app.root, '未安装不写入'))).rejects.toMatchObject({ code: 'ENOENT' });
      expect(await invoke(app, 'manage_component', { action: 'import', id: item.id, path: app.root }))
        .toMatchObject({ error: { code: 'COMPONENT_MISSING' } });
      expect(await cli(app, ['component', 'verify', item.id], 1)).toMatchObject({ code: 'COMPONENT_MISSING' });
    }
    const { train } = await customQuality(app);
    await expect(train.locator('option[value="instantgs"]')).toBeEnabled();
    await train.selectOption('instantgs');
    const recipe = app.page.locator('.engine-recipe[data-engine="instantgs"]');
    await expect(recipe).toBeVisible();
    await recipe.locator('.engine-status .engine-link').click();
    await expect(app.page.locator('#settings-panel-components [data-component="instantgs"]')).toBeVisible();
    expect((await app.snapshot()).projects).toEqual(snapshot.projects);
    await pristine(app);
  });

  test('each engine keeps its own levels, precise values and validation across selection changes', async ({ app }) => {
    await app.chooseInputs();
    const launch = app.page.getByRole('button', { name: '开始生成', exact: true });
    const { panel, sfm, train } = await customQuality(app);
    await expect(launch).toBeEnabled();
    await expect(sfm.locator('option[value="flashsfm"]')).toBeEnabled();
    await sfm.selectOption('flashsfm');
    const flash = panel.locator('section[data-engine="flashsfm"]');
    const match = await preciseControls(flash, '重建质量');
    const features = flash.locator('[data-option="--max-features"]');
    const matches = flash.locator('[data-option="--max-matches"]');
    const center = flash.locator('[data-option="--opt-pp"]');
    await expect(features).toHaveValue('8192');
    await expect(matches).toHaveValue('4096');
    await expect(center).toHaveCount(0);
    await match.options.last().check();
    await expect(features).toHaveValue('16384');
    await expect(matches).toHaveValue('8192');
    await features.fill('6144');
    await expect(matches).toHaveAttribute('max', '6144');
    await expect(matches).toHaveAttribute('aria-invalid', 'true');
    await expect(flash.getByRole('alert')).toContainText('6,144');
    await matches.fill('3072');
    await expect(flash.getByRole('alert')).toHaveCount(0);
    await expect(match.options.last()).toBeChecked();
    await expect(flash).toContainText('已微调');
    await match.options.nth(1).check();
    await expect(features).toHaveValue('8192');
    await expect(matches).toHaveValue('4096');
    await match.options.last().check();
    await expect(features).toHaveValue('6144');

    await train.selectOption('instantgs');
    const instant = panel.locator('section[data-engine="instantgs"]');
    const iterations = instant.locator('[data-option="--iterations"]');
    const white = instant.locator('[data-option="--white-background"]');
    const training = await preciseControls(instant, '训练质量');
    await expect(iterations).toHaveValue('1000');
    await expect(iterations).toHaveAttribute('min', '751');
    await training.options.first().check();
    await expect(iterations).toHaveValue('800');
    await expect(white).toHaveCount(0);
    await iterations.fill('750');
    await expect(iterations).toHaveAttribute('aria-invalid', 'true');
    await expect(instant.getByRole('alert')).toContainText('751');
    await training.options.last().check();
    await expect(iterations).toHaveValue('3000');
    await expect(instant.getByRole('alert')).toHaveCount(0);
    await expect(features).toHaveValue('6144');
    await expect(matches).toHaveValue('3072');
    await expect(panel.locator('textarea, [data-option="--skip-lpips"]')).toHaveCount(0);
    await expect(launch).toBeDisabled();

    await sfm.selectOption('vggt-mu');
    const vggt = panel.locator('section[data-engine="vggt-mu"]');
    const detail = await preciseControls(vggt, '重建质量');
    const size = vggt.locator('[data-option="--image-size"]');
    await expect(size).toHaveValue('256');
    await expect(size).toHaveAttribute('step', '16');
    await detail.options.last().check();
    await expect(size).toHaveValue('384');
    await size.fill('255');
    await expect(size).toHaveAttribute('aria-invalid', 'true');
    await expect(vggt.getByRole('alert')).toContainText('16');
    await expect(detail.reset).toHaveText('恢复精细档');
    await detail.reset.click();
    await expect(size).toHaveValue('384');
    await expect(detail.options.last()).toBeChecked();
    await expect(vggt.getByRole('alert')).toHaveCount(0);
    await expect(iterations).toHaveValue('3000');
    await training.options.first().check();
    await expect(iterations).toHaveValue('750');
    await training.reset.click();
    await expect(iterations).toHaveValue('800');
    await training.options.nth(1).check();
    await expect(iterations).toHaveValue('1000');
    await sfm.selectOption('flashsfm');
    await match.toggle.click();
    await expect(features).toHaveValue('6144');
    await expect(matches).toHaveValue('3072');
    await match.reset.click();
    await expect(features).toHaveValue('16384');
    await expect(matches).toHaveValue('8192');
    await expect(launch).toBeDisabled();
    await app.quality('fast');
    await expect(panel).toHaveCount(0);
    await expect(launch).toBeEnabled();
    await app.quality('custom');
    await expect(sfm).toHaveValue('flashsfm');
    await expect(train).toHaveValue('instantgs');
    await expect(launch).toBeDisabled();
    await pristine(app);
  });
});

test.describe('small ordinary photo folder', () => {
  test.use({ scenario: { name: 'component-few-photos', gpuAdapters: [componentGpu],
    inputs: [{ ...images[0], count: 18 }] } });

  test('the warning opens missing VGGT-μ in settings without switching, installing or submitting', async ({ app }, info) => {
    const { page } = app;
    await app.chooseInputs();
    await app.quality('fast');
    await app.generate();
    const warning = page.getByRole('dialog', { name: '图片数量较少', exact: true });
    await expect(warning.locator('#preflight-description')).toContainText('本次共包含 18 张图片');
    await expect(warning.getByRole('checkbox')).not.toBeChecked();
    await expect(warning.locator('.primary-action')).toBeDisabled();
    await expect(warning.locator('.preflight-vggt')).toHaveAttribute('data-offer', 'missing');
    await expect(warning.locator('.preflight-vggt')).toContainText(/设置.*组件管理/);
    await expect(warning.locator('.preflight-vggt li, .use-vggt')).toHaveCount(0);
    await page.screenshot({ path: info.outputPath('few-photos.png'), animations: 'disabled' });
    await warning.getByRole('button', { name: '获取 VGGT-μ' }).click();
    await expect(warning).toHaveCount(0);
    const entry = page.locator('#settings-panel-components [data-component="vggt-mu"]');
    await expect(entry).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(entry).toHaveCount(0);
    await expect(page.locator('.new-task-group .project-row[aria-pressed=true]')).toHaveAttribute('data-draft-id', app.taskId);
    const quality = page.getByRole('radiogroup', { name: '生成质量', exact: true });
    await expect(quality.getByRole('radio', { checked: true }).locator('strong')).toHaveText('快速');
    const { sfm } = await customQuality(app);
    await sfm.selectOption('vggt-mu');
    await expect(quality.getByRole('radio', { checked: true }).locator('strong')).toHaveText('自定义');
    await expect(page.locator('select[data-engine-stage="sfm"]')).toHaveValue('vggt-mu');
    await expect(page.getByRole('radiogroup', { name: '重建质量' }).getByRole('radio', { checked: true }))
      .toHaveAccessibleName('平衡');
    await expect(page.locator('select[data-engine-stage="train"]')).toHaveValue('brush');
    await expect(page.locator('[data-engine="brush"] input[value="fast"]')).toBeChecked();
    await expect(page.getByRole('button', { name: '开始生成', exact: true })).toBeDisabled();
    await expect(page.locator('[data-engine="vggt-mu"] .engine-status .engine-link')).toHaveText('获取组件');
    await page.locator('[data-engine="vggt-mu"] input[type=radio]').last().check();
    const blocked = page.locator('[data-engine="vggt-mu"] .engine-warning');
    await expect(blocked).toContainText('VGGT-μ');
    await expect(page.locator('.generation-block')).toHaveCount(0);
    await app.quality('fast');
    await expect(quality.getByRole('radio', { checked: true }).locator('strong')).toHaveText('快速');
    await expect(page.getByRole('button', { name: '开始生成', exact: true })).toBeEnabled();
    await app.quality('custom');
    await expect(sfm).toHaveValue('vggt-mu');
    await expect(page.locator('[data-engine="vggt-mu"] input[type=radio]').last()).toBeChecked();
    await page.locator('select[data-engine-stage="train"]').scrollIntoViewIfNeeded();
    await page.screenshot({ path: info.outputPath('custom-quality.png'), animations: 'disabled' });
    expect((await app.snapshot()).tasks).toEqual([]);
    await pristine(app);
  });
});
