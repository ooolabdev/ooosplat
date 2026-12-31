// @vitest-environment jsdom

import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { LanguageProvider } from '../i18n';
import type { TaskReview } from '../types/tasks';
import { SharedTaskReview } from './SharedTaskReview';

const start = Date.parse('2026-12-30T09:00:00Z');
const due = (seconds: number) => new Date(start + seconds * 1000).toISOString();
const review: TaskReview = {
  goal: 'Check the current result', output: 'ply', timeoutMinutes: 30, maxRetries: 2,
  pending: 'delivery', deadline: due(301), closed: false, history: [],
};
let root: Root;
let container: HTMLDivElement;
const summary = () => container.querySelector<HTMLElement>('.agent-review')!;
const timer = () => summary().querySelector('[role="timer"]');
const render = (changes: Partial<TaskReview> = {}) => act(async () => {
  root.render(<LanguageProvider><SharedTaskReview review={{ ...review, ...changes }} /></LanguageProvider>);
});
const advance = (ms: number) => act(async () => { vi.advanceTimersByTime(ms); });

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.useFakeTimers();
  vi.setSystemTime(start);
  window.localStorage.setItem('ooo-splat-language', 'zh-CN');
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  window.localStorage.clear();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

it('uses the saved deadline, warns at five minutes and refreshes after the window resumes', async () => {
  await render();
  expect(summary().querySelector('time')?.dateTime).toBe(review.deadline);
  expect(timer()?.textContent).toBe('剩余 5 分 1 秒');
  expect(timer()?.classList.contains('review-urgent')).toBe(false);
  expect(timer()?.closest('[role="status"], [aria-live="polite"]')).toBeNull();
  expect(summary().textContent).toContain('项目保留，成品不发布');
  expect(summary().textContent).toContain('保持连接不会延长时限');
  expect(summary().textContent).toContain('在原期限内重新取证');
  expect(summary().textContent).toContain('review inspect');
  expect(summary().textContent).toContain('inspect_agent_review');
  await advance(1000);
  expect(timer()?.textContent).toBe('剩余 5 分 0 秒');
  expect(timer()?.classList.contains('review-urgent')).toBe(true);
  vi.setSystemTime(start + 299_750);
  await act(async () => { document.dispatchEvent(new Event('visibilitychange')); });
  expect(timer()?.textContent).toBe('剩余 2 秒');
  await advance(250);
  expect(timer()?.textContent).toBe('剩余 1 秒');
  expect(summary().querySelector('button, a, input, select')).toBeNull();
  expect(vi.getTimerCount()).toBe(1);
});

it('keeps a reached deadline pending until the service confirms the timeout', async () => {
  window.localStorage.setItem('ooo-splat-language', 'en');
  await render({ deadline: due(2) });
  expect(timer()?.textContent).toBe('2s left');
  expect(summary().textContent).toContain('before the original deadline');
  await advance(2000);
  expect(summary().dataset.reviewState).toBe('pending');
  expect(summary().textContent).toContain('Deadline reached. Waiting for confirmation.');
  expect(summary().textContent).not.toContain('Timed out');
  expect(summary().textContent).not.toContain('review inspect');
  expect(timer()).toBeNull();
  expect(vi.getTimerCount()).toBe(0);
  await render({ closed: true, history: [{ stage: 'delivery', decision: 'timeout', at: due(3), runId: 'run', reason: '' }] });
  expect(summary().dataset.reviewState).toBe('closed');
  expect(summary().textContent).toContain('Delivery · Timed out');
  expect(summary().textContent).toContain('project was kept without publishing a result');
  expect(summary().querySelector('time, button, input, select, [role="timer"]')).toBeNull();
});

it('resumes the same checkpoint on its original clock and replaces it only on a new deadline', async () => {
  await render();
  await advance(12_000);
  await render({ pending: null });
  expect(summary().querySelector('.review-notice')).toBeNull();
  expect(vi.getTimerCount()).toBe(0);
  await render({ timeoutMinutes: 120 });
  expect(timer()?.textContent).toBe('剩余 4 分 49 秒');
  await render({ pending: 'masks', deadline: due(3612) });
  expect(timer()?.textContent).toBe('剩余 1 小时 0 分');
  expect(timer()?.classList.contains('review-urgent')).toBe(false);
  expect(vi.getTimerCount()).toBe(1);
  await render({ closed: true });
  expect(vi.getTimerCount()).toBe(0);
  expect(summary().querySelector('.review-notice')).toBeNull();
});

it.each([null, 'invalid'])('never synthesizes a deadline from the time limit when the saved deadline is %s', async deadline => {
  await render({ deadline });
  await advance(0);
  expect(vi.getTimerCount()).toBe(0);
  await advance((review.timeoutMinutes + 1) * 60_000);
  expect(summary().textContent).toContain('审核时限 30 分钟');
  expect(summary().textContent).not.toContain('截止时间');
  expect(summary().querySelector('time, [role="timer"], .review-urgent')).toBeNull();
  expect(vi.getTimerCount()).toBe(0);
});
