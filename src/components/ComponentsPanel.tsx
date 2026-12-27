import { ArrowDownToLine, Folder, FolderInput, Pause, Plus, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useI18n } from "../i18n";
import { displayPath } from "../lib/displayPath";
import { manageModel, modelSize, pauseModel, useMaskModels, type MaskModel, type ModelId } from "../lib/maskModels";
import type { EngineKind, EngineStatus, GeometryModelStatus } from "../types/pipeline";
import { ComponentIcon } from "./ComponentIcon";
import "./componentsPanel.css";

export interface ComponentHealth { engines?: EngineStatus[]; model?: GeometryModelStatus }
const categories = ["sam", "dino", "media", "sfm", "train", "depth"] as const;
export type ComponentKind = typeof categories[number];
type Builtin = Exclude<ComponentKind, ModelId>;
const builtins: Record<Builtin, { name: string; kinds: EngineKind[] }> = {
  media: { name: "FFmpeg / FFprobe", kinds: ["ffmpeg", "ffprobe"] },
  sfm: { name: "COLMAP", kinds: ["colmap"] },
  train: { name: "Brush", kinds: ["brush"] },
  depth: { name: "MoGe-2", kinds: [] },
};
const names = { sam: "SAM 2.1 Small", dino: "Grounding DINO Tiny" };
const optional = (key: ComponentKind): key is ModelId => key === "sam" || key === "dino";
const nameFor = (key: ComponentKind) => optional(key) ? names[key] : builtins[key].name;
type Translate = ReturnType<typeof useI18n>["t"];

export function findComponent(query: string, t: Translate) {
  return categories.find(id => (t(`parts.${id}`) + " " + nameFor(id)).toLowerCase().includes(query));
}

function ComponentPath({ path }: { path: string }) {
  return <div className="part-path"><Folder size={14} aria-hidden="true" /><span>{displayPath(path)}</span></div>;
}

function FixedSwitch({ name }: { name: string }) {
  return <button type="button" role="switch" aria-label={name} aria-checked="true" disabled
    className="settings-switch enabled"><span /></button>;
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

function BuiltinDetails({ id, engines = [], model }: ComponentHealth & { id: Builtin }) {
  const { t } = useI18n();
  const { name, kinds } = builtins[id];
  const reports = kinds.map(kind => engines.find(e => e.kind === kind));
  const checking = id === "depth" ? !model || model.state === "checking" : !engines.length;
  const ready = id === "depth" ? model?.state === "ready" : reports.every(r => r?.canStart);
  return <div className="part-entry">
    <div className="part-name"><strong>{name}</strong>
      {(checking || !ready) && <span className="part-state">{t(checking ? "top.checkingEngines" : "common.unavailable")}</span>}
      <FixedSwitch name={name} />
    </div>
    {id === "depth" && model?.path && <ComponentPath path={model.path} />}
    {reports.map(r => r?.path && <ComponentPath key={r.kind} path={r.path} />)}
  </div>;
}

export function ComponentsPanel({ selected, onSelect, engines, model }: ComponentHealth & {
  selected: ComponentKind;
  onSelect: (id: ComponentKind) => void;
}) {
  const { t } = useI18n();
  const { items, transfer, error } = useMaskModels();
  const item = items?.find(m => m.model.id === selected);
  const busy = transfer && transfer.id === selected ? transfer : null;
  const installed = item?.state === "installed";
  const received = busy?.received ?? item?.partial ?? 0;
  const progress = item && (busy?.action === "download" || busy?.action === "import" || (!busy && received > 0));
  const label = t(`parts.${selected}`);
  return <section id="settings-panel-components" className="parts-panel" role="tabpanel" aria-labelledby="settings-tab-components">
    <div className="parts-list" role="group" aria-label={t("parts.title")}>
      {categories.map(id => {
        const current = items?.find(m => m.model.id === id);
        return <button type="button" key={id} className="part-choice" aria-pressed={id === selected}
          onClick={() => onSelect(id)} onKeyDown={e => {
            if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
            e.preventDefault();
            const index = (categories.indexOf(id) + (e.key === "ArrowDown" ? 1 : -1) + categories.length) % categories.length;
            (e.currentTarget.parentElement?.children[index] as HTMLButtonElement)?.focus();
            onSelect(categories[index]);
          }}>
          <ComponentIcon kind={id} />
          <span><strong>{t(`parts.${id}`)}</strong>
            <small>{current?.model.name ?? nameFor(id)}</small></span>
        </button>;
      })}
    </div>
    <div className="parts-detail" key={selected}>
      <div className="part-heading">
        <ComponentIcon kind={selected} /><h3>{label}</h3>
        {item && !installed && <AddModel item={item} disabled={!!transfer} />}
      </div>
      {!optional(selected) ? <BuiltinDetails id={selected} engines={engines} model={model} />
        : item ? <div className="part-entry">
          <div className="part-name">
            <strong>{item.model.name}</strong>
            {installed ? <FixedSwitch name={item.model.name} />
              : !progress && <span className="part-state">{t(item.state === "invalid" ? "top.modelInvalid" : "parts.notAdded")}</span>}
            {item.state !== "missing" && <button type="button" className="part-remove" disabled={!!transfer}
              aria-label={t("parts.remove") + " " + item.model.name} title={t("parts.remove")}
              onClick={() => void manageModel(item, "remove")}><X size={16} /></button>}
          </div>
          {item.path && <ComponentPath path={item.path} />}
          {progress && <div className="part-progress">
            <progress value={received} max={item.bytes} aria-label={item.model.name} />
            <span>{Math.min(100, Math.floor(100 * received / item.bytes))}%</span>
            {busy?.action === "download" && <button type="button" onClick={() => void pauseModel(item.model.id)}>
              <Pause size={13} />{t("parts.pause")}</button>}
          </div>}
        </div> : !error && <div className="part-entry" role="status">{t("parts.loading")}</div>}
      {error && optional(selected) && <p role="alert">{t(error === "invalid" ? "parts.invalid" : error === "network"
        ? "parts.network" : error === "busy" ? "parts.busy" : error === "space" ? "parts.space" : "parts.storage")}</p>}
    </div>
  </section>;
}
