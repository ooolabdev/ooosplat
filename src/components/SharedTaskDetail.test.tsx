// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { LanguageProvider } from '../i18n';
import type { ExecutionRecord } from '../app/executionHistory';
import { mergeTask, type SharedTask, type TaskReview } from '../types/tasks';
import type { GpuSelection, ProjectSummary, ReshootRecipeSummary } from '../types/pipeline';

const mocks = vi.hoisted(() => ({ logs: vi.fn(), detail: vi.fn(), start: vi.fn(), cancel: vi.fn(), hint: vi.fn(), snapshot: vi.fn() }));
vi.mock('../lib/backend', () => ({ readSharedTaskLogs: mocks.logs, getProjectTaskDetail: mocks.detail, startGuiTask: mocks.start, cancelSharedTask: mocks.cancel, getMapperConnectionHint: mocks.hint, getSharedTask: mocks.snapshot }));
import { SharedTaskDetail } from './SharedTaskDetail';
import * as desktop from '../lib/desktopControl';

const task = (overrides: Partial<SharedTask> = {}): SharedTask => ({
  task_id: 'agent-1', run_id: 'run-1', project_id: null, project_path: null, input_path: 'E:\\Media\\orbit.mov', input_type: 'video',
  quality: 'balanced', source: 'mcp', task_kind: 'generation', planner_enabled: false, projects_root: 'E:\\Projects',
  status: 'running', stage: 'trainingSplats', revision: 2, sequence: 1, created_at: '2026-10-06T00:00:00Z', updated_at: '2026-10-06T00:01:00Z',
  elapsed_ms: 60000, progress: 25, estimated_progress: 65, current: 3750, total: 15000, eta_seconds: null,
  error: null, result: null, recent_events: [], ...overrides,
});
const project: ProjectSummary = { id: 'project-1', name: 'orbit', workspaceTaskId: 'agent-1', status: 'completed', projectPath: 'E:\\Projects\\orbit', finalPly: 'E:\\Projects\\orbit\\final.ply', fileSize: 2048, splatCount: 1500, createdAt: '2026-10-06T00:00:00Z', completedAt: '2026-10-06T00:01:00Z', durationMs: 60000, quality: 'balanced', sourceName: 'orbit.mov', registeredRatio: .9, points3d: 3000, failureMessage: null };
const page = (text = '', source = 'brush') => ({ entries: text ? [{ source, text, partial_line: false }] : [], next_cursor: 'next', cursor_reset: false, has_more: false, reset_reason: null });
const reshootRecipe: ReshootRecipeSummary = {
  options: { condition: 'appearance', allowFallback: true, sourceIdentity: 'source', inputIdentity: 'input', projection: 'perspective', imageMatchingStrategy: 'exhaustive' },
  initial: { reconstruction: 'incremental', training: 'cold' },
  actual: { reconstruction: 'incremental', training: 'cold' },
};
let root: Root, container: HTMLDivElement;
const resume = vi.fn();
const review: TaskReview = {
  goal: '保留雕像，移除背景', output: 'compressed-ply', maxRetries: 3, timeoutMinutes: 20,
  pending: 'reconstruction', deadline: '2026-12-28T09:15:00Z', closed: false,
  history: [
    { stage: 'masks', decision: 'correct', reason: '调整遮罩', at: '2026-12-28T08:45:00Z', runId: 'run-0' },
    { stage: 'reconstruction', decision: 'correct', reason: '调整匹配', at: '2026-12-28T08:50:00Z', runId: 'run-0' },
    { stage: 'reconstruction', decision: 'retry', reason: '保留边缘细节', at: '2026-12-28T08:55:00Z', runId: 'run-1' },
  ],
};
const render = async (value: SharedTask) => { await act(async () => root.render(<LanguageProvider><SharedTaskDetail key={`${value.task_id}:${value.run_id}`} task={value} project={value.project_id ? project : null} onResume={resume} showRuntimePanel={false} /></LanguageProvider>)); };
const button = (text: string) => [...container.querySelectorAll<HTMLButtonElement>('button')].find(button => button.textContent === text);
async function expandStage(stage: string) {
  const toggle = container.querySelector<HTMLButtonElement>(`.execution-row[data-stage="${stage}"] > .step-toggle`);
  expect(toggle, stage).not.toBeNull();
  if (toggle!.getAttribute('aria-expanded') !== 'true') await act(async () => toggle!.click());
}
const originalDecode = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype, 'decode');
beforeEach(() => {
  (globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  window.localStorage.setItem('ooo-splat-language', 'zh-CN');
  vi.resetAllMocks(); mocks.logs.mockResolvedValue(page()); mocks.detail.mockRejectedValue(new Error('No checkpoint')); mocks.hint.mockResolvedValue(null); mocks.snapshot.mockResolvedValue(null);
  Object.defineProperty(HTMLImageElement.prototype, 'decode', { configurable: true, value: vi.fn().mockResolvedValue(undefined) });
  container = document.createElement('div'); document.body.append(container); root = createRoot(container);
});
afterEach(async () => { await act(async () => root.unmount()); container.remove(); window.localStorage.clear();
  if (originalDecode) Object.defineProperty(HTMLImageElement.prototype, 'decode', originalDecode);
  else Reflect.deleteProperty(HTMLImageElement.prototype, 'decode');
});

it('shows new retry consent without waiting for a project detail and marks only actual completed retries', async () => {
  await render(task({generation_policy:{version:1,autoRetryEnabled:false,frameSamplingRatio:.5},status:'created',stage:null,project_id:null}));
  expect(container.querySelector('.planner-switch strong')?.textContent).toBe('自动重试');
  expect(container.querySelector('.planner-switch')?.getAttribute('aria-checked')).toBe('false');
  expect(container.textContent).not.toContain('已自动重试');
  await render(task({generation_policy:{version:1,autoRetryEnabled:true,frameSamplingRatio:.5},status:'completed',automatically_retried:true,project_id:null}));
  await expandStage('trainingSplats');
  expect(container.textContent).toContain('已自动重试');
});

it('retains the saved assistance setting in the step when an older checkpoint omits it', async () => {
  const policy = { version: 8 as const, autoRetryEnabled: true, frameSamplingRatio: null };
  mocks.detail.mockResolvedValue({ project, generationPolicy: policy });
  const unfinished = task({ status: 'failed', stage: 'reconstructing', project_id: project.id,
    generation_policy: { ...policy, geometryAssistanceEnabled: true } });
  await render(unfinished);
  await expandStage('reconstructing');
  expect(container.querySelector('.one-step')?.textContent).toContain('深度与法线辅助已开启');
  await render({ ...unfinished, runs: [{ run_id: unfinished.run_id!, kind: 'initial', run_observations: { geometryMode: 'off' } }] });
  expect(container.querySelector('.one-step')?.textContent).toContain('深度与法线辅助已关闭');
});

it('loads the full deferred historical tail on selection without overwriting current state or accepting an old run', async () => {
  const event = (message: string, sequence: number, runId = 'run-1') => ({
    sequence, kind:'log', level:'info', stage:'trainingSplats', engine:'brush', message, taskId:'agent-1', runId,
  }) as import('../types/pipeline').PipelineEvent;
  const historical = task({ status:'failed', stage:'trainingSplats', recent_events_deferred:true });
  let resolveOld!: (value:SharedTask)=>void;
  mocks.snapshot.mockImplementationOnce(()=>new Promise(resolve=>{resolveOld=resolve;}));
  await render(historical);
  expect(mocks.snapshot).toHaveBeenCalledWith(historical.task_id);
  const next = task({ ...historical, run_id:'run-2', revision:4, status:'cancelled' });
  mocks.snapshot.mockResolvedValueOnce(task({ ...next, status:'running', revision:3,
    recent_events:[event('restored-current-history',2,'run-2'),event('wrong-run-history',3)] }));
  await render(next);
  expect(container.querySelector('.live-log')?.textContent).toContain('restored-current-history');
  expect(container.querySelector('.live-log')?.textContent).not.toContain('wrong-run-history');
  expect(button('继续生成')).toBeDefined();
  await act(async()=>resolveOld(task({...historical,recent_events:[event('late-old-history',100)]})));
  expect(container.querySelector('.live-log')?.textContent).not.toContain('late-old-history');
});

describe('read-only Agent review', () => {
  it('shows the saved batch mask and only this run’s local edits when its node is open', async () => {
    const corrections = ['run-0', 'run-0', 'run-1'].map(runId => ({ ...review.history[0], runId }));
    await render(task({
      status: 'waiting', stage: 'extractingFrames', input_type: 'images', agent_created: true,
      review: { ...review, pending: 'masks', history: corrections },
      saved_mask_inputs: { mode: 'materials', items: [{
        id: 'photos', source: { kind: 'imageFolder', path: 'E:/photos' },
        projection: 'perspective', imageMatchingStrategy: 'exhaustive',
        masks: { background: null, foreground: {
          kind: 'combined', custom: { kind: 'external', source: { kind: 'imageFolder', path: 'E:/masks' } },
          recipe: { version: 1, target: 'person', shadows: true, bounds: null, negative: [], positive: [], strokes: [] },
        } },
      }] },
    }));
    const row = container.querySelector('.execution-row[data-stage="masks"]')!;
    expect(row.querySelector('.step-params')).toBeNull();
    await expandStage('masks');
    const facts = [...row.querySelectorAll('.step-params > div')].map(element => element.textContent);
    expect(facts).toEqual(['批量预设去除人物及影子', '自定义遮罩是', '局部修正1 次']);
    expect(row.textContent).not.toContain('E:/masks');
  });

  it('shows the current checkpoint budget across runs and the latest decision without a local continuation', async () => {
    await render(task({ status: 'waiting', review }));
    const summary = container.querySelector<HTMLElement>('.agent-review')!;
    expect(summary.dataset.reviewState).toBe('pending');
    expect(summary.dataset.reviewStage).toBe('reconstruction');
    expect(summary.textContent).toContain('待审核 · 相机重建');
    expect(summary.textContent).toContain(review.goal);
    expect(summary.textContent).toContain('压缩 PLY');
    expect(summary.textContent).toContain('还可修正 1 次');
    expect(summary.querySelector('time')?.dateTime).toBe(review.deadline);
    expect(summary.querySelector('[data-review-decision="retry"]')?.textContent).toContain('保留边缘细节');
    expect(summary.textContent).not.toContain('调整遮罩');
    expect(summary.querySelector('button, input, select')).toBeNull();
    expect(button('继续生成')).toBeUndefined();
    expect(mocks.start).not.toHaveBeenCalled();
    expect(resume).not.toHaveBeenCalled();
  });

  it.each([
    ['approve', 'Approved', 'ply', 'Standard PLY'], ['correct', 'Correction requested', 'sog', 'SOG'],
    ['retry', 'Retry requested', 'compressed-ply', 'Compressed PLY'], ['reject', 'Rejected', 'spz', 'SPZ'],
    ['timeout', 'Timed out', 'ply', 'Standard PLY'], ['exhausted', 'Retry limit reached', 'ply', 'Standard PLY'],
  ])('shows a closed %s result in English and hides stale deadlines and project actions', async (decision, label, output, format) => {
    window.localStorage.setItem('ooo-splat-language', 'en');
    await render(task({ project_id: project.id, status: 'interrupted', review: {
      ...review, closed: true, output, history: [{ ...review.history[0], stage: 'delivery', decision, reason: 'Final export' }],
    } }));
    const summary = container.querySelector<HTMLElement>('.agent-review')!;
    expect(summary.dataset.reviewState).toBe('closed');
    expect(summary.dataset.reviewStage).toBeUndefined();
    expect(summary.textContent).toContain('Review closed');
    expect(summary.textContent).toContain(format);
    expect(summary.textContent).toContain('Delivery · ' + label + ' · Final export');
    expect(summary.querySelector('time')).toBeNull();
    expect(button('Continue generation')).toBeUndefined();
    expect(resume).not.toHaveBeenCalled();
  });

  it('does not infer expiry from an invalid deadline or let another stage consume the current budget', async () => {
    const data = { ...review, pending: 'delivery', deadline: 'invalid' };
    await render(task({ status: 'waiting', review: data }));
    expect(container.querySelector('.agent-review')?.textContent).toContain('还可修正 3 次 · 审核时限 20 分钟');
    expect(container.querySelector('.agent-review time')).toBeNull();
    expect(button('继续生成')).toBeUndefined();
    await render(task({ status: 'waiting', review: { ...data, pending: null } }));
    expect(container.querySelector('.agent-review')?.textContent).toContain('当前无待审环节');
    expect(button('继续生成')).toBeDefined();
    expect(mocks.start).not.toHaveBeenCalled();
    expect(resume).not.toHaveBeenCalled();
  });
});

describe('reconstruction stop points and origin', () => {
  const original: desktop.ReconstructionCandidate = { id: 'a', revision: 4, status: 'active', inputImages: 30,
    registeredImages: 20, points3D: 320, overrides: { matching: 'sequential' } };
  const alternative: desktop.ReconstructionCandidate = { ...original, id: 'b', status: 'candidate', registeredImages: 26 };
  const list: desktop.ReconstructionList = { active: 'a', revision: 4, candidates: [original, alternative] };
  const show = async (changes: Partial<SharedTask> = {}, revision = 9, canDecide = true, recovery = false) => {
    const value = task({ status: 'waiting', substage: 'reconstruction', stage: 'reconstructing',
      project_id: project.id, input_type: 'images', input_path: 'photos', ...changes });
    await act(async () => root.render(<LanguageProvider><SharedTaskDetail task={value} project={project} onResume={resume}
      showRuntimePanel={false} controlRevision={revision} canDecide={canDecide}
      externalError={recovery ? '缺少文件' : undefined} externalErrorCode={recovery ? 'ARTIFACT_INVALID' : undefined} /></LanguageProvider>));
  };
  const click = async (selector: string) => {
    await act(async () => container.querySelector<HTMLButtonElement>(selector)!.click());
  };
  afterEach(() => { vi.restoreAllMocks(); });
  it.each([false, true])('pins rapid recovery across a pending refresh (removed=%s)', async removed => {
    const read = vi.spyOn(desktop, 'listReconstructionCandidates').mockResolvedValue(list);
    const decision = vi.spyOn(desktop, 'decideReconstructionCandidate');
    const inspect = vi.spyOn(desktop, 'inspectReconstructionCandidate').mockResolvedValue({
      ...alternative, revision: 5, registered: [{name:'frame_000123.png', cameraId:1, center:[1,2,3]}],
      sourceNames: { 'frame_000123.png': 'flowers.png' },
    });
    await show();
    let complete!: (result: desktop.ReconstructionList) => void;
    read.mockImplementationOnce(() => new Promise(resolve => { complete = resolve; }));
    await show({}, 9, true, true);
    await click('.recovery-action');
    expect(inspect).not.toHaveBeenCalled();
    const next = { ...alternative, id: removed ? 'c' : 'b', revision: 5 };
    await act(async () => complete({ active:'a', revision:5, candidates:[original, next] }));
    if (removed) {
      expect(container.textContent).toContain('该版本已不可用');
      expect(container.querySelector('details[open]')).toBeNull();
      expect(inspect).not.toHaveBeenCalled();
    } else {
      expect(document.activeElement).toBe(container.querySelector('[data-candidate-id="b"] summary'));
      expect(container.textContent).toContain('flowers.png');
      expect(container.textContent).not.toContain('frame_000123');
      read.mockResolvedValue({ active:'a', revision:6, candidates:[original, next] });
      await click('.reconstruction-candidates .refresh-action');
      expect(container.querySelector('[data-candidate-id="b"] details[open]')).not.toBeNull();
      expect(container.querySelector<HTMLButtonElement>('[data-candidate-id="b"] [data-candidate-action="adopt"]')?.disabled).toBe(true);
    }
    expect(decision).not.toHaveBeenCalled();
    expect(resume).not.toHaveBeenCalled();
  });
  it('disarms an open decision if a delayed inspection rejects that version', async () => {
    vi.spyOn(desktop, 'listReconstructionCandidates').mockResolvedValue(list);
    const decide = vi.spyOn(desktop, 'decideReconstructionCandidate');
    let fail!: (reason: Error) => void;
    vi.spyOn(desktop, 'inspectReconstructionCandidate').mockImplementationOnce(() => new Promise((_, reject) => { fail = reject; }));
    await show();
    await click('[data-candidate-id="b"] summary');
    await click('[data-candidate-action="adopt"]');
    expect(container.querySelector('.candidate-decision')).not.toBeNull();
    await act(async () => fail(new Error('ARTIFACT_INVALID')));
    expect(container.querySelector('.candidate-decision')).toBeNull();
    expect(container.querySelector<HTMLButtonElement>('[data-candidate-action="adopt"]')!.disabled).toBe(true);
    expect(decide).not.toHaveBeenCalled();
  });

  it('preserves candidate inspection and cancels a manual decision when review takes over', async () => {
    vi.spyOn(desktop, 'listReconstructionCandidates').mockResolvedValue(list);
    const decide = vi.spyOn(desktop, 'decideReconstructionCandidate');
    await show();
    await click('[data-candidate-action="adopt"]');
    expect(container.querySelector('.candidate-decision')).not.toBeNull();
    await show({ review });
    expect(container.querySelector('.candidate-decision')).toBeNull();
    expect(container.querySelector('[data-candidate-id="b"] details')).not.toBeNull();
    expect(container.querySelectorAll('[data-candidate-action]:disabled')).toHaveLength(2);
    expect(button('继续生成')).toBeUndefined();
    expect(decide).not.toHaveBeenCalled();
    expect(resume).not.toHaveBeenCalled();
  });
  it.each([
    ['gui', false, false], ['cli', false, false], ['cli', true, true], ['mcp', null, false], ['mcp', undefined, false], ['mcp', false, false], ['mcp', true, true],
  ] as const)('preserves %s attribution without confusing the transport and grant (%s)', async (source, agent_created, marked) => {
    await render(task({ source, agent_created }));
    const row = container.querySelector('.execution-row.active')!;
    expect(row.textContent).not.toMatch(/CLI|MCP|GUI|续跑/);
    expect(!!row.querySelector('.by-agent')).toBe(marked);
  });
  it.each([true, false])('requires explicit confirmation, then reloads without continuing (adopt=%s)', async adopt => {
    const read = vi.spyOn(desktop, 'listReconstructionCandidates').mockResolvedValue(list);
    const decision = vi.spyOn(desktop, 'decideReconstructionCandidate').mockResolvedValue(alternative);
    await show();
    expect(container.textContent).toContain('等待确认');
    expect(container.querySelector('[data-candidate-id="a"] button')).toBeNull();
    const selector = '[data-candidate-action="' + (adopt ? 'adopt' : 'reject') + '"]';
    await click(selector);
    expect(document.activeElement?.textContent).toBe('取消');
    await click('.candidate-decision button');
    expect(decision).not.toHaveBeenCalled();
    await click(selector);
    read.mockResolvedValue({ active: adopt ? 'b' : 'a', revision: 5, candidates: [
      { ...original, status: adopt ? 'candidate' : 'active' }, { ...alternative, status: adopt ? 'active' : 'rejected' },
    ] });
    await act(async () => {
      const confirm = container.querySelector<HTMLButtonElement>('[data-confirm-candidate]')!;
      confirm.click(); confirm.click();
    });
    expect(decision).toHaveBeenCalledExactlyOnceWith({ taskId: 'agent-1', runId: 'run-1',
      candidateId: 'b', revision: 4, controlRevision: 9, adopt });
    expect(read).toHaveBeenCalledTimes(2);
    expect(container.querySelector('[data-candidate-id="b"]')?.getAttribute('data-status')).toBe(adopt ? 'active' : 'rejected');
    expect(resume).not.toHaveBeenCalled();
    expect(mocks.start).not.toHaveBeenCalled();
  });
  it('ignores a stale inspection, retries errors and closes a decision on control change', async () => {
    const read = vi.spyOn(desktop, 'listReconstructionCandidates').mockResolvedValue(list);
    let resolve!: (value: desktop.ReconstructionCandidate) => void;
    const inspect = vi.spyOn(desktop, 'inspectReconstructionCandidate')
      .mockImplementationOnce(() => new Promise(done => { resolve = done; }))
      .mockRejectedValueOnce(new Error('changed'))
      .mockResolvedValue({ ...alternative, revision: 5, registered: [{ name: 'camera-1.jpg', cameraId: 5, center: [2, 3, 4] }],
        unregistered: ['missing.jpg'] });
    const decide = vi.spyOn(desktop, 'decideReconstructionCandidate');
    const open = async () => {
      const element = container.querySelector<HTMLDetailsElement>('[data-candidate-id="b"] details')!;
      await act(async () => { element.open = true; element.dispatchEvent(new Event('toggle')); });
    };
    await show();
    expect(inspect).not.toHaveBeenCalled();
    await open();
    expect(inspect).toHaveBeenCalledWith('agent-1', 'run-1', 'b', 4);
    await click('[data-candidate-action="adopt"]');
    read.mockResolvedValue({ ...list, revision: 5 });
    await show({}, 10, false);
    expect(container.querySelector('.candidate-decision')).toBeNull();
    expect(container.querySelector<HTMLButtonElement>('[data-candidate-action="adopt"]')?.disabled).toBe(true);
    await act(async () => resolve({ ...alternative, unregistered: ['old.jpg'] }));
    expect(container.textContent).not.toContain('old.jpg');
    await open();
    await click('details [role="alert"] button');
    expect(container.textContent).toContain('missing.jpg');
    expect(container.querySelector('svg[role="img"] title')?.textContent).toBe('camera-1.jpg');
    expect(decide).not.toHaveBeenCalled();
  });
  it('only offers candidates for supported ordinary photos at a reconstruction checkpoint', async () => {
    const read = vi.spyOn(desktop, 'listReconstructionCandidates').mockRejectedValue(new Error('unsupported'));
    await show({ input_type: 'video' });
    await show({ status: 'interrupted' });
    await show({ task_kind: 'reshoot' });
    await show({ imported_reconstruction: true });
    await show({ substage: 'mask' });
    expect(read).not.toHaveBeenCalled();
    await show();
    expect(read).toHaveBeenCalledOnce();
    expect(container.querySelector('.reconstruction-candidates')).toBeNull();
  });
});

describe('restored shared task detail', () => {
  it.each([
    ['ordinary video', 'video', 'perspective', ['video-a'], [90]],
    ['ERP video', 'video', 'equirectangular', ['erp-video'], [122]],
    ['ERP photos', 'images', 'equirectangular', ['erp-images'], [40]],
    ['multiple videos', 'video', 'perspective', ['video-a', 'video-b'], [30, 60]],
    ['video and photos', 'images', 'perspective', ['video', 'images'], [30, 60]],
    ['reshoot new sources', 'images', 'perspective', ['new-video', 'new-images'], [30, 60]],
  ] as const)('shows global feature progress for %s without disguising group changes as retries', async (label, inputType, projection, sources, counts) => {
    mocks.detail.mockResolvedValue({ project, inputType, videoProjection: projection, inputProjection: projection });
    const total = counts.reduce((sum, value) => sum + value, 0);
    let completed = 0, sequence = 0;
    for (const [index, sourceId] of sources.entries()) {
      const operation = { id: index + 1, attempt: 1, sourceId };
      for (const count of [completed, completed + 1, completed + counts[index]]) {
        const progress = { sequence: ++sequence, kind: count === completed ? 'stage' : 'progress', stage: 'extractingFeatures',
          engine: 'colmap', operation, current: count, total, unit: 'images', message: 'actual engine step',
        } as import('../types/pipeline').PipelineEvent;
        await render(task({ project_id: project.id, task_kind: label === 'reshoot new sources' ? 'reshoot' : 'generation', input_type: inputType,
          stage: 'extractingFeatures', operation, revision: sequence, sequence, current: count, total, unit: 'images',
          recent_events: [progress], progress: count / total * 100,
        }));
        expect(container.querySelector('.current-message')?.textContent).toBe(`正在分析画面（${count}/${total}）`);
        expect(container.textContent).not.toContain('本阶段第');
      }
      completed += counts[index];
    }
    const operation = { id: sources.length + 1, attempt: 2, sourceId: sources.at(-1) };
    await render(task({ project_id: project.id, input_type: inputType, stage: 'extractingFeatures', operation, current: completed - 1,
      total, unit: 'images', recent_events: [], progress: null }));
    expect(container.querySelector('.current-message')?.textContent).toBe(`正在分析画面（${completed - 1}/${total}）`);
    expect(container.textContent).not.toContain('本阶段第');
  });

  it('restores authoritative global feature counters without borrowing a previous source or completed Bridge count', async () => {
    const old = { sequence: 1, kind: 'progress', stage: 'extractingFeatures', current: 90, total: 90, unit: 'images',
      operation: { id: 1, attempt: 1, sourceId: 'source-a' }, message: 'old completed feature step',
    } as import('../types/pipeline').PipelineEvent;
    await render(task({ stage: 'extractingFeatures', operation: { id: 2, attempt: 1, sourceId: 'source-b' },
      current: 31, total: 90, unit: 'images', recent_events: [old] }));
    expect(container.querySelector('.current-message')?.textContent).toBe('正在分析画面（31/90）');
    await render(task({ stage: 'extractingFeatures', operation: { id: 3, attempt: 1, sourceId: 'source-b:bridge' },
      current: 0, total: 18, unit: 'images', recent_events: [old] }));
    expect(container.querySelector('.current-message')?.textContent).toBe('正在分析画面（0/18）');
    expect(container.textContent).not.toContain('本阶段第');
    await render(task({ stage: 'matching', operation: { id: 4, attempt: 2 }, current: null, total: null, recent_events: [] }));
    expect(container.textContent).not.toContain('本阶段第');
    await render(task({ stage: 'trainingSplats', substage: 'training', operation: { id: 5, attempt: 2 }, current: 0, total: 12000, unit: 'iterations', recent_events: [] }));
    expect(container.textContent).not.toContain('本阶段第');
  });

  it('keeps same-operation feature snapshots stable and preserves reconstruction estimate semantics', async () => {
    const known = task({ stage: 'extractingFeatures', operation: { id: 1, attempt: 1, sourceId: 'images' },
      current: 18, total: 90, unit: 'images', progress: 20, estimated_progress: 25,
    });
    let tasks = mergeTask({}, known);
    await render(tasks[known.task_id]);
    tasks = mergeTask(tasks, { ...known, revision: 3, current: null, total: null, unit: null, progress: null });
    await render(tasks[known.task_id]);
    expect(container.querySelector('.execution-row.active .stage-percentage')?.textContent).toBe('20.0%');
    expect(container.querySelector('.current-message')?.textContent).toBe('正在分析画面（18/90）');
    const accepted = tasks;
    tasks = mergeTask(tasks, { ...known, revision: 4, operation: { id: 1, attempt: 1, sourceId: 'wrong-reused-id' },
      current: 0, progress: 0 });
    expect(tasks).toBe(accepted);
    await render(tasks[known.task_id]);
    expect(container.querySelector('.execution-row.active .stage-percentage')?.textContent).toBe('20.0%');
    expect(container.querySelector('.current-message')?.textContent).toBe('正在分析画面（18/90）');
    tasks = mergeTask(tasks, { ...known, revision: 4, operation: { id: 2, attempt: 1, sourceId: 'video' } });
    await render(tasks[known.task_id]);
    expect(container.querySelector('.execution-row.active .stage-percentage')?.textContent).toBe('20.0%');
    await render(task({ stage: 'reconstructing', operation: { id: 3, attempt: 1 }, current: 100, total: 100,
      unit: 'registeredImages', progress: 90, estimated_progress: 54 }));
    const estimate = container.querySelector('.execution-row.active .stage-percentage');
    expect(estimate?.textContent).toBe('90.0%');
    expect(estimate?.getAttribute('title')).toBe('估算 90.0%');
    await render(task({ stage: 'reconstructing', operation: { id: 4, attempt: 2 }, current: 100, total: 100,
      unit: 'registeredImages', progress: null, estimated_progress: 54 }));
    expect(container.querySelector('.execution-row.active .stage-percentage')).toBeNull();
    expect(container.textContent).not.toContain('本阶段第');
  });

  it.each(['zh-CN', 'en'] as const)('keeps ordinary Mapper captions stable through real submodel reset patterns without hiding observed counts or estimates (%s)', async locale => {
    localStorage.setItem('ooo-splat-language', locale);
    const operation = { id: 8, attempt: 1, sourceId: 'ordinary-images' };
    const events: import('../types/pipeline').PipelineEvent[] = [];
    const observations = [[0, 0], [2, 2], [3, 3], [0, 3], [2, 3], [4, 4], [0, 4], [6, 6], [0, 6]];
    for (const [index, [current, estimate]] of observations.entries()) {
      events.push({ sequence: index + 1, kind: 'progress', stage: 'reconstructing', engine: 'colmap',
        current, total: 90, unit: 'registeredImages', operation, stageProgress: estimate,
        progress: 45 + estimate * .13, indeterminate: false,
        message: current === 0 ? 'Registering initial image pair' : `已注册 ${current} 张图像`,
      } as import('../types/pipeline').PipelineEvent);
      await render(task({ stage: 'reconstructing', input_type: 'images', operation, current, total: 90,
        unit: 'registeredImages', progress: estimate, estimated_progress: 45 + estimate * .13,
        revision: index + 3, sequence: index + 1, recent_events: [...events] }));
      expect(container.querySelector('.current-message')?.textContent).toBe(locale === 'en'
        ? 'Rebuilding the captured scene. This step may take a while. Please wait.'
        : '正在还原拍摄场景。此步骤可能耗时较长，请耐心等待');
      expect(container.querySelector('.execution-row.active .stage-percentage')?.textContent).toBe(`${estimate.toFixed(1)}%`);
      expect(container.querySelector('.live-log')?.textContent).toContain('Registering initial image pair');
      expect(events.at(-1)?.current).toBe(current);
    }
    await render(task({ stage: 'reconstructing', substage: 'panoramaReconstruction', current: 3, total: 90,
      unit: 'registeredImages', progress: null, recent_events: [] }));
    expect(container.querySelector('.current-message')?.textContent).toBe(locale === 'en'
      ? 'Current model: 3/90 original images registered. This step may take a while. Please wait.'
      : '当前模型已注册 3/90 张原始画面。此步骤可能耗时较长，请耐心等待');
  });

  it('allows a continuation without globally ready engines and closes the queue before starting', async () => {
    const before = vi.fn();
    await act(async () => root.render(<LanguageProvider><SharedTaskDetail task={task({ status: 'failed' })}
      canStart={false} canContinue onBeforeContinue={before} /></LanguageProvider>));
    expect(button('继续生成')!.disabled).toBe(false);
    await act(async () => button('继续生成')!.click());
    expect(before).toHaveBeenCalledOnce();
    expect(mocks.start).toHaveBeenCalledWith('agent-1', 'run-1');
    expect(before.mock.invocationCallOrder[0]).toBeLessThan(mocks.start.mock.invocationCallOrder[0]);
  });
  it('shows persisted GPS fallback only for sources included in the structured summary', async () => {
    const inputs: import('../types/inputs').SavedInputs = {
      request: { mode: 'materials', items: ['gps', 'other'].map(id => ({ id, source: { kind: 'imageFolder', path: `E:/${id}` }, projection: 'perspective', imageMatchingStrategy: 'exhaustive' })) },
      sources: ['gps', 'other'].map(id => ({ id, identity: id, projection: 'perspective', names: [], video: null, imageSequence: { imageCount: 40, width: 800, height: 600 } as import('../types/pipeline').ImageSequenceInfo, adopted: 40 })),
      unused: [], importedReconstruction: false,
    };
    mocks.detail.mockResolvedValue({ project, inputs, inputType: 'images' });
    await render(task({ project_id: project.id, status: 'completed', input_type: 'images', gps_assistance: { status: 'fallback', detectedSourceIds: ['gps'] } }));
    await expandStage('probingVideo');
    expect(container.querySelector('.gps-source-hint')?.textContent).toBe('GPS');
    expect(container.querySelector('.gps-source-hint')?.getAttribute('title')).toContain('GPS 辅助未启用');
    const rows = container.querySelectorAll<HTMLButtonElement>('.material-row-main');
    await act(async () => rows[1].click());
    expect(container.querySelector('.gps-source-hint')).toBeNull();
    expect(container.querySelector('.material-inspector .video-type-select')).toBeNull();
    expect([...container.querySelectorAll<HTMLButtonElement>('.material-inspector .material-mask-trigger')].map(select => [select.value, select.disabled]))
      .toEqual([['unknown', true], ['unknown', true]]);
  });
  it('shows the immutable mask request when a failed creation has no project detail', async () => {
    mocks.detail.mockResolvedValue(null);
    await render(task({status:'failed',project_id:null,project_path:null,saved_mask_inputs:{mode:'materials',items:[{
      id:'mask-source',source:{kind:'imageFolder',path:'E:/photos'},projection:'perspective',imageMatchingStrategy:'exhaustive',
      masks:{background:{kind:'sourceAlpha'},foreground:{kind:'external',source:{kind:'imageFolder',path:'E:/foreground'},identity:'frozen'}},
    }]}}));
    await expandStage('probingVideo');
    const controls=[...container.querySelectorAll<HTMLButtonElement>('.material-mask-trigger')];
    expect(controls).toHaveLength(2);
    expect(controls[0].value).toBe('source-alpha');
    expect(controls[1].querySelector('.material-mask-value')?.textContent).toBe('foreground');
    expect(controls.every(control=>control.disabled)).toBe(true);
  });
  it('shows localized quiet notices as system logs without inventing counts', async () => {
    localStorage.setItem('ooo-splat-language', 'en');
    const notice = { kind: 'log', engine: 'system', stage: 'matching', sequence: 1,
      message: '图像匹配进程仍在运行，最近 15 秒无新输出。此步骤可能耗时较长，请耐心等待' } as import('../types/pipeline').PipelineEvent;
    await render(task({ stage: 'matching', current: null, total: null, recent_events: [notice] }));
    expect(container.querySelector('.live-log')?.textContent).toContain('no new output for 15 seconds');
    expect(container.querySelector('.live-log')?.textContent).toContain('system');
    expect(container.querySelector('.execution-row.active .stage-percentage')?.textContent).not.toBe('100.0%');
  });
  it.each(['zh-CN', 'en'] as const)('localizes Brush progress and legacy stage events but preserves raw event/file logs and the current caption (%s)', async locale => {
    localStorage.setItem('ooo-splat-language', locale);
    const legacyStart = 'Brush 训练开始（使用可用图形后端）· 15000 iterations · 最大分辨率 1920 · 预计约 100:05:09';
    const step = 'Brush 训练 · 1200/15000 步';
    const rawEvent = 'Brush 训练 · 7/15000 步';
    const rawFile = 'Brush 训练 · 9/15000 步';
    mocks.logs.mockResolvedValue(page(rawFile));
    const progress: import('../types/pipeline').PipelineEvent = {
      sequence: 2, timestamp: '2026-10-09T00:00:00Z', kind: 'progress', level: 'info',
      stage: 'trainingSplats', engine: 'brush', progress: 66, stageProgress: 8, indeterminate: false,
      message: step, current: 1200, total: 15_000, unit: 'steps', elapsedMs: 1000, acceleration: null,
    };
    await render(task({ current: 1200, total: 15_000, unit: 'steps', substage: 'training', recent_events: [
      { ...progress, sequence: 1, kind: 'stage', message: legacyStart, current: 0, unit: 'iterations',
        progress: 60, stageProgress: null, indeterminate: true },
      progress,
      { ...progress, sequence: 3, kind: 'log', message: rawEvent, current: null, unit: null,
        progress: 66, stageProgress: null, indeterminate: true },
    ] }));
    const lines = [...container.querySelectorAll('.live-log .log-line p')].map(line => line.textContent);
    expect(lines).toEqual(locale === 'zh-CN' ? [legacyStart, step, rawEvent, rawFile] : [
      'Brush training started (using an available graphics backend) · 15000 iterations · max resolution 1920 · estimated about 100:05:09',
      'Brush training · 1200/15000 steps', rawEvent, rawFile,
    ]);
    expect(container.querySelector('.legacy-source-log > summary')?.textContent).toBe('brush');
    expect(container.querySelector('.legacy-source-log')?.hasAttribute('open')).toBe(false);
    expect(container.querySelector('.current-message')?.textContent).toBe(locale === 'zh-CN'
      ? '正在生成高斯泼溅（1,200/15,000）。此步骤可能耗时较长，请耐心等待'
      : 'Generating Gaussian splats (1,200/15,000). This step may take a while. Please wait.');
  });
  it('does not revive an old monitor or count after the task snapshot explicitly cleared them', async () => {
    const old = { sequence: 1, timestamp: '2026-10-09T00:00:00Z', kind: 'progress', stage: 'trainingSplats', message: '', engine: 'system',
      substage: 'panoramaTrainingPreparation', current: 72, total: 228, unit: 'panoramaFaces',
      runtime: { training: { iteration: 999, total: 8000 } } } as unknown as import('../types/pipeline').PipelineEvent;
    await render(task({ substage: 'training', current: null, total: null, progress: null, runtime: null,
      operation: { id: 2, attempt: 2 }, recent_events: [old] }));
    expect(container.querySelector('.current-message')?.textContent).not.toMatch(/72|228|999/);
    expect(container.querySelector('.stage-timeline li.active b')?.textContent).toBe('Splat 训练');
    expect(container.querySelector('.execution-row.active .stage-percentage')).toBeNull();
    expect(container.textContent).not.toContain('本阶段第');
  });
  it('uses the same generic training preparation and checkpoint captions as the main task', async () => {
    const old = { sequence: 1, timestamp: '2026-10-09T00:00:00Z', kind: 'progress', stage: 'trainingSplats', message: '',
      substage: 'training', current: 8000, total: 8000, unit: 'iterations', operation: { id: 1, attempt: 1 } } as import('../types/pipeline').PipelineEvent;
    for (const [substage, caption] of [
      ['trainingPreparation', '正在准备训练图片 12/251'],
      ['trainingValidation', '正在校验训练图片和相机数据'],
      ['trainingCheckpoint', '正在保存生成检查点'],
    ]) {
      await render(task({ substage, current: 12, total: 251, unit: 'images', runtime: null,
        operation: { id: 2, attempt: 0 }, recent_events: [old] }));
      expect(container.querySelector('.current-message')?.textContent).toBe(caption);
      expect(container.querySelector('.stage-timeline li.active b')?.textContent).toBe('Splat 训练');
      expect(container.querySelector('.training-remaining')).toBeNull();
      expect(container.querySelector('.runtime-step-heading')).toBeNull();
      expect(container.querySelector('.current-message')?.textContent).not.toMatch(/全景|8,000/);
    }
  });
  it('shows the saved projection in the readonly media box without re-detecting input', async () => {
    mocks.detail.mockResolvedValue({ project, inputType: 'video', videoProjection: 'equirectangular', video: null, imageSequence: null });
    await render(task({ project_id: project.id, status: 'cancelled' }));
    await expandStage('probingVideo');
    expect(container.querySelector('.source-input-card .media-source-type-line > strong')?.textContent).toBe('全景视频');
    expect(container.querySelector('.source-input-card .media-source-status')?.textContent).not.toContain('本任务按');
    expect(container.querySelector('.source-input-card .media-source-metadata')).toBeNull();
    expect(container.querySelector('.source-input-card .video-type-select')).toBeNull();
    expect([...container.querySelectorAll<HTMLButtonElement>('.source-input-card .material-mask-trigger')].map(select => [select.value, select.disabled]))
      .toEqual([['unknown', true], ['unknown', true]]);
  });
  it.each(['zh-CN', 'en'])('uses only preset progress captions for every stage in %s', async locale => {
    window.localStorage.setItem('ooo-splat-language', locale);
    const stages = [
      'created', 'probingVideo', 'planningFrames', 'extractingFrames', 'extractingFeatures', 'matching',
      'reconstructing', 'validatingReconstruction', 'trainingSplats', 'exporting', 'completed', 'failed', 'cancelled',
      'unknownEngineStage', '__proto__', null,
    ];
    const raw = 'RAW_ENGINE_DETAIL: CUDA worker 42 at E:\\Private\\input.png';
    for (const stage of stages) {
      const event: import('../types/pipeline').PipelineEvent = { sequence: 1, timestamp: '2026-10-09T00:00:00Z',
        kind: 'log', level: 'info', stage: stage ?? 'created', engine: 'colmap', progress: 50, stageProgress: null,
        indeterminate: true, message: raw, current: null, total: null, unit: null, elapsedMs: 1000, acceleration: null };
      await render(task({ stage, current: null, total: null, recent_events: [event] }));
      const caption = container.querySelector('.current-message')?.textContent;
      expect(caption, `caption for ${stage}`).toBeTruthy();
      expect(caption).not.toContain('RAW_ENGINE_DETAIL');
      expect(caption).not.toContain('Private');
      expect(container.querySelector('.live-log')?.textContent).toContain(raw);
      if (stage === 'planningFrames') expect(caption).toBe(locale === 'zh-CN' ? '正在规划画面…' : 'Planning frames…');
      if (stage === 'unknownEngineStage' || stage === '__proto__') expect(caption).toBe(locale === 'zh-CN' ? '运行中' : 'Running');
      if (stage == null) expect(caption).toBe(locale === 'zh-CN' ? '正在准备任务' : 'Preparing task');
    }
  });

  it('uses lifecycle templates without leaking the failure detail into the progress caption', async () => {
    const expected = { created: '正在准备任务', starting: '正在准备任务', cancelling: '正在终止任务',
      completed: '已完成', failed: '任务失败', cancelled: '已取消', interrupted: '已中断' };
    const error = { code: 'pipeline_failed', message: 'RAW_FAILURE_DETAIL: GPU driver reset at source.cpp:88',
      failed_stage: 'trainingSplats', engine: 'brush', exit_code: 2, failure_id: null,
      classification: null, classification_is_heuristic: false };
    for (const [status, caption] of Object.entries(expected)) {
      await render(task({ status: status as SharedTask['status'], error }));
      if (status === 'created') {
        expect(container.querySelector('.project-configuration-detail')).not.toBeNull();
        expect(container.querySelector('.stage-timeline')).toBeNull();
        continue;
      }
      expect(container.querySelector('.current-message')?.textContent).toBe(caption);
      expect(container.querySelector('.current-message')?.textContent).not.toContain('RAW_FAILURE_DETAIL');
    }
    await act(async () => container.querySelector<HTMLElement>('.inline-error .compact-error')!.focus());
    expect(document.querySelector('.error-detail-tooltip')?.textContent).toBe(error.message);
  });

  it('uses the new classification for the error summary but leaves legacy summaries alone', async () => {
    const error = { code: 'pipeline_failed', message: 'wgpu error: Out of Memory\nIO error while loading dataset: early eof', failed_stage: 'trainingSplats', engine: 'brush', exit_code: 101, failure_id: null,
      classification: 'brush_out_of_memory', classification_version: 1, classification_is_heuristic: false };
    await render(task({ status: 'failed', error }));
    expect(container.querySelector('.inline-error .compact-error')?.textContent).toBe('训练显存不足');
    expect(container.textContent).not.toContain('错误分类为启发式判断');
    await render(task({ status: 'failed', error: { ...error, classification: 'brush_dataset', classification_version: undefined, classification_is_heuristic: true } }));
    expect(container.querySelector('.inline-error .compact-error')?.textContent).toBe('生成所需图片读取不完整');
    expect(container.textContent).not.toContain('错误分类为启发式判断');
  });

  it('places the current verified Mapper hint above saved configuration and never shows a stale or recovered pair', async () => {
    const error = { code: 'pipeline_failed', message: 'Failed to create any sparse model', failed_stage: 'reconstructing', engine: 'colmap', exit_code: 1, failure_id: null,
      classification: 'mapper_source', classification_version: 1, classification_is_heuristic: true };
    mocks.hint.mockResolvedValueOnce({ taskId: 'agent-1', runId: 'run-1', kind: 'initialization', views: [
      { name: 'clip.mp4', source: null, timestampMs: 3792, thumbnail: [255,216,255,217] },
      { name: 'clip.mp4', source: null, timestampMs: 3458, thumbnail: [255,216,255,217] },
    ] });
    await render(task({ status: 'failed', project_id: project.id, error }));
    const detail = container.querySelector('.shared-task-detail')!;
    const failure = detail.querySelector('.task-failure-detail')!;
    const timeline = detail.querySelector('.stage-timeline')!;
    expect(failure.compareDocumentPosition(timeline) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(failure.querySelector('.inline-error')?.textContent).toContain('无法从素材中还原拍摄空间');
    expect(failure.querySelector('.mapper-connection-hint')?.textContent).toContain('clip.mp4 · 0:03.792');
    expect(failure.querySelectorAll('img')).toHaveLength(2);
    expect(failure.textContent).not.toContain('启发式判断');
    expect(mocks.hint).toHaveBeenCalledWith('agent-1', 'run-1');
    await render(task({ status: 'running', run_id: 'run-2', error: null }));
    expect(container.querySelector('.mapper-connection-hint')).toBeNull();
    await render(task({ status: 'completed', run_id: 'run-2', error: null }));
    expect(container.querySelector('.mapper-connection-hint')).toBeNull();
    await render(task({ status: 'failed', run_id: 'run-3', error: { ...error, classification: 'mapper_storage' } }));
    expect(container.querySelector('.mapper-connection-hint')).toBeNull();
    expect(mocks.hint).toHaveBeenCalledTimes(1);
  });

  it('removes the English heuristic footnote without hiding the actual error', async () => {
    localStorage.setItem('ooo-splat-language', 'en');
    await render(task({ status: 'failed', error: { code: 'pipeline_failed', message: 'device lost', failed_stage: 'trainingSplats', engine: 'brush', exit_code: 2, failure_id: null, classification: 'brush_gpu', classification_is_heuristic: true } }));
    expect(container.querySelector('.inline-error .compact-error')).not.toBeNull();
    expect(container.textContent).not.toContain('Error classification is heuristic');
  });

  it('uses the original configuration, timeline and log layout with frozen settings and observed counters', async () => {
    await render(task({ input_path: '\\\\?\\E:\\Media\\orbit.mov', projects_root: '\\\\?\\E:\\Projects' }));
    expect(container.querySelector('.project-configuration-detail')).not.toBeNull();
    expect(container.querySelector('.project-parameters')).toBeNull();
    await expandStage('probingVideo');
    expect(container.querySelectorAll('.path-picker.readonly')).toHaveLength(2);
    expect(container.querySelector('.project-configuration-detail')?.textContent).toContain('E:\\Media\\orbit.mov');
    expect(container.querySelector('.project-configuration-detail')?.textContent).not.toContain('\\\\?\\');
    expect(container.querySelector('.quality-option')).not.toBeNull();
    expect(container.querySelector('.planner-switch')).not.toBeNull();
    expect(container.querySelector('.locked-setting')).toBeNull();
    expect(container.querySelectorAll('.stage-timeline li')).toHaveLength(7);
    expect(container.querySelectorAll('.stage-timeline li')[5].classList.contains('active')).toBe(true);
    expect(container.querySelector('.live-heading .mono')?.textContent).toBe('65.0%');
    expect(container.querySelector('.current-message')?.textContent).toContain('3,750/15,000');
    expect(container.querySelector('.live-log')).not.toBeNull();
    expect(container.querySelector('progress')).toBeNull();
  });

  it.each(['running', 'interrupted', 'completed'] as const)('shows the saved configuration by actual project participation: %s', async status => {
    const input = task({ status, project_id: project.id, source: 'cli', agent_created: false,
      generation_policy: { version: 8, frameSamplingRatio: null, autoRetryEnabled: true, geometryAssistanceEnabled: true },
      runs: [{ run_id: 'original', kind: 'initial', agent_created: false },
        { run_id: 'run-1', kind: 'continue', source: 'gui', agent_created: false }],
    });
    const config = () => container.querySelector('.shared-task-detail > .project-configuration-detail')!;
    const assertSource = () => {
      expect(config().querySelector('.source-input-card')?.textContent).toContain('orbit.mov');
      expect(config().querySelector('.path-picker.compact')?.textContent).toContain('E:\\Projects');
    };
    await render(input);
    assertSource();
    expect(config().querySelectorAll('.quality-option:disabled')).toHaveLength(4);
    expect(config().querySelector('.quality-option[aria-checked=true]')?.textContent).toContain('平衡');
    expect(config().querySelectorAll('.planner-switch:disabled, .geometry-assistance-switch:disabled')).toHaveLength(2);
    expect(config().querySelector('.generation-hardware-section')).toBeNull();

    const withAgent = { ...input, runs: [{ ...input.runs![0], agent_created: true }, input.runs![1]] };
    await render(withAgent);
    assertSource();
    expect(config().querySelectorAll('.quality-option:disabled')).toHaveLength(4);
    expect(config().querySelector('[role=radio][aria-checked=true]')?.textContent).toBe('平衡');
    expect(config().querySelector('.more-settings-button, .planner-switch, .geometry-assistance-switch')).toBeNull();
    expect(config().querySelectorAll('.generation-hardware-section')).toHaveLength(1);
    expect(container.querySelector('.execution-row .by-agent')).toBeNull();
    const grade = () => container.querySelector('.model-metrics > div:last-child dd')?.textContent;
    if (status === 'completed') expect(grade()).toBe('平衡');
    await render({ ...withAgent, custom_training: true });
    expect(config().querySelector('[role=radio][aria-checked=true]')?.textContent).toBe('自定义');
    if (status === 'completed') expect(grade()).toBe('自定义');
    await render({ ...input, custom_training: true });
    expect(config().querySelector('[role=radio][aria-checked=true]')?.textContent).toBe('自定义');
    expect(config().querySelectorAll('.generation-hardware-section')).toHaveLength(1);
  });

  it('shows only the selected manual retraining as active and restores its published custom result', async () => {
    const saved = task({ status: 'completed', stage: 'completed', source: 'gui', project_id: project.id,
      custom_training: false, display_progress: 100 });
    const active: ExecutionRecord = {
      key: 'operation:retrain', operationId: 'retrain', source: 'gui', summary: 'brush',
      taskId: null, runId: null, projectId: project.id, startedAt: '2026-10-06T00:02:00Z', endedAt: null,
      kind: 'training', status: 'running', progress: 63.5, error: null, manualGeneration: true,
    };
    const onCancel = vi.fn();
    const renderHistory = async (operation: ExecutionRecord | null, customTraining: boolean, adopted = false) => {
      const records = operation && operation.projectId === project.id ? [operation] : [];
      await act(async () => root.render(<LanguageProvider>
        <SharedTaskDetail task={saved} project={adopted ? { ...project, adoptedArtifactId: 'new-model' } : project}
          projectDetail={null} hardwareSelector={<button data-replace-gpu>Replace</button>}
          history={{ projectId: project.id, active: operation, records,
            canDecide: false, hasModel: true, customTraining, retrained: true,
            engineSummary: 'COLMAP → Brush', onCancel, onRefresh: vi.fn() }} />
      </LanguageProvider>));
    };
    await renderHistory(active, true);
    expect(container.querySelector('.project-detail-stats, .project-model-summary, [data-replace-gpu]')).toBeNull();
    expect(container.querySelector('.generation-hardware-section')).not.toBeNull();
    expect(container.querySelector('.project-tier-method')?.textContent).toBe('COLMAP → Brush');
    expect(container.querySelector('.quality-option[aria-checked=true]')?.textContent).toBe('自定义');
    expect(container.querySelector('.live-heading .mono')?.textContent).toBe('63.5%');
    await act(async () => container.querySelector<HTMLButtonElement>('.cancel-action')!.click());
    expect(onCancel).toHaveBeenCalledOnce();
    expect(mocks.cancel).not.toHaveBeenCalled();

    await renderHistory(null, true);
    expect(container.querySelector('.model-metrics > div:last-child dd')?.textContent).toBe('自定义');
    expect(container.querySelector('.cancel-action, .generation-hardware-states')).toBeNull();
    await renderHistory(null, true, true);
    expect(container.querySelector('.project-model-summary .project-tier-line b')?.textContent).toBe('自定义');
    await renderHistory({ ...active, projectId: 'other-project' }, false);
    expect(container.querySelector('.model-metrics > div:last-child dd')?.textContent).toBe('平衡');
    expect(container.querySelector('.quality-option[aria-checked=true]')?.textContent).toBe('平衡');
    expect(container.querySelector('.generation-hardware-section')).not.toBeNull();
    expect(container.querySelector('.cancel-action, .generation-hardware-states')).toBeNull();
  });

  it('starts a created task and cancels only the selected task/run identity', async () => {
    await render(task({ status: 'created', run_id: null, stage: null, progress: null, estimated_progress: null }));
    await act(async () => button('开始生成')!.click());
    expect(mocks.start).toHaveBeenCalledWith('agent-1');
    await render(task());
    await act(async () => container.querySelector<HTMLButtonElement>('.cancel-action')!.click());
    expect(mocks.cancel).toHaveBeenCalledWith('agent-1', 'run-1');
    await render(task({ status: 'cancelling' }));
    expect(container.querySelector<HTMLButtonElement>('.cancel-action')!.disabled).toBe(true);
  });

  it.each(['failed', 'cancelled', 'interrupted'] as const)('continues a %s pre-project run through the compatible task/run entry point', async status => {
    await render(task({status,project_id:null,stage:null}));
    expect(button('继续生成')).toBeDefined();
    await act(async () => button('继续生成')!.click());
    expect(mocks.start).toHaveBeenCalledWith('agent-1','run-1');
    expect(resume).not.toHaveBeenCalled();
  });

  it.each([
    { status: 'created', runId: null, caption: '开始生成' },
    { status: 'failed', runId: 'run-1', caption: '继续生成' },
  ] as const)('holds the shared run gate for a $status task without a project', async ({ status, runId, caption }) => {
    const acquire = vi.fn().mockReturnValueOnce(false).mockReturnValue(true);
    const release = vi.fn();
    const stopQueue = vi.fn();
    const selection: GpuSelection = { localDeviceId: 'saved-gpu', deviceKind: 'discreteGpu', selectionConfidence: 'pciIdentity' };
    let finish!: () => void;
    mocks.start.mockImplementationOnce(() => new Promise<void>((resolve, reject) => {
      finish = () => {
        if (status === 'failed') reject(new Error('Saved work rejected'));
        else resolve();
      };
    }));
    await act(async () => root.render(<LanguageProvider><SharedTaskDetail
      task={task({ status, run_id: runId, stage: null })} gpuSelection={selection}
      onBeforeStart={acquire} onAfterStart={release} onBeforeContinue={stopQueue} onResume={resume}
    /></LanguageProvider>));

    await act(async () => button(caption)!.click());
    expect(acquire).toHaveBeenCalledTimes(1);
    expect(mocks.start).not.toHaveBeenCalled();
    expect(stopQueue).not.toHaveBeenCalled();
    expect(release).not.toHaveBeenCalled();

    await act(async () => button(caption)!.click());
    expect(mocks.start).toHaveBeenCalledTimes(1);
    expect(mocks.start).toHaveBeenCalledWith('agent-1', runId ?? undefined, selection);
    expect(acquire.mock.invocationCallOrder[1]).toBeLessThan(mocks.start.mock.invocationCallOrder[0]);
    if (runId) {
      expect(stopQueue).toHaveBeenCalledTimes(1);
      expect(acquire.mock.invocationCallOrder[1]).toBeLessThan(stopQueue.mock.invocationCallOrder[0]);
      expect(stopQueue.mock.invocationCallOrder[0]).toBeLessThan(mocks.start.mock.invocationCallOrder[0]);
    } else {
      expect(stopQueue).not.toHaveBeenCalled();
    }
    expect(resume).not.toHaveBeenCalled();
    expect(button(caption)!.disabled).toBe(true);
    await act(async () => button(caption)!.click());
    expect(acquire).toHaveBeenCalledTimes(2);
    expect(release).not.toHaveBeenCalled();

    await act(async () => finish());
    expect(release).toHaveBeenCalledTimes(1);
    expect(button(caption)!.disabled).toBe(false);
    if (status === 'failed') expect(container.querySelector('[role="alert"]')?.textContent).toContain('Saved work rejected');
  });

  it.each(['cancelled', 'interrupted'] as const)('shows %s consistently while allowing the backend to validate continuation', async status => {
    await render(task({ status, stage: null, estimated_progress: null }));
    expect(button('继续生成')).toBeDefined();
    expect(container.querySelector('.cancel-action')).toBeNull();
    expect(container.querySelector('.live-heading .mono')?.textContent).toBe('0.0%');
    const unknown = container.querySelectorAll('.stage-timeline .execution-row');
    expect(unknown).toHaveLength(1);
    expect(unknown[0].getAttribute('data-stage')).toBe('generation');
  });

  it('marks a known failed stage and keeps the useful error without replacing it with a guessed cause', async () => {
    await render(task({ status: 'failed', stage: 'failed', error: { code: 'pipeline_failed', message: 'device lost', failed_stage: 'trainingSplats', engine: 'brush', exit_code: 2, failure_id: null, classification: 'brush_gpu', classification_is_heuristic: true } }));
    await act(async () => container.querySelector<HTMLElement>('.inline-error .compact-error')!.focus());
    expect(document.querySelector('.error-detail-tooltip')?.textContent).toBe('device lost');
    expect(container.querySelectorAll('.stage-timeline li')[5].classList.contains('failed')).toBe(true);
    expect(container.textContent).not.toContain('启发式判断');
  });

  it.each(['failed', 'cancelled', 'interrupted'] as const)('offers GUI continuation for %s without depending on a successful detail read', async status => {
    await render(task({ project_id: project.id, project_path: project.projectPath, status }));
    await act(async () => button('继续生成')!.click());
    expect(resume).toHaveBeenCalledWith(expect.objectContaining({ id: project.id, status }), 'run-1');
    expect(mocks.start).not.toHaveBeenCalled();
  });

  it.each(['zh-CN', 'en'] as const)('uses one continuation caption and blocks deleted/busy tasks (%s)', async locale => {
    localStorage.setItem('ooo-splat-language', locale);
    const caption = locale === 'zh-CN' ? '继续生成' : 'Continue generation';
    await render(task({ status: 'failed', project_id: project.id, project_path: project.projectPath }));
    expect(button(caption)).toBeDefined();
    await render(task({ status: 'failed', project_id: project.id, project_path: project.projectPath, project_deleted: true }));
    expect(button(caption)).toBeUndefined();
    await render(task({ status: 'running' }));
    expect(button(caption)).toBeUndefined();
  });

  it.each([null, 'trained-b'])('keeps original generation warnings with their own parameters (adopted: %s)', async adoptedArtifactId => {
    mocks.detail.mockResolvedValue({
      project,
      inputType: 'images',
      inputs: {
        request: { mode: 'materials', items: [
          { id: 'used', source: { kind: 'imageFolder', path: 'E:\\Media\\used' }, projection: 'perspective', imageMatchingStrategy: 'exhaustive' },
          { id: 'unused', source: { kind: 'imageFolder', path: 'E:\\Media\\detail-set' }, projection: 'perspective', imageMatchingStrategy: 'exhaustive' },
        ] },
        sources: [
          { id: 'used', identity: 'one', projection: 'perspective', names: ['0001.jpg'], video: null, adopted: 12 },
          { id: 'unused', identity: 'two', projection: 'perspective', names: ['0002.jpg'], video: null, adopted: 0 },
        ],
        importedReconstruction: false,
        unused: [],
        sourceAdoption: [
          { sourceId: 'used', plannedFrames: 12, preparedFrames: 12, registeredFrames: 12, adopted: true },
          { sourceId: 'unused', plannedFrames: 10, preparedFrames: 10, registeredFrames: 0, adopted: false, omittedReason: 'not_connected' },
        ],
      },
    });
    const completed = task({ project_id: project.id, project_path: project.projectPath, status: 'completed', stage: 'completed' });
    await act(async () => root.render(<LanguageProvider><SharedTaskDetail
      task={completed} project={{ ...project, registeredRatio: .6, adoptedArtifactId }} showRuntimePanel={false}
      history={{ records: [], active: null, canDecide: false, hasModel: true, onRefresh: vi.fn() }}
    /></LanguageProvider>));
    expect(container.querySelector('.project-parameters')).toBeNull();
    expect(container.querySelectorAll('.project-quality-warning')).toHaveLength(adoptedArtifactId ? 0 : 2);
    await expandStage('reconstructing');
    const warning = container.querySelector('.input-adoption-warning');
    expect(container.querySelectorAll('.project-quality-warning')).toHaveLength(2);
    expect(container.querySelectorAll('.one-step .project-quality-warning')).toHaveLength(adoptedArtifactId ? 2 : 0);
    expect(warning?.textContent).toContain('detail-set');
    expect(warning?.textContent).toContain('部分素材未能参与生成');
  });

  it('restores result statistics without adding a detail action bar', async () => {
    const result = { projectId: project.id, projectPath: project.projectPath, finalPly: project.finalPly!, fileSize: 2048, splatCount: 1500, inputImages: 100, registeredImages: 90, registeredRatio: .9, points3d: 3000, durationMs: 60000, completedAt: project.completedAt!, warning: null, logsDirectory: `${project.projectPath}\\logs` };
    await render(task({ project_id: project.id, project_path: project.projectPath, status: 'completed', stage: 'completed', result, estimated_progress: 100 }));
    expect(container.querySelector('.project-detail-stats')?.textContent).toContain('90 / 100');
    expect(container.querySelector('.result-actions')).toBeNull();
    expect(container.querySelectorAll('.stage-timeline .done')).toHaveLength(7);
  });

  it('shows the actual step without repeating settings or continuation labels', async () => {
    for (const kind of ['continue', 'resume', 'retry']) {
      await render(task({ status: 'interrupted', runs: [{ run_id: 'run-1', kind }] }));
      expect(container.querySelector('.locked-setting')).not.toBeNull();
      expect(container.querySelectorAll('.execution-row[data-run-id]')).toHaveLength(1);
      await expandStage('trainingSplats');
      expect(container.querySelector('.one-step')?.textContent).toContain('平衡');
    }
    await render(task({ status: 'interrupted', task_kind: 'reshoot' }));
    expect(container.querySelector('.locked-setting')).not.toBeNull();
  });

  it.each(['zh-CN', 'en'] as const)('hides plan details and inheritance while starting/running/cancelling (%s)', async locale => {
    localStorage.setItem('ooo-splat-language', locale);
    mocks.detail.mockResolvedValue({ project, reshootRecipe, inputType: 'video' });
    for (const status of ['starting', 'running', 'cancelling'] as const) {
      await render(task({ task_kind: 'reshoot', project_id: project.id, status }));
      await expandStage('probingVideo');
      const configuration = container.querySelector('.project-configuration-detail')!;
      expect(configuration).not.toBeNull();
      expect(configuration.textContent).not.toContain(locale === 'zh-CN' ? '补拍方案' : 'Reshoot plan');
      expect(configuration.textContent).not.toContain(locale === 'zh-CN' ? '整体结构正常' : 'The overall structure');
      expect(configuration.textContent).not.toContain(locale === 'zh-CN' ? '增量重建' : 'Incremental reconstruction');
      expect(configuration.textContent).not.toContain(locale === 'zh-CN' ? '允许失败后' : 'Allow a slower fallback');
      expect(configuration.querySelector('.locked-setting')).toBeNull();
      expect(configuration.querySelectorAll('.quality-option:disabled')).toHaveLength(4);
      expect(configuration.querySelector('.planner-switch:disabled')).not.toBeNull();
      expect(mocks.detail).toHaveBeenCalledWith(project.id);
    }
  });

  it.each(['zh-CN', 'en'] as const)('hides plan details and inheritance after a reshoot completes (%s)', async locale => {
    localStorage.setItem('ooo-splat-language', locale);
    mocks.detail.mockResolvedValue({ project, reshootRecipe, inputType: 'video' });
    await render(task({ task_kind: 'reshoot', project_id: project.id, status: 'running' }));
    await render(task({ task_kind: 'reshoot', project_id: project.id, status: 'completed', stage: 'completed' }));
    await expandStage('probingVideo');
    const configuration = container.querySelector('.project-configuration-detail')!;
    expect(configuration).not.toBeNull();
    expect(configuration.textContent).not.toContain(locale === 'zh-CN' ? '补拍方案' : 'Reshoot plan');
    expect(configuration.textContent).not.toContain(locale === 'zh-CN' ? '整体结构正常' : 'The overall structure');
    expect(configuration.textContent).not.toContain(locale === 'zh-CN' ? '增量重建' : 'Incremental reconstruction');
    expect(configuration.textContent).not.toContain(locale === 'zh-CN' ? '允许失败后' : 'Allow a slower fallback');
    expect(configuration.querySelector('input[type="checkbox"]')).toBeNull();
    expect(configuration.querySelector('.locked-setting')).toBeNull();
    expect(configuration.querySelectorAll('.quality-option:disabled')).toHaveLength(4);
    expect(configuration.querySelector('.planner-switch:disabled')).not.toBeNull();
    expect(configuration.textContent).toContain('E:\\Media\\orbit.mov');
    expect(reshootRecipe.options.allowFallback).toBe(true);
  });

  it('preserves saved plan and fallback decisions for unfinished inactive reshoots', async () => {
    mocks.detail.mockResolvedValue({ project, reshootRecipe, inputType: 'video' });
    await render(task({ task_kind: 'reshoot', project_id: project.id, status: 'running' }));
    await expandStage('probingVideo');
    expect(container.querySelector('.project-configuration-detail')?.textContent).not.toContain('补拍方案');
    for (const status of ['failed', 'cancelled', 'interrupted'] as const) {
      await render(task({ task_kind: 'reshoot', project_id: project.id, status }));
      expect(container.querySelector('.project-configuration-detail')?.textContent).toContain('补拍方案');
      expect(container.querySelector('.project-configuration-detail')?.textContent).toContain('整体结构正常，但生成效果不满意');
      expect(container.querySelector<HTMLInputElement>('.project-configuration-detail input[type="checkbox"]')?.checked).toBe(true);
    }
    expect(reshootRecipe.options.allowFallback).toBe(true);
  });

  it('keeps file logs bounded and does not invent timestamps or levels for raw lines', async () => {
    mocks.logs.mockResolvedValue(page(Array.from({ length: 1200 }, (_, index) => `raw ${index}`).join('\n')));
    await render(task());
    expect(container.querySelectorAll('.log-line')).toHaveLength(500);
    expect(container.querySelector('.log-line time')?.textContent).toBe('');
    expect(container.querySelector('.log-line')?.className).toBe('log-line historical');
    expect(container.querySelector('.live-log')?.textContent).not.toContain('raw 0');
  });

  it('keeps log rows stable during runtime-only updates without a display-truncation notice', async () => {
    mocks.logs.mockResolvedValue({ ...page(), activity_events: [], activity_journal_persisted: true });
    const events: import('../types/pipeline').PipelineEvent[] = [{ sequence: 1, timestamp: '2026-10-09T00:00:00Z',
      kind: 'log', level: 'info', stage: 'reconstructing', engine: 'colmap', progress: 50, stageProgress: null,
      indeterminate: true, message: 'registration detail', current: null, total: null, unit: null,
      elapsedMs: 1000, acceleration: null }];
    await render(task({ stage: 'reconstructing', recent_events: events }));
    const format = vi.spyOn(Date.prototype, 'toLocaleTimeString');
    try {
      for (let index = 0; index < 10; index++) await render(task({ stage: 'reconstructing', revision: index + 3,
        elapsed_ms: 60000 + index * 250, recent_events: events, dropped_event_count: 25 }));
      expect(format).not.toHaveBeenCalled();
      expect(container.querySelectorAll('.log-line')).toHaveLength(1);
      expect(container.textContent).not.toContain('完整内容保存在项目日志中');
      await render(task({ task_id: 'other-task', run_id: 'other-run' }));
      expect(container.textContent).not.toContain('完整内容保存在项目日志中');
    } finally { format.mockRestore(); }
  });

  it('does not claim complete disk history without a successful journal and scopes read failures to logs', async () => {
    mocks.logs.mockRejectedValue(new Error('LOG_ACCESS_DENIED'));
    await render(task({ dropped_event_count: 50, recent_events: [{ sequence: 1, kind: 'log', engine: 'system', message: 'useful line' } as import('../types/pipeline').PipelineEvent] }));
    expect(container.querySelector('.live-log')?.textContent).toContain('useful line');
    expect(container.textContent).toContain('日志暂时无法更新，正在重新读取');
    expect(container.textContent).not.toContain('完整内容保存在项目日志中');
    expect(container.querySelector('.inline-error')).toBeNull();
    expect(container.querySelector('.current-message')?.textContent).not.toContain('LOG_ACCESS_DENIED');
  });

  it('shows completed legacy logs without treating an absent activity journal as a read failure', async () => {
    mocks.logs.mockResolvedValue(page('saved legacy completion'));
    await render(task({ status: 'completed', stage: 'completed', progress: 100, recent_events: [] }));
    expect(container.querySelector('.legacy-source-log')?.textContent).toContain('saved legacy completion');
    expect(container.querySelector('.live-process [role="status"]')).toBeNull();
    expect(container.querySelector('.inline-error')).toBeNull();
    // A real read error must remain visible even for a completed task.
    mocks.logs.mockRejectedValueOnce(new Error('LOG_ACCESS_DENIED'));
    await render(task({ task_id: 'other-completed', run_id: 'other-run', status: 'completed', stage: 'completed' }));
    expect(container.querySelector('.live-process [role="status"]')).not.toBeNull();
    expect(container.querySelector('.inline-error')).toBeNull();
  });

  it('keeps structured history when a task completes and does not duplicate engine text from the file page', async () => {
    const event = { sequence: 3, taskId: 'agent-1', runId: 'run-1', timestamp: '2026-10-09T00:00:00Z', kind: 'log', engine: 'brush', message: 'repeated engine line' } as import('../types/pipeline').PipelineEvent;
    mocks.logs.mockResolvedValue({ ...page('repeated engine line'), activity_events: [event], activity_journal_persisted: true });
    await render(task({ recent_events: [event] }));
    await render(task({ status: 'completed', stage: 'completed', recent_events: [] }));
    expect([...container.querySelectorAll('.live-log .log-line p')].map(line => line.textContent)).toEqual(['repeated engine line']);
    expect(container.querySelector('.legacy-source-log')).toBeNull();
  });

  it('ignores delayed log reads from another task/run after selection changes', async () => {
    let finish!: (value: ReturnType<typeof page>) => void;
    mocks.logs.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; })).mockResolvedValue(page('new run log'));
    await render(task());
    await render(task({ task_id: 'agent-2', run_id: 'run-2', input_path: 'E:\\Media\\other.mp4' }));
    await act(async () => finish(page('old run secret')));
    expect(container.querySelector('.live-log')?.textContent).toContain('new run log');
    expect(container.querySelector('.live-log')?.textContent).not.toContain('old run secret');
    expect(mocks.logs).toHaveBeenLastCalledWith('agent-2', 'run-2', undefined);
  });
});
