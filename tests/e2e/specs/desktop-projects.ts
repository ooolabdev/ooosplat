import type { Locator } from '@playwright/test';
import { expect, type NativeApp, type TaskRef } from '../fixtures/native';

export const projectIdPattern = /^[a-f\d]{8}(?:-[a-f\d]{4}){3}-[a-f\d]{12}$/i;
export const projectRow = (app: NativeApp, id: string) =>
  app.page.locator(`.projects-pane .project-row[data-project-id="${id}"]`);
export const stepTimeline = (app: NativeApp) =>
  app.page.locator('.live-process ol.stage-timeline.project-executions');
export const stopAction = (app: NativeApp) => app.page.locator('.live-process .cancel-action');

export async function expectControlBar(app: NativeApp) {
  const header = app.page.locator('.topbar');
  const pair = header.locator('.topbar-actions .control-pair');
  await expect(pair).toBeVisible();
  await expect(pair.getByRole('button')).toHaveCount(2);
  await expect(header).not.toContainText(/\d%/);
  await expect(header.locator('.desktop-activity, .desktop-activity-note, .execution-track, .execution-percent, .desktop-stop, .cancel-action, [role="progressbar"]')).toHaveCount(0);
  await expect(header.getByRole('button', { name: /定位当前执行|停止当前执行|Locate current execution|Stop current execution/ })).toHaveCount(0);
  const offset = await pair.evaluate(element => {
    const bar = element.closest('.topbar')!.getBoundingClientRect();
    const controls = element.getBoundingClientRect();
    return Math.abs((controls.left + controls.right - bar.left - bar.right) / 2);
  });
  expect(offset, 'Control pair is centered across the full title bar').toBeLessThanOrEqual(1);
}

// These fixtures have a single folder or video. Check its saved location and
// original preset independently of the current control mode and transport.
export async function expectTaskConfiguration(app: NativeApp, taskId: string, source: string,
  expected: 'fast' | 'balanced' | 'high' | 'agent') {
  const task = app.task(await app.snapshot(), taskId);
  const config = app.page.locator('.project-detail-page > .project-configuration-detail');
  await expect(config).toBeVisible();
  await expect(app.page.locator('.project-detail-page > .project-configuration-detail ~ .live-process')).toBeVisible();
  await expect(config.locator('.source-input-card')).toContainText(source);
  await expect(config.locator('.material-add-actions, .material-remove')).toHaveCount(0);
  await expect(config.locator('.path-picker.compact.readonly small')).toHaveText(task.projects_root.replace(/^\\\\\?\\/, ''));
  await expect(app.page.locator('.project-detail-page .project-configuration-detail')).toHaveCount(1);
  const hardware = config.locator('.generation-hardware-section');
  if (expected === 'agent') {
    await expect(config.locator('.quality-settings, .quality-list, .more-settings-button, .planner-switch, [role="radio"]')).toHaveCount(0);
    await expect(hardware).toBeVisible();
  } else {
    const quality = config.getByRole('radiogroup', { name: '生成质量' });
    await expect(quality).toBeVisible();
    await expect(quality.getByRole('radio')).toHaveCount(3);
    await expect(quality.locator('[role="radio"]:disabled')).toHaveCount(3);
    await expect(quality.getByRole('radio', { checked: true }).locator('strong'))
      .toHaveText({ fast: '快速', balanced: '均衡', high: '精细' }[expected]);
    await expect(config.locator('.planner-switch:not(.geometry-assistance-switch)')).toBeDisabled();
    await expect(config.locator('.quality-settings [role="switch"]:enabled')).toHaveCount(0);
    if (task.status === 'running' || task.status === 'completed') {
      await expect(hardware).toHaveCount(0);
    } else if (task.gpu_selection || task.resolved_hardware) {
      await expect(hardware.locator('.generation-gpu-value')).toBeVisible();
    }
  }
  return config;
}

export async function openSavedSampling(config: Locator) {
  const more = config.locator('.more-settings-button');
  await expect(more).toHaveAttribute('aria-expanded', 'false');
  await more.click();
  await expect(more).toHaveAttribute('aria-expanded', 'true');
  const sampling = config.locator('.frame-sampling-control.disabled');
  const label = sampling.locator('.frame-sampling-head strong');
  const output = sampling.locator('output');
  await expect(label).toHaveText('调整帧率');
  await expect(label).toHaveCSS('color', await output.evaluate(element => getComputedStyle(element).color));
  await expect(sampling.locator(':enabled')).toHaveCount(0);
  return output;
}

const generationStages = [
  'probingVideo', 'extractingFrames', 'extractingFeatures', 'matching', 'reconstructing', 'trainingSplats', 'exporting',
] as const;
type GenerationStage = typeof generationStages[number];

// A candidate or export can refer to a task and run without being a stage of that run.
export const runSteps = (app: NativeApp, ref: TaskRef, stage?: GenerationStage) =>
  stepTimeline(app).locator(`:scope > li.execution-row[data-task-id="${ref.taskId}"][data-run-id="${ref.runId}"]:not([data-operation-id])`
    + (stage ? `[data-stage="${stage}"]` : ''));
export const lastRunStep = (app: NativeApp, ref: TaskRef) => runSteps(app, ref).last();
export const operationRow = (app: NativeApp, id: string) =>
  stepTimeline(app).locator(`:scope > li.execution-row[data-operation-id="${id}"]`);
export const stepButton = (row: Locator) => row.locator(':scope > button.step-toggle[aria-expanded]');

// The photo fixtures do one pass through SfM and training. Some entry points
// finish media analysis during admission, before the run's journal begins.
export async function expectPhotoTimeline(app: NativeApp, ref: TaskRef, status: 'completed' | 'running' | 'cancelled',
  source: 'cli' | 'gui' = 'cli', operations = 0) {
  const task = app.task(await app.snapshot(), ref.taskId);
  const run = task.runs.find((run: { run_id: string }) => run.run_id === ref.runId);
  expect(run).toMatchObject({ stages: expect.arrayContaining(['trainingSplats']) });
  const hasAnalysis = run.stages.includes('probingVideo') || run.stages.includes('planningFrames');
  const stages = generationStages.slice(hasAnalysis ? 0 : 1, status === 'completed' ? undefined : -1);
  const rows = runSteps(app, ref);
  await expect.poll(() => rows.evaluateAll(nodes => nodes.map(({ dataset: d }) => [d.stage, d.source, d.status])))
    .toEqual(stages.map((stage, i) => [stage, source, i === stages.length - 1 ? status : 'completed']));
  await expect(stepTimeline(app).locator(':scope > li.execution-row')).toHaveCount(stages.length + operations);
  return stages;
}

export async function expectCollapsedSteps(app: NativeApp) {
  const timeline = stepTimeline(app);
  await expect(timeline.locator('li.execution-row > button.step-toggle[aria-expanded="false"]').first()).toBeVisible();
  await expect(timeline.locator('li.execution-row:not(:has(> button.step-toggle[aria-expanded="false"])), .execution-details')).toHaveCount(0);
}

export async function expectOpenStep(row: Locator) {
  await expect(stepButton(row)).toHaveAttribute('aria-expanded', 'true');
  const details = row.locator('.one-step.execution-details');
  await expect(details).toBeVisible();
  await expect(details.locator('.execution-status')).toBeVisible();
  await expect(details.locator('.project-configuration-detail, .source-input-card, .quality-settings, .quality-list, .more-settings-button, .frame-sampling-control, .generation-hardware-section')).toHaveCount(0);
  const timeline = row.page().locator('.live-process .project-executions');
  await expect(timeline.locator('li.execution-row > button[aria-expanded="true"]')).toHaveCount(1);
  await expect(timeline.locator('.execution-details')).toHaveCount(1);
  return details;
}

export async function expandStep(row: Locator) {
  const button = stepButton(row);
  await expect(button).toBeVisible();
  if (await button.getAttribute('aria-expanded') === 'false') await button.click();
  return expectOpenStep(row);
}

export async function expectStepParameter(details: Locator, label: string, value: string) {
  const field = details.locator('.step-params > div').filter({ has: details.page().getByText(label, { exact: true }) });
  await expect(field.locator('dt')).toHaveText(label);
  await expect(field.locator('dd')).toHaveText(value);
}

export async function expectLogScope(app: NativeApp, heading: string) {
  const process = app.page.locator('.live-process');
  await expect(process.locator('.project-executions ~ .log-toolbar > span')).toHaveText(heading);
  const log = process.locator('.log-toolbar ~ .live-log');
  await expect(log).toBeVisible();
  await expect(log).toHaveRole('log');
  await expect(log).toHaveAccessibleName(new RegExp(heading + '$'));
  await expect(stepTimeline(app).locator('.log-toolbar, .live-log')).toHaveCount(0);
  return log;
}

export async function expectCleanHistory(app: NativeApp, ...ids: string[]) {
  await expect(app.page.locator('.project-parameters, details.project-executions, .execution-ids, .execution-ids-button')).toHaveCount(0);
  const timeline = stepTimeline(app);
  const presentation = await timeline.evaluate(list => [
    list.textContent,
    ...Array.from(list.querySelectorAll('[aria-label], [title]'), el => [el.getAttribute('aria-label'), el.getAttribute('title')].join(' ')),
  ].join('\n'));
  expect(presentation).not.toMatch(/编号|Reference IDs|(?:Task|Run|Operation|Project|Artifact) ID|\b(?:CLI|MCP)\b|续跑/);
  for (const id of ids) expect(presentation).not.toContain(id);
}

// A cold start may select a draft. Select by project identity even for duplicate names.
export async function openProjectHistory(app: NativeApp, projectId: string, taskId?: string) {
  expect(projectId).toMatch(projectIdPattern);
  const row = projectRow(app, projectId);
  await expect(row).toHaveCount(1);
  if (taskId) await expect(row).toHaveAttribute('data-task-id', taskId);
  const group = app.page.locator('.projects-pane .project-group').filter({ has: app.page.locator('.project-row[data-project-id="' + projectId + '"]') });
  const toggle = group.locator('.group-toggle');
  if (await toggle.getAttribute('aria-expanded') === 'false') await toggle.click();
  await expect(row).toBeVisible();
  // A short step project can have an action button at the row's midpoint.
  // Running tasks use a plain title, while saved projects have a title button.
  await row.locator('.project-title-line > .project-select, .project-title-line > strong').click();
  await expect(row).toHaveAttribute('aria-pressed', 'true');
  await expect(row).toHaveClass(/\bselected\b/);
  const history = stepTimeline(app);
  await expect(history).toBeVisible();
  return history;
}

export async function openTaskHistory(app: NativeApp, taskId: string) {
  const { project_id } = app.task(await app.snapshot(), taskId);
  return openProjectHistory(app, project_id, taskId);
}
