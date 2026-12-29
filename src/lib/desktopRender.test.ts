import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { SPLAT_RANGE_CHUNK_BYTES as CHUNK } from "../components/GaussianViewer/SplatRangeSource";
import { createDesktopRender, type DesktopView, type RenderOutput } from "./desktopRender";
import * as backend from "./modelExportBackend";

vi.mock("./modelExportBackend", () => ({
  prepareModelExport: vi.fn(), startModelEncoding: vi.fn(), completeModelExport: vi.fn(),
  readModelExportChunk: vi.fn(), writeModelExportChunk: vi.fn(), cancelModelExport: vi.fn(),
}));

class Renderer {
  static instances: Renderer[] = [];
  constructor() { Renderer.instances.push(this); }
  postMessage = vi.fn();
  terminate = vi.fn();
  onmessage?: (event: { data: RenderOutput }) => void;
  emit(data: RenderOutput) { this.onmessage?.({ data }); }
}
const exportId = "reserved";
const info = { exportId, fileSize: CHUNK + 7, splatCount: 123, shBands: 3 };
const view: DesktopView = { eye: [3, -2, 1], target: [0, 0, 0], up: [0, 1, 0], width: 400, height: 300, fov: 51 };
const tick = () => new Promise<void>(resolve => setTimeout(resolve, 0));
const first = { type: "read" as const, exportId, offset: 0, length: CHUNK };
beforeEach(() => {
  vi.resetAllMocks();
  Renderer.instances = [];
  vi.stubGlobal("Worker", Renderer);
  vi.mocked(backend.prepareModelExport).mockResolvedValue(info);
  vi.mocked(backend.readModelExportChunk).mockImplementation(async (_id, _file, _offset, length) => new ArrayBuffer(length));
  vi.mocked(backend.writeModelExportChunk).mockImplementation(async (_id, offset, data) => offset + data.length);
  vi.mocked(backend.startModelEncoding).mockResolvedValue("render.png");
  vi.mocked(backend.cancelModelExport).mockResolvedValue(undefined);
});
afterEach(() => vi.unstubAllGlobals());

it("streams only the edited view and sends the requested camera to an isolated renderer", async () => {
  const progress = vi.fn();
  const operation = createDesktopRender(exportId, view, progress);
  const job = operation.export();
  await tick();
  const worker = Renderer.instances[0];
  expect(worker.postMessage).toHaveBeenCalledExactlyOnceWith({ type: "start", info, view });
  worker.emit({ ...first, exportId: "stale" });
  expect(backend.readModelExportChunk).not.toHaveBeenCalled();
  worker.emit(first);
  await tick();
  worker.emit({ ...first, offset: CHUNK, length: 7 });
  await tick();
  expect(vi.mocked(backend.readModelExportChunk).mock.calls).toEqual([
    [exportId, "source", 0, CHUNK], [exportId, "source", CHUNK, 7],
  ]);
  expect(backend.startModelEncoding).not.toHaveBeenCalled();
  worker.emit({ type: "done", exportId, png: new ArrayBuffer(CHUNK + 5) });
  await job;
  expect(worker.terminate).toHaveBeenCalledOnce();
  expect(backend.startModelEncoding).toHaveBeenCalledExactlyOnceWith(exportId, "png");
  expect(vi.mocked(backend.writeModelExportChunk).mock.calls.map(([id, pos, bytes]) => [id, pos, bytes.byteLength]))
    .toEqual([[exportId, 0, CHUNK], [exportId, CHUNK, 5]]);
  for (const [, , bytes] of vi.mocked(backend.writeModelExportChunk).mock.calls) {
    expect(bytes.buffer.byteLength).toBe(bytes.byteLength);
  }
  expect(backend.completeModelExport).toHaveBeenCalledExactlyOnceWith(exportId, null);
  expect(backend.cancelModelExport).not.toHaveBeenCalled();
  expect(progress.mock.calls.map(([event]) => event.phase)).toEqual(["encoding", "validating"]);
});

it("terminates before native cancellation and ignores a delayed PLY chunk", async () => {
  let deliver!: (bytes: ArrayBuffer) => void;
  vi.mocked(backend.readModelExportChunk).mockReturnValue(new Promise(resolve => { deliver = resolve; }));
  const op = createDesktopRender(exportId, view, vi.fn());
  const done = expect(op.export()).rejects.toMatchObject({ name: "AbortError" });
  await tick();
  const worker = Renderer.instances[0];
  worker.emit(first);
  await op.cancel();
  await done;
  deliver(new ArrayBuffer(CHUNK));
  await tick();
  worker.emit({ type: "done", exportId, png: new ArrayBuffer(1) });
  expect(worker.postMessage).toHaveBeenCalledOnce();
  expect(worker.terminate.mock.invocationCallOrder[0]).toBeLessThan(vi.mocked(backend.cancelModelExport).mock.invocationCallOrder[0]);
  expect(backend.cancelModelExport).toHaveBeenCalledExactlyOnceWith(exportId);
  expect(backend.startModelEncoding).not.toHaveBeenCalled();
  expect(backend.completeModelExport).not.toHaveBeenCalled();
});

it.each(["range", "read", "write", "render"])("does not publish after a failed %s", async failure => {
  if (failure === "read") vi.mocked(backend.readModelExportChunk).mockResolvedValue(new ArrayBuffer(2));
  if (failure === "write") vi.mocked(backend.writeModelExportChunk).mockResolvedValue(1);
  const operation = createDesktopRender(exportId, view, vi.fn());
  const done = expect(operation.export()).rejects.toThrow();
  await tick();
  const worker = Renderer.instances[0];
  if (failure === "render") worker.emit({ type: "error", exportId, message: "Device unavailable" });
  else worker.emit({ ...first, offset: failure === "range" ? 1 : 0 });
  if (failure === "write") {
    await tick();
    worker.emit({ type: "done", exportId, png: new ArrayBuffer(2) });
  }
  await done;
  expect(worker.terminate).toHaveBeenCalledOnce();
  expect(backend.cancelModelExport).toHaveBeenCalledOnce();
  expect(backend.completeModelExport).not.toHaveBeenCalled();
});
