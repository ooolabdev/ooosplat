import { Channel } from "@tauri-apps/api/core";
import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { getGpuSettings } from "../lib/backend";
import type { GpuProbe, GpuProbeProgress, GpuProbeReply, GpuProbeRetry, GpuProbeSource } from "../lib/gpuProbe";
import type { HardwareSettingsView } from "../types/pipeline";

const DEADLINE_MS = 10_000;
type Status = Omit<GpuProbe, "retry">;
type IpcHost = { transformCallback?: unknown; unregisterCallback?: (id: number) => void };

function interrupted(progress: GpuProbeProgress, state: "failed" | "timeout"): GpuProbeProgress {
  const stages = { ...progress.stages };
  const pending = (Object.keys(stages) as GpuProbeSource[]).filter(source => stages[source] === "checking");
  if (pending.length === 0) pending.push("queue");
  for (const source of pending) stages[source] = state;
  return { ...progress, stages, partial: undefined };
}

export function useGenerationHardwareProbe() {
  const [status, setStatus] = useState<Status>();
  const active = useRef<AbortController | null>(null);
  const dismiss = useCallback(() => {
    active.current?.abort();
    active.current = null;
    setStatus(undefined);
  }, []);
  useLayoutEffect(() => () => { active.current?.abort(); }, []);

  const scan = useCallback(async (refresh: boolean, retry?: GpuProbeRetry, previous?: HardwareSettingsView | null): Promise<HardwareSettingsView | null> => {
    active.current?.abort();
    const request = new AbortController();
    active.current = request;
    const startedAt = performance.now();
    const expired = () => performance.now() - startedAt >= DEADLINE_MS;
    const names = previous?.inventory.devices.map(device => device.name) ?? [];
    let progress: GpuProbeProgress = { attempt: 0, stages: { queue: "checking" }, cached: !!names.length, names };
    const show = () => {
      if (active.current === request && !request.signal.aborted) {
        setStatus({ progress, running: true, startedAt });
      }
    };
    show();
    const timer = window.setTimeout(() => request.abort("timeout"), DEADLINE_MS);
    const host = (window as Window & { __TAURI_INTERNALS__?: IpcHost }).__TAURI_INTERNALS__;
    let channel: Channel<GpuProbeProgress> | undefined;
    let nativeChannel = false;
    try {
      const cancelled = new Promise<never>((_, reject) => {
        request.signal.addEventListener("abort", () => reject(request.signal.reason), { once: true });
      });
      if (typeof host?.transformCallback === "function") {
        channel = new Channel<GpuProbeProgress>(next => {
          if (active.current !== request || request.signal.aborted) return;
          if (expired()) {
            request.abort("timeout");
            return;
          }
          progress = next.stages.queue === "checking" && names.length && !next.names.length
            ? { ...next, names, cached: true } : next;
          show();
        });
      }
      const query = channel ? getGpuSettings(refresh, { onProgress: channel, retry }) : getGpuSettings(refresh);
      const reply: GpuProbeReply = await Promise.race([query, cancelled]);
      nativeChannel = !!reply.probe;
      if (active.current !== request) return null;
      // A background webview can deliver IPC before a throttled deadline timer.
      if (expired()) request.abort("timeout");
      if (request.signal.aborted) throw request.signal.reason;
      const view = "inventory" in reply ? reply : null;
      const final = reply.probe ?? {
        attempt: 0, cached: false, names: [],
        stages: { brush: view?.inventory.devices.length ? "ready" : "empty" } as const,
      };
      setStatus({ progress: final, running: false, startedAt });
      return view;
    } catch {
      if (active.current === request && (!request.signal.aborted || request.signal.reason === "timeout")) {
        const failed = interrupted(progress, request.signal.aborted ? "timeout" : "failed");
        setStatus({ progress: failed, running: false, startedAt });
      }
      return null;
    } finally {
      window.clearTimeout(timer);
      if (active.current === request) active.current = null;
      if (channel) {
        // Old backends and rejected or stalled invocations may never create
        // the native channel that would send Tauri's ordered end marker.
        channel.onmessage = () => {};
        if (!nativeChannel) host?.unregisterCallback?.(channel.id);
      }
    }
  }, []);
  return { status, scan, dismiss };
}
