// @vitest-environment node
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createSogComputeDevice } from "./sogComputeDevice";

const fake = vi.hoisted(() => {
    const state = {
        construct: vi.fn(),
        init: vi.fn(async () => undefined as unknown),
        destroy: vi.fn(),
        native: new EventTarget() as EventTarget & {
            adapterInfo: { isFallbackAdapter: boolean };
            lost: Promise<unknown>;
            queue: { onSubmittedWorkDone: ReturnType<typeof vi.fn> };
            pushErrorScope: ReturnType<typeof vi.fn>;
            popErrorScope: ReturnType<typeof vi.fn>;
            destroy: ReturnType<typeof vi.fn>;
        },
    };
    return state;
});

vi.mock("playcanvas", () => ({
    WebgpuGraphicsDevice: class {
        wgpu = fake.native;
        gpuAdapter = { info: fake.native.adapterInfo };
        supportsCompute = true;
        constructor() { fake.construct(); }
        initWebGpu() { return fake.init(); }
        destroy() { fake.destroy(); }
    }
}));

let lose: (info: { reason: string; message: string }) => void;
beforeEach(() => {
    vi.clearAllMocks();
    fake.construct.mockReset();
    fake.init.mockReset().mockImplementation(async () => {
        expect(globalThis.window).toBe(globalThis);
    });
    fake.native.adapterInfo = { isFallbackAdapter: false };
    fake.native.lost = new Promise(resolve => { lose = resolve; });
    fake.native.queue = { onSubmittedWorkDone: vi.fn().mockResolvedValue(undefined) };
    fake.native.pushErrorScope = vi.fn();
    fake.native.popErrorScope = vi.fn().mockResolvedValue(null);
    fake.native.destroy = vi.fn();
    vi.stubGlobal("navigator", { gpu: {} });
    vi.stubGlobal("OffscreenCanvas", class { });
    vi.spyOn(console, "warn").mockImplementation(() => undefined);
});
afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
});

describe("isolated SOG compute device", () => {
    it("keeps the old CPU path when worker WebGPU is unavailable", async () => {
        vi.stubGlobal("navigator", {});
        expect(await createSogComputeDevice()).toBeUndefined();
        expect(fake.construct).not.toHaveBeenCalled();
    });
    it("initializes only within the worker and releases the native device once", async () => {
        const compute = (await createSogComputeDevice())!;
        expect(compute).toBeDefined();
        expect(typeof window).toBe("undefined");
        expect(await compute.checked(async () => "encoded")).toBe("encoded");
        expect(fake.native.pushErrorScope.mock.calls).toEqual([["validation"], ["out-of-memory"], ["internal"]]);
        expect(fake.native.queue.onSubmittedWorkDone).toHaveBeenCalledOnce();
        expect(fake.native.popErrorScope).toHaveBeenCalledTimes(3);
        compute.close();
        compute.close();
        expect(fake.destroy).toHaveBeenCalledOnce();
        expect(fake.native.destroy).toHaveBeenCalledOnce();
    });
    it("declines software/fallback adapters and releases their allocation", async () => {
        fake.native.adapterInfo.isFallbackAdapter = true;
        expect(await createSogComputeDevice()).toBeUndefined();
        expect(fake.native.destroy).toHaveBeenCalledOnce();
    });
    it("returns to CPU when device creation or initialization fails", async () => {
        fake.construct.mockImplementationOnce(() => { throw new Error("no canvas device"); });
        expect(await createSogComputeDevice()).toBeUndefined();
        fake.init.mockRejectedValueOnce(new Error("no adapter"));
        expect(await createSogComputeDevice()).toBeUndefined();
        expect(fake.native.destroy).toHaveBeenCalledOnce();
        expect(typeof window).toBe("undefined");
    });
    it("does not wait indefinitely for a driver and releases late initialization", async () => {
        vi.useFakeTimers();
        let finish!: () => void;
        fake.init.mockImplementationOnce(() => new Promise<void>(resolve => { finish = resolve; }));
        const pending = createSogComputeDevice();
        await vi.advanceTimersByTimeAsync(5000);
        expect(await pending).toBeUndefined();
        expect(typeof window).toBe("undefined");
        finish();
        await Promise.resolve();
        await Promise.resolve();
        expect(fake.native.destroy).toHaveBeenCalledOnce();
    });
    it("rejects a superficially complete encode if GPU validation failed", async () => {
        const compute = (await createSogComputeDevice())!;
        fake.native.popErrorScope.mockResolvedValueOnce({ message: "allocation failed" });
        try {
            await expect(compute.checked(async () => "invalid output")).rejects.toThrow("Model encoder worker failed");
            expect(fake.native.popErrorScope).toHaveBeenCalledTimes(3);
        } finally { compute.close(); }
        expect(fake.native.destroy).toHaveBeenCalledOnce();
    });
    it("rejects a stalled readback when the device is lost without recreating it", async () => {
        const compute = (await createSogComputeDevice())!;
        const pending = compute.checked(() => new Promise(() => {}));
        lose({ reason: "unknown", message: "driver reset" });
        try { await expect(pending).rejects.toThrow("Model encoder worker failed"); }
        finally { compute.close(); }
        expect(fake.init).toHaveBeenCalledOnce();
        expect(fake.native.destroy).toHaveBeenCalledOnce();
    });
    it("keeps a writer's real error instead of accepting or retrying partial output", async () => {
        const compute = (await createSogComputeDevice())!;
        const error = new Error("disk write failed");
        try { await expect(compute.checked(async () => { throw error; })).rejects.toBe(error); }
        finally { compute.close(); }
        expect(fake.native.destroy).toHaveBeenCalledOnce();
    });
});
