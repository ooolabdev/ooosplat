import { Channel } from "@tauri-apps/api/core";

/** Public projection of capability::CheckStage. Only native work selects a backend. */
export type GeometryCheckStage = "resources" | "brush" | "adapter"
  | "inferenceWebgpu" | "inferenceCpu" | "computeWebgpu" | "computeCpu";
export type GeometryCheckChannel = Channel<GeometryCheckStage>;

/** Keep worker notifications local to the visible card. A phase change must
 * not render the task list again or trigger the qualification effect. */
export function geometryProgress(initial: GeometryCheckStage | "preparing") {
  const listeners = new Set<() => void>();
  let step = { stage: initial, startedAt: performance.now() };
  return {
    snapshot: () => step,
    subscribe: (notify: () => void) => {
      listeners.add(notify);
      return () => { listeners.delete(notify); };
    },
    advance: (stage: GeometryCheckStage) => {
      if (stage === step.stage) return;
      step = { stage, startedAt: performance.now() };
      listeners.forEach(notify => notify());
    },
  };
}

export interface GeometryCheck {
  device: string;
  progress?: Pick<ReturnType<typeof geometryProgress>, "snapshot" | "subscribe">;
  /** Only an editable draft can turn assistance off and start ordinary training. */
  assistanceEnabled?: boolean;
  blocked?: boolean;
  retry?: () => void;
}

/** One channel per preview. Native Drop sends the ordered end marker, but a
 * rejected invocation or a legacy host ignoring onProgress may never do so. */
export async function withGeometryProgress<T>(
  report: (stage: GeometryCheckStage) => void,
  run: (channel?: GeometryCheckChannel) => Promise<T>,
): Promise<T> {
  const host = (window as Window & { __TAURI_INTERNALS__?: {
    transformCallback?: unknown;
    unregisterCallback?: (id: number) => void;
  } }).__TAURI_INTERNALS__;
  if (typeof host?.transformCallback !== "function") return run();
  let channel: GeometryCheckChannel;
  let received = false;
  try {
    channel = new Channel<GeometryCheckStage>(stage => {
      received = true;
      report(stage);
    });
  } catch {
    // An unavailable progress bridge must not prevent the capability IPC.
    return run();
  }
  let completed = false;
  try {
    const result = await run(channel);
    completed = true;
    return result;
  } finally {
    channel.onmessage = () => {};
    if (!completed || !received) host.unregisterCallback?.(channel.id);
  }
}
