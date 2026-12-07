import { Check, ChevronDown, CircleAlert, Cpu, LoaderCircle, Zap } from "lucide-react";
import { useEffect, useId, useLayoutEffect, useRef, useState, type CSSProperties, type KeyboardEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { localizePipelineMessage, useI18n, type TranslationKey } from "../i18n";
import type { ColmapAccelerationStatus, GeometryCapabilityStatus, GpuDeviceOption, GpuSelection, HardwareSettingsView } from "../types/pipeline";

export const deviceSelection = (device: GpuDeviceOption): GpuSelection => ({
  localDeviceId: device.localDeviceId,
  deviceKind: device.deviceKind,
  selectionConfidence: device.selectionConfidence,
});

export function selectedDevice(hardware: HardwareSettingsView | null, selection?: GpuSelection | null) {
  return selection ? hardware?.inventory.devices.find(device => device.localDeviceId === selection.localDeviceId
    && device.deviceKind === selection.deviceKind && device.selectionConfidence === selection.selectionConfidence) : undefined;
}

export function defaultDevice(hardware: HardwareSettingsView | null) {
  return selectedDevice(hardware, hardware?.settings.defaultGpu)
    ?? hardware?.inventory.devices.find(device => device.recommended)
    ?? hardware?.inventory.devices[0];
}

export function capabilityReady(status?: GeometryCapabilityStatus | null) {
  return status?.state === "gpu" || status?.state === "cpu" || status?.state === "mixed";
}

interface SelectorProps {
  hardware: HardwareSettingsView | null;
  selection?: GpuSelection | null;
  disabled?: boolean;
  onSelect: (selection: GpuSelection) => void;
  onRefresh?: () => void;
}

const NO_GPUS: GpuDeviceOption[] = [];

/** The trigger is inside the scrollable, scaled editor. Place the popup in the
 * viewport instead, so it never changes the hardware card's layout or clips. */
export function gpuDropdownPlacement(
  anchor: Pick<DOMRect, "left" | "top" | "bottom" | "width">,
  viewport: { width: number; height: number },
  scale = 1,
): CSSProperties {
  const zoom = Number.isFinite(scale) && scale > 0 ? scale : 1;
  const inset = 8;
  const gap = 4 * zoom;
  const width = Math.max(0, Math.min(anchor.width, viewport.width - 2 * inset));
  const left = Math.max(inset, Math.min(anchor.left, viewport.width - inset - width));
  const below = viewport.height - inset - anchor.bottom - gap;
  const above = anchor.top - inset - gap;
  const opensAbove = below < 120 * zoom && above > below;
  return {
    left, width: width / zoom,
    ...(opensAbove ? { bottom: viewport.height - anchor.top + gap } : { top: anchor.bottom + gap }),
    maxHeight: Math.max(0, Math.min(280, (opensAbove ? above : below) / zoom)),
    transform: `scale(${zoom})`, transformOrigin: opensAbove ? "bottom left" : "top left",
  };
}

export function GenerationGpuSelector({ hardware, selection, disabled, onSelect, onRefresh }: SelectorProps) {
  const { t } = useI18n();
  const id = useId();
  const device = selectedDevice(hardware, selection);
  const unavailable = Boolean(hardware && selection && !device);
  const devices = hardware?.inventory.devices ?? NO_GPUS;
  const blocked = Boolean(disabled || !devices.length);
  const [open, setOpen] = useState(false);
  const [activeId, setActiveId] = useState<string | null>(null);
  const [placement, setPlacement] = useState<CSSProperties>();
  const trigger = useRef<HTMLButtonElement>(null);
  const popup = useRef<HTMLDivElement>(null);
  const expanded = open && !blocked;
  const active = devices.find(item => item.localDeviceId === activeId) ?? device ?? devices[0];
  const optionId = (item: GpuDeviceOption) => `${id}-option-${devices.indexOf(item)}`;
  const deviceName = (item: GpuDeviceOption) => `${item.name}${item.duplicateModel ? ` · ${item.adapterIndex + 1}` : ""}`;
  const selectedName = device ? deviceName(device) : !hardware ? t("gpu.scanningDevices") : unavailable ? t("gpu.selectedUnavailable") : t("common.unavailable");

  useEffect(() => { if (blocked) setOpen(false); }, [blocked]);
  useLayoutEffect(() => {
    if (!expanded) return;
    const measure = () => {
      if (!trigger.current) return;
      const frame = trigger.current.closest(".interface-frame");
      const scale = frame ? Number.parseFloat(getComputedStyle(frame).getPropertyValue("--ui-scale")) : 1;
      const anchor = trigger.current.getBoundingClientRect();
      const pane = trigger.current.closest(".control-pane")?.getBoundingClientRect();
      if (anchor.height > 0 && (anchor.bottom <= Math.max(0, pane?.top ?? 0) || anchor.top >= Math.min(window.innerHeight, pane?.bottom ?? window.innerHeight))) {
        setOpen(false);
        return;
      }
      setPlacement(gpuDropdownPlacement(anchor, { width: window.innerWidth, height: window.innerHeight }, scale));
    };
    const scroll = (event: Event) => {
      if (!(event.target instanceof Node) || !popup.current?.contains(event.target)) measure();
    };
    measure();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    if (trigger.current) observer?.observe(trigger.current);
    const frame = trigger.current?.closest(".interface-frame");
    if (frame) observer?.observe(frame);
    window.addEventListener("resize", measure);
    window.addEventListener("scroll", scroll, { capture: true, passive: true });
    return () => {
      observer?.disconnect(); window.removeEventListener("resize", measure);
      window.removeEventListener("scroll", scroll, true);
    };
  }, [expanded]);
  useEffect(() => {
    if (!expanded) return;
    const outside = (event: PointerEvent) => {
      if (event.target instanceof Node && !trigger.current?.contains(event.target) && !popup.current?.contains(event.target)) setOpen(false);
    };
    const hidden = () => { if (document.hidden) setOpen(false); };
    const blurred = () => setOpen(false);
    document.addEventListener("pointerdown", outside, true);
    window.addEventListener("blur", blurred);
    document.addEventListener("visibilitychange", hidden);
    return () => {
      document.removeEventListener("pointerdown", outside, true);
      window.removeEventListener("blur", blurred);
      document.removeEventListener("visibilitychange", hidden);
    };
  }, [expanded]);
  const activeOptionId = active ? optionId(active) : undefined;
  useEffect(() => {
    if (expanded && placement && activeOptionId) document.getElementById(activeOptionId)?.scrollIntoView?.({ block: "nearest" });
  }, [expanded, placement, activeOptionId]);

  const openMenu = () => {
    if (blocked) return;
    setActiveId(device?.localDeviceId ?? devices[0]?.localDeviceId ?? null);
    setOpen(true);
  };
  const choose = (item: GpuDeviceOption) => {
    setOpen(false);
    trigger.current?.focus({ preventScroll: true });
    if (item.localDeviceId !== device?.localDeviceId) onSelect(deviceSelection(item));
  };
  const onKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
    if (blocked) return;
    if (event.key === "Escape" && expanded) {
      event.preventDefault(); event.stopPropagation(); setOpen(false); return;
    }
    if (event.key === "Tab") { setOpen(false); return; }
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      if (expanded && active) choose(active); else openMenu();
      return;
    }
    if (["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) {
      event.preventDefault();
      if (!expanded) openMenu();
      const index = expanded && active ? devices.indexOf(active) : device ? devices.indexOf(device) : 0;
      const next = event.key === "Home" ? 0 : event.key === "End" ? devices.length - 1
        : !expanded ? index : event.key === "ArrowDown" ? Math.min(index + 1, devices.length - 1) : Math.max(index - 1, 0);
      setActiveId(devices[next]?.localDeviceId ?? null);
    }
  };

  return <div className="generation-gpu-selector">
    <label id={`${id}-label`} htmlFor={id}>{t("gpu.generationDevice")}</label>
    <button ref={trigger} id={id} className="generation-gpu-trigger" type="button" role="combobox"
      disabled={blocked} aria-labelledby={`${id}-label`} aria-describedby={`${id}-value`}
      aria-haspopup="listbox" aria-expanded={expanded} aria-controls={expanded ? `${id}-listbox` : undefined}
      aria-activedescendant={expanded && placement ? activeOptionId : undefined} data-device-id={device?.localDeviceId ?? ""}
      onClick={() => { if (expanded) setOpen(false); else openMenu(); }} onKeyDown={onKeyDown}
      onBlur={event => { if (event.relatedTarget instanceof Node && !popup.current?.contains(event.relatedTarget)) setOpen(false); }}>
      <span id={`${id}-value`} className="generation-gpu-value" title={selectedName}>{selectedName}{device?.recommended && <span className="generation-gpu-recommended"> · {t("gpu.recommended")}</span>}</span>
      <span className="generation-gpu-arrow"><ChevronDown size={15} aria-hidden="true" /></span>
    </button>
    {expanded && placement && createPortal(<div ref={popup} id={`${id}-listbox`} className="generation-gpu-menu" role="listbox" aria-labelledby={`${id}-label`} style={placement}>
      {devices.map(item => <div key={item.localDeviceId} id={optionId(item)} role="option"
        aria-selected={device?.localDeviceId === item.localDeviceId} data-device-id={item.localDeviceId}
        className={`generation-gpu-option${active?.localDeviceId === item.localDeviceId ? " active" : ""}`}
        onMouseDown={event => event.preventDefault()} onPointerEnter={() => setActiveId(item.localDeviceId)} onClick={() => choose(item)}>
        <span className="generation-gpu-option-name">{deviceName(item)}</span>
        {item.recommended && <span className="generation-gpu-recommended">{t("gpu.recommended")}</span>}
        <span className="generation-gpu-check">{device?.localDeviceId === item.localDeviceId && <Check size={15} aria-hidden="true" />}</span>
      </div>)}
    </div>, document.body)}
    {unavailable && <small className="generation-gpu-warning" role="status">{t("gpu.selectedUnavailable")}</small>}
    {hardware?.inventory.devices.some(item => item.duplicateModel) && <small className="generation-gpu-warning">{t("gpu.duplicateWarning")}</small>}
    {onRefresh && (!hardware || !device) && <button className="hardware-check-again" type="button" disabled={disabled} onClick={onRefresh}>{t("geometry.checkAgain")}</button>}
  </div>;
}

export function GenerationHardwareSection({ children }: { children: ReactNode }) {
  const { t } = useI18n();
  const headingId = useId();
  return <section className="form-section generation-hardware-section" aria-labelledby={headingId}>
    <h2 id={headingId} className="field-label generation-hardware-heading">{t("settings.hardware")}</h2>
    <div className="generation-hardware">{children}</div>
  </section>;
}

function ColmapState({ status }: { status: ColmapAccelerationStatus | null }) {
  const { locale, t } = useI18n();
  const temporary = status?.detectionState === "temporarilyUnavailable";
  const warning = temporary || Boolean(status && !["nvidiaSmiNotFound", "noNvidiaGpu", "macOsCpuOnly"].includes(status.reasonCode) && status.backend !== "gpu");
  return <div className={`acceleration-status ${warning ? "warning" : status?.backend === "gpu" ? "gpu" : "cpu"}`} aria-live="polite">
    <span className="acceleration-icon">{!status ? <LoaderCircle className="spin" size={17} /> : warning ? <CircleAlert size={17} /> : status.backend === "gpu" ? <Zap size={17} fill="currentColor" /> : <Cpu size={17} />}</span>
    <span>
      <strong>{!status ? t("gpu.detecting") : temporary ? t("gpu.temporarilyUnavailable") : status.backend === "gpu" ? t("gpu.enabled") : t("gpu.cpu")}</strong>
      <small>{!status ? t("gpu.reading") : temporary ? `${t("gpu.temporaryHint")}${status.device ? ` · ${status.device.name}` : ""}`
        : status.backend === "gpu" && status.device ? `${status.device.name}${status.device.totalMemoryMb ? ` · ${t("gpu.memory", { value: (status.device.totalMemoryMb / 1024).toFixed(1) })}` : ""} · ${t("gpu.driver", { value: status.device.driverVersion })} · Compute Capability ${status.device.computeCapability}`
        : status.reasonCode === "macOsCpuOnly" ? localizePipelineMessage(locale, status.reason)
        : `${localizePipelineMessage(locale, status.reason)} · ${t("gpu.requirements", { driver: status.requirements.minimumDriverVersion, capability: status.requirements.minimumComputeCapability })}`}</small>
    </span>
  </div>;
}

const reasonKeys: Record<NonNullable<GeometryCapabilityStatus["reason"]>, TranslationKey> = {
  resources: "geometry.checkResources", device: "geometry.checkDevice", capacity: "geometry.checkCapacity",
  start: "geometry.checkStart", output: "geometry.checkOutput", timeout: "geometry.checkTimeoutDetail",
};

export function GenerationHardwarePanel({ status, capability, statusId, normalsOnly, ...selector }: SelectorProps & {
  status: ColmapAccelerationStatus | null;
  capability?: GeometryCapabilityStatus | null;
  statusId: string;
  normalsOnly: boolean;
}) {
  const { t } = useI18n();
  const device = selectedDevice(selector.hardware, selector.selection);
  const ready = capabilityReady(capability);
  const warning = capability?.state === "timeout" || capability?.state === "unavailable";
  const title = !device ? t("geometry.checkPending") : !capability ? t("geometry.checking")
    : ready ? t("geometry.available") : capability.state === "timeout" ? t("geometry.checkTimeout") : t("geometry.checkUnavailable");
  const detail = !device ? t("geometry.checkSelectGpu") : !capability ? t("geometry.checkingDetail")
    : capability.state === "gpu" ? t("geometry.usingGpu", { device: device.name })
    : capability.state === "cpu" ? t("geometry.cpuOnly") : capability.state === "mixed" ? t("geometry.mixedCompute")
    : t(reasonKeys[capability.reason ?? "start"]);
  return <GenerationHardwareSection>
    <GenerationGpuSelector {...selector} />
    <div className="generation-hardware-states">
      <ColmapState status={status} />
      <div id={statusId} className={`acceleration-status ${warning ? "warning" : capability?.state === "gpu" || capability?.state === "mixed" ? "gpu" : "cpu"}`} aria-live="polite">
        <span className="acceleration-icon">{warning ? <CircleAlert size={17} /> : device && !capability ? <LoaderCircle className="spin" size={17} /> : capability?.state === "gpu" || capability?.state === "mixed" ? <Zap size={17} fill="currentColor" /> : <Cpu size={17} />}</span>
        <span><strong>{title}</strong><small>{detail}</small>
          {device && normalsOnly && <small>{t("geometry.normalsOnly")}</small>}
          {warning && device && selector.onRefresh && <button type="button" className="hardware-check-again" onClick={selector.onRefresh} disabled={selector.disabled}>{t("geometry.checkAgain")}</button>}
        </span>
      </div>
    </div>
  </GenerationHardwareSection>;
}
