import type { ProjectVersions } from '../lib/desktopControl';
import { engineOrigin, type EngineOrigin } from './engineProject';
import type { TimelineStep } from './stepTimeline';

export interface TrainingSource {
  origin?: EngineOrigin;
  instantgs: boolean;
  expectedArtifactId: string | null;
}

type Rail = 'start' | 'through' | 'arm' | 'end';
export interface TrainingNode {
  rail?: Rail;
  preview?: string;
  source?: TrainingSource;
}

/** Bind buttons to the published model, not the latest attempt. An interrupted
 * retry keeps both the old preview and the retry action on its original row. */
export function trainingHistory(steps: TimelineStep[], versions?: ProjectVersions) {
  const nodes: TrainingNode[] = steps.map(() => ({}));
  const models = new Set(versions?.previewHistoryArtifactIds ?? []);
  const active = versions?.activeModel;
  // The run committing a model can contain only the publication stage.
  // Follow its own task backwards across pauses, never an adjacent command,
  // another task or a failed retry. The project versions gate every action.
  const belongs = (step: TimelineStep) => step.record && !step.record.operationId &&
    step.record.projectId === versions?.projectId;
  let committed = -1;
  let original = -1;
  for (let i = steps.length - 1; i >= 0; i--) {
    const step = steps[i];
    if (!belongs(step) || step.status !== 'completed') continue;
    if (committed < 0 && step.record?.status === 'completed') committed = i;
    if (committed >= 0 && step.record?.taskId === steps[committed].record?.taskId &&
        step.stage === 'trainingSplats') {
      original = i;
      break;
    }
  }
  // Some older journals retained the publish event but not the training log.
  // Do not invent a training attempt or attach the result to unrelated work.
  if (original < 0 && steps[committed]?.stage === 'exporting') original = committed;
  const results = new Map(versions?.results.map(item => [item.id, item]));
  let first = steps.length;
  let last = -1;
  let reconstruction = -1;
  for (const [index, step] of steps.entries()) {
    const item = step.record;
    if (!item?.operationId && step.stage === 'reconstructing') reconstruction = index;
    if (!item || (step.stage !== 'training' && index !== original)) continue;
    const artifact = item.artifactId && results.get(item.artifactId);
    const id = index === original ? 'original' : item.artifactId;
    const parent = item.fromArtifact ?? (artifact && artifact.dependencies?.[0]);
    const upstream = parent ? steps.findIndex(s => s.record?.artifactId === parent && ['sfm', 'map'].includes(s.stage))
      : reconstruction;
    if ((item.manualGeneration || item.retraining) && upstream >= 0 && upstream < index
      && item.projectId === steps[upstream].record?.projectId
      && steps.slice(upstream + 1, index).some(s => ['trainingSplats', 'training'].includes(s.stage))) {
      first = Math.min(first, upstream);
      last = index;
      nodes[index].rail = 'arm';
    }
    if (!versions || !id || step.status !== 'completed' || item.projectId !== versions.projectId
      || (index !== original && (!artifact || artifact.operationId !== item.operationId))) continue;
    const current = active ? active === id : index === original;
    if (current || models.has(id)) nodes[index].preview = current ? 'current' : id;
    if (!current || item.agentCreated || step.stage === 'exporting') continue;
    const upstreamRecord = steps[upstream]?.record;
    if (parent && upstreamRecord) {
      const upstreamResult = results.get(parent);
      const origin = upstreamResult && engineOrigin(upstreamResult, upstreamRecord);
      if (origin?.reconstructedBy) nodes[index].source = { origin, instantgs: true, expectedArtifactId: active ?? null };
    } else if (!parent && versions.canRetrainOriginal) {
      nodes[index].source = { instantgs: !!versions.originalInstantgs, expectedArtifactId: active ?? null };
    }
  }
  if (last > first) {
    nodes[first].rail = 'start';
    nodes[last].rail = 'end';
    for (let i = first + 1; i < last; i++) nodes[i].rail ??= 'through';
  }
  return nodes;
}
