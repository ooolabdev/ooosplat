import type { MaskPoint } from '../types/inputs';

const edge = 129;
const cells = edge - 1;
const tau = Math.PI * 2;
const fixed = (n: number) => Math.round(10000 * Math.max(0, Math.min(1, n)));

/**
 * A direction, not an equirectangular pixel, is interpolated. This matters at
 * the back seam (u=1/0) and the two poles. The two images are in lens order.
 * No source file, rotation convention or calibration parameters enter the UI.
 */
export class LensProjection {
  private readonly map: Int16Array;
  private lookup?: { width: number; height: number; sourceWidth: number; sourceHeight: number; pixels: Int32Array };

  constructor(bytes: ArrayBuffer) {
    if (bytes.byteLength !== 2 * edge * edge * 3 * 2) throw new Error('lens-map');
    this.map = new Int16Array(bytes);
    if (!this.map.some(Boolean)) throw new Error('lens-map');
  }

  private project(u: number, v: number, out: [number, number]): boolean {
    const lens = u >= .5 ? 1 : 0;
    const x = (u * 2 - lens) * cells, y = v * cells;
    const i = Math.min(cells - 1, Math.floor(x)), j = Math.min(cells - 1, Math.floor(y));
    const left = (lens * edge * edge + j * edge + i) * 3;
    const dx = x - i, dy = y - j;
    let X = 0, Y = 0, Z = 0, coverage = 0;
    const data = this.map;
    for (let k = 0; k < 4; k++) {
      const p = left + (k & 1) * 3 + (k >> 1) * edge * 3;
      if (!(data[p] || data[p+1] || data[p+2])) continue;
      const w = (k & 1 ? dx : 1 - dx) * (k & 2 ? dy : 1 - dy);
      X += data[p] * w;
      Y += data[p+1] * w;
      Z += data[p+2] * w;
      coverage += w;
    }
    if (coverage < .5) return false;
    out[0] = Math.atan2(X, Z) / tau + .5;
    out[1] = Math.atan2(Y, Math.sqrt(X*X + Z*Z)) / Math.PI + .5;
    return true;
  }

  /** All saved points are in the original stabilized ERP, never the preview. */
  point(view: MaskPoint): MaskPoint | null {
    const uv: MaskPoint = [0, 0];
    if (!this.project(view[0] / 10000, view[1] / 10000, uv)) return null;
    return [fixed(uv[0]), fixed(uv[1])];
  }

  // Compute once per view. Subsequent brush strokes and inversions can reuse
  // the pixel indices without evaluating an angle for each pixel again.
  raster(width: number, height: number, sourceWidth: number, sourceHeight: number) {
    const old = this.lookup;
    if (old && old.width === width && old.height === height &&
        old.sourceWidth === sourceWidth && old.sourceHeight === sourceHeight) return old.pixels;
    const pixels = new Int32Array(width * height);
    const uv: MaskPoint = [0, 0];
    for (let y = 0, i = 0; y < height; y++) {
      for (let x = 0; x < width; x++, i++) {
        pixels[i] = this.project((x + .5) / width, (y + .5) / height, uv)
          ? Math.min(sourceHeight - 1, Math.floor(uv[1] * sourceHeight)) * sourceWidth
            + Math.floor(uv[0] * sourceWidth) % sourceWidth
          : -1;
      }
    }
    this.lookup = { width, height, sourceWidth, sourceHeight, pixels };
    return pixels;
  }

  /** Only used for the few point/box handles displayed before recognition. */
  handle(point: MaskPoint): MaskPoint {
    const lon = (point[0] / 10000 - .5) * tau, lat = (point[1] / 10000 - .5) * Math.PI;
    const x = Math.sin(lon) * Math.cos(lat), y = Math.sin(lat), z = Math.cos(lon) * Math.cos(lat);
    let best = -Infinity, index = 0;
    for (let i = 0; i < this.map.length; i += 3) {
      const dot = x * this.map[i] + y * this.map[i + 1] + z * this.map[i + 2];
      if (dot > best) { best = dot; index = i / 3; }
    }
    return [fixed((Math.floor(index / (edge * edge)) + (index % edge) / cells) / 2),
      fixed((Math.floor(index / edge) % edge) / cells)];
  }
}
