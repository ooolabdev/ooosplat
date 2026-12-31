import { describe, expect, it } from 'vitest';
import type { PipelineEvent } from '../types/pipeline';
import type { ExecutionRecord } from './executionHistory';
import { observedBoundaries, stepEvents, stepObservations, timelineSteps } from './stepTimeline';

const timestamp = '2026-12-28T08:00:00Z';
const run = (part: Partial<ExecutionRecord> = {}): ExecutionRecord => ({
  key: 'task:t:r', taskId: 't', runId: 'r', projectId: 'p', operationId: null,
  status: 'completed', stage: 'completed', source: 'gui', kind: 'generation',
  agentCreated: false, summary: 'project', startedAt: timestamp, endedAt: null, error: null, progress: 100, ...part,
});
const event = (sequence: number, stage: string, part: Partial<PipelineEvent> = {}) => ({
  sequence, timestamp, stage, taskId: 't', runId: 'r', kind: 'stage', level: 'info',
  engine: 'system', message: 'event', ...part,
} as PipelineEvent);
const boundary = (sequence: number, stage: string) => ({ sequence, timestamp, stage });
const steps = (current: ExecutionRecord, events: PipelineEvent[] = [], records = [current]) =>
  timelineSteps({ current, stage: current.stage ?? null, events, records });

describe('project step timeline', () => {
  it('separates input preparation from source extraction and extraction after mapping', () => {
    const stages = ['extractingFrames', 'probingVideo', 'extractingFrames', 'reconstructing', 'extractingFrames'];
    const rows = steps(run({ boundaries: stages.map((stage, index) => boundary(index + 1, stage)) }));
    expect(rows.filter(r => r.stage === 'extractingFrames').map(r => r.frameRole))
      .toEqual(['preparation', 'initial', 'supplemental']);
  });

  it('binds training figures to each attempt and leaves an evicted range unknown', () => {
    const rows = steps(run({ boundaries: [1, 4, 8].map(sequence => boundary(sequence, 'trainingSplats')) }));
    const events = [event(5, 'trainingSplats', { unit: 'iterations', current: 1600, total: 12000 }),
      event(9, 'trainingSplats', { unit: 'steps', current: 6400, total: 18000 })];
    const observations = rows.map(row => stepObservations(stepEvents(row, events)));
    expect(observations.map(o => o.iterations)).toEqual([null, 1600, 6400]);
    expect(observations.map(o => o.trainingSteps)).toEqual([null, 12000, 18000]);
  });

  it('merges preparation into the first process, splitting real retries but not engine changes or cache hits', () => {
    const events = [
      event(1, 'probingVideo', { stageProgress: 100 }),
      event(2, 'matching'), event(3, 'matching', { operation: { id: 90, attempt: 2 } }),
      event(4, 'matching', { operation: { id: 91, attempt: 2 } }),
      event(5, 'matching', { operation: { id: 92, attempt: 3 } }),
      event(6, 'reconstructing', { kind: 'progress' }),
      event(7, 'trainingSplats', { substage: 'trainingPreparation', operation: { id: 1, attempt: 3 } }),
      event(8, 'trainingSplats', { substage: 'training', operation: { id: 2, attempt: 1 } }),
      event(9, 'trainingSplats', { substage: 'training', operation: { id: 3, attempt: 2 } }),
    ];
    expect(observedBoundaries(events).map(e => [e.sequence, e.attempt])).toEqual([[2, 2], [5, 3], [7, 1], [9, 2]]);
    expect(steps(run(), events).map(row => row.stage)).toEqual(['matching', 'matching', 'trainingSplats', 'trainingSplats']);
  });

  it('keeps an interrupted Brush attempt separate from a cached endpoint and the successful retry', () => {
    const events = [
      event(1, 'trainingSplats', { operation: { id: 1, attempt: 1 }, stageProgress: 24 }),
      event(2, 'trainingSplats', { operation: { id: 2, attempt: 2 }, stageProgress: 100 }),
      event(3, 'trainingSplats', { operation: { id: 3, attempt: 2 }, stageProgress: 40 }),
      event(4, 'exporting'),
    ];
    const expected = [['interrupted', 24], ['completed', 40]];
    for (const boundaries of [undefined, observedBoundaries(events)]) {
      const training = steps(run({ boundaries }), events).filter(s => s.stage === 'trainingSplats');
      expect(training.map(s => [s.status, s.progress])).toEqual(expected);
    }
    const deliberate = steps(run({ boundaries: [boundary(1, 'trainingSplats'), boundary(6, 'trainingSplats')] }));
    expect(deliberate.map(s => s.status)).toEqual(['completed', 'completed']);
  });

  it('uses sealed step ranges even with a partial log, repeats without counters and interleaved events', () => {
    const record = run({ boundaries: [boundary(1, 'matching'), boundary(6, 'matching'), boundary(10, 'exporting')] });
    const tail = [
      event(3, 'matching'), event(4, 'matching', { runId: 'other' }),
      event(5, 'matching', { taskId: 'other' }), event(6, 'matching'),
      event(7, 'trainingSplats', { kind: 'log' }), event(8, 'matching', { kind: 'log' }),
      event(11, 'matching', { kind: 'heartbeat' }),
    ];
    const rows = steps(record, tail);
    expect(new Set(rows.map(row => row.key)).size).toBe(3);
    expect(rows.map(row => stepEvents(row, tail).map(e => e.sequence))).toEqual([[3], [6, 8], []]);
  });

  it('keeps fully manual runs, agent runs and single commands in chronological order without extra history shells', () => {
    const initial = run({ boundaries: [boundary(1, 'probingVideo'), boundary(2, 'planningFrames'),
      boundary(3, 'reconstructing'), boundary(4, 'validatingReconstruction'), boundary(7, 'trainingSplats')],
      status: 'waiting' });
    const retry = run({ key: 'task:t:r2', runId: 'r2', kind: 'continue', agentCreated: true, source: 'cli',
      boundaries: [boundary(1, 'trainingSplats'), boundary(2, 'exporting')] });
    const extract = run({ operationId: 'o', key: 'operation:o', taskId: null, runId: null, kind: 'extract' });
    const rows = steps(retry, [], [extract, retry, initial]);
    expect(rows.map(row => [row.stage, row.record?.agentCreated])).toEqual([
      ['probingVideo', false], ['reconstructing', false], ['trainingSplats', false],
      ['trainingSplats', true], ['exporting', true], ['extract', false],
    ]);
    expect(rows[2].status).toBe('completed');
    expect(rows[2].record?.status).toBe('waiting');
    expect(rows[3].status).toBe('completed');
    expect(steps(extract).map(row => row.stage)).toEqual(['extract']);
  });

  it('keeps pending nodes out of old runs, never guessing earlier stages of a resume', () => {
    const record = run({ status: 'interrupted', kind: 'resume', stage: 'trainingSplats' });
    const initial = run({ key: 'task:t:old', runId: 'old', status: 'failed', eventStages: ['probingVideo'] });
    const rows = steps(record, [], [record, initial]);
    expect(rows.map(row => [row.stage, row.status])).toEqual([
      ['probingVideo', 'failed'], ['trainingSplats', 'interrupted'], ['exporting', 'pending'],
    ]);
    expect(rows[2].record).toBeUndefined();
  });

  it('does not let a stale live phase create an extra execution after completion', () => {
    const final = steps(run({ stage: 'trainingSplats' }));
    expect(final).toHaveLength(7);
    expect(final.at(-1)).toMatchObject({ stage: 'exporting', status: 'completed' });
    expect(steps(run({ boundaries: [boundary(13, 'matching')], stage: 'trainingSplats' })))
      .toMatchObject([{ stage: 'matching' }]);
  });

  it('uses the original first-seen prefix and recurring journal suffix in old records', () => {
    const record = run({ eventStages: ['probingVideo', 'extractingFeatures', 'matching'] });
    const rows = steps(record, [event(7, 'matching'), event(8, 'extractingFeatures'), event(9, 'matching')]);
    expect(rows.map(row => row.stage)).toEqual(['probingVideo', 'extractingFeatures', 'matching', 'extractingFeatures', 'matching']);
  });

  it('scopes imported reconstructions to their own grouped step', () => {
    const current = run();
    const events = [event(2, 'matching'), event(3, 'validatingReconstruction'), event(4, 'trainingSplats')];
    const rows = timelineSteps({ current, stage: null, events, records: [current], imported: true });
    expect(rows.map(r => r.stage)).toEqual(['imported', 'trainingSplats']);
    expect(stepEvents(rows[0], events).map(e => e.sequence)).toEqual([2, 3]);
  });
});
