import { ArrowDownToLine, ChevronRight, Folder, FolderInput, FolderSymlink, Pause, Trash2 } from "lucide-react";
import { useI18n, type TranslationKey } from "../i18n";
import { displayPath } from "../lib/displayPath";
import { formatFileSize } from "../lib/fileSize";
import type { ComponentDownload } from "../types/updates";
import { QuarkLink } from "./OfflineImport";
import {
  componentDependencyNote, componentHardwareGuidance, componentHardwareMessage, componentMessage,
  componentPackageBreakdown, componentPlan, componentVram, hardwareAllows, manageComponent, pauseComponent,
  type ComponentAction, type ComponentCatalog, type ComponentItem, type ComponentOperation, type OptionalComponentId,
} from "../lib/optionalComponents";

const actionLabels: Record<ComponentAction, TranslationKey> = {
  install: "parts.installing", import: "parts.importing", remove: "parts.removing",
  move: "parts.moving", cleanup: "parts.cleaning",
};

function componentStatus(item: ComponentItem, plan: ReturnType<typeof componentPlan>, task?: ComponentOperation): TranslationKey {
  if (task?.running && task.action !== "cleanup" && task.action !== "move") return actionLabels[task.action];
  if (!plan.published) return "parts.unreleased";
  if (plan.online && plan.partial > 0) return "parts.paused";
  if (item.invalid) return "parts.needsRepair";
  if (plan.update) return "parts.updateAvailable";
  if (plan.needsDependencies) return "parts.needsDependencies";
  if (item.installed) return item.usable ? "parts.installed" : "parts.installedUnavailable";
  return plan.online ? "parts.notAdded" : "parts.offlineOnly";
}

export function ComponentPath({ path }: { path: string }) {
  return <div className="part-path"><Folder size={14} aria-hidden="true" /><span>{displayPath(path)}</span></div>;
}

export function ComponentDescription({ item }: { item?: ComponentItem }) {
  const { locale } = useI18n();
  const text = item?.description?.[locale === "zh-CN" ? "zh" : "en"];
  return text && <p className="part-description">{text}</p>;
}

export function HardwareHint({ item, engine }: { item?: ComponentItem; engine?: OptionalComponentId }) {
  const { t, locale } = useI18n();
  const compatibility = item?.compatibility;
  const cards = compatibility?.detectedGpus ?? [];
  if (compatibility?.state === "supported" && !cards.some(card => card.reason)) return null;
  const multiple = cards.length > 1;
  const zh = locale === "zh-CN";
  const unknown = zh ? "未知" : "unknown";
  const requirements = compatibility?.requirements;
  const { driver, vramMiB } = requirements?.validatedProfile ?? {};
  const guidance = componentHardwareGuidance(item, locale, engine);
  return <p className={hardwareAllows(item) ? "part-note" : "part-warning"}>
    {!multiple && componentHardwareMessage(item, locale)}
    {requirements?.computeCapability && driver && vramMiB != null &&
      <span className="part-profile">{t("parts.validatedProfile", {
        compute: requirements.computeCapability, driver, vram: componentVram(vramMiB, locale),
      })}</span>}
    {cards.map((card, index) => {
      const label = multiple ? "GPU " + (index + 1) : zh ? "本机检测" : "Detected";
      const compute = card.reason === "COMPONENT_NVIDIA_REQUIRED" ? (zh ? "不适用" : "N/A")
        : card.computeCapability ?? unknown;
      const vram = componentVram(card.vramMiB, locale);
      return <span key={index} className="part-detected">
        {zh ? `${label} · CUDA 计算能力 ${compute} · 驱动 ${card.driver ?? unknown} · 显存 ${vram}`
          : `${label} · CUDA compute ${compute} · Driver ${card.driver ?? unknown} · ${vram} GPU memory`}
        {multiple && <span className={card.reason ? "part-gpu-issue" : undefined}>
          {" · "}{card.reason ? componentHardwareMessage(item, locale, card, componentMessage(card.reason, "parts.unknown"))
            : t("hardware.gpuAvailable")}
        </span>}
      </span>;
    })}
    {guidance && <span className="part-guidance">{guidance}</span>}
  </p>;
}

export function ComponentProgressBar({ name, received, total, onPause, pausing }: {
  name: string; received: number; total: number; onPause?: () => void; pausing?: boolean;
}) {
  const { t, locale } = useI18n();
  const value = total > 0 ? Math.max(0, Math.min(total, received)) : undefined;
  return <div className="part-progress">
    <progress value={value} max={total || 1} aria-label={name} />
    {value !== undefined && <span title={formatFileSize(value, locale) + " / " + formatFileSize(total, locale)}>
      {Math.floor(100 * value / total)}%</span>}
    {onPause && <button type="button" disabled={pausing} onClick={onPause}>
      <Pause size={13} />{t(pausing ? "parts.pausing" : "parts.pause")}</button>}
  </div>;
}

interface ManagementProps { catalog: ComponentCatalog; disabled: boolean; active?: ComponentOperation; share?: ComponentDownload }

export function OptionalComponentEntry({ id, catalog, disabled, active, share }: ManagementProps & { id: OptionalComponentId }) {
  const { t, locale } = useI18n();
  const item = catalog.items.find(part => part.id === id);
  if (!item) return null;
  const plan = componentPlan(item, catalog);
  const task = active?.id === id && active.running && !active.batch && active.action !== "cleanup" && active.action !== "move" ? active : undefined;
  const transferring = task?.action === "install";
  const { partial, update, hasLocal } = plan;
  const pending = plan.published && plan.packages.length > 0;
  const breakdown = componentPackageBreakdown(plan, locale);
  const getLabel = partial ? "parts.resume" : item.invalid || plan.needsDependencies
    ? "parts.repair" : update ? "parts.update" : "parts.get";
  const size = (bytes: number) => formatFileSize(bytes, locale);
  return <div className="part-entry" data-component={id} role="group" aria-label={item.name}>
    <div className="part-name">
      <strong>{item.name}{(item.installedVersion || item.available) && <small>
        {item.installedVersion ?? item.version}{update && item.available && " → " + item.version}</small>}</strong>
      <span className="part-state" role="status">{t(componentStatus(item, plan, task))}</span>
    </div>
    <ComponentDescription item={item} />
    <HardwareHint item={plan.blocked ?? item} engine={id} />
    {plan.published && plan.dependencies.map(dep => <p key={dep.id} className="part-note">
      {componentDependencyNote(dep, plan, locale)}
    </p>)}
    {breakdown && <p className="part-note part-packages">{breakdown}</p>}
    {plan.published && <div className="part-stats">
      {pending && <span>{t(plan.online ? "parts.downloadSize" : "parts.packSize", { size: size(plan.download) })}</span>}
      {pending ? <>
        <span>{t("parts.installedSize", { size: size(plan.installedBytes) })}</span>
        <span>{t("parts.requiredSize", { size: size(plan.required) })}</span>
      </> : <span>{t("parts.onDisk", { size: size(item.installedBytes) })}</span>}
    </div>}
    {pending && !plan.space && <p className="part-warning">{t(catalog.freeBytes === null ? "parts.storage" : "parts.space")}</p>}
    {hasLocal && plan.dependents.length > 0 && <p className="part-note">
      {t("parts.dependedOn", { names: plan.dependents.map(part => part.name).join(" / ") })}</p>}
    {(transferring || (!task && pending && plan.online && partial > 0)) && <ComponentProgressBar name={item.name}
      received={task?.progress?.received ?? (task?.action === "import" ? 0 : partial)}
      total={task?.progress?.total ?? (partial + plan.download)} pausing={task?.pausing}
      onPause={task?.action === "install" ? () => void pauseComponent(id) : undefined} />}
    {!task && (hasLocal || pending) && <div className="part-actions">
      {pending && <>
        {!plan.online && <QuarkLink id={id} disabled={disabled || !share || !plan.canInstall} />}
        {plan.online && <button type="button" className="part-primary" disabled={disabled || !plan.canInstall}
          onClick={() => void manageComponent(id, "install")}><ArrowDownToLine size={14} />{t(getLabel)}</button>}
        <button type="button" className={plan.online ? undefined : "part-primary"} disabled={disabled || !plan.canInstall}
          onClick={() => void manageComponent(id, "import")}><FolderInput size={14} />{t("parts.import")}</button>
      </>}
      {hasLocal && <button type="button" className="part-uninstall" disabled={disabled || !!plan.dependents.length}
        onClick={() => void manageComponent(id, "remove")}>
        {t(item.partial && !item.installed && !item.installedVersion ? "parts.discard" : "parts.uninstall")}</button>}
    </div>}
  </div>;
}

export function FreeSpace({ catalog }: { catalog: ComponentCatalog }) {
  const { locale, t } = useI18n();
  return <span className="part-free">{catalog.freeBytes === null ? t("parts.freeUnknown")
    : t("parts.freeSize", { size: formatFileSize(catalog.freeBytes, locale) })}</span>;
}

export function ComponentStorage(props: ManagementProps) {
  const { t } = useI18n();
  const { catalog, active, disabled } = props;
  const runtime = catalog.items.find(item => item.id === "gpu-runtime");
  const changing = active?.running && (active.action === "move" || active.action === "cleanup");
  return <>
    <div className="part-entry">
      <div className="part-name"><strong>{t("parts.directory")}</strong><FreeSpace catalog={catalog} /></div>
      <ComponentPath path={catalog.root} />
      <div className="part-actions">
        <button type="button" disabled={disabled || !runtime} onClick={() => void manageComponent("gpu-runtime", "move")}>
          <FolderSymlink size={14} />{t("parts.move")}</button>
        <button type="button" disabled={disabled || !runtime} onClick={() => void manageComponent("gpu-runtime", "cleanup")}>
          <Trash2 size={14} />{t("parts.cleanup")}</button>
        {changing && <span role="status">{t(actionLabels[active.action])}</span>}
      </div>
    </div>
    {runtime && <details className="part-runtime">
      <summary><ChevronRight size={15} aria-hidden="true" />{t("parts.runtime")}
        <span className="part-state">{t(componentStatus(runtime, componentPlan(runtime, catalog),
          active?.id === runtime.id ? active : undefined))}</span>
      </summary>
      <OptionalComponentEntry id="gpu-runtime" {...props} />
    </details>}
  </>;
}
