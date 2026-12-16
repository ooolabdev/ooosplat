// @vitest-environment jsdom

import { act, type ComponentProps, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { LanguageProvider } from "../i18n";
import * as backend from "../lib/backend";
import type { ColmapAccelerationStatus, DeviceGeometryCapability, GpuDeviceOption, HardwareSettingsView } from "../types/pipeline";
import { deviceSelection, GenerationGpuSelector, GenerationHardwarePanel, HistoricalHardwarePanel } from "./GenerationHardwarePanel";
import { SettingsDialog } from "./SettingsDialog";

const chip: GpuDeviceOption = {
  localDeviceId: "apple", name: "Apple M4 Pro", vendor: "Apple", deviceKind: "integratedGpu",
  adapterIndex: 0, totalMemoryMb: 8192, driver: null, colmapCompatible: false, colmapGpuIndex: null,
  recommended: true, selectionConfidence: "uniqueModel", duplicateModel: false,
};
const selection = deviceSelection(chip);
const oldSelection = { ...selection, localDeviceId: "previous" };
const mac: HardwareSettingsView = {
  settings: { defaultGpu: null, askOnMultipleGpus: true },
  inventory: { devices: [chip], recommendedDeviceId: chip.localDeviceId },
  appleSilicon: { unifiedMemoryMb: 24576 },
};
const noDevices = { ...mac, inventory: { devices: [], recommendedDeviceId: null } };
const multiple = { ...mac, inventory: { ...mac.inventory, devices: [chip, { ...chip, ...oldSelection, name: "Other GPU" }] } };
const status: ColmapAccelerationStatus = {
  backend: "cpu", detectionState: "unavailable", reasonCode: "macOsCpuOnly", reason: "CPU build", device: null,
  requirements: { minimumDriverVersion: "580", minimumComputeCapability: "7.5" },
};
const gpu = { state: "gpu", reason: null, inference: "webgpu", compute: "webgpu" } as const;
const current: DeviceGeometryCapability = {
  selection, deviceName: chip.name, views: { full: gpu, normalsOnly: { ...gpu, compute: null } }, checking: false,
};

let host: HTMLDivElement, root: Root;
beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  localStorage.setItem("ooo-splat-language", "zh-CN");
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  localStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const render = (content: ReactNode) => act(async () => root.render(<LanguageProvider>{content}</LanguageProvider>));
const renderPanel = (props: Partial<ComponentProps<typeof GenerationHardwarePanel>> = {}) =>
  render(<GenerationHardwarePanel hardware={mac} selection={selection} status={status} capability={gpu}
    statusId="assistance" normalsOnly={false} onSelect={vi.fn()} {...props} />);
const button = (text: string) => [...host.querySelectorAll("button")].find(item => item.textContent === text)!;
const assistance = () => host.querySelector("#assistance")!;

it("presents the actual chip, physical memory and three separate stages without a selector or an activation claim", async () => {
  await renderPanel();
  expect(host.querySelector("h2")?.textContent).toBe("硬件");
  expect(host.querySelector(".apple-device strong")?.textContent).toBe("Apple M4 Pro");
  expect(host.querySelector(".apple-device small")?.textContent).toBe("24 GB 统一内存");
  expect(host.querySelector('button, select, [role="combobox"], .lucide-chevron-down')).toBeNull();
  expect(host.textContent).not.toMatch(/推荐|集成显卡|显存|已开启|驱动|Compute Capability/);
  expect([...host.querySelectorAll("dl > div")].map(row => [
    row.querySelector("dt")?.textContent, row.querySelector("dd")?.textContent,
  ])).toEqual([["稀疏重建 COLMAP", "CPU"], ["模型训练 Brush", "GPU · Metal"], ["深度与法线辅助", "GPU 可用"]]);
  for (const icon of ["cpu", "scan-line", "box", "zap"]) expect(host.querySelector(".lucide-" + icon)).not.toBeNull();
  expect(assistance().textContent).toContain("开启后，推理和浮点抑制均可使用 GPU");
});

it("localizes capabilities, omits missing physical memory and leaves an unknown reconstruction backend pending", async () => {
  localStorage.setItem("ooo-splat-language", "en");
  const hardware = { ...mac, inventory: { ...mac.inventory, devices: [{ ...chip, name: "Apple M3 Max" }] } };
  await renderPanel({ hardware, status: null });
  expect(host.textContent).toContain("Apple M3 Max");
  expect(host.textContent).toContain("24 GB unified memory");
  expect(host.querySelector("dl dd")?.textContent).toBe("Checking");
  expect(assistance().textContent).toContain("GPU available");
  expect(assistance().textContent).toContain("inference and floater suppression can both use the GPU");
  for (const unifiedMemoryMb of [null, 0, -1, NaN]) {
    await renderPanel({ hardware: { ...hardware, appleSilicon: { unifiedMemoryMb } }, normalsOnly: true });
    expect(host.textContent).not.toMatch(/GB|VRAM|floater|Recommended|Integrated GPU/);
    expect(assistance().textContent).toContain("only normal assistance");
  }
});

it("does not present a cached COLMAP backend as confirmed during a transient failure", async () => {
  const onRefresh = vi.fn();
  const temporary = { ...status, backend: "gpu", detectionState: "temporarilyUnavailable" } as const;
  await renderPanel({ status: { ...temporary, reasonCode: "probeFailed" }, onRefresh });
  expect(host.querySelector("dl dd")?.textContent).toBe("不可用");
  expect(assistance().textContent).toContain("GPU 可用");
  await renderPanel({ status: { ...temporary, reasonCode: "probeTimeout" }, onRefresh });
  expect(host.querySelector("dl dd")?.textContent).toBe("检测超时");
  await act(async () => button("重新检测").click());
  expect(onRefresh).toHaveBeenCalledOnce();
});

it.each([
  ["cpu", "webgpu", "CPU + GPU", "推理使用 CPU，浮点抑制可使用 GPU", "仅 CPU"],
  ["webgpu", "cpu", "GPU + CPU", "推理可使用 GPU，浮点抑制使用 CPU", "GPU 可用"],
] as const)("identifies mixed inference %s and computation %s, with inference only for normals", async (inference, compute, result, detail, normals) => {
  const capability = { state: "mixed", reason: null, inference, compute } as const;
  const onRefresh = vi.fn();
  await renderPanel({ capability, onRefresh });
  expect(assistance().querySelector("dd")?.textContent).toBe(result);
  expect(assistance().textContent).toContain(detail);
  await act(async () => button("重新检测").click());
  expect(onRefresh).toHaveBeenCalledOnce();
  await renderPanel({ capability, normalsOnly: true });
  expect(assistance().querySelector("dd")?.textContent).toBe(normals);
  expect(assistance().textContent).not.toContain("浮点抑制");
});

it("distinguishes queued checks, active checks, CPU, timeouts and failure reasons, respecting the busy state", async () => {
  const onRefresh = vi.fn();
  await renderPanel({ capability: null, checking: false });
  expect(assistance().textContent).toContain("待检测");
  await renderPanel({ capability: null, checking: true, onRefresh });
  expect(assistance().textContent).toContain("检测中");
  expect(assistance().querySelector("button")).toBeNull();
  await renderPanel({ capability: { state: "cpu", reason: null }, onRefresh });
  expect(assistance().textContent).toContain("开启后，推理和浮点抑制均使用 CPU");
  expect(button("重新检测").disabled).toBe(false);
  await renderPanel({ capability: { state: "timeout", reason: "timeout" }, onRefresh, disabled: true });
  expect(assistance().textContent).toContain("检测超时");
  expect(button("重新检测").disabled).toBe(true);
  await renderPanel({ capability: { state: "unavailable", reason: "resources" }, onRefresh });
  expect(assistance().textContent).toContain("模型资源校验失败");
  await act(async () => button("重新检测").click());
  expect(onRefresh).toHaveBeenCalledOnce();
});

it("keeps the chip, reconstruction and Metal stages while only the optional resource state changes", async () => {
  const onRefresh = vi.fn();
  await renderPanel({ capability: gpu, checking: false, modelState: "checking", onRefresh });
  expect(assistance().textContent).toContain("正在检查辅助资源");
  expect(assistance().textContent).not.toContain("GPU 可用");
  expect(assistance().querySelector(".spin")).not.toBeNull();
  expect(assistance().querySelector("button")).toBeNull();
  await renderPanel({ capability: null, checking: true, modelState: "ready", onRefresh });
  expect(assistance().textContent).toContain("正在检测辅助能力");
  expect(assistance().textContent).not.toContain("正在检查辅助资源");
  await renderPanel({ capability: null, checking: false, modelState: "invalid", onRefresh });
  expect(assistance().textContent).toContain("辅助模型资源校验失败");
  expect(host.querySelector(".apple-device strong")?.textContent).toBe(chip.name);
  expect(host.querySelector("dl dd")?.textContent).toBe("CPU");
  expect(host.textContent).toContain("GPU · Metal");
  await act(async () => button("重新检测").click());
  expect(onRefresh).toHaveBeenCalledOnce();
});

it("requires host metadata and exactly one device even with an Apple model name", async () => {
  for (const hardware of [{ ...mac, appleSilicon: undefined }, { ...mac, appleSilicon: null }, multiple]) {
    await renderPanel({ hardware });
    expect(host.querySelector('[role="combobox"]')).not.toBeNull();
    expect(host.textContent).not.toMatch(/统一内存|Metal/);
  }
});

it("offers explicit repair of a stale selection without claiming the local chip or its capabilities", async () => {
  const onSelect = vi.fn(), onRefresh = vi.fn();
  for (const stale of [oldSelection, { ...selection, deviceKind: "discreteGpu" as const }, { ...selection, selectionConfidence: "ordered" as const }]) {
    await renderPanel({ selection: stale, onRefresh, onSelect });
    expect(host.querySelector(".apple-device, dl")).toBeNull();
    expect(assistance().textContent).toContain("无法确认所选显卡");
    expect(host.textContent).not.toMatch(/统一内存|Metal|GPU 可用/);
  }
  await act(async () => button("重新检测").click());
  expect(onRefresh).toHaveBeenCalledOnce();
  expect(onSelect).not.toHaveBeenCalled();
  await act(async () => button("选择 Apple M4 Pro").click());
  expect(onSelect).toHaveBeenCalledExactlyOnceWith(selection);
});

it("keeps an empty inventory or failed recheck recoverable without relying on a previous GPU result", async () => {
  const onRefresh = vi.fn();
  const unnamed = { ...mac, inventory: { ...mac.inventory, devices: [{ ...chip, name: " " }] } };
  for (const props of [{ hardware: noDevices }, { hardware: unnamed }, { capability: { state: "unavailable", reason: "unconfirmed" } as const }]) {
    await renderPanel({ ...props, onRefresh });
    expect(host.textContent).not.toMatch(/Apple|统一内存|Metal|GPU 可用/);
    expect(host.querySelectorAll("button")).toHaveLength(1);
    await act(async () => button("重新检测").click());
  }
  expect(onRefresh).toHaveBeenCalledTimes(3);
});

async function openSettings(hardware: HardwareSettingsView) {
  const read = vi.spyOn(backend, "getGpuSettings").mockResolvedValue(hardware);
  const save = vi.spyOn(backend, "setGpuSettings").mockResolvedValue(mac);
  const onHardwareSaved = vi.fn();
  await render(<SettingsDialog appearance={{ mode: "light", saving: false, failed: false, changeMode: async () => undefined }}
    preferences={null} telemetryBusy={false} showRuntimePanel={false} onTelemetryChange={vi.fn()}
    onRuntimePanelChange={vi.fn()} onClose={vi.fn()} onHardwareSaved={onHardwareSaved} />);
  await act(async () => host.querySelector<HTMLButtonElement>("#settings-tab-hardware")!.click());
  return { read, save, onHardwareSaved };
}

it.each([null, selection])("shows just the chip in settings without persisting the default %j", async defaultGpu => {
  const { save, onHardwareSaved } = await openSettings({ ...mac, settings: { ...mac.settings, defaultGpu } });
  const panel = host.querySelector('[role="tabpanel"]')!;
  expect(panel.querySelector("select, button, dl")).toBeNull();
  expect(panel.textContent).toContain("Apple M4 Pro");
  expect(panel.textContent).toContain("24 GB 统一内存");
  expect(panel.textContent).not.toMatch(/选择|默认|推荐|显卡/);
  expect(save).not.toHaveBeenCalled();
  expect(onHardwareSaved).not.toHaveBeenCalled();
});

it("rechecks missing hardware and saves a replacement default only on explicit selection", async () => {
  const { read, save, onHardwareSaved } = await openSettings(noDevices);
  expect(host.querySelector("#settings-panel-hardware select, .apple-device")).toBeNull();
  read.mockResolvedValueOnce({ ...mac, settings: { ...mac.settings, defaultGpu: oldSelection } });
  await act(async () => button("重新检测").click());
  expect(read).toHaveBeenLastCalledWith(true);
  expect(save).not.toHaveBeenCalled();
  expect(host.querySelector("#settings-panel-hardware select, .apple-device")).toBeNull();
  await act(async () => button("将 Apple M4 Pro 设为默认显卡").click());
  expect(save).toHaveBeenCalledExactlyOnceWith({ ...mac.settings, defaultGpu: selection });
  expect(onHardwareSaved).toHaveBeenCalledOnce();
  expect(host.querySelector(".apple-device strong")?.textContent).toBe(chip.name);
});

it("keeps the existing multi-GPU settings picker", async () => {
  const { save } = await openSettings(multiple);
  const picker = host.querySelector<HTMLSelectElement>("#settings-panel-hardware select")!;
  await act(async () => {
    picker.value = oldSelection.localDeviceId;
    picker.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(save).toHaveBeenCalledExactlyOnceWith({ ...mac.settings, defaultGpu: oldSelection });
});

it("never fills in missing historical hardware from this computer, even with a current capability", async () => {
  for (const completed of [true, false]) {
    await render(<HistoricalHardwarePanel completed={completed} geometryCapability={current} />);
    expect(host.querySelector(".generation-gpu-value")?.textContent).toBe("—");
    expect(host.querySelector(".lucide-chevron-down, [role=combobox]")).toBeNull();
    expect(host.textContent).not.toContain(chip.name);
  }
});

it("checks an unfinished task's saved selection without inventing a historical name or changing its binding", async () => {
  const onGeometryRefresh = vi.fn();
  await render(<HistoricalHardwarePanel completed={false} savedSelection={selection} geometryCapability={current} />);
  expect(host.querySelector(".generation-gpu-value")?.textContent).toBe("—");
  expect(host.querySelector(".generation-hardware-states")?.textContent).toContain("深度与法线辅助可用");
  const unknown = { state: "unavailable", reason: "unconfirmed" } as const;
  await render(<HistoricalHardwarePanel completed={false} savedSelection={selection} onGeometryRefresh={onGeometryRefresh}
    geometryCapability={{ ...current, deviceName: "", views: { full: unknown, normalsOnly: unknown } }} />);
  expect(host.textContent).not.toMatch(/Apple|GPU 可用|统一内存/);
  expect(host.querySelectorAll("button")).toHaveLength(1);
  await act(async () => button("重新检测").click());
  expect(onGeometryRefresh).toHaveBeenCalledOnce();
});

it("retains a historical device and recorded execution when that device cannot be confirmed", async () => {
  const onGeometryRefresh = vi.fn();
  const resolved = { selection: oldSelection, deviceName: "Apple M1" };
  await render(<HistoricalHardwarePanel completed={false} resolved={resolved} geometryCapability={current}
    observation={{ geometryMode: "normals_only", inference: { backend: "cpu" } }} onGeometryRefresh={onGeometryRefresh} />);
  expect(host.querySelector(".generation-gpu-value")?.textContent).toBe("Apple M1");
  expect(host.textContent).toContain("仅可使用 CPU");
  expect(host.textContent).not.toContain(chip.name);
  expect(host.querySelectorAll("button")).toHaveLength(1);
  await act(async () => button("重新检测").click());
  expect(onGeometryRefresh).toHaveBeenCalledOnce();
});

it("shows a confirmed prospective device on an unbound continuation without a one-item dropdown", async () => {
  const onSelect = vi.fn();
  await render(<HistoricalHardwarePanel completed={false} geometryCapability={current}
    selector={<GenerationGpuSelector hardware={mac} selection={selection} onSelect={onSelect} />} />);
  expect(host.querySelector(".apple-device strong")?.textContent).toBe(chip.name);
  expect(host.querySelector(".lucide-chevron-down, [role=combobox]")).toBeNull();
  expect(onSelect).not.toHaveBeenCalled();
});
