import { Check, ChevronDown, CircleAlert, Cpu, Gpu, LoaderCircle, Minus, Zap } from "lucide-react";
import { useCallback, useEffect, useId, useState, type KeyboardEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { localizePipelineMessage, useI18n, type TranslationKey } from "../i18n";
import type { ColmapAccelerationStatus, DeviceGeometryCapability, GeometryCapabilityStatus, GeometryRunObservation, GpuDeviceOption, GpuSelection, HardwareSettingsView, ResolvedHardwareSummary } from "../types/pipeline";
import { useViewportDropdown } from "./useViewportDropdown";
export { viewportDropdownPlacement as gpuDropdownPlacement } from "./useViewportDropdown";

export const deviceSelection = (device: GpuDeviceOption): GpuSelection => ({
  localDeviceId: device.localDeviceId,
  deviceKind: device.deviceKind,
  selectionConfidence: device.selectionConfidence,
});

export function selectedDevice(hardware: HardwareSettingsView | null, selection?: GpuSelection | null) {
  return selection ? hardware?.inventory.devices.find(device => device.localDeviceId === selection.localDeviceId
    && device.deviceKind === selection.deviceKind) : undefined;
}

export function defaultDevice(hardware: HardwareSettingsView | null) {
  if (hardware?.settings.defaultGpu) return selectedDevice(hardware, hardware.settings.defaultGpu);
  return hardware?.inventory.devices.find(device => device.recommended)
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

export function GenerationGpuSelector({ hardware, selection, disabled, onSelect, onRefresh }: SelectorProps) {
  const { t } = useI18n();
  const id = useId();
  const device = selectedDevice(hardware, selection);
  const unavailable = Boolean(hardware && !device && (selection || !hardware.inventory.devices.length));
  const devices = hardware?.inventory.devices ?? NO_GPUS;
  const blocked = Boolean(disabled || !devices.length);
  const [open, setOpen] = useState(false);
  const [activeId, setActiveId] = useState<string | null>(null);
  const expanded = open && !blocked;
  const dismiss = useCallback(() => setOpen(false), []);
  const { trigger, popup, placement } = useViewportDropdown(expanded, dismiss);
  const active = devices.find(item => item.localDeviceId === activeId) ?? device ?? devices[0];
  const optionId = (item: GpuDeviceOption) => `${id}-option-${devices.indexOf(item)}`;
  const deviceName = (item: GpuDeviceOption) => `${item.name}${item.duplicateModel ? ` · ${item.adapterIndex + 1}` : ""}`;
  const selectedName = device ? deviceName(device) : !hardware ? t("gpu.scanningDevices") : unavailable ? t("gpu.selectedUnavailable") : t("common.unavailable");

  useEffect(() => { if (blocked) setOpen(false); }, [blocked]);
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
    <Gpu className="generation-gpu-icon" size={20} aria-hidden="true" />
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
    {unavailable && <small className="generation-gpu-warning" role="status">{t("geometry.unconfirmed")}</small>}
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

function RecordedGpuSelector({ deviceName }: { deviceName?: string | null }) {
  const { t } = useI18n();
  const id = useId();
  return <div className="generation-gpu-selector readonly">
    <Gpu className="generation-gpu-icon" size={20} aria-hidden="true" />
    <span id={id} className="generation-gpu-label">{t("gpu.generationDevice")}</span>
    <div className="generation-gpu-trigger" role="group" aria-labelledby={id}>
      <span className="generation-gpu-value" title={deviceName || undefined}>{deviceName || "—"}</span>
      <span className="generation-gpu-arrow" aria-hidden="true"><ChevronDown size={15} /></span>
    </div>
  </div>;
}

function RecordedColmapState({ status, resolved }: { status?: ColmapAccelerationStatus | null; resolved?: ResolvedHardwareSummary | null }) {
  const { locale, t } = useI18n();
  const temporary = status?.detectionState === "temporarilyUnavailable";
  const backend = status?.backend ?? resolved?.colmapBackend;
  const gpu = !temporary && backend === "gpu";
  const name = status?.device?.name ?? resolved?.deviceName;
  const memory = status?.device?.totalMemoryMb ?? resolved?.brushTotalMemoryMb;
  const detail = temporary ? "—" : gpu ? `${name || "—"}${memory ? ` · ${t("gpu.memory", { value: (memory / 1024).toFixed(1) })}` : ""}`
    : backend === "cpu" && status?.reason ? localizePipelineMessage(locale, status.reason) : "—";
  return <div className={`acceleration-status ${temporary ? "warning" : gpu ? "gpu" : "cpu"}`}>
    <span className="acceleration-icon">{temporary ? <CircleAlert size={17} /> : gpu ? <Zap size={17} fill="currentColor" /> : backend === "cpu" ? <Cpu size={17} /> : <Minus size={17} />}</span>
    <span><strong>{temporary ? t("gpu.temporarilyUnavailable") : gpu ? t("gpu.enabled") : backend === "cpu" ? t("gpu.cpu") : "COLMAP"}</strong><small>{detail}</small></span>
  </div>;
}

function recordedGeometryBackend(observation?: GeometryRunObservation | null) {
  if (!observation || observation.geometryMode === "off") return null;
  const inference = observation.inference?.backend;
  const freeSpace = observation.freeSpace?.backend;
  if (!inference || (observation.geometryMode !== "normals_only" && !freeSpace)) return null;
  if (observation.geometryMode !== "normals_only" && inference !== freeSpace) return "mixed";
  return inference === "webgpu" ? "gpu" : "cpu";
}

function RecordedGeometryState({ observation, deviceName }: { observation?: GeometryRunObservation | null; deviceName?: string | null }) {
  const { t } = useI18n();
  const backend = recordedGeometryBackend(observation);
  const gpu = backend === "gpu" || backend === "mixed";
  const detail = backend === "gpu" && deviceName ? t("geometry.usingGpu", { device: deviceName })
    : backend === "cpu" ? t("geometry.cpuOnly") : backend === "mixed"
      ? t(observation?.inference?.backend === "cpu" ? "geometry.inferenceCpu" : "geometry.computeCpu") : "—";
  return <div className={`acceleration-status ${gpu ? "gpu" : "cpu"}`}>
    <span className="acceleration-icon">{gpu ? <Zap size={17} fill="currentColor" /> : backend === "cpu" ? <Cpu size={17} /> : <Minus size={17} />}</span>
    <span><strong>{backend ? t("geometry.available") : t("geometry.label")}</strong><small>{detail}</small>
      {observation?.geometryMode === "normals_only" && <small>{t("geometry.normalsOnly")}</small>}
    </span>
  </div>;
}

/** Preserve actual historical computation when it exists. For an unfinished
 * task without such evidence, display the same capability check as the new
 * task page, but only for its bound or explicitly selected continuation GPU. */
export function HistoricalHardwarePanel({ completed, resolved, status, observation, selector, selectionAcceleration, geometryCapability, normalsOnly, onGeometryRefresh, active }: {
  completed: boolean;
  resolved?: ResolvedHardwareSummary | null;
  status?: ColmapAccelerationStatus | null;
  observation?: GeometryRunObservation | null;
  selector?: ReactNode;
  selectionAcceleration?: ColmapAccelerationStatus | null;
  geometryCapability?: DeviceGeometryCapability | null;
  normalsOnly?: boolean;
  onGeometryRefresh?: () => void;
  active?: boolean;
}) {
  const editable = !completed && Boolean(selector);
  const bound = resolved?.selection;
  const selected = geometryCapability?.selection;
  const matching = geometryCapability && (editable || !bound || (selected
    && selected.localDeviceId === bound.localDeviceId && selected.deviceKind === bound.deviceKind
    && selected.selectionConfidence === bound.selectionConfidence)) ? geometryCapability : null;
  const current = matching?.views?.[normalsOnly ? "normalsOnly" : "full"];
  const recorded = !editable && current?.reason !== "unconfirmed" && recordedGeometryBackend(observation);
  return <GenerationHardwareSection>
    {editable ? selector : <RecordedGpuSelector deviceName={resolved?.deviceName ?? matching?.deviceName} />}
    {!completed && <div className="generation-hardware-states">
      <RecordedColmapState status={editable ? selectionAcceleration : status} resolved={editable ? undefined : resolved} />
      {(!recorded && matching) || editable
        ? <GeometryCapabilityState deviceName={matching?.deviceName || resolved?.deviceName} capability={current} checking={matching?.checking ?? false}
          normalsOnly={normalsOnly} onRefresh={onGeometryRefresh} disabled={active} />
        : <RecordedGeometryState observation={observation} deviceName={resolved?.deviceName} />}
    </div>}
  </GenerationHardwareSection>;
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
  unconfirmed: "geometry.unconfirmed",
  start: "geometry.checkStart", output: "geometry.checkOutput", timeout: "geometry.checkTimeoutDetail",
};

export function GeometryCapabilityState({ deviceName, capability, statusId, normalsOnly, checking = Boolean(deviceName && !capability), onRefresh, disabled }: {
  deviceName?: string | null;
  capability?: GeometryCapabilityStatus | null;
  statusId?: string;
  normalsOnly?: boolean;
  checking?: boolean;
  onRefresh?: () => void;
  disabled?: boolean;
}) {
  const { t } = useI18n();
  const ready = capabilityReady(capability);
  const warning = capability?.state === "timeout" || capability?.state === "unavailable";
  const checkingNow = Boolean(deviceName && !capability && checking);
  const unconfirmed = capability?.reason === "unconfirmed";
  const title = !deviceName && !unconfirmed ? t("geometry.checkPending") : !capability ? t(checkingNow ? "geometry.checking" : "geometry.checkPending")
    : ready ? t("geometry.available") : capability.state === "timeout" ? t("geometry.checkTimeout") : t("geometry.checkUnavailable");
  const detail = unconfirmed ? t("geometry.unconfirmed") : !deviceName ? t("geometry.checkSelectGpu") : !capability ? (checkingNow ? t("geometry.checkingDetail") : "—")
    : capability.state === "gpu" ? t("geometry.usingGpu", { device: deviceName })
    : capability.state === "cpu" ? t("geometry.cpuOnly") : capability.state === "mixed"
      ? t(capability.inference === "cpu" ? "geometry.inferenceCpu" : capability.compute === "cpu" ? "geometry.computeCpu" : "geometry.mixedCompute")
    : t(reasonKeys[capability.reason ?? "start"]);
  return <div id={statusId} className={`acceleration-status ${warning ? "warning" : capability?.state === "gpu" || capability?.state === "mixed" ? "gpu" : "cpu"}`} aria-live="polite">
    <span className="acceleration-icon">{warning ? <CircleAlert size={17} /> : checkingNow ? <LoaderCircle className="spin" size={17} /> : capability?.state === "gpu" || capability?.state === "mixed" ? <Zap size={17} fill="currentColor" /> : <Cpu size={17} />}</span>
    <span><strong>{title}</strong><small>{detail}</small>
      {deviceName && normalsOnly && <small>{t("geometry.normalsOnly")}</small>}
      {(warning || capability?.state === "cpu" || capability?.state === "mixed") && (deviceName || unconfirmed) && onRefresh && <button type="button" className="hardware-check-again" onClick={onRefresh} disabled={disabled}>{t("geometry.checkAgain")}</button>}
    </span>
  </div>;
}

export function GenerationHardwarePanel({ status, capability, statusId, normalsOnly, checking, ...selector }: SelectorProps & {
  status: ColmapAccelerationStatus | null;
  capability?: GeometryCapabilityStatus | null;
  statusId: string;
  normalsOnly: boolean;
  checking?: boolean;
}) {
  const device = selectedDevice(selector.hardware, selector.selection);
  return <GenerationHardwareSection>
    <GenerationGpuSelector {...selector} />
    <div className="generation-hardware-states">
      <ColmapState status={status} />
      <GeometryCapabilityState deviceName={device?.name} capability={device ? capability : undefined} checking={checking} statusId={statusId}
        normalsOnly={normalsOnly} onRefresh={selector.onRefresh} disabled={selector.disabled} />
    </div>
  </GenerationHardwareSection>;
}
