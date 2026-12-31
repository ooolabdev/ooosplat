import { Copy, ExternalLink, FolderInput } from "lucide-react";
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import { useI18n, type TranslationKey } from "../i18n";
import { displayPath } from "../lib/displayPath";
import { formatFileSize } from "../lib/fileSize";
import { isMaskPackage, offlineSelection, sharedRuntime } from "../lib/offlinePackages";
import {
  canScanPackages, componentHardwareMessage, componentMessage, componentPlan, importComponentPackages, pauseComponent, scanComponentPackages,
  type ArchiveIssue, type ComponentCatalog, type ComponentOperation, type ComponentState,
  type ImportOrigin, type OfflineScan, type OfflineId,
} from "../lib/optionalComponents";
import { copyUpdateText } from "../lib/updates";
import type { ComponentDownload } from "../types/updates";

const fileMessages: Record<ArchiveIssue, TranslationKey> = {
  missing: "parts.fileMissing", incomplete: "parts.fileIncomplete",
  invalid: "parts.fileInvalid", unreadable: "parts.fileUnreadable",
};

export function OfflineTools({ origin, catalog, disabled, share }: {
  origin: ImportOrigin; catalog: ComponentCatalog; disabled: boolean; share?: ComponentDownload;
}) {
  const { t } = useI18n();
  const [scan, setScan] = useState<OfflineScan>();
  const trigger = useRef<HTMLButtonElement>(null);
  const runtime = catalog.items.find(p => p.id === sharedRuntime);
  const plan = runtime && componentPlan(runtime, catalog);
  if (!plan?.published && !catalog.modelStorage) return null;
  const eligible = canScanPackages(catalog, origin);
  const close = () => {
    setScan(undefined);
    trigger.current?.focus({ preventScroll: true });
  };
  return <div className="part-offline-tools">
    <p className="part-note">{t("parts.offlineHelp")}</p>
    <button className="part-batch" type="button" ref={trigger} disabled={disabled || !eligible}
      onClick={async () => setScan(await scanComponentPackages(origin))}>
      <FolderInput size={14} aria-hidden="true" />{t("parts.batch")}</button>
    {eligible && !share && <p className="part-note">{t("parts.shareMissing")}</p>}
    {eligible && share?.quarkCode && <AccessCode key={share.quarkCode} code={share.quarkCode} />}
    {scan && scan.catalog === catalog && <BatchDialog scan={scan} onClose={close} />}
  </div>;
}

function BatchDialog({ scan, onClose }: { scan: OfflineScan; onClose: () => void }) {
  const { t, locale } = useI18n();
  const zh = locale === "zh-CN";
  const dialog = useRef<HTMLDialogElement>(null);
  const { catalog, files, path } = scan;
  const [selection, setSelection] = useState(() => {
    const initial = offlineSelection(scan).ids;
    initial.delete(sharedRuntime);
    return initial;
  });
  const { ids, available, needed, required, enough, valid, engineRequired, modelRequired, unknown } = offlineSelection(scan, selection);
  const runtimeStatus = files.find(file => file.id === sharedRuntime)?.status;
  const runtimeIssue = files.some(f => f.status === "ready" && !isMaskPackage(f.id))
    && runtimeStatus && Object.hasOwn(fileMessages, runtimeStatus)
    ? fileMessages[runtimeStatus as ArchiveIssue] : undefined;
  useEffect(() => {
    const element = dialog.current!;
    element.showModal();
    return () => element.close();
  }, []);
  function change(id: OfflineId, checked: boolean) {
    setSelection(previous => {
      const next = new Set(previous);
      if (checked) next.add(id);
      else next.delete(id);
      return next;
    });
  }
  function dismiss() {
    // Outside controls stay inert until the native dialog has closed.
    dialog.current?.close();
    onClose();
  }
  function submit() {
    if (!valid) return;
    dismiss();
    void importComponentPackages(scan, ids);
  }
  const size = (bytes: number) => formatFileSize(bytes, locale);
  return <dialog className="part-import-dialog" aria-labelledby="part-import-title" ref={dialog}
    onCancel={event => { event.preventDefault(); dismiss(); }}
    onKeyDown={event => {
      event.stopPropagation();
      if (event.key === "Escape") { event.preventDefault(); dismiss(); }
    }}>
    <h3 id="part-import-title">{t("parts.batch")}</h3>
    <p className="part-note">{t("parts.source", { path: displayPath(path) })}</p>
    <div className="part-import-list">
      {files.map(({ id, file, status }) => {
        const item = catalog.items.find(p => p.id === id);
        if (!item) return null;
        const runtime = id === sharedRuntime;
        const checked = ids.has(id);
        const needsRuntime = !runtime && !isMaskPackage(id) && !available;
        const locked = status !== "ready" || (runtime ? needed : needsRuntime);
        const note = status === "installed" ? t("parts.installed")
          : status === "blocked" ? componentHardwareMessage(item, locale)
          : status === "missing" ? (zh ? "未找到" : "Missing")
          : status === "invalid" ? (zh ? "版本不符或文件损坏" : "Wrong version or damaged")
          : status === "incomplete" ? (zh ? "文件大小不符" : "Unexpected file size")
          : status === "unreadable" ? (zh ? "无法读取" : "Unreadable")
          : needsRuntime ? (zh ? "需要共享运行库" : "Runtime required")
          : runtime && needed ? (zh ? "自动包含" : "Included")
          : size(item.installedBytes);
        return <label key={id} data-package={id} className="part-import-row">
          <input type="checkbox" checked={checked} disabled={locked} aria-label={item.name}
            onChange={event => change(id, event.currentTarget.checked)} />
          <span><strong>{item.name}</strong><small>{file ?? id + ".ooc"}</small></span>
          <span className={status === "installed" || status === "ready" || status === "missing" ? "part-state" : "part-warning"}>
            {note}</span>
        </label>;
      })}
    </div>
    {runtimeIssue && <p className="part-warning">{t(runtimeIssue, { file: "gpu-runtime.ooc" })}</p>}
    {files.some(f => f.id !== sharedRuntime && (f.status === "invalid" || f.status === "incomplete" || f.status === "unreadable")) &&
      <p className="part-warning">{zh ? "请重新下载有问题的文件，或只导入已通过校验的组件。" :
        "Download the affected files again or import only the verified packages."}</p>}
    {engineRequired > 0 && <p className="part-note">{t("parts.destination", { path: displayPath(catalog.root) })}</p>}
    {modelRequired > 0 && catalog.modelStorage && <p className="part-note">
      {zh ? "AI 模型目录 " : "AI model folder "}{displayPath(catalog.modelStorage.root)}</p>}
    {engineRequired > 0 && modelRequired > 0 && catalog.modelStorage && !catalog.modelStorage.sharedVolume
      ? <>
        <Space required={engineRequired} free={catalog.freeBytes} label={zh ? "引擎" : "Engines"} />
        <Space required={modelRequired} free={catalog.modelStorage.freeBytes} label={zh ? "模型" : "Models"} />
      </>
      : <Space required={required} free={modelRequired && !engineRequired ? catalog.modelStorage?.freeBytes : catalog.freeBytes} />}
    {!enough && <p role="alert">{t(unknown ? "parts.storage" : "parts.space")}</p>}
    <div className="part-actions">
      <button type="button" onClick={dismiss}>{zh ? "取消" : "Cancel"}</button>
      <button type="button" className="part-primary" disabled={!valid} onClick={submit}>
        {zh ? "确认导入" : "Import selected"}</button>
    </div>
  </dialog>;
}

function Space({ required, free, label }: { required: number; free?: number | null; label?: string }) {
  const { t, locale } = useI18n();
  return <div className="part-stats">
    <span>{label && label + " · "}{t("parts.requiredSize", { size: formatFileSize(required, locale) })}</span>
    <span>{free == null ? t("parts.freeUnknown") : t("parts.freeSize", { size: formatFileSize(free, locale) })}</span>
  </div>;
}

export function ImportFeedback({ state }: { state: ComponentState }) {
  const { t, locale } = useI18n();
  const { imported, catalog, error, notice } = state;
  const issue = imported?.issue;
  const key = issue && Object.hasOwn(fileMessages, issue) && imported.packageId
    ? fileMessages[issue] : undefined;
  const names = imported?.completed.map(id => catalog?.items.find(part => part.id === id)?.name ?? id);
  return <>
    {notice && <p className="part-note" role="status">{t(notice)}</p>}
    {!!names?.length && <p className="part-note part-success" role="status">
      {t("parts.imported", { names: names.join(locale === "zh-CN" ? "、" : ", ") })}
    </p>}
    {error && <p role="alert">{key ? t(key, { file: imported?.packageId + ".ooc" }) :
      <>{imported?.packageId && imported.packageId + ".ooc: "}{t(error)}</>}</p>}
  </>;
}

export function QuarkLink({ id, disabled }: { id: OfflineId; disabled: boolean }) {
  const { t } = useI18n();
  const [opening, setOpening] = useState(false);
  const [error, setError] = useState<TranslationKey>();
  async function open() {
    if (disabled || opening) return;
    setOpening(true);
    setError(undefined);
    try { await invoke("open_component_share", { id }); }
    catch (e) { setError(componentMessage((e as { code?: string } | null)?.code, "parts.openFailed")); }
    finally { setOpening(false); }
  }
  return <>
    <button className="part-quark" type="button" disabled={disabled || opening} onClick={open}>
      <ExternalLink size={13} aria-hidden="true" />{t("parts.quark")}</button>
    {error && <span role="alert">{t(error)}</span>}
  </>;
}

function AccessCode({ code }: { code: string }) {
  const { t } = useI18n();
  const [result, setResult] = useState<TranslationKey>();
  async function copy() {
    setResult("update.copying");
    try { await copyUpdateText(code); setResult("update.copied"); }
    catch { setResult("update.copyFailed"); }
  }
  return <div className="part-code">
    <span>{t("update.quarkCode")}: <code>{code}</code></span>
    <button type="button" onClick={copy} disabled={result === "update.copying"}>
      <Copy size={13} aria-hidden="true" />{t("update.copyCode")}</button>
    <span role="status">{result && t(result)}</span>
  </div>;
}

export function ImportProgress({ active, catalog }: { active: ComponentOperation; catalog: ComponentCatalog }) {
  const { t, locale } = useI18n();
  const progress = active.progress;
  const name = catalog.items.find(p => p.id === progress?.id)?.name ?? "";
  const checking = progress?.phase === "scanning" || progress?.phase === "checking";
  const bytes = checking && progress.total > 0 && progress.received < progress.total
    ? formatFileSize(progress.received, locale) + " / " + formatFileSize(progress.total, locale) : null;
  const label = !progress ? t(active.batch === "scan" ? "parts.scanning" : "parts.importing")
    : checking ? t("parts.verifying", { name }) : t("parts.unpacking", { name });
  return <div className="part-import-progress">
    <span role="status">{label}</span>
    {bytes && <span>{bytes}</span>}
    <button type="button" disabled={active.pausing} onClick={() => void pauseComponent(active.id)}>
      {locale === "zh-CN" ? "取消" : "Cancel"}</button>
  </div>;
}
