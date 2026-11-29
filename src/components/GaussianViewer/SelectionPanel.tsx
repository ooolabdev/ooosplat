import type { GaussianCrop } from "../../types/pipeline";
import type { ReactNode } from "react";
import { useI18n } from "../../i18n";
import { NumberField } from "./TransformPanel";

const CROP_EXTENT_MIN = 0.000001;
const CROP_EXTENT_MAX = 1e12;

export function SelectionPanel({ crop, kind, onBegin, onChange, onCommit, onFocusCanvas, onEnable, children }: {
  children?: ReactNode;
  crop: GaussianCrop;
  kind: "sphere" | "box";
  onBegin: () => void;
  onChange: (crop: Exclude<GaussianCrop, null>) => void;
  onCommit: () => void;
  onFocusCanvas?: () => void;
  onEnable: () => void;
}) {
  const { t } = useI18n();
  const activeCrop = crop?.kind === kind ? crop : null;
  const kindLabel = kind === "sphere" ? t("panel.sphere") : t("panel.box");

  const centerField = (index: 0 | 1 | 2) => {
    if (!activeCrop) return null;
    const axis = ["X", "Y", "Z"][index];
    return <NumberField key={axis} label={axis} name={t("panel.regionPosition", { axis })} value={activeCrop.center[index]} onBegin={onBegin} onCommit={onCommit} onFocusCanvas={onFocusCanvas} onChange={(value) => {
      const center = [...activeCrop.center] as [number, number, number];
      center[index] = value;
      onChange({ ...activeCrop, center });
    }} />;
  };

  const sizeField = (index: 0 | 1 | 2) => {
    if (activeCrop?.kind !== "box") return null;
    const axis = ["X", "Y", "Z"][index];
    return <NumberField key={axis} label={axis} name={t("panel.boxSize", { axis })} value={activeCrop.size[index]} mode="scale" min={CROP_EXTENT_MIN} max={CROP_EXTENT_MAX} onBegin={onBegin} onCommit={onCommit} onFocusCanvas={onFocusCanvas} onChange={(value) => {
      const size = [...activeCrop.size] as [number, number, number];
      size[index] = value;
      onChange({ ...activeCrop, size });
    }} />;
  };

  return <aside className={`transform-panel selection-panel ${activeCrop ? "enabled" : "disabled"}`} aria-label={t("panel.region")}>
    <div className="transform-panel-heading">
      <strong>{t("panel.region")}</strong>
      <small>{t(activeCrop?.inverted ? "panel.keepOutside" : "panel.keepInside", { kind: kindLabel })}</small>
    </div>
    {activeCrop ? <>
      <section><h4>{t("panel.position")}</h4><div className="transform-fields">{centerField(0)}{centerField(1)}{centerField(2)}</div></section>
      <section><h4>{activeCrop.kind === "sphere" ? t("panel.radius") : t("panel.size")}</h4>{activeCrop.kind === "sphere"
        ? <NumberField label="R" name={t("panel.sphereRadius")} value={activeCrop.radius} mode="scale" min={CROP_EXTENT_MIN} max={CROP_EXTENT_MAX} onBegin={onBegin} onCommit={onCommit} onFocusCanvas={onFocusCanvas} onChange={(radius) => onChange({ ...activeCrop, radius })} />
        : <div className="transform-fields">{sizeField(0)}{sizeField(1)}{sizeField(2)}</div>}</section>
    </> : <div className="selection-empty">
      <p>{t("panel.noCrop", { kind: kindLabel })}</p>
      <button type="button" onClick={onEnable}>{t("panel.enableCrop", { kind: kindLabel })}</button>
    </div>}
    {children}
  </aside>;
}
