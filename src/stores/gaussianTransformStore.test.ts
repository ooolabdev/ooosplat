import { beforeEach, describe, expect, it } from "vitest";
import { combinedDeletionMask, IDENTITY_TRANSFORM, maskBit, setMaskBit, useGaussianTransformStore } from "./gaussianTransformStore";
import type { GaussianCrop } from "../types/pipeline";

const loadProject = (splatCount = 16) => useGaussianTransformStore.getState().load({
  projectId: "00000000-0000-0000-0000-000000000001",
  modelPath: "final.ply",
  assetPath: "preview.ply",
  assetUrl: "asset://preview.ply",
  format: "ply",
  fileSize: 1,
  splatCount,
  transform: IDENTITY_TRANSFORM,
  editing: { crop: null, revision: 0, sourceSplatCount: splatCount, deletedCount: 0 },
  editMaskAssetPath: null,
  editMaskAssetUrl: null,
});

describe("GaussianTransformStore", () => {
  beforeEach(() => useGaussianTransformStore.getState().close());

  it("isolates a raw training snapshot from the current product and ignores late editing actions", () => {
    loadProject();
    const state = useGaussianTransformStore.getState;
    const current = {
      ...state().descriptor!,
      transform: { ...IDENTITY_TRANSFORM, scale: 2 },
      editing: { ...state().editing, revision: 5, deletedCount: 1, cullingThreshold: 3 },
      culling: { token: "current", defaultThreshold: 2, maximumThreshold: 4 },
      editMaskAssetPath: "current.bin", editMaskAssetUrl: "asset://current.bin",
    };
    state().load(current);
    state().setInitialDeletedMask(new Uint8Array([1, 0]));
    state().beginTransaction();
    state().setTransformLive({ ...IDENTITY_TRANSFORM, scale: 4 });
    state().commitTransaction();
    const editor = state();
    state().load({ ...current, historyArtifactId: "original", splatCount: 8 });
    const historical = state();
    expect(historical.descriptor).toMatchObject({ historyArtifactId: "original", culling: null, editMaskAssetUrl: null, editMaskAssetPath: null });
    expect(historical.transform).toEqual(IDENTITY_TRANSFORM);
    expect(historical.editing).toEqual({ revision: 0, deletedCount: 0, sourceSplatCount: 8, crop: null });
    expect(historical.deletedMask).toEqual(new Uint8Array([0]));
    expect(historical.cullingReady).toBe(true);
    expect(historical.history).toEqual([]);
    editor.setTool("rectangle");
    editor.setSelectionMask(new Uint8Array([1]));
    editor.deleteSelection();
    editor.beginTransaction();
    editor.setTransformLive(current.transform);
    editor.commitTransaction();
    editor.applySavedEditing(current.editing, 0);
    editor.setSaveState("error", "old failure");
    expect(state()).toBe(historical);
    state().close();
    expect(state().descriptor).toBeNull();
    state().load(current);
    expect(state().transform.scale).toBe(2);
    expect(state().editing.revision).toBe(5);
    expect(state().descriptor?.editMaskAssetUrl).toBe("asset://current.bin");
  });

  it("restores only automatically removed indices and keeps crop, manual edits and chronological history", () => {
    loadProject();
    const state = useGaussianTransformStore.getState;
    state().load({ ...state().descriptor!, culling: { token: "first", defaultThreshold: 2, maximumThreshold: 5 } });
    expect(state().cullingReady).toBe(false);
    state().setInitialCulling("first", new Uint8Array([3, 0]), new Uint8Array([3, 0]));
    const crop = { kind: "sphere" as const, center: [0, 1, 2] as [number, number, number], radius: 3 };
    state().beginCropTransaction(); state().setCropLive(crop); state().commitCropTransaction();
    state().setSelectionMask(new Uint8Array([4, 0])); state().deleteSelection();
    state().previewCulling("first", new Uint8Array([2, 0]));
    expect(state().revision).toBe(2);
    expect(combinedDeletionMask(state().deletedMask, state().cullingPreviewMask!)).toEqual(new Uint8Array([6, 0]));
    state().commitCulling("first", 4, new Uint8Array([2, 0]));
    expect(state().history).toHaveLength(3);
    expect(state().editing).toMatchObject({ cullingThreshold: 4, deletedCount: 1, crop });
    expect(state().deletedMask).toEqual(new Uint8Array([4, 0]));
    state().undo(); expect(state().automaticMask).toEqual(new Uint8Array([3, 0]));
    state().redo(); expect(state().automaticMask).toEqual(new Uint8Array([2, 0]));
    state().previewCulling("first", new Uint8Array(2)); state().commitCulling("first", 5, new Uint8Array(2));
    expect(combinedDeletionMask(state().deletedMask, state().automaticMask)).toEqual(new Uint8Array([4, 0]));
    state().resetAll(); expect(state().editing.cullingThreshold).toBe(2);
    expect(state().automaticMask).toEqual(new Uint8Array([3, 0]));
  });

  it("ignores masks and completion from an expired preview, including the same project", () => {
    loadProject();
    const state = useGaussianTransformStore.getState;
    const descriptor = state().descriptor!;
    state().load({ ...descriptor, culling: { token: "old", defaultThreshold: 2, maximumThreshold: 5 } });
    state().setInitialCulling("old", new Uint8Array([3, 0]), new Uint8Array([3, 0]));
    state().previewCulling("old");
    state().load({ ...descriptor, culling: { token: "new", defaultThreshold: 2, maximumThreshold: 5 } });
    state().setInitialCulling("new", new Uint8Array([8, 0]), new Uint8Array([8, 0]));
    state().previewCulling("new");
    state().cancelCulling("old"); state().commitCulling("old", 5, new Uint8Array(2));
    state().setInitialCulling("old", new Uint8Array(2), new Uint8Array(2));
    expect(state().cullingBusyToken).toBe("new"); expect(state().history).toHaveLength(0);
    expect(state().automaticMask).toEqual(new Uint8Array([8, 0]));
  });

  it("cancels a live transform without creating history or losing previous edits and save failures", () => {
    loadProject();
    const store = useGaussianTransformStore.getState();
    store.beginTransaction(); store.setTransformLive({ position: [1, 2, 3], rotation: [10, 20, 30], scale: 2 }); store.commitTransaction();
    const before = useGaussianTransformStore.getState();
    store.beginTransaction(); store.setTransformLive({ position: [9, 8, 7], rotation: [40, 50, 60], scale: 2 });
    store.setSaveState("error", "Disk full"); store.cancelTransaction(); store.cancelTransaction();
    const after = useGaussianTransformStore.getState();
    expect(after.transform).toEqual(before.transform);
    expect(after.history).toEqual(before.history); expect(after.revision).toBe(before.revision);
    expect(after.transactionStart).toBeNull(); expect(after.saveError).toBe("Disk full");
    store.undo(); expect(useGaussianTransformStore.getState().transform).toEqual(IDENTITY_TRANSFORM);
    store.redo(); expect(useGaussianTransformStore.getState().transform).toEqual(before.transform);
  });

  it("preserves inverted sphere and box crops through undo, redo, and freezing", () => {
    for (const crop of [
      { kind: "sphere", center: [0, 0, 0], radius: 1 },
      { kind: "box", center: [0, 0, 0], size: [2, 2, 2] },
    ] as Exclude<GaussianCrop, null>[]) {
      loadProject();
      const store = useGaussianTransformStore.getState();
      store.beginCropTransaction(); store.setCropLive(crop); store.commitCropTransaction();
      store.beginCropTransaction(); store.setCropLive({ ...crop, inverted: true }); store.commitCropTransaction();
      expect(useGaussianTransformStore.getState().editing.crop?.inverted).toBe(true);
      store.undo(); expect(useGaussianTransformStore.getState().editing.crop?.inverted).toBeUndefined();
      store.redo(); expect(useGaussianTransformStore.getState().editing.crop?.inverted).toBe(true);
      store.commitCropFreeze({ ...crop, inverted: true }, new Uint8Array([3, 0]));
      store.undo(); expect(useGaussianTransformStore.getState().editing.crop?.inverted).toBe(true);
      store.redo(); expect(useGaussianTransformStore.getState().editing.crop).toBeNull();
    }
  });

  it("allows freezing while an old crop receives the backend's explicit false default", () => {
    loadProject();
    const store = useGaussianTransformStore.getState();
    const crop = { kind: "sphere" as const, center: [0, 0, 0] as [number, number, number], radius: 1 };
    store.beginCropTransaction(); store.setCropLive(crop); store.commitCropTransaction();
    const state = useGaussianTransformStore.getState();
    store.applySavedEditing({ ...state.editing, crop: { ...crop, inverted: false } }, state.editChangeSerial);
    expect(() => store.commitCropFreeze(crop, new Uint8Array(2))).not.toThrow();
    expect(useGaussianTransformStore.getState().editing.crop).toBeNull();
  });

  it("records a drag as one transaction and supports undo and redo", () => {
    const store = useGaussianTransformStore.getState();
    store.beginTransaction();
    store.setTransformLive({ ...IDENTITY_TRANSFORM, position: [1, 2, 3] });
    store.setTransformLive({ ...IDENTITY_TRANSFORM, position: [4, 5, 6] });
    store.commitTransaction();
    expect(useGaussianTransformStore.getState().history).toHaveLength(1);
    useGaussianTransformStore.getState().undo();
    expect(useGaussianTransformStore.getState().transform.position).toEqual([0, 0, 0]);
    useGaussianTransformStore.getState().redo();
    expect(useGaussianTransformStore.getState().transform.position).toEqual([4, 5, 6]);
  });

  it("caps history at 100 committed transforms", () => {
    for (let index = 1; index <= 105; index += 1) {
      useGaussianTransformStore.getState().beginTransaction();
      useGaussianTransformStore.getState().setTransformLive({ ...IDENTITY_TRANSFORM, scale: index });
      useGaussianTransformStore.getState().commitTransaction();
    }
    expect(useGaussianTransformStore.getState().history).toHaveLength(100);
  });

  it("does not overwrite an in-flight save state for a no-op transaction", () => {
    useGaussianTransformStore.getState().setSaveState("saving");
    useGaussianTransformStore.getState().beginTransaction();
    useGaussianTransformStore.getState().commitTransaction();
    expect(useGaussianTransformStore.getState().saveState).toBe("saving");
  });

  it("keeps crop and deletion operations in one chronological undo history", () => {
    loadProject();
    const store = useGaussianTransformStore.getState();
    store.beginCropTransaction();
    store.setCropLive({ kind: "sphere", center: [1, 2, 3], radius: 4 });
    store.commitCropTransaction();
    const selection = new Uint8Array(2);
    setMaskBit(selection, 3, true);
    store.setSelectionMask(selection);
    store.deleteSelection();

    expect(useGaussianTransformStore.getState().editing.deletedCount).toBe(1);
    useGaussianTransformStore.getState().undo();
    expect(useGaussianTransformStore.getState().editing.deletedCount).toBe(0);
    expect(maskBit(useGaussianTransformStore.getState().deletedMask, 3)).toBe(false);
    useGaussianTransformStore.getState().undo();
    expect(useGaussianTransformStore.getState().editing.crop).toBeNull();
    useGaussianTransformStore.getState().redo();
    useGaussianTransformStore.getState().redo();
    expect(useGaussianTransformStore.getState().editing.crop).toEqual({ kind: "sphere", center: [1, 2, 3], radius: 4 });
    expect(maskBit(useGaussianTransformStore.getState().deletedMask, 3)).toBe(true);
  });

  it("does not persist the temporary yellow selection when changing tools", () => {
    loadProject();
    const selection = new Uint8Array(2);
    setMaskBit(selection, 1, true);
    useGaussianTransformStore.getState().setSelectionMask(selection);
    useGaussianTransformStore.getState().setTool("sphere");
    expect(useGaussianTransformStore.getState().selectedCount).toBe(0);
    expect(useGaussianTransformStore.getState().selectionMask).toEqual(new Uint8Array(2));
  });

  it("freezes a crop as one reversible deletion operation before transforming", () => {
    loadProject();
    const existing = new Uint8Array(2);
    setMaskBit(existing, 1, true);
    useGaussianTransformStore.getState().setInitialDeletedMask(existing);
    const crop: Exclude<GaussianCrop, null> = { kind: "sphere", center: [1, 2, 3], radius: 4 };
    useGaussianTransformStore.getState().setTool("sphere");
    useGaussianTransformStore.getState().beginCropTransaction();
    useGaussianTransformStore.getState().setCropLive(crop);
    useGaussianTransformStore.getState().commitCropTransaction();
    const frozen = existing.slice();
    setMaskBit(frozen, 2, true);
    setMaskBit(frozen, 7, true);

    useGaussianTransformStore.getState().commitCropFreeze(crop, frozen);
    let state = useGaussianTransformStore.getState();
    expect(state.tool).toBe("transform");
    expect(state.editing.crop).toBeNull();
    expect(state.editing.deletedCount).toBe(3);

    state.undo();
    state = useGaussianTransformStore.getState();
    expect(state.tool).toBe("sphere");
    expect(state.editing.crop).toEqual(crop);
    expect(state.editing.deletedCount).toBe(1);
    expect(state.deletedMask).toEqual(existing);

    state.redo();
    state = useGaussianTransformStore.getState();
    expect(state.tool).toBe("transform");
    expect(state.editing.crop).toBeNull();
    expect(state.deletedMask).toEqual(frozen);
  });

  it("keeps prior frozen deletions when another crop tool starts editing", () => {
    loadProject();
    const firstCrop: Exclude<GaussianCrop, null> = { kind: "sphere", center: [0, 0, 0], radius: 4 };
    useGaussianTransformStore.getState().setTool("sphere");
    useGaussianTransformStore.getState().setCropLive(firstCrop);
    const firstFrozen = new Uint8Array(2);
    setMaskBit(firstFrozen, 2, true);
    useGaussianTransformStore.getState().commitCropFreeze(firstCrop, firstFrozen);

    const secondCrop: Exclude<GaussianCrop, null> = { kind: "box", center: [1, 2, 3], size: [4, 5, 6] };
    useGaussianTransformStore.getState().setTool("box");
    useGaussianTransformStore.getState().setCropLive(secondCrop);
    const secondFrozen = firstFrozen.slice();
    setMaskBit(secondFrozen, 7, true);
    useGaussianTransformStore.getState().commitCropFreeze(secondCrop, secondFrozen);

    const state = useGaussianTransformStore.getState();
    expect(maskBit(state.deletedMask, 2)).toBe(true);
    expect(maskBit(state.deletedMask, 7)).toBe(true);
    expect(state.editing.deletedCount).toBe(2);
  });

  it("resets transforms, crop, deletion and history to the original final.ply state", () => {
    loadProject();
    const store = useGaussianTransformStore.getState();
    store.beginTransaction();
    store.setTransformLive({ position: [1, 2, 3], rotation: [4, 5, 6], scale: 2 });
    store.commitTransaction();
    store.beginCropTransaction();
    store.setCropLive({ kind: "sphere", center: [1, 0, 0], radius: 3 });
    store.commitCropTransaction();
    const selection = new Uint8Array(2);
    setMaskBit(selection, 5, true);
    store.setSelectionMask(selection);
    store.deleteSelection();

    useGaussianTransformStore.getState().resetAll();
    const reset = useGaussianTransformStore.getState();
    expect(reset.transform).toEqual(IDENTITY_TRANSFORM);
    expect(reset.editing.crop).toBeNull();
    expect(reset.editing.deletedCount).toBe(0);
    expect(reset.deletedMask).toEqual(new Uint8Array(2));
    expect(reset.history).toHaveLength(0);
    expect(reset.future).toHaveLength(0);
    expect(reset.saveState).toBe("dirty");
  });
});
