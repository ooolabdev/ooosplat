import type { DesktopOperation, DesktopSnapshot } from '../lib/desktopControl';
import { taskIsActive, type SharedTask, type StepBoundary, type TaskSource, type TaskStatus } from '../types/tasks';
import { taskAwaitingAgent } from './taskPresentation';

export interface ExecutionRecord extends Omit<DesktopOperation, 'operationId' | 'source' | 'status' | 'startedAt'> {
  key: string;
  operationId: string | null;
  /** Receipt for a task-bound CLI invocation. Never use this ID as a stop target. */
  receiptId?: string;
  awaitingAgent?: boolean;
  stage?: SharedTask['stage'];
  eventStages?: NonNullable<SharedTask['stage']>[];
  boundaries?: StepBoundary[];
  reviewStage?: string;
  inputType?: SharedTask['input_type'];
  hasActivity?: boolean;
  source: TaskSource | null;
  status: TaskStatus | 'preparing' | null;
  startedAt: string | null;
}

function operationRecord(operation: DesktopOperation): ExecutionRecord {
  return { ...operation, key: `operation:${operation.operationId}` };
}

export function taskRecord(task: SharedTask, summary: string, run = task.runs?.find(run => run.run_id === task.run_id)): ExecutionRecord {
  const runId = run?.run_id ?? task.run_id;
  const current = runId === task.run_id;
  // A newer run can be observed before the old run's terminal event.
  const historicalStatus = run?.status && !taskIsActive({ status: run.status }) ? run.status : null;
  // A task's latest status, error and percentage say nothing about a prior run.
  return {
    key: `task:${task.task_id}:${runId ?? ''}`,
    operationId: null, taskId: task.task_id, runId, projectId: task.project_id, summary,
    source: run?.source ?? (current ? task.source : null),
    agentCreated: run?.agent_created ?? (current && (!run || run.kind === 'initial') ? task.agent_created ?? undefined : undefined),
    kind: !run || run.kind === 'initial' || run.kind === 'legacy' ? task.task_kind : run.kind,
    status: current ? task.status : historicalStatus,
    awaitingAgent: current && taskAwaitingAgent(task),
    stage: current ? task.error?.failed_stage ?? task.stage : run?.error?.failed_stage ?? null,
    boundaries: run?.step_history,
    hasActivity: !run?.step_history?.length && !run?.stages?.length && run?.has_activity,
    eventStages: run?.stages,
    inputType: task.input_type,
    reviewStage: current ? task.review?.pending ?? undefined :
      task.review?.history.find(decision => decision.runId === runId)?.stage,
    startedAt: run?.started_at ?? (current && task.status !== 'created' && !task.runs?.length ? task.created_at : null),
    endedAt: run?.ended_at ?? (current ? task.result?.completedAt ?? null : null),
    progress: current ? task.display_progress ?? task.estimated_progress : null,
    error: current ? task.error?.message ?? null : run?.error?.message ?? null,
    errorCode: current ? task.error?.code ?? null : run?.error?.code ?? null,
  };
}

export function activeExecution(snapshot: DesktopSnapshot | null, tasks: Record<string, SharedTask>, title: (task: SharedTask) => string) {
  if (!snapshot?.active) return null;
  const operation = snapshot.operations.find(item => item.operationId === snapshot.active);
  if (operation) return operationRecord(operation);
  const task = tasks[snapshot.active];
  if (task && task.run_id === snapshot.activeRunId && taskIsActive(task)) return taskRecord(task, title(task));
  // A desktop invalidation can precede its task-update. Never attach the
  // previous run's title/status to a new stop target.
  return {
    key: `task:${snapshot.active}:${snapshot.activeRunId ?? ''}`,
    operationId: null, taskId: snapshot.active, runId: snapshot.activeRunId, projectId: null,
    summary: snapshot.active, source: null, kind: '', status: null,
    startedAt: null, endedAt: null, progress: null, error: null,
  } satisfies ExecutionRecord;
}

export function executionRecords(snapshot: DesktopSnapshot | null, tasks: Record<string, SharedTask>,
  title: (task: SharedTask) => string, active: ExecutionRecord | null) {
  const records = new Map<string, ExecutionRecord>();
  for (const task of Object.values(tasks)) {
    if (task.project_deleted || (task.status === 'created' && !task.run_id)) continue;
    const summary = title(task);
    for (const run of task.runs ?? []) {
      if (run.run_id === task.run_id) continue;
      const previous = taskRecord(task, summary, run);
      records.set(previous.key, previous);
    }
    const latest = taskRecord(task, summary);
    records.set(latest.key, latest);
  }
  if (active) records.set(active.key, active);
  for (const operation of snapshot?.operations ?? []) {
    // The initial receipt and the running task can coexist until the command
    // settles. Only fold an exact task/run pair bound by the desktop.
    const bound = operation.taskId && operation.runId
      ? records.get(`task:${operation.taskId}:${operation.runId}`) : undefined;
    if (bound && !bound.receiptId && operation.operationId !== active?.operationId &&
        (!operation.projectId || operation.projectId === bound.projectId)) {
      records.set(bound.key, { ...bound, receiptId: operation.operationId,
        agentCreated: bound.agentCreated ?? operation.agentCreated });
      continue;
    }
    const item = operationRecord(operation);
    if (item.key !== active?.key) records.set(item.key, item);
  }
  const time = (item: ExecutionRecord) => Date.parse(item.startedAt ?? item.endedAt ?? '') || 0;
  return [...records.values()].sort((a, b) => Number(b.key === active?.key) - Number(a.key === active?.key)
    || time(b) - time(a) || b.key.localeCompare(a.key));
}

/** Group only explicit project identities. Unbound tasks stay separate. */
export function projectTasks(tasks: Record<string, SharedTask>) {
  const seen = new Set<string>();
  return Object.values(tasks).filter(task => !task.project_deleted)
    .sort((a, b) => Number(taskIsActive(b)) - Number(taskIsActive(a))
      || b.created_at.localeCompare(a.created_at) || b.updated_at.localeCompare(a.updated_at))
    .filter(task => {
      if (!task.project_id) return true;
      if (seen.has(task.project_id)) return false;
      seen.add(task.project_id);
      return true;
    });
}

/** An unbound receipt can still be recovered through the CLI. It never
 * belongs to the selected project just because that project is on screen. */
export function projectExecutions(records: ExecutionRecord[], projectId?: string | null, taskId?: string | null) {
  return records.filter(item => projectId ? item.projectId === projectId :
    !!taskId && !item.projectId && item.taskId === taskId);
}

/** Project-scoped history, not the current owner of the desktop. The transport
 * alone doesn't identify who ran a step, including in pre-handover records. */
export function agentParticipated(records: readonly ExecutionRecord[], task?: SharedTask) {
  return task?.agent_created === true || !!task?.review || !!task?.runs?.some(run => run.agent_created === true)
    || records.some(record => record.agentCreated === true);
}

export function latestProjectOperations(records: ExecutionRecord[]) {
  const latest = new Map<string, ExecutionRecord>();
  for (const item of records) {
    if (item.projectId && !latest.has(item.projectId)) latest.set(item.projectId, item);
  }
  return latest;
}
