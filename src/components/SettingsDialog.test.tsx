// @vitest-environment jsdom

import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { LanguageProvider } from "../i18n";
import { DEFAULT_APPEARANCE, loadAppearance, useAppearance, type Appearance } from "../app/appearance";
import { SettingsDialog } from "./SettingsDialog";
import { getGpuSettings } from "../lib/backend";
import * as agentApi from "../lib/agentConnections";

vi.mock("../lib/maskModels", () => ({ useMaskModels: () => ({ items: [] }) }));

vi.mock("../lib/backend", async importOriginal => ({
  ...await importOriginal<typeof import("../lib/backend")>(),
  getGpuSettings: vi.fn().mockResolvedValue({
    settings: { defaultGpu: null, askOnMultipleGpus: true },
    inventory: { recommendedDeviceId: "test-gpu", devices: [{
      localDeviceId: "test-gpu", name: "Test GPU", vendor: "NVIDIA",
      deviceKind: "discreteGpu", adapterIndex: 0, totalMemoryMb: 8192,
      driver: "test", colmapCompatible: true, colmapGpuIndex: 0,
      recommended: true, selectionConfidence: "uniqueModel", duplicateModel: false,
    }] },
  }),
  setGpuSettings: vi.fn(),
}));

function TestSettings({ initial = DEFAULT_APPEARANCE }: { initial?: Appearance }) {
  const appearance = useAppearance(initial);
  return <SettingsDialog appearance={appearance} preferences={null} telemetryBusy={false} showRuntimePanel={false}
    onTelemetryChange={() => undefined} onRuntimePanelChange={() => undefined} onClose={() => undefined} />;
}

const lightAppearance = { mode: "light", saving: false, failed: false, changeMode: async () => undefined } as const;

describe("SettingsDialog", () => {
  const mounted: Array<{ root: ReturnType<typeof createRoot>; container: HTMLDivElement }> = [];
  beforeEach(() => {
    (globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
    window.localStorage.setItem("ooo-splat-language", "zh-CN");
  });
  afterEach(async () => {
    for (const item of mounted.splice(0)) {
      await act(async () => item.root.unmount());
      item.container.remove();
    }
    window.localStorage.clear();
    delete document.documentElement.dataset.theme;
    vi.unstubAllGlobals();
  });

  it("waits for an explicit retry after GPU inventory failure",async()=>{
    const container=document.createElement("div");
    document.body.appendChild(container);
    const root=createRoot(container);
    mounted.push({root,container});
    const probe=vi.mocked(getGpuSettings).mockClear().mockRejectedValueOnce(new Error("temporarily busy"));
    await act(async()=>root.render(<LanguageProvider><TestSettings/></LanguageProvider>));
    await act(async()=>container.querySelector<HTMLButtonElement>("#settings-tab-hardware")!.click());
    expect(container.textContent).toContain("temporarily busy");
    expect(probe).toHaveBeenCalledTimes(1);
    await act(async()=>container.querySelector<HTMLButtonElement>(".hardware-check-again")!.click());
    expect(probe).toHaveBeenCalledTimes(2);
    expect(container.textContent).toContain("Test GPU");
  });

  it("opens on interface settings and toggles runtime monitoring", async () => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    mounted.push({ root, container });
    const onRuntimePanelChange = vi.fn();
    await act(async () => root.render(<LanguageProvider><SettingsDialog
      appearance={lightAppearance}
      preferences={{ analyticsEnabled: true, consentDecided: true, deliveryStatus: "configured" }}
      telemetryBusy={false}
      showRuntimePanel={false}
      onTelemetryChange={() => undefined}
      onRuntimePanelChange={onRuntimePanelChange}
      onClose={() => undefined}
    /></LanguageProvider>));

    const runtimeToggle = container.querySelector<HTMLButtonElement>('[role="switch"]')!;
    expect(container.querySelector('[role="tab"][aria-selected="true"]')?.textContent).toContain("界面");
    expect(runtimeToggle.getAttribute("aria-checked")).toBe("false");
    await act(async () => runtimeToggle.click());
    expect(onRuntimePanelChange).toHaveBeenCalledWith(true);
  });

  it("supports keyboard sidebar navigation and preserves the privacy control", async () => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    mounted.push({ root, container });
    const onTelemetryChange = vi.fn();
    await act(async () => root.render(<LanguageProvider><SettingsDialog
      appearance={lightAppearance}
      preferences={{ analyticsEnabled: true, consentDecided: true, deliveryStatus: "configured" }}
      telemetryBusy={false}
      showRuntimePanel={false}
      onTelemetryChange={onTelemetryChange}
      onRuntimePanelChange={() => undefined}
      onClose={() => undefined}
      updatePanel={<button type="button">检查更新</button>}
    /></LanguageProvider>));

    const tabs = container.querySelectorAll<HTMLButtonElement>('[role="tab"]');
    expect(Array.from(tabs, tab => tab.textContent)).toEqual(["界面", "硬件", "组件管理", "版本更新", "隐私", "Agent 接入"]);
    await act(async () => tabs[0].dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true })));
    expect(tabs[1].getAttribute("aria-selected")).toBe("true");
    await act(async () => tabs[1].dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true })));
    expect(tabs[2].getAttribute("aria-selected")).toBe("true");
    expect(document.activeElement).toBe(tabs[2]);
    expect(container.querySelector('[role="tabpanel"]')?.id).toBe("settings-panel-components");
    expect(container.querySelector('[role="tabpanel"] .part-choice[aria-pressed=true]')?.textContent).toContain("智能抠图");
    const media = container.querySelectorAll<HTMLButtonElement>('.part-choice')[2];
    await act(async () => media.click());
    const fixed = container.querySelector<HTMLButtonElement>('.parts-detail [role="switch"]')!;
    expect(fixed.disabled).toBe(true);
    expect(fixed.getAttribute("aria-checked")).toBe("true");
    expect(container.querySelector('.parts-detail .part-remove')).toBeNull();
    await act(async () => tabs[2].dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true })));
    expect(tabs[3].getAttribute("aria-selected")).toBe("true");
    expect(container.querySelector('[role="tabpanel"]')?.textContent).toContain("检查更新");
    await act(async () => tabs[3].dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true })));
    expect(tabs[4].getAttribute("aria-selected")).toBe("true");
    const privacyToggle = container.querySelector<HTMLButtonElement>('[role="switch"]')!;
    await act(async () => privacyToggle.click());
    expect(onTelemetryChange).toHaveBeenCalledWith(false);
    await act(async () => tabs[4].dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true })));
    expect(document.activeElement).toBe(tabs[5]);
    expect(tabs[5].getAttribute("aria-selected")).toBe("true");
    await act(async () => tabs[5].dispatchEvent(new KeyboardEvent("keydown", { key: "Home", bubbles: true })));
    expect(document.activeElement).toBe(tabs[0]);
    expect(tabs[0].getAttribute("aria-selected")).toBe("true");
  });

  it("keeps privacy initialization errors inside the privacy section", async () => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    mounted.push({ root, container });
    await act(async () => root.render(<LanguageProvider><SettingsDialog
      appearance={lightAppearance}
      preferences={{ analyticsEnabled: false, consentDecided: true, deliveryStatus: "configured", settingsError: "damaged telemetry settings" }}
      telemetryBusy={false}
      showRuntimePanel={false}
      onTelemetryChange={() => undefined}
      onRuntimePanelChange={() => undefined}
      onClose={() => undefined}
    /></LanguageProvider>));
    expect(container.querySelector('[role="alert"]')).toBeNull();
    await act(async () => container.querySelector<HTMLButtonElement>('#settings-tab-privacy')!.click());
    expect(container.querySelector('[role="alert"]')?.textContent).toContain("damaged telemetry settings");
    expect(container.querySelector('[role="switch"]')?.getAttribute("aria-checked")).toBe("false");
  });

  it("finds Agent connections by client name or alias and jumps to MCP settings on an exact MCP search", async () => {
    window.localStorage.setItem("ooo-splat-language", "en");
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    mounted.push({ root, container });
    const read = vi.spyOn(agentApi, "getAgentIntegrations").mockResolvedValue({
      clients: agentApi.agentClients.map(client => ({ client, state: "available" })), onboarded: false,
    });
    try {
      await act(async () => root.render(<LanguageProvider><TestSettings /></LanguageProvider>));
      const input = container.querySelector<HTMLInputElement>('[type="search"]')!;
      for (const query of ["claude", "WorkBuddy", "DSH", "codex", "MCP"]) {
        await act(async () => {
          Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, query);
          input.dispatchEvent(new Event("input", { bubbles: true }));
        });
        expect(container.querySelector('[role="tab"]')?.textContent).toBe("Agent connections");
      }
      expect(read).not.toHaveBeenCalled();
      await act(async () => input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })));
      expect(read).toHaveBeenCalledOnce();
      expect(document.activeElement?.id).toBe("settings-tab-mcp");
      expect(container.querySelector(".settings-heading")?.textContent).toContain("Agent connections");
      expect(container.querySelector('[data-agent-action="advanced"]')?.getAttribute("aria-expanded")).toBe("true");
      expect(container.querySelector(".mcp-settings")).not.toBeNull();
      expect(container.querySelector('[data-agent-action="dismiss"]')).toBeNull();
    } finally { read.mockRestore(); }
  });

  it("defaults to light for legacy preferences and follows changes only in system mode", async () => {
    localStorage.setItem("ooo-splat-ui-preferences-v1", JSON.stringify({ showRuntimePanel: true }));
    expect(await loadAppearance()).toEqual({ mode: "light" });

    const media = Object.assign(new EventTarget(), { matches: true });
    vi.stubGlobal("matchMedia", vi.fn(() => media));
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    mounted.push({ root, container });
    await act(async () => root.render(<LanguageProvider><TestSettings /></LanguageProvider>));

    const select = container.querySelector<HTMLSelectElement>("#settings-appearance")!;
    expect(select.labels?.[0]?.textContent).toBe("外观");
    expect(select.value).toBe("light");
    const choose = (mode: string) => act(async () => {
      select.value = mode;
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await choose("system");
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(await loadAppearance()).toEqual({ mode: "system" });
    await act(async () => { media.matches = false; media.dispatchEvent(new Event("change")); });
    expect(document.documentElement.dataset.theme).toBe("light");
    await choose("dark");
    await act(async () => { media.dispatchEvent(new Event("change")); });
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(await loadAppearance()).toEqual({ mode: "dark" });
    expect(localStorage.getItem("ooo-splat-ui-preferences-v1")).toBe('{"showRuntimePanel":true}');
    localStorage.setItem("ooo-splat-appearance", "unknown");
    expect(await loadAppearance()).toEqual({ mode: "light" });
  });

  it("retains the last saved theme and shows a localized error when a change cannot be saved", async () => {
    localStorage.setItem("ooo-splat-appearance", "dark");
    const initial = await loadAppearance();
    const container = document.createElement("div");
    document.body.appendChild(container);
    const root = createRoot(container);
    mounted.push({ root, container });
    await act(async () => root.render(<LanguageProvider><TestSettings initial={initial} /></LanguageProvider>));

    const setItem = vi.spyOn(Storage.prototype, "setItem").mockImplementationOnce(() => { throw new Error("storage unavailable"); });
    const select = container.querySelector<HTMLSelectElement>("#settings-appearance")!;
    try {
      await act(async () => {
        select.value = "light";
        select.dispatchEvent(new Event("change", { bubbles: true }));
      });
    } finally {
      setItem.mockRestore();
    }
    expect(select.value).toBe("dark");
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(container.querySelector('[role="alert"]')?.textContent).toContain("无法保存外观设置");
    expect(await loadAppearance()).toEqual({ mode: "dark" });
  });
});
