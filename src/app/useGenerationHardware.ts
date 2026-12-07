import { useCallback, useEffect, useRef, useState } from "react";
import { cancelGeometryCapability, checkGeometryCapability, getGpuSettings } from "../lib/backend";
import { capabilityReady, deviceSelection, selectedDevice, defaultDevice } from "../components/GenerationHardwarePanel";
import type { GeometryCapabilityStatus, GpuSelection, HardwareSettingsView } from "../types/pipeline";
import type { TaskDraft } from "./taskWorkspace";

export function normalsOnly(draft: TaskDraft) {
  return Boolean(draft.video?.hasAlpha || draft.imageSequence?.hasAlpha
    || draft.reshootPlan?.hasAlpha || draft.reshootSource?.sourceAlphaChannel
    || Object.values(draft.inputAnalyses ?? {}).some(a => a.video?.hasAlpha || a.imageSequence?.hasAlpha));
}

function capabilityKey(view: HardwareSettingsView | null, selection: GpuSelection | undefined, onlyNormals: boolean) {
  const device = selectedDevice(view, selection);
  return device ? JSON.stringify([device.localDeviceId, device.deviceKind, device.selectionConfidence,
    device.adapterIndex, device.driver, device.colmapGpuIndex, onlyNormals]) : null;
}

export function useGenerationHardware(draft: TaskDraft | null, previewAllowed: boolean, settingsOpen: boolean) {
  const [hardware, setHardware] = useState<HardwareSettingsView | null>(null);
  const hardwareRef = useRef(hardware);
  const receipts = useRef(new Map<string, GeometryCapabilityStatus>());
  const inventoryRevision = useRef(0);
  const [revision, setRevision] = useState(0);
  const [refreshRevision, setRefreshRevision] = useState(0);
  const forceCheck = useRef(false);
  const applyHardware = useCallback((result: HardwareSettingsView, refresh = false) => {
    if (refresh || JSON.stringify(hardwareRef.current?.inventory) !== JSON.stringify(result.inventory)) {
      receipts.current.clear();
      setRevision(r => r + 1);
      // Even if the selected device's key has not changed, clearing the
      // receipt cache must schedule another capability read.
      if (refresh) forceCheck.current = true;
      setRefreshRevision(r => r + 1);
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
    try {
      const result = await getGpuSettings(refresh);
      if (request === inventoryRevision.current) {
        applyHardware(result, refresh);
      }
    } catch { /* The selector remains unavailable. Do not invent a device. */ }
  }, [applyHardware]);
  useEffect(() => {
    if (!settingsOpen) void load();
  }, [settingsOpen, load]);
  const onlyNormals = draft ? normalsOnly(draft) : false;
  const selection = draft?.gpuSelection ?? (defaultDevice(hardware) ? deviceSelection(defaultDevice(hardware)!) : undefined);
  const key = draft ? capabilityKey(hardware, selection, onlyNormals) : null;
  const selectionRef = useRef(selection);
  selectionRef.current = selection;
  useEffect(() => {
    if (!key || !previewAllowed || !selectionRef.current) {
      void cancelGeometryCapability().catch(() => undefined);
      return;
    }
    let current = true;
    const requested = selectionRef.current;
    const refresh = forceCheck.current;
    forceCheck.current = false;
    void checkGeometryCapability(requested, onlyNormals, refresh).then(result => {
      if (current) {
        receipts.current.set(key, result);
        setRevision(r => r + 1);
      }
    }).catch(() => {
      if (current) {
        receipts.current.set(key, { state: "unavailable", reason: "start" });
        setRevision(r => r + 1);
      }
    });
    return () => { current = false; };
  }, [key, previewAllowed, onlyNormals, refreshRevision]);
  useEffect(() => () => {
    inventoryRevision.current += 1;
    void cancelGeometryCapability().catch(() => undefined);
  }, []);
  const refresh = useCallback(() => {
    void load(true);
  }, [load]);

  const selectionFor = (item: TaskDraft): GpuSelection | undefined => {
    // A disappeared saved selection is not replaced by a recommendation.
    const d = item.gpuSelection ? selectedDevice(hardwareRef.current, item.gpuSelection) : defaultDevice(hardwareRef.current);
    return d ? deviceSelection(d) : undefined;
  };
  const readyFor = (item: TaskDraft, gpu: GpuSelection) => {
    const k = capabilityKey(hardwareRef.current, gpu, normalsOnly(item));
    return !!k && capabilityReady(receipts.current.get(k));
  };
  // revision schedules a render when new results arrive. Keys prevent a
  // late result from changing the status for a different selected device.
  void revision;
  return {
    hardware, selection, onlyNormals, capability: key ? receipts.current.get(key) ?? null : null,
    refresh, load, adoptHardware, selectionFor, readyFor,
  };
}
