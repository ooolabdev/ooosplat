import { Box, Check, ChevronDown, CircleAlert, Cpu, Gpu, LoaderCircle, Minus, ScanLine, Zap } from "lucide-react";
import { useCallback, useEffect, useId, useState, type KeyboardEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { localizePipelineMessage, useI18n, type TranslationKey } from "../i18n";
import type { ColmapAccelerationStatus, DeviceGeometryCapability, GeometryCapabilityStatus, GeometryRunObservation, GpuDeviceOption, GpuSelection, HardwareSettingsView, ResolvedHardwareSummary } from "../types/pipeline";
import { useViewportDropdown } from "./useViewportDropdown";
import type { GpuProbe } from "../lib/gpuProbe";
import { GpuProbeStatus, gpuProbeIssues } from "./GpuProbeStatus";
import { GeometryCheckAgain, GeometryCheckFeedback, geometryRetryHint } from "./GeometryCheckFeedback";
export { viewportDropdownPlacement as gpuDropdownPlacement } from "./useViewportDropdown";

export const deviceSelection = (device: GpuDeviceOption): GpuSelection => ({
  localDeviceId: device.localDeviceId,
  deviceKind: device.deviceKind,
  selectionConfidence: device.selectionConfidence,
});

/** Keep an empty inventory on the same recovery path, without claiming a chip. */
export function usesAppleSiliconPanel(hardware: HardwareSettingsView | null) {
  return Boolean(hardware?.appleSilicon && hardware.inventory.devices.length <= 1);
}

function appleSiliconCandidate(hardware: HardwareSettingsView | null) {
  const device = hardware?.inventory.devices[0];
  return device?.localDeviceId.trim() && device.name.trim() ? device : undefined;
}

function sameSelection(left?: GpuSelection | null, right?: GpuSelection | null) {
  return left && right && left.localDeviceId === right.localDeviceId && left.deviceKind === right.deviceKind
    && left.selectionConfidence === right.selectionConfidence;
}

export function selectedDevice(hardware: HardwareSettingsView | null, selection?: GpuSelection | null) {
  if (!selection) return undefined;
  if (usesAppleSiliconPanel(hardware)) {
    const device = appleSiliconCandidate(hardware);
    return sameSelection(device, selection) ? device : undefined;
  }
  return hardware?.inventory.devices.find(device => device.localDeviceId === selection.localDeviceId
    && device.deviceKind === selection.deviceKind);
}

export function defaultDevice(hardware: HardwareSettingsView | null) {
  if (hardware?.settings.defaultGpu) return selectedDevice(hardware, hardware.settings.defaultGpu);
  if (usesAppleSiliconPanel(hardware)) return appleSiliconCandidate(hardware);
  return hardware?.inventory.devices.find(device => device.recommended)
    ?? hardware?.inventory.devices[0];
}

export function capabilityReady(status?: GeometryCapabilityStatus | null) {
  return status?.state === "gpu" || status?.state === "cpu" || status?.state === "mixed"
    || status?.state === "expectedGpu" || status?.state === "expectedCpu" || status?.state === "runtime";
}

interface SelectorProps {
  hardware: HardwareSettingsView | null;
  probe?: GpuProbe;
  selection?: GpuSelection | null;
  disabled?: boolean;
  onSelect: (selection: GpuSelection) => void;
  onRefresh?: () => void;
}

function DeviceRecovery({ disabled, onRefresh, statusId, children }: Pick<SelectorProps, "disabled" | "onRefresh"> & {
  statusId?: string;
  children?: ReactNode;
}) {
  const { t } = useI18n();
  return <div className="hardware-device-recovery">
    <span id={statusId} role="status"><CircleAlert size={15} aria-hidden="true" />{t("geometry.unconfirmed")}</span>
    {onRefresh && <button type="button" className="hardware-check-again" disabled={disabled} onClick={onRefresh}>{t("geometry.checkAgain")}</button>}
    {children}
  </div>;
}

export function AppleSiliconDevice({ hardware, selection, disabled, onSelect, onRefresh, settings, statusId }: SelectorProps & {
  settings?: boolean;
  statusId?: string;
}) {
  const { t, formatNumber } = useI18n();
  const device = settings ? defaultDevice(hardware) : selectedDevice(hardware, selection);
  const memory = hardware?.appleSilicon?.unifiedMemoryMb;
  if (!device) {
    const candidate = appleSiliconCandidate(hardware);
    return <DeviceRecovery disabled={disabled} onRefresh={onRefresh} statusId={statusId}>
      {candidate && <button type="button" className="hardware-check-again" disabled={disabled}
        onClick={() => onSelect(deviceSelection(candidate))}>{t(settings ? "settings.useDefaultGpu" : "gpu.select", { device: candidate.name })}</button>}
    </DeviceRecovery>;
  }
  return <div className="apple-device">
    <Cpu size={20} strokeWidth={1.75} aria-hidden="true" />
    <strong>{device.name}</strong>
    {memory != null && Number.isFinite(memory) && memory > 0 && <small>{t("gpu.unifiedMemory", { value: formatNumber(memory / 1024) })}</small>}
  </div>;
}

export function GenerationGpuSelector(props: SelectorProps) {
  return <>
    {usesAppleSiliconPanel(props.hardware) ? <AppleSiliconDevice {...props} /> : <GenerationGpuDropdown {...props} />}
    <GpuProbeStatus probe={props.probe} disabled={props.disabled} />
  </>;
}

const NO_GPUS: GpuDeviceOption[] = [];

function GenerationGpuDropdown({ hardware, probe, selection, disabled, onSelect, onRefresh }: SelectorProps) {
  const { t, locale } = useI18n();
  const id = useId();
  const partial = probe?.running ? probe.progress.partial : undefined;
  const devices = partial?.devices ?? hardware?.inventory.devices ?? NO_GPUS;
  const device = partial ? devices.find(item => item.localDeviceId === selection?.localDeviceId
    && item.deviceKind === selection.deviceKind) : selectedDevice(hardware, selection);
  const hasIssue = probe && !devices.length && gpuProbeIssues(probe).length > 0;
  const unavailable = Boolean(!probe?.running && !hasIssue && hardware && !device && (selection || !devices.length));
  const blocked = Boolean(disabled || !devices.length || (probe?.running && !partial));
  const [open, setOpen] = useState(false);
  const [activeId, setActiveId] = useState<string | null>(null);
  const expanded = open && !blocked;
  const dismiss = useCallback(() => setOpen(false), []);
  const { trigger, popup, placement } = useViewportDropdown(expanded, dismiss);
  const active = devices.find(item => item.localDeviceId === activeId) ?? device ?? devices[0];
  const optionId = (item: GpuDeviceOption) => `${id}-option-${devices.indexOf(item)}`;
  const deviceName = (item: GpuDeviceOption) => `${item.name}${item.duplicateModel ? ` · ${item.adapterIndex + 1}` : ""}`;
  const selectedName = device ? deviceName(device) : partial ? (locale === "zh-CN" ? "选择显卡" : "Select a GPU")
    : probe?.running || !hardware ? t("gpu.scanningDevices") : unavailable ? t("gpu.selectedUnavailable") : t("common.unavailable");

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
      <span id={`${id}-value`} className="generation-gpu-value" title={selectedName}>{selectedName}{!partial && device?.recommended && <span className="generation-gpu-recommended"> · {t("gpu.recommended")}</span>}</span>
      <span className="generation-gpu-arrow"><ChevronDown size={15} aria-hidden="true" /></span>
    </button>
    {expanded && placement && createPortal(<div ref={popup} id={`${id}-listbox`} className="generation-gpu-menu" role="listbox" aria-labelledby={`${id}-label`} style={placement}>
      {devices.map(item => <div key={item.localDeviceId} id={optionId(item)} role="option"
        aria-selected={device?.localDeviceId === item.localDeviceId} data-device-id={item.localDeviceId}
        className={`generation-gpu-option${active?.localDeviceId === item.localDeviceId ? " active" : ""}`}
        onMouseDown={event => event.preventDefault()} onPointerEnter={() => setActiveId(item.localDeviceId)} onClick={() => choose(item)}>
        <span className="generation-gpu-option-name">{deviceName(item)}</span>
        {!partial && item.recommended && <span className="generation-gpu-recommended">{t("gpu.recommended")}</span>}
        <span className="generation-gpu-check">{device?.localDeviceId === item.localDeviceId && <Check size={15} aria-hidden="true" />}</span>
      </div>)}
    </div>, trigger.current?.closest('dialog[open]') ?? document.body)}
    {unavailable && <small className="generation-gpu-warning" role="status">{t("geometry.unconfirmed")}</small>}
    {devices.some(item => item.duplicateModel) && <small className="generation-gpu-warning">{t("gpu.duplicateWarning")}</small>}
    {onRefresh && !probe?.running && !hasIssue && (!hardware || !device) && <button className="hardware-check-again" type="button" disabled={disabled} onClick={onRefresh}>{t("geometry.checkAgain")}</button>}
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

function RecordedGpuDevice({ deviceName }: { deviceName?: string | null }) {
  const { t } = useI18n();
  return <div className="generation-gpu-selector readonly">
    <Gpu className="generation-gpu-icon" size={20} aria-hidden="true" />
    <span className="generation-gpu-label">{t("gpu.generationDevice")}</span>
    <span className="generation-gpu-value" title={deviceName || undefined}>{deviceName || "—"}</span>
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
export function HistoricalHardwarePanel({ completed, resolved, savedSelection, status, observation, selector, selectionAcceleration, geometryCapability, normalsOnly, onGeometryRefresh, active }: {
  completed: boolean;
  resolved?: ResolvedHardwareSummary | null;
  savedSelection?: GpuSelection | null;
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
  const bound = resolved?.selection ?? savedSelection;
  const matching = editable || sameSelection(bound, geometryCapability?.selection) ? geometryCapability : null;
  const current = matching?.views?.[normalsOnly ? "normalsOnly" : "full"];
  const missing = !editable && bound && geometryCapability && (!matching?.deviceName || current?.reason === "unconfirmed");
  const recorded = !editable && recordedGeometryBackend(observation);
  return <GenerationHardwareSection>
    {editable ? selector : <RecordedGpuDevice deviceName={resolved?.deviceName} />}
    {!completed && missing && <DeviceRecovery disabled={active} onRefresh={onGeometryRefresh} />}
    {!completed && <div className="generation-hardware-states">
      <RecordedColmapState status={editable ? selectionAcceleration : status} resolved={editable ? undefined : resolved} />
      {(!recorded && !missing && matching) || editable
        ? <GeometryCapabilityState deviceName={matching?.deviceName} capability={current} check={matching?.check} checking={matching?.checking ?? false} modelState={matching?.modelState}
          normalsOnly={normalsOnly} onRefresh={matching?.deviceName ? onGeometryRefresh : undefined} disabled={active} />
        : <RecordedGeometryState observation={observation} deviceName={resolved?.deviceName} />}
    </div>}
  </GenerationHardwareSection>;
}

function ColmapState({ status, probe, device }: { status: ColmapAccelerationStatus | null; probe?: GpuProbe; device?: GpuDeviceOption }) {
  const { locale, t } = useI18n();
  const stages = probe?.progress.stages;
  const problem = [stages?.colmap, ...(device?.vendor === "NVIDIA" ? [stages?.nvidia, stages?.cuda] : [])]
    .find(state => state === "timeout" || state === "failed");
  if (probe && !probe.running && (!status || problem)) {
    return <div className="acceleration-status" aria-live="polite">
      <span className="acceleration-icon"><Minus size={17} aria-hidden="true" /></span>
      <span><strong>COLMAP</strong><small>{t(problem === "timeout" ? "hardware.timeout" : problem ? "common.unavailable" : "hardware.pending")}</small></span>
    </div>;
  }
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

function mixedInference(capability: GeometryCapabilityStatus) {
  if (capability.inference) return capability.inference === "webgpu" ? "gpu" : "cpu";
  if (capability.compute) return capability.compute === "webgpu" ? "cpu" : "gpu";
  return null;
}

function previewLabel(state?: GeometryCapabilityStatus["state"] | null): TranslationKey | null {
  if (state === "expectedGpu") return "geometry.expectedGpu";
  if (state === "expectedCpu") return "geometry.expectedCpu";
  if (state === "runtime") return "geometry.runtime";
  return null;
}

function modelProblem(state: DeviceGeometryCapability["modelState"]): TranslationKey | null {
  if (state === "invalid" || state === "notConfigured") return "geometry.missing";
  if (state === "incomplete") return "geometry.incomplete";
  return null;
}

export function GeometryCapabilityState({ deviceName, capability: result, statusId, normalsOnly, modelState, check, checking = Boolean(deviceName && !result), onRefresh, disabled }: {
  deviceName?: string | null;
  capability?: GeometryCapabilityStatus | null;
  check?: DeviceGeometryCapability["check"];
  modelState?: DeviceGeometryCapability["modelState"];
  statusId?: string;
  normalsOnly?: boolean;
  checking?: boolean;
  onRefresh?: () => void;
  disabled?: boolean;
}) {
  const { t, locale } = useI18n();
  const capability = !modelState || modelState === "ready" || modelState === "deferred" ? result : null;
  const estimate = previewLabel(capability?.state);
  const accelerated = capability?.state === "expectedGpu" || capability?.state === "gpu" || capability?.state === "mixed";
  const ready = capabilityReady(capability);
  const inference = capability?.state === "mixed" ? mixedInference(capability) : null;
  const problem = deviceName && modelProblem(modelState);
  const warning = Boolean(problem) || capability?.state === "timeout" || capability?.state === "unavailable";
  const checkingNow = Boolean(deviceName && !capability && !problem && (checking || modelState === "checking"));
  const unconfirmed = capability?.reason === "unconfirmed";
  const title = checkingNow ? t(modelState === "checking" ? "geometry.checkingResources" : "geometry.checking")
    : estimate || problem === "geometry.missing" ? t("geometry.label")
    : warning ? t(capability?.state === "timeout" ? "geometry.checkTimeout" : "geometry.checkUnavailable")
    : ready ? t("geometry.available") : t("geometry.checkPending");
  const detail = unconfirmed ? t("geometry.unconfirmed") : !deviceName ? t("geometry.checkSelectGpu") : problem ? t(problem) : !capability ? "—"
    : estimate ? t(estimate)
    : capability.state === "gpu" ? t("geometry.usingGpu", { device: deviceName })
    : capability.state === "cpu" ? t("geometry.willUseCpu") : capability.state === "mixed"
      ? t(inference === "cpu" ? "geometry.inferenceWillUseCpu" : !normalsOnly && inference === "gpu" ? "geometry.computeWillUseCpu" : "geometry.willUseCpu")
    : capability.state === "timeout" && check?.retry ? geometryRetryHint(locale)
    : t(capability.reason ? reasonKeys[capability.reason] : "geometry.incomplete");
  return <div id={statusId} className={`acceleration-status ${warning ? "warning" : accelerated ? "gpu" : "cpu"}`} aria-live="polite">
    <span className="acceleration-icon">{warning ? <CircleAlert size={17} /> : checkingNow ? <LoaderCircle className="spin" size={17} /> : accelerated ? <Zap size={17} fill="currentColor" /> : <Cpu size={17} />}</span>
    <span><strong>{title}</strong>
      {!(checkingNow && check?.progress) && <small>{detail}</small>}
      {check && (checkingNow || (warning && !unconfirmed)) && <GeometryCheckFeedback check={check} />}
      {deviceName && normalsOnly && <small>{t("geometry.normalsOnly")}</small>}
      {(warning || estimate && !accelerated || capability?.state === "cpu" || capability?.state === "mixed") && (deviceName || unconfirmed) && onRefresh
        && <GeometryCheckAgain check={check} onRefresh={onRefresh} disabled={disabled} />}
    </span>
  </div>;
}

interface HardwarePanelProps extends SelectorProps {
  status: ColmapAccelerationStatus | null;
  check?: DeviceGeometryCapability["check"];
  capability?: GeometryCapabilityStatus | null;
  statusId: string;
  normalsOnly: boolean;
  checking?: boolean;
  modelState?: DeviceGeometryCapability["modelState"];
}

function AppleSiliconStages({ status, capability: checked, statusId, normalsOnly, modelState, check, checking = !checked, disabled, onRefresh, probe }: HardwarePanelProps) {
  const { t, locale } = useI18n();
  const capability = !modelState || modelState === "ready" || modelState === "deferred" ? checked : null;
  const colmapUnavailable = status?.reasonCode === "colmapUnavailable" || status?.reasonCode === "probeTimeout"
    || status?.detectionState === "temporarilyUnavailable";
  const colmapIssue = probe?.progress.stages.colmap;
  const colmapResult = colmapIssue === "timeout" ? t("hardware.timeout") : colmapIssue === "failed" ? t("common.unavailable")
    : !status ? t("hardware.checking") : status.reasonCode === "probeTimeout" ? t("hardware.timeout")
    : colmapUnavailable ? t("common.unavailable") : status.backend.toUpperCase();
  const inference = capability?.state === "mixed" ? mixedInference(capability) : null;
  const problem = modelProblem(modelState);
  const state = problem ? "unavailable" : normalsOnly && capability?.state === "mixed" ? inference : capability?.state;
  const checkingNow = modelState === "checking" || checking;
  const warning = state === "unavailable" || state === "timeout";
  const retry = warning || state === "runtime" || state === "expectedCpu" || state === "cpu" || state === "mixed" || state === null;
  const retryButton = onRefresh && <dd><button type="button" className="hardware-check-again" disabled={disabled} onClick={onRefresh}>{t("geometry.checkAgain")}</button></dd>;
  let result: string, detail: string | undefined;
  switch (state) {
    case "expectedGpu":
    case "expectedCpu":
    case "runtime":
      result = t(previewLabel(state)!);
      if (normalsOnly) detail = t("geometry.normalsOnly");
      break;
    case "gpu":
    case "cpu":
      result = t(state === "gpu" ? "hardware.gpuAvailable" : "hardware.cpuOnly");
      detail = normalsOnly ? t("hardware.normalsDetail", { backend: state.toUpperCase() })
        : t(state === "gpu" ? "hardware.gpuDetail" : "hardware.cpuDetail");
      break;
    case "mixed":
      result = inference === "cpu" ? "CPU + GPU" : "GPU + CPU";
      detail = t(inference === "cpu" ? "hardware.cpuInference" : inference === "gpu" ? "hardware.gpuInference" : "geometry.mixedCompute");
      break;
    case "timeout":
      result = t("hardware.timeout");
      detail = check?.retry ? geometryRetryHint(locale) : t("geometry.checkTimeoutDetail");
      break;
    case "unavailable":
      result = t("common.unavailable");
      detail = t(problem ?? (capability?.reason ? reasonKeys[capability.reason] : "geometry.incomplete"));
      break;
    default:
      result = t(checkingNow ? "hardware.checking" : "hardware.pending");
      if (checkingNow) detail = t(modelState === "checking" ? "geometry.checkingResources" : "geometry.checking");
  }
  return <dl className="apple-hardware-stages">
    <div aria-live="polite">
      <dt><ScanLine size={16} strokeWidth={1.75} aria-hidden="true" /><span>{t("hardware.reconstruction")} <small>COLMAP</small></span></dt>
      <dd className={colmapUnavailable ? "warning" : status?.backend === "gpu" ? "gpu" : undefined}>
        {!status && (!probe || probe.running) && <LoaderCircle className="spin" size={14} aria-hidden="true" />}
        {colmapResult}
      </dd>
      {colmapUnavailable && !retry && colmapIssue !== "timeout" && colmapIssue !== "failed" && retryButton}
    </div>
    <div>
      <dt><Box size={16} strokeWidth={1.75} aria-hidden="true" /><span>{t("hardware.training")} <small>Brush</small></span></dt>
      <dd className="gpu">GPU · Metal</dd>
    </div>
    <div id={statusId} aria-live="polite">
      <dt><Zap size={16} strokeWidth={1.75} aria-hidden="true" /><span>{t("geometry.label")}</span></dt>
      <dd className={warning ? "warning" : state === "gpu" || state === "mixed" || state === "expectedGpu" ? "gpu" : undefined}>
        {warning ? <CircleAlert size={14} aria-hidden="true" /> : !capability && checkingNow && <LoaderCircle className="spin" size={14} aria-hidden="true" />}
        {result}
      </dd>
      {detail && detail !== result && <dd>{detail}</dd>}
      {check && (warning || checkingNow) && <GeometryCheckFeedback check={check} apple />}
      {retry && onRefresh && <dd><GeometryCheckAgain check={check} onRefresh={onRefresh} disabled={disabled} /></dd>}
    </div>
  </dl>;
}

export function GenerationHardwarePanel(props: HardwarePanelProps) {
  const { status, capability, statusId, normalsOnly, modelState, check, checking, ...selector } = props;
  const device = selectedDevice(selector.hardware, selector.selection);
  if (usesAppleSiliconPanel(selector.hardware)) return <GenerationHardwareSection>
    {device && capability?.reason === "unconfirmed"
      ? <DeviceRecovery disabled={selector.disabled} onRefresh={selector.onRefresh} statusId={statusId} />
      : <>
        <AppleSiliconDevice {...selector} statusId={statusId} />
        <GpuProbeStatus probe={selector.probe} disabled={selector.disabled} />
        {device && <AppleSiliconStages {...props} />}
      </>}
  </GenerationHardwareSection>;
  return <GenerationHardwareSection>
    <GenerationGpuSelector {...selector} />
    <div className="generation-hardware-states">
      <ColmapState status={status} probe={selector.probe} device={device} />
      <GeometryCapabilityState deviceName={device?.name} capability={device ? capability : undefined} check={check} checking={checking} modelState={modelState} statusId={statusId}
        normalsOnly={normalsOnly} onRefresh={selector.onRefresh} disabled={selector.disabled} />
    </div>
  </GenerationHardwareSection>;
}
