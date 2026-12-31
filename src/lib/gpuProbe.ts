import type { Channel } from "@tauri-apps/api/core";
import type { HardwareSettingsView } from "../types/pipeline";

export type GpuProbeSource = "queue" | "brush" | "system" | "cuda" | "nvidia" | "colmap" | "settings" | "preview";
export type GpuProbeState = "checking" | "ready" | "timeout" | "failed" | "empty" | "unsupported" | "unconfirmed" | "skipped";

export interface GpuProbeProgress {
  attempt: number;
  stages: Partial<Record<GpuProbeSource, GpuProbeState>>;
  cached: boolean;
  names: string[];
  /** Identity is confirmed, but acceleration and saved preferences may still be pending. */
  partial?: HardwareSettingsView["inventory"];
}

export interface GpuProbeRetry {
  attempt: number;
  source: GpuProbeSource;
}

export interface GpuProbeRequest {
  onProgress: Channel<GpuProbeProgress>;
  retry?: GpuProbeRetry;
}

// A legacy backend returns the plain view. A failed probe has no usable view.
export type GpuProbeReply = (HardwareSettingsView & { probe?: GpuProbeProgress }) | { probe: GpuProbeProgress };

export interface GpuProbe {
  progress: GpuProbeProgress;
  running: boolean;
  startedAt: number;
  retry: (source: GpuProbeSource) => void;
}
