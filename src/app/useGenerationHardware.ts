import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { cancelGeometryCapability, checkEngines, checkGeometryCapabilities, checkGeometryCapability, checkGeometryModel, getGpuSettings } from "../lib/backend";
import { capabilityReady, deviceSelection, selectedDevice, defaultDevice } from "../components/GenerationHardwarePanel";
import type { DeviceGeometryCapability, GeometryCapabilityStatus, GeometryModelStatus, GpuSelection, HardwareSettingsView } from "../types/pipeline";
import type { TaskDraft } from "./taskWorkspace";
import { analyzedSourceAlpha } from '../lib/materialMasks';

export function normalsOnly(draft: TaskDraft) {
  // An explicitly chosen role is conservative until preparation knows its
  // effective pixels. A cleared Alpha binding is not a transparent target.
  if (draft.reshootSource?.sourceAlphaChannel) return true;
  if (draft.inputs?.mode === 'materials') {
    return draft.inputs.items.some(item => item.masks
      ? !!(item.masks.background || item.masks.foreground)
      : analyzedSourceAlpha(item, draft.inputAnalyses?.[item.id]) === true);
  }
  if (draft.inputs?.mode === 'colmap') {
    const masks = draft.inputs.input.masks;
    return masks ? !!(masks.background || masks.foreground) : draft.colmapInspection?.sourceHasAlpha === true;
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
const incomplete: GeometryCapabilityStatus = { state: "unavailable", reason: null };

async function qualify(selection: GpuSelection, onlyNormals: boolean, refresh: boolean): Promise<CheckedViews> {
  if (onlyNormals) {
    const result = await checkGeometryCapability(selection, true, refresh).catch(() => incomplete);
    return { normalsOnly: result };
  }
  return checkGeometryCapabilities(selection, refresh).catch(() => ({ full: incomplete }));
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
  const modelRequest = useRef<{ refresh: boolean } | null>(null);
  const modelPath = useRef<string | null>(null);
  const receipts = useRef(new Map<string, { views: CheckedViews; retryAt: number }>());
  const inventoryRevision = useRef(0);
  const refreshingInventory = useRef(false);
  const [revision, setRevision] = useState(0);
  const forceChecks = useRef(new Set<string>());
  const lastPreview = useRef<{ key: string; unfinished: keyof CheckedViews | null } | null>(null);
  const selectionRef = useRef<GpuSelection | undefined>(undefined);
  const pending = useRef<{ key: string; onlyNormals: boolean; refresh: boolean; started: boolean } | null>(null);
  const probeQueue = useRef<Promise<void>>(Promise.resolve());
  const cancelPending = useCallback(() => {
    const attempt = pending.current;
    pending.current = null;
    if (!attempt?.started) return;
    const cancelled = cancelGeometryCapability().catch(() => undefined);
    // Never race the new request against the old request's global cancellation.
    // Wait for the previous IPC to finish/reap its worker before starting it.
    probeQueue.current = Promise.all([probeQueue.current, cancelled]).then(() => undefined);
  }, []);
  // Model health belongs to the application. A refresh supersedes a startup
  // read, and both the hardware panel and the top bar observe the same result.
  const loadModel = useCallback(async (refresh = false) => {
    if (modelRequest.current && (!refresh || modelRequest.current.refresh)) return;
    const request = { refresh };
    modelRequest.current = request;
    cancelPending();
    setModel({ state: "checking" });
    const next = await checkGeometryModel(refresh).catch(() => ({ state: "incomplete" } as const));
    if (modelRequest.current !== request) return;
    modelRequest.current = null;
    const path = next.state === "ready" ? next.path : null;
    if (next.state !== "ready" || modelPath.current !== path) receipts.current.clear();
    modelPath.current = path;
    setModel(next);
  }, [cancelPending]);
  const applyHardware = useCallback((result: HardwareSettingsView, refreshTarget?: GpuSelection) => {
    const refreshed = capabilityKey(result, refreshTarget);
    const inventoryChanged = JSON.stringify(hardwareRef.current?.inventory) !== JSON.stringify(result.inventory);
    if (refreshed || inventoryChanged) {
      const live = new Set(result.inventory.devices.map(device => capabilityKey(result, deviceSelection(device))));
      if (pending.current && (pending.current.key === refreshed || !live.has(pending.current.key))) cancelPending();
      for (const key of receipts.current.keys()) {
        if (key === refreshed || !live.has(key)) receipts.current.delete(key);
      }
      setRevision(r => r + 1);
    }
    hardwareRef.current = result;
    setHardware(result);
  }, [cancelPending]);
  const adoptHardware = useCallback((result: HardwareSettingsView) => {
    inventoryRevision.current += 1;
    refreshingInventory.current = false;
    applyHardware(result);
  }, [applyHardware]);
  const load = useCallback(async (refresh = false) => {
    const target = refresh ? selectionRef.current : undefined;
    if (refreshingInventory.current || (refresh && (modelRequest.current?.refresh || pending.current?.refresh))) return;
    const request = ++inventoryRevision.current;
    if (refresh) {
      refreshingInventory.current = true;
      void loadModel(true);
      if (target) {
        forceChecks.current.add(target.localDeviceId);
        const key = capabilityKey(hardwareRef.current, target);
        if (key) receipts.current.delete(key);
      }
    }
    try {
      const result = await getGpuSettings(refresh);
      if (request === inventoryRevision.current) {
        refreshingInventory.current = false;
        applyHardware(result, target);
      }
    } catch {
      if (request !== inventoryRevision.current) return;
      refreshingInventory.current = false;
      if (!hardwareRef.current) {
        applyHardware({ settings: { defaultGpu: null, askOnMultipleGpus: true },
          inventory: { devices: [], recommendedDeviceId: null } });
        return;
      }
      const key = capabilityKey(hardwareRef.current, target);
      if (key) {
        const unavailable = { state: "unavailable", reason: "unconfirmed" } as const;
        receipts.current.set(key, { views: { full: unavailable, normalsOnly: unavailable }, retryAt: Date.now() + 1000 });
      }
      setRevision(r => r + 1);
    }
  }, [applyHardware, loadModel]);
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
  const key = capabilityKey(hardware, probeSelection);
  // A read-only selection may resume an interrupted check on this same card,
  // but completing a normals-only task does not request a full geometry check.
  const hasTarget = draft !== null || continuationDevices.length > 0;
  const unfinished = lastPreview.current?.key === key ? lastPreview.current.unfinished : null;
  const onlyNormals = draft ? normalsOnly(draft) : hasTarget ? continuationNormalsOnly : unfinished === "normalsOnly";
  const canProbe = previewAllowed && (hasTarget || unfinished !== null) && model.state === "ready" && !refreshingInventory.current;
  useLayoutEffect(() => {
    selectionRef.current = probeSelection;
    if (!key || !canProbe || !probeSelection || modelRequest.current) {
      cancelPending();
      return;
    }
    // Returning to idle on the same card is not a retry request. A manual
    // refresh already removed its receipt, and cancellation never creates one.
    const switched = lastPreview.current?.key !== key;
    const previous = receipts.current.get(key);
    const cached = previous?.views[onlyNormals ? "normalsOnly" : "full"];
    if (previous && cached && (capabilityReady(cached) || !switched || previous.retryAt > Date.now())) {
      lastPreview.current = { key, unfinished: null };
      cancelPending();
      return;
    }
    if (cached) {
      receipts.current.delete(key);
      setRevision(r => r + 1);
    }
    if (pending.current?.key === key && pending.current.onlyNormals === onlyNormals) return;
    cancelPending();
    const refresh = forceChecks.current.has(probeSelection.localDeviceId);
    const attempt = { key, onlyNormals, refresh, started: false };
    lastPreview.current = { key, unfinished: onlyNormals ? "normalsOnly" : "full" };
    pending.current = attempt;
    probeQueue.current = probeQueue.current.then(async () => {
      if (pending.current !== attempt) return;
      attempt.started = true;
      const result = await qualify(probeSelection, onlyNormals, refresh);
      if (pending.current !== attempt) return;
      pending.current = null;
      lastPreview.current = { key, unfinished: null };
      forceChecks.current.delete(probeSelection.localDeviceId);
      // If full qualification fails to return, keep verified inference.
      const views = !cached && previous ? { ...previous.views, ...result } : result;
      const failures = Object.values(views).filter(view => !capabilityReady(view));
      const delay = failures.some(view => view.state === "timeout") ? 30_000 : 1_000;
      receipts.current.set(key, { views, retryAt: failures.length ? Date.now() + delay : Infinity });
      setRevision(r => r + 1);
    });
  }, [key, canProbe, hasTarget, probeSelection, onlyNormals, revision, cancelPending]);
  useLayoutEffect(() => () => {
    inventoryRevision.current += 1;
    refreshingInventory.current = false;
    modelRequest.current = null;
    cancelPending();
  }, [cancelPending]);
  const refresh = useCallback(() => {
    void load(true);
  }, [load]);
  const interrupt = useCallback(() => {
    if (!pending.current) return;
    cancelPending();
    // A short operation may start and finish in the same render batch.
    setRevision(r => r + 1);
  }, [cancelPending]);

  const selectionFor = (item: TaskDraft): GpuSelection | undefined => {
    // A disappeared saved selection is not replaced by a recommendation.
    const d = item.gpuSelection ? selectedDevice(hardwareRef.current, item.gpuSelection) : defaultDevice(hardwareRef.current);
    return d ? deviceSelection(d) : undefined;
  };
  const readyFor = (item: TaskDraft, gpu: GpuSelection) => {
    if (model.state !== "ready" || modelRequest.current || refreshingInventory.current) return false;
    const k = capabilityKey(hardwareRef.current, gpu);
    const views = k ? receipts.current.get(k)?.views : undefined;
    return capabilityReady(normalsOnly(item) ? views?.normalsOnly : views?.full);
  };
  const admissionFailed = (item: TaskDraft, gpu: GpuSelection) => {
    const k = capabilityKey(hardwareRef.current, gpu);
    if (!k) return;
    const prior = receipts.current.get(k)?.views;
    const views = normalsOnly(item) ? { normalsOnly: incomplete } : { ...prior, full: incomplete };
    receipts.current.set(k, { views, retryAt: Date.now() + 1000 });
    setRevision(r => r + 1);
  };
  const capabilityFor = (gpu?: GpuSelection | null): DeviceGeometryCapability | null => {
    const device = selectedDevice(hardware, gpu);
    const k = capabilityKey(hardware, gpu);
    if (!device || !k) {
      if (!hardware || !gpu) return null;
      const unknown = { state: "unavailable", reason: "unconfirmed" } as const;
      return { selection: gpu, deviceName: "", views: { full: unknown, normalsOnly: unknown }, checking: false };
    }
    const views = model.state === "ready" && !refreshingInventory.current ? receipts.current.get(k)?.views ?? null : null;
    const checking = canProbe && k === key && !views?.[onlyNormals ? "normalsOnly" : "full"];
    return { selection: deviceSelection(device), deviceName: device.name, views, checking, modelState: model.state };
  };
  const selected = capabilityFor(selection);
  const checkingDevice = capabilityFor(probeSelection);
  return {
    hardware, model, selection, onlyNormals,
    capability: (onlyNormals ? selected?.views?.normalsOnly : selected?.views?.full) ?? null,
    selectedCapability: selected, checkingDevice,
    initialize, refresh, interrupt, load, adoptHardware, selectionFor, readyFor, capabilityFor, admissionFailed,
  };
}
