import type { PipelineEvent } from '../types/pipeline';
import type { StepBoundary } from '../types/tasks';
import { isProgressEvent, stagePercent } from '../lib/progressState';
import type { ExecutionRecord } from './executionHistory';
import { taskStages } from './taskPresentation';

export interface TimelineStep {
  key: string;
  stage: string;
  record?: ExecutionRecord;
  status: ExecutionRecord['status'] | 'pending';
  startedAt?: string | null;
  endedAt?: string | null;
  sequence?: number;
  until?: number;
  progress?: number;
  parameters?: StepBoundary['parameters'];
  terminal?: boolean;
  repeated?: boolean;
  frameRole?: 'preparation' | 'initial' | 'supplemental';
  observations?: ReturnType<typeof stepObservations>;
}

const phases: readonly string[] = taskStages.map(([stage]) => stage);
const aliases: Record<string, string> = {
  planningFrames: 'probingVideo',
  validatingReconstruction: 'reconstructing',
};

export function phase(stage?: string | null): string | null {
  return stage == null ? null : (phases.includes(stage) ? stage : Object.hasOwn(aliases, stage) ? aliases[stage] : null);
}

/** Log/heartbeat updates and cached terminal percentages aren't executions. */
export function observedBoundaries(events: PipelineEvent[]) {
  const starts: StepBoundary[] = [];
  for (const event of events) {
    if (!isProgressEvent(event) || !phase(event.stage)) continue;
    const last = starts.at(-1);
    const percent = stagePercent(event);
    if (event.kind !== 'stage' || (percent ?? 0) >= 99.999) {
      const attempt = event.operation?.attempt;
      if (last?.stage === event.stage && percent != null &&
        (event.stage !== 'trainingSplats' || !attempt || !last.attempt || attempt === last.attempt)) {
        last.stage_progress = percent;
      }
      continue;
    }
    const engine = event.stage !== 'trainingSplats' || !event.substage || event.substage === 'training';
    const attempt = engine && event.operation?.attempt ? event.operation.attempt : undefined;
    if (last?.stage === event.stage && !(attempt && last.attempt && attempt > last.attempt)) {
      // The first actual process may already be a retry. Its preparation
      // owns the start, just as in TaskRun::observe_step.
      last.attempt ??= attempt;
      if (percent != null) last.stage_progress = percent;
      continue;
    }
    starts.push({ stage: event.stage, sequence: event.sequence, timestamp: event.timestamp, attempt,
      stage_progress: percent ?? undefined });
  }
  return starts;
}

type Start = Pick<StepBoundary, 'stage'> & Partial<StepBoundary>;

function runSteps(record: ExecutionRecord, events: PipelineEvent[], currentStage?: string | null, imported = false) {
  const saved = record.boundaries;
  const observed = saved?.length ? saved : observedBoundaries(events);
  const earliest = phase(observed[0]?.stage);
  const current = phase(currentStage) ?? phase(record.stage);
  const legacy = record.eventStages ?? [];
  const entries: Start[] = [];
  // Pre-timeline builds retained the distinct stages but only a tail of the journal.
  // Prefix the missing part without collapsing repeated starts from that tail.
  if (!saved?.length && legacy.length) {
    for (const stage of legacy) {
      if (earliest && earliest === phase(stage)) break;
      entries.push({ stage });
    }
  }
  entries.push(...observed);
  if (!observed.length && !legacy.length && !record.hasActivity &&
    ['generation', 'reshoot'].includes(record.kind) && (current || record.status === 'completed')) {
    // Older full projects only reported the final stage. Never apply this
    // compatibility layout to a continuation or a standalone operation.
    const end = record.status === 'completed' ? phases.length : phases.indexOf(current!) + 1;
    entries.push(...phases.slice(0, end).map(stage => ({ stage })));
  }
  if (current && (!entries.length || record.status !== 'completed') && current !== phase(entries.at(-1)?.stage) &&
      !events.some(e => phase(e.stage) === current && e.kind === 'stage' && (e.stageProgress ?? 0) >= 99.999)) {
    entries.push({ stage: current });
  }
  const starts: Start[] = [];
  for (const start of entries) {
    let stage = phase(start.stage);
    if (!stage) continue;
    if (imported && ['extractingFeatures', 'matching', 'reconstructing'].includes(stage)) stage = 'imported';
    const last = starts.at(-1);
    // Analysis + frame planning, and mapping + validation, each occupy one
    // 0.9.2 node. Persisted starts already distinguish new attempts: never
    // collapse another visit to the same step, even if no counter was saved.
    if (last?.stage === stage && start.stage !== stage) continue;
    starts.push({ ...start, stage });
  }
  if (record.reviewStage === 'masks') starts.push({ stage: 'masks' });
  if (!starts.length) starts.push({ stage: 'generation' });
  const occurrence = new Map<string, number>();
  let reconstructed = false;
  const steps = starts.map((entry, index): TimelineStep => {
    const { stage, sequence, timestamp } = entry;
    const count = occurrence.get(stage) ?? 0;
    occurrence.set(stage, count + 1);
    const terminal = index === starts.length - 1;
    // Only a higher Brush attempt in the same run proves the previous
    // training was superseded by a retry. A second run can be a normal rerun.
    const next = starts[index + 1];
    const retried = stage === 'trainingSplats' && next?.stage === stage &&
      entry.attempt != null && next.attempt != null && next.attempt > entry.attempt;
    // The shared PrepareInputs event precedes the first video probe. It is
    // preparation, not a second FFmpeg extraction. Bridge runs after SfM.
    const frameRole = stage !== 'extractingFrames' ? undefined
      : reconstructed ? 'supplemental'
      : index === 0 && !entry.attempt && starts[index + 1]?.stage === 'probingVideo' ? 'preparation'
      : 'initial';
    if (stage === 'reconstructing') reconstructed = true;
    return {
      key: `${record.key}:${stage}:${count}`, stage, record, terminal, frameRole,
      sequence, until: starts[index + 1]?.sequence, parameters: entry.parameters,
      progress: entry.stage_progress,
      startedAt: timestamp ?? (index === 0 ? record.startedAt : null),
      endedAt: terminal ? record.endedAt : starts[index + 1].timestamp,
      status: terminal ? record.status : retried ? 'interrupted' : 'completed',
    };
  });
  for (const step of steps) step.repeated = occurrence.get(step.stage)! > 1;
  return steps;
}

export interface TimelineInput {
  /** Desktop history is most-recent first, including older runs of this task. */
  records: ExecutionRecord[];
  current?: ExecutionRecord;
  events: PipelineEvent[];
  stage: string | null;
  imported?: boolean;
  previous?: ReadonlyMap<string, StepBoundary[]>;
}

export function timelineSteps({ records, current, events, stage, imported, previous }: TimelineInput): TimelineStep[] {
  const rows = [...records].reverse();
  if (current && !rows.some(row => row.key === current.key)) rows.push(current);
  // A stop remains in the run journal. Once this task has actually passed it,
  // its node is no longer an outstanding decision. A receipt, failed admission
  // or work on another task in the same project is not evidence of a resume.
  const resumed = new Set<string>();
  const advanced = new Set<string>();
  for (let i = rows.length - 1; i >= 0; i--) {
    const row = rows[i];
    if (row.operationId || !row.taskId || !row.runId) continue;
    const task = row.projectId + ':' + row.taskId;
    if (row.status === 'waiting' && advanced.has(task)) resumed.add(row.key);
    if (row.status === 'completed' || row.status === 'waiting' ||
        row.boundaries?.length || row.eventStages?.length) advanced.add(task);
  }
  return rows.flatMap(record => {
    if (record.operationId) {
      const step: TimelineStep = {
        key: record.key, stage: record.kind, record, status: record.status,
        startedAt: record.startedAt, endedAt: record.endedAt, terminal: true, progress: record.progress ?? undefined,
      };
      // One operation, two real boundaries. Older receipts have no publication
      // timestamp, so keep their measured duration on the single training row.
      const boundary = record.publicationStartedAt;
      if (record.manualGeneration && record.kind === 'training' && boundary) return [
        { ...step, status: 'completed' as const, terminal: false, endedAt: boundary, progress: 100 },
        { ...step, key: `${step.key}:publish`, stage: 'exporting', startedAt: boundary, progress: undefined },
      ];
      return [step];
    }
    const selected = record.key === current?.key;
    const saved = previous?.get(record.key);
    const steps = runSteps(saved?.length ? { ...record, boundaries: saved } : record,
      selected ? events : [], selected ? stage : undefined, imported);
    if (resumed.has(record.key) && steps.length) steps[steps.length - 1].status = 'completed';
    if (selected && record.status !== 'completed') {
      const last = steps.at(-1)?.stage;
      const index = last === 'masks' ? 1 : last === 'imported' ? 4 : phases.indexOf(last ?? '');
      if (index < 0) {
        if (!['created', 'starting', 'running'].includes(record.status ?? '')) return steps;
        steps.pop();
      }
      for (const next of phases.slice(index + 1)) {
        if (imported && ['matching', 'reconstructing'].includes(next)) continue;
        steps.push({ key: `pending:${next}`, stage: imported && next === 'extractingFeatures' ? 'imported' : next,
          status: 'pending' });
      }
    }
    return steps;
  });
}

export function stepEvents(step: TimelineStep, events: PipelineEvent[]): PipelineEvent[] {
  const record = step.record;
  if (!record || record.operationId || (step.repeated && step.sequence == null)) return [];
  return events.filter(event =>
    (!event.taskId || !record.taskId || event.taskId === record.taskId) &&
    (!event.runId || !record.runId || event.runId === record.runId) &&
    (step.sequence == null || event.sequence >= step.sequence) &&
    (step.until == null || event.sequence < step.until) &&
    (phase(event.stage) === step.stage
      || (step.stage === 'imported' && ['extractingFeatures', 'matching', 'reconstructing'].includes(phase(event.stage) ?? ''))
      || (step.stage === 'masks' && event.unit === 'maskedFramePairs')));
}

/** Facts shared by the open step and its log must come from the same range. */
export function stepObservations(events: PipelineEvent[]) {
  const sources = new Set<string>();
  let iterations: number | null = null;
  let splats: number | null = null;
  let trainingSteps: number | null = null;
  let runtime: PipelineEvent['runtime'];
  let acceleration: PipelineEvent['acceleration'] = null;
  for (const event of events) {
    if (event.operation?.sourceId) sources.add(event.operation.sourceId);
    acceleration = event.acceleration ?? acceleration;
    if (event.stage !== 'trainingSplats') continue;
    if (event.unit === 'iterations' || event.unit === 'steps') {
      iterations = event.current ?? iterations;
      trainingSteps = event.total ?? trainingSteps;
    }
    if (event.runtime?.training) runtime = event.runtime;
    const training = event.runtime?.training;
    trainingSteps = training?.total ?? trainingSteps;
    if (training?.iteration != null) iterations = training.iteration;
    if (training?.splatCount != null) splats = training.splatCount;
  }
  return { sources, iterations, splats, trainingSteps, runtime, acceleration };
}
