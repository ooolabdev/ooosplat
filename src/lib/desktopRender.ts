import { ownedBinaryChunk } from "./binaryChunk";
import * as backend from "./modelExportBackend";
import type { ModelProgress, PreparedModelExport } from "./modelExportTypes";
import { SPLAT_RANGE_CHUNK_BYTES as CHUNK } from "../components/GaussianViewer/SplatRangeSource";

export interface DesktopView {
  eye: [number, number, number];
  target: [number, number, number];
  up: [number, number, number];
  fov: number;
  width: number;
  height: number;
}

export type RenderInput =
  | { type: "start"; info: PreparedModelExport; view: DesktopView }
  | { type: "chunk"; exportId: string; offset: number; bytes: ArrayBuffer };

export type RenderOutput = { exportId: string } & (
  | { type: "read"; offset: number; length: number }
  | { type: "done"; png: ArrayBuffer }
  | { type: "error"; message: string }
);

/** Only an existing desktop reservation can render. The Worker never sees
 * filesystem paths, Tauri IPC, or a reference to the user's preview. */
export function createDesktopRender(exportId: string, view: DesktopView, progress: (event: ModelProgress) => void) {
  const abort = new AbortController();
  let started = false, finished = false;
  let worker: Worker | undefined;
  let cleanup: Promise<void> | undefined;
  const cancel = () => {
    if (finished) return Promise.resolve();
    worker?.terminate();
    worker = undefined;
    abort.abort();
    return cleanup ??= backend.cancelModelExport(exportId);
  };
  const render = (info: PreparedModelExport) => new Promise<ArrayBuffer>((resolve, reject) => {
    const current = worker = new Worker(new URL("./desktopRender.worker.ts", import.meta.url), { type: "module" });
    let offset = 0, pending = false;
    abort.signal.addEventListener("abort", () => reject(abort.signal.reason), { once: true });
    current.onerror = event => reject(new Error(event.message || "Desktop renderer failed"));
    current.onmessageerror = () => reject(new Error("Invalid renderer message"));
    current.onmessage = (event: MessageEvent<RenderOutput>) => {
      const message = event.data;
      if (worker !== current || message.exportId !== exportId) return;
      if (message.type === "error") {
        reject(new Error(message.message));
      } else if (message.type === "read") {
        const length = Math.min(CHUNK, info.fileSize - offset);
        if (pending || message.offset !== offset || message.length !== length || length <= 0) {
          reject(new Error("Invalid edited PLY range"));
          return;
        }
        pending = true;
        void backend.readModelExportChunk(exportId, "source", offset, length).then(result => {
          if (worker !== current) return;
          const bytes = ownedBinaryChunk(result).buffer;
          if (bytes.byteLength !== length) throw new Error("Truncated edited PLY range");
          current.postMessage({ type: "chunk", exportId, offset, bytes } satisfies RenderInput, [bytes]);
          offset += length;
          pending = false;
        }).catch(reject);
      } else if (message.type === "done") {
        if (pending || offset === 0 || !(message.png instanceof ArrayBuffer) || !message.png.byteLength) {
          reject(new Error("Incomplete render"));
          return;
        }
        resolve(message.png);
      }
    };
    current.postMessage({ type: "start", info, view } satisfies RenderInput);
  });

  return {
    cancel,
    confirmAdjustment: () => false,
    async export() {
      if (started) throw new Error("Render already started");
      started = true;
      try {
        abort.signal.throwIfAborted();
        const info = await backend.prepareModelExport(exportId);
        abort.signal.throwIfAborted();
        if (info.exportId !== exportId || !Number.isSafeInteger(info.fileSize) || info.fileSize < 1 ||
          !Number.isSafeInteger(info.splatCount) || info.splatCount < 1) throw new Error("Invalid edited PLY");
        progress({ exportId, phase: "encoding", progress: null });
        const png = await render(info);
        worker?.terminate();
        worker = undefined;
        abort.signal.throwIfAborted();
        await backend.startModelEncoding(exportId, "png");
        for (let offset = 0; offset < png.byteLength; offset += CHUNK) {
          abort.signal.throwIfAborted();
          const length = Math.min(CHUNK, png.byteLength - offset);
          const chunk = new Uint8Array(png.slice(offset, offset + length));
          const written = await backend.writeModelExportChunk(exportId, offset, chunk);
          if (written !== offset + length) throw new Error("Incomplete PNG write");
        }
        abort.signal.throwIfAborted();
        progress({ exportId, phase: "validating", progress: null });
        // Native publication validates PNG bytes, dimensions and the saved source.
        await backend.completeModelExport(exportId, null);
        finished = true;
      } catch (error) {
        await cancel();
        throw error;
      }
    },
  };
}
