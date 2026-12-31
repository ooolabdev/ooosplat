import { useEffect, useRef, type RefObject } from 'react';

/** Measures the first frame in which the corresponding controls are usable.
 * No paths, project IDs, titles or hardware identifiers go into these marks. */
export function useHistoryMilestones(
  pane: RefObject<HTMLElement | null>, rows: boolean, ready: boolean,
  selectableGpu: boolean, probeFinished: boolean,
) {
  // Later readiness changes must not postpone an earlier milestone's frame.
  useFrameMark(pane, 'interactive', true);
  useFrameMark(pane, 'first-history', rows, '.project-row[data-project-id], .project-row[data-preview-project]');
  useFrameMark(pane, 'history-ready', ready);
  useFrameMark(pane, 'gpu-available', selectableGpu);
  useFrameMark(pane, 'gpu-probe-finished', probeFinished);
}

function useFrameMark(pane: RefObject<HTMLElement | null>, name: string, ready: boolean, selector?: string) {
  const seen = useRef(false);
  useEffect(() => {
    if (!ready || seen.current || typeof requestAnimationFrame !== 'function' || !performance.mark) return;
    let frame = requestAnimationFrame(() => {
      frame = requestAnimationFrame(() => {
        const list = pane.current;
        if (!list?.isConnected || (selector && !list.querySelector(selector))) return;
        seen.current = true;
        performance.mark('ooosplat:' + name);
      });
    });
    return () => cancelAnimationFrame(frame);
  }, [pane, name, ready, selector]);
}
