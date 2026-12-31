import type { ProjectVersions } from '../lib/desktopControl';
import { engineOrigin, type EngineOrigin } from './engineProject';
import type { TimelineStep } from './stepTimeline';

export interface TrainingSource {
  origin?: EngineOrigin;
  instantgs: boolean;
  expectedArtifactId: string | null;
  continuation?: 'extract' | 'sfm';
}

type Rail = 'start' | 'through' | 'arm' | 'end';
export interface TrainingNode {
  rail?: Rail;
  preview?: string;
  source?: TrainingSource;
  previousSfm?: TimelineStep['record'];
  previousTraining?: TimelineStep['record'];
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
  const activeStages = new Set(versions?.results.filter(r => r.status === 'adopted').map(r => r.stage));
  // Walk recorded dependencies, not row order: a later unrelated branch is
  // never the recipe for a continuation from this particular snapshot.
  const children = new Map<string, NonNullable<TimelineStep['record']>>();
  for (const {record} of steps) {
    if (record?.status !== 'completed' || !record.artifactId || record.projectId !== versions?.projectId) continue;
    const artifact = results.get(record.artifactId);
    if (!artifact || artifact.operationId !== record.operationId || !['candidate', 'adopted', 'superseded'].includes(artifact.status)) continue;
    const parent = record.fromArtifact ?? artifact.dependencies?.[0];
    if (parent && ['sfm','map','training','train'].includes(artifact.stage)) children.set(parent,record);
  }
  const upstreamRows = new Map<string, number>();
  const branches: [number, number][] = [];
  const seen = new Set<number>();
  let reconstruction = -1;
  for (const [index, step] of steps.entries()) {
    const item = step.record;
    if (!item?.operationId && step.stage === 'reconstructing') reconstruction = index;
    if (!item) continue;
    const artifact = item.artifactId && results.get(item.artifactId);
    const parent = item.fromArtifact ?? (artifact && artifact.dependencies?.[0]);
    const upstream = parent ? upstreamRows.get(parent) ?? -1 : reconstruction;
    const sfm = step.stage === 'sfm' || step.stage === 'map';
    if (step.stage === 'training' || index === original || sfm) {
      const base = steps[upstream];
      if (base && base.record?.projectId === item.projectId &&
        (sfm ? base.stage === 'extract' : ['sfm', 'map', 'reconstructing'].includes(base.stage))) {
        if ((item.manualGeneration || item.retraining) && seen.has(upstream)) branches.push([upstream, index]);
        seen.add(upstream);
      }
    }
    if ((sfm || step.stage === 'extract') && item.artifactId && item.projectId === versions?.projectId)
      upstreamRows.set(item.artifactId, index);
    if (versions && artifact && item.projectId === versions.projectId && (step.stage === artifact.stage
        || (step.stage === 'sfm' && artifact.stage === 'map'))
        && artifact.reusable !== false && !(artifact.status === 'candidate' && activeStages.has(artifact.stage))) {
      const origin = engineOrigin(artifact, item);
      if (origin) {
        nodes[index].source = { origin, instantgs: true, expectedArtifactId: active ?? null,
          continuation: origin.reconstructedBy ? 'sfm' : 'extract' };
        const sfm = origin.reconstructedBy ? item : children.get(artifact.id);
        nodes[index].previousSfm = sfm;
        nodes[index].previousTraining = sfm?.artifactId ? children.get(sfm.artifactId) : undefined;
      }
    }
    if (step.stage !== 'training' && index !== original) continue;
    const id = index === original ? 'original' : item.artifactId;
    if (!versions || !id || step.status !== 'completed' || item.projectId !== versions.projectId
      || (index !== original && (!artifact || artifact.operationId !== item.operationId))) continue;
    const current = active ? active === id : index === original;
    if (current || models.has(id)) nodes[index].preview = current ? 'current' : id;
    if (!current || step.stage === 'exporting') continue;
    const upstreamRecord = steps[upstream]?.record;
    if (parent && upstreamRecord) {
      const upstreamResult = results.get(parent);
      const origin = upstreamResult && engineOrigin(upstreamResult, upstreamRecord);
      if (origin?.reconstructedBy) nodes[index].source = { origin, instantgs: true, expectedArtifactId: active ?? null };
    } else if (!parent && versions.canRetrainOriginal) {
      nodes[index].source = { instantgs: !!versions.originalInstantgs, expectedArtifactId: active ?? null };
    }
  }
  // Each fork starts on the actual upstream row. Merge overlapping spans
  // into a single green rail without linking unrelated adjacent branches.
  const changes = new Int32Array(nodes.length);
  const arms = new Set<number>();
  for (const [start, end] of branches) {
    changes[start]++;
    changes[end]--;
    arms.add(start);
    arms.add(end);
  }
  let open = 0;
  for (const [i, change] of changes.entries()) {
    const incoming = open;
    open += change;
    if (!incoming && !open) continue;
    nodes[i].rail = !incoming ? 'start' : !open ? 'end' : arms.has(i) ? 'arm' : 'through';
  }
  return nodes;
}
