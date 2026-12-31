import type { OfflineId, OfflineScan } from "./optionalComponents";

export const sharedRuntime = "gpu-runtime";
export const isMaskPackage = (id: string) => id === "sam" || id === "dino";

/** Recompute the entire selection, including the shared runtime, on each change.
 * Selecting a second engine must never charge for a second copy. */
export function offlineSelection(scan: OfflineScan, selected?: ReadonlySet<OfflineId>) {
  const { catalog, files } = scan;
  const runtime = files.find(file => file.id === sharedRuntime);
  const reuse = runtime?.status === "installed";
  const available = reuse || runtime?.status === "ready";
  const choices = files.filter(file => file.status === "ready" && file.id !== sharedRuntime
    && (isMaskPackage(file.id) || available));
  const ids = new Set(choices.map(file => file.id).filter(id => !selected || selected.has(id)));
  const needed = !reuse && [...ids].some(id => !isMaskPackage(id));
  if (runtime?.status === "ready" && (needed || selected?.has(sharedRuntime))) ids.add(sharedRuntime);
  const packages = catalog.items.filter(item => ids.has(item.id as OfflineId));
  const storage = catalog.modelStorage;
  const modelRequired = packages.reduce((n, item) => n + (isMaskPackage(item.id) ? item.requiredBytes : 0), 0);
  const engineRequired = packages.reduce((n, item) => n + (isMaskPackage(item.id) ? 0 : item.requiredBytes), 0);
  const required = engineRequired + modelRequired;
  const unknown = (engineRequired > 0 && catalog.freeBytes == null) || (modelRequired > 0 && storage?.freeBytes == null);
  const enough = !unknown
    && (!engineRequired || (catalog.freeBytes ?? 0) >= (storage?.sharedVolume ? required : engineRequired))
    && (!modelRequired || (storage?.freeBytes ?? 0) >= (storage?.sharedVolume ? required : modelRequired));
  const valid = ids.size > 0 && ids.size === packages.length && enough;
  return { ids, available, needed, required, modelRequired, engineRequired, unknown, enough, valid };
}
