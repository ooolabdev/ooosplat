import { describe, expect, it } from 'vitest';
import { activeExecution, executionRecords, latestProjectOperations, projectExecutions, projectTasks } from './executionHistory';
import type { DesktopOperation, DesktopSnapshot } from '../lib/desktopControl';
import type { SharedTask } from '../types/tasks';

const instant = '2026-12-28T12:00:00Z';
const task = (options: Partial<SharedTask> = {}) => ({
  task_id: 'task', project_id: 'A', run_id: 'new', task_kind: 'generation', status: 'completed', source: 'gui',
  created_at: instant, updated_at: instant, recent_events: [], ...options,
} as SharedTask);
const operation = (options: Partial<DesktopOperation> = {}): DesktopOperation => ({
  operationId: 'op', projectId: 'A', kind: 'training', source: 'cli', agentCreated: true, taskId: null,
  runId: null, status: 'running', startedAt: instant, endedAt: null, progress: 40, error: null, summary: 'training',
  ...options,
});
const snapshot = (ops: DesktopOperation[], active: string | null = null): DesktopSnapshot => ({
  agent: true, revision: 8, connected: true, offline: false, active, activeRunId: null, settling: false, operations: ops,
});

describe('project timeline', () => {
  it('promotes only the actual live operation, preserving the existing project on either side of it', () => {
    const tasks = { task: task(), b: task({ task_id: 'b', project_id: 'B' }) };
    const state = snapshot([operation({ startedAt: '2026-12-20T01:00:00Z' }), operation({ operationId: 'legacy', projectId: null })], 'op');
    const active = activeExecution(state, tasks, () => 'A');
    const records = executionRecords(state, tasks, () => 'task', active);
    expect(projectExecutions(records, 'A').map(r => r.key)).toEqual(['operation:op', 'task:task:new']);
    expect(latestProjectOperations(records).get('A')).toMatchObject({ agentCreated: true, progress: 40 });
    expect(projectExecutions(records, 'B').map(r => r.key)).toEqual(['task:b:new']);
    expect(projectExecutions(records)).toHaveLength(0);
  });

  it('uses sealed stages, failures and operators from their own run instead of the latest journal', () => {
    const tasks = { task: task({
      agent_created: true,
      recent_events: [
        { kind: 'stage', stage: 'matching', stageProgress: 100, runId: 'new' },
        { kind: 'runtime', stage: 'probingVideo', runId: 'new' },
      ] as SharedTask['recent_events'],
      runs: [
        { run_id: 'old', kind: 'initial', status: 'failed', source: 'cli', agent_created: true, stages: ['extractingFeatures', 'matching'],
          error: { failed_stage: 'matching', message: 'no pairs' } as SharedTask['error'] },
        { run_id: 'new', kind: 'resume', status: 'completed', source: 'gui', agent_created: false, stages: ['trainingSplats'] },
      ],
    }) };
    const state = snapshot([operation({ taskId: 'task', runId: 'old', status: 'failed' })]);
    const rows = projectExecutions(executionRecords(state, tasks, () => 'A', null), 'A');
    expect(rows).toHaveLength(2);
    expect(rows.find(r => r.runId === 'old')).toMatchObject({ agentCreated: true, source: 'cli', status: 'failed',
      eventStages: ['extractingFeatures', 'matching'], receiptId: 'op', error: 'no pairs' });
    expect(rows.find(r => r.runId === 'new')).toMatchObject({ agentCreated: false, source: 'gui', status: 'completed',
      eventStages: ['trainingSplats'], error: null });
  });

  it('does not make a new project out of an older run or a deleted project', () => {
    const items = projectTasks({
      original: task({ task_id: 'original' }),
      recent: task({ task_id: 'recent', created_at: '2026-12-28T13:00:00Z' }),
      deleted: task({ task_id: 'deleted', project_id: 'B', project_deleted: true }),
      first: task({ task_id: 'first', project_id: null }), second: task({ task_id: 'second', project_id: null }),
    });
    expect(items.map(r => r.task_id)).toEqual(['recent', 'first', 'second']);
  });

  it('does not bind a stop target to the previous run during a notification gap', () => {
    const state = { ...snapshot([], 'task'), activeRunId: 'incoming' };
    const active = activeExecution(state, { task: task({ status: 'running', run_id: 'previous' }) }, () => 'previous');
    expect(active).toMatchObject({ taskId: 'task', runId: 'incoming', projectId: null, status: null, progress: null });
  });
});
