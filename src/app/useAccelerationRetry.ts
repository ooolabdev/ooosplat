import { useEffect, useRef } from "react";

const RETRY_DELAYS = [30_000, 60_000, 120_000, 300_000] as const;

/** Only a transient hardware failure owns a timer. A visibility change never
 * starts a fresh probe by itself, and an in-flight request is shared across
 * effect restarts rather than queued behind another one. */
export function useAccelerationRetry(
  temporary: boolean,
  paused: boolean,
  refresh: (isCurrent: () => boolean) => Promise<void>,
) {
  const attempts = useRef(0);
  const pending = useRef<Promise<void> | null>(null);

  useEffect(() => {
    if (!temporary) {
      attempts.current = 0;
      return;
    }
    if (paused) return;

    let disposed = false;
    let timer: number | null = null;
    const isCurrent = () => !disposed && document.visibilityState === "visible";
    const clearTimer = () => {
      if (timer !== null) window.clearTimeout(timer);
      timer = null;
    };
    const schedule = () => {
      clearTimer();
      if (isCurrent()) timer = window.setTimeout(retry, RETRY_DELAYS[Math.min(attempts.current, RETRY_DELAYS.length - 1)]);
    };
    function retry() {
      timer = null;
      if (!isCurrent()) return;
      if (!pending.current) {
        attempts.current = Math.min(attempts.current + 1, RETRY_DELAYS.length - 1);
        pending.current = Promise.resolve().then(() => refresh(isCurrent));
      }
      const request = pending.current;
      void request.catch(() => undefined).finally(() => {
        if (pending.current === request) pending.current = null;
        if (!disposed) schedule();
      });
    }
    document.addEventListener("visibilitychange", schedule);
    schedule();
    return () => {
      disposed = true;
      clearTimer();
      document.removeEventListener("visibilitychange", schedule);
    };
  }, [temporary, paused, refresh]);
}
