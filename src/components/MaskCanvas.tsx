import { useLayoutEffect, useRef, type PointerEvent } from 'react';
import { useI18n } from '../i18n';
import type { LensProjection } from '../lib/maskProjection';
import type { MaskPoint, MaskStroke, MaskTarget } from '../types/inputs';
import { guides, RedOverlay, selectionBox, type MaskPixels } from './maskPainting';

export type Tool = 'point' | 'exclude' | 'box' | 'keep' | 'remove';
type Drag = {
  id: number;
  from: MaskPoint;
  last?: MaskPoint;
  segments: MaskPoint[][];
  samples: number;
  limit: boolean;
};

interface Props {
  frame: number;
  photo: ImageBitmap;
  projection?: LensProjection;
  mask?: MaskPixels;
  locked?: MaskPixels;
  remove: boolean;
  target: MaskTarget;
  strokes: MaskStroke[];
  tool: Tool;
  radius: number;
  enabled: boolean;
  onPrompt: (target: MaskTarget) => void;
  onBrush: (strokes: MaskStroke[]) => void;
  onRatio: (ratio: number) => void;
  onError: (message?: string) => void;
}

function point(event: PointerEvent<HTMLCanvasElement>): MaskPoint {
  const rect = event.currentTarget.getBoundingClientRect();
  const unit = (v: number) => Math.max(0, Math.min(10000, Math.round(v*10000)));
  return [unit((event.clientX-rect.left)/rect.width), unit((event.clientY-rect.top)/rect.height)];
}

export function MaskCanvas({ frame, photo, projection, mask, locked, remove, target, strokes, tool, radius,
    enabled, onPrompt, onBrush, onRatio, onError }: Props) {
  const { t } = useI18n();
  const base = useRef<HTMLCanvasElement>(null);
  const layer = useRef<HTMLCanvasElement>(null);
  const overlay = useRef<RedOverlay | null>(null);
  const drag = useRef<Drag | null>(null);
  const raf = useRef<number | null>(null);
  const drawnBox = useRef<{ frame: number; bounds: MaskTarget['bounds']; corners: [MaskPoint, MaskPoint]; projection?: LensProjection } | null>(null);
  const brush = tool === 'keep' || tool === 'remove';
  const size = { width: photo.width, height: photo.height };
  const mapPoint = (v: MaskPoint) => projection ? projection.point(v) : v;

  function restore() {
    drag.current = null;
    if (!layer.current) return;
    const canvas = layer.current;
    if (!mask) {
      overlay.current = null;
      const drawn = drawnBox.current;
      const fixed = drawn && drawn.frame === frame && drawn.bounds === target.bounds && drawn.projection === projection;
      // Mapping two ERP corners back to a fisheye is not the inverse of a
      // curved selection. Keep the actual rectangle while waiting for SAM.
      const guidesTarget = projection && !fixed ? { ...target, bounds: null } : target;
      if (locked) new RedOverlay(canvas, locked, false, projection, []);
      guides(canvas, guidesTarget, projection, fixed ? drawn.corners : undefined, !!locked);
      return;
    }
    const current = new RedOverlay(canvas, mask, remove, projection, strokes.filter(s => s.frame === frame), locked);
    overlay.current = current;
    onRatio(current.ratio());
  }

  useLayoutEffect(() => {
    base.current!.getContext('2d')!.drawImage(photo, 0, 0);
  }, [photo]);

  useLayoutEffect(() => {
    restore();
    return () => {
      if (raf.current != null) cancelAnimationFrame(raf.current);
      raf.current = null;
      drag.current = null;
      overlay.current = null;
    };
  }, [frame, photo, projection, mask, locked, target, remove, strokes, tool, enabled]);

  function dab(active: Drag, v: MaskPoint) {
    const p = mapPoint(v);
    if (!p) { active.last = undefined; return; }
    const prev = active.last;
    if (prev && Math.hypot(p[0]-prev[0], p[1]-prev[1]) < 8) return;
    if (active.samples >= 32768) { active.limit = true; return; }
    const split = !prev || (!!projection && Math.abs(p[0] - prev[0]) > 5000);
    if (split) active.segments.push([]);
    active.segments.at(-1)!.push(p);
    active.last = p;
    active.samples++;
    overlay.current?.stroke({ keep: tool === 'keep', radius, points: split || !prev ? [p] : [prev,p] });
    if (raf.current == null) raf.current = requestAnimationFrame(() => {
      raf.current = null;
      overlay.current?.show();
    });
  }

  function finish(e: PointerEvent<HTMLCanvasElement>) {
    const active = drag.current;
    if (!enabled || !active || active.id !== e.pointerId) return;
    drag.current = null;
    const v = point(e);
    if (brush) {
      dab(active, v);
      if (active.limit || active.segments.length + strokes.length > 1024) {
        restore();
        return onError(t('ai.invalid'));
      }
      if (active.segments.length) {
        onBrush(active.segments.map(points => ({ frame, keep: tool === 'keep', radius, points })));
        if (tool === 'keep' && locked && active.segments.some(line => line.some(([x,y]) =>
          locked.selected[Math.round(y * (locked.height-1)/10000) * locked.width +
            Math.round(x * (locked.width-1)/10000)] < 128))) onError(t('ai.blocked'));
      }
      return;
    }
    if (tool === 'box') {
      restore();
      const [a,b] = active.from;
      if (Math.abs(a-v[0]) < 10 || Math.abs(b-v[1]) < 10) return;
      const bounds = selectionBox(active.from, v, projection);
      if (!bounds) return onError(t('ai.seam'));
      drawnBox.current = { frame, bounds, corners: [active.from, v], projection };
      onPrompt({ target: null, positive: [], negative: [], bounds, inverted: target.inverted });
      return;
    }
    const p = mapPoint(v);
    if (!p) return onError(t('ai.inLens'));
    if (target.positive.length + target.negative.length >= 64) return onError(t('ai.invalid'));
    if (tool === 'exclude' && !target.positive.length && !target.bounds) return onError(t('ai.selectFirst'));
    const field = tool === 'point' ? 'positive' : 'negative';
    onPrompt({ ...target, target: null, automatic: false, [field]: [...target[field],p] });
  }

  return <>
    <canvas ref={base} {...size} aria-hidden="true" />
    <canvas ref={layer} {...size} aria-label={t('ai.view')} aria-disabled={!enabled}
      className="mask-layer" onPointerDown={e => {
        if (!enabled || !e.isPrimary || e.button !== 0 || drag.current || (brush && !mask)) return;
        const from = point(e);
        if (tool !== 'box' && !mapPoint(from)) return onError(t('ai.inLens'));
        onError();
        e.currentTarget.setPointerCapture(e.pointerId);
        const active: Drag = { id: e.pointerId, from, segments: [], limit: false,
          samples: strokes.reduce((n,s) => n + s.points.length, 0) };
        drag.current = active;
        if (brush) dab(active, from);
      }}
      onPointerMove={e => {
        const active = drag.current;
        if (!active || e.pointerId !== active.id) return;
        if (brush) dab(active, point(e));
        if (tool === 'box') {
          if (mask) overlay.current?.show();
          guides(e.currentTarget, target, projection, [active.from,point(e)], !!mask);
        }
      }}
      onPointerUp={finish} onPointerCancel={restore}
      onLostPointerCapture={() => { if (drag.current) restore(); }}/>
  </>;
}
