import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { checkEngines, checkGeometryModel } from "../lib/backend";
import type { GpuProbe, GpuProbeRetry } from "../lib/gpuProbe";
import { useGenerationHardwareProbe } from "./useGenerationHardwareProbe";
import { capabilityReady, deviceSelection, selectedDevice, defaultDevice } from "../components/GenerationHardwarePanel";
import type { DeviceGeometryCapability, GeometryCapabilityStatus, GeometryModelStatus, GpuSelection, HardwareSettingsView } from "../types/pipeline";
import type { TaskDraft } from "./taskWorkspace";
import { analyzedSourceAlpha } from '../lib/materialMasks';
import type { GeometryCheck } from "../lib/geometryCheck";

export function normalsOnly(draft: TaskDraft) {
  // Removing a foreground occluder leaves a scene, not a cut-out subject.
  // A cleared Alpha binding is not a transparent target either.
  if (draft.reshootSource?.sourceAlphaChannel) return true;
  if (draft.inputs?.mode === 'materials') {
    return draft.inputs.items.some(item => item.masks
      ? !!item.masks.background
      : analyzedSourceAlpha(item, draft.inputAnalyses?.[item.id]) === true);
  }
  if (draft.inputs?.mode === 'colmap') {
    const masks = draft.inputs.input.masks;
    return masks ? !!masks.background : draft.colmapInspection?.sourceHasAlpha === true;
  }
  return Boolean(draft.video?.hasAlpha || draft.imageSequence?.hasAlpha
    || draft.reshootPlan?.hasAlpha
    || Object.values(draft.inputAnalyses ?? {}).some(a => a.video?.hasAlpha || a.imageSequence?.hasAlpha));
}

function capabilityKey(view: HardwareSettingsView | null, selection?: GpuSelection | null) {
  const device = selectedDevice(view, selection);
  return device ? JSON.stringify([device.localDeviceId, device.deviceKind, device.selectionConfidence,
    device.adapterIndex, device.driver, device.colmapGpuIndex]) : null;
}

type CheckedViews = NonNullable<DeviceGeometryCapability["views"]>;
const runtime: GeometryCapabilityStatus = { state: "runtime", reason: null };
const expectedGpu: GeometryCapabilityStatus = { state: "expectedGpu", reason: null };
const expectedCpu: GeometryCapabilityStatus = { state: "expectedCpu", reason: null };
const failed: GeometryCapabilityStatus = { state: "unavailable", reason: null };

// Preview only. CUDA/COLMAP acceleration does not establish a WebGPU binding.
// A transparent input needs inference alone, not the geometry compute backend.
function previewViews(model: GeometryModelStatus, hardware: HardwareSettingsView | null, gpu: GpuSelection): CheckedViews | null {
  if (model.state === "deferred") return { full: runtime, normalsOnly: runtime };
  if (model.state !== "ready") return null;
  if (model.provider === "cpu") return { full: expectedCpu, normalsOnly: expectedCpu };
  const target = hardware?.geometryTargets?.[gpu.localDeviceId];
  if (model.provider !== "gpu" || gpu.selectionConfidence === "ordered" || !target || target === "unknown") {
    return { full: runtime, normalsOnly: runtime };
  }
  return { full: target === "gpu" && model.gpuCompute ? expectedGpu : runtime, normalsOnly: expectedGpu };
}

export function useGenerationHardware(
  draft: TaskDraft | null,
  previewAllowed: boolean,
  settingsOpen: boolean,
  // An unbound target uses the default GPU. An explicit [] means no continuation.
  continuationDevices: readonly (GpuSelection | null | undefined)[] = [undefined],
  continuationNormalsOnly = false,
) {
  const [hardware, setHardware] = useState<HardwareSettingsView | null>(null);
  const hardwareRef = useRef(hardware);
  const [model, setModel] = useState<GeometryModelStatus>({ state: "checking" });
  const modelRequest = useRef<{ refresh: boolean; timer: number } | null>(null);
  // Only a real, failed admission blocks a specific card and mode. Never
  // treat a successful preview as a reusable native qualification.
  const [failures, setFailures] = useState<ReadonlySet<string>>(() => new Set());
  const inventoryRevision = useRef(0);
  const refreshingInventory = useRef(false);
  const { status: probeStatus, scan, dismiss } = useGenerationHardwareProbe();
  const loadModel = useCallback((refresh = false) => {
    const prior = modelRequest.current;
    if (prior && (!refresh || prior.refresh)) return;
    if (prior) window.clearTimeout(prior.timer);
    const request = { refresh, timer: 0 };
    modelRequest.current = request;
    const finish = (status: GeometryModelStatus) => {
      if (modelRequest.current !== request) return;
      window.clearTimeout(request.timer);
      modelRequest.current = null;
      setModel(status);
    };
    setModel({ state: "checking" });
    // Also bound a stalled IPC. Late replies must not replace another check.
    request.timer = window.setTimeout(() => finish({ state: "deferred", path: null }), 280);
    void checkGeometryModel(refresh).then(finish, () => finish({ state: "incomplete" }));
  }, []);
  const applyHardware = useCallback((result: HardwareSettingsView) => {
    hardwareRef.current = result;
    setHardware(result);
  }, []);
  const adoptHardware = useCallback((result: HardwareSettingsView) => {
    inventoryRevision.current += 1;
    refreshingInventory.current = false;
    dismiss();
    applyHardware(result);
  }, [applyHardware, dismiss]);
  const load = useCallback(async (refresh = false, retry?: GpuProbeRetry) => {
    const fullRefresh = refresh && !retry;
    if (refreshingInventory.current || (fullRefresh && modelRequest.current?.refresh)) return;
    const request = ++inventoryRevision.current;
    if (fullRefresh) {
      refreshingInventory.current = true;
      setFailures(new Set());
      loadModel(true);
    }
    const result = await scan(refresh, retry, hardwareRef.current);
    if (request !== inventoryRevision.current) return;
    refreshingInventory.current = false;
    // Keep the requested identity for recovery, but never let a failed
    // refresh make the previous device available for a new computation.
    applyHardware(result ?? {
      settings: hardwareRef.current?.settings ?? { defaultGpu: null, askOnMultipleGpus: true },
      inventory: { devices: [], recommendedDeviceId: null },
    });
  }, [applyHardware, loadModel, scan]);
  const displayedRevision = inventoryRevision.current;
  const probe: GpuProbe | undefined = probeStatus && {
    ...probeStatus,
    retry: source => {
      if (probeStatus.running || displayedRevision !== inventoryRevision.current) return;
      void load(true, { source, attempt: probeStatus.progress.attempt });
    },
  };
  // Only the core engines participate in the application's startup gate.
  const initialize = useCallback(() => {
    const status = checkEngines();
    void load();
    void loadModel();
    return status;
  }, [load, loadModel]);
  const wasSettingsOpen = useRef(settingsOpen);
  useEffect(() => {
    if (wasSettingsOpen.current && !settingsOpen) void load();
    wasSettingsOpen.current = settingsOpen;
  }, [settingsOpen, load]);
  const defaultGpu = defaultDevice(hardware);
  const defaultSelection = defaultGpu ? deviceSelection(defaultGpu) : hardware?.settings.defaultGpu ?? undefined;
  const selection = draft?.gpuSelection ?? defaultSelection;
  const requested = draft ? selection : continuationDevices.find(candidate => candidate != null);
  const probeSelection = requested ?? defaultSelection;
  const onlyNormals = draft ? normalsOnly(draft) : continuationNormalsOnly;
  const target = capabilityKey(hardware, probeSelection);
  // The same resource layout serves all GPUs. Switching devices recomputes
  // both hints from the inventory; no IPC on a switch or assistance toggle.
  const retryTarget = target && previewAllowed && !probeStatus?.running
    ? target + (onlyNormals ? ":normals" : ":full") : null;
  const activeTarget = useRef(retryTarget);
  useLayoutEffect(() => {
    activeTarget.current = retryTarget;
    return () => { activeTarget.current = null; };
  }, [retryTarget]);
  useLayoutEffect(() => () => {
    inventoryRevision.current += 1;
    refreshingInventory.current = false;
    if (modelRequest.current) window.clearTimeout(modelRequest.current.timer);
    modelRequest.current = null;
  }, []);
  const refresh = useCallback(() => { void load(true); }, [load]);

  // A disappeared saved selection is not replaced by a recommendation.
  const deviceFor = (item: TaskDraft) => item.gpuSelection
    ? selectedDevice(hardwareRef.current, item.gpuSelection) : defaultDevice(hardwareRef.current);
  const selectionFor = (item: TaskDraft): GpuSelection | undefined => {
    const d = deviceFor(item);
    return d ? deviceSelection(d) : undefined;
  };
  const viewsFor = (gpu: GpuSelection): CheckedViews | null => {
    if (refreshingInventory.current || modelRequest.current) return null;
    const device = selectedDevice(hardwareRef.current, gpu);
    if (!device) return null;
    const key = capabilityKey(hardwareRef.current, gpu);
    const views = previewViews(model, hardwareRef.current, deviceSelection(device));
    if (!views || failures.size === 0) return views;
    return {
      full: failures.has(key + ":full") ? failed : views.full,
      normalsOnly: failures.has(key + ":normals") ? failed : views.normalsOnly,
    };
  };
  const readyFor = (item: TaskDraft, gpu: GpuSelection) => {
    const views = viewsFor(gpu);
    return capabilityReady(normalsOnly(item) ? views?.normalsOnly : views?.full);
  };
  const admissionFailed = (item: TaskDraft, gpu: GpuSelection) => {
    const key = capabilityKey(hardwareRef.current, gpu);
    if (!key) return;
    const failure = key + (normalsOnly(item) ? ":normals" : ":full");
    setFailures(previous => new Set(previous).add(failure));
  };
  const capabilityFor = (gpu?: GpuSelection | null): DeviceGeometryCapability | null => {
    const device = selectedDevice(hardware, gpu);
    const k = capabilityKey(hardware, gpu);
    if (!device || !k) {
      if (!hardware || !gpu) return null;
      const unknown = { state: "unavailable", reason: "unconfirmed" } as const;
      return { selection: gpu, deviceName: "", views: { full: unknown, normalsOnly: unknown }, checking: false };
    }
    const views = viewsFor(deviceSelection(device));
    const checking = model.state === "checking" || refreshingInventory.current;
    const check: GeometryCheck | undefined = k === target ? {
      device: device.name,
      assistanceEnabled: previewAllowed ? draft?.geometryAssistanceEnabled : undefined,
      blocked: !previewAllowed || probeStatus?.running || checking,
    } : undefined;
    if (check && !check.blocked && retryTarget) {
      check.retry = () => {
        if (activeTarget.current !== retryTarget || refreshingInventory.current || modelRequest.current) return;
        setFailures(previous => {
          if (!previous.has(retryTarget)) return previous;
          const next = new Set(previous);
          next.delete(retryTarget);
          return next;
        });
        loadModel(true);
      };
    }
    return { selection: deviceSelection(device), deviceName: device.name, views, checking, modelState: model.state, check };
  };
  const selected = capabilityFor(selection);
  return {
    hardware, probe, model, selection, onlyNormals,
    capability: (onlyNormals ? selected?.views?.normalsOnly : selected?.views?.full) ?? null,
    selectedCapability: selected,
    initialize, refresh, load, adoptHardware, deviceFor, selectionFor, readyFor, capabilityFor, admissionFailed,
  };
}
