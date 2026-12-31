import { expect, it } from 'vitest';
import { mergeTask, mergeTaskSnapshot, taskCanContinue, type SharedTask, type TaskStatus } from './tasks';
import type { PipelineEvent } from './pipeline';

const task = (task_id: string, run_id: string, revision: number, estimated_progress: number | null, status = 'running') =>
  ({ task_id, run_id, revision, estimated_progress, status, recent_events: [] }) as unknown as SharedTask;

it('retains display progress per task/run across snapshots and selection, without altering backend estimates', () => {
  let tasks = mergeTask({}, task('a', 'run1', 1, 63.8));
  tasks = mergeTask(tasks, task('b', 'run1', 1, null));
  tasks = mergeTask(tasks, task('a', 'run1', 2, null));
  expect(tasks.a.display_progress).toBe(63.8);
  expect(tasks.a.estimated_progress).toBeNull();
  expect(tasks.b.display_progress).toBe(0);
  tasks = mergeTask(tasks, task('a', 'run1', 3, 20));
  expect(tasks.a.display_progress).toBe(63.8);
  tasks = mergeTask(tasks, task('a', 'run2', 4, null));
  expect(tasks.a.display_progress).toBe(0);
  expect(mergeTask(tasks, task('a', 'run1', 3, 99))).toBe(tasks);
  tasks = mergeTask(tasks, task('a', 'run2', 5, 99.99));
  expect(tasks.a.display_progress).toBe(99.9);
  tasks = mergeTask(tasks, task('a', 'run2', 6, null, 'completed'));
  expect(tasks.a.display_progress).toBe(100);
});

it('applies large and out-of-order snapshots without touching unchanged records', () => {
  const snapshot = Array.from({ length: 1000 }, (_, i) => task(String(i), 'start', 1, 30));
  const index = mergeTaskSnapshot({}, snapshot);
  expect(Object.keys(index)).toHaveLength(1000);
  expect(mergeTaskSnapshot(index, snapshot)).toBe(index);
  const updated = mergeTaskSnapshot(index, [task('42', 'retry', 3, 12), task('42', 'start', 2, 90), ...snapshot]);
  expect(updated[42]).toMatchObject({ run_id: 'retry', revision: 3, display_progress: 12 });
  expect(index[42].revision).toBe(1);
  expect(updated[41]).toBe(index[41]);
});

it('never turns invalid progress into NaN or an unknown display value', () => {
  let tasks = mergeTask({}, task('a', 'run1', 1, NaN));
  expect(tasks.a.display_progress).toBe(0);
  tasks = mergeTask(tasks, task('a', 'run1', 2, Infinity));
  expect(tasks.a.display_progress).toBe(0);
});

it('keeps prior runs through incremental notifications and fills a missed terminal status from a matching snapshot', () => {
  const older = { run_id: 'a', kind: 'generation', source: 'mcp', status: 'waiting' } as const;
  const first = { run_id: 'b', kind: 'continue', source: 'gui', status: 'running' } as const;
  const next = { run_id: 'c', kind: 'continue', source: 'cli', status: 'running' } as const;
  let tasks = mergeTask({}, { ...task('item', 'b', 10, 10), runs: [older, first] });
  tasks = mergeTask(tasks, { ...task('item', 'b', 11, 20), runs: [first] });
  expect(tasks.item.runs).toEqual([older, first]);
  tasks = mergeTask(tasks, { ...task('item', 'c', 15, 1), runs: [next] });
  expect(tasks.item.runs?.map(run => [run.run_id, run.status])).toEqual([['a', 'waiting'], ['b', null], ['c', 'running']]);
  const complete = { ...first, status: 'cancelled' as const, ended_at: '2026-12-27T01:03:00Z' };
  const snapshot = { ...task('item', 'c', 15, 0), runs: [older, complete, next] };
  tasks = mergeTask(tasks, snapshot);
  expect(tasks.item.runs).toEqual([older, complete, next]);
  expect(tasks.item.display_progress).toBe(1);
  expect(mergeTask(tasks, snapshot)).toBe(tasks);
  expect(mergeTask(tasks, { ...task('item', 'b', 12, 99), runs: [first] })).toBe(tasks);
});

it('fills snapshot history gaps even at an older revision without changing run status', () => {
  const event = (sequence: number, runId = 'run') => ({ sequence, taskId: 'a', runId, kind: 'log', message: `line ${sequence}` } as PipelineEvent);
  let tasks = mergeTask({}, { ...task('a', 'run', 20, 80, 'completed'), recent_events: [event(10)] });
  tasks = mergeTask(tasks, { ...task('a', 'run', 10, 20), recent_events: [event(2), event(10)] });
  expect(tasks.a.status).toBe('completed');
  expect(tasks.a.revision).toBe(20);
  expect(tasks.a.recent_events.map(value => value.sequence)).toEqual([2, 10]);
  tasks = mergeTask(tasks, { ...task('a', 'old-run', 19, 10), recent_events: [event(1, 'old-run')] });
  expect(tasks.a.recent_events.map(value => value.sequence)).toEqual([2, 10]);
});

it('keeps snapshot percentages through same-operation empty updates, but not new scopes or runs', () => {
  const initial = { ...task('a', 'run', 1, 35), stage: 'extractingFeatures', substage: null, progress: 20,
    current: 18, total: 90, unit: 'images', operation: { id: 1, attempt: 1, sourceId: 'photos' },
  } as SharedTask;
  let tasks = mergeTask({}, initial);
  tasks = mergeTask(tasks, { ...initial, revision: 2, progress: null, current: null, total: null, unit: null });
  expect(tasks.a).toMatchObject({ progress: 20, current: 18, total: 90, unit: 'images' });
  tasks = mergeTask(tasks, { ...initial, revision: 3, progress: null, operation: { id: 2, attempt: 1, sourceId: 'next' } });
  expect(tasks.a.progress).toBeNull();
  tasks = mergeTask(tasks, { ...initial, revision: 4, run_id: 'new-run', progress: null });
  expect(tasks.a.progress).toBeNull();
});

it.each(['failed', 'cancelled', 'interrupted'] as const)('offers one continuation flow for %s, including before project creation', status => {
  expect(taskCanContinue({ status })).toBe(true);
  expect(taskCanContinue({ status, project_deleted: true })).toBe(false);
});

it.each(['created', 'starting', 'running', 'cancelling', 'completed'] satisfies TaskStatus[])('does not continue a %s task', status => {
  expect(taskCanContinue({ status })).toBe(false);
});

it('retains a review stop through progress deltas and never restores stale decisions from old snapshots', () => {
  const review = { goal: 'Inspect results', output: 'ply', maxRetries: 1, timeoutMinutes: 15,
    pending: 'masks', closed: false, history: [] };
  const waiting = task('a', 'run', 10, 25, 'waiting');
  let tasks = mergeTask({}, waiting);
  expect(taskCanContinue(tasks.a)).toBe(true);
  tasks = mergeTask(tasks, { ...waiting, review });
  expect(taskCanContinue(tasks.a)).toBe(false);
  tasks = mergeTask(tasks, { ...waiting, revision: 11 });
  expect(tasks.a.review).toEqual(review);
  expect(taskCanContinue(tasks.a)).toBe(false);
  tasks = mergeTask(tasks, { ...waiting, revision: 12, review: { ...review, pending: null, closed: true } });
  expect(taskCanContinue(tasks.a)).toBe(false);
  expect(mergeTask(tasks, { ...waiting, review })).toBe(tasks);
  expect(mergeTask(tasks, { ...waiting, revision: 12, review: null })).toBe(tasks);
  expect(taskCanContinue(mergeTask(tasks, { ...waiting, revision: 13, review: null }).a)).toBe(true);
  expect(mergeTask(tasks, { ...waiting, revision: 14, run_id: 'other' }).a.review).toBeUndefined();
});
