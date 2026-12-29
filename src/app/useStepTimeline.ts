import { useEffect, useMemo, useState } from 'react';
import { readSharedTaskLogs } from '../lib/backend';
import { eventLogLines } from '../lib/taskLogDisplay';
import { useI18n } from '../i18n';
import type { ProjectHistoryProps } from '../components/TaskHistory';
import type { PipelineEvent } from '../types/pipeline';
import type { StepBoundary } from '../types/tasks';
import type { ExecutionRecord } from './executionHistory';
import { observedBoundaries, stepEvents, stepObservations, timelineSteps } from './stepTimeline';
import { useTaskActivityLog } from './useTaskActivityLog';

const noEvents: PipelineEvent[] = [];

// The legacy registry has only a journal, not the list of steps. Read those
// runs serially, once per selection. Keep just their compact boundaries.
function useLegacyBoundaries(history?: ProjectHistoryProps) {
  const [previous, setPrevious] = useState<Map<string, StepBoundary[]>>(new Map());
  const request = JSON.stringify((history?.records ?? []).flatMap(item =>
    item.hasActivity && item.taskId && item.runId && item.runId !== history?.currentRun
      ? [[item.key, item.taskId, item.runId]] : []));
  useEffect(() => {
    let disposed = false;
    async function load() {
      for (const [key, taskId, runId] of JSON.parse(request) as string[][]) {
        try {
          const page = await readSharedTaskLogs(taskId, runId);
          if (disposed) return;
          const steps = observedBoundaries((page.activity_events ?? [])
            .filter(event => event.runId === runId && (!event.taskId || event.taskId === taskId)));
          setPrevious(old => new Map(old).set(key, steps));
        } catch {
          if (disposed) return;
          // A missing old journal doesn't affect the active task's log.
        }
      }
    }
    void load();
    return () => { disposed = true; };
  }, [request]);
  return previous;
}

export function useStepTimeline(history: ProjectHistoryProps | undefined, current: ExecutionRecord | undefined,
  events: PipelineEvent[] = noEvents, stage: string | null, imported = false) {
  const { locale } = useI18n();
  const previous = useLegacyBoundaries(history);
  const steps = useMemo(() => timelineSteps({ records: history?.records ?? [], current, events, stage, imported, previous }),
    [history?.records, current, events, stage, imported, previous]);
  const [opened, setOpened] = useState<string | null>(null);
  const selected = steps.find(step => step.key === opened);
  const historical = selected?.record && !selected.record.operationId && selected.record.key !== current?.key
    ? selected.record : null;
  const older = useTaskActivityLog(historical?.taskId, historical?.runId, false, noEvents, locale);
  const source = historical ? older.events : events;
  const range = useMemo(() => selected ? stepEvents(selected, source) : noEvents, [selected, source]);
  const focused = useMemo(() => selected ? { ...selected, observations: stepObservations(range) } : undefined,
    [selected, range]);
  const scopedLogs = useMemo(() => selected ? eventLogLines(range, locale, selected.key) : null, [selected, range, locale]);
  return { steps, selected: focused, setOpened, scopedLogs, unavailable: historical ? older.unavailable : undefined };
}
