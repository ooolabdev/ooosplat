import type { PipelineEvent, PipelineResult, Quality } from './pipeline';
import { nextOverallPercent, retainOperationProgress } from '../lib/progressState';
import { mergeActivityEvents } from '../lib/taskActivity';
export type TaskStatus = 'created' | 'starting' | 'running' | 'cancelling' | 'completed' | 'failed' | 'cancelled' | 'interrupted' | 'waiting';
export type TaskSource = 'gui' | 'cli' | 'mcp';
export interface StepBoundary {
  stage: string;
  sequence: number;
  timestamp: string;
  attempt?: number;
  stage_progress?: number;
  parameters?: {
    training_steps?: number; max_resolution?: number; max_splats?: number; refine_every?: number;
    max_features?: number; matching?: 'sequential' | 'exhaustive';
  };
}
export interface TaskReview {
  goal: string;
  output: string;
  maxRetries: number;
  timeoutMinutes: number;
  pending?: string | null;
  deadline?: string | null;
  closed: boolean;
  history: Array<{ stage: string; decision: string; reason: string; at: string; runId: string }>;
}
export interface SharedTask {
  /** Recorded training differs from the preset; this is not an editable quality setting. */
  custom_training?: boolean;
  review?: TaskReview | null;
  saved_mask_inputs?: import('./inputs').GenerationInputs | null;
  gpu_selection?: import('./pipeline').GpuSelection | null;
  resolved_hardware?: import('./pipeline').ResolvedHardwareSummary | null;
  gps_assistance?: import('./inputs').GpsAssistanceSummary | null;
  imported_reconstruction?:boolean;
  generation_policy?: import('./pipeline').GenerationPolicy | null;
  automatically_retried?: boolean;
  operation?: import('./pipeline').PipelineOperation | null;
  unit?: string | null;
  substage?: string | null;
  task_id: string; run_id: string | null; project_id: string | null; project_path: string | null;
  /** List reconciliation only. A reservation is not an executable project binding. */
  reserved_project_id?: string;
  project_deleted?: boolean; runtime?: import("./pipeline").RuntimeSnapshot | null;
  runs?: Array<{
    run_id: string; kind: string; run_observations?: import('./pipeline').GeometryRunObservation | null;
    agent_created?: boolean | null; error?: SharedTask['error']; has_activity?: boolean; stages?: PipelineEvent['stage'][];
    step_history?: StepBoundary[];
    source?: TaskSource | null; status?: TaskStatus | null; started_at?: string | null; ended_at?: string | null;
  }>;
  source_project_id?: string | null;
  input_path: string; input_type?: import('./pipeline').InputType; quality: Quality; source: TaskSource | null; task_kind: 'generation' | 'reshoot';
  agent_created?: boolean | null;
  planner_enabled: boolean; projects_root: string; status: TaskStatus; stage: PipelineEvent["stage"] | null;
  revision: number; sequence: number; created_at: string; updated_at: string; elapsed_ms: number;
  progress: number | null; estimated_progress: number | null; current: number | null; total: number | null; eta_seconds: number | null;
  error: { code: string; message: string; failed_stage: PipelineEvent["stage"] | null; engine: string | null; exit_code: number | null; failure_id: string | null; classification: string | null; classification_is_heuristic: boolean; classification_version?: number | null; termination?: import('../lib/pipelineError').ProcessTermination | null } | null;
  result: PipelineResult | null; recent_events: PipelineEvent[];
  /** The list snapshot kept only structured summary events; the selected
   * historical detail can read its complete bounded journal tail on demand. */
  recent_events_deferred?: boolean;
  /** UI-only count; full engine logs remain available through the log reader. */
  dropped_event_count?: number;
  /** UI-only retained percentage for this run; never sent back to the backend. */
  display_progress?: number;
}
export interface TaskUpdate { task: SharedTask; events: PipelineEvent[]; dropped_event_count: number }
export interface StartReceipt { accepted: boolean; task_id: string; run_id: string | null; status: TaskStatus; revision: number }
/** Local desktop-only evidence; never part of a task/report/MCP payload. */
export interface MapperConnectionView {
  name: string;
  source: string | null;
  timestampMs: number | null;
  thumbnail: number[] | null;
}
export interface MapperConnectionHint {
  taskId: string;
  runId: string;
  kind: 'initialization' | 'gap';
  views: [MapperConnectionView, MapperConnectionView];
}
export interface McpSettings { enabled: boolean; port: number; inputRoots: string[] }
export interface McpConnection { settings: McpSettings; listening: boolean; address: string | null; defaultInputRoot?: string | null; error: string | null }
export const taskIsActive = (task: Pick<SharedTask, 'status'>) => ['starting', 'running', 'cancelling'].includes(task.status);
export const reviewBlocksContinuation = (review?: TaskReview | null) => Boolean(review?.pending || review?.closed);
/** Both the project row and the detail view must respect a review stop. */
export const taskCanContinue = (task: Pick<SharedTask, 'status' | 'project_deleted' | 'review'>) =>
  !task.project_deleted && !reviewBlocksContinuation(task.review)
  && ['failed', 'cancelled', 'interrupted', 'waiting'].includes(task.status);

/** Notifications carry one run. A full snapshot can arrive after that event,
 * at the same or an older task revision, and supply the missing history. */
function mergeRuns(previous: SharedTask | undefined, incoming: SharedTask) {
  const known = previous?.runs;
  const batch = incoming.runs;
  if (!known?.length) return batch;
  if (!batch?.length || !previous) return known;
  const newer = incoming.revision > previous.revision;
  if (!newer && previous.run_id !== incoming.run_id) return known;
  // The common progress update replaces only the tail. Don't rebuild an
  // index of every historical run for each live progress notification.
  if (batch.length === 1 && newer && batch[0].run_id === incoming.run_id) {
    const current = batch[0];
    const tail = known.at(-1)!;
    if (tail.run_id === current.run_id) return [...known.slice(0, -1), { ...tail, ...current }];
    if (previous.run_id !== incoming.run_id && !known.some(run => run.run_id === current.run_id)) {
      const last = tail.run_id === previous.run_id
        ? { ...tail, error: tail.error ?? previous.error, status: taskIsActive(previous) ? null : previous.status }
        : tail;
      return [...known.slice(0, -1), last, current];
    }
  }
  const byId = new Map(known.map(run => [run.run_id, run]));
  let changed = false;
  for (const run of batch) {
    const old = byId.get(run.run_id);
    if (!old) {
      byId.set(run.run_id, run);
      changed = true;
      continue;
    }
    if (newer) {
      byId.set(run.run_id, { ...old, ...run });
      changed = true;
      continue;
    }
    // Only fill blanks. An older snapshot must never replace the current
    // run's status, observations or attribution with a previous value.
    const additions = Object.entries(run).filter(([key, value]) => value != null && old[key as keyof typeof old] == null);
    if (additions.length) {
      byId.set(run.run_id, { ...old, ...Object.fromEntries(additions) });
      changed = true;
    }
  }
  if (!changed) return known;
  const currentId = newer ? incoming.run_id : previous.run_id;
  return [...byId.values()].sort((a, b) => Number(a.run_id === currentId) - Number(b.run_id === currentId)
    || (a.started_at ?? '').localeCompare(b.started_at ?? ''));
}

/** Revisions are monotonic across executions; a delayed snapshot cannot undo a newer event. */
export function mergeTask(tasks: Record<string, SharedTask>, incoming: SharedTask): Record<string, SharedTask> {
  return mergeTaskSnapshot(tasks, [incoming]);
}

/** Apply a snapshot in order, copying the task index at most once. */
export function mergeTaskSnapshot(tasks: Record<string, SharedTask>, snapshot: readonly SharedTask[]) {
  let result = tasks;
  for (const incoming of snapshot) {
    const previous = result[incoming.task_id];
    const merged = mergeRecord(previous, incoming);
    if (merged === previous) continue;
    if (result === tasks) result = { ...tasks };
    result[incoming.task_id] = merged;
  }
  return result;
}

function mergeRecord(previous: SharedTask | undefined, incoming: SharedTask): SharedTask {
  const sameRun = previous != null && previous.run_id === incoming.run_id;
  if (sameRun && previous.operation && incoming.operation && previous.operation.id === incoming.operation.id
    && (previous.operation.sourceId ?? null) !== (incoming.operation.sourceId ?? null)) return previous;
  const history = mergeActivityEvents(sameRun ? previous.recent_events : [], incoming.recent_events ?? [],
    { taskId: incoming.task_id, runId: incoming.run_id, allowUnbound: true });
  const runs = mergeRuns(previous, incoming);
  if (previous && previous.revision >= incoming.revision) {
    // An old snapshot may fill a history gap, but cannot rewind status or
    // contribute events from an obsolete execution.
    const review = sameRun && previous.revision === incoming.revision && previous.review === undefined ? incoming.review : previous?.review;
    return sameRun && (history !== previous.recent_events || runs !== previous.runs || review !== previous.review)
      ? { ...previous, runs, review, recent_events: history } : previous;
  }
  const observed = retainOperationProgress(sameRun ? { ...previous, taskId: previous.task_id, runId: previous.run_id, value: previous.progress } : null,
    { ...incoming, taskId: incoming.task_id, runId: incoming.run_id, value: incoming.progress });
  const task = {
    ...incoming, runs,
    // Progress-only deltas may omit review. Only an explicit update or a new run clears it.
    review: sameRun && incoming.review === undefined ? previous.review : incoming.review,
    current: observed.current ?? null, total: observed.total ?? null, unit: observed.unit ?? null, progress: observed.value,
    display_progress: nextOverallPercent(sameRun ? previous.display_progress ?? previous.estimated_progress ?? 0 : 0,
      incoming.estimated_progress, incoming.status === 'completed'),
    recent_events: history,
    dropped_event_count: incoming.dropped_event_count ?? (sameRun ? previous.dropped_event_count : 0),
  };
  return task;
}
