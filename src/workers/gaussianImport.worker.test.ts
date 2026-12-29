import { afterEach, expect, it, vi } from "vitest";
import type { FileSystem } from "@playcanvas/splat-transform";

const input = vi.hoisted(() => ({ pieces: [] as Uint8Array[], close: vi.fn() }));
vi.mock("@playcanvas/splat-transform", () => ({
  ReadStream: class {},
  createChunkDataPool: vi.fn(),
  readFileInfo: async () => ({ gaussian: true, model: "3dgs", numGaussians: 20_000 }),
  readFile: async () => [{ close: input.close }],
  writeSource: async (_options: unknown, fs: FileSystem) => {
    const writer = await fs.createWriter("model.ply");
    for (const part of input.pieces) await writer.write(part);
    await writer.close();
  },
}));

afterEach(() => {
  vi.unstubAllGlobals();
  vi.resetModules();
  input.close.mockClear();
  input.pieces = [];
});

type Request = { type: string; requestId: number; offset: number; bytes: ArrayBuffer; message?: string };

async function convert(reaction?: "wrong-offset" | "cancel") {
  const writes: { offset: number; bytes: Uint8Array }[] = [];
  let finish!: (message: Request) => void;
  const finished = new Promise<Request>(resolve => { finish = resolve; });
  const send = (data: unknown) => self.onmessage!(new MessageEvent("message", { data }));
  vi.stubGlobal("self", {
    postMessage(message: Request, options?: { transfer: ArrayBuffer[] }) {
      if (message.type === "done" || message.type === "error") return finish(message);
      if (message.type !== "write") return;
      const { offset, requestId, bytes } = structuredClone(message, options);
      writes.push({ offset, bytes: new Uint8Array(bytes) });
      if (reaction === "cancel") send({ type: "cancel" });
      const written = offset + bytes.byteLength - (reaction === "wrong-offset" ? 1 : 0);
      send({ type: "writeReply", requestId, written });
    },
  });
  await import("./gaussianImport.worker");
  send({ type: "start", filename: "scene.sog", format: "sog", size: 8, convert: true });
  return { writes, result: await finished };
}

const limit = 1_024_000;

it("splits large PLY writes at the host limit and keeps exact offsets across calls", async () => {
  const backing = new Uint8Array(2 * limit + 15);
  const body = backing.subarray(4, backing.length - 4);
  body[limit - 1] = 13;
  body[limit] = 37;
  body[body.length - 1] = 77;
  input.pieces = [new Uint8Array([1, 2, 3]), new Uint8Array(0), body];
  const { result, writes } = await convert();
  expect(result.type).toBe("done");
  expect(writes.map(({ offset, bytes }) => [offset, bytes.length])).toEqual([
    [0, 3], [3, limit], [3 + limit, limit], [3 + limit * 2, 7],
  ]);
  expect(writes[1].bytes.at(-1)).toBe(13);
  expect(writes[2].bytes[0]).toBe(37);
  expect(writes[3].bytes.at(-1)).toBe(77);
  expect(backing.byteLength).toBe(2 * limit + 15);
  expect(input.close).toHaveBeenCalledOnce();
});

it.each(["wrong-offset", "cancel"] as const)("stops before the next block on %s", async reaction => {
  input.pieces = [new Uint8Array(limit + 1)];
  const { result, writes } = await convert(reaction);
  expect(writes).toHaveLength(1);
  expect(result.type).toBe("error");
  expect(result.message).toBe(reaction === "cancel" ? "cancelled" : "导入转换分块顺序无效");
  expect(input.close).toHaveBeenCalledOnce();
});
