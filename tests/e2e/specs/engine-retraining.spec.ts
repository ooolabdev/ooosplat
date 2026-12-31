import path from 'node:path';
import { expectFileManagerTarget } from './project-location';
import type { Locator } from '@playwright/test';
import type { DesktopOperation, DesktopSnapshot, ProjectVersions } from '../../../src/lib/desktopControl';
import { flags, ordinary } from '../expected/recipes';
import { completed, generate, json, sha } from '../fixtures/lifecycle';
import { expect, test, type NativeApp, type Snapshot } from '../fixtures/native';
import {
  componentGpu, expandStep, expectLockedQuality, expectPhotoTimeline, expectStepParameter, expectTaskConfiguration,
  openProjectHistory, operationRow, projectIdPattern, projectRow, runSteps, stepButton, stepTimeline, stopAction,
} from './desktop-projects';

const inputs = [{ name: 'courtyard', kind: 'images' as const, count: 32, width: 160, height: 96 }];
test.use({ scenario: { name: 'manual-retraining', inputs, gpuAdapters: [componentGpu] } });

type Tier = keyof typeof ordinary;
const desktop = (app: NativeApp): Promise<DesktopSnapshot> =>
  app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('desktop_snapshot'));
const versions = (app: NativeApp, projectId: string): Promise<ProjectVersions> =>
  app.page.evaluate(projectId => (window as any).__TAURI_INTERNALS__.invoke('project_step_results', { projectId }), projectId);
const cameras = (dataset: string) => Promise.all(['cameras.bin', 'images.bin', 'points3D.bin']
  .map(file => sha(path.join(dataset, 'sparse', '0', file))));
const reconstructionCalls = (snapshot: Snapshot) => snapshot.calls.filter(c =>
  (c.engine === 'colmap' && c.operation !== 'help') || (c.engine === 'ffmpeg' && c.operation === 'extract'));
const trainingCalls = (snapshot: Snapshot) => snapshot.calls.filter(c => c.engine === 'brush' && c.operation === 'train');

async function inspectProject(app: NativeApp, projectId: string) {
  const result = await app.runCli(['--json', 'project', 'inspect', projectId], 'ooosplat-e2e');
  expect(result.code, result.output).toBe(0);
  return JSON.parse(result.stdout).project;
}

// A chain can be idle between steps. Wait for the new training receipt and the
// release of its desktop lease, even if a prior model is already completed.
async function settled(app: NativeApp, ...statuses: string[]) {
  await expect.poll(async () => {
    const state = await desktop(app);
    return { active: state.active, settling: state.settling,
      training: state.operations.filter(op => op.kind === 'training').map(op => op.status) };
  }, { timeout: 60_000 }).toEqual({ active: null, settling: false, training: statuses });
  return desktop(app);
}

async function expectTextAction(row: Locator, button: Locator, text: string) {
  await expect(button).toBeVisible();
  await expect(button).toBeEnabled();
  await expect(button).toHaveText(text);
  const muted = await stepButton(row).locator('.step-duration').evaluate(el => getComputedStyle(el).color);
  await expect(button).toHaveCSS('color', muted);
  await expect(button).toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
  await expect(button).toHaveCSS('border-top-width', '0px');
}

async function openRetraining(app: NativeApp, row: Locator, current: Tier) {
  const launch = row.locator(':scope > .step-toggle + button.step-retrain');
  await stepButton(row).hover();
  await expect(launch).toHaveCSS('opacity', '1');
  await expectTextAction(row, launch, '再次训练');
  await expect(stepTimeline(app).locator('.step-retrain[data-action="retrain"]')).toHaveCount(1);
  const gap = await launch.evaluate(button => {
    const title = button.previousElementSibling!.querySelector('.execution-title')!.getBoundingClientRect();
    const action = button.getBoundingClientRect();
    return { x: action.left - title.right, y: Math.abs(action.top - title.top) };
  });
  expect(gap.x).toBeGreaterThan(0);
  expect(gap.x).toBeLessThanOrEqual(20);
  expect(gap.y).toBeLessThanOrEqual(4);
  const expanded = await stepButton(row).getAttribute('aria-expanded');
  await launch.click();
  const dialog = app.page.locator('dialog.retrain-dialog[open]');
  await expect(dialog).toBeVisible();
  await expect(dialog).toHaveAccessibleName('再次训练');
  await expect(dialog.locator('.retrain-project strong')).not.toBeEmpty();
  await expect(dialog.locator('.retrain-project span')).toContainText('自定义');
  await expect(dialog).toContainText(/复用已有的相机重建结果.*无需重新抽帧或重建/);
  await expect(dialog).toContainText(/自动使用新模型.*原模型.*预览/);
  await expect(stepButton(row)).toHaveAttribute('aria-expanded', expanded!);
  await expect(dialog.locator('select[data-engine-stage="sfm"], [data-engine="colmap"]')).toHaveCount(0);
  const trainer = dialog.locator('select[data-engine-stage="train"]');
  await expect(trainer).toHaveAccessibleName('模型训练');
  await expect(trainer).toHaveValue('brush');
  await expect(trainer.locator('option[value="instantgs"]')).toHaveCount(1);
  await expect(dialog.getByRole('radiogroup', { name: '训练质量' }).getByRole('radio')).toHaveCount(3);
  await expect(dialog.locator('[data-engine="brush"] input:checked')).toHaveValue(current);
  const gpu = dialog.getByRole('combobox', { name: '使用显卡', exact: true });
  await expect(gpu).toBeEnabled();
  await expect(gpu).toHaveAttribute('data-device-id', 'e2e-gpu-0');
  const start = dialog.getByRole('button', { name: '开始训练', exact: true });
  await expect(start).toBeEnabled();
  return { dialog, trainer, start };
}

async function retrain(app: NativeApp, row: Locator, current: Tier, quality: Tier) {
  const { dialog, start } = await openRetraining(app, row, current);
  const level = dialog.locator(`[data-engine="brush"] input[type="radio"][value="${quality}"]`);
  await level.check();
  await expect(level).toBeChecked();
  await start.click();
  await expect(dialog).toHaveCount(0);
}

async function expectBranch(app: NativeApp, camera: Locator, last: Locator) {
  const timeline = stepTimeline(app);
  await expect(camera.locator(':scope > .branch-rail.start')).toBeVisible();
  await expect(last.locator(':scope > .branch-rail.end')).toBeVisible();
  // A gap in the middle must fail even when both ends still have the correct color.
  const segments = await timeline.locator(':scope > li').evaluateAll(nodes => {
    const first = nodes.findIndex(row => row.dataset.branch === 'start');
    const end = nodes.findIndex(row => row.dataset.branch === 'end');
    return nodes.slice(first, end + 1).map(row => {
      const rail = row.querySelector('.branch-rail');
      const line = getComputedStyle(row, '::before');
      return { branch: rail && getComputedStyle(rail).borderLeftColor,
        width: rail && parseFloat(getComputedStyle(rail).borderLeftWidth),
        vertical: line.backgroundColor, visible: line.display !== 'none' && parseFloat(line.height) > 0 };
    });
  });
  expect(segments.length).toBeGreaterThanOrEqual(3);
  const green = 'rgb(130, 198, 167)';
  for (const segment of segments) {
    expect(segment.branch).toBe(green);
    expect(segment.width).toBeGreaterThan(0);
  }
  for (const segment of segments.slice(0, -1)) {
    expect(segment.visible).toBe(true);
    expect(segment.vertical).toBe(green);
  }
}

async function trainingDetail(row: Locator, tier: Tier, current: boolean) {
  const detail = await expandStep(row);
  await expectStepParameter(detail, '训练步数', ordinary[tier].steps.toLocaleString('zh-CN'));
  await expect(detail.locator('.version-actions')).toHaveCount(0);
  await expect(detail.locator('.execution-output')).toHaveCount(0);
  await expect(detail).not.toContainText(/待采用|采用这个版本/);
  const preview = detail.locator('button.step-preview');
  await expectTextAction(row, preview, current ? '预览模型' : '预览原模型');
  if (!current) await expect(detail.locator('.step-locate')).toHaveCount(0);
  return preview;
}

async function expectLocation(app: NativeApp, row: Locator, current: string) {
  const button = (await expandStep(row)).getByRole('button', { name: '定位模型', exact: true });
  await expectTextAction(row, button, '定位模型');
  const located = await expectFileManagerTarget(app, button, current, 'model');
  expect(await sha(located)).toBe(await sha(current));
}

async function expectPublication(app: NativeApp, op: DesktopOperation, tier: Tier, upstream: string | null) {
  expect(op).toMatchObject({
    projectId: expect.stringMatching(projectIdPattern), artifactId: expect.stringMatching(projectIdPattern),
    kind: 'training', source: 'gui', status: 'completed', manualGeneration: true, published: true,
    fromArtifact: upstream, trainingQuality: tier, trainingSteps: ordinary[tier].steps,
    registeredImages: inputs[0].count, splatCount: 64, error: null,
    resolvedHardware: { selection: { localDeviceId: componentGpu.id }, deviceName: expect.stringMatching(/\S/) },
  });
  const projectId = op.projectId!;
  const project = await inspectProject(app, projectId);
  expect(project).toMatchObject({ id: projectId, status: 'completed', adoptedArtifactId: op.artifactId, splatCount: 64 });
  const bytes = await sha(path.join(op.output!, 'final.ply'));
  expect(await sha(project.finalPly)).toBe(bytes);
  expect(await json(path.join(project.projectPath, 'project.json'))).toMatchObject({
    id: projectId, output: { finalPly: project.finalPly }, steps: { current: { artifactId: op.artifactId, sha256: bytes } },
  });
  const saved = await versions(app, projectId);
  expect(saved.activeModel).toBe(op.artifactId);
  expect(saved.results.filter(item => item.status === 'adopted' && item.stage === 'training')).toMatchObject([{
    operationId: op.operationId, id: op.artifactId, dependencies: upstream ? [upstream] : [],
  }]);
  expect(saved.results.filter(item => item.stage === 'training' && item.status === 'candidate')).toEqual([]);
  await openProjectHistory(app, projectId);
  const row = projectRow(app, projectId);
  await expect(row.locator('.status-copy')).toHaveText('已完成');
  await expect(row.locator('.preview-link')).toBeEnabled();
  await expect(row.locator('.project-stats dd').last()).toHaveText('自定义');
  await expect(app.page.locator('.completed-task-group .project-row')).toHaveCount(1);
  await expect(app.page.locator('.project-model-summary')).toContainText('当前模型');
  const config = app.page.locator('.project-detail-page > .project-configuration-detail');
  await expectLockedQuality(config, 'custom');
  await expect(config.locator('.project-tier-method')).toHaveText(upstream ? 'COLMAP → Brush' : 'Brush');
  const hardware = config.locator('.generation-hardware-section');
  await expect(hardware).toBeVisible();
  await expect(hardware.locator('.generation-gpu-value')).toHaveText(op.resolvedHardware!.deviceName);
  await expect(hardware.getByRole('combobox')).toHaveCount(0);
  await expect(config.locator('[data-engine-stage], .locked-quality-settings :enabled')).toHaveCount(0);
  await expect(stepTimeline(app).locator('[data-stage="adoptModel"], [data-stage="rejectModel"]')).toHaveCount(0);
  const training = operationRow(app, op.operationId);
  await expect(training).toHaveAttribute('data-status', 'completed');
  await expect(training.locator('button.step-retrain')).toBeEnabled();
  const publication = training.locator('+ li[data-stage="exporting"]');
  await expect(publication).toHaveAttribute('data-status', 'completed');
  const published = await expandStep(publication);
  await expect(published).toContainText('PLY');
  await expect(published.locator('.step-preview, .step-retrain, .step-engine')).toHaveCount(0);
  await trainingDetail(training, tier, true);
  await expectLocation(app, training, project.finalPly);
  await expectStepParameter(training.locator('.execution-details'), '引擎', 'Brush');
  return { projectId, path: project.finalPly as string, bytes, selector: op.artifactId! };
}

type Model = Awaited<ReturnType<typeof expectPublication>>;

async function expectOldModel(app: NativeApp, row: Locator, tier: Tier, model: Model) {
  const { projectId, selector: historyArtifactId } = model;
  const preview = await trainingDetail(row, tier, false);
  await expect(row.locator('.step-retrain')).toHaveCount(0);
  await preview.click({ trial: true });
  expect((await versions(app, projectId)).previewHistoryArtifactIds).toContain(historyArtifactId);
  expect(await sha(model.path)).toBe(model.bytes);
  // Exercise the native reader even on workers without a viewport GPU. The
  // two fixture PLYs have equal lengths and different positions.
  const result = await app.page.evaluate(async ({ projectId, historyArtifactId }) => {
    const invoke = (window as any).__TAURI_INTERNALS__.invoke;
    const descriptor = await invoke('prepare_gaussian_preview', { projectId, historyArtifactId });
    try {
      const chunk = await invoke('read_gaussian_preview_chunk', undefined, { headers: {
        'x-ooosplat-preview-token': descriptor.readToken,
        'x-ooosplat-offset': '0', 'x-ooosplat-length': String(descriptor.fileSize),
      } });
      const hash = new Uint8Array(await crypto.subtle.digest('SHA-256', new Uint8Array(chunk)));
      return { id: descriptor.historyArtifactId, projectId: descriptor.projectId, mask: descriptor.editMaskAssetPath ?? null,
        bytes: Array.from(hash, n => n.toString(16).padStart(2, '0')).join('') };
    } finally {
      await invoke('release_gaussian_preview', { projectId });
    }
  }, { projectId, historyArtifactId });
  expect(result).toEqual({ id: historyArtifactId, projectId, mask: null, bytes: model.bytes });
  if (process.env.OOOSPLAT_E2E_REQUIRE_PREVIEW === '1') {
    await preview.click();
    const viewer = app.page.locator('.preview-workspace');
    await expect(viewer.locator('.preview-control-note')).toHaveText(
      historyArtifactId === 'original' ? '初次训练 · 只读预览' : '历史模型 · 只读预览');
    await expect(viewer.locator('.preview-editor-tools, .preview-export-menu, .transform-panel, .save-state')).toHaveCount(0);
    await app.page.getByRole('button', { name: '返回任务', exact: true }).click();
    await expect(viewer).toHaveCount(0);
  }
}

async function customProject(app: NativeApp) {
  await app.chooseInputs();
  await app.quality('custom');
  for (const [engine, level] of [['colmap', 'high'], ['brush', 'fast']]) {
    const section = app.page.locator(`section[data-engine="${engine}"]`);
    await expect(section.getByRole('radio')).toHaveCount(3);
    await section.locator(`input[type="radio"][value="${level}"]`).check();
  }
  await expect(app.page.locator('[data-engine="colmap"] input[value="high"]')).toBeChecked();
  await app.generate(false);
  const state = await settled(app, 'completed');
  expect(state.operations).toMatchObject([
    { kind: 'training', engine: 'brush' },
    { kind: 'sfm', source: 'gui', engine: 'colmap', status: 'completed', manualGeneration: true,
      artifactId: expect.stringMatching(projectIdPattern) },
  ]);
  const [training, sfm] = state.operations;
  const first = await expectPublication(app, training, 'fast', sfm.artifactId!);
  expect(sfm.projectId).toBe(first.projectId);
  const snapshot = await app.snapshot();
  expect(snapshot.tasks).toEqual([]);
  const calls = reconstructionCalls(snapshot);
  expect(calls.map(c => c.operation)).toEqual(['feature_extractor', 'exhaustive_matcher', 'mapper']);
  expect(flags(calls[0].args)['--SiftExtraction.max_num_features']).toBe(String(ordinary.high.features));
  expect(trainingCalls(snapshot).map(c => flags(c.args)['--total-train-iters'])).toEqual([String(ordinary.fast.steps)]);
  const sparse = await cameras(sfm.output!);
  expect(await cameras(path.join(training.output!, 'dataset'))).toEqual(sparse);
  await expect(stepTimeline(app).locator('.branch-rail')).toHaveCount(0);
  const reconstruction = operationRow(app, sfm.operationId);
  await expect(reconstruction.locator('.step-retrain')).toHaveText('继续训练');
  await expectStepParameter(await expandStep(reconstruction), '引擎', 'COLMAP');
  return { training, sfm, first, calls, sparse };
}

test('stock precision values reach both engines and a second training reuses the cameras', async ({ app }) => {
  await app.chooseInputs();
  await app.quality('custom');
  const colmap = app.page.locator('section[data-engine="colmap"]');
  const brush = app.page.locator('section[data-engine="brush"]');
  for (const panel of [colmap, brush]) {
    await panel.locator('.engine-fine-toggle').click();
    await expect(panel.locator('[data-option]')).toHaveCount(2);
  }
  await colmap.locator('[data-option="--max-features"]').fill('6720');
  await colmap.locator('[data-option="--max-image-size"]').fill('1536');
  await brush.locator('[data-option="--steps"]').fill('9600');
  await brush.locator('[data-option="--max-resolution"]').fill('2048');
  await app.generate(false);
  const [training, sfm] = (await settled(app, 'completed')).operations;
  expect(sfm.engineParameters).toMatchObject({ maxFeatures: 6720, maxImageSize: 1536 });
  expect(training).toMatchObject({ trainingSteps: 9600,
    engineParameters: { maxResolution: 160, requestedMaxResolution: 2048 }, published: true });
  const first = await app.snapshot();
  const cameraCalls = reconstructionCalls(first);
  expect(flags(cameraCalls[0].args)).toMatchObject({
    '--SiftExtraction.max_num_features': '6720', '--FeatureExtraction.max_image_size': '1536',
  });
  expect(flags(trainingCalls(first)[0].args)).toMatchObject({
    '--total-train-iters': '9600', '--max-resolution': '160',
  });
  await openProjectHistory(app, training.projectId!);
  const { dialog, start } = await openRetraining(app, operationRow(app, training.operationId), 'balanced');
  await dialog.locator('.engine-fine-toggle').click();
  await expect(dialog.locator('[data-option="--steps"]')).toHaveValue('9600');
  await expect(dialog.locator('[data-option="--max-resolution"]')).toHaveValue('2048');
  await dialog.locator('[data-option="--steps"]').fill('12200');
  await dialog.locator('[data-option="--max-resolution"]').fill('96');
  await start.click();
  await settled(app, 'completed', 'completed');
  const final = await app.snapshot();
  expect(reconstructionCalls(final)).toEqual(cameraCalls);
  expect(flags(trainingCalls(final)[1].args)).toMatchObject({
    '--total-train-iters': '12200', '--max-resolution': '96',
  });
});

test('manual custom generation publishes immediately and branches from the same camera result after reopening', async ({ app }, info) => {
  const { training, sfm, first, calls, sparse } = await customProject(app);
  const original = operationRow(app, training.operationId);
  const { dialog, trainer, start } = await openRetraining(app, original, 'fast');
  await expect(dialog).toContainText(`${inputs[0].count} 个拍摄位置`);
  await app.page.screenshot({ path: info.outputPath('retrain-dialog.png'), animations: 'disabled' });
  // A native modal makes menus mounted outside the dialog inert.
  await app.selectGpu(componentGpu.id);
  await expect(dialog).toBeVisible();
  await dialog.locator('[data-engine="brush"] input[value="high"]').check();
  await expect(trainer.locator('option[value="instantgs"]')).toBeEnabled();
  await trainer.selectOption('instantgs');
  const instant = dialog.locator('section[data-engine="instantgs"]');
  await expect(instant.locator('.engine-status .engine-link')).toHaveText('获取组件');
  await expect(start).toBeDisabled();
  await instant.locator('.engine-fine-toggle').click();
  await instant.locator('[data-option="--iterations"]').fill('1750');
  await expect(instant.locator('[data-option="--iterations"]')).toHaveValue('1750');
  await expect(instant.locator('.engine-summary-line')).toContainText('已微调');
  await instant.locator('.engine-fine-toggle').click();
  await expect(instant).toContainText('1,750');
  await expect(start).toBeDisabled();
  await trainer.selectOption('brush');
  await expect(dialog.locator('[data-engine="brush"] input[value="high"]')).toBeChecked();
  await expect(start).toBeEnabled();
  await dialog.getByRole('button', { name: '取消', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  expect((await desktop(app)).operations).toEqual([training, sfm]);
  expect((await versions(app, first.projectId)).activeModel).toBe(first.selector);
  await retrain(app, original, 'fast', 'balanced');
  const state = await settled(app, 'completed', 'completed');
  const [next] = state.operations;
  expect(state.operations.slice(1)).toEqual([training, sfm]);
  const current = await expectPublication(app, next, 'balanced', sfm.artifactId!);
  expect(current.projectId).toBe(first.projectId);
  expect(current.path).not.toBe(first.path);
  expect(current.bytes).not.toBe(first.bytes);
  expect(await cameras(path.join(next.output!, 'dataset'))).toEqual(sparse);
  expect(await cameras(sfm.output!)).toEqual(sparse);
  const after = await app.snapshot();
  expect(reconstructionCalls(after)).toEqual(calls);
  expect(trainingCalls(after).map(c => flags(c.args)['--total-train-iters']))
    .toEqual([String(ordinary.fast.steps), String(ordinary.balanced.steps)]);
  const checkHistory = async () => {
    const history = await openProjectHistory(app, first.projectId);
    await expect(history.locator('li.execution-row .execution-title')).toHaveText([
      '相机重建', 'Splat 训练', '结果发布', 'Splat 训练', '结果发布',
    ]);
    await expectBranch(app, operationRow(app, sfm.operationId), operationRow(app, next.operationId));
    await expectOldModel(app, operationRow(app, training.operationId), 'fast', first);
    expect((await versions(app, first.projectId)).activeModel).toBe(current.selector);
    expect(await sha(current.path)).toBe(current.bytes);
  };
  await checkHistory();
  await app.stop();
  await app.start();
  expect((await desktop(app)).operations).toEqual(state.operations);
  expect(trainingCalls(await app.snapshot())).toEqual(trainingCalls(after));
  expect(await expectPublication(app, next, 'balanced', sfm.artifactId!)).toEqual(current);
  await checkHistory();
});

async function changeControl(app: NativeApp, agent: boolean) {
  const before = await desktop(app);
  expect(before).toMatchObject({ agent: !agent, active: null, settling: false });
  const controls = app.page.locator('.topbar .control-pair');
  const button = controls.getByRole('button', { name: agent ? 'Agent 接管' : '人工接管', exact: true });
  await button.click();
  await expect(button).toHaveAttribute('aria-pressed', 'true');
  await expect(controls).toHaveAttribute('aria-busy', 'false');
  const revision = before.revision + 1;
  await expect.poll(() => desktop(app)).toMatchObject({ agent, revision, active: null, settling: false });
  return revision;
}

test('ordinary projects can retrain twice with Brush while preserving the original task, steps and model', async ({ app }, info) => {
  const ref = await generate(app);
  const before = await completed(app);
  const task = app.task(before);
  const projectId = task.project_id;
  const { path: root, state } = app.project(before);
  expect(state.artifactManifests.entries).toMatchObject({
    reconstruction: { artifactIdentity: expect.any(String) }, trainingDataset: { artifactIdentity: expect.any(String) },
  });
  const file = path.join(root, 'final.ply');
  const original = { projectId, selector: 'original', path: file, bytes: await sha(file) };
  const dataset = path.join(root, 'work/brush/dataset');
  const sparse = await cameras(dataset);
  await openProjectHistory(app, projectId, ref.taskId);
  await expectPhotoTimeline(app, ref, 'completed', 'gui');
  await expectTaskConfiguration(app, ref.taskId, inputs[0].name, 'fast');
  expect(await versions(app, projectId)).toMatchObject({ activeModel: null, canRetrainOriginal: true, results: [] });
  const row = runSteps(app, ref, 'trainingSplats');
  await expect(row.locator('button.step-retrain')).toBeEnabled();
  await expectLocation(app, row, file);
  const revision = (await settled(app)).revision;
  const refused = (controlRevision: number) => app.page.evaluate(async args => {
    try { return await (window as any).__TAURI_INTERNALS__.invoke('start_project_retraining', args); }
    catch (error) { return { error }; }
  }, { controlRevision, request: { projectId, expectedArtifactId: null, trainer: 'brush', quality: 'high', gpu: 'e2e-gpu-0' } });
  const agent = await changeControl(app, true);
  await expect(stepTimeline(app).locator('.step-retrain')).toHaveCount(0);
  expect(await refused(agent)).toMatchObject({ error: { code: 'CONTROL_NOT_GRANTED' } });
  const manual = await changeControl(app, false);
  expect(await refused(revision)).toMatchObject({ error: { code: 'CONTROL_CHANGED' } });
  expect((await desktop(app)).operations).toEqual([]);
  await retrain(app, row, 'fast', 'high');
  const first = await settled(app, 'completed');
  expect(first.operations).toHaveLength(1);
  const [one] = first.operations;
  const previous = await expectPublication(app, one, 'high', null);
  expect(previous.projectId).toBe(projectId);
  expect(previous.bytes).not.toBe(original.bytes);
  expect(await cameras(path.join(one.output!, 'dataset'))).toEqual(sparse);
  await expectPhotoTimeline(app, ref, 'completed', 'gui', 2);
  await expectBranch(app, runSteps(app, ref, 'reconstructing'), operationRow(app, one.operationId));
  await expectOldModel(app, row, 'fast', original);
  // The original-model dialog can no longer publish after the active model changed.
  expect(await refused(manual)).toMatchObject({ error: { code: 'STALE_REVISION' } });
  expect((await desktop(app)).operations).toEqual([one]);
  await app.stop();
  await app.start();
  await openProjectHistory(app, projectId, ref.taskId);
  await retrain(app, operationRow(app, one.operationId), 'high', 'balanced');
  const second = await settled(app, 'completed', 'completed');
  const [two] = second.operations;
  expect(second.operations.slice(1)).toEqual([one]);
  const current = await expectPublication(app, two, 'balanced', null);
  expect(current.projectId).toBe(projectId);
  expect(new Set([original.path, previous.path, current.path]).size).toBe(3);
  expect(new Set([original.bytes, previous.bytes, current.bytes]).size).toBe(3);
  const after = await app.snapshot();
  expect(after.tasks).toHaveLength(1);
  expect(app.task(after, ref.taskId)).toMatchObject({ run_id: ref.runId, project_id: projectId,
    status: 'completed', quality: 'fast', runs: task.runs });
  expect(app.project(after, ref.taskId).state.artifactManifests).toEqual(state.artifactManifests);
  expect(reconstructionCalls(after)).toEqual(reconstructionCalls(before));
  expect(trainingCalls(after).map(c => flags(c.args)['--total-train-iters']))
    .toEqual([ordinary.fast, ordinary.high, ordinary.balanced].map(tier => String(tier.steps)));
  expect(await cameras(dataset)).toEqual(sparse);
  expect(await cameras(path.join(two.output!, 'dataset'))).toEqual(sparse);
  await expectPhotoTimeline(app, ref, 'completed', 'gui', 4);
  await expectBranch(app, runSteps(app, ref, 'reconstructing'), operationRow(app, two.operationId));
  await expect(operationRow(app, one.operationId).locator('.branch-rail.arm')).toBeVisible();
  await operationRow(app, two.operationId).scrollIntoViewIfNeeded();
  await app.page.screenshot({ path: info.outputPath('retrain-branch.png'), animations: 'disabled' });
  await expectOldModel(app, runSteps(app, ref, 'trainingSplats'), 'fast', original);
  await expectOldModel(app, operationRow(app, one.operationId), 'high', previous);
  expect((await versions(app, projectId)).activeModel).toBe(current.selector);
  expect(await sha(current.path)).toBe(current.bytes);
});

test('an open read-only reader stays pinned to the original bytes across a successful retraining', async ({ app }) => {
  const { training, first } = await customProject(app);
  const projectId = first.projectId;
  const descriptor = await app.page.evaluate(async ({ projectId, selector }) =>
    (window as any).__TAURI_INTERNALS__.invoke('prepare_gaussian_preview',
      { projectId, historyArtifactId: 'pinned:' + selector }), { projectId, selector: first.selector });
  try {
    await retrain(app, operationRow(app, training.operationId), 'fast', 'balanced');
    const [next] = (await settled(app, 'completed', 'completed')).operations;
    expect(next.published).toBe(true);
    expect((await versions(app, projectId)).activeModel).toBe(next.artifactId);
    expect(await sha(path.join(next.output!, 'final.ply'))).not.toBe(first.bytes);
    const actual = await app.page.evaluate(async ({ readToken, fileSize }) => {
      const chunk = await (window as any).__TAURI_INTERNALS__.invoke('read_gaussian_preview_chunk', undefined,
        { headers: { 'x-ooosplat-preview-token': readToken, 'x-ooosplat-offset': '0', 'x-ooosplat-length': String(fileSize) } });
      const hash = new Uint8Array(await crypto.subtle.digest('SHA-256', new Uint8Array(chunk)));
      return Array.from(hash, n => n.toString(16).padStart(2, '0')).join('');
    }, descriptor);
    expect(actual).toBe(first.bytes);
  } finally {
    await app.page.evaluate(projectId =>
      (window as any).__TAURI_INTERNALS__.invoke('release_gaussian_preview', { projectId }), projectId);
  }
});

test.describe('stop a manual training branch', () => {
  const gate = 'retraining-in-progress';
  test.use({ scenario: { name: 'stop-manual-retraining', inputs, faults: [
    { operation: 'brush:train', occurrence: 2, outcome: 'success', trainingIteration: 3000, gate },
  ] } });

  test('stopping preserves the active model and the retry target across a control change and restart', async ({ app }) => {
    const { training, sfm, first, calls } = await customProject(app);
    await retrain(app, operationRow(app, training.operationId), 'fast', 'high');
    await expect.poll(async () => (await app.snapshot()).pending).toContain(gate);
    const active = await desktop(app);
    const [attempt] = active.operations;
    expect(attempt).toMatchObject({ operationId: active.active, projectId: first.projectId,
      source: 'gui', status: 'running', kind: 'training', manualGeneration: true,
      fromArtifact: sfm.artifactId, published: false });
    await expect(operationRow(app, attempt.operationId)).toHaveAttribute('data-status', 'running');
    await expect(projectRow(app, first.projectId).locator('.status-copy')).toHaveText('运行中');
    await expect(projectRow(app, first.projectId).locator('.preview-link')).toBeEnabled();
    if (process.env.OOOSPLAT_E2E_REQUIRE_PREVIEW === '1') {
      await projectRow(app, first.projectId).locator('.preview-link').click();
      const viewer = app.page.locator('.preview-workspace');
      await expect(viewer.locator('.preview-control-note')).toHaveText('重训前模型 · 只读预览');
      await expect(viewer.locator('.preview-editor-tools, .preview-export-menu, .transform-panel')).toHaveCount(0);
      await app.page.getByRole('button', { name: '返回任务', exact: true }).click();
      await expect(viewer).toHaveCount(0);
    }
    await expect(projectRow(app, first.projectId).locator('.danger-link')).toBeDisabled();
    await expectLockedQuality(app.page.locator('.project-configuration-detail'), 'custom');
    await expect(stepTimeline(app).locator('button.step-retrain')).toHaveCount(0);
    expect((await versions(app, first.projectId)).activeModel).toBe(first.selector);
    expect(await sha(first.path)).toBe(first.bytes);
    await stopAction(app).click();
    const stopped = await settled(app, 'cancelled', 'completed');
    expect(stopped.agent).toBe(false);
    expect(stopped.operations.slice(1)).toEqual([training, sfm]);
    expect(stopped.operations[0]).toMatchObject({ operationId: attempt.operationId, published: false,
      fromArtifact: sfm.artifactId, artifactId: null });
    await expect(operationRow(app, attempt.operationId)).toHaveAttribute('data-status', 'cancelled');
    await expect(stopAction(app)).toHaveCount(0);
    const cancelled = await expandStep(operationRow(app, attempt.operationId));
    await expect(cancelled).toContainText('当前模型未更改');
    await expect(cancelled.locator('.version-actions, .step-preview')).toHaveCount(0);
    expect(await expectPublication(app, training, 'fast', sfm.artifactId!)).toEqual(first);
    await changeControl(app, true);
    await expect(stepTimeline(app).locator('button.step-retrain')).toHaveCount(0);
    await app.stop();
    await app.start();
    expect(await desktop(app)).toMatchObject({ active: null, agent: false, operations: stopped.operations });
    expect(await expectPublication(app, training, 'fast', sfm.artifactId!)).toEqual(first);
    await expect(operationRow(app, attempt.operationId)).toHaveAttribute('data-status', 'cancelled');
    await retrain(app, operationRow(app, training.operationId), 'fast', 'balanced');
    const done = await settled(app, 'completed', 'cancelled', 'completed');
    expect(done.operations.slice(1)).toEqual(stopped.operations);
    const [retry] = done.operations;
    const model = await expectPublication(app, retry, 'balanced', sfm.artifactId!);
    expect(model.projectId).toBe(first.projectId);
    expect(model.bytes).not.toBe(first.bytes);
    await expectBranch(app, operationRow(app, sfm.operationId), operationRow(app, retry.operationId));
    await expect(operationRow(app, attempt.operationId).locator('.branch-rail.arm')).toBeVisible();
    await expectOldModel(app, operationRow(app, training.operationId), 'fast', first);
    const snapshot = await app.snapshot();
    expect(reconstructionCalls(snapshot)).toEqual(calls);
    expect(trainingCalls(snapshot).map(c => c.outcome)).toEqual(['success', 'cancelled', 'success']);
  });
});
