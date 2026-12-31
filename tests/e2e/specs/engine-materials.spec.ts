import path from 'node:path';
import { copyFile, readFile, readdir } from 'node:fs/promises';
import { test, expect, type NativeApp } from '../fixtures/native';
import { sha } from '../fixtures/lifecycle';
import { componentGpu, openProjectHistory, operationRow, stepButton } from './desktop-projects';
import type { DesktopSnapshot } from '../../../src/lib/desktopControl';

const photos = { kind: 'images' as const, name: 'left', count: 16, width: 160, height: 96, focalMm: 35 };
const clip = { kind: 'video' as const, name: 'clip.mp4', width: 160, height: 96, duration: 5, fps: 30, focalMm: 35 };
const inputs = [photos, { ...photos, name: 'right' }, clip, { ...clip, name: 'second.mov' },
  { ...photos, name: 'zoom', focalMm: 50 }, { ...photos, name: 'unknown', focalMm: undefined },
  { ...photos, name: 'opaque', alpha: true, count: 32 }, { ...photos, name: 'clear', alpha: true, transparent: true }];
test.use({ scenario: { name: 'mixed-camera', inputs, gpuAdapters: [componentGpu] } });

const desktop = (app: NativeApp): Promise<DesktopSnapshot> =>
  app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('desktop_snapshot'));
const generate = (app: NativeApp) => app.page.getByRole('button', { name: '开始生成', exact: true });
const readMap = async (output: string) => JSON.parse(await readFile(path.join(output, 'source-map.json'), 'utf8')).views as {
  preparedName: string; sourceIndex: number; sourceName?: string; sourceFrameIndex?: number;
}[];
async function publish(app: NativeApp, count: number) {
  await expect.poll(async () => {
    const s = await desktop(app);
    return s.operations.some(op => op.status === 'failed') ? 'failed' : s.active || s.settling ? [] : s.operations.map(o => o.status);
  }, { timeout: 40_000 }).toEqual(Array(count).fill('completed'));
  const { operations } = await desktop(app);
  expect(operations[0]).toMatchObject({ published: true, kind: 'training' });
  return operations;
}

test('same-camera folders and clips preserve duplicate names, source indices and individual frame ids', async ({ app }) => {
  const { inputs } = await app.snapshot();
  const samples = inputs.slice(0, 2).map(dir => path.join(dir, 'image-0000.png'));
  const originals = await Promise.all(samples.map(sha));
  await app.chooseInputs([0, 1, 2, 3]);
  await app.quality('custom');
  await expect(generate(app)).toBeEnabled();
  await app.generate(false);
  const [training, sfm, extract] = await publish(app, 3);
  expect(sfm.fromArtifact).toBe(extract.artifactId);
  expect(training.fromArtifact).toBe(sfm.artifactId);
  const map = await readMap(extract.output!);
  expect(new Set(map.map(v => v.preparedName)).size).toBe(map.length);
  expect(map.filter(v => v.sourceName === 'image-0000.png').map(v => v.sourceIndex)).toEqual([0, 1]);
  for (const source of [2, 3]) {
    const frames = map.filter(v => v.sourceIndex === source).map(v => v.sourceFrameIndex!);
    expect(frames.length).toBeGreaterThan(1);
    expect([...new Set(frames)].sort((a, b) => a - b)).toEqual(frames);
  }
  expect(await Promise.all(samples.map(sha))).toEqual(originals);
  await openProjectHistory(app, training.projectId!);
  const row = operationRow(app, extract.operationId);
  await stepButton(row).hover();
  await row.locator('button[data-action=extract]').click();
  await app.page.getByRole('button', { name: '开始重建并训练' }).click();
  const second = await publish(app, 5);
  expect(second[1].fromArtifact).toBe(extract.artifactId);
  expect((await app.snapshot()).calls.filter(c => c.operation === 'extract')).toHaveLength(2);
});

for (const [option, label] of [[4, 'different focal length'], [5, 'no metadata']] as const) {
  test(`matching dimensions do not imply a compatible camera: ${label}`, async ({ app }) => {
    await app.chooseInputs([0, option]);
    await app.quality('custom');
    await expect(app.page.locator('.engine-panel .engine-warning')).toContainText('相机参数');
    await expect(generate(app)).toBeDisabled();
    await app.page.getByRole('button', { name: '切换至平衡', exact: true }).click();
    await expect(app.page.locator('.material-item')).toHaveCount(2);
    await expect(generate(app)).toBeEnabled();
    expect((await desktop(app)).operations).toEqual([]);
  });
}

test('rejects transparency in all six combinations', async ({ app }) => {
  await app.chooseInputs([7]);
  await app.quality('custom');
  const panel = app.page.locator('.engine-panel');
  for (const sfm of ['colmap', 'flashsfm', 'vggt-mu']) {
    await panel.locator('select[data-engine-stage=sfm]').selectOption(sfm);
    for (const trainer of ['brush', 'instantgs']) {
      await panel.locator('select[data-engine-stage=train]').selectOption(trainer);
      await expect(panel.locator('.engine-warning')).toContainText('自定义档不支持透明背景');
      await expect(panel.getByRole('button', { name: /获取组件/ })).toHaveCount(0);
      await expect(generate(app)).toBeDisabled();
    }
  }
  expect((await desktop(app)).operations).toEqual([]);
});

test('fully opaque PNGs run through custom generation without changing the source alpha', async ({ app }) => {
  const file = path.join((await app.snapshot()).inputs[6], 'image-0000.png');
  const before = await sha(file);
  await app.chooseInputs([6]);
  await app.quality('custom');
  await expect(generate(app)).toBeEnabled();
  await app.generate(false);
  await publish(app, 2);
  expect(await sha(file)).toBe(before);
});

test('CLI extract preflight and delivery map two distinct loose photos with the same name', async ({ app }) => {
  const { inputs } = await app.snapshot();
  const files = inputs.slice(0, 2).map(dir => path.join(dir, 'image-0000.png'));
  const output = path.join(app.root, 'frames');
  const args = ['extract', files[0], output, '--add-input', files[1], '--new-project', 'same-name'];
  const dry = await app.runCli(['--json', '--dry-run', ...args], 'ooosplat-e2e');
  expect(dry.code, dry.output).toEqual(0);
  expect((await desktop(app)).operations).toEqual([]);
  const run = await app.runCli(['--json', ...args], 'ooosplat-e2e');
  expect(run.code, run.output).toBe(0);
  const map = await readMap(output);
  expect(map.map(v => v.sourceIndex)).toEqual([0, 1]);
  expect(map.map(v => v.sourceName)).toEqual(['image-0000.png', 'image-0000.png']);
  expect((await readdir(path.join(output, 'images'))).sort()).toEqual(map.map(v => v.preparedName));
  for (const [i, entry] of map.entries()) {
    expect(await sha(path.join(output, 'images', entry.preparedName))).toBe(await sha(files[i]));
  }
});

test.describe('mixed JPEG/PNG', () => {
  test.use({
    scenario: {
      name: 'mixed-jpeg-png',
      inputs: [photos, { ...photos, name: 'jpeg', jpeg: true }],
      gpuAdapters: [componentGpu],
    }
  });

  test('all six combinations reach generation or name just their missing components', async ({ app }) => {
    const { inputs } = await app.snapshot();
    const jpg = await readFile(path.join(inputs[1], 'image-0000.jpg'));
    expect(jpg.readUInt16BE(0)).toBe(0xffd8);
    await app.chooseInputs([0, 1]);
    await app.quality('custom');
    const panel = app.page.locator('.engine-panel');
    await expect(generate(app)).toBeEnabled();
    for (const sfm of ['colmap', 'flashsfm', 'vggt-mu']) {
      await panel.locator('select[data-engine-stage=sfm]').selectOption(sfm);
      for (const trainer of ['brush', 'instantgs']) {
        await panel.locator('select[data-engine-stage=train]').selectOption(trainer);
        const missing = Number(sfm !== 'colmap') + Number(trainer === 'instantgs');
        await expect(panel.getByRole('button', { name: /^获取组件 · / })).toHaveCount(missing);
        await expect(generate(app)).toBeEnabled({ enabled: missing === 0 });
      }
    }
    expect((await desktop(app)).operations).toEqual([]);
  });
});

test('CLI checks mixed camera input before creating a project on dry-run and submit', async ({ app }) => {
  const { inputs } = await app.snapshot();
  const args = ['extract', inputs[0], path.join(app.root, 'frames'), '--add-input', inputs[4], '--new-project', 'invalid'];
  for (const flags of [['--dry-run'], []]) {
    const result = await app.runCli(['--json', ...flags, ...args], 'ooosplat-e2e');
    expect(result.code).not.toBe(0);
    expect(result.output).toContain('UNSUPPORTED_INPUT');
  }
  expect((await desktop(app)).operations).toEqual([]);
  const list = await app.runCli(['--json', 'project', 'list'], 'ooosplat-e2e');
  expect(list.code, list.output).toBe(0);
  expect(list.output).not.toContain('invalid');
});

test('a small single folder with conflicting camera tags never offers a VGGT download', async ({ app }) => {
  const { inputs } = await app.snapshot();
  // Only touch this case's synthetic fixture before the desktop opens it.
  await copyFile(path.join(inputs[4], 'image-0000.png'), path.join(inputs[0], 'different-lens.png'));
  await app.chooseInputs([0]);
  await app.quality('fast');
  await app.generate();
  const dialog = app.page.getByRole('dialog', { name: '图片数量较少' });
  await expect(dialog.locator('.preflight-vggt')).toHaveAttribute('data-offer', 'input');
  await expect(dialog.locator('.manage-vggt, .use-vggt')).toHaveCount(0);
  await dialog.getByRole('button', { name: '取消' }).click();
  await app.quality('custom');
  await expect(app.page.locator('.engine-panel .engine-warning')).toContainText('相机参数');
  await expect(generate(app)).toBeDisabled();
  await expect(app.page.locator('.material-item')).toHaveCount(1);
  expect((await desktop(app)).operations).toEqual([]);
});
