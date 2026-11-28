// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useAccelerationRetry } from "./useAccelerationRetry";

let root: Root;
let container: HTMLDivElement;
let visibility: DocumentVisibilityState;

function Probe({ temporary, paused, refresh }: {
  temporary: boolean;
  paused: boolean;
  refresh: (isCurrent: () => boolean) => Promise<void>;
}) {
  useAccelerationRetry(temporary, paused, refresh);
  return null;
}

beforeEach(() => {
  vi.useFakeTimers();
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  visibility = "visible";
  vi.spyOn(document, "visibilityState", "get").mockImplementation(() => visibility);
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

const render = async (temporary: boolean, paused: boolean, refresh: Parameters<typeof useAccelerationRetry>[2]) =>
  act(async () => root.render(createElement(Probe, { temporary, paused, refresh })));
const advance = async (milliseconds: number) => act(async () => vi.advanceTimersByTimeAsync(milliseconds));
const setVisibility = async (value: DocumentVisibilityState) => act(async () => {
  visibility = value;
  document.dispatchEvent(new Event("visibilitychange"));
});

describe("on-demand GPU detection", () => {
  it("never polls a healthy or definitively unavailable device", async () => {
    const refresh = vi.fn(async () => {});
    await render(false, false, refresh);
    await advance(900_000);
    await setVisibility("hidden");
    await setVisibility("visible");
    await advance(900_000);
    expect(refresh).not.toHaveBeenCalled();
  });

  it("backs off 30, 60, 120, 300 seconds and stops on recovery", async () => {
    const refresh = vi.fn(async () => {});
    await render(true, false, refresh);
    for (const [index, delay] of [30_000, 60_000, 120_000, 300_000, 300_000].entries()) {
      await advance(delay - 1);
      expect(refresh).toHaveBeenCalledTimes(index);
      await advance(1);
      expect(refresh).toHaveBeenCalledTimes(index + 1);
    }
    await render(false, false, refresh);
    await advance(900_000);
    expect(refresh).toHaveBeenCalledTimes(5);
    await render(true, false, refresh);
    await advance(30_000);
    expect(refresh).toHaveBeenCalledTimes(6);
  });

  it("pauses while hidden or running and does not accept disposed requests", async () => {
    let finish: (() => void) | undefined;
    const refresh = vi.fn((isCurrent: () => boolean) => new Promise<void>(resolve => {
      finish = () => {
        expect(isCurrent()).toBe(false);
        resolve();
      };
    }));
    await render(true, false, refresh);
    await setVisibility("hidden");
    await advance(900_000);
    expect(refresh).not.toHaveBeenCalled();
    await setVisibility("visible");
    await advance(30_000);
    expect(refresh).toHaveBeenCalledTimes(1);
    await render(true, true, refresh);
    await advance(900_000);
    expect(refresh).toHaveBeenCalledTimes(1);
    await render(true, false, refresh);
    await advance(60_000);
    expect(refresh).toHaveBeenCalledTimes(1);
    await act(async () => finish!());
    await advance(59_999);
    expect(refresh).toHaveBeenCalledTimes(1);
    await render(false, false, refresh);
    await advance(900_000);
    expect(refresh).toHaveBeenCalledTimes(1);
  });
});
