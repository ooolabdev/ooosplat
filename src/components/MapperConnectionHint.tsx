import { useEffect, useState } from "react";
import { useI18n } from "../i18n";
import { getMapperConnectionHint } from "../lib/backend";
import type { MapperConnectionHint as ConnectionHint, MapperConnectionView } from "../types/tasks";

function caption(view: MapperConnectionView) {
  if (view.timestampMs == null) return view.name;
  const seconds = Math.floor(view.timestampMs / 1000);
  const timestamp = `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}.${String(view.timestampMs % 1000).padStart(3, "0")}`;
  return `${view.name} · ${timestamp}`;
}

function thumbnailUrl(bytes: number[] | null) {
  if (!Array.isArray(bytes) || !bytes.length || bytes.length > 64 * 1024) return null;
  let binary = "";
  for (const byte of bytes) {
    if (!Number.isInteger(byte) || byte < 0 || byte > 255) return null;
    binary += String.fromCharCode(byte);
  }
  return `data:image/jpeg;base64,${btoa(binary)}`;
}

export function MapperConnectionHint({ taskId, runId }: { taskId: string; runId: string }) {
  const { t } = useI18n();
  const [hint, setHint] = useState<ConnectionHint | null>(null);
  useEffect(() => {
    let disposed = false;
    // Optional evidence is not allowed to interfere with the failure dialog.
    void Promise.resolve().then(() => getMapperConnectionHint(taskId, runId)).then(result => {
      if (!disposed) setHint(result);
    }).catch(() => { if (!disposed) setHint(null); });
    return () => { disposed = true; };
  }, [taskId, runId]);
  if (!hint || hint.taskId !== taskId || hint.runId !== runId) return null;
  return <section className="mapper-connection-hint">
    <strong>{t("failure.mapperConnectionTitle")}</strong>
    <div className="mapper-connection-pair">
      {hint.views.map((view, index) => {
        const label = caption(view), url = thumbnailUrl(view.thumbnail);
        return <figure key={index}>
          {url && <img src={url} alt={label} />}
          <figcaption>{label}{view.source && <small>{view.source}</small>}</figcaption>
        </figure>;
      })}
    </div>
    <p>{t(hint.kind === "gap" ? "failure.mapperConnectionGap" : "failure.mapperConnectionInitialization")}</p>
  </section>;
}
