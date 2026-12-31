import { useCallback, useEffect, useRef, useState } from 'react';
import type { DesktopSnapshot } from '../lib/desktopControl';
import type { DesktopControl } from './useDesktopControl';
import type { EngineReceipt } from './engineProject';

interface EngineRun extends EngineReceipt {
  revision: number;
  draftId?: string;
}

/** A successful extract or SfM receipt is only a stage boundary. A later run in
 * this project, or a historical training result, cannot complete our queue item. */
export function engineRunState(run: EngineRun, snapshot: DesktopSnapshot | null) {
  if (!snapshot || snapshot.agent || snapshot.settling || snapshot.revision !== run.revision) return 'stopped';
  const operations = snapshot.operations.filter(item => item.projectId === run.projectId && item.source === 'gui');
  const first = operations.find(item => item.operationId === run.operationId);
  if (first && ['failed', 'cancelled', 'interrupted'].includes(first.status)) return 'stopped';
  if (snapshot.active) {
    const active = snapshot.operations.find(item => item.operationId === snapshot.active);
    if (active?.source !== 'gui' || snapshot.activeRunId) return 'stopped';
    if (active.projectId === run.projectId) return 'running';
    // The host takes the next stage's lease just before binding its receipt.
    // Wait for the binding before attributing a stop button to this project.
    if (active.status === 'preparing' && !active.projectId
      && (active.kind === 'sfm' || active.kind === 'training')) return 'between';
    return 'stopped';
  }
  if (!first) return 'between';
  const stages = ['extract', 'sfm', 'training'];
  const current = operations.reduce((latest, item) => {
    if (stages.indexOf(item.kind) <= stages.indexOf(first.kind)) return latest;
    const delta = Date.parse(item.startedAt) - Date.parse(latest.startedAt);
    return delta > 0 || (delta === 0 && stages.indexOf(item.kind) > stages.indexOf(latest.kind)) ? item : latest;
  }, first);
  if (['failed', 'cancelled', 'interrupted'].includes(current.status)) return 'stopped';
  if (current.kind === 'training' && current.status === 'completed') return 'completed';
  return 'between';
}

/** Observe the same desktop invalidations as the timeline. Only the short gap
 * between two independent operations needs a trailing reconciliation read. */
export function useEngineRun({ snapshot, syncFailed, refresh }: DesktopControl) {
  const [run, setRun] = useState<EngineRun | null>(null);
  const done = useRef<((success: boolean) => void) | null>(null);
  const track = useCallback((next: EngineRun) => new Promise<boolean>(resolve => {
    done.current = resolve;
    setRun(next);
    void refresh();
  }), [refresh]);
  const state = run && engineRunState(run, syncFailed ? null : snapshot);
  const binding = state === 'between' && !!snapshot?.active;
  useEffect(() => {
    if (!run || state === 'running' || binding) return;
    const finish = (success: boolean) => {
      done.current?.(success);
      done.current = null;
      setRun(null);
    };
    if (state !== 'between') {
      finish(state === 'completed');
      return;
    }
    let disposed = false;
    const timer = window.setTimeout(async () => {
      const fresh = await refresh();
      const next = engineRunState(run, fresh);
      if (!disposed && next !== 'running' && !(next === 'between' && fresh?.active)) finish(next === 'completed');
    }, 3000);
    return () => { disposed = true; window.clearTimeout(timer); };
  }, [run, state, binding, refresh]);
  useEffect(() => () => { done.current = null; }, []);
  return { run, track };
}
