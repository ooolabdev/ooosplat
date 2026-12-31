import { ArrowDownToLine, ChevronRight, FolderInput, Plus, RefreshCw, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useI18n, type TranslationKey } from "../i18n";
import { manageModel, modelSize, pauseModel, useMaskModels, type MaskModel, type ModelId } from "../lib/maskModels";
import {
  componentMessage, hardwareAllows, refreshComponentCatalog, useOptionalComponents, type ComponentCatalog, type ComponentItem,
  type OptionalComponentId,
} from "../lib/optionalComponents";
import type { EngineKind, EngineStatus, GeometryModelStatus } from "../types/pipeline";
import type { ComponentDownload } from "../types/updates";
import { formatFileSize } from "../lib/fileSize";
import { ImportFeedback, ImportProgress, OfflineTools, QuarkLink } from "./OfflineImport";
import {
  ComponentDescription, ComponentPath, ComponentProgressBar, ComponentStorage, FreeSpace, HardwareHint,
  OptionalComponentEntry,
} from "./ComponentDetails";
import { ComponentIcon } from "./ComponentIcon";
import "./componentsPanel.css";

export interface ComponentHealth {
  engines?: EngineStatus[];
  model?: GeometryModelStatus;
  /** Undefined while updates are unavailable; null when the host explicitly withheld a link. */
  componentDownload?: ComponentDownload | null;
}
const categories = ["sam", "dino", "media", "sfm", "train", "depth", "shared"] as const;
export type ComponentKind = typeof categories[number];
type Builtin = Exclude<ComponentKind, ModelId | "shared">;
const builtins: Record<Builtin, { id: string; name: string; kinds: EngineKind[] }> = {
  media: { id: "ffmpeg", name: "FFmpeg / FFprobe", kinds: ["ffmpeg", "ffprobe"] },
  sfm: { id: "colmap", name: "COLMAP", kinds: ["colmap"] },
  train: { id: "brush", name: "Brush", kinds: ["brush"] },
  depth: { id: "moge", name: "MoGe-2", kinds: [] },
};
const depthStatus: Record<GeometryModelStatus["state"], TranslationKey> = {
  deferred: "geometry.runtime",
  checking: "geometry.checkingResources", ready: "parts.builtin", incomplete: "geometry.incomplete",
  invalid: "top.modelInvalid", notConfigured: "top.modelNotConfigured",
};
const extensions: Record<ComponentKind, OptionalComponentId[]> = {
  sam: [], dino: [], media: [], sfm: ["flashsfm", "vggt-mu"], train: ["instantgs"], depth: [], shared: ["gpu-runtime"],
};
const engineNames = { flashsfm: "FlashSfM", "vggt-mu": "VGGT-μ", instantgs: "InstantGS", "gpu-runtime": "GPU runtime" };
const isModel = (key: ComponentKind): key is ModelId => key === "sam" || key === "dino";
type Translate = ReturnType<typeof useI18n>["t"];

function categoryHint(id: ComponentKind, t: Translate) {
  if (id === "shared") return t("parts.sharedHint");
  if (isModel(id)) return id === "sam" ? "SAM 2.1 Small" : "Grounding DINO Tiny";
  return [builtins[id].name, ...extensions[id].map(key => engineNames[key])].join(" · ");
}

export function findComponent(query: string, t: Translate) {
  const normalize = (value: string) => value.normalize("NFKC").toLowerCase().replaceAll("μ", "mu").replace(/[ -]/g, "");
  const needle = normalize(query);
  if (!needle) return;
  return categories.find(id => [t(`parts.${id}`), categoryHint(id, t), ...extensions[id],
    ...(id === "sfm" ? ["VGGT-μ + COLMAP"] : []),
    ...(id === "shared" ? [t("parts.runtime"), t("parts.cleanup"), t("parts.move")] : [])]
    .some(value => normalize(value).includes(needle)));
}

function AddModel({ item, disabled }: { item: MaskModel; disabled: boolean }) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (!open) return;
    const outside = (event: PointerEvent) => {
      if (!root.current?.contains(event.target as Node)) setOpen(false);
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      setOpen(false);
      trigger.current?.focus();
    };
    document.addEventListener("pointerdown", outside);
    document.addEventListener("keydown", escape);
    return () => {
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("keydown", escape);
    };
  }, [open]);

  function choose(action: "import" | "download") {
    if (disabled) return;
    setOpen(false);
    trigger.current?.focus();
    void manageModel(item, action);
  }
  return <div className="part-add" ref={root} onBlur={e => {
    if (!e.currentTarget.contains(e.relatedTarget)) setOpen(false);
  }}>
    <button type="button" ref={trigger} className="part-add-button" aria-expanded={open}
      disabled={disabled} onClick={() => setOpen(!open)}>
      <Plus size={15} aria-hidden="true" />{t("parts.add")}
    </button>
    {open && <div className="part-options">
      <button type="button" disabled={disabled} onClick={() => choose("download")}>
        <ArrowDownToLine size={15} />{t(item.partial ? "parts.resume" : item.state === "invalid" ? "parts.repair" : "parts.get")}
        <small>{modelSize(item.bytes)}</small>
      </button>
      <button type="button" disabled={disabled} onClick={() => choose("import")}>
        <FolderInput size={15} />{t("parts.import")}
      </button>
    </div>}
  </div>;
}

function BuiltinDetails({ id, engines = [], model, item }: ComponentHealth & { id: Builtin; item?: ComponentItem }) {
  const { t } = useI18n();
  const { name, kinds } = builtins[id];
  const reports = kinds.map(kind => engines.find(e => e.kind === kind));
  const status = id === "depth" ? depthStatus[model?.state ?? "checking"]
    : !engines.length ? "top.checkingEngines" : reports.every(r => r?.canStart) ? "parts.builtin" : "common.unavailable";
  return <div className="part-entry" data-component={builtins[id].id}>
    <div className="part-name"><strong>{name}</strong>
      <span className="part-state">{t(status)}</span>
    </div>
    <ComponentDescription item={item} />
    {item && <HardwareHint item={item} />}
    {id === "depth" && model?.path && <ComponentPath path={model.path} />}
    {reports.map(r => r?.path && <ComponentPath key={r.kind} path={r.path} />)}
  </div>;
}

function ModelDetails({ id, models, catalog, disabled }: {
  id: ModelId; models: ReturnType<typeof useMaskModels>; catalog?: ComponentCatalog; disabled: boolean;
}) {
  const { t, locale } = useI18n();
  const { items, transfer } = models;
  const error = !models.errorId || models.errorId === id ? models.error : undefined;
  const item = items?.find(m => m.model.id === id);
  const info = catalog?.items.find(part => part.id === id);
  const busy = transfer?.id === id ? transfer : undefined;
  const received = busy?.received ?? item?.partial ?? 0;
  const progress = busy?.action === "download" || busy?.action === "import" || (!busy && received > 0);
  const name = item?.model.name ?? info?.name ?? categoryHint(id, t);
  const state = !item ? (items || error ? "common.unavailable" : "parts.loading")
    : item.state === "invalid" ? "top.modelInvalid" : "parts.notAdded";
  return <>
    <div className="part-entry" data-component={id}>
      <div className="part-name">
        <strong>{name}</strong>
        {item?.state === "installed" ? <span className="part-state">{t("parts.installed")}</span>
          : !progress && <span className="part-state" role="status">{t(state)}</span>}
        {item && item.state !== "missing" && <button type="button" className="part-remove" disabled={disabled}
          aria-label={t("parts.remove") + " " + name} title={t("parts.remove")}
          onClick={() => void manageModel(item, "remove")}><X size={16} /></button>}
      </div>
      <ComponentDescription item={info} />
      {catalog && <HardwareHint item={info} />}
      {info && catalog?.modelStorage && item && item.state !== "installed" && !busy &&
        <p className="part-note part-packages">
          {locale === "zh-CN" ? "离线包" : "Offline file"} · {id}.ooc {formatFileSize(info.downloadBytes, locale)}
        </p>}
      {item?.path && <ComponentPath path={item.path} />}
      {item && busy?.action === "import" && busy.total > 0 && received >= busy.total
        ? <p className="part-note" role="status">{t("parts.unpacking", { name })}</p>
        : item && progress && <ComponentProgressBar name={name} received={received} total={busy?.total ?? item.bytes}
        onPause={busy?.action === "download" ? () => void pauseModel(id) : undefined} />}
    </div>
    {error && <p role="alert">{error === "missingPackage" ? t("parts.fileMissing", { file: id + ".ooc" })
      : error === "incompletePackage" ? t("parts.fileIncomplete", { file: id + ".ooc" })
      : error === "invalidPackage" ? t("parts.fileInvalid", { file: id + ".ooc" })
      : error === "unreadablePackage" ? t("parts.fileUnreadable", { file: id + ".ooc" })
      : t(error === "invalid" ? "parts.invalid" : error === "network"
      ? "parts.network" : error === "busy" ? "parts.busy" : error === "space" ? "parts.space"
      : componentMessage(error, "parts.storage"))}</p>}
  </>;
}

export function ComponentsPanel({ selected, onSelect, engines, model, target, componentDownload: checkedDownload }: ComponentHealth & {
  selected: ComponentKind;
  target?: OptionalComponentId;
  onSelect: (id: ComponentKind) => void;
}) {
  const { t } = useI18n();
  const models = useMaskModels();
  const { items, transfer } = models;
  const state = useOptionalComponents();
  const { catalog, active, loading } = state;
  const componentDownload = checkedDownload === undefined ? catalog?.bundledDownload : checkedDownload ?? undefined;
  const detail = useRef<HTMLDivElement>(null);
  const hasTarget = target && extensions[selected].includes(target) && !!catalog?.items.some(p => p.id === target);
  useEffect(() => {
    if (!hasTarget || !detail.current) return;
    const row = detail.current.querySelector<HTMLElement>('[data-component="' + target + '"]');
    const runtime = row?.closest("details");
    if (runtime) runtime.open = true;
    row?.scrollIntoView?.({ block: "nearest" });
  }, [target, hasTarget]);
  const owner = state.feedbackFor ?? active?.id;
  const ownsFeedback = (id: ComponentKind) => owner === id || extensions[id].some(key => key === owner);
  const showFeedback = !owner || ownsFeedback(selected);
  const importing = showFeedback && active?.action === "import" && active.running;
  useEffect(() => {
    if (showFeedback && (importing || state.imported || state.notice || state.error)) {
      // A user can start the import from the last item in a scrolled group.
      // Reveal feedback once per change, without jumping on progress events.
      if (detail.current) detail.current.scrollTop = 0;
    }
  }, [showFeedback, importing, state.imported, state.notice, state.error]);
  const lookup = (id: string) => catalog?.items.find(part => part.id === id);
  const disabled = !!(loading || active || transfer);
  const item = items?.find(m => m.model.id === selected);
  const modelInfo = lookup(selected);
  const label = t(`parts.${selected}`);
  return <section id="settings-panel-components" className="parts-panel" role="tabpanel" aria-labelledby="settings-tab-components">
    <div className="parts-list" role="group" aria-label={t("parts.title")}>
      {categories.map(id => {
        const current = items?.find(m => m.model.id === id);
        const operation = active?.running && ownsFeedback(id) ? active : undefined;
        const running = operation?.progress ?? (transfer?.id === id && transfer.action !== "remove" ? transfer : undefined);
        const hint = current?.model.name ?? categoryHint(id, t);
        const activeLabel = operation ? lookup(operation.progress?.id ?? operation.id)?.name : current?.model.name;
        const activeHint = operation?.action === "move" ? t("parts.moving") : operation?.action === "cleanup" ? t("parts.cleaning")
          : operation?.action === "remove" || (transfer?.id === id && transfer.action === "remove") ? t("parts.removing")
          : operation?.batch && !operation.progress ? t(operation.batch === "scan" ? "parts.scanning" : "parts.importing")
          : operation ? activeLabel + "…" : hint;
        return <button type="button" key={id} className="part-choice" aria-pressed={id === selected}
          aria-busy={!!operation || transfer?.id === id} title={hint}
          onClick={() => onSelect(id)} onKeyDown={e => {
            if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(e.key)) return;
            e.preventDefault();
            const index = e.key === "Home" ? 0 : e.key === "End" ? categories.length - 1
              : (categories.indexOf(id) + (e.key === "ArrowDown" ? 1 : -1) + categories.length) % categories.length;
            (e.currentTarget.parentElement?.children[index] as HTMLButtonElement)?.focus();
            onSelect(categories[index]);
          }}>
          <ComponentIcon kind={id} />
          <span><strong>{t(`parts.${id}`)}</strong>
            <small>{running && running.total > 0 && !(operation?.action === "import" && operation.progress?.phase)
              ? Math.min(100, Math.floor(100 * running.received / running.total)) + "% · " + activeLabel
              : activeHint}</small></span>
        </button>;
      })}
    </div>
    <div className="parts-detail" key={selected} ref={detail}>
      <div className="part-heading">
        <ComponentIcon kind={selected} /><h3>{label}</h3>
        <button type="button" className="part-refresh" disabled={disabled} aria-busy={!!loading}
          onClick={() => void refreshComponentCatalog(true)}>
          <RefreshCw size={13} />{t(loading ? "hardware.checking" : "geometry.checkAgain")}</button>
        {item && item.state !== "installed" && <AddModel item={item} disabled={disabled || !hardwareAllows(modelInfo)} />}
      </div>
      {showFeedback && <ImportFeedback state={state} />}
      {catalog && active && importing && <ImportProgress active={active} catalog={catalog} />}
      {selected === "shared" && catalog && <>
        <OfflineTools origin={selected} catalog={catalog} disabled={disabled} share={componentDownload} />
        <ComponentStorage catalog={catalog} active={active} disabled={disabled} share={componentDownload} />
      </>}
      {isModel(selected) && <>
        <ModelDetails id={selected} models={models} catalog={catalog} disabled={disabled} />
        {catalog?.modelStorage && <>
          {componentDownload && item && item.state !== "installed" &&
            <div className="part-actions"><QuarkLink id={selected} disabled={disabled || !hardwareAllows(modelInfo)} /></div>}
          <OfflineTools origin={selected} catalog={catalog} disabled={disabled} share={componentDownload} />
        </>}
      </>}
      {selected !== "shared" && !isModel(selected) && <>
        <BuiltinDetails id={selected} engines={engines} model={model} item={lookup(builtins[selected].id)} />
        {catalog && extensions[selected].length > 0 && <>
          <div className="part-optional">
            <span>{t("parts.optionalEngines")}</span>
            <button type="button" className="part-storage-link" title={t("parts.shared")} onClick={() => onSelect("shared")}>
              <FreeSpace catalog={catalog} /><ChevronRight size={13} aria-hidden="true" /></button>
          </div>
          <OfflineTools origin={selected === "train" ? "train" : "sfm"} catalog={catalog} disabled={disabled} share={componentDownload} />
          {extensions[selected].map(id => <OptionalComponentEntry key={id} id={id} share={componentDownload}
            catalog={catalog} active={active} disabled={disabled} />)}
        </>}
      </>}
    </div>
  </section>;
}
