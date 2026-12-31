// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest";
import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { confirm } from "@tauri-apps/plugin-dialog";
import { prepareGaussianPreview } from "./backend";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(), convertFileSrc: vi.fn((path: string) => "asset://localhost/" + path),
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ confirm: vi.fn(), open: vi.fn(), save: vi.fn() }));

const projectId = "project";
const historicalId = "c3886ac2-3cb3-4c56-bdfa-6b58c57c994e";
const damaged = new Error("Gaussian 编辑位图已损坏");

describe("prepareGaussianPreview", () => {
  beforeEach(() => vi.resetAllMocks());

  it.each(["original", historicalId])("opens %s through its own read token without touching project assets", async historyArtifactId => {
    vi.mocked(invoke).mockResolvedValueOnce({
      projectId, historyArtifactId, readToken: "history-token", assetPath: "snapshot.ply", editMaskAssetPath: "current.bin",
    });
    await expect(prepareGaussianPreview(projectId, historyArtifactId)).resolves.toMatchObject({
      historyArtifactId, assetUrl: "ooosplat-import-history-token.ply", editMaskAssetUrl: null,
    });
    expect(invoke).toHaveBeenCalledExactlyOnceWith("prepare_gaussian_preview", { projectId, historyArtifactId });
    expect(convertFileSrc).not.toHaveBeenCalled();
  });

  it.each(["original", historicalId, true])("never offers to reset current edits for read-only request %s", async selector => {
    vi.mocked(invoke).mockRejectedValueOnce(damaged);
    await expect(prepareGaussianPreview(projectId, selector)).rejects.toBe(damaged);
    expect(confirm).not.toHaveBeenCalled();
    expect(invoke).toHaveBeenCalledExactlyOnceWith("prepare_gaussian_preview",
      selector === true ? { projectId } : { projectId, historyArtifactId: selector });
  });

  it.each([
    { projectId }, { projectId, historyArtifactId: historicalId }, { projectId: "other", historyArtifactId: "original" },
  ])("rejects and releases a mismatched preview %o", async identity => {
    vi.mocked(invoke).mockResolvedValueOnce({ ...identity, assetPath: "wrong.ply" });
    await expect(prepareGaussianPreview(projectId, "original")).rejects.toThrow();
    expect(invoke).toHaveBeenCalledTimes(2);
    expect(invoke).toHaveBeenLastCalledWith("release_gaussian_preview", { projectId });
    expect(convertFileSrc).not.toHaveBeenCalled();
  });

  it("retains opt-in recovery, the original no-selector command and mask URL for current edits", async () => {
    vi.mocked(invoke).mockRejectedValueOnce(damaged).mockResolvedValueOnce(undefined)
      .mockResolvedValueOnce({ projectId, assetPath: "current.ply", editMaskAssetPath: "current.bin" });
    vi.mocked(confirm).mockResolvedValueOnce(true);
    const descriptor = await prepareGaussianPreview(projectId);
    expect(confirm).toHaveBeenCalledOnce();
    expect(invoke).toHaveBeenNthCalledWith(1, "prepare_gaussian_preview", { projectId });
    expect(invoke).toHaveBeenNthCalledWith(2, "reset_gaussian_edits", { projectId });
    expect(invoke).toHaveBeenNthCalledWith(3, "prepare_gaussian_preview", { projectId });
    expect(descriptor.historyArtifactId).toBeUndefined();
    expect(descriptor.assetUrl).toContain("current.ply?previewSession=");
    expect(descriptor.editMaskAssetUrl).toContain("current.bin?editSession=");
  });
});
