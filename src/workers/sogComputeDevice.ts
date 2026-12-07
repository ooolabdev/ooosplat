/// <reference types="@webgpu/types" />
import { WebgpuGraphicsDevice } from "playcanvas";

// The locked PlayCanvas device exposes its native WebGPU handles internally.
// Keep that compatibility dependency here, outside the encoder/IPC protocol.
type NativeHandles = { wgpu?: GPUDevice; gpuAdapter?: GPUAdapter };
const handles = (device: WebgpuGraphicsDevice) => device as unknown as NativeHandles;
const INIT_TIMEOUT_MS = 5000;

class ExportComputeDevice extends WebgpuGraphicsDevice {
    // This device belongs to a one-shot worker. Never recreate it after loss
    // (or interfere with the separately owned preview graphics device).
    override async handleDeviceLost() { }
}

export interface SogComputeDevice {
    device: WebgpuGraphicsDevice;
    checked<T>(encode: () => Promise<T>): Promise<T>;
    close(): void;
}

function releaseDevice(device: WebgpuGraphicsDevice) {
    const { wgpu } = handles(device);
    try { device.destroy(); }
    catch { /* Partial initialization may not have created all render resources. */ }
    finally { wgpu?.destroy(); }
}

/**
 * Use the real compute backend supported by splat-transform's SOG writer.
 * Older WebViews (or blocked/unsupported adapters) retain the CPU writer.
 */
export async function createSogComputeDevice(): Promise<SogComputeDevice | undefined> {
    if (!globalThis.navigator?.gpu || typeof OffscreenCanvas === "undefined") return undefined;
    // PlayCanvas 2.21.4 uses window.navigator during device initialization,
    // even with OffscreenCanvas. All imports have already run; supply this
    // alias only within this dedicated export worker and only during init.
    const needsAlias = typeof window === "undefined";
    let timeout: ReturnType<typeof setTimeout> | undefined;
    let initializing: WebgpuGraphicsDevice | undefined;
    let initialization: Promise<unknown> | undefined;
    let aliased = false;
    let ready = false;
    try {
        const device = initializing = new ExportComputeDevice(new OffscreenCanvas(1, 1), {
            antialias: false, depth: false, stencil: false, powerPreference: "high-performance",
        });
        if (needsAlias) {
            Object.defineProperty(globalThis, "window", { configurable: true, value: globalThis });
            aliased = true;
        }
        initialization = device.initWebGpu(undefined, undefined);
        await Promise.race([
            initialization,
            new Promise<never>((_, reject) => { timeout = setTimeout(() => reject(new Error("WebGPU initialization timed out")), INIT_TIMEOUT_MS); }),
        ]);
        const { wgpu, gpuAdapter } = handles(device);
        if (!wgpu || !device.supportsCompute || gpuAdapter?.info?.isFallbackAdapter || wgpu.adapterInfo?.isFallbackAdapter)
            return undefined;
        ready = true;
        let closed = false;
        return {
            device,
            async checked(encode) {
                // A successful writer result is not proof that its submitted
                // GPU work was valid. Reject validation/OOM/internal errors and
                // device loss before the output can be published.
                const fail = (detail: string) => {
                    console.warn("SOG WebGPU encoding failed", detail);
                    // Retain the existing user-facing encoder error. Technical
                    // GPU details stay local to this worker.
                    return new Error("Model encoder worker failed");
                };
                let onUncaptured: ((event: GPUUncapturedErrorEvent) => void) | undefined;
                const failure = new Promise<never>((_, reject) => {
                    void wgpu.lost.then(info => {
                        if (!closed) reject(fail(info.message || info.reason));
                    });
                    onUncaptured = event => reject(fail(event.error.message));
                    wgpu.addEventListener("uncapturederror", onUncaptured);
                });
                // Also handle a device loss during synchronous encoder setup.
                void failure.catch(() => undefined);
                const scopes: GPUErrorFilter[] = ["validation", "out-of-memory", "internal"];
                try {
                    for (const scope of scopes) wgpu.pushErrorScope(scope);
                    const work = (async () => {
                        const result = await encode();
                        await wgpu.queue.onSubmittedWorkDone();
                        // Drain all scopes, including when more than one GPU
                        // error was reported by the same encoding attempt.
                        const errors = await Promise.all(scopes.map(() => wgpu.popErrorScope()));
                        const error = errors.find(value => value !== null);
                        if (error) throw fail(error.message);
                        return result;
                    })();
                    return await Promise.race([work, failure]);
                } finally {
                    if (onUncaptured) wgpu.removeEventListener("uncapturederror", onUncaptured);
                }
            },
            close() {
                if (closed) return;
                closed = true;
                releaseDevice(device);
            },
        };
    } catch (error) {
        console.warn("SOG WebGPU unavailable; using CPU encoding", error);
        return undefined;
    } finally {
        clearTimeout(timeout);
        if (aliased) Reflect.deleteProperty(globalThis, "window");
        // When initialization exceeded the deadline, requestDevice may still
        // resolve later. Release those resources too, before they can linger.
        if (!ready && initializing) {
            const device = initializing;
            if (initialization) void initialization.then(() => releaseDevice(device), () => releaseDevice(device));
            else releaseDevice(device);
        }
    }
}
