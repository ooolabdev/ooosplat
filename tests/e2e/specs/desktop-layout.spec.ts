import { randomUUID } from 'node:crypto';
import { mkdir } from 'node:fs/promises';
import path from 'node:path';
import type { TestInfo } from '@playwright/test';
import { test, expect, type NativeApp } from '../fixtures/native';
import {
  expandStep, expectCleanHistory, expectCollapsedSteps, expectControlBar, expectLogScope, expectOpenStep,
  expectPhotoTimeline, expectStepParameter, expectTaskConfiguration, lastRunStep, openProjectHistory, projectRow, runSteps,
  stepButton, stepTimeline, stopAction,
} from './desktop-projects';

test.use({ startClosed: true, scenario: { name: 'desktop-layout', inputs: [
  { name: '工作室环拍', kind: 'images', count: 30 },
] } });

async function capture(app: NativeApp, info: TestInfo, name: string) {
  await app.page.screenshot({ path: info.outputPath(name + '.png'), animations: 'disabled' });
  await info.attach(name, { path: info.outputPath(name + '.png'), contentType: 'image/png' });
}

async function compactLayout({ page }: NativeApp) {
  await page.setViewportSize({ width: 1100, height: 680 });
  await page.locator('.zoom-trigger').click();
  for (let step = 0; step < 4; step++) await page.locator('.zoom-controls > button').last().click();
  await expect(page.locator('.zoom-trigger')).toHaveText('140%');
  await page.locator('.zoom-trigger').click();
}

test('custom controls and both mask layers fit a compact enlarged desktop', async ({ app }, info) => {
  await app.start();
  const { page } = app;
  await app.chooseInputs();
  await app.quality('custom');
  const panel = page.locator('.engine-panel');
  await panel.scrollIntoViewIfNeeded();
  await capture(app, info, 'custom-presets');
  const toggles = panel.locator('.engine-fine-toggle');
  for (const toggle of await toggles.all()) await toggle.click();
  await expect(panel.locator('.engine-number')).toHaveCount(4);
  const checkBounds = async () => {
    const layout = await panel.evaluate(el => {
      const surface = getComputedStyle(el.closest('.control-pane')!).backgroundColor;
      const controls = [...el.querySelectorAll('.engine-levels, input[type=number], select')];
      return {
        colorsMatch: controls.every(input => getComputedStyle(input).backgroundColor === surface),
        overflow: el.scrollWidth - el.clientWidth,
      };
    });
    expect(layout.colorsMatch).toBe(true);
    expect(layout.overflow).toBeLessThanOrEqual(1);
  };
  await checkBounds();
  await capture(app, info, 'custom-details');
  await compactLayout(app);
  await page.locator('.language-action').click();
  await expect(page.locator('html')).toHaveAttribute('lang', 'en');
  await panel.locator('input[data-option="--steps"]').scrollIntoViewIfNeeded();
  await checkBounds();
  await capture(app, info, 'custom-compact');
  await page.getByRole('radiogroup', { name: 'Generation quality', exact: true })
    .getByRole('radio', { name: /^Balanced/ }).click();
  const maskEntry = page.locator('.material-inspector .mask-ai-entry');
  await expect(maskEntry).toBeEnabled();
  await maskEntry.click();
  const editor = page.locator('dialog.ai-mask-editor');
  await expect(editor).toBeVisible();
  await editor.locator('[data-mask-preset="custom"]').click();
  await expect(editor.locator('.mask-query')).toBeVisible();
  const bounds = await editor.evaluate(el => ({
    overflow: el.scrollWidth - el.clientWidth,
    viewWidth: el.getBoundingClientRect().width - window.innerWidth,
    imageHeight: el.querySelector('.mask-stage')!.getBoundingClientRect().height,
    layerDescriptions: [...el.querySelectorAll('[data-mask-role]')].map(button => {
      const title = button.querySelector('strong')!.getBoundingClientRect();
      const status = button.querySelector('span')!.getBoundingClientRect();
      const hint = button.querySelector('small')!.getBoundingClientRect();
      return hint.top >= Math.max(title.bottom, status.bottom);
    }),
  }));
  expect(bounds.layerDescriptions).toEqual([true, true]);
  expect(bounds.viewWidth).toBeLessThanOrEqual(1);
  expect(bounds.overflow).toBeLessThanOrEqual(1);
  expect(bounds.imageHeight).toBeGreaterThan(50);
  await capture(app, info, 'mask-compact');
  await editor.locator('[data-mask-role="background"]').click();
  await expect(editor.locator('[data-mask-preset]')).toHaveCount(1);
  await editor.locator('.mask-cancel').click();
  await expect(editor).toHaveCount(0);
});

test('setup, mode and task list share the desktop layout in both themes', async ({ app }, info) => {
  for (const dir of ['.codex', '.claude']) await mkdir(path.join(app.root, 'agent-home', dir), { recursive: true });
  await app.start();
  const { page } = app;
  await page.setViewportSize({ width: 1280, height: 800 });
  await app.chooseInputs();
  const button = (name: string) => page.getByRole('button', { name, exact: true });
  const projects = page.locator('.projects-pane');
  const draft = projects.locator('.new-task-group .project-row[data-draft-id][aria-pressed="true"]');
  const groups = projects.locator('.group-heading .group-toggle > span');
  await expect(draft).toBeVisible();
  await expectControlBar(app);
  for (const [control, hint] of [['人工接管', '人工接管'], ['Agent 接管', 'Agent 接管']]) {
    const item = button(control);
    await item.hover();
    await expect.poll(() => item.evaluate(el => getComputedStyle(el, '::after').content)).toContain(hint);
  }
  await page.mouse.move(0, 0);
  const draftId = await draft.getAttribute('data-draft-id');
  const materialId = await page.locator('.material-item[data-material-id]').getAttribute('data-material-id');
  const summary = projects.locator('.archive-summary.task-summary');
  const add = projects.locator('.new-task-group .group-heading .group-add-action');
  await expect(projects.locator('.pane-header h2')).toHaveText('任务列表');
  await expect(projects.locator('.pane-header .refresh-action')).toHaveAccessibleName('刷新');
  await expect(projects.locator('.pane-header .group-add-action, .running-task-group')).toHaveCount(0);
  await expect(groups).toHaveText(['新任务', '已完成', '未完成']);
  await expect(summary.locator('small')).toHaveText(['新任务', '已完成', '未完成']);
  await expect(summary.locator('b')).toHaveText(['1', '0', '0']);
  await expect(add).toHaveAccessibleName('新增');
  await expect(projects.locator('.new-task-group .queue-toggle')).toHaveAccessibleName('自动执行下一个任务');
  await expect(projects.locator('.completed-task-group .completed-import-actions .group-add-action')).toBeVisible();
  await expect(projects.locator('.history-view, .execution-filters')).toHaveCount(0);
  await capture(app, info, 'workspace');
  await button('Agent 接管').click();
  await expect(page.locator('.agent-row[data-agent-state="available"]')).toHaveCount(2);
  const settings = page.locator('.settings-dialog');
  const logos = settings.locator('.agent-row img');
  await expect(logos).toHaveCount(4);
  await expect.poll(() => logos.evaluateAll(images => images.every(image =>
    image instanceof HTMLImageElement && image.naturalWidth > 0 && image.width === image.height))).toBe(true);
  await capture(app, info, 'setup');
  const status = settings.locator('.agent-mode > button');
  await expect(status).toContainText('人工接管');
  await status.click();
  await expect(settings.getByRole('note')).toContainText('接入与接管');
  await page.keyboard.press('Escape');
  await expect(settings.getByRole('note')).toHaveCount(0);
  const setup = settings.locator('[data-agent-client="claude"] [data-agent-action="manual"]');
  await setup.click();
  const prompt = settings.locator('dialog[open]');
  const field = prompt.locator('textarea[readonly]');
  await expect(field).toHaveValue(/不要接管或启动任务/);
  const guide = await page.evaluate(() => (window as any).__TAURI_INTERNALS__
    .invoke('agent_connection_guide', { client: 'claude' }));
  expect(guide).toMatch(/SETUP\.md$/);
  expect(await field.inputValue()).toContain(guide);
  await expect(prompt.locator('[data-agent-action="path"]')).toHaveCount(0);
  // The complete, directly copyable path can exceed the dialog's 236px
  // auto-size limit in a deep worktree. Only that case may scroll.
  expect(await field.evaluate(el => {
    if (el.scrollWidth > el.clientWidth + 1) return false;
    if (el.scrollHeight <= el.clientHeight + 1) return true;
    if (el.clientHeight !== 236 || !['auto', 'scroll'].includes(getComputedStyle(el).overflowY)) return false;
    el.scrollTop = el.scrollHeight;
    const reachedEnd = el.scrollTop + el.clientHeight >= el.scrollHeight - 1;
    el.scrollTop = 0;
    return reachedEnd;
  })).toBe(true);
  await expect(prompt.locator('[data-agent-action="copy"]')).toBeInViewport({ ratio: .99 });
  await expect(prompt.locator('[data-agent-action="check"]')).toBeInViewport({ ratio: .99 });
  await capture(app, info, 'manual-setup');
  await page.keyboard.press('Escape');
  await expect(prompt).toHaveCount(0);
  await expect(setup).toBeFocused();
  await page.locator('[data-agent-client="codex"] [data-agent-action="connect"]').click();
  await expect(page.locator('[data-agent-state="configured"]')).toHaveCount(1);
  await capture(app, info, 'configured');
  await button('关闭设置').click();
  await button('Agent 接管').click();
  await expect(page.locator('[data-agent-connection="waiting"]')).toBeVisible();
  await expect(draft).toHaveAttribute('data-draft-id', draftId!);
  await capture(app, info, 'waiting');
  await button('设置').click();
  await page.getByRole('combobox', { name: '外观' }).selectOption('dark');
  await page.getByRole('tab', { name: 'Agent 接入' }).click();
  await page.locator('[data-agent-action="more"]').click();
  await expect(page.getByRole('menu')).toBeVisible();
  await capture(app, info, 'setup-dark');
  await page.keyboard.press('Escape');
  await expect(page.getByRole('menu')).toHaveCount(0);
  await button('关闭设置').click();
  await compactLayout(app);
  await page.locator('.language-action').click();
  await expect(page.locator('html')).toHaveAttribute('lang', 'en');
  await expectControlBar(app);
  await expect(page.locator('[data-agent-connection="waiting"]')).toBeVisible();
  await capture(app, info, 'compact');
  await expect(draft).toHaveAttribute('data-draft-id', draftId!);
  await expect(projects.locator('.pane-header h2')).toHaveText('Task List');
  await expect(projects.locator('.pane-header .refresh-action')).toHaveAccessibleName('Refresh');
  await expect(groups).toHaveText(['New Tasks', 'Completed', 'Unfinished']);
  await expect(summary.locator('small')).toHaveText(['New Tasks', 'Completed', 'Unfinished']);
  await expect(add).toHaveAccessibleName('Add');
  await expect(add).toBeInViewport({ ratio: 0.98 });
  for (const selector of ['.topbar', '.projects-pane .pane-header', '.new-task-group .group-heading', '.control-pane']) {
    const section = page.locator(selector);
    expect(await section.evaluate(el => el.scrollWidth <= el.clientWidth + 1), selector).toBe(true);
    if (selector === '.control-pane') continue; // The task form scrolls vertically.
    for (const control of await section.locator('button:visible, select:visible').all()) {
      await expect(control).toBeInViewport({ ratio: 0.98 });
    }
  }
  const help = page.locator('.capture-help-trigger');
  const advice = page.locator('.input-label-row [role="tooltip"]');
  await help.hover();
  await expect(advice).toBeVisible();
  await expect(advice).toBeInViewport({ ratio: 0.99 });
  await page.mouse.move(0, 0);
  await expect(advice).toBeHidden();
  await help.focus();
  await expect(advice).toBeVisible();
  await expect(advice).toBeInViewport({ ratio: 0.99 });
  await button('Settings').click();
  await page.locator('#settings-tab-mcp').click();
  await expect(page.locator('[data-agent-state="configured"]')).toHaveCount(1);
  await capture(app, info, 'compact-setup');
  expect(await page.locator('.agent-list').evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  await button('Close settings').click();
  await page.locator('.language-action').click();
  await button('人工接管').click();
  await expect(button('人工接管')).toHaveAttribute('aria-pressed', 'true');

  // Adding a task also opens the collapsed group. The first draft keeps its material.
  await projects.locator('.new-task-group .group-toggle').click();
  await expect(draft).toBeHidden();
  await add.click();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(projects.locator('.new-task-group .project-row[data-draft-id]')).toHaveCount(2);
  await expect(summary.locator('b')).toHaveText(['2', '0', '0']);
  await expect(draft).toBeVisible();
  await expect(draft).not.toHaveAttribute('data-draft-id', draftId!);
  await expect(page.locator('.material-item')).toHaveCount(0);
  await projects.locator(`.new-task-group .project-row[data-draft-id="${draftId}"]`).click();
  await expect(draft).toHaveAttribute('data-draft-id', draftId!);
  await expect(page.locator('.material-item')).toHaveAttribute('data-material-id', materialId!);
  expect((await app.snapshot()).tasks).toEqual([]);
});

test.describe('long-running Agent task', () => {
  test.use({ startClosed: false, scenario: { name: 'desktop-layout-review', reviewFixture: true,
    inputs: [{ name: '静物环拍_白色陶瓷花瓶', kind: 'images', count: 30, width: 96, height: 64, alpha: false, jpeg: false }],
    faults: [{ operation: 'brush:train', occurrence: 1, outcome: 'success', trainingIteration: 3200, gate: 'training' }],
  } });

  test('the running project, takeover and review stay identifiable in both languages', async ({ app }, info) => {
    const { page } = app;
    await page.setViewportSize({ width: 1280, height: 800 });
    const button = (name: string) => page.getByRole('button', { name, exact: true });
    const cli = async (args: string[]) => {
      const reply = await app.runCli(['--json', ...args], 'ooosplat-e2e');
      expect(reply.code).toBe(0);
      return JSON.parse(reply.stdout);
    };
    await button('Agent 接管').click();
    await expect(button('Agent 接管')).toHaveAttribute('aria-pressed', 'true');
    const revision = String((await cli(['control', 'status'])).revision);
    const { session } = await cli(['control', 'connect', '--control-revision', revision]);
    const receipt = await cli(['--no-wait', '--agent-session', session, '--control-revision', revision,
      '--request-id', randomUUID(), 'generate', (await app.snapshot()).inputs[0], '--quality', 'fast',
      '--gpu', 'e2e-gpu-0', '--geometry-assistance', 'false', '--projects-root', path.join(app.root, 'projects'),
      '--review-goal', '保留花瓶口沿和底部细节，检查侧面有无重影。']);
    app.taskId = receipt.taskId;
    await expect.poll(async () => (await app.snapshot()).pending).toContain('training');
    await expect.poll(async () => app.task(await app.snapshot()).current).toBe(3200);
    const task = app.task(await app.snapshot());
    const projectId = task.project_id;
    await openProjectHistory(app, projectId, receipt.taskId);
    await expect(projectRow(app, projectId)).toHaveAttribute('data-task-id', receipt.taskId);
    await expect(page.locator('.new-task-group .project-row.selected[aria-pressed="true"]')).toHaveAttribute('data-project-id', projectId);
    await expect(page.locator('.running-task-group')).toHaveCount(0);
    const groupLabel = page.locator('.new-task-group .group-toggle > span');
    await expect(groupLabel).toHaveText('新任务');
    await expect(page.locator('.agent-review')).toBeVisible();
    await expectControlBar(app);
    const activity = projectRow(app, projectId).locator('.project-activity');
    await expect(activity.locator('.task-origin')).toHaveText('Agent');
    await expect(activity).toContainText('Splat 训练');
    const config = await expectTaskConfiguration(app, receipt.taskId, '静物环拍_白色陶瓷花瓶', { agent: 'fast' });
    await expect(config.locator('.generation-gpu-value')).toContainText('E2E GPU 0');
    await expect(config.locator('.generation-hardware-section').getByRole('combobox')).toHaveCount(0);
    const history = stepTimeline(app);
    const row = runSteps(app, receipt, 'trainingSplats');
    const toggle = stepButton(row);
    await expectPhotoTimeline(app, receipt, 'running');
    await expectCollapsedSteps(app);
    await expect(history.locator(':scope > li.pending')).toHaveCount(1);
    await expect(history.locator('li.pending.execution-row')).toHaveCount(0);
    await expect(toggle.locator('.execution-title')).toHaveText('Splat 训练');
    await expect(toggle.locator('small')).toHaveCount(0);
    const phase = page.locator('.live-process .current-phase');
    await expect(phase.locator('b')).toHaveText('Splat 训练');
    await expect(phase).not.toContainText('%');
    await expect(phase.locator('.stage-percentage')).toHaveCount(0);
    expect(task.progress).toBeGreaterThan(0);
    expect(task.progress).toBeLessThan(100);
    const stagePercent = task.progress.toFixed(1) + '%';
    const overall = task.estimated_progress.toFixed(1) + '%';
    expect(stagePercent).not.toBe(overall);
    await expect(row).toHaveClass(/\bactive\b/);
    await expect(toggle.locator('.stage-percentage')).toHaveText(stagePercent);
    await expect(history.locator('.execution-row.active .stage-percentage')).toHaveCount(1);
    await expect(page.locator('.live-process .live-heading .mono')).toHaveText(overall);
    await expect(activity.locator('.row-percent')).toHaveText(overall);
    await expect(toggle.locator('.by-agent')).toHaveText('Agent');
    await expectLogScope(app, '任务日志');
    await capture(app, info, 'active');
    const previous = runSteps(app, receipt, 'reconstructing');
    await expect(previous).toHaveClass(/\bdone\b/);
    await expect(stepButton(previous).locator('.step-duration')).toHaveText(/\d+ 秒$/);
    await expect(stepButton(previous).locator('.stage-percentage')).toHaveCount(0);
    await expandStep(previous);
    await expectLogScope(app, '步骤日志 · 相机重建');
    await expect(toggle.locator('.stage-percentage')).toHaveText(stagePercent);
    await toggle.click();
    await expect(toggle).toBeFocused();
    const details = await expectOpenStep(row);
    await expect(toggle.locator('.by-agent')).toHaveText('Agent');
    await expect(details.locator('.step-head')).toContainText('Agent 触发');
    await expectStepParameter(details, '训练步数', task.total.toLocaleString('zh-CN'));
    await expect(stepButton(previous)).toHaveAttribute('aria-expanded', 'false');
    await expectLogScope(app, '步骤日志 · Splat 训练');
    await expectCleanHistory(app, receipt.runId, receipt.taskId, projectId);
    await page.locator('.language-action').click();
    await expect(page.locator('html')).toHaveAttribute('lang', 'en');
    await expect(groupLabel).toHaveText('New Tasks');
    await expectOpenStep(row);
    await expect(toggle.locator('.execution-title')).toHaveText('Splat training');
    await expectLogScope(app, 'Step log · Splat training');
    await expectCleanHistory(app, receipt.runId, receipt.taskId, projectId);
    await expect(activity).toContainText('Splat training');
    await expect(activity.locator('.task-origin')).toHaveText('Agent');
    for (const size of ['active-english', 'active-english-compact']) {
      if (size === 'active-english-compact') await compactLayout(app);
      await expectControlBar(app);
      await expect(phase.locator('b')).toHaveText('Splat training');
      await expect(phase).not.toContainText('%');
      expect(await phase.locator('b').evaluate(node => node.scrollWidth <= node.clientWidth + 1)).toBe(true);
      await expect(toggle.locator('.stage-percentage')).toHaveText(stagePercent);
      expect(await toggle.evaluate(node => node.scrollWidth <= node.clientWidth + 1)).toBe(true);
      expect(await activity.evaluate(node => node.scrollWidth <= node.clientWidth + 1)).toBe(true);
      await expect(page.locator('.live-process .live-heading .mono')).toHaveText(overall);
      const stop = stopAction(app);
      await expect(stop).toHaveAccessibleName('Cancel task and stop all processes');
      await expect(stop).toBeEnabled();
      await stop.scrollIntoViewIfNeeded();
      await expect(stop).toBeInViewport({ ratio: 0.98 });
      await stop.click({ trial: true });
      await toggle.scrollIntoViewIfNeeded();
      await expect(toggle).toBeInViewport({ ratio: 0.98 });
      expect(await details.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
      const list = page.locator('.projects-pane');
      const count = list.locator('.unfinished .group-heading small');
      await count.scrollIntoViewIfNeeded();
      await expect(count).toBeInViewport({ ratio: 0.98 });
      const zoomTop = (await page.locator('.zoom-trigger').boundingBox())!.y;
      expect(await list.evaluate(el => el.getBoundingClientRect().bottom)).toBeLessThan(zoomTop);
      expect(await count.evaluate(el => el.getBoundingClientRect().bottom)).toBeLessThan(zoomTop);
      await capture(app, info, size);
    }
    await page.locator('.zoom-trigger').click();
    await page.locator('.zoom-reset').click();
    await expect(page.locator('.zoom-trigger')).toHaveText('100%');
    await page.locator('.zoom-trigger').click();
    await page.setViewportSize({ width: 1280, height: 800 });
    await toggle.click();
    await expectCollapsedSteps(app);
    await expectLogScope(app, 'Task log');
    await page.locator('.language-action').click();
    await expect(page.locator('html')).toHaveAttribute('lang', 'zh-CN');
    await button('人工接管').click();
    await expect(button('完成当前步骤后接管')).toBeFocused();
    await capture(app, info, 'execution');
    await page.keyboard.press('Escape');
    await expect(button('人工接管')).toBeFocused();
    await app.release('training');
    await expect(page.locator('[data-review-stage="delivery"]')).toBeVisible();
    await expect(page.locator('.control-pane .pane-header h1')).toHaveText('静物环拍_白色陶瓷花瓶');
    await expect(page.locator('.run-state')).toHaveText('等待 Agent 审核');
    const waiting = lastRunStep(app, receipt);
    await expect(waiting).toHaveAttribute('data-status', 'waiting');
    await expect(history.locator('.execution-row.active')).toHaveCount(0);
    await expect(stopAction(app)).toHaveCount(0);
    await expectTaskConfiguration(app, receipt.taskId, '静物环拍_白色陶瓷花瓶', { agent: 'fast' });
    await expect(history.locator('li.execution-row[data-status="waiting"]')).toHaveCount(1);
    const review = await expandStep(waiting);
    await expect(review.locator('.execution-status')).toHaveText('等待 Agent 审核');
    await expect(review.locator('time')).toHaveAttribute('datetime', /\d{4}-\d{2}-\d{2}T/);
    await capture(app, info, 'review');
  });
});
