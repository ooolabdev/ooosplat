// @vitest-environment jsdom

import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { LanguageProvider } from "../i18n";
import type { GpuInventory } from "../types/pipeline";
import { GenerationHardwarePanel, defaultDevice, deviceSelection, gpuDropdownPlacement } from "./GenerationHardwarePanel";

const inventory: GpuInventory = {
  recommendedDeviceId: "nvidia",
  devices: [
    {
      localDeviceId: "nvidia", name: "NVIDIA RTX", vendor: "NVIDIA", deviceKind: "discreteGpu",
      adapterIndex: 0, totalMemoryMb: 8192, driver: "1", colmapCompatible: true,
      colmapGpuIndex: 0, recommended: true, selectionConfidence: "uniqueModel", duplicateModel: false,
    },
    {
      localDeviceId: "amd", name: "AMD Radeon", vendor: "AMD", deviceKind: "integratedGpu",
      adapterIndex: 0, totalMemoryMb: null, driver: null, colmapCompatible: false,
      colmapGpuIndex: null, recommended: false, selectionConfidence: "uniqueModel", duplicateModel: false,
    },
  ],
};

describe("GenerationHardwarePanel", () => {
  const mounted: Array<{ root: ReturnType<typeof createRoot>; container: HTMLDivElement }> = [];
  beforeEach(() => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    localStorage.setItem("ooo-splat-language", "en");
  });
  afterEach(async () => {
    for (const item of mounted.splice(0)) {
      await act(async () => item.root.unmount());
      item.container.remove();
    }
    localStorage.clear();
    vi.unstubAllGlobals();
  });

  it("uses the recommendation and returns one concrete device without a modal", async () => {
    const container = document.createElement("div"); document.body.appendChild(container);
    const root = createRoot(container); mounted.push({ root, container });
    const choose = vi.fn();
    const hardware = { inventory, settings: { defaultGpu: null, askOnMultipleGpus: true } };
    await act(async () => root.render(<LanguageProvider><GenerationHardwarePanel hardware={hardware}
      selection={deviceSelection(defaultDevice(hardware)!)} status={null}
      capability={{ state: "gpu", reason: null }} statusId="geometry-status" normalsOnly={false} onSelect={choose} /></LanguageProvider>));
    const select = container.querySelector<HTMLButtonElement>('[role="combobox"]')!;
    expect(select.dataset.deviceId).toBe("nvidia");
    expect(container.querySelector("h2")?.textContent).toBe("Hardware");
    expect(container.querySelector("label")?.textContent).toBe("GPU to use");
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    expect(container.textContent).toContain("Using NVIDIA RTX");
    await act(async () => select.click());
    expect(select.getAttribute("aria-expanded")).toBe("true");
    const list = document.querySelector('[role="listbox"]')!;
    expect(list.querySelector('[data-device-id="nvidia"]')?.getAttribute("aria-selected")).toBe("true");
    expect(list.querySelector('[data-device-id="nvidia"]')?.textContent).toContain("Recommended");
    await act(async () => list.querySelector<HTMLElement>('[data-device-id="amd"]')!.click());
    expect(choose).toHaveBeenCalledWith({ localDeviceId: "amd", deviceKind: "integratedGpu", selectionConfidence: "uniqueModel" });
    expect(document.querySelector('[role="listbox"]')).toBeNull();
    expect(document.activeElement).toBe(select);
  });

  it("keeps a vanished saved device unavailable and offers a recheck", async () => {
    const container = document.createElement("div"); document.body.appendChild(container);
    const root = createRoot(container); mounted.push({ root, container });
    const refresh = vi.fn();
    const hardware = { inventory, settings: { defaultGpu: null, askOnMultipleGpus: true } };
    await act(async () => root.render(<LanguageProvider><GenerationHardwarePanel hardware={hardware}
      selection={{ ...deviceSelection(inventory.devices[0]), localDeviceId: "missing" }}
      status={null} statusId="geometry-status" normalsOnly={false} onSelect={vi.fn()} onRefresh={refresh} /></LanguageProvider>));
    expect(container.querySelector<HTMLButtonElement>('[role="combobox"]')?.dataset.deviceId).toBe("");
    expect(container.textContent).toContain("The selected GPU is unavailable. Select another GPU.");
    await act(async () => container.querySelector<HTMLButtonElement>('.hardware-check-again')!.click());
    expect(refresh).toHaveBeenCalledOnce();
  });

  it("supports keyboard selection, Escape, outside click and disables a stale open menu", async () => {
    const container = document.createElement("div"); document.body.appendChild(container);
    const root = createRoot(container); mounted.push({ root, container });
    const choose = vi.fn();
    const hardware = { inventory, settings: { defaultGpu: null, askOnMultipleGpus: true } };
    const render = (disabled = false) => root.render(<LanguageProvider><GenerationHardwarePanel hardware={hardware}
      selection={deviceSelection(inventory.devices[0])} status={null} statusId="geometry-status" normalsOnly={false} disabled={disabled} onSelect={choose} /></LanguageProvider>);
    await act(async () => render());
    const select = container.querySelector<HTMLButtonElement>('[role="combobox"]')!;
    const key = (name: string) => act(async () => select.dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true })));
    select.focus();
    await key("ArrowDown");
    const active = () => document.getElementById(select.getAttribute("aria-activedescendant") ?? "")?.dataset.deviceId;
    expect(active()).toBe("nvidia");
    await key("ArrowDown");
    expect(active()).toBe("amd");
    await key("Escape");
    expect(document.querySelector('[role="listbox"]')).toBeNull();
    expect(choose).not.toHaveBeenCalled();
    await key("Enter");
    expect(active()).toBe("nvidia");
    await key("End");
    await key("Enter");
    expect(choose).toHaveBeenCalledExactlyOnceWith(deviceSelection(inventory.devices[1]));
    await act(async () => select.click());
    await act(async () => document.body.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true })));
    expect(document.querySelector('[role="listbox"]')).toBeNull();
    await act(async () => select.click());
    await act(async () => render(true));
    expect(select.disabled).toBe(true);
    expect(document.querySelector('[role="listbox"]')).toBeNull();
  });

  it("distinguishes same-model devices by their saved adapter identity", async () => {
    const container = document.createElement("div"); document.body.appendChild(container);
    const root = createRoot(container); mounted.push({ root, container });
    const choose = vi.fn();
    const devices = [0, 1].map(adapterIndex => ({ ...inventory.devices[0], localDeviceId: `card-${adapterIndex}`,
      adapterIndex, duplicateModel: true, selectionConfidence: "ordered" as const, recommended: adapterIndex === 0 }));
    await act(async () => root.render(<LanguageProvider><GenerationHardwarePanel hardware={{ inventory: { devices, recommendedDeviceId: devices[0].localDeviceId }, settings: { defaultGpu: null, askOnMultipleGpus: true } }}
      selection={deviceSelection(devices[0])} status={null} statusId="geometry-status" normalsOnly={false} onSelect={choose} /></LanguageProvider>));
    await act(async () => container.querySelector<HTMLButtonElement>('[role="combobox"]')!.click());
    const options = [...document.querySelectorAll<HTMLElement>('[role="option"]')];
    expect(options[0].textContent).toContain("NVIDIA RTX · 1");
    expect(options[1].textContent).toContain("NVIDIA RTX · 2");
    await act(async () => options[1].click());
    expect(choose).toHaveBeenCalledExactlyOnceWith(deviceSelection(devices[1]));
  });

  it("places the menu in viewport pixels at both normal and enlarged UI scales", () => {
    const below = gpuDropdownPlacement({ left: 20, top: 100, bottom: 134, width: 280 }, { width: 1100, height: 680 });
    expect(below).toMatchObject({ left: 20, top: 138, width: 280, maxHeight: 280, transformOrigin: "top left" });
    const above = gpuDropdownPlacement({ left: 100, top: 620, bottom: 667.6, width: 420 }, { width: 1100, height: 680 }, 1.4);
    expect(above.width).toBeCloseTo(300);
    expect(above.bottom).toBeCloseTo(65.6);
    expect(above).toMatchObject({ maxHeight: 280, transform: "scale(1.4)", transformOrigin: "bottom left" });
    expect(above.top).toBeUndefined();
  });
});
