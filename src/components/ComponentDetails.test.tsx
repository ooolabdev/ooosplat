// @vitest-environment jsdom

import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import { LanguageProvider, translate, type Locale } from "../i18n";
import {
  componentHardwareMessage, componentPlan, type ComponentItem, type DetectedGpu,
} from "../lib/optionalComponents";
import { HardwareHint } from "./ComponentDetails";

const validated: DetectedGpu = {
  localDeviceId: "validated-id", reason: null, computeCapability: "8.6", driver: "616.92", vramMiB: 8192,
};
const newer: DetectedGpu = {
  localDeviceId: "private-id", reason: "COMPONENT_COMPUTE_UNSUPPORTED", computeCapability: "8.9",
  driver: "617.00", vramMiB: 24 * 1024,
};
const small: DetectedGpu = {
  ...validated, localDeviceId: "small-id", reason: "COMPONENT_VRAM_UNVALIDATED", vramMiB: 8191,
};

function component(...cards: DetectedGpu[]): ComponentItem {
  const compatibleGpus = cards.filter(card => !card.reason).map(card => card.localDeviceId);
  const reason = compatibleGpus.length ? null : cards[0].reason;
  return {
    id: "flashsfm", name: "FlashSfM", description: { zh: "", en: "" }, version: "1.0",
    installed: false, invalid: false, usable: false, installedVersion: null, available: true, online: true,
    partial: 0, downloadBytes: 2, installedBytes: 3, requiredBytes: 5, dependencies: [], parameters: {},
    compatibility: {
      state: !reason ? "supported" : reason.endsWith("_UNKNOWN") ? "unknown" : "unsupported",
      reason, compatibleGpus, detectedGpus: cards,
      requirements: { computeCapability: "8.6", validatedProfile: { driver: "616.92", vramMiB: 8192 } },
    },
  };
}

function hint(item: ComponentItem, locale: Locale = "zh-CN") {
  localStorage.setItem("ooo-splat-language", locale);
  const root = document.createElement("div");
  root.innerHTML = renderToStaticMarkup(<LanguageProvider><HardwareHint item={item} /></LanguageProvider>);
  return root;
}

afterEach(() => localStorage.clear());

describe("local component hardware diagnostics", () => {
  it("explains a higher unvalidated CUDA architecture despite ample VRAM without changing admission", () => {
    const item = component(newer);
    const root = hint(item);
    expect(root.textContent).toContain("本版本验证 8.6，检测到 8.9");
    expect(root.querySelector(".part-profile")?.textContent).toContain("CUDA 计算能力 8.6 · 驱动 616.92 · 显存 8 GiB");
    expect(root.querySelector(".part-detected")?.textContent).toContain("CUDA 计算能力 8.9 · 驱动 617.00 · 显存 24 GiB");
    expect(root.textContent).toContain("换用兼容显卡后重新检测，或改用内置方案（COLMAP）");
    expect(root.innerHTML).not.toMatch(/private-id|显存不足|显存低于|最低/);
    expect(componentPlan(item, { root: "", items: [item], freeBytes: 100 }).canInstall).toBe(false);
    const en = hint(item, "en").textContent;
    expect(en).toContain("CUDA compute capability 8.6. Detected 8.9");
    expect(en).toContain("24 GiB GPU memory");
    expect(en).toContain("built-in option (COLMAP)");
  });

  it("matches a selected GPU by local ID, never by order or by the aggregate install decision", () => {
    const item = component(validated, small, newer);
    expect(componentPlan(item, { root: "", items: [item], freeBytes: 100 }).canInstall).toBe(true);
    const rows = hint(item).querySelectorAll(".part-detected");
    expect(rows).toHaveLength(3);
    expect(rows[0].textContent).toContain("GPU 可用");
    expect(rows[1].textContent).toContain("8,191 MiB");
    expect(rows[2].textContent).toContain("本版本验证 8.6，检测到 8.9");
    expect(hint(item).textContent).toContain("在「硬件」中选择兼容显卡");
    const selected = componentHardwareMessage(item, "zh-CN", { localDeviceId: newer.localDeviceId }, "parts.gpuUnavailable");
    expect(selected).toContain("本版本验证 8.6，检测到 8.9");
    expect(selected).not.toMatch(/8,191|private-id/);
    expect(componentHardwareMessage(item, "en", small.localDeviceId)).toContain("8,191 MiB of GPU memory");
    expect(componentHardwareMessage(item, "en", undefined, "parts.gpuRequired")).toBe(translate("en", "parts.gpuRequired"));
  });

  it("does not borrow measurements for a stale, duplicated or unspecified device", () => {
    const duplicate = component(newer, { ...newer, computeCapability: "9.0" });
    for (const id of [undefined, "", newer.localDeviceId, "stale"]) {
      expect(componentHardwareMessage(duplicate, "en", id, "parts.gpuUnavailable"))
        .toBe(translate("en", "parts.gpuUnavailable"));
    }
    expect(componentHardwareMessage(component(newer), "en", "gone", "parts.gpuUnavailable"))
      .toBe(translate("en", "parts.gpuUnavailable"));
    delete duplicate.compatibility.detectedGpus;
    expect(componentHardwareMessage(duplicate, "en")).toBe(translate("en", "parts.computeUnsupported"));
    expect(hint(component(validated)).textContent).toBe("");
  });

  it("distinguishes unknown measurements from readings below the validated profile", () => {
    const item = component({ ...validated, reason: "COMPONENT_DRIVER_UNKNOWN", driver: null, vramMiB: null });
    item.id = "instantgs";
    const unknown = hint(item);
    expect(unknown.textContent).toContain("无法读取显卡驱动版本");
    expect(unknown.textContent).toContain("改用内置方案（Brush）");
    expect(unknown.querySelector(".part-detected")?.textContent).toContain("驱动 未知 · 显存 未知");
    expect(unknown.textContent).not.toMatch(/低于|0 B|0 MiB/);
    const outdated = component({ ...validated, reason: "COMPONENT_DRIVER_UNVALIDATED", driver: "616.91" });
    expect(hint(outdated).textContent).toContain("显卡驱动版本低于本版验证的 616.92，检测到 616.91");
    expect(hint(outdated, "en").textContent).toContain("Update the driver and check again");
    expect(hint(component(small)).textContent).toContain("显存低于本版验证的 8 GiB，检测到 8,191 MiB");
    const other = component({ ...validated, reason: "COMPONENT_NVIDIA_REQUIRED", computeCapability: null });
    expect(hint(other).textContent).toContain("需要 NVIDIA 显卡");
    expect(hint(other).textContent).toContain("CUDA 计算能力 不适用");
  });
});
