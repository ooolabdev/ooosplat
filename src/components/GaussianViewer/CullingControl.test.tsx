// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { LanguageProvider } from "../../i18n";
import { readGaussianCullingMask } from "../../lib/backend";
import { IDENTITY_TRANSFORM, useGaussianTransformStore } from "../../stores/gaussianTransformStore";
import { CullingControl } from "./CullingControl";

vi.mock("../../lib/backend", () => ({ readGaussianCullingMask: vi.fn() }));

const state = useGaussianTransformStore.getState;
let container: HTMLDivElement, root: Root;
const load = (token?: string, maximumThreshold = 5) => {
  state().load({ projectId: "project", modelPath: "raw.ply", assetPath: "preview.ply", assetUrl: "asset://preview", format: "ply", fileSize: 1, splatCount: 8, transform: IDENTITY_TRANSFORM, editing: { crop: null, revision: 0, sourceSplatCount: 8, deletedCount: 0 }, editMaskAssetPath: null, editMaskAssetUrl: null, ...(token ? { culling: { token, defaultThreshold: 2, maximumThreshold } } : {}) });
  if (token) state().setInitialCulling(token, new Uint8Array([3]), new Uint8Array([3]));
};
beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  localStorage.clear(); localStorage.setItem("ooo-splat-language", "en");
  vi.resetAllMocks(); state().close(); load("one");
  container = document.createElement("div"); document.body.append(container); root = createRoot(container);
});
afterEach(async () => { await act(async () => root.unmount()); state().close(); container.remove(); });
async function render(disabled = false) {
  const callbacks = { onError: vi.fn(), onFocusCanvas: vi.fn() };
  await act(async () => root.render(<LanguageProvider><CullingControl disabled={disabled} {...callbacks} /></LanguageProvider>));
  return { ...callbacks, slider: container.querySelector("input")! };
}
async function input(slider: HTMLInputElement, value: number) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(slider, String(value));
    slider.dispatchEvent(new Event("input", { bubbles: true }));
  });
}
it("shows zero-based monotonically increasing strength without changing the saved raw threshold", async () => {
  const { slider } = await render();
  expect(container.textContent).toContain("Floater removal strength");
  expect([slider.min, slider.max, slider.step, slider.value, slider.getAttribute("aria-valuetext")]).toEqual(["0", "4", "1", "3", "3"]);
  expect(container.querySelector("output")?.textContent).toBe("3");
  expect(slider.getAttribute("aria-description")).toContain("may remove real details");
  await act(async () => load()); expect(container.querySelector("input")).toBeNull();
});
it("adds exactly one keyboard-selectable endpoint and restores the previous mask on undo", async () => {
  load("one", 31);
  vi.mocked(readGaussianCullingMask).mockResolvedValue(new Uint8Array([7]));
  const { slider } = await render();
  expect([slider.value, slider.max]).toEqual(["29", "30"]);
  await input(slider, 30);
  expect(readGaussianCullingMask).toHaveBeenCalledExactlyOnceWith("project", "one", 1);
  expect(state().history).toHaveLength(0);
  await act(async () => slider.dispatchEvent(new KeyboardEvent("keyup", { key: "End", bubbles: true })));
  expect(state().editing.cullingThreshold).toBe(1);
  expect(slider.style.getPropertyValue("--geometry-culling-progress")).toBe("100%");
  await act(async () => state().undo());
  expect([slider.value, state().editing.cullingThreshold]).toEqual(["29", 2]);
  expect(state().automaticMask).toEqual(new Uint8Array([3]));
  await act(async () => state().redo());
  expect([slider.value, state().editing.cullingThreshold]).toEqual(["30", 1]);
});
it("offers off and one vote even when the old slider had no selectable range", async () => {
  load("one", 2);
  const { slider } = await render();
  expect([slider.min, slider.max, slider.value]).toEqual(["0", "1", "0"]);
});
it("coalesces rapid drags and commits the final completed mask as one history entry", async () => {
  const resolves: ((mask: Uint8Array) => void)[] = [];
  vi.mocked(readGaussianCullingMask).mockImplementation(() => new Promise(resolve => resolves.push(resolve)));
  const { slider, onFocusCanvas } = await render();
  await input(slider, 2); await input(slider, 0);
  expect(readGaussianCullingMask).toHaveBeenCalledTimes(1);
  await act(async () => slider.dispatchEvent(new MouseEvent("pointerup", { bubbles: true })));
  expect(state().history).toHaveLength(0);
  await act(async () => resolves[0](new Uint8Array([2])));
  expect(readGaussianCullingMask).toHaveBeenLastCalledWith("project", "one", 5);
  expect(state().history).toHaveLength(0);
  await act(async () => resolves[1](new Uint8Array([0])));
  expect(state().history).toHaveLength(1); expect(state().editing.cullingThreshold).toBe(5);
  expect(state().automaticMask).toEqual(new Uint8Array([0])); expect(state().cullingBusyToken).toBeNull();
  expect(onFocusCanvas).toHaveBeenCalledOnce();
});
it("cancels an expired token without making the next project's controls busy", async () => {
  let resolve!: (mask: Uint8Array) => void;
  vi.mocked(readGaussianCullingMask).mockImplementation(() => new Promise(done => { resolve = done; }));
  const { slider } = await render(); await input(slider, 0);
  await act(async () => load("two"));
  await act(async () => resolve(new Uint8Array([0])));
  expect(state().cullingBusyToken).toBeNull(); expect(state().history).toHaveLength(0);
  expect(state().automaticMask).toEqual(new Uint8Array([3]));
  expect(container.querySelector("output")?.textContent).toBe("3");
});
it("clears transient busy state on Escape and failed mask reads", async () => {
  let resolve!: (mask: Uint8Array) => void;
  vi.mocked(readGaussianCullingMask).mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  const { slider, onError } = await render(); await input(slider, 0);
  await act(async () => slider.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })));
  await act(async () => resolve(new Uint8Array([0])));
  expect(state().cullingBusyToken).toBeNull(); expect(state().history).toHaveLength(0);
  vi.mocked(readGaussianCullingMask).mockRejectedValueOnce(new Error("vote cache changed"));
  await input(slider, 1); expect(onError).toHaveBeenCalledOnce();
  expect(state().cullingBusyToken).toBeNull(); expect(state().automaticMask).toEqual(new Uint8Array([3]));
});
