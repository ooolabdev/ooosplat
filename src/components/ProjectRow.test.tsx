// @vitest-environment jsdom
import { act, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { LanguageProvider } from '../i18n';
import type { ExecutionRecord } from '../app/executionHistory';
import type { ProjectSummary } from '../types/pipeline';
import type { SharedTask } from '../types/tasks';

const mocks = vi.hoisted(() => ({ detail: vi.fn() }));
vi.mock('../lib/backend', () => ({ getProjectTaskDetail: mocks.detail }));
import { ProjectRow } from './ProjectRow';

const project: ProjectSummary = {
  id: 'project-1', name: 'capture', status: 'interrupted', projectPath: 'E:\\Projects\\capture',
  finalPly: null, fileSize: null, splatCount: null, createdAt: '2026-11-01T00:00:00Z',
  completedAt: null, durationMs: 1000, quality: 'balanced', sourceName: 'capture.mov',
  registeredRatio: null, points3d: null, failureMessage: null,
};
const task: SharedTask = {
  task_id: 'task-1', run_id: 'run-1', project_id: project.id, project_path: project.projectPath,
  input_path: 'E:\\Media\\capture.mov', input_type: 'video', quality: 'balanced', source: 'gui',
  task_kind: 'generation', planner_enabled: true, projects_root: 'E:\\Projects', status: 'interrupted',
  stage: 'trainingSplats', revision: 1, sequence: 1, created_at: project.createdAt,
  updated_at: project.createdAt, elapsed_ms: 1000, progress: 50, estimated_progress: 75,
  current: null, total: null, eta_seconds: null, error: null, result: null, recent_events: [],
};

let root: Root;
let container: HTMLDivElement;
beforeEach(() => {
  (globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  window.localStorage.setItem('ooo-splat-language', 'zh-CN');
  mocks.detail.mockReset().mockResolvedValue({ project, stage: 'trainingSplats' });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  window.localStorage.clear();
});

const completed: ProjectSummary = {
  ...project, status: 'completed', completedAt: project.createdAt, fileSize: 1024 ** 2,
  finalPly: 'E:\\Projects\\capture\\final.ply',
};
const operation: ExecutionRecord = {
  key: 'operation:private-operation', operationId: 'private-operation', source: 'cli', summary: 'private-summary',
  taskId: null, runId: null, projectId: project.id, startedAt: project.createdAt, endedAt: '2026-11-01T00:00:12Z',
  kind: 'extract', status: 'completed', progress: 100, error: null,
};
async function renderRow(overrides: Partial<ComponentProps<typeof ProjectRow>>) {
  const props = {
    project, selected: true, busy: false, previewing: false, previewDisabled: false, deleting: false, revealing: false,
    onSelect: vi.fn(), onPreview: vi.fn(), onReshoot: vi.fn(), onResume: vi.fn(), onReveal: vi.fn(), onDelete: vi.fn(),
    ...overrides,
  };
  await act(async () => root.render(<LanguageProvider><ProjectRow {...props} /></LanguageProvider>));
  return props;
}
const texts = (selector: string) => Array.from(container.querySelectorAll(selector), node => node.textContent);

it('shows the original path, four labelled metrics and direct actions on the selected project', async () => {
  const rename = { editing: false, setEditing: vi.fn(), save: vi.fn() };
  const { onPreview, onSelect } = await renderRow({
    project: { ...completed, projectPath: '\\\\?\\' + project.projectPath }, alias: 'Garden', rename,
  });
  const row = container.querySelector('.project-row.selected[data-project-id="project-1"][aria-pressed="true"]')!;
  expect(row.querySelector('.project-title-line > .project-status')).toBeNull();
  expect(row.querySelector('.status-copy[role=status][aria-label="已完成"] .project-status.completed svg')).not.toBeNull();
  expect(row.querySelector('.project-select')?.textContent).toBe('Garden');
  expect(row.querySelector('.project-path')?.textContent).toBe(project.projectPath);
  expect(row.querySelector('.project-path')?.getAttribute('title')).toBe(project.projectPath);
  expect(texts('.project-row > .project-stats dt')).toEqual(['PLY', '生成日期', '耗时', '档位']);
  expect(texts('.project-stats dd')).toEqual(['1.0 MB', expect.stringContaining('2026'), '1 秒', '平衡']);
  expect(texts('.project-actions button')).toEqual(['预览', '补拍', '在文件管理器中显示', '删除']);
  await act(async () => row.querySelector<HTMLButtonElement>('.preview-link')!.click());
  expect(onSelect).toHaveBeenCalledOnce();
  expect(onPreview).toHaveBeenCalledWith(expect.objectContaining({ id: project.id }));
  await act(async () => { row.querySelector('.project-select')!.dispatchEvent(new KeyboardEvent('keydown', { key: 'F2', bubbles: true })); });
  expect(rename.setEditing).toHaveBeenCalledWith(true);
});

it('keeps unavailable import metrics visible and respects reshoot eligibility', async () => {
  await renderRow({ project: { ...completed, taskKind: 'import', reshootEligible: false, registeredRatio: .2 }, customTraining: true });
  expect(texts('.project-stats dd')).toEqual(['1.0 MB', expect.any(String), '/', '/']);
  expect(container.querySelector('.project-quality-warning')).toBeNull();
  expect(container.querySelector('.reshoot-link:disabled')).not.toBeNull();
  expect(container.querySelector('.preview-link:enabled')).not.toBeNull();
});

it('reports only recorded custom training and does not reuse the original tier for an adopted model', async () => {
  const grade = () => texts('.project-stats dd').at(-1);
  const agent = { ...task, quality: 'high' as const, agent_created: true };
  await renderRow({ task: agent });
  expect(grade()).toBe('精细');
  await renderRow({ task: { ...agent, custom_training: true } });
  expect(grade()).toBe('自定义');
  await renderRow({ project: completed, customTraining: true });
  expect(grade()).toBe('自定义');
  await renderRow({ project: { ...completed, quality: null } });
  expect(grade()).toBe('—');
  const adopted = { ...completed, adoptedArtifactId: 'separate-training' };
  await renderRow({ project: adopted, task: { ...agent, custom_training: true } });
  expect(grade()).toBe('—');
  await renderRow({ project: adopted, customTraining: true });
  expect(grade()).toBe('自定义');
  await renderRow({ project: { ...completed, taskKind: 'steps' }, customTraining: true });
  expect(grade()).toBe('自定义');
});

it('keeps the training phase and progress on an active standalone operation', async () => {
  await renderRow({
    project: { ...project, taskKind: 'steps', status: 'running' }, customTraining: true,
    activity: { ...operation, kind: 'training', status: 'running', progress: 68, endedAt: null },
  });
  expect(container.querySelector('.status-copy .ring-value')?.getAttribute('stroke-dasharray')).toBe('68 100');
  expect(container.querySelector('.project-activity')?.textContent).toContain('Splat 训练');
  expect(container.querySelector('.project-tier-line b')?.textContent).toBe('自定义');
  expect(texts('.project-stats dt').at(-1)).toBe('格式');
});

it('keeps a saved result readable during a separate Agent operation and locks changes', async () => {
  await renderRow({
    project: completed, readOnly: true, task: { ...task, status: 'completed' },
    activity: { ...operation, kind: 'training', status: 'running', agentCreated: true, progress: 68, endedAt: null },
    rename: { editing: false, setEditing: vi.fn(), save: vi.fn() },
  });
  expect(container.querySelector('.status-copy')?.textContent).toBe('已完成');
  expect(container.querySelector('.project-activity .task-origin')?.textContent).toBe('Agent');
  expect(container.querySelector('.project-activity')?.textContent).toContain('Splat 训练');
  expect(container.querySelector('.project-activity strong')?.textContent).toBe('68.0%');
  expect(container.querySelector('.project-path')?.textContent).toBe(project.projectPath);
  expect(texts('.project-stats dd')[0]).toBe('1.0 MB');
  expect(container.querySelector('.record-rename')).toBeNull();
  expect(container.querySelector('.preview-link:enabled')).not.toBeNull();
  expect(container.querySelector('.reshoot-link:disabled')).not.toBeNull();
  expect(container.querySelector('.danger-link:disabled')).not.toBeNull();
  expect(container.textContent).not.toMatch(/CLI|MCP|续跑|private-|task-1|run-1|project-1/);
});

it('uses the matching manual operation for status and progress while the previous model remains previewable', async () => {
  const props = { project: completed, customTraining: true, task: { ...task, status: 'completed' as const, display_progress: 100 } };
  const activity = { ...operation, kind: 'training', source: 'gui' as const, status: 'running' as const,
    manualGeneration: true, progress: 34.5, endedAt: null };
  await renderRow({ ...props, activity });
  expect(container.querySelector('.status-copy')?.textContent).toBe('运行中');
  expect(container.querySelector('.status-copy .ring-value')?.getAttribute('stroke-dasharray')).toBe('34.5 100');
  expect(container.querySelector('.preview-link:enabled')).not.toBeNull();
  expect(container.querySelector('.danger-link:disabled')).not.toBeNull();
  await renderRow({ ...props, activity: { ...activity, status: 'cancelling', progress: null } });
  expect(container.querySelector('.status-copy')?.textContent).toBe('正在取消');
  expect(container.querySelector('.status-copy .ring-value')?.getAttribute('stroke-dasharray')).toBe('4 100');
  await renderRow({ ...props, activity: { ...activity, projectId: 'other-project' } });
  expect(container.querySelector('.status-copy')?.textContent).toBe('已完成');
  expect(container.querySelector('.project-activity, .status-copy .progress-ring')).toBeNull();
  expect(container.querySelector('.danger-link:enabled')).not.toBeNull();
});

it('uses only the adopted model facts, including when the selected version becomes unavailable', async () => {
  const adopted = { ...completed, adoptedArtifactId: 'private-version', fileSize: 3 * 1024 ** 2 };
  const prior = { ...task, status: 'completed' as const, agent_created: true };
  await renderRow({ project: adopted, task: prior });
  expect(texts('.project-stats dd')).toEqual(['3.0 MB', expect.any(String), '—', '—']);
  expect(container.querySelector('.preview-link:enabled')).not.toBeNull();
  expect(container.querySelector('.task-origin, .reshoot-link, .resume-link')).toBeNull();
  await renderRow({ project: { ...adopted, status: 'interrupted', finalPly: null, failureMessage: '当前模型不可用' }, task: prior });
  expect(container.querySelector('.status-copy')?.textContent).toBe('已中断');
  expect(container.querySelector('.project-failure')?.textContent).toContain('当前模型不可用');
  expect(texts('.project-stats dd')[0]).toBe('—');
  expect(container.querySelector('.preview-link, .reshoot-link, .resume-link')).toBeNull();
});

it('shows actual extraction metadata and never promotes standalone steps to model actions', async () => {
  const steps = { ...project, taskKind: 'steps' as const };
  await renderRow({ project: steps, activity: { ...operation, frameCount: 48, imageFormat: 'jpg', agentCreated: true } });
  expect(texts('.project-stats dt')).toEqual(['抽取帧数', '生成日期', '耗时', '格式']);
  expect(texts('.project-stats dd')).toEqual(['48 张', expect.stringContaining('2026'), '12 秒', 'JPG']);
  expect(container.querySelector('.task-origin')?.textContent).toBe('Agent');
  expect(container.querySelector('.status-copy')?.textContent).toBe('已抽帧');
  expect(texts('.project-actions button')).toEqual(['在文件管理器中显示', '删除']);
  await renderRow({ project: steps, activity: { ...operation, kind: 'training', fileSize: 123456, artifactId: 'candidate-id' } });
  expect(container.querySelector('.status-copy')?.textContent).toBe('待采用');
  expect(container.querySelector('.status-copy .state-glyph.waiting svg')).not.toBeNull();
  expect(texts('.project-stats dd')).toEqual(['Splat 训练', expect.any(String), '12 秒', '—']);
  expect(container.textContent).not.toMatch(/PLY|CLI|MCP|Agent|private-|candidate-id/);
  expect(container.querySelector('.preview-link, .reshoot-link, .resume-link')).toBeNull();
});

it('shows review status without a continuation action or a stale output size', async () => {
  const review = { goal: 'Check', output: 'ply', maxRetries: 1, timeoutMinutes: 5, pending: 'masks', closed: false, history: [] };
  await renderRow({ project: completed, task: { ...task, status: 'waiting', review } });
  expect(container.querySelector('.status-copy')?.textContent).toBe('等待 Agent 审核');
  expect(container.querySelector('.project-status.waiting')).not.toBeNull();
  expect(texts('.project-stats dd')[0]).toBe('—');
  expect(container.querySelector('.task-origin, .resume-link, .preview-link')).toBeNull();
  await renderRow({ project, task: { ...task, review: { ...review, pending: null, closed: true } } });
  expect(container.querySelector('.resume-link')).toBeNull();
});

it('shows the failed step without guessing a result, duration, source or identifier', async () => {
  await renderRow({
    project: { ...project, taskKind: 'steps' },
    activity: { ...operation, source: 'mcp', status: 'failed', error: '空间不足', endedAt: null, progress: null },
  });
  expect(container.querySelector('.project-status.failed')).not.toBeNull();
  expect(container.querySelector('.project-failure')?.textContent).toContain('空间不足');
  expect(texts('.project-stats dd')).toEqual(['—', expect.any(String), '—', '—']);
  expect(container.querySelector('.project-activity, .task-origin, .resume-link, .preview-link')).toBeNull();
  expect(container.textContent).not.toMatch(/PLY|CLI|MCP|Agent|private-/);
});

it('accepts only explicit Agent attribution from the displayed run or its matched receipt', async () => {
  const current = { ...task, source: 'mcp' as const, agent_created: true,
    runs: [{ run_id: 'run-1', kind: 'resume', agent_created: false }] };
  const receipt = { ...operation, operationId: null, receiptId: 'private-receipt', taskId: task.task_id,
    runId: task.run_id, agentCreated: true };
  await renderRow({ task: current, activity: receipt });
  expect(container.querySelector('.task-origin')).toBeNull();
  await renderRow({ task, activity: { ...receipt, runId: 'different-run' } });
  expect(container.querySelector('.task-origin')).toBeNull();
  await renderRow({ task, activity: receipt });
  expect(container.querySelector('.task-origin')?.textContent).toBe('Agent');
  expect(container.textContent).not.toMatch(/CLI|MCP|续跑|private-|task-1|run-1|project-1/);
});

it.each((['failed', 'cancelled', 'interrupted'] as const).flatMap(status =>
  (['zh-CN', 'en'] as const).map(locale => [status, locale] as const),
))('passes the current run identity when continuing a %s project without a detail read (%s)', async (status, locale) => {
  window.localStorage.setItem('ooo-splat-language', locale);
  const resume = vi.fn();
  await act(async () => root.render(<LanguageProvider><ProjectRow
    project={{ ...project, status }} task={{ ...task, status }} selected={false} busy={false} previewing={false}
    previewDisabled deleting={false} revealing={false} onSelect={() => undefined}
    onPreview={() => undefined} onReshoot={() => undefined} onResume={resume}
    onReveal={() => undefined} onDelete={() => undefined}
  /></LanguageProvider>));
  await act(async () => { await Promise.resolve(); });
  const button = container.querySelector<HTMLButtonElement>('.resume-link')!;
  expect(button.textContent).toBe(locale === 'zh-CN' ? '继续生成' : 'Continue generation');
  await act(async () => button.click());
  expect(resume).toHaveBeenCalledWith(expect.objectContaining({ id: project.id, status }), 'run-1');
  expect(mocks.detail).not.toHaveBeenCalled();
});

it.each([null, 'trained-b'])('shows generation warnings only for the original result (adopted: %s)', async adoptedArtifactId => {
  await act(async () => root.render(<LanguageProvider><ProjectRow
    project={{ ...project, status: 'completed', finalPly: 'E:\\Projects\\capture\\final.ply', registeredRatio: .6, adoptedArtifactId }}
    task={{ ...task, status: 'completed', result: {
      projectId: project.id, projectPath: project.projectPath, finalPly: 'E:\\Projects\\capture\\final.ply',
      fileSize: 1, splatCount: 1, inputImages: 10, registeredImages: 8, registeredRatio: .8,
      points3d: 1, durationMs: 1000, completedAt: project.createdAt,
      warning: '部分素材未能参与生成：detail-set。本次仅使用已连接到同一场景的素材。', logsDirectory: 'logs',
    }}}
    selected={false} busy={false} previewing={false} previewDisabled deleting={false} revealing={false}
    onSelect={() => undefined} onPreview={() => undefined} onReshoot={() => undefined}
    onResume={() => undefined} onReveal={() => undefined} onDelete={() => undefined}
  /></LanguageProvider>));
  if (adoptedArtifactId) {
    expect(container.querySelector('.project-quality-warning')).toBeNull();
    expect(container.querySelector('.preview-link')).not.toBeNull();
  } else {
    expect(container.querySelector('.input-adoption-warning')?.textContent).toContain('detail-set');
    expect(container.querySelector('.project-quality-warning:not(.input-adoption-warning)')?.textContent).toContain('60.0');
  }
});
