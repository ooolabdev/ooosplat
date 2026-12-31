// @vitest-environment jsdom
import { act, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { LanguageProvider } from '../i18n';
import type { SharedTask } from '../types/tasks';
import { NewTaskRow } from './NewTaskRow';

const task: SharedTask = {
  task_id: 'private-task', run_id: 'private-run', project_id: 'private-project', project_path: null,
  input_path: 'E:\\Media\\orbit.mov', input_type: 'video', task_kind: 'generation', source: 'mcp',
  quality: 'balanced', planner_enabled: true, projects_root: 'E:\\Projects', status: 'running',
  stage: 'trainingSplats', revision: 1, sequence: 1, created_at: '2026-12-01T00:00:00Z',
  updated_at: '2026-12-01T00:00:01Z', elapsed_ms: 1000, progress: 30, estimated_progress: 65,
  current: null, total: null, eta_seconds: null, error: null, result: null, recent_events: [],
};

let root: Root;
let container: HTMLDivElement;
beforeEach(() => {
  (globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  window.localStorage.setItem('ooo-splat-language', 'zh-CN');
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  window.localStorage.clear();
});

async function renderRow(props: Partial<ComponentProps<typeof NewTaskRow>>) {
  const onSelect = vi.fn(), onKeyboardMove = vi.fn();
  await act(async () => root.render(<LanguageProvider><NewTaskRow
    title="新任务" path={null} status="standby" statusLabel="待命" selected canReorder
    onSelect={onSelect} onKeyboardMove={onKeyboardMove} {...props}
  /></LanguageProvider>));
  return { row: container.querySelector<HTMLElement>('article')!, onSelect, onKeyboardMove };
}

it('keeps the idle draft path, keyboard reorder, selection and labelled delete action', async () => {
  const onDelete = vi.fn();
  const { row, onSelect, onKeyboardMove } = await renderRow({ draftId: 'draft', onDelete });
  expect(row.matches('.project-row.draft-row.selected[data-draft-id="draft"][aria-pressed="true"]')).toBe(true);
  expect(row.querySelector('.draft-drag-indicator svg')).not.toBeNull();
  expect(row.querySelector('.project-path')?.textContent).toBe('等待选择素材');
  expect(row.querySelector('.status-copy')?.textContent).toBe('待命');
  expect(row.querySelector('.project-tier-line')).toBeNull();
  const remove = row.querySelector<HTMLButtonElement>('.danger-link')!;
  expect(remove.textContent).toBe('删除');
  await act(async () => remove.click());
  expect(onDelete).toHaveBeenCalledOnce();
  expect(onSelect).not.toHaveBeenCalled();
  await act(async () => {
    row.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowUp', altKey: true, bubbles: true }));
    row.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
  });
  expect(onKeyboardMove).toHaveBeenCalledWith(-1);
  expect(onSelect).toHaveBeenCalledOnce();
});

it('keeps the full normalized input path separate from the live stage and disables changes after submission', async () => {
  const { row, onSelect, onKeyboardMove } = await renderRow({
    taskId: task.task_id, title: 'orbit.mov', path: '\\\\?\\' + task.input_path, task,
    status: 'running', statusLabel: '运行中', canReorder: false,
  });
  expect(row.matches('.drag-disabled[data-task-id="private-task"][data-project-id="private-project"]')).toBe(true);
  expect(row.hasAttribute('data-draft-id')).toBe(false);
  expect(row.hasAttribute('aria-keyshortcuts')).toBe(false);
  expect(row.querySelector('.project-path')?.textContent).toBe(task.input_path);
  expect(row.querySelector('.project-path')?.getAttribute('title')).toBe(task.input_path);
  expect(row.querySelector('.project-activity')?.textContent).toContain('Splat 训练');
  expect(row.querySelector('.row-percent')?.textContent).toBe('65.0%');
  expect(row.querySelector('.status-copy[aria-label="运行中"] .ring-value')?.getAttribute('stroke-dasharray')).toBe('65 100');
  expect(row.querySelector('.project-tier-line b')?.textContent).toBe('平衡');
  expect(row.querySelector('.danger-link:disabled')?.textContent).toBe('删除');
  expect(row.querySelector('.task-origin, .project-stats')).toBeNull();
  expect(row.textContent).not.toMatch(/Agent|CLI|MCP|续跑|private-/);
  await act(async () => {
    row.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', altKey: true, bubbles: true }));
    row.click();
  });
  expect(onKeyboardMove).not.toHaveBeenCalled();
  expect(onSelect).toHaveBeenCalledOnce();
});

it.each([
  { quality: 'fast', expected: '快速' },
  { quality: 'balanced', expected: '平衡' },
  { quality: 'high', expected: '精细' },
  { quality: 'custom', expected: '自定义' },
] as const)('shows the $quality draft tier alongside the delete action', async ({ quality, expected }) => {
  const { row } = await renderRow({ quality, draftId: 'draft' });
  expect(row.querySelector('.project-actions .project-tier-line b')?.textContent).toBe(expected);
  expect(row.querySelectorAll('strong')).toHaveLength(1);
  expect(row.querySelectorAll('.project-status')).toHaveLength(1);
  expect(row.querySelector('.status-copy .state-glyph[aria-hidden=true]')).not.toBeNull();
});

it('preserves the exact submitted state and requires evidence of custom training for Agent tasks', async () => {
  const agent = { ...task, status: 'cancelling' as const, agent_created: true, display_progress: 80 };
  const props = { status: 'running', statusLabel: '正在取消', canReorder: false };
  const { row } = await renderRow({ ...props, task: agent });
  expect(row.querySelector('.status-copy[data-status=cancelling]')?.textContent).toBe('正在取消');
  expect(row.querySelector('.status-copy .ring-value')?.getAttribute('stroke-dasharray')).toBe('80 100');
  expect(row.querySelector('.project-activity .task-origin')?.textContent).toBe('Agent');
  expect(row.querySelector('.project-tier-line b')?.textContent).toBe('平衡');
  await renderRow({ ...props, task: { ...agent, custom_training: true } });
  expect(row.querySelector('.project-tier-line b')?.textContent).toBe('自定义');
  expect(row.querySelectorAll('.project-tier-line')).toHaveLength(1);
});

it('only accepts a matching execution receipt when the task has no actor information', async () => {
  const activity = {
    key: 'private-key', operationId: null, receiptId: 'private-receipt', agentCreated: true,
    projectId: task.project_id, taskId: task.task_id, runId: task.run_id, source: task.source,
    kind: 'generation', status: task.status, startedAt: task.created_at, endedAt: null,
    summary: 'private-summary', progress: null, error: null,
  };
  const props = { task, taskId: task.task_id, status: 'running', statusLabel: '运行中', canReorder: false };
  const { row } = await renderRow({ ...props, activity });
  expect(row.querySelector('.task-origin')?.textContent).toBe('Agent');
  const next = await renderRow({ ...props, activity: { ...activity, runId: 'previous-run' } });
  expect(next.row.querySelector('.task-origin')).toBeNull();
  expect(next.row.textContent).not.toMatch(/Agent|CLI|MCP|续跑|private-|previous-run/);
});

it.each([
  { kind: 'initial', marked: undefined, expected: true },
  { kind: 'resume', marked: false, expected: false },
  { kind: 'resume', marked: undefined, expected: false },
  { kind: 'resume', marked: true, expected: true },
])('labels only a confirmed Agent trigger ($kind, $marked)', async ({ kind, marked, expected }) => {
  const { row } = await renderRow({
    taskId: task.task_id, title: 'orbit.mov', path: task.input_path,
    task: { ...task, display_progress: 100, source: 'cli', agent_created: true,
      runs: [{ run_id: 'private-run', kind, agent_created: marked }] },
    status: 'running', statusLabel: '运行中', canReorder: false,
  });
  expect(row.querySelector('.task-origin')?.textContent).toBe(expected ? 'Agent' : undefined);
  expect(row.querySelector('.row-percent')?.textContent).toBe('99.9%');
  expect(row.textContent).not.toMatch(/CLI|MCP|续跑|private-/);
});
