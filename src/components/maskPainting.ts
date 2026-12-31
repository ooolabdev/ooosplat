import type { LensProjection } from '../lib/maskProjection';
import type { MaskPoint, MaskStroke, MaskTarget } from '../types/inputs';

// Retain just one byte per mask pixel, not a decoded full-colour bitmap.
// The red preview is composited separately: the base image never changes.
export type MaskPixels = { width: number; height: number; selected: Uint8Array; empty: boolean; eyes?: [Uint8Array, Uint8Array] };
export function readMask(bitmap: ImageBitmap, foreground: boolean, paired = false): MaskPixels {
  const { width, height } = bitmap;
  const layer = document.createElement('canvas');
  layer.width = width;
  layer.height = height;
  const ctx = layer.getContext('2d', { willReadFrequently: true })!;
  ctx.drawImage(bitmap, 0, 0);
  const { data } = ctx.getImageData(0, 0, width, height);
  const selected = new Uint8Array(width * height);
  const eyes: MaskPixels['eyes'] = paired ? [new Uint8Array(selected.length), new Uint8Array(selected.length)] : undefined;
  let empty = true;
  for (let i = 0; i < selected.length; i++) {
    const j = i * 4;
    const main = data[j + (paired ? 2 : 0)];
    selected[i] = foreground ? 255 - main : main;
    if (eyes) {
      eyes[0][i] = foreground ? 255 - data[j] : data[j];
      eyes[1][i] = foreground ? 255 - data[j+1] : data[j+1];
    }
    if (selected[i]) empty = false;
  }
  return { width, height, selected, empty, eyes };
}

// Same centre, radius and step rules as the native mask recipe. Split
// polylines at the ERP seam before painting, just as they will be saved.
function paint(data: Uint8Array, w: number, h: number, stroke: Omit<MaskStroke, 'frame'>) {
  const radius = Math.max(.5, stroke.radius * Math.min(w, h) / 10000);
  const span = Math.floor(radius);
  const fill = stroke.keep ? 255 : 0;
  let last: MaskPoint | undefined;
  for (const p of stroke.points) {
    const x = p[0] * (w - 1) / 10000, y = p[1] * (h - 1) / 10000;
    const [a, b] = last ?? [x, y];
    const steps = Math.max(1, Math.ceil(Math.hypot(x - a, y - b) / Math.max(radius, 1) * 2));
    for (let i = 1; i <= steps; i++) {
      const cx = Math.round(a + (x - a) * i / steps), cy = Math.round(b + (y - b) * i / steps);
      for (let row = Math.max(cy - span, 0); row <= Math.min(cy + span, h - 1); row++) {
        const dx = Math.floor(Math.sqrt(radius * radius - (row - cy) ** 2));
        data.fill(fill, row * w + Math.max(cx - dx, 0), row * w + Math.min(cx + dx + 1, w));
      }
    }
    last = [x, y];
  }
}

// Irrespective of the source resolution, a locked layer can only remove
// pixels. Apply it after the editable strokes, never bake it into those edits.
export function alignValidity(other: MaskPixels, width: number, height: number) {
  if (other.width === width && other.height === height) return other.selected;
  const out = new Uint8Array(width * height);
  for (let y = 0; y < height; y++) {
    const row = Math.floor((y + .5) * other.height / height) * other.width;
    for (let x = 0; x < width; x++) {
      out[y * width + x] = other.selected[row + Math.floor((x + .5) * other.width / width)];
    }
  }
  return out;
}

/** Make an immutable validity plane for the other AI layer. Its local
 * strokes must not be painted onto the active layer or the raw cache. */
export function layerValidity(mask: MaskPixels, remove: boolean, strokes: MaskStroke[], frame: number): MaskPixels {
  const lines = strokes.filter(line => line.frame === frame);
  if (!remove && !lines.length) return mask;
  function render(raw: Uint8Array) {
    const values = remove ? raw.map(n => 255 - n) : raw.slice();
    for (const line of lines) paint(values, mask.width, mask.height, line);
    return values;
  }
  return { ...mask, selected: render(mask.selected),
    eyes: mask.eyes && [render(mask.eyes[0]), render(mask.eyes[1])] };
}

export class RedOverlay {
  private readonly keep: Uint8Array;
  private readonly rear?: Uint8Array;
  private readonly locked?: Uint8Array;
  private readonly lockedRear?: Uint8Array;
  private readonly lookup?: Int32Array;
  private readonly tint: ImageData;
  private readonly context: CanvasRenderingContext2D;
  private readonly mask: MaskPixels;

  constructor(canvas: HTMLCanvasElement, mask: MaskPixels, remove: boolean,
              projection: LensProjection | undefined, strokes: MaskStroke[], locked?: MaskPixels) {
    this.mask = mask;
    const { width, height } = canvas;
    this.context = canvas.getContext('2d')!;
    this.lookup = projection?.raster(width, height, mask.width, mask.height);
    const copy = (plane: Uint8Array) => remove ? plane.map(n => 255 - n) : plane.slice();
    const eyes = projection && mask.eyes;
    this.keep = copy(eyes?.[0] ?? mask.selected);
    this.rear = eyes && copy(eyes[1]);
    const paired = projection && locked?.eyes;
    this.locked = locked && alignValidity(paired ? { ...locked, selected: paired[0] } : locked, mask.width, mask.height);
    if (locked && paired) {
      this.lockedRear = alignValidity({ ...locked, selected: paired[1] }, mask.width, mask.height);
    }
    this.tint = this.context.createImageData(width, height);
    const data = this.tint.data;
    for (let i = 0; i < data.length; i += 4) {
      data[i] = 240;
      data[i+1] = 45;
      data[i+2] = 56;
    }
    for (const stroke of strokes) this.stroke(stroke);
    this.show();
  }

  stroke(s: Omit<MaskStroke, 'frame'>) {
    paint(this.keep, this.mask.width, this.mask.height, s);
    if (this.rear) paint(this.rear, this.mask.width, this.mask.height, s);
  }

  show() {
    const data = this.tint.data;
    for (let i = 0, j = 3; j < data.length; i++, j += 4) {
      const x = i % this.tint.width;
      const src = this.lookup ? this.lookup[i] :
        this.mask.width === this.tint.width && this.mask.height === this.tint.height ? i :
        Math.floor((Math.floor(i / this.tint.width) + .5) * this.mask.height / this.tint.height) * this.mask.width
        + Math.floor((x + .5) * this.mask.width / this.tint.width);
      const right = x >= this.tint.width / 2;
      const keep = this.rear && right ? this.rear : this.keep;
      const limit = this.lockedRear && right ? this.lockedRear : this.locked;
      data[j] = src < 0 ? 0 : Math.round((255 - Math.min(keep[src], limit?.[src] ?? 255)) * .56);
    }
    this.context.putImageData(this.tint, 0, 0);
  }

  ratio() {
    let kept = 0;
    for (let i = 0; i < this.keep.length; i++) if (this.keep[i] >= 128 && (this.locked?.[i] ?? 255) >= 128) kept++;
    return kept / this.keep.length;
  }
}

export function guides(canvas: HTMLCanvasElement, target: MaskTarget, lens?: LensProjection,
                       draft?: [MaskPoint, MaskPoint], retainOverlay = false) {
  const w = canvas.width, h = canvas.height;
  const ctx = canvas.getContext('2d')!;
  if (!retainOverlay) ctx.clearRect(0, 0, w, h);
  const toView = (p: MaskPoint) => lens?.handle(p) ?? p;
  ctx.strokeStyle = 'white';
  ctx.lineWidth = Math.max(2, w / 560);
  if (draft || target.bounds) {
    const [x,y,u,v] = target.bounds ?? [0,0,0,0];
    const [[a,b],[c,d]] = draft ?? [toView([x,y]), toView([u,v])];
    ctx.strokeRect(a*w/10000,b*h/10000,(c-a)*w/10000,(d-b)*h/10000);
  }
  if (!draft) for (const p of [...target.positive, ...target.negative]) {
    const [u,v] = toView(p);
    ctx.fillStyle = target.positive.includes(p) ? '#235cff' : '#192030';
    ctx.beginPath();
    ctx.arc(u*w/10000,v*h/10000,Math.max(5,w/135),0,2*Math.PI);
    ctx.fill();
    ctx.stroke();
  }
}

// A rectangle in a fisheye view need not have its angular extrema at its
// corners. Sample its interior too. A single prompt cannot span the ERP seam.
export function selectionBox(from: MaskPoint, to: MaskPoint, lens?: LensProjection): MaskTarget['bounds'] {
  const [x, y] = from, [u, v] = to;
  if (!lens) return [Math.min(x,u), Math.min(y,v), Math.max(x,u), Math.max(y,v)];
  if ((x < 5000) !== (u < 5000)) return null;
  let left = 10000, top = 10000, right = 0, bottom = 0;
  for (let j = 0; j <= 16; j++) {
    for (let i = 0; i <= 16; i++) {
      const point = lens.point([x + (u - x) * i / 16, y + (v - y) * j / 16]);
      if (!point) continue;
      left = Math.min(left, point[0]); right = Math.max(right, point[0]);
      top = Math.min(top, point[1]); bottom = Math.max(bottom, point[1]);
    }
  }
  return right > left && bottom > top && right - left < 5000 ? [left, top, right, bottom] : null;
}
