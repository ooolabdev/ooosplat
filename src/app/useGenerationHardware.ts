import { useCallback, useEffect, useRef, useState } from "react";
import { cancelGeometryCapability, checkEngines, checkGeometryCapabilities, getGpuSettings } from "../lib/backend";
import { capabilityReady, deviceSelection, selectedDevice, defaultDevice } from "../components/GenerationHardwarePanel";
import type { DeviceGeometryCapability, GeometryCapabilityViews, GpuSelection, HardwareSettingsView } from "../types/pipeline";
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

const failedCapability: GeometryCapabilityViews = {
  full: { state: "unavailable", reason: "start" },
  normalsOnly: { state: "unavailable", reason: "start" },
};

export function useGenerationHardware(
  draft: TaskDraft | null,
  previewAllowed: boolean,
  settingsOpen: boolean,
  continuationDevices: readonly (GpuSelection | null | undefined)[] = [],
) {
  const [hardware, setHardware] = useState<HardwareSettingsView | null>(null);
  const hardwareRef = useRef(hardware);
  const receipts = useRef(new Map<string, { views: GeometryCapabilityViews; retryAt: number }>());
  const cacheEpoch = useRef(0);
  const inventoryRevision = useRef(0);
  const [revision, setRevision] = useState(0);
  const forceChecks = useRef(new Set<string>());
  const lastPreviewKey = useRef<string | null>(null);
  const selectionRef = useRef<GpuSelection | undefined>(undefined);
  const pending = useRef<{ key: string; epoch: number } | null>(null);
  const probeQueue = useRef<Promise<void>>(Promise.resolve());
  const cancelPending = useCallback(() => {
    if (!pending.current) return;
    pending.current = null;
    const cancelled = cancelGeometryCapability().catch(() => undefined);
    // Never race the new request against the old request's global cancellation.
    // Wait for the previous IPC to finish/reap its worker before starting it.
    probeQueue.current = Promise.all([probeQueue.current, cancelled]).then(() => undefined);
  }, []);
  const applyHardware = useCallback((result: HardwareSettingsView, refreshTarget?: GpuSelection) => {
    const refreshed = capabilityKey(result, refreshTarget);
    const inventoryChanged = JSON.stringify(hardwareRef.current?.inventory) !== JSON.stringify(result.inventory);
    if (refreshed || inventoryChanged) {
      if (inventoryChanged || pending.current?.key === refreshed) cacheEpoch.current += 1;
      const live = new Set(result.inventory.devices.map(device => capabilityKey(result, deviceSelection(device))));
      for (const key of receipts.current.keys()) {
        if (key === refreshed || !live.has(key)) receipts.current.delete(key);
      }
      setRevision(r => r + 1);
    }
    hardwareRef.current = result;
    setHardware(result);
  }, []);
  const adoptHardware = useCallback((result: HardwareSettingsView) => {
    inventoryRevision.current += 1;
    applyHardware(result);
  }, [applyHardware]);
  const load = useCallback(async (refresh = false) => {
    const request = ++inventoryRevision.current;
    const target = refresh ? selectionRef.current : undefined;
    if (refresh) {
      cancelPending();
      if (target) {
        forceChecks.current.add(target.localDeviceId);
        const key = capabilityKey(hardwareRef.current, target);
        if (key) receipts.current.delete(key);
      }
    }
    try {
      const result = await getGpuSettings(refresh);
      if (request === inventoryRevision.current) {
        applyHardware(result, target);
      }
    } catch {
      if (request !== inventoryRevision.current) return;
      if (!hardwareRef.current) {
        applyHardware({ settings: { defaultGpu: null, askOnMultipleGpus: true },
          inventory: { devices: [], recommendedDeviceId: null } });
        return;
      }
      const key = capabilityKey(hardwareRef.current, target);
      if (key) {
        const unavailable = { state: "unavailable", reason: "unconfirmed" } as const;
        receipts.current.set(key, { views: { full: unavailable, normalsOnly: unavailable }, retryAt: Date.now() + 1000 });
        setRevision(r => r + 1);
      }
    }
  }, [applyHardware, cancelPending]);
  // One application-startup workflow: the core engines, GPU inventory, and
  // optional device qualification run together, regardless of the open task.
  // The backend shares its resource health and admission caches between them.
  const initialize = useCallback(() => {
    const status = checkEngines();
    void load();
    return status;
  }, [load]);
  const wasSettingsOpen = useRef(settingsOpen);
  useEffect(() => {
    if (wasSettingsOpen.current && !settingsOpen) void load();
    wasSettingsOpen.current = settingsOpen;
  }, [settingsOpen, load]);
  const onlyNormals = draft ? normalsOnly(draft) : false;
  const defaultGpu = defaultDevice(hardware);
  const defaultSelection = defaultGpu ? deviceSelection(defaultGpu) : hardware?.settings.defaultGpu ?? undefined;
  const selection = draft?.gpuSelection ?? defaultSelection;
  const requested = draft ? selection : continuationDevices.find(candidate => candidate != null);
  const probeSelection = requested ?? defaultSelection;
  const key = capabilityKey(hardware, probeSelection);
  selectionRef.current = probeSelection;
  useEffect(() => {
    if (!key || !previewAllowed || !selectionRef.current) {
      cancelPending();
      return;
    }
    // Returning to idle on the same card is not a retry request. A manual
    // refresh already removed its receipt, and cancellation never creates one.
    const switched = lastPreviewKey.current !== key;
    lastPreviewKey.current = key;
    const previous = receipts.current.get(key);
    if (previous && (!switched || previous.retryAt > Date.now())) {
      cancelPending();
      return;
    }
    if (previous) receipts.current.delete(key);
    if (pending.current?.key === key && pending.current.epoch === cacheEpoch.current) return;
    cancelPending();
    const requested = selectionRef.current;
    const attempt = { key, epoch: cacheEpoch.current };
    pending.current = attempt;
    const isCurrent = () => pending.current === attempt && cacheEpoch.current === attempt.epoch;
    const work = probeQueue.current.then(async () => {
      if (!isCurrent()) return;
      const refresh = forceChecks.current.has(requested.localDeviceId);
      const result = await checkGeometryCapabilities(requested, refresh).catch(() => failedCapability);
      if (!isCurrent()) return;
      pending.current = null;
      forceChecks.current.delete(requested.localDeviceId);
      const failures = [result.full, result.normalsOnly].filter(view => !capabilityReady(view));
      const delay = failures.some(view => view.state === "timeout") ? 30_000 : 1_000;
      receipts.current.set(key, { views: result, retryAt: failures.length ? Date.now() + delay : Infinity });
      setRevision(r => r + 1);
    });
    probeQueue.current = work.catch(() => undefined);
  }, [key, previewAllowed, revision, cancelPending]);
  useEffect(() => () => {
    inventoryRevision.current += 1;
    cancelPending();
  }, [cancelPending]);
  const refresh = useCallback(() => {
    void load(true);
  }, [load]);

  const selectionFor = (item: TaskDraft): GpuSelection | undefined => {
    // A disappeared saved selection is not replaced by a recommendation.
    const d = item.gpuSelection ? selectedDevice(hardwareRef.current, item.gpuSelection) : defaultDevice(hardwareRef.current);
    return d ? deviceSelection(d) : undefined;
  };
  const readyFor = (item: TaskDraft, gpu: GpuSelection) => {
    const k = capabilityKey(hardwareRef.current, gpu);
    const views = k ? receipts.current.get(k)?.views : undefined;
    return capabilityReady(normalsOnly(item) ? views?.normalsOnly : views?.full);
  };
  const capabilityFor = (gpu?: GpuSelection | null): DeviceGeometryCapability | null => {
    const device = selectedDevice(hardware, gpu);
    const k = capabilityKey(hardware, gpu);
    if (!device || !k) {
      if (!hardware || !gpu) return null;
      const unknown = { state: "unavailable", reason: "unconfirmed" } as const;
      return { selection: gpu, deviceName: "", views: { full: unknown, normalsOnly: unknown }, checking: false };
    }
    const views = receipts.current.get(k)?.views ?? null;
    return { selection: deviceSelection(device), deviceName: device.name, views, checking: !views && previewAllowed && k === key };
  };
  const selected = capabilityFor(selection);
  const checkingDevice = capabilityFor(probeSelection);
  return {
    hardware, selection, onlyNormals,
    capability: (onlyNormals ? selected?.views?.normalsOnly : selected?.views?.full) ?? null,
    selectedCapability: selected, checkingDevice,
    initialize, refresh, load, adoptHardware, selectionFor, readyFor, capabilityFor,
  };
}
