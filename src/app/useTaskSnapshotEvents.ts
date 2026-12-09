import { useEffect, useMemo, useState } from 'react';
import { getSharedTask } from '../lib/backend';
import { mergeActivityEvents } from '../lib/taskActivity';
import type { PipelineEvent } from '../types/pipeline';
import type { SharedTask } from '../types/tasks';

const EMPTY_EVENTS: PipelineEvent[] = [];

/** A desktop list contains only historical summary events. Opening a detail
 * hydrates the existing bounded tail, without replacing authoritative live
 * state or letting a late reply from another run become this run's history. */
export function useTaskSnapshotEvents(task: SharedTask) {
  const { task_id: taskId, run_id: runId, recent_events_deferred: deferred } = task;
  const key = `${taskId}:${runId ?? ''}`;
  const [loaded, setLoaded] = useState<{ key: string; events: PipelineEvent[] }>();
  useEffect(() => {
    if (!deferred || !runId) return;
    let disposed = false;
    void getSharedTask(taskId).then(snapshot => {
      if (!disposed && snapshot?.task_id === taskId && snapshot.run_id === runId) {
        setLoaded({ key, events: snapshot.recent_events ?? EMPTY_EVENTS });
      }
    }).catch(() => { /* The independent project/activity log reader remains available. */ });
    return () => { disposed = true; };
  }, [deferred, taskId, runId, key, task.revision]);
  const saved = loaded?.key === key ? loaded.events : EMPTY_EVENTS;
  return useMemo(() => saved.length ? mergeActivityEvents(task.recent_events, saved,
    { taskId, runId, allowUnbound: true }) : task.recent_events,
  [task.recent_events, saved, taskId, runId]);
}
