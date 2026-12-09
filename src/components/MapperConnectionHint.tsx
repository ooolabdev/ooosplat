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

const EVIDENCE_TIMEOUT_MS = 8_000;

export interface PreparedMapperConnectionHint {
  hint: ConnectionHint;
  // Retain the decoded images until the evidence is presented so the same
  // local data URLs are already in the browser's decoded-image cache.
  thumbnails: readonly (HTMLImageElement | null)[];
}

function preloadThumbnail(bytes: number[] | null, signal: AbortSignal): Promise<HTMLImageElement | null> {
  const url = thumbnailUrl(bytes);
  if (!url || signal.aborted) return Promise.resolve(null);
  return new Promise(resolve => {
    const image = new Image();
    const canDecode = typeof image.decode === 'function';
    let settled = false;
    const finish = (value: HTMLImageElement | null) => {
      if (settled) return;
      settled = true;
      image.onload = null;
      image.onerror = null;
      signal.removeEventListener('abort', abort);
      resolve(value);
    };
    const abort = () => { finish(null); image.removeAttribute('src'); };
    image.onerror = () => finish(null);
    image.onload = () => { if (!canDecode) finish(image.naturalWidth > 0 ? image : null); };
    signal.addEventListener('abort', abort, { once: true });
    try {
      image.src = url;
      if (canDecode) void image.decode().then(() => finish(image), () => finish(null));
      else if (image.complete) finish(image.naturalWidth > 0 ? image : null);
    } catch { finish(null); }
  });
}

async function prepareHint(taskId: string, runId: string): Promise<PreparedMapperConnectionHint | null> {
  const cancel = new AbortController();
  let fallback: PreparedMapperConnectionHint | null = null;
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    const work = Promise.resolve().then(() => getMapperConnectionHint(taskId, runId)).then(async hint => {
      if (cancel.signal.aborted || !hint || hint.taskId !== taskId || hint.runId !== runId || hint.views.length !== 2) return null;
      // Valid names/timestamps remain useful even if one or both JPEGs are
      // unavailable. A timed-out optional image never suppresses the error.
      fallback = { hint, thumbnails: [null, null] };
      const thumbnails = await Promise.all(hint.views.map(view => preloadThumbnail(view.thumbnail, cancel.signal)));
      return { hint, thumbnails };
    });
    const deadline = new Promise<PreparedMapperConnectionHint | null>(resolve => {
      timer = setTimeout(() => resolve(fallback), EVIDENCE_TIMEOUT_MS);
    });
    return await Promise.race([work, deadline]);
  } catch { return fallback; }
  finally {
    if (timer != null) clearTimeout(timer);
    cancel.abort();
  }
}

// A selected task's historical detail and its failure dialog may request the
// same evidence at once. Share only the pending request, not a persistent
// cache of evidence that might later be removed or replaced.
const pending = new Map<string, Promise<PreparedMapperConnectionHint | null>>();
export function prepareMapperConnectionHint(taskId: string, runId: string) {
  const key = JSON.stringify([taskId, runId]);
  const existing = pending.get(key);
  if (existing) return existing;
  const request = prepareHint(taskId, runId);
  pending.set(key, request);
  void request.then(() => { if (pending.get(key) === request) pending.delete(key); });
  return request;
}

/** Rendering prepared evidence does not initiate any additional I/O. */
export function MapperConnectionHintContent({ prepared }: { prepared: PreparedMapperConnectionHint }) {
  const { t } = useI18n();
  const { hint, thumbnails } = prepared;
  return <section className="mapper-connection-hint">
    <strong>{t("failure.mapperConnectionTitle")}</strong>
    <div className="mapper-connection-pair">
      {hint.views.map((view, index) => {
        const label = caption(view), url = thumbnails[index]?.src;
        return <figure key={index}>
          {url && <img src={url} alt={label} />}
          <figcaption>{label}{view.source && <small>{view.source}</small>}</figcaption>
        </figure>;
      })}
    </div>
    <p>{t(hint.kind === "gap" ? "failure.mapperConnectionGap" : "failure.mapperConnectionInitialization")}</p>
  </section>;
}

export function MapperConnectionHint({ taskId, runId }: { taskId: string; runId: string }) {
  const [prepared, setPrepared] = useState<PreparedMapperConnectionHint | null>(null);
  useEffect(() => {
    let disposed = false;
    void prepareMapperConnectionHint(taskId, runId).then(result => {
      if (!disposed) setPrepared(result);
    });
    return () => { disposed = true; };
  }, [taskId, runId]);
  if (!prepared || prepared.hint.taskId !== taskId || prepared.hint.runId !== runId) return null;
  return <MapperConnectionHintContent prepared={prepared} />;
}
