import { Channel, invoke } from "@tauri-apps/api/core";
import { confirm, open } from "@tauri-apps/plugin-dialog";
import { useEffect, useSyncExternalStore } from "react";
import { getCurrentLocale, translate } from "../i18n";

export type ModelId = "sam" | "dino";
export interface MaskModel {
  model: { id: ModelId; name: string; repo: string; version: string; license: string; files: { path: string }[] };
  state: "installed" | "invalid" | "missing";
  path: string | null;
  bytes: number;
  partial: number;
}
type Action = "download" | "import" | "remove";
interface Transfer { id: ModelId; received: number; total: number; action: Action }
interface Snapshot { items?: MaskModel[]; transfer?: Transfer; error?: string; errorId?: ModelId }
let current: Snapshot = {};
const listeners = new Set<() => void>();
let pending: Promise<MaskModel[]> | null = null;
let recent: { at: number; items: MaskModel[] } | undefined;
function notify(value: Snapshot) {
  current = value;
  listeners.forEach(listener => listener());
}
function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}
function refresh(force = false) {
  if (force) { recent = undefined; pending = null; }
  if (pending) return pending;
  const active: Promise<MaskModel[]> = invoke<MaskModel[]>("desktop_mask_models").then(items => {
    if (pending === active) recent = { at: Date.now(), items };
    return items;
  }).finally(() => {
    if (pending === active) pending = null;
  });
  pending = active;
  return active;
}
export async function refreshMaskModels() {
  if (current.transfer) return;
  // Invalidate an earlier status request as well as the generation cache.
  const snapshot = { items: current.items };
  notify(snapshot);
  try {
    const items = await refresh(true);
    if (current === snapshot) notify({ items });
  } catch {
    if (current === snapshot) notify({ error: "storage" });
  }
}
export function useMaskModels(loadCatalogue = true) {
  const value = useSyncExternalStore(subscribe, () => current);
  useEffect(() => {
    if (!loadCatalogue || current.transfer) return;
    const initial = current;
    void refresh().then(items => {
      if (current === initial) notify({ items });
    }, () => {
      if (current === initial) notify({ ...current, error: "storage" });
    });
  }, [loadCatalogue]);
  return value;
}
export const modelSize = (n: number) => Math.round(n / 1e6) + " MB";
export function pauseModel(id: ModelId) {
  return invoke<void>("pause_mask_model", { id }).catch(() => {
    if (current.transfer?.id === id) notify({ ...current, errorId: id, error: "storage" });
  });
}

// Keep a single transfer alive if the user leaves settings. Only this explicit
// action (never a status query or generation request) starts a network request.
export async function manageModel(item: MaskModel, action: Action) {
  const { id, version: revision, name, repo, license } = item.model;
  if (current.transfer) return false;
  const locale = getCurrentLocale();
  try {
    const offline = action === "import" ? await open({ directory: true, multiple: false,
      title: translate(locale, "parts.offlineDirectory", { files: id + ".ooc" }) }) : null;
    if (action === "import" && !offline) return false;
    const message = action === "remove" ? translate(locale, "parts.removeConfirm", { name })
      : translate(locale, offline ? "parts.importConfirm" : "parts.confirm", { name, size: modelSize(item.bytes) })
        + (item.state === "invalid" ? "\n" + translate(locale, "parts.repairConfirm") : "")
        + "\n\n" + repo + " · " + license + "\n" + revision;
    if (!await confirm(message, { title: translate(locale, "parts.title") }) || current.transfer) return false;
    const transfer: Transfer = { id, received: offline ? 0 : item.partial, total: item.bytes, action };
    notify({ items: current.items, transfer });
    try {
      if (action === "remove") await invoke("remove_mask_model", { id, revision });
      else {
        const onProgress = new Channel<Pick<Transfer, "received" | "total">>();
        onProgress.onmessage = p => {
          if (current.transfer === transfer) { Object.assign(transfer, p); notify({ ...current }); }
        };
        await invoke("install_mask_model", { id, revision, offline, onProgress });
      }
    } catch (e) {
      const error = String(e);
      notify({ items: await refresh(true), errorId: id, error: error === "paused" ? undefined : error });
      return false;
    }
    const items = await refresh(true);
    notify({ items });
    return items.some(x => x.model.id === id && x.state === (action === "remove" ? "missing" : "installed"));
  } catch {
    const active: Snapshot = current;
    notify({ ...active, transfer: active.transfer?.id === id ? undefined : active.transfer, errorId: id, error: "storage" });
    return false;
  }
}

/** Opening or scrubbing a view must never start a download or show consent. */
export async function maskModelsReady(text: boolean) {
  const items = recent && Date.now() - recent.at < 30_000 ? recent.items : await refresh();
  return (text ? ["sam", "dino"] : ["sam"]).every(id =>
    current.transfer?.id !== id && items.some(item => item.model.id === id && item.state === "installed"));
}

export async function requireMaskModels(text: boolean) {
  // A quick sequence of box/point edits can reuse the panel's catalogue.
  // Only the UI prompt uses this snapshot. The worker still checks the bytes.
  const items = recent && Date.now() - recent.at < 30_000 ? recent.items : await refresh();
  for (const id of text ? ["sam", "dino"] : ["sam"]) {
    const item = items.find(x => x.model.id === id);
    if (!item) throw new Error("invalid");
    if (current.transfer?.id === id || (item.state !== "installed" && current.transfer)) throw new Error("busy");
    if (item.state !== "installed" && !await manageModel(item, "download")) {
      if (current.error) throw new Error(current.error);
      return false;
    }
  }
  return true;
}
