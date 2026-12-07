// @vitest-environment jsdom

import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { LanguageProvider } from "../i18n";
import { WindowControls, currentWindowChrome, windowChromeClass } from "./WindowControls";

const stub = vi.hoisted(() => ({ get: vi.fn(), isMaximized: vi.fn(), onResized: vi.fn(), toggleMaximize: vi.fn(), minimize: vi.fn(), close: vi.fn() }));
vi.mock("@tauri-apps/api/window", () => ({ getCurrentWindow: stub.get }));

type Host = Window & { __TAURI_INTERNALS__?: unknown };

describe("WindowControls", () => {
  let container: HTMLDivElement;
  let root: ReturnType<typeof createRoot>;
  let maximized: boolean;
  let resized: (() => void) | undefined;
  const unlisten = vi.fn();

  beforeEach(() => {
    vi.clearAllMocks();
    localStorage.setItem("ooo-splat-language", "en");
    container = document.createElement("div"); document.body.appendChild(container);
    root = createRoot(container);
    maximized = false; resized = undefined;
    stub.get.mockReturnValue(stub);
    stub.isMaximized.mockImplementation(async () => maximized);
    stub.onResized.mockImplementation(async (handler: () => void) => { resized = handler; return unlisten; });
    stub.toggleMaximize.mockImplementation(async () => { maximized = !maximized; });
    stub.minimize.mockResolvedValue(undefined);
    stub.close.mockResolvedValue(undefined);
  });
  afterEach(async () => {
    await act(async () => root.unmount()); container.remove();
    delete (window as Host).__TAURI_INTERNALS__;
    localStorage.clear(); vi.restoreAllMocks();
  });

  it("only uses custom buttons in the actual non-Mac main window", async () => {
    expect(currentWindowChrome()).toBe("browser");
    (window as Host).__TAURI_INTERNALS__ = { metadata: { currentWindow: { label: "other" } } };
    expect(currentWindowChrome()).toBe("browser");
    (window as Host).__TAURI_INTERNALS__ = { metadata: { currentWindow: { label: "main" } } };
    const platform = vi.spyOn(navigator, "platform", "get");
    platform.mockReturnValue("MacIntel");
    expect(currentWindowChrome()).toBe("mac");
    expect(windowChromeClass(currentWindowChrome())).toBe(" native-titlebar-mac");
    await act(async () => root.render(<LanguageProvider><WindowControls chrome="mac" /></LanguageProvider>));
    expect(container.querySelector("button")).toBeNull();
    expect(stub.get).not.toHaveBeenCalled();
    for (const value of ["Win32", "Linux x86_64"]) {
      platform.mockReturnValue(value);
      expect(currentWindowChrome()).toBe("desktop");
    }
  });

  it("invokes native actions and follows maximize changes outside the component", async () => {
    await act(async () => root.render(<LanguageProvider><WindowControls chrome="desktop" /></LanguageProvider>));
    const button = (label: string) => container.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`)!;
    expect(container.querySelectorAll("button")).toHaveLength(3);
    expect(container.querySelector(".window-controls")?.getAttribute("data-tauri-drag-region")).toBe("false");
    await act(async () => button("Minimize").click());
    expect(stub.minimize).toHaveBeenCalledOnce();
    await act(async () => button("Maximize").click());
    expect(stub.toggleMaximize).toHaveBeenCalledOnce();
    expect(button("Restore")).not.toBeNull();
    maximized = false;
    await act(async () => resized?.());
    expect(button("Maximize")).not.toBeNull();
    await act(async () => button("Close").click());
    expect(stub.close).toHaveBeenCalledOnce();
    await act(async () => root.render(<LanguageProvider><WindowControls chrome="browser" /></LanguageProvider>));
    expect(unlisten).toHaveBeenCalledOnce();
    expect(container.querySelectorAll("button")).toHaveLength(0);
  });

  it("releases a late resize subscription when switching headers", async () => {
    let resolve!: (stop: () => void) => void;
    stub.onResized.mockImplementationOnce(() => new Promise<void | (() => void)>(done => { resolve = done; }));
    await act(async () => root.render(<LanguageProvider><WindowControls chrome="desktop" /></LanguageProvider>));
    await act(async () => root.render(<LanguageProvider><WindowControls chrome="browser" /></LanguageProvider>));
    await act(async () => resolve(unlisten));
    expect(unlisten).toHaveBeenCalledOnce();
  });
});
