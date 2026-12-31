import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { IDENTITY_TRANSFORM, useGaussianTransformStore } from "../../stores/gaussianTransformStore";
import { PreviewEditPersistence } from "./PreviewEditPersistence";
import { beginGaussianEditSave, commitGaussianEditSave, saveGaussianTransform } from "../../lib/backend";

vi.mock("../../lib/backend", () => ({ beginGaussianEditSave: vi.fn(), commitGaussianEditSave: vi.fn(), saveGaussianTransform: vi.fn() }));
const state = () => useGaussianTransformStore.getState();
const load = (projectId = "project") => state().load({ projectId, modelPath: "final.ply", assetPath: "preview.ply", assetUrl: "asset://preview", editMaskAssetUrl: null, editMaskAssetPath: null, format: "ply", fileSize: 1, splatCount: 8, transform: IDENTITY_TRANSFORM, editing: { crop: null, revision: 0, sourceSplatCount: 8, deletedCount: 0 } });

describe("preview edit persistence", () => {
  let writer: PreviewEditPersistence;
  beforeEach(() => {
    vi.resetAllMocks(); state().close(); load(); writer = new PreviewEditPersistence("project");
    vi.mocked(saveGaussianTransform).mockImplementation(async (_id, transform) => transform);
    vi.mocked(beginGaussianEditSave).mockResolvedValue({ editId: "save", expectedMaskBytes: 1 });
    vi.mocked(commitGaussianEditSave).mockResolvedValue({ crop: null, revision: 1, deletedCount: 1, sourceSplatCount: 8 });
  });
  afterEach(() => { writer.destroy(); state().close(); });

  it("refuses a forced save in a history session even if a writer was created accidentally", async () => {
    writer.destroy();
    state().load({ ...state().descriptor!, historyArtifactId: "original" });
    writer = new PreviewEditPersistence("project");
    await expect(writer.flush(true)).rejects.toThrow();
    expect(saveGaussianTransform).not.toHaveBeenCalled();
    expect(beginGaussianEditSave).not.toHaveBeenCalled();
  });

  it("discards an outstanding mask reservation after switching versions within one project", async () => {
    const current = state().descriptor!;
    let resolveSave!: (reservation: { editId: string; expectedMaskBytes: number }) => void;
    vi.mocked(beginGaussianEditSave).mockImplementationOnce(() => new Promise(resolve => { resolveSave = resolve; }));
    state().setSelectionMask(new Uint8Array([1]));
    state().deleteSelection();
    const saving = writer.flush();
    await vi.waitFor(() => expect(beginGaussianEditSave).toHaveBeenCalledOnce());
    state().load({ ...current, historyArtifactId: "original" });
    state().load(current);
    resolveSave({ editId: "old", expectedMaskBytes: 1 });
    await expect(saving).rejects.toThrow();
    expect(commitGaussianEditSave).not.toHaveBeenCalled();
    expect(state().editing.revision).toBe(0);
    expect(state().saveState).toBe("saved");
  });

  it("enqueues committed input synchronously, flushes without React frames, and does not write a PLY", async () => {
    state().beginTransaction(); state().setTransformLive({ ...IDENTITY_TRANSFORM, scale: 2 }); state().commitTransaction();
    await writer.flush();
    expect(saveGaussianTransform).toHaveBeenCalledWith("project", { ...IDENTITY_TRANSFORM, scale: 2 });
    expect(beginGaussianEditSave).not.toHaveBeenCalled();
    expect(state().saveState).toBe("saved");
    state().beginTransaction(); state().setTransformLive(state().transform); state().commitTransaction();
    await writer.flush();
    expect(state().saveState).toBe("saved");
    expect(saveGaussianTransform).toHaveBeenCalledTimes(1);
    state().setSelectionMask(new Uint8Array([2])); state().deleteSelection();
    await writer.flush();
    expect(commitGaussianEditSave).toHaveBeenCalledWith("save", new Uint8Array([2]));
    expect(state().editing.revision).toBe(1);
  });

  it("retains current deletions on failure and retries them rather than reading an old mask", async () => {
    vi.mocked(commitGaussianEditSave).mockRejectedValueOnce(new Error("disk unavailable"));
    state().setSelectionMask(new Uint8Array([4])); state().deleteSelection();
    await expect(writer.flush()).rejects.toThrow("disk unavailable");
    expect(state().deletedMask).toEqual(new Uint8Array([4]));
    expect(state().saveState).toBe("error");
    await writer.flush(true);
    expect(commitGaussianEditSave).toHaveBeenLastCalledWith("save", new Uint8Array([4]));
    expect(state().saveState).toBe("saved");
    expect(state().deletedMask).toEqual(new Uint8Array([4]));
  });

  it("saves a trial one-vote threshold only at a save barrier, separately from manual deletions", async () => {
    writer.destroy();
    state().load({ ...state().descriptor!, culling: { token: "session", defaultThreshold: 2, maximumThreshold: 5 } });
    state().setInitialDeletedMask(new Uint8Array([4]));
    state().setInitialCulling("session", new Uint8Array([3]), new Uint8Array([3]));
    writer = new PreviewEditPersistence("project");
    vi.mocked(commitGaussianEditSave)
      .mockResolvedValueOnce({ crop: null, revision: 1, sourceSplatCount: 8, deletedCount: 2, cullingThreshold: 2 })
      .mockResolvedValueOnce({ crop: null, revision: 2, sourceSplatCount: 8, deletedCount: 2, cullingThreshold: 1 });
    state().previewCulling("session", new Uint8Array([7]));
    expect(beginGaussianEditSave).not.toHaveBeenCalled();
    state().commitCulling("session", 1, new Uint8Array([7]));
    await writer.flush(false, {saveCulling: false});
    expect(saveGaussianTransform).not.toHaveBeenCalled();
    expect(state().saveState).toBe("dirty");
    state().undo(); state().redo();
    await writer.flush(false, {saveCulling: false});
    expect(beginGaussianEditSave).not.toHaveBeenCalled();
    state().setSelectionMask(new Uint8Array([8])); state().deleteSelection();
    await writer.flush(false, {saveCulling: false});
    expect(beginGaussianEditSave).toHaveBeenCalledExactlyOnceWith("project", null, 0, 2);
    expect(state().editing.cullingThreshold).toBe(1);
    expect(state().saveState).toBe("dirty");
    await writer.flush();
    expect(beginGaussianEditSave).toHaveBeenLastCalledWith("project", null, 1, 1);
    expect(commitGaussianEditSave).toHaveBeenLastCalledWith("save", new Uint8Array([12]));
    expect(state().saveState).toBe("saved");
    expect(state().automaticMask).toEqual(new Uint8Array([7]));
  });

  it("Reset All also restores an explicitly saved one-vote threshold on disk", async () => {
    writer.destroy();
    const descriptor = state().descriptor!;
    state().load({ ...descriptor, editing: { ...state().editing, cullingThreshold: 1 },
      culling: { token: "session", defaultThreshold: 2, maximumThreshold: 5 } });
    state().setInitialCulling("session", new Uint8Array([7]), new Uint8Array([3]));
    writer = new PreviewEditPersistence("project");
    vi.mocked(commitGaussianEditSave).mockResolvedValue({ crop: null, revision: 1, sourceSplatCount: 8, deletedCount: 0, cullingThreshold: 2 });
    state().resetAll();
    await writer.flush(false, {saveCulling: false});
    expect(beginGaussianEditSave).toHaveBeenCalledExactlyOnceWith("project", null, 0, 2);
    expect(state().automaticMask).toEqual(new Uint8Array([3]));
    expect(state().saveState).toBe("saved");
  });

  it("serializes revisions and does not let an old writer update another project", async () => {
    let finish!: () => void;
    vi.mocked(saveGaussianTransform).mockImplementationOnce(async (_id, transform) => { await new Promise<void>(resolve => { finish = resolve; }); return transform; });
    state().beginTransaction(); state().setTransformLive({ ...IDENTITY_TRANSFORM, scale: 2 }); state().commitTransaction();
    await Promise.resolve();
    state().beginTransaction(); state().setTransformLive({ ...IDENTITY_TRANSFORM, scale: 3 }); state().commitTransaction();
    const wait = writer.flush(); finish(); await wait;
    expect(vi.mocked(saveGaussianTransform).mock.calls.map(call => call[1].scale)).toEqual([2, 3]);
    writer.destroy(); load("another");
    state().beginTransaction(); state().setTransformLive({ ...IDENTITY_TRANSFORM, scale: 4 }); state().commitTransaction();
    expect(saveGaussianTransform).toHaveBeenCalledTimes(2);
    expect(state().saveState).toBe("dirty");
  });
});
