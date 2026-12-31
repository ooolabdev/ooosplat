// @vitest-environment jsdom
import { act, useEffect } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { GenerationHardwarePanel, HistoricalHardwarePanel, deviceSelection } from "../components/GenerationHardwarePanel";
import { LanguageProvider } from "../i18n";
import * as backend from "../lib/backend";
import { withGeometryProgress, type GeometryCheckChannel, type GeometryCheckStage } from "../lib/geometryCheck";
import type { GeometryCapabilityStatus, GeometryCapabilityViews, GpuDeviceOption, GpuSelection, HardwareSettingsView } from "../types/pipeline";
import { createGenerationDraft } from "./taskWorkspace";
import { useGenerationHardware } from "./useGenerationHardware";

const devices: GpuDeviceOption[] = [0, 1].map(index => ({
  localDeviceId: `gpu-${index}`, name: "Twin GPU", vendor: "NVIDIA", deviceKind: "discreteGpu", adapterIndex: index,
  totalMemoryMb: 8192, driver: "test", colmapCompatible: true, colmapGpuIndex: index, recommended: !index,
  selectionConfidence: "pciIdentity", duplicateModel: true,
}));
const hardware: HardwareSettingsView = {
  geometryTargets: { "gpu-0": "gpu", "gpu-1": "inferenceOnly" },
  settings: { defaultGpu: null, askOnMultipleGpus: true },
  inventory: { devices, recommendedDeviceId: "gpu-0" },
};
const ready = { state: "gpu", reason: null } as const;
const model = { state: "ready", provider: "gpu", gpuCompute: true, path: "model", detail: "" } as const;

// Exercise the actual Tauri Channel ordering/cleanup and both production IPC
// wrappers. Only the desktop's invocation and callback registry are simulated.
type Message = { index: number; message: GeometryCheckStage } | { index: number; end: true };
type Request = {
  selection: GpuSelection;
  normalsOnly?: boolean;
  refresh: boolean;
  onProgress: GeometryCheckChannel;
};
const callbacks = new Map<number, (message: Message) => void>();
const requests: Array<Request & {
  stage: (stage: GeometryCheckStage) => void;
  finish: (result: GeometryCapabilityStatus | GeometryCapabilityViews) => void;
  reject: (error: Error) => void;
}> = [];
const invoke = vi.fn((command: string, args: Request) => {
  if (command !== "check_geometry_capability" && command !== "check_geometry_capabilities") throw Error(command);
  const deliver = callbacks.get(args.onProgress.id)!;
  let index = 0;
  return new Promise<GeometryCapabilityStatus | GeometryCapabilityViews>((resolve, reject) => {
    requests.push({
      ...args, reject,
      stage: message => deliver({ index: index++, message }),
      finish: value => { deliver({ index, end: true }); resolve(value); },
    });
  });
});
let host: HTMLDivElement, root: Root;
let current: ReturnType<typeof useGenerationHardware>;
let inventory: HardwareSettingsView;
let renders: number;
type Props = { card?: number; assisted?: boolean; alpha?: boolean; idle?: boolean; history?: boolean };
function Harness({ card = 0, assisted = false, alpha = false, idle = true, history = false }: Props) {
  renders++;
  const gpu = deviceSelection(devices[card]);
  const draft = { ...createGenerationDraft(1), gpuSelection: gpu, geometryAssistanceEnabled: assisted,
    imageSequence: { width: 320, height: 240, hasAlpha: alpha, imageCount: 30, requiresLargeSequenceConfirmation: false } };
  current = useGenerationHardware(history ? null : draft, idle, false, history ? [gpu] : [], alpha);
  useEffect(() => { void current.initialize(); }, [current.initialize]);
  if (history) return <HistoricalHardwarePanel completed={false} savedSelection={gpu} geometryCapability={current.capabilityFor(gpu)}
    onGeometryRefresh={current.refresh} normalsOnly={alpha} active={!idle} />;
  return <GenerationHardwarePanel hardware={current.hardware} selection={gpu} status={null} statusId="assistance"
    capability={current.capability} check={current.selectedCapability?.check} checking={current.selectedCapability?.checking}
    modelState={current.model.state} normalsOnly={current.onlyNormals} onSelect={vi.fn()} onRefresh={current.refresh} disabled={!idle} />;
}
const show = (props: Props = {}) => act(async () => root.render(<LanguageProvider><Harness {...props} /></LanguageProvider>));
const detail = () => host.querySelector("#assistance")?.textContent;
const timer = () => host.querySelector('[role="timer"]');
const retry = () => host.querySelector<HTMLButtonElement>(".hardware-check-again")!;
const tick = (ms: number) => act(async () => { vi.advanceTimersByTime(ms); });

beforeEach(() => {
  let id = 0;
  renders = 0;
  callbacks.clear();
  requests.length = 0;
  invoke.mockClear();
  vi.useFakeTimers({ toFake: ["performance", "setInterval", "clearInterval"] });
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("__TAURI_INTERNALS__", {
    invoke,
    transformCallback: (callback: (message: Message) => void) => { callbacks.set(++id, callback); return id; },
    unregisterCallback: (value: number) => callbacks.delete(value),
  });
  vi.spyOn(backend, "checkEngines").mockResolvedValue([]);
  vi.spyOn(backend, "checkGeometryModel").mockResolvedValue(model);
  inventory = hardware;
  vi.spyOn(backend, "getGpuSettings").mockImplementation(async (_refresh, request?: { onProgress: { id: number } }) => {
    if (request) callbacks.get(request.onProgress.id)?.({ index: 0, end: true });
    return inventory;
  });
  vi.spyOn(backend, "cancelGeometryCapability").mockResolvedValue();
  localStorage.setItem("ooo-splat-language", "zh-CN");
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  localStorage.clear();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("uses the one inventory and no workers, timers or extra IPC on rapid selection and toggling", async () => {
  await show();
  expect(detail()).toContain("预计支持 GPU 加速");
  await show({ card: 1 });
  expect(detail()).toContain("运行时确认");
  await show({ card: 1, assisted: true, alpha: true });
  expect(detail()).toContain("预计支持 GPU 加速");
  await show({ assisted: true });
  const count = renders;
  await tick(60_000);
  expect(renders).toBe(count);
  expect(timer()).toBeNull();
  expect(backend.getGpuSettings).toHaveBeenCalledOnce();
  expect(backend.checkGeometryModel).toHaveBeenCalledOnce();
  expect(requests).toHaveLength(0);
  expect(backend.cancelGeometryCapability).not.toHaveBeenCalled();
  expect(callbacks.size).toBe(0);
});

it("distinguishes a CPU-only pack from actual CPU execution in both languages", async () => {
  vi.mocked(backend.checkGeometryModel).mockResolvedValue({ ...model, provider: "cpu" });
  await show();
  expect(detail()).toContain("CPU 可用");
  expect(detail()).not.toContain("将使用");
  await act(async () => root.render(null));
  localStorage.setItem("ooo-splat-language", "en");
  await show();
  expect(detail()).toContain("CPU available");
  expect(requests).toHaveLength(0);
});

it("shows a provisional Metal estimate and leaves a saved assistance choice untouched", async () => {
  inventory = { ...hardware, inventory: { ...hardware.inventory, devices: [devices[0]] },
    appleSilicon: { unifiedMemoryMb: 16384 } };
  await show({ assisted: true, alpha: true });
  expect(detail()).toContain("预计支持 GPU 加速");
  expect(detail()).not.toContain("检测超时");
  expect(requests).toHaveLength(0);
});

it("does not conflate an unknown route with missing resources", async () => {
  vi.mocked(backend.checkGeometryModel).mockResolvedValueOnce({ ...model, state: "deferred" });
  await show({ assisted: true });
  expect(detail()).toContain("运行时确认");
  expect(detail()).not.toContain("不完整");
  await act(async () => retry().click());
  expect(detail()).toContain("预计支持 GPU 加速");
  expect(backend.getGpuSettings).toHaveBeenCalledOnce();
  expect(requests).toHaveLength(0);
});

it("keeps a legacy host or a failed progress registration from blocking the check or leaking callbacks", async () => {
  const report = vi.fn();
  const run = vi.fn(async (_channel?: GeometryCheckChannel) => ready);
  expect(await withGeometryProgress(report, run)).toBe(ready);
  expect(run.mock.calls[0][0]?.id).toBeDefined();
  expect(callbacks.size).toBe(0);
  vi.stubGlobal("__TAURI_INTERNALS__", { transformCallback: () => { throw Error("bridge unavailable"); } });
  expect(await withGeometryProgress(report, run)).toBe(ready);
  expect(run.mock.calls[1]).toEqual([]);
  expect(report).not.toHaveBeenCalled();
});

it("detaches the UI when a result precedes the last ordered Channel messages", async () => {
  const report = vi.fn();
  let deliver!: (message: Message) => void;
  const result = await withGeometryProgress(report, async channel => {
    deliver = callbacks.get(channel!.id)!;
    deliver({ index: 0, message: "inferenceWebgpu" });
    return ready;
  });
  expect(result).toBe(ready);
  deliver({ index: 2, end: true });
  deliver({ index: 1, message: "inferenceCpu" });
  expect(report.mock.calls).toEqual([["inferenceWebgpu"]]);
  expect(callbacks.size).toBe(0);
});

it("retries a failed resource check without using the diagnostic channel or enumerating GPUs", async () => {
  vi.mocked(backend.checkGeometryModel).mockRejectedValueOnce(Error("rejected invocation"))
    .mockResolvedValueOnce({ ...model, state: "invalid" });
  await show();
  expect(detail()).toContain("辅助检测未完成");
  await act(async () => retry().click());
  expect(detail()).toContain("模型资源不完整");
  await act(async () => retry().click());
  expect(detail()).toContain("预计支持 GPU 加速");
  expect(backend.getGpuSettings).toHaveBeenCalledOnce();
  expect(vi.mocked(backend.checkGeometryModel).mock.calls).toEqual([[false], [true], [true]]);
  expect(requests).toHaveLength(0);
  expect(callbacks.size).toBe(0);
});

it("uses the saved continuation target and never suggests changing a frozen choice", async () => {
  await show({ history: true, card: 1 });
  expect(host.textContent).toContain("运行时确认");
  expect(host.textContent).not.toContain("普通训练");
  await show({ history: true, card: 1, alpha: true });
  expect(host.textContent).toContain("预计支持 GPU 加速");
  await act(async () => root.render(null));
  expect(backend.cancelGeometryCapability).not.toHaveBeenCalled();
  expect(requests).toHaveLength(0);
  expect(callbacks.size).toBe(0);
  expect(vi.getTimerCount()).toBe(0);
});
