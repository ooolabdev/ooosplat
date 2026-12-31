// @vitest-environment jsdom
import { BoundingBox, PROJECTION_ORTHOGRAPHIC, PROJECTION_PERSPECTIVE, Vec3 } from "playcanvas";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { applyOpeningPreviewView, PreviewViewSession, readPreviewView, savePreviewView } from "./PreviewViewState";
import type { ViewerCameraState } from "./ViewerControls";

const view: ViewerCameraState = {
  target: [1, 2, 3], yaw: 47, pitch: 24, distance: 8,
  horizontalFrameOffset: 0.2, projection: PROJECTION_PERSPECTIVE,
  orthoHeight: 10, orthographicView: null,
};

describe("preview view persistence", () => {
  beforeEach(() => { localStorage.clear(); vi.restoreAllMocks(); });

  it("keeps a historical camera in memory through a retry without reading or replacing the project's camera", () => {
    const current = new PreviewViewSession({ projectId: "project" });
    expect(current.remember(view)).toBe(true);
    const read = vi.spyOn(Storage.prototype, "getItem");
    const write = vi.spyOn(Storage.prototype, "setItem");
    const history = new PreviewViewSession({ projectId: "project", historyArtifactId: "original" });
    expect(history.readSaved()).toBeNull();
    const moved = { ...view, yaw: 120 };
    history.presented = true;
    expect(history.remember(moved)).toBe(false);
    const controls = { initializeReferenceView: vi.fn(), restore: vi.fn() };
    applyOpeningPreviewView(controls, history, null, null, history.readSaved());
    expect(controls.restore).toHaveBeenCalledWith(moved);
    expect(read).not.toHaveBeenCalled();
    expect(write).not.toHaveBeenCalled();
    expect(new PreviewViewSession({ projectId: "project" }).readSaved()).toEqual(view);
  });

  it("restores separate project views including orthographic framing", () => {
    const side = { ...view, projection: PROJECTION_ORTHOGRAPHIC, orthographicView: "side" as const, orthoHeight: 4 };
    expect(savePreviewView("first", view)).toBe(true);
    savePreviewView("second", side);
    expect(readPreviewView("first")).toEqual(view);
    expect(readPreviewView("second")).toEqual(side);
    expect(readPreviewView("unknown")).toBeNull();
  });

  it("ignores malformed, nonfinite, and incompatible saved state without breaking controls", () => {
    for (const value of ["broken", JSON.stringify({ version: 2, state: view }), JSON.stringify({ version: 1, state: { ...view, distance: -1 } })]) {
      localStorage.setItem("ooo-splat-preview-view-v1:first", value);
      expect(readPreviewView("first")).toBeNull();
    }
    expect(savePreviewView("invalid", { ...view, target: [NaN, 2, 3] })).toBe(false);
    expect(readPreviewView("invalid")).toBeNull();
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => { throw new Error("Storage unavailable"); });
    expect(savePreviewView("first", view)).toBe(false);
  });

  it("round-trips reference orientation and projection while preserving old records", () => {
    const located = { ...view, roll: 32, fov: 83, projectionOffset: [0.02, -0.01] as [number, number], projectionScaleX: 1.1 };
    expect(savePreviewView("located", located)).toBe(true);
    expect(readPreviewView("located")).toEqual(located);
    expect(savePreviewView("old", view)).toBe(true);
    expect(readPreviewView("old")).toEqual(view);
    for (const invalid of [{ roll: NaN }, { fov: 180 }, { projectionOffset: [0, Infinity] }, { projectionScaleX: 0 }]) {
      expect(savePreviewView("invalid", { ...view, ...invalid } as ViewerCameraState)).toBe(false);
    }
  });

  it("preserves legacy saved orthographic scale and focal ratio on reopen", () => {
    const located = { ...view, target: [0, 0, 0] as [number, number, number], projection: PROJECTION_ORTHOGRAPHIC,
      orthographicView: "top" as const, orthoHeight: 4.25, projectionOffset: [0, 0] as [number, number], projectionScaleX: 1.3 };
    expect(savePreviewView("located-top", located)).toBe(true);
    expect(readPreviewView("located-top")).toEqual(located);
  });

  it("prefers the actual reference camera for every newly opened preview, even with a saved manual view", () => {
    const controls = { initializeReferenceView: vi.fn(), restore: vi.fn() };
    const reference = { position: new Vec3(1, 2, 8), forward: new Vec3(0, 0, -1), up: Vec3.UP.clone(),
      fov: 70, projectionOffset: [0, 0] as [number, number], projectionScaleX: 1 };
    const bounds = new BoundingBox(Vec3.ZERO, Vec3.ONE);
    const saved = { ...view, projection: PROJECTION_ORTHOGRAPHIC, orthographicView: "side" as const };
    applyOpeningPreviewView(controls, { presented: false, lastView: null }, reference, bounds, saved);
    expect(controls.initializeReferenceView).toHaveBeenCalledWith(reference, bounds);
    expect(controls.restore).not.toHaveBeenCalled();
    // A different opened preview has its own session even for the same project.
    applyOpeningPreviewView(controls, { presented: false, lastView: null }, reference, bounds, saved);
    expect(controls.initializeReferenceView).toHaveBeenCalledTimes(2);
  });

  it("keeps the current manual view when the renderer is recreated within the same preview", () => {
    const controls = { initializeReferenceView: vi.fn(), restore: vi.fn() };
    const reference = { position: new Vec3(1, 2, 8), forward: new Vec3(0, 0, -1), up: Vec3.UP.clone(),
      fov: 70, projectionOffset: [0, 0] as [number, number], projectionScaleX: 1 };
    const manual = { ...view, yaw: 90, projection: PROJECTION_ORTHOGRAPHIC, orthographicView: "side" as const };
    applyOpeningPreviewView(controls, { presented: true, lastView: manual }, reference, new BoundingBox(Vec3.ZERO, Vec3.ONE), view);
    expect(controls.restore).toHaveBeenCalledWith(manual);
    expect(controls.initializeReferenceView).not.toHaveBeenCalled();
  });

  it("preserves imported or unavailable-reference projects' saved/fit fallback", () => {
    const controls = { initializeReferenceView: vi.fn(), restore: vi.fn() };
    const session = { presented: false, lastView: null };
    const bounds = new BoundingBox(Vec3.ZERO, Vec3.ONE);
    applyOpeningPreviewView(controls, session, null, bounds, view);
    expect(controls.restore).toHaveBeenCalledWith(view);
    controls.restore.mockClear();
    applyOpeningPreviewView(controls, session, null, bounds, null);
    expect(controls.restore).not.toHaveBeenCalled();
    expect(controls.initializeReferenceView).not.toHaveBeenCalled();
  });
});
