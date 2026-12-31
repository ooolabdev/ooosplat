// @vitest-environment jsdom
import { act, useEffect, useImperativeHandle, type ReactElement, type Ref } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { translate } from "../../i18n";
import { useMcpExportActivity } from "../../lib/mcpExportExecutor";
import { IDENTITY_TRANSFORM, useGaussianTransformStore } from "../../stores/gaussianTransformStore";
import { GaussianViewer } from "./GaussianViewer";

const backend = vi.hoisted(() => ({
  onGaussianHtmlExportProgress: vi.fn(async () => () => {}),
  readGaussianCullingMask: vi.fn(), saveGaussianTransform: vi.fn(),
  beginGaussianEditSave: vi.fn(), commitGaussianEditSave: vi.fn(),
  beginGaussianHtmlExport: vi.fn(), beginGaussianVideoExport: vi.fn(),
}));
vi.mock("../../lib/backend", () => backend);
vi.mock("@playcanvas/react", () => ({ Application: MockApplication, Entity: () => null }));
vi.mock("@playcanvas/react/components", () => ({ Camera: () => null, GSplat: () => null }));
vi.mock("@playcanvas/react/hooks", () => ({ useApp: vi.fn(), useSplat: vi.fn() }));

const scene = {
  alignView: vi.fn(), locateView: vi.fn(), focusCanvas: vi.fn(() => true), replay: vi.fn(),
  isMouseLookActive: vi.fn(() => false), finishGizmo: vi.fn(), saveView: vi.fn(() => true),
};

// Substitute only the GPU boundary. The viewer, its controls, store and save queue run normally.
function MockApplication({ children }: { children: ReactElement<{
  ref: Ref<typeof scene>; gizmoMode: string; interactionBlocked: boolean; assetUrl: string;
  onStatus: (status: object) => void;
}> }) {
  const { ref, gizmoMode, interactionBlocked, assetUrl, onStatus } = children.props;
  useImperativeHandle(ref, () => scene, []);
  useEffect(() => { onStatus({ phase: "ready", progress: 1, renderer: "test", error: null }); }, [onStatus]);
  return <canvas data-gizmo={gizmoMode} data-blocked={interactionBlocked} data-asset={assetUrl} />;
}

const state = useGaussianTransformStore.getState;
const historicalId = "4df2efe7-62ea-4446-9aca-4d451624e234";
const load = (historyArtifactId?: string) => state().load({
  projectId: "project", historyArtifactId, modelPath: "model.ply", assetPath: "model.ply",
  assetUrl: "asset://localhost/" + (historyArtifactId ?? "current") + ".ply", format: "ply",
  fileSize: 120, splatCount: 8, transform: IDENTITY_TRANSFORM,
  editing: { crop: null, revision: 0, sourceSplatCount: 8, deletedCount: 0 },
  editMaskAssetPath: null, editMaskAssetUrl: historyArtifactId ? "asset://localhost/current.bin" : null,
  referenceView: { imageName: "first", position: [0, 0, 1], forward: [0, 0, -1], up: [0, 1, 0], fov: 60, projectionOffset: [0, 0], projectionScaleX: 1 },
});

describe("historical Gaussian preview", () => {
  let host: HTMLDivElement;
  let root: Root;
  const onExit = vi.fn();
  const onDisposed = vi.fn();
  const render = async (readOnly = false) => act(async () => {
    root.render(<GaussianViewer previewSessionId={7} displayName="Project" readOnly={readOnly}
      onExit={onExit} onDisposed={onDisposed} pipelineRunning={false} />);
  });
  const button = (selector: string) => host.querySelector<HTMLButtonElement>(selector)!;
  const click = async (selector: string) => act(async () => button(selector).click());

  beforeEach(() => {
    vi.clearAllMocks();
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    vi.stubGlobal("fetch", vi.fn());
    vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
    localStorage.clear();
    host = document.createElement("div");
    document.body.append(host);
    root = createRoot(host);
  });
  afterEach(async () => {
    await act(async () => root.unmount());
    host.remove();
    vi.restoreAllMocks();
    state().close();
    localStorage.clear();
    vi.unstubAllGlobals();
  });

  it.each(["original", historicalId])("keeps navigation and replay available without editing or saving %s", async id => {
    localStorage.setItem("ooo-splat-roam-speed-v1", "1.8");
    load(id);
    const snapshot = state();
    const undo = vi.spyOn(snapshot, "undo");
    const redo = vi.spyOn(snapshot, "redo");
    const commit = vi.spyOn(snapshot, "commitTransaction");
    await render();
    const label = translate("zh-CN", id === "original" ? "preview.originalReadOnly" : "preview.historyReadOnly");
    expect(host.querySelector(".preview-control-note")?.textContent).toBe(label);
    expect(host.querySelector(".preview-editor-tools, .preview-export-menu, .transform-panel, .save-state")).toBeNull();
    expect(host.textContent).not.toContain(translate("zh-CN", "viewer.adjustHint"));
    expect(host.textContent).not.toContain(translate("zh-CN", "viewer.saveEdits"));
    expect(host.querySelector("canvas")?.dataset).toMatchObject({ gizmo: "off", blocked: "false" });
    expect(host.querySelector("canvas")?.dataset.asset).toContain(id + ".ply");
    expect(useMcpExportActivity.getState()).toMatchObject({ editorProjectId: "project", editorBusy: true });
    expect(fetch).not.toHaveBeenCalled();
    await click(".preview-view-control button:first-child");
    await click(".preview-view-control button:last-child");
    expect(scene.alignView).toHaveBeenCalledWith("side");
    expect(scene.locateView).toHaveBeenCalledOnce();
    const speed = host.querySelector<HTMLInputElement>(".preview-roam-speed input")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(speed, "2.2");
      speed.dispatchEvent(new Event("input", { bubbles: true }));
      speed.dispatchEvent(new KeyboardEvent("keyup", { key: "ArrowUp", bubbles: true }));
      for (const key of ["z", "y", "i", "s", "Delete", "Backspace"]) {
        window.dispatchEvent(new KeyboardEvent("keydown", { key, ctrlKey: key.length === 1 }));
      }
    });
    expect(speed.value).toBe("2.2");
    expect(localStorage.getItem("ooo-splat-roam-speed-v1")).toBe("1.8");
    expect(undo).not.toHaveBeenCalled();
    expect(redo).not.toHaveBeenCalled();
    await click(".preview-mode-toggle button:last-child");
    expect(host.querySelector(".animation-hud")).not.toBeNull();
    expect(host.querySelector(".preview-export-menu, .portrait-capture-guide, .preview-orientation-control")).toBeNull();
    expect(host.textContent).not.toContain(translate("zh-CN", "viewer.animationHint"));
    await click(".preview-header-actions button");
    expect(scene.replay).toHaveBeenCalledOnce();
    await render(true);
    expect(host.querySelector(".preview-control-note")?.textContent).toBe(label);
    await click(".preview-mode-toggle button:first-child");
    await click(".preview-back-icon");
    expect(onExit).toHaveBeenCalledOnce();
    expect(commit).not.toHaveBeenCalled();
    expect(scene.saveView).not.toHaveBeenCalled();
    expect(scene.finishGizmo).not.toHaveBeenCalled();
    expect(state()).toBe(snapshot);
    await act(async () => root.render(null));
    await vi.waitFor(() => expect(onDisposed).toHaveBeenCalledExactlyOnceWith("project", 7));
    expect(useMcpExportActivity.getState().editorProjectId).toBeNull();
    for (const call of Object.values(backend)) expect(call).not.toHaveBeenCalled();
  });

  it("cancels a pending mask and ignores a late result after returning from history", async () => {
    let finish!: (response: Response) => void;
    vi.mocked(fetch).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    load();
    state().load({ ...state().descriptor!, editMaskAssetUrl: "asset://localhost/old.bin" });
    await render();
    const signal = vi.mocked(fetch).mock.calls[0][1]?.signal;
    expect(signal?.aborted).toBe(false);
    await act(async () => load("original"));
    expect(signal?.aborted).toBe(true);
    expect(fetch).toHaveBeenCalledOnce();
    await act(async () => load());
    await act(async () => finish(new Response(new Uint8Array([5]))));
    expect(state().deletedMask).toEqual(new Uint8Array([0]));
    expect(state().saveState).toBe("saved");
    expect(backend.saveGaussianTransform).not.toHaveBeenCalled();
  });

  it("drops the current model's export dialog on version changes and restores editing on reopen", async () => {
    load();
    await render();
    await click(".preview-export-menu > button");
    await click("#preview-export-options button:last-child");
    expect(host.querySelector("#html-export-title")).not.toBeNull();
    await act(async () => load("original"));
    expect(host.querySelector('[role="dialog"], .preview-editor-tools, .preview-export-menu')).toBeNull();
    expect(host.querySelector("canvas")?.dataset.blocked).toBe("false");
    await act(async () => load());
    expect(host.querySelector(".preview-control-note")).toBeNull();
    expect(host.querySelector(".preview-editor-tools")).not.toBeNull();
    expect(button(".preview-export-menu > button").disabled).toBe(false);
    await act(async () => {
      state().beginTransaction();
      state().setTransformLive({ ...IDENTITY_TRANSFORM, scale: 3 });
      state().commitTransaction();
    });
    expect(backend.saveGaussianTransform).toHaveBeenCalledExactlyOnceWith("project", { ...IDENTITY_TRANSFORM, scale: 3 });
    expect(backend.beginGaussianHtmlExport).not.toHaveBeenCalled();
  });
});
