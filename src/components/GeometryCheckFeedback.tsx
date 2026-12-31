import { useEffect, useState, useSyncExternalStore } from "react";
import { useI18n, type Locale } from "../i18n";
import type { GeometryCheck } from "../lib/geometryCheck";

// Only this clock updates each second. Native progress can extend the idle
// watchdog, so elapsed time is meaningful while a countdown would be misleading.
function Elapsed({ startedAt }: { startedAt: number }) {
  const { locale, formatDuration } = useI18n();
  const [now, setNow] = useState(() => performance.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(performance.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);
  const duration = formatDuration(Math.max(0, now - startedAt));
  return <span role="timer" aria-live="off">{locale === "zh-CN" ? `已等待 ${duration}` : `${duration} elapsed`}</span>;
}

function Stage({ progress, device, line: Line }: {
  progress: NonNullable<GeometryCheck["progress"]>;
  device: string;
  line: "dd" | "small";
}) {
  const { stage, startedAt } = useSyncExternalStore(progress.subscribe, progress.snapshot);
  const { locale } = useI18n();
  const zh = locale === "zh-CN";
  const label = {
    preparing: zh ? `准备检查 ${device}` : `Preparing to check ${device}`,
    resources: zh ? "校验模型资源" : "Verifying model resources",
    brush: zh ? "检查 Brush 支持情况" : "Checking Brush support",
    adapter: zh ? `核对 WebGPU 设备 · ${device}` : `Verifying WebGPU adapter · ${device}`,
    inferenceWebgpu: zh ? `WebGPU 推理 · ${device}` : `WebGPU inference · ${device}`,
    inferenceCpu: zh ? "CPU 推理" : "CPU inference",
    computeWebgpu: zh ? `WebGPU 几何计算 · ${device}` : `WebGPU geometry · ${device}`,
    computeCpu: zh ? "CPU 几何计算" : "CPU geometry",
  }[stage];
  return <Line data-geometry-stage={stage}>{label} · <Elapsed key={startedAt} startedAt={startedAt} /></Line>;
}

export function GeometryCheckFeedback({ check, apple }: { check: GeometryCheck; apple?: boolean }) {
  const zh = useI18n().locale === "zh-CN";
  const { device, progress, assistanceEnabled } = check;
  const Line = apple ? "dd" : "small";
  return <>
    {progress && <Stage progress={progress} device={device} line={Line} />}
    {assistanceEnabled !== undefined && <Line>{assistanceEnabled
      ? zh ? "关闭深度与法线辅助后，可继续普通训练。" : "Turn off depth and normal assistance to continue with standard training."
      : zh ? "普通训练无需等待这项检查。" : "Standard training can proceed without this check."}</Line>}
  </>;
}

export function geometryRetryHint(locale: Locale) {
  return locale === "zh-CN" ? "仅重新检测辅助能力，不会开始训练。" : "Recheck assistance only. Training will not start.";
}

export function GeometryCheckAgain({ check, disabled, onRefresh }: {
  check?: GeometryCheck;
  disabled?: boolean;
  onRefresh: () => void;
}) {
  const { locale, t } = useI18n();
  return <button type="button" className="hardware-check-again" onClick={check?.retry ?? onRefresh}
    title={check?.retry ? geometryRetryHint(locale) : undefined} disabled={disabled || check?.blocked}>{t("geometry.checkAgain")}</button>;
}
