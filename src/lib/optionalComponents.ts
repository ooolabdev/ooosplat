import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { confirm, open } from "@tauri-apps/plugin-dialog";
import { useEffect, useSyncExternalStore } from "react";
import { getCurrentLocale, translate, type Locale, type TranslationKey } from "../i18n";
import { displayPath } from "./displayPath";
import { formatFileSize } from "./fileSize";
import { isMaskPackage, offlineSelection, sharedRuntime } from "./offlinePackages";
import { refreshMaskModels, type ModelId } from "./maskModels";
import type { ComponentDownload } from "../types/updates";

export type OptionalComponentId = "flashsfm" | "vggt-mu" | "instantgs" | "gpu-runtime";
export type OfflineId = OptionalComponentId | ModelId;
export type ImportOrigin = "sfm" | "train" | "shared" | ModelId;
export type ComponentAction = "install" | "import" | "remove" | "cleanup" | "move";
export interface DetectedGpu {
  localDeviceId: string;
  name?: string;
  computeCapability: string | null;
  driver: string | null;
  vramMiB: number | null;
  reason: string | null;
}
export interface ComponentCompatibility {
  state: "supported" | "limited" | "unknown" | "unsupported";
  reason: string | null;
  compatibleGpus: string[];
  detectedGpus?: DetectedGpu[];
  physicalRamBytes?: number | null;
  requirements: {
    computeCapability?: string;
    computeCapabilities?: string[];
    validatedProfile?: { driver?: string; vramMiB?: number };
    [name: string]: unknown;
  };
}
export interface ComponentItem {
  id: string;
  name: string;
  description: { zh: string; en: string };
  license?: string;
  version: string;
  installedVersion: string | null;
  installedCompatibleGpus?: string[];
  updateRequired?: boolean;
  installed: boolean;
  usable: boolean;
  invalid: boolean;
  partial: number;
  downloadBytes: number;
  installedBytes: number;
  requiredBytes: number;
  available: boolean;
  online: boolean;
  dependencies: string[];
  compatibility: ComponentCompatibility;
  parameters: Record<string, unknown>;
}
export interface ComponentCatalog {
  root: string;
  freeBytes: number | null;
  bundledDownload?: ComponentDownload;
  modelStorage?: { root: string; freeBytes: number | null; sharedVolume: boolean };
  items: ComponentItem[];
}
export interface ComponentProgress {
  id: string;
  received: number;
  total: number;
  phase?: "scanning" | "checking" | "installing" | "done";
}

const messages: Record<string, TranslationKey> = {
  COMPONENT_UPDATE_REQUIRED: "parts.updateRequired",
  COMPONENT_UNSUPPORTED_PLATFORM: "parts.platform",
  COMPONENT_UNKNOWN: "parts.unknown",
  COMPONENT_RAM_UNKNOWN: "parts.ramUnknown",
  COMPONENT_RAM_INSUFFICIENT: "parts.ramLow",
  COMPONENT_GPU_UNKNOWN: "parts.gpuUnknown",
  COMPONENT_NVIDIA_REQUIRED: "parts.nvidia",
  COMPONENT_COMPUTE_UNKNOWN: "parts.computeUnknown",
  COMPONENT_COMPUTE_UNSUPPORTED: "parts.computeUnsupported",
  COMPONENT_DRIVER_UNKNOWN: "parts.driverUnknown",
  COMPONENT_DRIVER_UNVALIDATED: "parts.driverUnsupported",
  COMPONENT_COLMAP_GPU_REQUIRED: "parts.colmapGpuRequired",
  COMPONENT_VRAM_UNKNOWN: "parts.vramUnknown",
  COMPONENT_VRAM_UNVALIDATED: "parts.vramUnsupported",
  COMPONENT_CUDA_BINDING_UNKNOWN: "parts.cudaUnknown",
  COMPONENT_CPU_FALLBACK: "parts.localCpu",
  GPU_SELECTION_UNAVAILABLE: "parts.gpuUnavailable",
  GPU_SELECTION_REQUIRED: "parts.gpuRequired",
  COMPONENT_SPACE: "parts.space",
  COMPONENT_STORAGE: "parts.storage",
  COMPONENT_NETWORK: "parts.network",
  COMPONENT_BUSY: "parts.busy",
  COMPONENT_IN_USE: "parts.runtimeInUse",
  TASK_BUSY: "parts.busy",
  COMPONENT_INVALID: "parts.packageInvalid",
  COMPONENT_MISSING: "parts.packageMissing",
  COMPONENT_UNAVAILABLE: "parts.unreleased",
  COMPONENT_OFFLINE_ONLY: "parts.offlineOnly",
  COMPONENT_FOLDER: "parts.folderIssue",
  COMPONENT_LOCATION_CHANGED: "parts.locationChanged",
  COMPONENT_SHARE_UNAVAILABLE: "parts.shareMissing",
  COMPONENT_OPEN_FAILED: "parts.openFailed",
};

export function componentMessage(code: string | null | undefined, fallback: TranslationKey): TranslationKey {
  return code && Object.hasOwn(messages, code) ? messages[code] : fallback;
}

export function hardwareAllows(item?: ComponentItem) {
  return item?.compatibility?.state === "supported" || item?.compatibility?.state === "limited";
}

// Never round a card just below the validated capacity up to the same GiB.
export function componentVram(mib: number | null | undefined, locale: Locale) {
  if (mib == null || !Number.isSafeInteger(mib) || mib <= 0) return locale === "zh-CN" ? "未知" : "unknown";
  return mib % 1024 ? `${mib.toLocaleString(locale)} MiB` : formatFileSize(mib * 1024 ** 2, locale);
}

/** Explain an existing hardware block. Admission still comes from the host.
 * A catalogue can allow installation even when the chosen card failed. */
export function componentHardwareMessage(item: ComponentItem | undefined, locale: Locale,
  device?: string | { localDeviceId: string }, fallback?: TranslationKey): string {
  const compatibility = item?.compatibility;
  const generic = compatibility?.state === "unsupported" ? "parts.unsupported"
    : compatibility?.state === "limited" ? "parts.limited" : "parts.unknown";
  const id = typeof device === "string" ? device : device?.localDeviceId;
  const cards = compatibility?.detectedGpus ?? [];
  // A stale ID, duplicate ID or ambiguous aggregate cannot identify a card.
  const matches = cards.filter(card => device != null ? !!id && card.localDeviceId === id
    : !!card.reason && card.reason === compatibility?.reason);
  const card = matches.length === 1 ? matches[0] : undefined;
  const fallbackKey = fallback ?? componentMessage(compatibility?.reason, generic);
  if (!card?.reason) return translate(locale, fallbackKey);
  const requirements = compatibility?.requirements;
  const validated = requirements?.validatedProfile;
  const zh = locale === "zh-CN";
  if (card.reason === "COMPONENT_COMPUTE_UNSUPPORTED") {
    return zh ? `当前显卡${card.name ? " " + card.name + " " : ""}不支持此组件。`
      : `${card.name ?? "This GPU"} doesn’t support this component.`;
  }
  if (card.reason === "COMPONENT_DRIVER_UNVALIDATED" && card.driver && validated?.driver) {
    return zh ? `当前驱动为 ${card.driver}，请更新至 ${validated.driver} 或更高版本。`
      : `Current driver: ${card.driver}. Update to ${validated.driver} or later.`;
  }
  if (card.reason === "COMPONENT_VRAM_UNVALIDATED" && card.vramMiB && validated?.vramMiB) {
    const actual = componentVram(card.vramMiB, locale);
    const expected = componentVram(validated.vramMiB, locale);
    return zh ? `当前显存为 ${actual}，该组件至少需要 ${expected}。`
      : `GPU memory: ${actual}. This component needs at least ${expected}.`;
  }
  return translate(locale, componentMessage(card.reason, fallbackKey));
}

export function componentHardwareGuidance(item: ComponentItem | undefined, locale: Locale, engine = item?.id): string {
  const zh = locale === "zh-CN";
  const builtin = engine === "instantgs" ? "Brush" : engine === "flashsfm" || engine === "vggt-mu"
    ? "COLMAP" : engine === "gpu-runtime" ? "COLMAP / Brush" : null;
  if (!builtin) return "";
  const compatibility = item?.compatibility;
  const useBuiltin = zh ? `改用内置方案（${builtin}）` : `use the built-in option (${builtin})`;
  if (compatibility?.compatibleGpus?.length) {
    return zh ? `在「硬件」中选择兼容显卡，或${useBuiltin}。`
      : `Choose a compatible GPU in Hardware or ${useBuiltin}.`;
  }
  if (compatibility?.reason === "COMPONENT_UNSUPPORTED_PLATFORM" || compatibility?.state === "unknown") {
    return zh ? `也可${useBuiltin}。` : `You can also ${useBuiltin}.`;
  }
  const driver = compatibility?.reason === "COMPONENT_DRIVER_UNVALIDATED";
  return zh ? `${driver ? "更新驱动" : "换用兼容显卡"}后重新检测，或${useBuiltin}。`
    : `${driver ? "Update the driver" : "Switch to a compatible GPU"} and check again, or ${useBuiltin}.`;
}

const remainingDownload = (part: ComponentItem) => Math.max(0, part.downloadBytes - part.partial);

export function componentPlan(item: ComponentItem, catalog: ComponentCatalog) {
  const dependencies = catalog.items.filter(other => item.dependencies.includes(other.id));
  const packages = [...dependencies, item].filter(part => !part.installed || part.invalid
    || (part === item && !!item.installedVersion && item.installedVersion !== item.version));
  const blocked = [item, ...dependencies].find(part => !hardwareAllows(part));
  const published = item.available && item.dependencies.every(id => dependencies.some(dep => dep.id === id))
    && packages.every(part => part.available);
  const online = published && packages.every(part => part.online);
  // The offline host reserves the unpacked generation and its metadata only.
  // A legacy partial cannot reduce the size of files required from Quark.
  const required = packages.reduce((bytes, part) => bytes + part.requiredBytes, 0);
  const partial = packages.reduce((bytes, part) => bytes + part.partial, 0);
  const installedBytes = packages.reduce((bytes, part) => bytes + part.installedBytes, 0);
  const download = packages.reduce((bytes, part) => bytes + (online ? remainingDownload(part) : part.downloadBytes), 0);
  const space = catalog.freeBytes !== null && catalog.freeBytes >= required;
  const dependents = catalog.items.filter(other => other.dependencies.includes(item.id)
    && (other.installed || other.installedVersion !== null));
  const canInstall = published && !blocked && space && packages.length > 0;
  const update = !!item.installedVersion && item.installedVersion !== item.version;
  const hasLocal = item.installed || !!item.installedVersion || item.invalid || item.partial > 0;
  const needsDependencies = item.installed && packages.some(part => part !== item);
  return { dependencies, dependents, blocked, packages, published, online, download, partial,
    installedBytes, required, space, canInstall, update, hasLocal, needsDependencies };
}

export function componentDependencyNote(dep: ComponentItem, plan: ReturnType<typeof componentPlan>, locale: Locale) {
  if (!plan.packages.includes(dep)) return translate(locale, "parts.reuseDependency", { name: dep.name });
  const note = translate(locale, "parts.addDependency", { name: dep.name });
  if (dep.id !== "gpu-runtime") return note;
  return note + (locale === "zh-CN" ? "（共享运行库，其他引擎可复用）" : " (shared with other engines)");
}

// An offline import needs the complete local archives, even after a partial
// download. For an online transfer, split the remaining total by package.
export function componentPackageBreakdown(plan: ReturnType<typeof componentPlan>, locale: Locale, offline = !plan.online) {
  if (!plan.published || !plan.packages.length || (!offline && plan.packages.length === 1)) return "";
  const zh = locale === "zh-CN";
  const label = offline ? (zh ? "所需离线包" : "Offline files") : (zh ? "本次下载" : "Download");
  const files = plan.packages.map(part => {
    const name = offline ? part.id + ".ooc" : part.name;
    const size = formatFileSize(offline ? part.downloadBytes : remainingDownload(part), locale);
    return name + " " + size;
  });
  return label + " · " + files.join(" + ");
}

export interface ComponentOperation {
  id: OptionalComponentId;
  action: ComponentAction;
  batch?: "scan" | "install";
  running: boolean;
  progress?: ComponentProgress;
  pausing?: boolean;
}
export type ArchiveIssue = "missing" | "incomplete" | "invalid" | "unreadable";
export interface OfflineFile {
  id: OfflineId;
  status: ArchiveIssue | "ready" | "installed" | "blocked";
  file?: string;
}
export interface OfflineScan {
  origin?: ImportOrigin;
  catalog: ComponentCatalog;
  path: string;
  files: OfflineFile[];
}
export interface ImportResult {
  completed: string[];
  packageId?: string;
  issue?: ArchiveIssue;
}
export interface ComponentState {
  feedbackFor?: ImportOrigin | OptionalComponentId;
  catalog?: ComponentCatalog;
  loading?: boolean;
  active?: ComponentOperation;
  error?: TranslationKey;
  notice?: TranslationKey;
  imported?: ImportResult;
}
let current: ComponentState = {};
const listeners = new Set<() => void>();
function notify(snapshot: ComponentState) {
  current = snapshot;
  listeners.forEach(listener => listener());
}
function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function componentCatalog(refresh = false) {
  return invoke<ComponentCatalog>("component_catalog", { refresh });
}

async function reloadCatalog(refresh: boolean, result: Pick<ComponentState, "error" | "notice" | "imported" | "feedbackFor"> = {}) {
  notify({ catalog: current.catalog, loading: true });
  try {
    const catalog = await componentCatalog(refresh);
    if (!Array.isArray(catalog?.items)) throw new Error();
    notify({ catalog, ...result });
  } catch {
    // A failed hardware recheck must not leave previous install permissions in effect.
    notify({ ...result, error: "parts.catalogError" });
  }
}

export async function refreshComponentCatalog(refresh = true) {
  if (!current.loading && !current.active) await reloadCatalog(refresh);
}

export function useOptionalComponents(loadCatalog = true) {
  const snapshot = useSyncExternalStore(subscribe, () => current);
  useEffect(() => {
    if (loadCatalog) void refreshComponentCatalog(false);
  }, [loadCatalog]);
  return snapshot;
}

export async function pauseComponent(id: OptionalComponentId) {
  const active = current.active;
  if (!active?.running || active.id !== id || !["install", "import"].includes(active.action) || active.pausing) return;
  notify({ ...current, active: { ...active, pausing: true } });
  try {
    await invoke<void>("pause_component", { id: active.action === "import" ? sharedRuntime : id });
  } catch {
    if (current.active?.id === id && current.active.pausing) {
      notify({ ...current, active: { ...current.active, pausing: false },
        error: active.action === "import" ? "parts.cancelError" : "parts.pauseError" });
    }
  }
}

async function approve(item: ComponentItem, action: ComponentAction, catalog: ComponentCatalog, path?: string) {
  const locale = getCurrentLocale();
  const t = (key: TranslationKey, params?: Record<string, string>) => translate(locale, key, params);
  const size = (bytes: number) => formatFileSize(bytes, locale);
  const name = item.name;
  const lines: string[] = [];
  if (action === "remove") lines.push(t(item.partial && !item.installedVersion && !item.installed
    ? "parts.discardConfirm" : "parts.uninstallConfirm", { name }));
  else if (action === "cleanup") lines.push(t("parts.cleanupConfirm"), displayPath(catalog.root));
  else if (action === "move") {
    lines.push(t("parts.moveConfirm"));
    if (catalog.items.some(part => part.partial > 0)) lines.push(t("parts.movePartial"));
    lines.push(displayPath(catalog.root));
  } else {
    const plan = componentPlan(item, catalog);
    lines.push(t(action === "import" ? "parts.offlineConfirm" : "parts.installConfirm", { name, version: item.version }));
    for (const dep of plan.dependencies) lines.push(componentDependencyNote(dep, plan, locale));
    const breakdown = componentPackageBreakdown(plan, locale, action === "import");
    if (breakdown) lines.push(breakdown);
    if (action === "install") lines.push(t("parts.downloadSize", { size: size(plan.download) }));
    lines.push(t("parts.installedSize", { size: size(plan.installedBytes) }),
      t("parts.requiredSize", { size: size(plan.required) }),
      catalog.freeBytes === null ? t("parts.freeUnknown") : t("parts.freeSize", { size: size(catalog.freeBytes) }));
    lines.push(t("parts.destination", { path: displayPath(catalog.root) }));
    if (item.invalid) lines.push(t("parts.repairConfirm"));
  }
  if (path) lines.push(action === "move" ? "→ " + displayPath(path) : t("parts.source", { path: displayPath(path) }));
  return confirm(lines.join("\n"), { title: t("parts.title") });
}

// The host installs the runtime first and reports each archive independently.
// Credit prior packages in full and keep later download prefixes visible.
function transferProgress(packages: ComponentItem[], offline: boolean, payload: ComponentProgress) {
  const index = packages.findIndex(part => part.id === payload.id);
  if (index < 0 || !Number.isFinite(payload.received) || payload.received < 0
    || !Number.isFinite(payload.total) || payload.total <= 0) return;
  let total = payload.total;
  let received = Math.min(payload.received, total);
  for (const [i, part] of packages.entries()) {
    if (i === index) continue;
    total += part.downloadBytes;
    received += i < index ? part.downloadBytes : offline ? 0 : part.partial;
  }
  return { id: payload.id, received, total, phase: payload.phase };
}

function failure(reason: unknown, catalog: ComponentCatalog) {
  const { code = "", details } = (reason ?? {}) as { code?: string; details?: Partial<ImportResult> };
  const known = (id?: string) => !!id && catalog.items.some(part => part.id === id);
  const completed = Array.isArray(details?.completed) ? details.completed.filter(known) : [];
  const packageId = known(details?.packageId) ? details?.packageId : undefined;
  const imported = { completed, packageId, issue: details?.issue };
  const error = code === "CANCELLED" ? undefined : componentMessage(code, "parts.operationError");
  const notice: TranslationKey | undefined = code === "CANCELLED" ? "parts.stopped" : undefined;
  return { imported, error, notice };
}

// Pin the destination and exact dependency set the user confirmed. Only
// native receipts tell us which packages were actually installed.
async function installPackages(path: string, ids: string[], expectedRoot: string) {
  const completed = await invoke<string[]>("import_component_packages", { path, ids, expectedRoot });
  const notice: TranslationKey | undefined = completed.length ? undefined : "parts.alreadyInstalled";
  return { imported: { completed }, notice };
}

// The modal owns the selection but not the I/O. Closing Settings cannot
// dispatch an install, strand a native listener or interrupt an active job.
export function canScanPackages(catalog: ComponentCatalog, origin: ImportOrigin) {
  const model = isMaskPackage(origin);
  const target = catalog.items.find(item => item.id === (model ? origin : sharedRuntime));
  const storage = model ? catalog.modelStorage : catalog;
  return !!target?.available && hardwareAllows(target) && storage?.freeBytes != null;
}

async function runBatch(origin: ImportOrigin, input?: { scan: OfflineScan; ids: OfflineId[] }): Promise<OfflineScan | undefined> {
  const { catalog, loading, active } = current;
  // The scan may have discovered a change in GPU availability. On commit,
  // validate the actual selection, not the tab where the scan originated.
  if (!catalog || active || loading || (!input && !canScanPackages(catalog, origin))) return;
  const operation: ComponentOperation = {
    id: sharedRuntime, action: "import", batch: input ? "install" : "scan", running: false,
  };
  notify({ catalog, active: operation, feedbackFor: origin });
  let unlisten: UnlistenFn | undefined;
  let started = false;
  let result: Pick<ComponentState, "error" | "notice" | "imported"> = {};
  let scanned: OfflineScan | undefined;
  try {
    const path = input?.scan.path ?? await open({ directory: true, multiple: false,
      title: translate(getCurrentLocale(), "parts.batchFolder") });
    if (!path) return;
    unlisten = await listen<ComponentProgress>("component-progress", ({ payload }) => {
      if (!started || !current.active?.batch || !payload) return;
      notify({ ...current, active: { ...current.active, progress: payload } });
    });
    started = true;
    notify({ catalog, active: { ...operation, running: true }, feedbackFor: origin });
    if (input) {
      result = await installPackages(path, input.ids, input.scan.catalog.root);
    } else {
      const scan = await invoke<Omit<OfflineScan, "path">>("scan_component_packages", { path });
      scanned = { ...scan, path, origin };
    }
  } catch (reason) {
    result = failure(reason, catalog);
  } finally {
    const changed = started && !scanned;
    started = false;
    try { await unlisten?.(); } catch { /* A stale progress callback is inert. */ }
    if (changed) {
      const needsGpu = input?.ids.some(id => !isMaskPackage(id)) ?? false;
      if (input?.ids.some(isMaskPackage)) await refreshMaskModels();
      await reloadCatalog(needsGpu, { ...result, feedbackFor: origin });
    } else notify({ catalog: scanned?.catalog ?? catalog, ...result, feedbackFor: origin });
  }
  return scanned;
}

export function scanComponentPackages(origin: ImportOrigin = "shared") {
  return runBatch(origin);
}

export async function importComponentPackages(scan: OfflineScan, selection: ReadonlySet<OfflineId>) {
  const plan = offlineSelection(scan, selection);
  if (!plan.valid || current.catalog !== scan.catalog) return;
  await runBatch(scan.origin ?? "shared", { scan, ids: [...plan.ids] });
}

// Keep the operation and its listener alive when the settings tab closes.
// Only an explicit desktop confirmation may lead to manage_component.
export async function manageComponent(id: OptionalComponentId, action: ComponentAction) {
  const { catalog, active, loading } = current;
  const item = catalog?.items.find(part => part.id === id);
  if (!catalog || !item || active || loading) return false;
  const transfer = action === "install" || action === "import";
  if ((action === "cleanup" || action === "move") && id !== "gpu-runtime") return false;
  const plan = componentPlan(item, catalog);
  if (transfer && (!plan.canInstall || (action === "install" && !plan.online))) return false;
  if (action === "remove" && (!plan.hasLocal || plan.dependents.length)) return false;
  notify({ catalog, active: { id, action, running: false } });
  let unlisten: UnlistenFn | undefined;
  let started = false;
  let error: TranslationKey | undefined;
  let notice: TranslationKey | undefined;
  let imported: ImportResult | undefined;
  try {
    let path: string | undefined;
    if (action === "move" || action === "import") {
      const files = plan.packages.map(part => part.id + ".ooc").join(", ");
      const selected = await open({ directory: true, multiple: false,
        title: translate(getCurrentLocale(), action === "move" ? "parts.emptyDirectory" : "parts.offlineDirectory", { files }) });
      if (!selected) return false;
      path = selected;
    }
    if (!await approve(item, action, catalog, path)) return false;
    if (transfer) {
      unlisten = await listen<ComponentProgress>("component-progress", ({ payload }) => {
        if (!started || current.active?.id !== id || !current.active.running || !payload) return;
        const progress = payload.phase ? payload : transferProgress(plan.packages, action === "import", payload);
        if (progress) notify({ ...current, active: { ...current.active, progress } });
      });
    }
    started = true;
    notify({ catalog, active: { id, action, running: true } });
    if (action === "import" && path) {
      ({ imported, notice } = await installPackages(path, plan.packages.map(p => p.id), catalog.root));
    } else {
      await invoke<void>("manage_component", { id, action, ...(path && { path }) });
    }
    if (action === "cleanup" || action === "move") notice = action === "cleanup" ? "parts.cleaned" : "parts.moved";
    return true;
  } catch (reason) {
    const code = reason && typeof reason === "object" && "code" in reason ? String(reason.code) : String(reason);
    if (action === "import") ({ imported, error, notice } = failure(reason, catalog));
    else if (action === "move" && code === "COMPONENT_INVALID") error = "parts.moveInvalid";
    else if (code !== "CANCELLED" && code !== "paused") error = componentMessage(code, "parts.operationError");
    return false;
  } finally {
    if (started) {
      started = false;
      // A late event is ignored above, even if the webview couldn't release the listener.
      try { await unlisten?.(); } catch { /* The operation itself has already settled. */ }
      await reloadCatalog(false, { error, notice, imported, feedbackFor: id });
    } else notify({ catalog, error, feedbackFor: id });
  }
}
