import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type CSSProperties } from "react";
import { ChevronRight, CircleCheck, LoaderCircle, TriangleAlert } from "lucide-react";
import { localizePipelineMessage, useI18n, type TranslationKey } from "../i18n";
import { displayPath } from "../lib/displayPath";
import type { EngineKind, EngineStatus, GeometryModelStatus } from "../types/pipeline";

const ENGINE_LABELS: Record<EngineKind, string> = {
  ffmpeg: "FFmpeg", ffprobe: "FFprobe", colmap: "COLMAP", brush: "Brush",
};
const OPEN_DELAY_MS = 150;
const CLOSE_DELAY_MS = 200;
const PANEL_WIDTH = 320;

type RowStatus = { label: TranslationKey; hint?: TranslationKey };
const MODEL_STATUS: Record<GeometryModelStatus["state"], RowStatus> = {
  ready: { label: "top.modelReady" },
  deferred: { label: "geometry.runtime" },
  checking: { label: "hardware.checking" },
  notConfigured: { label: "top.modelNotConfigured" },
  incomplete: { label: "history.unfinished", hint: "top.retryModel" },
  invalid: { label: "top.modelFailed", hint: "top.restoreModel" },
};

// The probe remains authoritative. Narrow the advice only for known failure signals.
function engineStatus(engine: EngineStatus): RowStatus {
  if (engine.canStart) return { label: "common.ready" };
  if (!engine.exists) return { label: "top.engineMissing", hint: "top.restoreEngine" };
  if (engine.acceleration?.reasonCode === "probeTimeout" || engine.detail === "COLMAP detection timed out") {
    return { label: "hardware.timeout", hint: "top.retryEngine" };
  }
  if (/0xc0000135|-1073741515|missing runtime dependency/i.test(engine.detail)) {
    return { label: "top.engineDependency", hint: "top.restoreEngine" };
  }
  if (/版本\/commit 不匹配|缺少 OOOSplat 所需|OOOBrush CLI 参数检查失败|需要 OOOBrush/.test(engine.detail)) {
    return { label: "top.engineMismatch", hint: "top.restoreEngine" };
  }
  return { label: "top.engineFailed", hint: "top.retryEngine" };
}

function DiagnosticRow({ data, status, sharedHintId }: {
  data: EngineStatus | GeometryModelStatus;
  status: RowStatus;
  sharedHintId?: string;
}) {
  const { locale, t } = useI18n();
  const [expanded, setExpanded] = useState(false);
  const id = useId();
  const engine = "kind" in data ? data : null;
  const name = engine ? ENGINE_LABELS[engine.kind] : "MoGe-2";
  const { label, hint } = status;
  const ready = "kind" in data ? data.canStart : data.state === "ready";
  const hasDetails = !!(engine || data.path || data.detail);
  const heading = <>
    <strong>{name}</strong>
    <span className={hint ? "engine-issue" : ready ? "engine-available" : undefined} aria-live="polite">{t(label)}</span>
    {hasDetails && <ChevronRight size={13} aria-hidden="true" />}
  </>;
  return <section className="engine-diagnostics-item" aria-label={name}>
    {hasDetails ? <button type="button" className="engine-item-heading"
      aria-expanded={expanded} aria-controls={expanded ? id : undefined}
      aria-describedby={hint ? sharedHintId ?? id + "-hint" : undefined}
      onClick={() => setExpanded(value => !value)}>{heading}</button>
      : <div className="engine-item-heading">{heading}</div>}
    {hint && !sharedHintId && <p className="engine-item-hint" id={id + "-hint"}>{t(hint)}</p>}
    {hasDetails && expanded && <div className="engine-item-diagnostics" id={id}>
      {engine && <div className="engine-item-flags">
        <span>{t("top.engineExists")}<b>{t(engine.exists ? "top.yes" : "top.no")}</b></span>
        <span>{t("top.engineCanStart")}<b>{t(engine.canStart ? "top.yes" : "top.no")}</b></span>
      </div>}
      {data.path && <dl className="engine-item-path"><dt>{t("top.enginePath")}</dt><dd>{displayPath(data.path)}</dd></dl>}
      {data.detail && <pre className="engine-item-detail">{localizePipelineMessage(locale, data.detail)}</pre>}
    </div>}
  </section>;
}

function Diagnostics({ engines, model }: { engines: EngineStatus[]; model?: GeometryModelStatus }) {
  const { t } = useI18n();
  const id = useId();
  const rows = engines.map(engine => ({ engine, status: engineStatus(engine) }));
  const hints = rows.flatMap(({ status }) => status.hint ? [status.hint] : []);
  const shared = hints.length > 1 && hints.every(hint => hint === hints[0]) ? hints[0] : undefined;
  return <>
    {shared && <p className="engine-item-hint" id={id}>{t(shared)}</p>}
    {rows.map(({ engine, status }) => <DiagnosticRow key={engine.kind} data={engine} status={status}
      sharedHintId={shared ? id : undefined} />)}
    {model && <DiagnosticRow data={model} status={MODEL_STATUS[model.state]} />}
  </>;
}

/** All coordinates are viewport pixels; returned sizes are pre-transform CSS pixels. */
export function enginePanelLayout(
  anchor: Pick<DOMRect, "right" | "bottom">,
  viewport: { width: number; height: number },
  scale = 1,
): CSSProperties {
  const zoom = Number.isFinite(scale) && scale > 0 ? scale : 1;
  const width = Math.min(PANEL_WIDTH, Math.max(0, viewport.width - 24) / zoom);
  const left = Math.max(12, Math.min(anchor.right - width * zoom, viewport.width - width * zoom - 12));
  return {
    width,
    right: (anchor.right - left - width * zoom) / zoom,
    maxHeight: Math.min(520, Math.max(0, viewport.height - anchor.bottom - 8 * zoom - 12) / zoom),
  };
}

export function EngineStatusPopover({ engines, model, onManage }: { engines: EngineStatus[]; model?: GeometryModelStatus; onManage?: () => void }) {
  const { t } = useI18n();
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const openTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const closeTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const restoringFocus = useRef(false);
  const [open, setOpen] = useState(false);
  const [layout, setLayout] = useState<CSSProperties>({});
  const id = useId();
  const modelIssue = model?.state === "invalid" || model?.state === "incomplete";
  const coreIssueCount = engines.filter(engine => !engine.canStart).length;
  const issueCount = coreIssueCount + (modelIssue ? 1 : 0);
  const checking = engines.length === 0;
  const summary = checking ? t("top.checkingEngines") : issueCount === 1 ? t("top.engineIssue")
    : issueCount ? t("top.engineIssues", { count: issueCount }) : t("top.enginesReady");

  const clearTimers = useCallback(() => {
    if (openTimer.current !== null) clearTimeout(openTimer.current);
    if (closeTimer.current !== null) clearTimeout(closeTimer.current);
    openTimer.current = closeTimer.current = null;
  }, []);

  const dismiss = useCallback((restoreFocus = false) => {
    clearTimers();
    if (restoreFocus && panel.current?.contains(document.activeElement)) {
      restoringFocus.current = true;
      trigger.current?.focus({ preventScroll: true });
      restoringFocus.current = false;
    }
    setOpen(false);
  }, [clearTimers]);

  useEffect(() => {
    const outside = (event: PointerEvent) => {
      if (event.target instanceof Node && !root.current?.contains(event.target)) dismiss();
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !event.defaultPrevented && (panel.current || openTimer.current !== null)) {
        event.preventDefault();
        dismiss(true);
      }
    };
    const hidden = () => { if (document.hidden) dismiss(); };
    document.addEventListener("pointerdown", outside);
    document.addEventListener("keydown", escape);
    document.addEventListener("visibilitychange", hidden);
    return () => {
      clearTimers();
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("keydown", escape);
      document.removeEventListener("visibilitychange", hidden);
    };
  }, [clearTimers, dismiss]);

  useLayoutEffect(() => {
    if (!open) return;
    const measure = () => {
      if (!trigger.current) return;
      const frame = root.current?.closest(".interface-frame");
      const scale = frame ? Number.parseFloat(getComputedStyle(frame).getPropertyValue("--ui-scale")) : 1;
      const next = enginePanelLayout(trigger.current.getBoundingClientRect(), {
        width: window.innerWidth, height: window.innerHeight,
      }, scale);
      setLayout(previous => previous.width === next.width && previous.right === next.right && previous.maxHeight === next.maxHeight ? previous : next);
    };
    measure();
    window.addEventListener("resize", measure);
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    if (trigger.current) observer?.observe(trigger.current);
    const frame = root.current?.closest(".interface-frame");
    if (frame) observer?.observe(frame);
    return () => { window.removeEventListener("resize", measure); observer?.disconnect(); };
  }, [open]);

  return <div ref={root} className="engine-diagnostics" onMouseEnter={() => {
    clearTimers();
    if (!open) openTimer.current = setTimeout(() => {
      openTimer.current = null;
      setOpen(true);
    }, OPEN_DELAY_MS);
  }} onMouseLeave={() => {
    clearTimers();
    closeTimer.current = setTimeout(() => { closeTimer.current = null; setOpen(false); }, CLOSE_DELAY_MS);
  }} onFocus={() => {
    if (!restoringFocus.current) { clearTimers(); setOpen(true); }
  }} onBlur={event => {
    if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) dismiss();
  }}>
    <button ref={trigger} id={`${id}-trigger`} className="engine-summary" type="button" aria-label={summary}
      aria-describedby={onManage ? `${id}-shortcut` : undefined} data-engines-ready={!checking && coreIssueCount === 0}
      aria-expanded={open} aria-controls={open ? id : undefined} onClick={() => {
      if (onManage) { dismiss(); onManage(); }
      else { clearTimers(); setOpen(true); }
    }}>
      {checking ? <LoaderCircle size={16} className="spin" aria-hidden="true" />
        : issueCount ? <TriangleAlert size={16} className="engine-warning" aria-hidden="true" />
        : <CircleCheck size={16} aria-hidden="true" />}
      <span className="visually-hidden">{summary}</span>
    </button>
    {onManage && <span id={`${id}-shortcut`} className="visually-hidden">{t("parts.title")}</span>}
    {open ? <div ref={panel} id={id} className="engine-diagnostics-panel" role="region" aria-labelledby={`${id}-trigger`} tabIndex={0} style={layout}>
      <p className="engine-status-label">{summary}</p>
      {!checking && <Diagnostics engines={engines} model={model} />}
    </div> : null}
  </div>;
}
