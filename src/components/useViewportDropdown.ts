import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from "react";

/** Position a menu outside the scaled, scrolling task editor. Widths are
 * expressed in UI pixels before applying the editor's scale. */
export function viewportDropdownPlacement(
  anchor: Pick<DOMRect, "left" | "top" | "bottom" | "width">,
  viewport: { width: number; height: number },
  scale = 1,
  minimumWidth = 0,
): CSSProperties {
  const zoom = Number.isFinite(scale) && scale > 0 ? scale : 1;
  const inset = 8;
  const gap = 4 * zoom;
  const width = Math.max(0, Math.min(Math.max(anchor.width, minimumWidth * zoom), viewport.width - 2 * inset));
  const left = Math.max(inset, Math.min(anchor.left, viewport.width - inset - width));
  const below = viewport.height - inset - anchor.bottom - gap;
  const above = anchor.top - inset - gap;
  const opensAbove = below < 120 * zoom && above > below;
  return {
    left, width: width / zoom,
    ...(opensAbove ? { bottom: viewport.height - anchor.top + gap } : { top: anchor.bottom + gap }),
    maxHeight: Math.max(0, Math.min(280, (opensAbove ? above : below) / zoom)),
    transform: `scale(${zoom})`, transformOrigin: opensAbove ? "bottom left" : "top left",
  };
}

/** Shared positioning and dismissal for the hardware and material selectors.
 * The caller owns the selected value and keyboard navigation. */
export function useViewportDropdown(expanded: boolean, dismiss: () => void, minimumWidth = 0) {
  const trigger = useRef<HTMLButtonElement>(null);
  const popup = useRef<HTMLDivElement>(null);
  const [placement, setPlacement] = useState<CSSProperties>();

  useLayoutEffect(() => {
    if (!expanded) return;
    const measure = () => {
      if (!trigger.current) return;
      const frame = trigger.current.closest(".interface-frame");
      const scale = frame ? Number.parseFloat(getComputedStyle(frame).getPropertyValue("--ui-scale")) : 1;
      const anchor = trigger.current.getBoundingClientRect();
      const pane = trigger.current.closest(".control-pane")?.getBoundingClientRect();
      if (anchor.height > 0 && (anchor.bottom <= Math.max(0, pane?.top ?? 0) || anchor.top >= Math.min(window.innerHeight, pane?.bottom ?? window.innerHeight))) {
        dismiss();
        return;
      }
      setPlacement(viewportDropdownPlacement(anchor, { width: window.innerWidth, height: window.innerHeight }, scale, minimumWidth));
    };
    const scroll = (event: Event) => {
      if (!(event.target instanceof Node) || !popup.current?.contains(event.target)) measure();
    };
    measure();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    if (trigger.current) observer?.observe(trigger.current);
    const frame = trigger.current?.closest(".interface-frame");
    if (frame) observer?.observe(frame);
    window.addEventListener("resize", measure);
    window.addEventListener("scroll", scroll, { capture: true, passive: true });
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", measure);
      window.removeEventListener("scroll", scroll, true);
    };
  }, [expanded, dismiss, minimumWidth]);

  useEffect(() => {
    if (!expanded) return;
    const outside = (event: PointerEvent) => {
      if (event.target instanceof Node && !trigger.current?.contains(event.target) && !popup.current?.contains(event.target)) dismiss();
    };
    const hidden = () => { if (document.hidden) dismiss(); };
    document.addEventListener("pointerdown", outside, true);
    window.addEventListener("blur", dismiss);
    document.addEventListener("visibilitychange", hidden);
    return () => {
      document.removeEventListener("pointerdown", outside, true);
      window.removeEventListener("blur", dismiss);
      document.removeEventListener("visibilitychange", hidden);
    };
  }, [expanded, dismiss]);

  return { trigger, popup, placement };
}
