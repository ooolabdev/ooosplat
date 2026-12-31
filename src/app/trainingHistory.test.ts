import { describe, expect, it } from 'vitest';
import type { ExecutionRecord } from './executionHistory';
import { timelineSteps, type TimelineStep } from './stepTimeline';
import { trainingHistory } from './trainingHistory';
import type { ProjectVersions, StepResult } from '../lib/desktopControl';

function step(stage: string, operationId?: string, extra: Partial<ExecutionRecord> = {}): TimelineStep {
  const status = extra.status ?? 'completed';
  const key = operationId ?? stage;
  return { key, stage, status, record: {
    projectId: 'room', key, operationId: operationId ?? null, artifactId: operationId ? key + '-result' : null,
    summary: 'colmap', source: 'gui', kind: stage, taskId: null, runId: null, startedAt: null,
    endedAt: null, error: null, progress: null, status, manualGeneration: !!operationId, ...extra,
  } };
}

function artifact(operationId: string, stage = 'training', dependencies: string[] = []): StepResult {
  return { id: operationId + '-result', operationId, stage, status: 'adopted', dependencies,
    revision: 0, bytes: 1, files: 1, output: 'only-for-display' };
}

const original: ProjectVersions = {
  projectId: 'room', activeModel: null, results: [], canRetrainOriginal: true, originalInstantgs: false,
};

describe('training history', () => {
  it('keeps separate green branches anchored on the specific extract or reconstruction', () => {
    const from = (id: string) => ({ fromArtifact: id + '-result' });
    const chain = [step('extract', 'x'), step('sfm','a', from('x')), step('training','b', from('a')),
      step('sfm', 'c', from('x')), step('training','d', from('c')), step('training','e',from('c'))];
    const versions: ProjectVersions = { ...original, activeModel: 'e-result', results: [
      artifact('x','extract'), artifact('a','sfm'), artifact('c','sfm'), artifact('b'), artifact('d'), artifact('e'),
    ] };
    const nodes = trainingHistory(chain, versions);
    expect(nodes.map(n => n.rail)).toEqual(['start','through','through','arm','through','end']);
    expect(nodes[0].previousSfm?.operationId).toBe('c');
    expect(nodes[1].previousTraining?.operationId).toBe('b');
    expect(nodes[3].previousTraining?.operationId).toBe('e');
    const independent = trainingHistory([...chain.slice(1,3),step('training','f',from('a')), ...chain.slice(3)], versions);
    expect(independent.map(n => n.rail)).toEqual(['start','through','end','start','through','end']);
  });

  it('links a publish-only continuation to its earlier training across two stops', () => {
    function run(runId: string, stage: string, status: ExecutionRecord['status'], taskId = 'same') {
      return { ...step(stage, undefined, { status }).record!, key: taskId + runId, runId, taskId,
        kind: 'resume', boundaries: [{ stage, sequence: 1, timestamp: '2026-12-31T00:00:00Z' }] };
    }
    const recon = run('a', 'reconstructing', 'waiting');
    const trained = run('b', 'trainingSplats', 'waiting');
    const publish = run('c', 'exporting', 'completed');
    const other = run('d', 'trainingSplats', 'waiting', 'unrelated');
    const history = (records: ExecutionRecord[]) => timelineSteps({ records, events: [], stage: null });
    const stopped = history([trained, recon]);
    expect(stopped.map(s => s.status)).toEqual(['completed', 'waiting']);
    expect(trainingHistory(stopped, original).some(n => n.preview)).toBe(false);
    const published = history([publish, other, trained, recon]);
    expect(published.map(s => s.status)).toEqual(['completed', 'completed', 'waiting', 'completed']);
    expect(trainingHistory(published, original).map(n => n.preview))
      .toEqual([undefined, 'current', undefined, undefined]);
    expect(trainingHistory(published, { ...original, activeModel: 'later', previewHistoryArtifactIds: ['original'] })
      .map(n => n.preview)).toEqual([undefined, 'original', undefined, undefined]);
    expect(trained.status).toBe('waiting');
  });

  it('uses the verified publication for legacy missing training history only', () => {
    const published = step('exporting', undefined, { taskId: 'old' });
    expect(trainingHistory([step('trainingSplats', undefined, { taskId: 'other' }), published], original))
      .toEqual([{}, { preview: 'current' }]);
    expect(trainingHistory([step('exporting', undefined, { status: 'failed' })], original)).toEqual([{}]);
  });

  it('separates publication time and errors only when the host witnessed the boundary', () => {
    const startedAt = '2026-01-02T03:04:05Z';
    const boundary = '2026-01-02T03:04:35Z';
    const endedAt = '2026-01-02T03:04:37Z';
    const record = step('training', 'one', { startedAt, endedAt, status: 'failed', error: 'disk' }).record!;
    const steps = (extra: Partial<ExecutionRecord>) => timelineSteps({
      records: [{ ...record, ...extra }], stage: null, events: [],
    });
    expect(steps({})).toHaveLength(1);
    expect(steps({ manualGeneration: false, publicationStartedAt: boundary })).toHaveLength(1);
    expect(steps({ publicationStartedAt: boundary })).toMatchObject([
      { stage: 'training', terminal: false, status: 'completed', startedAt, endedAt: boundary },
      { stage: 'exporting', terminal: true, status: 'failed', startedAt: boundary, endedAt },
    ]);
    expect(steps({ publicationStartedAt: boundary, status: 'running', endedAt: null, progress: 99 })[1].progress)
      .toBeUndefined();
  });

  it('only offers the actual published attempt, not internal training retries', () => {
    const steps = [step('reconstructing'), step('trainingSplats'), step('trainingSplats'), step('exporting')];
    expect(trainingHistory(steps, original)).toEqual([{}, {}, {
      preview: 'current', source: { instantgs: false, expectedArtifactId: null },
    }, {}]);
    expect(trainingHistory(steps, { ...original, canRetrainOriginal: false })[2]).toEqual({ preview: 'current' });
  });

  it('keeps the current model on cancellation and draws the side branch next to the vertical sequence', () => {
    const rows = [step('reconstructing'), step('trainingSplats'), step('exporting'),
      step('training', 'retry', { status: 'cancelled', artifactId: null })];
    const nodes = trainingHistory(rows, original);
    expect(nodes.map(n => n.rail)).toEqual(['start', 'through', 'through', 'end']);
    expect(nodes[1].source).toBeDefined();
    expect(nodes[3].preview).toBeUndefined();
  });

  it('branches a CLI retrain without changing the active model until adoption', () => {
    const rows = [step('reconstructing'), step('trainingSplats'), step('exporting'),
      step('training', 'retry', { retraining: true, manualGeneration: false, source: 'cli', agentCreated: true })];
    const versions = { ...original, results: [{ ...artifact('retry'), status: 'candidate' as const }] };
    const waiting = trainingHistory(rows, versions);
    expect(waiting.map(n => n.rail)).toEqual(['start', 'through', 'through', 'end']);
    expect(waiting.map(n => n.preview)).toEqual([undefined, 'current', undefined, undefined]);
    const adopted = trainingHistory(rows, { ...versions, activeModel: 'retry-result',
      results: [artifact('retry')], previewHistoryArtifactIds: ['original'] });
    expect(adopted.map(n => n.preview)).toEqual([undefined, 'original', undefined, 'current']);
    expect(adopted[3].source?.expectedArtifactId).toBe('retry-result');
  });

  it('follows the reconstruction dependency instead of guessing the most recent camera result', () => {
    const nodes = trainingHistory([
      step('sfm', 'chosen'), step('sfm', 'other'), step('training', 'one', { fromArtifact: 'chosen-result' }),
      step('training', 'two', { fromArtifact: 'chosen-result' }), step('training', 'three', { fromArtifact: 'chosen-result' }),
    ], {
      projectId: 'room', activeModel: 'three-result',
      results: [artifact('chosen', 'sfm'), artifact('other', 'sfm'), artifact('one'), artifact('two'), artifact('three')],
      previewHistoryArtifactIds: ['one-result', 'two-result'],
    });
    expect(nodes.map(n => n.rail)).toEqual(['start', 'through', 'through', 'arm', 'end']);
    expect(nodes.map(n => n.preview)).toEqual([undefined, undefined, 'one-result', 'two-result', 'current']);
    expect(nodes.filter(n => n.source && !n.source.continuation)).toHaveLength(1);
    expect(nodes[0].source?.continuation).toBe('sfm');
    expect(nodes[0].previousTraining?.artifactId).toBe('three-result');
    expect(nodes[1].previousTraining).toBeUndefined();
    expect(nodes[4].source?.origin).toEqual({ projectId: 'room', fromArtifact: 'chosen-result', reconstructedBy: 'colmap' });
  });

  it('isolates receipts and projects but allows a human to reuse an Agent result after handover', () => {
    const rows = [step('trainingSplats'), step('training', 'redo')];
    const versions = { ...original, activeModel: 'redo-result', results: [artifact('redo')], previewHistoryArtifactIds: ['original'] };
    expect(trainingHistory(rows, versions)).toMatchObject([{ preview: 'original' },
      { preview: 'current', source: { expectedArtifactId: 'redo-result' } }]);
    expect(trainingHistory(rows, { ...versions, projectId: 'other' })).toEqual([{}, {}]);
    expect(trainingHistory(rows, { ...versions, results: [] })[1]).toEqual({});
    expect(trainingHistory([step('trainingSplats', undefined, { agentCreated: true })], original))
      .toMatchObject([{ preview: 'current', source: { expectedArtifactId: null } }]);
  });
});
