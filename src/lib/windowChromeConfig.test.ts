import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const config = (name: string) => JSON.parse(readFileSync(new URL(`../../src-tauri/${name}`, import.meta.url), "utf8"));

describe("native window configurations", () => {
  it("removes decorations on Windows/Linux and keeps the native macOS overlay and base size constraints", () => {
    const base = config("tauri.conf.json").app.windows[0];
    const mac = config("tauri.macos.conf.json").app.windows[0];
    const e2e = config("tauri.e2e.conf.json").app.windows[0];
    expect(base.decorations).toBe(false);
    expect(e2e.decorations).toBe(false);
    for (const key of ["title", "width", "height", "minWidth", "minHeight", "resizable", "fullscreen", "backgroundColor"]) {
      expect(mac[key]).toBe(base[key]);
    }
    for (const key of ["minWidth", "minHeight", "resizable", "fullscreen"]) expect(e2e[key]).toBe(base[key]);
    expect(mac).toMatchObject({ label: "main", decorations: true, titleBarStyle: "Overlay", hiddenTitle: true });
    expect(mac.trafficLightPosition.x).toBeLessThan(40);
    expect(mac.trafficLightPosition.y).toBeLessThan(40);
  });

  it("limits the required new window action permissions to the main window", () => {
    const capability = config("capabilities/default.json");
    expect(capability.windows).toEqual(["main"]);
    expect(capability.permissions.filter((item: string) => item.startsWith("core:window:"))).toEqual([
      "core:window:allow-close", "core:window:allow-minimize", "core:window:allow-toggle-maximize", "core:window:allow-start-dragging",
    ]);
  });
});
