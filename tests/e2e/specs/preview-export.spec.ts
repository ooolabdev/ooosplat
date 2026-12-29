import { createHash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import path from 'node:path';
import { test, expect, type NativeApp } from '../fixtures/native';
import { expandStep, expectCollapsedSteps, expectLogScope, expectPhotoTimeline, operationRow, stepTimeline } from './desktop-projects';
import type { GaussianPreviewDescriptor } from '../../../src/types/pipeline';
import type { ViewerCameraState } from '../../../src/components/GaussianViewer/ViewerControls';
import { PROJECTION_ORTHOGRAPHIC, PROJECTION_PERSPECTIVE } from 'playcanvas';
import { MemoryReadFileSystem, WorkerQueue, WebPCodec, readFile as decodeModel, readFileInfo, bakeTransform, Transform, materializeToDataTable, createChunkDataPool } from '@playcanvas/splat-transform';

const digest = (bytes: Buffer) => createHash('sha256').update(bytes).digest('hex');
WorkerQueue.maxWorkers = 0;
WebPCodec.wasmUrl = path.resolve('node_modules/@playcanvas/splat-transform/lib/webp.wasm');

async function completedProject(app: NativeApp) {
  await app.chooseInputs(); await app.quality('fast'); await app.generate();
  return app.waitTerminal();
}

async function openPreview(app: NativeApp, taskId: string) {
  await app.selectTask(taskId);
  await app.page.locator(`.project-row[data-task-id="${taskId}"] .preview-link`).click();
  await expect(app.page.locator('.preview-workspace')).toBeVisible();
  await expect(app.page.locator('.preview-export-menu > button')).toBeEnabled({ timeout: 30_000 });
}

async function exportModel(app: NativeApp, label: string) {
  await app.page.locator('.preview-export-menu > button').click();
  await app.page.getByRole('menuitem', { name: new RegExp(`^${label}`) }).click();
  const dialog = app.page.getByRole('dialog');
  await expect(dialog.locator('h2')).toHaveText(/^(模型导出完成|模型导出失败)$/, { timeout: 45_000 });
  expect(await dialog.locator('h2').innerText(), await dialog.innerText()).toBe('模型导出完成');
  await dialog.getByRole('button', { name: '关闭', exact: true }).click();
  await expect(dialog).toHaveCount(0);
}

async function decodedPositions(filename: string, bytes: Buffer, format: 'sog' | 'ply' | 'spz') {
  const fs = new MemoryReadFileSystem();
  fs.set(filename, bytes);
  const options = { filename, inputFormat: format, fileSystem: fs };
  const info = await readFileInfo(options);
  const sources = await decodeModel(options), pool = createChunkDataPool({ maxPooledBytes: 0 });
  try {
    expect(sources).toHaveLength(1);
    const source = bakeTransform(sources[0], Transform.PLY);
    const table = await materializeToDataTable(source, pool, new Set(['position']));
    const x = Array.from(table.getColumnByName('x')!.data).sort((a, b) => a - b);
    expect(x.every(Number.isFinite)).toBe(true);
    return { count: info.numGaussians, sh: info.shBands, x };
  } finally {
    await Promise.all(sources.map(source => source.close()));
    pool.destroy();
  }
}

test.describe('native model codec without viewport rendering', () => {
  test.use({ scenario: { name: 'native-codec-sog', inputs: [{ name: 'photos', kind: 'images', count: 30 }] } });
  test('first SOG worker completes real IPC without reloading the client', async ({ app }) => {
    const completed = await completedProject(app), project = app.project(completed), task = app.task(completed);
    const original = digest(await readFile(path.join(project.path, 'final.ply')));
    // The ordinary suite must not require an actual rendering device. This
    // still exercises the same native reservation, Worker and publication.
    const result = await app.page.evaluate(async projectId => {
      const invoke = (window as any).__TAURI_INTERNALS__.invoke;
      const descriptor = await invoke('prepare_gaussian_preview', { projectId });
      try {
        const module = '/src/lib/modelExport.ts';
        const { createModelExport } = await import(module);
        const operation = createModelExport(projectId, descriptor.transform, descriptor.editing.revision, 'sog', () => {});
        return await operation.export();
      } finally {
        await invoke('release_gaussian_preview', { projectId });
      }
    }, task.project_id);
    expect(result.format).toBe('sog');
    expect(result.splatCount).toBe(project.metadata.output.splatCount);
    const output = await readFile(path.join(project.path, 'edit.sog'));
    expect((await decodedPositions('edit.sog', output, 'sog')).count).toBe(result.splatCount);
    expect(digest(await readFile(path.join(project.path, 'final.ply')))).toBe(original);
  });
});

test.describe('native model export', () => {
  test.skip(process.env.OOOSPLAT_E2E_REQUIRE_PREVIEW !== '1', 'Opt-in real viewport acceptance: explicitly run preview-export.spec.ts.');
  test.use({ scenario: { name: 'native-sog-export', inputs: [{ name: 'photos', kind: 'images', count: 30 }] } });
  test('publishes readable SOG through the real worker and desktop IPC', async ({ app }) => {
    test.setTimeout(90_000);
    const completed = await completedProject(app), project = app.project(completed), task = app.task(completed);
    const original = digest(await readFile(path.join(project.path, 'final.ply')));
    await openPreview(app, task.task_id);
    await exportModel(app, 'SOG');
    const output = await readFile(path.join(project.path, 'edit.sog'));
    expect(output.subarray(0, 4)).toEqual(Buffer.from([0x50, 0x4b, 0x03, 0x04]));
    const first = await decodedPositions('edit.sog', output, 'sog');
    expect(first.count).toBe(project.metadata.output.splatCount);
    expect(first.sh).toBe(0);
    const field = app.page.locator('.transform-panel .transform-field input').first();
    await field.fill('1.25'); await field.press('Enter');
    await exportModel(app, 'SOG');
    const editedBytes = await readFile(path.join(project.path, 'edit.sog'));
    const edited = await decodedPositions('edit.sog', editedBytes, 'sog');
    expect(digest(editedBytes)).not.toBe(digest(output));
    expect(edited.count).toBe(first.count);
    expect(edited.sh).toBe(first.sh);
    // Engine +X is PLY -X. Check the edited copy, not just its count/header.
    expect(edited.x[0] - first.x[0]).toBeCloseTo(-1.25, 3);
    expect(edited.x.at(-1)! - first.x.at(-1)!).toBeCloseTo(-1.25, 3);
    for (const [label, filename, format] of [['标准 PLY', 'edit.ply', 'ply'], ['压缩 PLY', 'edit.compressed.ply', 'ply'], ['SPZ', 'edit.spz', 'spz']] as const) {
      await exportModel(app, label);
      const decoded = await decodedPositions(filename, await readFile(path.join(project.path, filename)), format);
      expect(decoded.count).toBe(first.count);
      expect(decoded.sh).toBe(first.sh);
      expect(decoded.x[0]).toBeCloseTo(edited.x[0], 2);
    }
    expect(digest(await readFile(path.join(project.path, 'final.ply')))).toBe(original);
    const reply = await app.runCli(['--json', 'project', 'inspect', task.project_id!], 'ooosplat-e2e');
    expect(reply.code, reply.stderr).toBe(0);
    const { operations } = JSON.parse(reply.stdout) as {operations: {
      operationId: string; projectId: string; source: string; kind: string; status: string; output: string; format: string;
    }[]};
    expect(operations).toHaveLength(5);
    expect(new Set(operations.map(op => op.operationId)).size).toBe(5);
    expect(operations.map(op => op.format).sort()).toEqual(['compressedPly', 'ply', 'sog', 'sog', 'spz']);
    for (const op of operations) {
      expect(op).toMatchObject({projectId: task.project_id, kind: 'export', source: 'gui', status: 'completed'});
      expect(path.dirname(op.output)).toBe(project.path);
    }
    await app.page.getByRole('button', {name:'返回任务', exact:true}).click();
    const timeline = stepTimeline(app);
    await expectPhotoTimeline(app, { taskId: task.task_id, runId: task.run_id }, 'completed', 'gui', operations.length);
    const exports = timeline.locator('li.execution-row[data-stage="export"][data-operation-id]');
    await expect(exports.locator('.execution-title')).toHaveText([
      '导出 SOG', '导出 SOG', '导出 PLY', '导出 压缩 PLY', '导出 SPZ',
    ]);
    for (const op of operations) {
      const row = operationRow(app, op.operationId);
      await expect(row).toHaveAttribute('data-source', 'gui');
      await expect(row).toHaveAttribute('data-status', 'completed');
    }
    await expectCollapsedSteps(app);
    await expect(timeline.locator('.by-agent')).toHaveCount(0);
    for (const index of [0, 1]) {
      const details = await expandStep(exports.nth(index));
      await expect(details).toContainText('edit.sog');
      const log = await expectLogScope(app, '步骤日志 · 导出 SOG');
      await expect(log.locator('.log-line')).toHaveCount(2);
      await expect(log).not.toContainText(/导出 SPZ|导出 压缩 PLY|\[BrushGpu\]/);
    }
  });
});

test.describe('native higher-band SOG encoding', () => {
  test.skip(process.env.OOOSPLAT_E2E_REQUIRE_PREVIEW !== '1', 'Opt-in real viewport acceptance: explicitly run preview-export.spec.ts.');
  // Thirty 144×96 registered views with the fixture's original mean track of
  // 30 give the Fast recipe a 9,289-splat budget, above the fixed 8,192-point SH3 model.
  test.use({ scenario: { name: 'native-sog-sh3-export', inputs: [{ name: 'photos', kind: 'images', count: 30, width: 144, height: 96 }], sogSh3Fixture: true } });
  test('keeps SH3 and every Gaussian through the actual WebView2 encoder', async ({ app }) => {
    test.setTimeout(90_000);
    const completed = await completedProject(app), project = app.project(completed), task = app.task(completed);
    const original = digest(await readFile(path.join(project.path, 'final.ply')));
    expect(project.state.brushTraining.resolved.preset.maxSplats).toBe(9289);
    expect(project.metadata.output.splatCount).toBe(8192);
    await openPreview(app, task.task_id);
    // Observe the production worker's completed result; do not replace the
    // encoder, graphics device, binary transport or the publication logic.
    await app.page.evaluate(() => {
      const ActualWorker = window.Worker;
      const observed: string[] = [];
      (window as any).__sogEncodingBackends = observed;
      window.Worker = class extends ActualWorker {
        constructor(url: string | URL, options?: WorkerOptions) {
          super(url, options);
          this.addEventListener('message', event => {
            if (event.data?.type === 'done' && event.data.encodingBackend) observed.push(event.data.encodingBackend);
          });
        }
      };
    });
    await exportModel(app, 'SOG');
    const decoded = await decodedPositions('edit.sog', await readFile(path.join(project.path, 'edit.sog')), 'sog');
    expect(decoded.count).toBe(8192);
    expect(decoded.sh).toBe(3);
    const observed: string[] = await app.page.evaluate(() => (window as any).__sogEncodingBackends);
    expect(observed).toHaveLength(1);
    expect(['webgpu', 'cpu']).toContain(observed[0]);
    if (process.env.OOOSPLAT_E2E_REQUIRE_SOG_WEBGPU === '1') expect(observed).toEqual(['webgpu']);
    expect(digest(await readFile(path.join(project.path, 'final.ply')))).toBe(original);
  });
});

test.describe('native default training camera', () => {
  test.skip(process.env.OOOSPLAT_E2E_REQUIRE_PREVIEW !== '1', 'Opt-in real viewport acceptance: explicitly run preview-export.spec.ts.');
  test.use({ scenario: { name: 'native-opening-camera', inputs: [{ name: 'photos', kind: 'images', count: 30 }] } });
  test('reopens at the actual training pose rather than the previously saved manual view', async ({ app }) => {
    test.setTimeout(90_000);
    const completed = await completedProject(app), task = app.task(completed);
    const descriptor = await app.page.evaluate(async projectId => {
      const invoke = (window as any).__TAURI_INTERNALS__.invoke;
      const descriptor = await invoke('prepare_gaussian_preview', { projectId });
      await invoke('release_gaussian_preview', { projectId });
      return descriptor as GaussianPreviewDescriptor;
    }, task.project_id);
    expect(descriptor.referenceView).toBeTruthy();
    expect(descriptor.transform).toEqual({ position: [0, 0, 0], rotation: [0, 0, 0], scale: 1 });
    const key = `ooo-splat-preview-view-v1:${task.project_id}`;
    const previous: ViewerCameraState = { target: [20, 30, 40], yaw: 90, pitch: 0, distance: 10,
      horizontalFrameOffset: 0, projection: PROJECTION_ORTHOGRAPHIC, orthoHeight: 5, orthographicView: 'side' };
    await app.page.evaluate(({ key, previous }) => localStorage.setItem(key, JSON.stringify({ version: 1, state: previous })), { key, previous });

    const savedView = () => app.page.evaluate(key => {
      return (JSON.parse(localStorage.getItem(key) ?? 'null')?.state ?? null) as ViewerCameraState | null;
    }, key);
    const verifyOpeningPose = async () => {
      await expect(app.page.getByRole('button', { name: '自动定位视角', exact: true })).toBeEnabled();
      await expect(app.page.getByRole('button', { name: '侧视', exact: true })).toHaveAttribute('aria-pressed', 'false');
      await app.page.getByRole('button', { name: '保存编辑', exact: true }).click();
      await expect.poll(savedView).toMatchObject({ projection: PROJECTION_PERSPECTIVE, orthographicView: null, fov: descriptor.referenceView!.fov });
      const actual = (await savedView())!;
      const yaw = actual.yaw * Math.PI / 180, pitch = actual.pitch * Math.PI / 180;
      const offset = [Math.sin(yaw) * Math.cos(pitch), Math.sin(pitch), Math.cos(yaw) * Math.cos(pitch)];
      // The production PLY->engine mapping is a 180-degree Z rotation.
      const source = descriptor.referenceView!;
      for (let i = 0; i < 3; i++) {
        const sign = i === 2 ? 1 : -1;
        expect(actual.target[i] + offset[i] * actual.distance).toBeCloseTo(source.position[i] * sign, 5);
        expect(-offset[i]).toBeCloseTo(source.forward[i] * sign, 5);
      }
      expect(actual.projectionOffset).toEqual(source.projectionOffset);
      expect(actual.projectionScaleX).toBe(source.projectionScaleX);
    };

    await openPreview(app, task.task_id);
    await verifyOpeningPose();
    await app.page.getByRole('button', { name: '侧视', exact: true }).click();
    await expect.poll(savedView).toMatchObject({ projection: PROJECTION_ORTHOGRAPHIC, orthographicView: 'side' });
    await app.page.getByRole('button', { name: '返回任务', exact: true }).click();
    await expect(app.page.locator('.preview-workspace')).toHaveCount(0);
    await openPreview(app, task.task_id);
    await verifyOpeningPose();
  });
});
