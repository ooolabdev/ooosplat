// @vitest-environment jsdom
import { act, useEffect, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { deviceSelection, GenerationHardwarePanel } from "../components/GenerationHardwarePanel";
import { LanguageProvider } from "../i18n";
import { getGpuSettings } from "../lib/backend";
import type { GpuProbeProgress, GpuProbeReply, GpuProbeRequest } from "../lib/gpuProbe";
import type { ColmapAccelerationStatus, GpuDeviceOption, HardwareSettingsView } from "../types/pipeline";
import { createGenerationDraft } from "./taskWorkspace";
import { useGenerationHardware } from "./useGenerationHardware";

const mocks = vi.hoisted(() => ({
  checkEngines: vi.fn().mockResolvedValue([]),
  checkGeometryModel: vi.fn().mockResolvedValue({ state: "notConfigured", path: null }),
}));
vi.mock("../lib/backend", async original => ({
  ...await original<typeof import("../lib/backend")>(), ...mocks,
}));

const devices: GpuDeviceOption[] = ["Intel UHD", "NVIDIA RTX"].map((name, index) => ({
  localDeviceId: `gpu-${index}`, name, vendor: index ? "NVIDIA" : "Intel",
  deviceKind: index ? "discreteGpu" : "integratedGpu", adapterIndex: 0,
  totalMemoryMb: null, driver: "1", colmapCompatible: false, colmapGpuIndex: null,
  recommended: index === 0, selectionConfidence: "pciIdentity", duplicateModel: false,
}));
const view: HardwareSettingsView = {
  inventory: { devices, recommendedDeviceId: devices[0].localDeviceId },
  settings: { defaultGpu: null, askOnMultipleGpus: true },
};
const progress = (stages: GpuProbeProgress["stages"], extra?: Partial<GpuProbeProgress>): GpuProbeProgress =>
  ({ attempt: 7, cached: false, names: [], stages, ...extra });
const calls: Array<{
  args: GpuProbeRequest & { refresh: boolean };
  resolve: (reply: GpuProbeReply) => void;
  reject: (error: unknown) => void;
}> = [];
let root: Root;
let container: HTMLDivElement;
let hardware: ReturnType<typeof useGenerationHardware>;
const unregister = vi.fn();

function Harness({ fallback = null }: { fallback?: ColmapAccelerationStatus | null }) {
  const [draft, setDraft] = useState(() => createGenerationDraft(1));
  hardware = useGenerationHardware(draft, false, false);
  useEffect(() => { void hardware.initialize(); }, [hardware.initialize]);
  return <LanguageProvider><GenerationHardwarePanel
    hardware={hardware.hardware} probe={hardware.probe} selection={hardware.selection}
    onSelect={gpuSelection => setDraft({ ...draft, gpuSelection })} onRefresh={hardware.refresh}
    status={fallback} checking={false} statusId="geometry" normalsOnly={false}
  /></LanguageProvider>;
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval", "performance"] });
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("__TAURI_INTERNALS__", {
    transformCallback: () => calls.length + 1,
    unregisterCallback: unregister,
    invoke: (command: string, args: GpuProbeRequest & { refresh: boolean }) => {
      expect(command).toBe("get_gpu_settings");
      return new Promise<GpuProbeReply>((resolve, reject) => { calls.push({ args, resolve, reject }); });
    },
  });
  localStorage.setItem("ooo-splat-language", "en");
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  localStorage.clear();
  calls.length = 0;
  vi.clearAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});
const start = () => act(async () => root.render(<Harness />));
const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const trigger = () => container.querySelector<HTMLButtonElement>('[role="combobox"]')!;
const retryButton = () => container.querySelector<HTMLButtonElement>(".gpu-probe-issue button")!;

it("keeps old settings calls on the original wire format without a progress channel", async () => {
  const response = getGpuSettings(true);
  expect(calls[0].args).toEqual({ refresh: true });
  calls[0].resolve(view);
  expect(await response).toEqual(view);
});

it("releases the optional channel on a plain legacy reply and on unmount", async () => {
  await start();
  await act(async () => calls[0].resolve(view));
  expect(unregister).toHaveBeenCalledWith(1);
  await act(async () => hardware.refresh());
  const lateEvent = calls[1].args.onProgress.onmessage;
  await act(async () => root.render(null));
  expect(unregister).toHaveBeenCalledWith(2);
  await advance(0);
  expect(vi.getTimerCount()).toBe(0);
  await act(async () => {
    lateEvent(progress({ colmap: "checking" }));
    calls[1].resolve(view);
  });
  expect(container.textContent).toBe("");
});

it("rejects a late final reply when the background webview has throttled its timer", async () => {
  await start();
  const now = vi.spyOn(performance, "now").mockReturnValue(10_001);
  try {
    await act(async () => calls[0].resolve(view));
    expect(trigger().disabled).toBe(true);
    expect(container.textContent).toContain("GPU detection · Check timed out");
    expect(hardware.selectionFor(createGenerationDraft(1))).toBeUndefined();
  } finally {
    now.mockRestore();
  }
});

it("labels cached names, shows the pending source at three seconds and preserves an explicit early choice", async () => {
  await start();
  const event = calls[0].args.onProgress.onmessage;
  await act(async () => event(progress({ brush: "checking", colmap: "checking" }, { cached: true, names: ["Old GPU"] })));
  expect(container.textContent).toContain("Previous result, awaiting verification · Old GPU");
  expect(trigger().disabled).toBe(true);
  expect(hardware.hardware).toBeNull();
  await act(async () => event(progress({ brush: "ready", system: "ready", colmap: "checking" },
    { names: devices.map(device => device.name), partial: view.inventory })));
  expect(container.textContent).toContain("Detected · Intel UHD, NVIDIA RTX");
  expect(container.textContent).not.toContain("Old GPU");
  await advance(2_999);
  expect(container.querySelector('[role="timer"]')).toBeNull();
  await advance(1);
  expect(container.querySelector('[role="timer"]')?.textContent).toBe("3s");
  expect(container.textContent).toContain("Checked · Brush, System adapters");
  expect(container.textContent).toContain("Checking · COLMAP");
  expect(trigger().disabled).toBe(false);
  await act(async () => trigger().click());
  await act(async () => document.querySelector<HTMLElement>('[role="option"][data-device-id="gpu-1"]')!.click());
  expect(hardware.selection).toEqual(deviceSelection(devices[1]));
  expect(hardware.selectionFor({ ...createGenerationDraft(1), gpuSelection: hardware.selection })).toBeUndefined();
  await act(async () => calls[0].resolve({ ...view, probe: progress({ brush: "ready", colmap: "ready" }) }));
  expect(trigger().dataset.deviceId).toBe("gpu-1");
  expect(container.querySelector(".gpu-probe-status")).toBeNull();
  await advance(0);
  expect(vi.getTimerCount()).toBe(0);
});

it("times out stalled IPC at ten seconds and isolates both late progress and a late final reply after retry", async () => {
  await start();
  const lateEvent = calls[0].args.onProgress.onmessage;
  await act(async () => lateEvent(progress({ system: "ready", brush: "checking" })));
  await advance(10_000);
  expect(unregister).toHaveBeenCalledWith(1);
  expect(container.textContent).toContain("Brush · Check timed out");
  expect(container.textContent).not.toContain("No graphics devices found");
  expect(container.textContent).not.toContain("The selected GPU is unavailable");
  expect(hardware.selectionFor(createGenerationDraft(1))).toBeUndefined();
  const staleRetry = hardware.probe!.retry;
  await act(async () => { retryButton().click(); staleRetry("brush"); });
  expect(calls).toHaveLength(2);
  expect(calls[1].args).toMatchObject({ refresh: true, retry: { source: "brush", attempt: 7 } });
  expect(mocks.checkGeometryModel).toHaveBeenCalledTimes(1);
  const selected = { ...view, settings: { defaultGpu: deviceSelection(devices[1]), askOnMultipleGpus: false } };
  await act(async () => calls[1].resolve(selected));
  await act(async () => {
    lateEvent(progress({ brush: "failed" }, { names: ["stale"] }));
    calls[0].resolve(view);
    staleRetry("brush");
  });
  expect(calls).toHaveLength(2);
  expect(hardware.selection).toEqual(selected.settings.defaultGpu);
  expect(container.textContent).not.toContain("stale");
  expect(vi.getTimerCount()).toBe(0);
});

it("retains a confirmed GPU when an optional check times out and only requests that check again", async () => {
  localStorage.setItem("ooo-splat-language", "zh-CN");
  await start();
  await act(async () => calls[0].resolve({ ...view, probe: progress({ brush: "ready", colmap: "timeout" }) }));
  expect(trigger().dataset.deviceId).toBe("gpu-0");
  expect(container.textContent).toContain("COLMAP · 检测超时");
  expect(container.textContent).not.toContain("正在检测 COLMAP GPU 加速");
  expect(retryButton().textContent).toBe("重试 COLMAP");
  await act(async () => retryButton().click());
  expect(calls[1].args.retry).toEqual({ attempt: 7, source: "colmap" });
  expect(mocks.checkGeometryModel).toHaveBeenCalledTimes(1);
  expect(mocks.checkEngines).toHaveBeenCalledTimes(1);
  await act(async () => calls[1].resolve(view));
  expect(container.textContent).not.toContain("重试 COLMAP");
});

it("does not borrow a stale system acceleration while the selected GPU's identity check is incomplete", async () => {
  const fallback: ColmapAccelerationStatus = {
    backend: "gpu", detectionState: "ready", reasonCode: "gpuReady", reason: "", device: null,
    requirements: { minimumDriverVersion: "1", minimumComputeCapability: "1" },
  };
  await act(async () => root.render(<Harness fallback={fallback} />));
  await act(async () => calls[0].resolve({
    ...view, settings: { defaultGpu: deviceSelection(devices[1]), askOnMultipleGpus: true },
    probe: progress({ brush: "ready", nvidia: "timeout", cuda: "failed", colmap: "ready" }),
  }));
  expect(trigger().dataset.deviceId).toBe("gpu-1");
  expect(container.textContent).not.toContain("COLMAP GPU acceleration enabled");
  const buttons = [...container.querySelectorAll<HTMLButtonElement>(".gpu-probe-issue button")];
  expect(buttons.map(button => button.textContent)).toEqual(["Retry NVIDIA", "Retry CUDA"]);
  await act(async () => buttons[1].click());
  expect(calls[1].args.retry).toEqual({ attempt: 7, source: "cuda" });
});

it.each([
  ["empty", "No graphics devices found"],
  ["unsupported", "No supported training GPU"],
  ["failed", "Check failed"],
  ["timeout", "Check timed out"],
] as const)("distinguishes the %s state from an unconfirmed saved adapter", async (state, label) => {
  await start();
  await act(async () => calls[0].resolve({ probe: progress({ brush: state }) }));
  expect(container.textContent).toContain(label);
  expect(trigger().disabled).toBe(true);
  expect(container.textContent).not.toContain("The selected GPU is unavailable");
  expect(retryButton().disabled).toBe(false);
});

it("discards an in-flight scan when preferences were saved, including queued channel callbacks", async () => {
  await start();
  const late = calls[0].args.onProgress.onmessage;
  const saved = { ...view, settings: { defaultGpu: deviceSelection(devices[1]), askOnMultipleGpus: false } };
  await act(async () => hardware.adoptHardware(saved));
  await advance(0);
  expect(vi.getTimerCount()).toBe(0);
  await act(async () => {
    late(progress({ nvidia: "timeout" }));
    calls[0].resolve(view);
  });
  expect(hardware.probe).toBeUndefined();
  expect(hardware.hardware).toEqual(saved);
  expect(trigger().dataset.deviceId).toBe("gpu-1");
});

it("invalidates a failed refresh without replacing a missing saved identity with the recommended GPU", async () => {
  await start();
  const saved = { ...view, settings: { defaultGpu: deviceSelection(devices[1]), askOnMultipleGpus: false } };
  await act(async () => calls[0].resolve(saved));
  await act(async () => hardware.refresh());
  await act(async () => calls[1].reject(new Error("disconnected")));
  expect(hardware.selectionFor(createGenerationDraft(1))).toBeUndefined();
  expect(hardware.selection).toEqual(saved.settings.defaultGpu);
  expect(container.textContent).toContain("GPU detection · Check failed");
  await act(async () => retryButton().click());
  await act(async () => calls[2].resolve({ ...saved, inventory: { ...view.inventory, devices: [devices[0]] } }));
  expect(hardware.selectionFor(createGenerationDraft(1))).toBeUndefined();
  expect(trigger().dataset.deviceId).toBe("");
  expect(container.textContent).toContain("The selected GPU is unavailable");
});
