import fs from "node:fs";

// The paired smoke and panorama diagnostic both train SH3. Even when the
// optimizer stores SH in 16 bits, the native checkpoint must contain floats.
const fields = new Set([
  "x", "y", "z", "scale_0", "scale_1", "scale_2", "opacity", "rot_0", "rot_1", "rot_2", "rot_3",
  "f_dc_0", "f_dc_1", "f_dc_2", ...Array.from({ length: 45 }, (_, i) => `f_rest_${i}`),
]);

export function validateBrushTrainingPly(file, maxSplats) {
  if (!file || !fs.lstatSync(file).isFile()) throw new Error("Missing Brush PLY export");
  const fd = fs.openSync(file, "r");
  try {
    const header = Buffer.alloc(16384);
    const text = header.subarray(0, fs.readSync(fd, header)).toString("latin1");
    const marker = /^end_header\r?\n/m.exec(text);
    if (!marker) throw new Error("Missing PLY header");
    const end = marker.index + marker[0].length;
    const [magic, format, element, ...properties] = text.slice(0, marker.index).trimEnd().split(/\r?\n/)
      .filter(line => !line.startsWith("comment "));
    if (magic !== "ply" || format !== "format binary_little_endian 1.0") throw new Error("Unsupported PLY encoding");
    const count = Number(/^element vertex (\d+)$/.exec(element)?.[1]);
    if (!Number.isSafeInteger(count) || count < 1 || count > maxSplats) throw new Error("Invalid Brush PLY splat count");
    const missing = new Set(fields);
    for (const line of properties) {
      const name = /^property float (\w+)$/.exec(line)?.[1];
      if (!missing.delete(name)) throw new Error("Invalid or duplicate Brush PLY attribute");
    }
    if (missing.size) throw new Error("Incomplete SH3 Gaussian schema");
    const bytes = fs.fstatSync(fd).size;
    if (bytes !== end + count * fields.size * 4) throw new Error("PLY payload size mismatch");
    const block = Buffer.allocUnsafe(Math.min(1024 * 1024, bytes - end));
    for (let offset = end; offset < bytes;) {
      const length = fs.readSync(fd, block, 0, Math.min(block.length, bytes - offset), offset);
      if (!length || length % 4) throw new Error("Invalid PLY block");
      for (let i = 0; i < length; i += 4) {
        if (!Number.isFinite(block.readFloatLE(i))) throw new Error("Non-finite Gaussian attribute");
      }
      offset += length;
    }
    return { count, bytes, shDegree: 3 };
  } finally { fs.closeSync(fd); }
}
