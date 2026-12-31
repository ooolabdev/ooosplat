// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { LanguageProvider, translate } from "../i18n";
import type { MaskModel } from "../lib/maskModels";
import { manageComponent, type ComponentCatalog, type ComponentItem, type ComponentProgress, type OfflineFile } from "../lib/optionalComponents";
import { findComponent, type ComponentHealth, type ComponentKind } from "./ComponentsPanel";
import { SettingsDialog } from "./SettingsDialog";

const api = vi.hoisted(() => ({
  invoke: vi.fn(), listen: vi.fn(), unlisten: vi.fn(), confirm: vi.fn(), open: vi.fn(),
  models: vi.fn(), manageModel: vi.fn(), pauseModel: vi.fn(), refreshModels: vi.fn(), copy: vi.fn(),
}));
vi.mock("@tauri-apps/api/core", async original => ({
  ...await original<typeof import("@tauri-apps/api/core")>(), invoke: api.invoke,
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: api.listen }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ confirm: api.confirm, open: api.open }));
vi.mock("../lib/updates", () => ({ copyUpdateText: api.copy }));
vi.mock("../lib/maskModels", () => ({
  useMaskModels: api.models, manageModel: api.manageModel, pauseModel: api.pauseModel,
  refreshMaskModels: api.refreshModels,
  modelSize: (bytes: number) => bytes + " B",
}));

const MiB = 1024 ** 2;
const names: Record<string, string> = {
  ffmpeg: "FFmpeg / FFprobe", colmap: "COLMAP", brush: "Brush", moge: "MoGe-2",
  sam: "SAM 2.1 Small", dino: "Grounding DINO Tiny", "gpu-runtime": "GPU Runtime",
  flashsfm: "FlashSfM", "vggt-mu": "VGGT-μ", instantgs: "InstantGS",
};
function part(id: string, changes: Partial<ComponentItem> = {}): ComponentItem {
  return {
    id, name: names[id], description: { zh: names[id] + " 功能说明", en: "About " + names[id] },
    version: "2.0", installedVersion: null, installed: false, usable: false, invalid: false,
    partial: 0, downloadBytes: 2 * MiB, installedBytes: 3 * MiB, requiredBytes: 5 * MiB,
    available: true, online: true, dependencies: ["flashsfm", "vggt-mu", "instantgs"].includes(id) ? ["gpu-runtime"] : [],
    compatibility: { state: "supported", reason: null, compatibleGpus: [], requirements: {} },
    parameters: {}, ...changes,
  };
}
const loaded = { installed: true, usable: true, installedVersion: "2.0" };
function model(id: "sam" | "dino", changes: Partial<MaskModel> = {}): MaskModel {
  return { model: { id, name: names[id], version: "1.0", repo: "", license: "", files: [] },
    state: "missing", path: null, bytes: 1000, partial: 0, ...changes };
}

let root: Root;
let host: HTMLDivElement;
let catalog: ComponentCatalog;
let action: () => Promise<void>;
const item = (id: string) => catalog.items.find(value => value.id === id)!;
const entry = (id: string) => host.querySelector<HTMLElement>('[data-component="' + id + '"]')!;
function button(text: string, scope: Element = host) {
  const node = Array.from(scope.querySelectorAll("button")).find(node => node.textContent?.startsWith(text));
  if (!node) throw new Error("Missing button " + text + " in " + scope.textContent);
  return node;
}
const click = (target: HTMLElement) => act(async () => { target.click(); });
const actions = () => api.invoke.mock.calls.filter(([cmd]) => cmd === "manage_component").map(([, args]) => args);

async function show(initialComponent: ComponentKind, health: ComponentHealth = {}) {
  await act(async () => root.render(<LanguageProvider><SettingsDialog
    initialSection="components" initialComponent={initialComponent} {...health}
    appearance={{ mode: "light", saving: false, failed: false, changeMode: async () => undefined }}
    preferences={null} telemetryBusy={false} showRuntimePanel={false} onTelemetryChange={vi.fn()}
    onRuntimePanelChange={vi.fn()} onClose={vi.fn()} /></LanguageProvider>));
}

beforeEach(() => {
  vi.resetAllMocks();
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  localStorage.setItem("ooo-splat-language", "zh-CN");
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
  catalog = { root: "E:/Engines", freeBytes: 40 * MiB, items: Object.keys(names).map(id => part(id)) };
  api.models.mockReturnValue({ items: [model("sam"), model("dino")] });
  api.confirm.mockResolvedValue(true);
  api.open.mockResolvedValue("D:/Offline");
  api.listen.mockResolvedValue(api.unlisten);
  action = async () => {};
  api.invoke.mockImplementation(async (cmd: string, args: { ids?: string[] }) => {
    if (cmd === "component_catalog") return structuredClone(catalog);
    if (cmd === "manage_component") return action();
    if (cmd === "import_component_packages") return args.ids;
    if (cmd === "pause_component") return;
    throw new Error("Unexpected IPC " + cmd);
  });
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  localStorage.clear();
});

describe("manual engine delivery", () => {
  const share = { quark: "https://pan.quark.cn/s/example", quarkCode: "C012" };
  const dialog = () => host.querySelector<HTMLDialogElement>(".part-import-dialog")!;
  const box = (id: string) => dialog().querySelector<HTMLInputElement>('[data-package="' + id + '"] input')!;
  const imports = () => api.invoke.mock.calls.filter(([cmd]) => cmd === "import_component_packages");
  const scan = (files: OfflineFile[]) => {
    api.invoke.mockResolvedValueOnce({ catalog: structuredClone(catalog), files });
    return click(button("批量导入"));
  };
  beforeEach(() => {
    for (const id of ["gpu-runtime", "flashsfm", "instantgs", "vggt-mu"]) item(id).online = false;
    // jsdom does not implement native modal presentation.
    Object.defineProperties(HTMLDialogElement.prototype, {
      showModal: { configurable: true, value(this: HTMLDialogElement) { this.open = true; } },
      close: { configurable: true, value(this: HTMLDialogElement) { this.open = false; } },
    });
  });
  it("does not fall back to the installer, and accepts a folder without a share link", async () => {
    await show("train");
    expect(host.textContent).toContain("组件链接暂未提供");
    expect(button("前往夸克网盘下载").disabled).toBe(true);
    expect(button("导入离线包").disabled).toBe(false);
    api.open.mockResolvedValueOnce(null);
    await click(button("批量导入"));
    expect(api.invoke).toHaveBeenCalledTimes(1);
    expect(dialog()).toBeNull();
  });
  it("uses the bundled share without a network check and respects a replacement or withdrawal", async () => {
    catalog.bundledDownload = { quark: "https://pan.quark.cn/s/local", quarkCode: null };
    await show("sfm");
    expect(host.textContent).not.toContain("组件链接暂未提供");
    expect(button("前往夸克网盘下载").disabled).toBe(false);
    expect(api.invoke.mock.calls.map(([name]) => name)).toEqual(["component_catalog"]);
    await show("sfm", { componentDownload: share });
    expect(host.textContent).toContain(share.quarkCode);
    await show("sfm", { componentDownload: null });
    expect(host.textContent).not.toContain(share.quarkCode);
    expect(button("前往夸克网盘下载").disabled).toBe(true);
    expect(button("导入离线包").disabled).toBe(false);
  });
  it("offers the bundled link for a missing model, without passing URLs to the opener", async () => {
    catalog.bundledDownload = { quark: "https://pan.quark.cn/s/models", quarkCode: null };
    catalog.modelStorage = { root: "C:/Models", sharedVolume: false, freeBytes: 11 * MiB };
    await show("sam");
    api.invoke.mockResolvedValueOnce(undefined);
    await click(button("前往夸克网盘下载"));
    expect(api.invoke).toHaveBeenLastCalledWith("open_component_share", { id: "sam" });
    expect(api.manageModel).not.toHaveBeenCalled();
    expect(api.copy).not.toHaveBeenCalled();
  });
  it("copies only the code and passes only an engine ID to the native opener", async () => {
    await show("sfm", { componentDownload: share });
    expect(api.copy).not.toHaveBeenCalled();
    await click(button("复制提取码"));
    expect(api.copy).toHaveBeenCalledWith("C012");
    api.invoke.mockResolvedValueOnce(undefined);
    await click(button("前往夸克网盘下载", entry("vggt-mu")));
    expect(api.invoke.mock.calls.slice(1)).toEqual([["open_component_share", { id: "vggt-mu" }]]);
    expect(api.open).not.toHaveBeenCalled();
    expect(api.confirm).not.toHaveBeenCalled();
  });
  it("blocks both entry points on unknown hardware even with a matching URL", async () => {
    Object.assign(item("gpu-runtime").compatibility, { state: "unknown", reason: "COMPONENT_GPU_UNKNOWN" });
    await show("sfm", { componentDownload: share });
    for (const label of ["批量导入", "前往夸克网盘下载", "导入离线包"]) expect(button(label).disabled).toBe(true);
    expect(host.textContent).not.toContain("C012");
  });
  it("allows both mask packages with no GPU or engine disk space, and scopes the receipt to its source", async () => {
    catalog.modelStorage = { root: "C:/Models", sharedVolume: false, freeBytes: 11 * MiB };
    catalog.freeBytes = null;
    item("gpu-runtime").compatibility.state = "unsupported";
    await show("sam", { componentDownload: share });
    await scan([{ id: "gpu-runtime", status: "blocked" }, { id: "flashsfm", status: "blocked" },
      { id: "sam", status: "ready" }, { id: "dino", status: "ready" }]);
    expect(box("sam")).toMatchObject({ checked: true, disabled: false });
    expect(box("dino")).toMatchObject({ checked: true, disabled: false });
    expect(dialog().textContent).not.toContain("需要共享运行库");
    expect(dialog().textContent).toContain("所需空间 10 MiB");
    await click(button("确认导入", dialog()));
    expect(imports()[0][1].ids).toEqual(["sam", "dino"]);
    expect(api.refreshModels).toHaveBeenCalledOnce();
    expect(host.querySelector(".part-success")?.textContent).toContain("SAM 2.1 Small、Grounding DINO Tiny");
    await click(button("视频读取"));
    expect(host.querySelector(".part-success")).toBeNull();
    await click(button("智能抠图"));
    expect(host.querySelector(".part-success")).not.toBeNull();
  });
  it("counts both destinations on a shared disk and only adds the runtime for selected engines", async () => {
    catalog.modelStorage = { root: "E:/Models", sharedVolume: true, freeBytes: 28 * MiB };
    catalog.freeBytes = 28 * MiB;
    await show("sfm");
    await scan((["gpu-runtime", "flashsfm", "instantgs", "vggt-mu", "sam", "dino"] as const)
      .map(id => ({ id, status: "ready" })));
    expect(dialog().querySelectorAll("input:checked")).toHaveLength(6);
    expect(button("确认导入", dialog()).disabled).toBe(true);
    for (const id of ["flashsfm", "instantgs", "vggt-mu"]) await click(box(id));
    expect(box("gpu-runtime")).toMatchObject({ disabled: false, checked: false });
    expect(button("确认导入", dialog()).disabled).toBe(false);
    await click(button("确认导入", dialog()));
    expect(imports()[0][1].ids).toEqual(["sam", "dino"]);
  });
  it("uses one runtime, honors deselection, and never includes a broken engine", async () => {
    await show("sfm");
    await scan([{ id: "gpu-runtime", status: "ready" }, { id: "flashsfm", status: "ready", file: "flashsfm (1).ooc" },
      { id: "instantgs", status: "ready" }, { id: "vggt-mu", status: "invalid" }]);
    expect(api.invoke).toHaveBeenCalledWith("scan_component_packages", { path: "D:/Offline" });
    expect(dialog().open).toBe(true);
    expect(dialog().textContent).toContain("flashsfm (1).ooc");
    expect(dialog().textContent).toContain("所需空间 15 MiB");
    expect(box("gpu-runtime")).toMatchObject({ disabled: true, checked: true });
    expect(box("vggt-mu")).toMatchObject({ disabled: true, checked: false });
    await click(box("instantgs"));
    expect(dialog().textContent).toContain("所需空间 10 MiB");
    expect(imports()).toEqual([]);
    api.invoke.mockResolvedValueOnce(["gpu-runtime", "flashsfm"]);
    await click(button("确认导入", dialog()));
    expect(imports()).toEqual([["import_component_packages", {
      path: "D:/Offline", ids: ["flashsfm", "gpu-runtime"], expectedRoot: "E:/Engines",
    }]]);
    expect(dialog()).toBeNull();
    expect(host.textContent).toContain("已安装：GPU Runtime、FlashSfM");
    expect(api.unlisten).toHaveBeenCalledTimes(2);
  });
  it("keeps VGGT progress and its success message out of the video reader", async () => {
    Object.assign(item("gpu-runtime"), loaded);
    await show("sfm");
    let finish!: (ids: string[]) => void;
    api.invoke.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    await click(button("导入离线包", entry("vggt-mu")));
    expect(host.querySelector(".part-import-progress")).not.toBeNull();
    await click(button("视频读取"));
    expect(host.querySelector(".part-import-progress")).toBeNull();
    await act(async () => { finish(["vggt-mu"]); });
    expect(host.querySelector(".part-success")).toBeNull();
    await click(button("相机重建"));
    expect(host.querySelector(".part-success")?.textContent).toContain("VGGT-μ");
    await click(button("视频读取"));
    expect(host.querySelector(".part-success")).toBeNull();
  });
  it.each(["missing", "incomplete", "invalid", "unreadable"] as const)(
    "keeps an engine disabled for a %s runtime, and Escape only closes the chooser", async status => {
      await show("sfm");
      await scan([{ id: "gpu-runtime", status }, { id: "flashsfm", status: "ready" }]);
      expect(box("flashsfm")).toMatchObject({ disabled: true, checked: false });
      expect(button("确认导入", dialog()).disabled).toBe(true);
      expect(dialog().textContent?.includes("缺少 gpu-runtime.ooc")).toBe(status === "missing");
      await act(async () => { dialog().dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
      expect(dialog()).toBeNull();
      expect(document.activeElement).toBe(button("批量导入"));
      expect(imports()).toEqual([]);
    });
  it("checks space again, reuses a runtime and lists only commits after cancellation", async () => {
    await show("sfm");
    catalog.freeBytes = 6 * MiB;
    await scan([{ id: "gpu-runtime", status: "installed" }, { id: "flashsfm", status: "ready" },
      { id: "instantgs", status: "ready" }]);
    expect(box("gpu-runtime")).toMatchObject({ disabled: true, checked: false });
    expect(button("确认导入", dialog()).disabled).toBe(true);
    await click(box("instantgs"));
    expect(button("确认导入", dialog()).disabled).toBe(false);
    await click(button("取消", dialog()));
    expect(imports()).toEqual([]);
    catalog.freeBytes = 15 * MiB;
    await scan([{ id: "gpu-runtime", status: "installed" }, { id: "flashsfm", status: "ready" },
      { id: "instantgs", status: "ready" }]);
    api.invoke.mockRejectedValueOnce({ code: "CANCELLED", details: { completed: ["flashsfm"], packageId: "instantgs" } });
    await click(button("确认导入", dialog()));
    expect(imports()[0][1].ids).toEqual(["flashsfm", "instantgs"]);
    expect(host.textContent).toContain("已取消导入");
    expect(host.querySelector(".part-success")?.textContent).toContain("FlashSfM");
    expect(host.querySelector(".part-success")?.textContent).not.toContain("InstantGS");
  });
});

describe("component categories", () => {
  it("opens camera engines directly, shows status without a switch and finds engine aliases", async () => {
    await show("sfm");
    expect(host.querySelector(".part-choice[aria-pressed=true]")?.textContent).toContain("相机重建");
    expect(Array.from(host.querySelectorAll("[data-component]"), node => node.getAttribute("data-component")))
      .toEqual(["colmap", "flashsfm", "vggt-mu"]);
    expect(entry("colmap").querySelector("[role=switch]")).toBeNull();
    expect(entry("colmap").querySelector(".part-state")).not.toBeNull();
    for (const id of ["colmap", "flashsfm", "vggt-mu"]) expect(entry(id).textContent).toContain(item(id).description.zh);
    const t = translate.bind(null, "zh-CN");
    for (const search of ["FlashSfM", "VGGT-μ", "VGGT Mu", "vggt-mu", "VGGT-µ + COLMAP"]) expect(findComponent(search, t)).toBe("sfm");
    expect(findComponent("instantgs", t)).toBe("train");
    expect(findComponent("gpu-runtime", t)).toBe("shared");
    expect(api.invoke.mock.calls).toEqual([["component_catalog", { refresh: false }]]);
    expect(api.confirm).not.toHaveBeenCalled();
    await click(button("模型训练"));
    expect(entry("brush").textContent).toContain(item("brush").description.zh);
    expect(entry("instantgs").textContent).toContain(item("instantgs").description.zh);
    await click(button("存储与依赖"));
    expect(host.querySelector("details")?.open).toBe(false);
  });

  it("keeps existing mask model actions and gates them on the same hardware check", async () => {
    const sam = model("sam", { partial: 30 });
    const dino = model("dino", { state: "invalid", path: "D:/Models/DINO" });
    api.models.mockReturnValue({ items: [sam, dino] });
    Object.assign(item("sam").compatibility, { state: "unknown", reason: "COMPONENT_RAM_UNKNOWN" });
    Object.assign(item("dino").compatibility, { state: "limited", reason: "COMPONENT_CPU_FALLBACK" });
    await show("sam");
    expect(button("添加").disabled).toBe(true);
    expect(entry("sam").textContent).toContain("无法读取系统内存");
    expect(entry("sam").querySelector("progress")?.value).toBe(30);
    await click(button("目标识别"));
    expect(entry("dino").textContent).toContain("CPU");
    expect(entry("dino").textContent).toContain(dino.path);
    await click(button("添加"));
    await click(button("修复"));
    expect(api.manageModel).toHaveBeenCalledWith(dino, "download");
    await click(button("添加"));
    await click(button("导入离线包"));
    expect(api.manageModel).toHaveBeenCalledWith(dino, "import");
    await click(entry("dino").querySelector<HTMLButtonElement>(".part-remove")!);
    expect(api.manageModel).toHaveBeenCalledWith(dino, "remove");
    expect(actions()).toEqual([]);
  });

  it("keeps both media paths and live depth health, including keyboard category changes", async () => {
    const health: ComponentHealth = {
      engines: (["ffmpeg", "ffprobe"] as const).map(kind => ({
        kind, path: "D:/Tools/" + kind + ".exe", canStart: true, exists: true,
        version: null, cpuOnly: null, acceleration: null, detail: "",
      })),
      model: { state: "invalid", path: "D:/Models/MoGe", detail: "" },
    };
    await show("media", health);
    expect(entry("ffmpeg").textContent).toContain("随应用安装");
    expect(entry("ffmpeg").textContent).toContain("D:/Tools/ffmpeg.exe");
    expect(entry("ffmpeg").textContent).toContain("D:/Tools/ffprobe.exe");
    await click(button("深度与法线"));
    expect(entry("moge").textContent).toContain("异常");
    expect(entry("moge").textContent).toContain("D:/Models/MoGe");
    await show("media", { ...health, model: { state: "ready", path: "D:/Models/MoGe", detail: "" } });
    expect(entry("moge").textContent).toContain("随应用安装");
    await act(async () => { button("深度与法线").dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true })); });
    expect(document.activeElement).toBe(button("存储与依赖"));
    expect(host.querySelector("details")?.open).toBe(false);
  });

  it("keeps AI installation unavailable when its hardware entry is absent", async () => {
    catalog.items = catalog.items.filter(part => part.id !== "sam");
    await show("sam");
    expect(button("添加").disabled).toBe(true);
    expect(entry("sam").textContent).toContain("无法确认硬件是否兼容");
    expect(api.manageModel).not.toHaveBeenCalled();
  });

  it("blocks unknown and unsupported hardware including partial and damaged installs until an explicit recheck", async () => {
    item("flashsfm").partial = MiB;
    item("vggt-mu").invalid = true;
    Object.assign(item("flashsfm").compatibility, { state: "unknown", reason: "COMPONENT_GPU_UNKNOWN" });
    Object.assign(item("vggt-mu").compatibility, { state: "unsupported", reason: "COMPONENT_NVIDIA_REQUIRED" });
    await show("sfm");
    expect(entry("flashsfm").textContent).toContain("尚未确认显卡");
    expect(entry("vggt-mu").textContent).toContain("NVIDIA");
    expect(button("继续", entry("flashsfm")).disabled).toBe(true);
    expect(button("修复", entry("vggt-mu")).disabled).toBe(true);
    for (const id of ["flashsfm", "vggt-mu"] as const) {
      expect(button("导入离线包", entry(id)).disabled).toBe(true);
      expect(await manageComponent(id, "install")).toBe(false);
      expect(await manageComponent(id, "import")).toBe(false);
    }
    expect(api.open).not.toHaveBeenCalled();
    expect(api.confirm).not.toHaveBeenCalled();
    item("flashsfm").compatibility = part("flashsfm").compatibility;
    await click(button("重新检测"));
    expect(api.invoke).toHaveBeenCalledWith("component_catalog", { refresh: true });
    expect(button("继续", entry("flashsfm")).disabled).toBe(false);
    expect(button("修复", entry("vggt-mu")).disabled).toBe(true);
  });

  it("does not advertise unpublished packages or fabricate zero-byte sizes", async () => {
    localStorage.setItem("ooo-splat-language", "en");
    Object.assign(item("instantgs"), { available: false, online: false, downloadBytes: 0, installedBytes: 0 });
    item("gpu-runtime").partial = MiB;
    await show("train");
    expect(entry("instantgs").textContent).toContain("About InstantGS");
    expect(entry("instantgs").textContent).toContain("Not yet available");
    expect(entry("instantgs").textContent).not.toContain("0 B");
    expect(entry("instantgs").querySelector("button")).toBeNull();
    expect(entry("instantgs").querySelector("progress")).toBeNull();
    expect(await manageComponent("instantgs", "import")).toBe(false);
  });

  it("replaces a rejected card's measurements and offline permission together on recheck", async () => {
    const runtime = item("gpu-runtime");
    runtime.online = false;
    const reason = "COMPONENT_COMPUTE_UNSUPPORTED";
    runtime.compatibility = {
      state: "unsupported", reason, compatibleGpus: [],
      requirements: { computeCapability: "8.6", validatedProfile: { driver: "616.92", vramMiB: 8192 } },
      detectedGpus: [{ localDeviceId: "old-card", computeCapability: "8.9", driver: "617.00", vramMiB: 24576, reason }],
    };
    await show("train");
    const engine = entry("instantgs");
    expect(engine.textContent).toContain("当前显卡不支持此组件");
    expect(engine.textContent).not.toMatch(/8\.9|8\.6|CUDA 计算能力/);
    expect(engine.textContent).toContain("改用内置方案（Brush）");
    expect(button("导入离线包", engine).disabled).toBe(true);
    expect(await manageComponent("instantgs", "import")).toBe(false);
    expect(api.open).not.toHaveBeenCalled();
    runtime.compatibility = { ...part("gpu-runtime").compatibility, compatibleGpus: ["new-card"] };
    await click(button("重新检测"));
    expect(engine.querySelector(".part-detected, .part-guidance, .part-warning")).toBeNull();
    expect(engine.textContent).not.toMatch(/8\.9|24 GiB|需下载/);
    expect(button("导入离线包", engine).disabled).toBe(false);
    expect(actions()).toEqual([]);
  });

  it("offers an offline update for a valid older build and never charges for the installed runtime", async () => {
    Object.assign(item("gpu-runtime"), loaded, { online: false });
    Object.assign(item("instantgs"), loaded, { online: false, installedVersion: "1.0", updateRequired: true, usable: false });
    await show("train");
    const engine = entry("instantgs");
    expect(engine.textContent).toContain("可更新");
    expect(engine.textContent).toContain("当前版本不支持所选显卡");
    expect(engine.textContent).not.toMatch(/修复|同时安装 GPU Runtime/);
    expect(button("更新", engine).disabled).toBe(false);
    expect(button("卸载", engine).disabled).toBe(false);
  });

  it("drops stale install permission on failed rechecks, retaining model removal and explicit retry", async () => {
    const dino = model("dino", { state: "invalid" });
    api.models.mockReturnValue({ items: [dino] });
    await show("dino");
    expect(button("添加").disabled).toBe(false);
    api.invoke.mockRejectedValueOnce("COMPONENT_STORAGE");
    await click(button("重新检测"));
    expect(host.querySelector("[role=alert]")?.textContent).toContain("无法读取组件信息");
    expect(button("添加").disabled).toBe(true);
    await click(entry("dino").querySelector<HTMLButtonElement>(".part-remove")!);
    expect(api.manageModel).toHaveBeenCalledWith(dino, "remove");
    expect(await manageComponent("flashsfm", "install")).toBe(false);
    await click(button("重新检测"));
    expect(button("添加").disabled).toBe(false);
    expect(host.querySelector("[role=alert]")).toBeNull();
  });

  it("distinguishes incompatible installed engines from a missing runtime and explains the validated profile", async () => {
    Object.assign(item("gpu-runtime"), loaded);
    Object.assign(item("instantgs"), loaded, { usable: false });
    Object.assign(item("instantgs").compatibility, {
      state: "unsupported", reason: "COMPONENT_DRIVER_UNVALIDATED",
      requirements: { computeCapability: "8.6", validatedProfile: { driver: "616.92", vramMiB: 8192 } },
    });
    await show("train");
    expect(entry("instantgs").textContent).toContain("当前设备不支持");
    expect(entry("instantgs").textContent).not.toContain("缺少依赖");
    expect(entry("instantgs").textContent).toContain("显卡驱动版本");
    expect(entry("instantgs").textContent).not.toContain("需要修复");
    expect(button("卸载", entry("instantgs")).disabled).toBe(false);
  });
});

describe("desktop component management", () => {
  it("reserves the operation before approval and allows only one request at a time", async () => {
    let approve!: (value: boolean) => void;
    api.confirm.mockImplementationOnce(() => new Promise<boolean>(resolve => { approve = resolve; }));
    await show("sfm");
    await click(button("下载", entry("flashsfm")));
    expect(button("下载", entry("vggt-mu")).disabled).toBe(true);
    expect(await manageComponent("flashsfm", "install")).toBe(false);
    expect(await manageComponent("instantgs", "import")).toBe(false);
    expect(api.confirm).toHaveBeenCalledOnce();
    expect(api.open).not.toHaveBeenCalled();
    expect(actions()).toEqual([]);
    await act(async () => { approve(true); });
    expect(actions()).toEqual([{ id: "flashsfm", action: "install" }]);
    expect(button("下载", entry("vggt-mu")).disabled).toBe(false);
  });

  it("accounts for missing and reused dependencies, disk space and declined confirmation", async () => {
    catalog.freeBytes = 9 * MiB;
    await show("train");
    expect(entry("instantgs").textContent).toContain("共享运行库，其他引擎可复用");
    expect(entry("instantgs").textContent).toContain("本次下载 · GPU Runtime 2 MiB + InstantGS 2 MiB");
    expect(entry("instantgs").textContent).toContain("需下载 4 MiB");
    expect(entry("instantgs").textContent).toContain("安装文件 6 MiB");
    expect(entry("instantgs").textContent).toContain("所需空间 10 MiB");
    expect(entry("instantgs").textContent).toContain("空间不足");
    expect(button("下载", entry("instantgs")).disabled).toBe(true);
    expect(button("导入离线包", entry("instantgs")).disabled).toBe(true);
    Object.assign(item("gpu-runtime"), loaded);
    await click(button("重新检测"));
    expect(entry("instantgs").textContent).toContain("需下载 2 MiB");
    expect(entry("instantgs").querySelector(".part-packages")).toBeNull();
    api.confirm.mockResolvedValueOnce(false);
    await click(button("下载", entry("instantgs")));
    const message = api.confirm.mock.calls[0][0];
    for (const line of ["InstantGS", "复用已安装的 GPU Runtime", "需下载 2 MiB", "所需空间 5 MiB", "可用空间 9 MiB"]) {
      expect(message).toContain(line);
    }
    expect(actions()).toEqual([]);
    expect(api.listen).not.toHaveBeenCalled();
  });

  it("shows complete archives for offline import and only the remaining bytes for online transfers", async () => {
    Object.assign(item("gpu-runtime"), { partial: MiB, requiredBytes: 4 * MiB });
    await show("sfm");
    const flash = entry("flashsfm");
    expect(flash.textContent).toContain("本次下载 · GPU Runtime 1 MiB + FlashSfM 2 MiB");
    expect(flash.textContent).toContain("需下载 3 MiB");
    item("flashsfm").online = false;
    await click(button("重新检测"));
    const files = "所需离线包 · gpu-runtime.ooc 2 MiB + flashsfm.ooc 2 MiB";
    expect(flash.textContent).toContain(files);
    expect(flash.textContent).not.toMatch(/本次下载|需下载/);
    expect(flash.querySelector(".part-state")?.textContent).toBe("未安装");
    expect(flash.querySelector("progress")).toBeNull();
    expect(flash.querySelector(".part-primary")).toBe(button("导入离线包", flash));
    expect(flash.textContent).toContain("下载文件合计 4 MiB");
    api.confirm.mockResolvedValueOnce(false);
    await click(button("导入离线包", flash));
    expect(api.confirm.mock.calls[0][0]).toContain(files);
    expect(api.confirm.mock.calls[0][0]).not.toContain("需下载");
    Object.assign(item("gpu-runtime"), loaded, { partial: 0 });
    await click(button("重新检测"));
    expect(flash.textContent).toContain("复用已安装的 GPU Runtime");
    expect(flash.textContent).toContain("所需离线包 · flashsfm.ooc 2 MiB");
    expect(flash.textContent).not.toContain("gpu-runtime.ooc");
    expect(actions()).toEqual([]);
  });

  it("repairs just the missing dependency and credits its partial transfer only once", async () => {
    Object.assign(item("instantgs"), loaded, { usable: false });
    Object.assign(item("gpu-runtime"), { partial: MiB, requiredBytes: 4 * MiB });
    await show("train");
    expect(entry("instantgs").textContent).toContain("需下载 1 MiB");
    expect(entry("instantgs").textContent).toContain("安装文件 3 MiB");
    expect(entry("instantgs").textContent).toContain("所需空间 4 MiB");
    Object.assign(item("gpu-runtime"), { partial: 0, requiredBytes: 5 * MiB });
    await click(button("重新检测"));
    expect(entry("instantgs").textContent).toContain("缺少依赖");
    await click(button("修复", entry("instantgs")));
    expect(actions()).toEqual([{ id: "instantgs", action: "install" }]);
    expect(api.confirm.mock.calls[0][0]).toContain("同时安装 GPU Runtime");
  });

  it("does not import a package if its dependency is missing, ineligible or unavailable", async () => {
    Object.assign(item("gpu-runtime").compatibility, { state: "unknown", reason: "COMPONENT_VRAM_UNKNOWN" });
    await show("train");
    expect(entry("instantgs").textContent).toContain("无法读取显存");
    expect(button("导入离线包").disabled).toBe(true);
    expect(await manageComponent("instantgs", "import")).toBe(false);
    item("gpu-runtime").available = false;
    await click(button("重新检测"));
    expect(entry("instantgs").textContent).toContain("未开放");
    catalog.items = catalog.items.filter(value => value.id !== "gpu-runtime");
    await click(button("重新检测"));
    expect(await manageComponent("instantgs", "import")).toBe(false);
    expect(api.open).not.toHaveBeenCalled();
    expect(actions()).toEqual([]);
  });

  it("does not treat unreadable storage as unlimited and recovers from a failed transfer", async () => {
    catalog.freeBytes = null;
    await show("train");
    expect(host.textContent).toContain("无法读取可用空间");
    expect(button("下载", entry("instantgs")).disabled).toBe(true);
    expect(await manageComponent("instantgs", "import")).toBe(false);
    catalog.freeBytes = 10 * MiB;
    await click(button("重新检测"));
    action = async () => { throw { code: "COMPONENT_NETWORK" }; };
    await click(button("下载", entry("instantgs")));
    expect(host.querySelector("[role=alert]")?.textContent).toContain("下载源暂时不可用");
    expect(api.unlisten).toHaveBeenCalledOnce();
    expect(button("下载", entry("instantgs")).disabled).toBe(false);
    action = async () => {};
    await click(button("下载", entry("instantgs")));
    expect(host.querySelector("[role=alert]")).toBeNull();
  });

  it("requires the offline folder and approval for imports, and never downloads an offline-only dependency", async () => {
    item("gpu-runtime").online = false;
    await show("train");
    expect(entry("instantgs").textContent).toContain("未安装");
    expect(await manageComponent("instantgs", "install")).toBe(false);
    api.open.mockResolvedValueOnce(null);
    await click(button("导入离线包", entry("instantgs")));
    expect(api.confirm).not.toHaveBeenCalled();
    api.confirm.mockResolvedValueOnce(false);
    await click(button("导入离线包"));
    expect(actions()).toEqual([]);
    await click(button("导入离线包"));
    expect(api.open).toHaveBeenCalledWith({ directory: true, multiple: false,
      title: expect.stringContaining("gpu-runtime.ooc, instantgs.ooc") });
    expect(api.confirm.mock.calls[0][0]).toContain("同时安装 GPU Runtime");
    expect(api.invoke).toHaveBeenCalledWith("import_component_packages", {
      ids: ["gpu-runtime", "instantgs"], path: "D:/Offline", expectedRoot: catalog.root,
    });
    expect(actions()).toEqual([]);
    expect(api.unlisten).toHaveBeenCalledOnce();
  });

  it("retains progress across navigation, pauses, reloads partial bytes and resumes", async () => {
    let stop!: () => void;
    action = () => new Promise((_, reject) => { stop = () => reject("CANCELLED"); });
    await show("sfm");
    await click(button("下载", entry("flashsfm")));
    try {
      expect(api.listen).toHaveBeenCalledWith("component-progress", expect.any(Function));
      const progress = (payload: ComponentProgress) => act(async () => { api.listen.mock.calls[0][1]({ payload }); });
      await progress({ id: "instantgs", received: 55, total: 100 });
      expect(entry("flashsfm").querySelector("progress")?.value).toBe(0);
      await click(button("模型训练"));
      await progress({ id: "gpu-runtime", received: MiB, total: 2 * MiB });
      expect(button("相机重建").textContent).toContain("25% · GPU Runtime");
      expect(button("下载", entry("instantgs")).disabled).toBe(true);
      await act(async () => root.render(null));
      await progress({ id: "flashsfm", received: MiB, total: 2 * MiB });
      await show("sfm");
      expect(entry("flashsfm").querySelector("progress")?.value).toBe(3 * MiB);
      expect(entry("flashsfm").querySelector("progress")?.max).toBe(4 * MiB);
      expect(button("相机重建").textContent).toContain("75% · FlashSfM");
      await click(button("暂停"));
      expect(api.invoke).toHaveBeenCalledWith("pause_component", { id: "flashsfm" });
      Object.assign(item("gpu-runtime"), loaded);
      item("flashsfm").partial = MiB;
    } finally {
      await act(async () => { stop?.(); });
    }
    expect(api.unlisten).toHaveBeenCalledOnce();
    expect(host.querySelector("[role=alert]")).toBeNull();
    expect(entry("flashsfm").textContent).toContain("需下载 1 MiB");
    action = async () => { Object.assign(item("flashsfm"), loaded, { partial: 0 }); Object.assign(item("gpu-runtime"), loaded); };
    await click(button("继续", entry("flashsfm")));
    expect(actions()).toEqual(Array(2).fill({ id: "flashsfm", action: "install" }));
    expect(entry("flashsfm").textContent).toContain("已安装");
  });

  it("uses install for an update or repair and needs approval to remove a local engine", async () => {
    item("flashsfm").installedVersion = "1.0";
    item("vggt-mu").invalid = true;
    await show("sfm");
    await click(button("更新", entry("flashsfm")));
    await click(button("修复", entry("vggt-mu")));
    api.confirm.mockResolvedValueOnce(false);
    await click(button("卸载", entry("flashsfm")));
    expect(actions()).toEqual([{ id: "flashsfm", action: "install" }, { id: "vggt-mu", action: "install" }]);
    await click(button("卸载", entry("flashsfm")));
    expect(actions().at(-1)).toEqual({ id: "flashsfm", action: "remove" });
  });

  it("protects a shared runtime in use and confirms folder maintenance independently of install eligibility", async () => {
    Object.assign(item("gpu-runtime"), loaded);
    Object.assign(item("instantgs"), loaded);
    item("vggt-mu").partial = MiB;
    Object.assign(item("gpu-runtime").compatibility, { state: "unknown", reason: "COMPONENT_COMPUTE_UNKNOWN" });
    await show("shared");
    await click(host.querySelector("summary")!);
    expect(entry("gpu-runtime").textContent).toContain("InstantGS");
    expect(button("卸载").disabled).toBe(true);
    expect(await manageComponent("gpu-runtime", "remove")).toBe(false);
    api.open.mockResolvedValueOnce("D:/Empty");
    await click(button("迁移目录"));
    expect(api.open).toHaveBeenCalledWith({ directory: true, multiple: false, title: expect.stringContaining("空文件夹") });
    expect(api.confirm.mock.calls[0][0]).toContain("D:/Empty");
    expect(api.confirm.mock.calls[0][0]).toContain("未完成的下载不会迁移");
    expect(host.textContent).toContain("已迁移至新目录");
    await click(button("清理闲置"));
    expect(host.textContent).toContain("已完成闲置文件清理");
    expect(actions()).toEqual([
      { id: "gpu-runtime", action: "move", path: "D:/Empty" }, { id: "gpu-runtime", action: "cleanup" },
    ]);
  });

  it("keeps the previous folder and explains a rejected destination", async () => {
    await show("shared");
    action = async () => { throw { code: "COMPONENT_INVALID" }; };
    await click(button("迁移目录"));
    expect(host.querySelector("[role=alert]")?.textContent).toContain("独立的空目录");
    expect(host.textContent).toContain(catalog.root);
    expect(host.textContent).not.toContain("已迁移至新目录");
    expect(button("迁移目录").disabled).toBe(false);
  });
});
