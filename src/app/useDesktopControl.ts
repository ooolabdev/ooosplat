import { useCallback, useEffect, useRef, useState } from 'react';
import { cancelSharedTask } from '../lib/backend';
import {
  cancelDesktopOperation, desktopControlAvailable, getDesktopSnapshot, onDesktopCloseRequested,
  onDesktopControl, setDesktopControl, stopAndExitDesktop, type DesktopSnapshot,
} from '../lib/desktopControl';

type Action = 'change' | 'stop' | 'exit';

export function sameDesktopTarget(a: DesktopSnapshot, b: DesktopSnapshot) {
  return a.revision === b.revision && a.active === b.active && a.activeRunId === b.activeRunId;
}

/** One desktop session owns control, independently of the open project or preview. */
export function useDesktopControl() {
  const enabled = desktopControlAvailable();
  const [snapshot, setSnapshot] = useState<DesktopSnapshot | null>(null);
  const [syncFailed, setSyncFailed] = useState(false);
  const [pending, setPending] = useState<Action | null>(null);
  const [failure, setFailure] = useState<Action | null>(null);
  const [closeRequested, setCloseRequested] = useState(false);
  const [closeTarget, setCloseTarget] = useState<DesktopSnapshot | null>(null);
  const [closeReadFailed, setCloseReadFailed] = useState(false);
  const closing = useRef(false);
  const current = useRef<DesktopSnapshot | null>(null);
  const changing = useRef(false);
  const refreshRef = useRef<() => Promise<DesktopSnapshot | null>>(async () => null);
  const refresh = useCallback(() => refreshRef.current(), []);
  const refreshCloseTarget = useCallback(async () => {
    setCloseTarget(null);
    setCloseReadFailed(false);
    const next = await refresh();
    if (closing.current) { setCloseTarget(next); setCloseReadFailed(!next); }
  }, [refresh]);

  useEffect(() => {
    if (!enabled) return;
    let disposed = false;
    let reading: Promise<DesktopSnapshot | null> | null = null;
    let dirty = false;
    let revision = -1;
    const unlisten: (() => void)[] = [];
    const retries = new Set<number>();

    // The revision changes on handover, not on progress. Serialize snapshot reads
    // and keep one trailing read if an invalidation arrives during the request.
    const read = async () => {
      do {
        dirty = false;
        try {
          const next = await getDesktopSnapshot();
          if (disposed) return null;
          if (next.revision >= revision) {
            revision = next.revision;
            const previous = current.current;
            if (previous?.active && previous.active === next.active && !next.activeRunId) {
              const last = previous.operations.find(operation => operation.operationId === next.active)?.progress;
              const index = next.operations.findIndex(operation => operation.operationId === next.active);
              if (last != null && index >= 0 && last > (next.operations[index].progress ?? -1)) {
                const operations = [...next.operations];
                operations[index] = { ...operations[index], progress: last };
                current.current = { ...next, operations };
              } else current.current = next;
            } else current.current = next;
            setSnapshot(current.current);
            setSyncFailed(false);
          }
        } catch {
          if (disposed) return null;
          current.current = null;
          setSyncFailed(true);
        }
      } while (dirty && !disposed);
      reading = null;
      return current.current;
    };
    const request = () => {
      if (disposed) return Promise.resolve(null);
      if (reading) dirty = true;
      return reading ??= read();
    };
    refreshRef.current = request;
    const invalidate = () => { void request(); };
    const subscribe = async (listen: () => Promise<() => void>, refreshAfter = false) => {
      try {
        const release = await listen();
        if (disposed) release();
        else unlisten.push(release);
      } catch {
        if (disposed) return;
        // A temporary event-channel failure must not permanently disable
        // native exit prompts. Focus and polling also recover missed updates.
        const timer = window.setTimeout(() => {
          retries.delete(timer);
          if (!disposed) void subscribe(listen, refreshAfter);
        }, 2_000);
        retries.add(timer);
      } finally {
        if (refreshAfter) invalidate();
      }
    };
    void subscribe(() => onDesktopControl(invalidate), true);
    void subscribe(() => onDesktopCloseRequested(() => {
      if (disposed || closing.current) return;
      closing.current = true;
      setFailure(null);
      setCloseRequested(true);
      void refreshCloseTarget();
    }));
    const timer = window.setInterval(invalidate, 15_000);
    window.addEventListener('focus', invalidate);
    document.addEventListener('visibilitychange', invalidate);
    return () => {
      disposed = true;
      closing.current = false;
      current.current = null;
      unlisten.forEach(release => release());
      retries.forEach(timer => window.clearTimeout(timer));
      window.clearInterval(timer);
      window.removeEventListener('focus', invalidate);
      document.removeEventListener('visibilitychange', invalidate);
    };
  }, [enabled, refreshCloseTarget]);

  // Async preflights and queue continuations retain the revision from the
  // initiating render. A later switch back to Manual cannot revive them.
  const canStart = useCallback((revision?: number) => {
    const latest = current.current;
    return !enabled || Boolean(latest && latest.ready !== false && latest.revision === revision && !changing.current && !closing.current
      && !latest.agent && !latest.active && !latest.settling);
  }, [enabled]);

  const perform = async (action: Action, target: DesktopSnapshot, command: () => Promise<unknown>) => {
    if (changing.current) return;
    if (!current.current || !sameDesktopTarget(target, current.current)) {
      setFailure(action);
      await refresh();
      return;
    }
    changing.current = true;
    setPending(action);
    setFailure(null);
    let exiting = false;
    try {
      await command();
      exiting = action === 'exit';
    } catch {
      setFailure(action);
    } finally {
      if (!exiting) {
        await refresh();
        changing.current = false;
        setPending(null);
      }
    }
  };

  const change = (target: DesktopSnapshot, agent: boolean, stop = false) => {
    if (target.agent === agent || target.settling || target.ready === false || closing.current) return;
    return perform('change', target, () => setDesktopControl(target, agent, stop));
  };
  const stop = () => {
    if (!snapshot?.active || closing.current) return;
    const { active, activeRunId, revision } = snapshot;
    if (snapshot.operations.some(operation => operation.operationId === active)) {
      return perform('stop', snapshot, () => cancelDesktopOperation(active, revision));
    }
    if (activeRunId) return perform('stop', snapshot, () => cancelSharedTask(active, activeRunId, revision));
  };
  const exit = () => {
    if (closing.current && closeTarget) return perform('exit', closeTarget, () => stopAndExitDesktop(closeTarget));
  };
  const stay = () => { closing.current = false; setCloseTarget(null); setCloseRequested(false); setFailure(null); };
  const closeChanged = closeReadFailed || (!!closeTarget && !!snapshot && !sameDesktopTarget(closeTarget, snapshot));
  // A vetoed close must leave an open editor and its unsaved work intact.
  const editable = !enabled || Boolean(snapshot && snapshot.ready !== false && !syncFailed && !snapshot.agent && !snapshot.settling);
  const writable = editable && !pending && !closeRequested;
  return {
    enabled, snapshot, syncFailed, pending, failure, closeRequested, closeChanged, closeTarget, refreshCloseTarget,
    editable, writable, canStart,
    refresh, change, stop, exit, stay, clearFailure: () => setFailure(null),
  };
}

export type DesktopControl = ReturnType<typeof useDesktopControl>;
