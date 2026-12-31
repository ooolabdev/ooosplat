import { CircleAlert, LoaderCircle } from "lucide-react";
import { useEffect, useState } from "react";
import { useI18n } from "../i18n";
import type { GpuProbe, GpuProbeSource, GpuProbeState } from "../lib/gpuProbe";
import "./GpuProbeStatus.css";

const sources = {
  queue: ["显卡检测", "GPU detection"],
  brush: ["Brush", "Brush"],
  system: ["系统显卡", "System adapters"],
  nvidia: ["NVIDIA", "NVIDIA"],
  cuda: ["CUDA", "CUDA"],
  colmap: ["COLMAP", "COLMAP"],
  preview: ["设备匹配", "Device matching"],
  settings: ["显卡设置", "GPU preferences"],
} satisfies Record<GpuProbeSource, [string, string]>;

const isProblem = (state?: GpuProbeState) => state === "timeout" || state === "failed" || state === "unsupported" || state === "unconfirmed";

export function gpuProbeIssues(probe: GpuProbe) {
  const stages = probe.progress.stages;
  return (Object.keys(sources) as GpuProbeSource[]).filter(source =>
    isProblem(stages[source]) || (source === "brush" && stages[source] === "empty"));
}

/** Keep the clock local. A pending probe should not rerender the project list every second. */
function useElapsed(startedAt?: number) {
  const [now, setNow] = useState(() => performance.now());
  useEffect(() => {
    if (startedAt === undefined) return;
    let timer: number;
    const tick = () => {
      const current = performance.now();
      const elapsed = current - startedAt;
      setNow(current);
      timer = window.setTimeout(tick, Math.ceil(elapsed < 3_000 ? 3_000 - elapsed : 1_000 - elapsed % 1_000));
    };
    tick();
    return () => window.clearTimeout(timer);
  }, [startedAt]);
  return startedAt === undefined ? 0 : Math.floor(Math.max(0, now - startedAt) / 1_000);
}

/** Use only confirmed display names here. A cached name never supplies a selection. */
export function GpuProbeStatus({ probe, disabled }: { probe?: GpuProbe; disabled?: boolean }) {
  const { locale, t } = useI18n();
  const seconds = useElapsed(probe?.running ? probe.startedAt : undefined);
  if (!probe) return null;
  const zh = locale === "zh-CN";
  const { progress, running } = probe;
  const label = (source: GpuProbeSource) => sources[source][zh ? 0 : 1];
  const issues = gpuProbeIssues(probe);
  const waiting = (Object.keys(sources) as GpuProbeSource[]).filter(source => progress.stages[source] === "checking");
  const ready = (Object.keys(sources) as GpuProbeSource[]).filter(source => source !== "queue" && progress.stages[source] === "ready");
  const showPending = running && seconds >= 3;
  const names = (running || progress.stages.settings === "failed" || progress.stages.settings === "timeout")
    ? progress.names.join(zh ? "、" : ", ") : "";
  if (!showPending && !names && !issues.length) return null;
  const reason = (state?: GpuProbeState) => {
    if (state === "timeout") return t("hardware.timeout");
    if (state === "empty") return zh ? "未发现显卡" : "No graphics devices found";
    if (state === "unsupported") return zh ? "未找到可用于训练的显卡" : "No supported training GPU";
    if (state === "unconfirmed") return t("geometry.unconfirmed");
    return zh ? "检测失败" : "Check failed";
  };
  return <div className="gpu-probe-status">
    {names && <div role="status">{progress.cached
      ? zh ? "上次检测，待核实" : "Previous result, awaiting verification"
      : zh ? "已识别" : "Detected"} · {names}</div>}
    {showPending && ready.length > 0 && <div>{zh ? "已完成" : "Checked"} · {ready.map(label).join(zh ? "、" : ", ")}</div>}
    {showPending && <div className="gpu-probe-wait">
      <LoaderCircle className="spin" size={13} aria-hidden="true" />
      <span role="status">{t("hardware.checking")} · {waiting.map(label).join(zh ? "、" : ", ") || label("queue")}</span>
      <span role="timer">{seconds}{zh ? " 秒" : "s"}</span>
    </div>}
    {issues.map(source => <div className="gpu-probe-issue" key={source}>
      <CircleAlert size={13} aria-hidden="true" />
      <span role="status">{label(source)} · {reason(progress.stages[source])}</span>
      <button type="button" className="hardware-check-again" disabled={disabled || running}
        onClick={() => probe.retry(source)}>{zh ? `重试 ${label(source)}` : `Retry ${label(source)}`}</button>
    </div>)}
    {(showPending || issues.length > 0) && <div>
      {zh ? "可继续浏览项目。开始计算前会重新核验显卡。" : "You can browse projects. The GPU will be verified before computation."}
    </div>}
  </div>;
}
