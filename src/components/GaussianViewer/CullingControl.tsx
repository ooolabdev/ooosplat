import { useEffect, useRef, useState, type CSSProperties } from "react";
import { useI18n } from "../../i18n";
import { readGaussianCullingMask } from "../../lib/backend";
import { MIN_PREVIEW_CULLING_VOTES, useGaussianTransformStore } from "../../stores/gaussianTransformStore";

type Attempt = { token: string; latest: number; running: boolean; commit: boolean; result?: { threshold: number; mask: Uint8Array } };

/** One in-flight mask read per gesture. Only the owning preview may apply or
 * commit a response; releasing the slider commits its last requested value. */
export function CullingControl({ disabled, onFocusCanvas, onError }: { disabled: boolean; onFocusCanvas: () => void; onError: (error: unknown) => void }) {
  const { t } = useI18n();
  const descriptor = useGaussianTransformStore(s => s.descriptor);
  const ready = useGaussianTransformStore(s => s.cullingReady);
  const savedThreshold = useGaussianTransformStore(s => s.editing.cullingThreshold);
  const culling = descriptor?.culling;
  const token = culling?.token;
  const attemptRef = useRef<Attempt | null>(null);
  const [draft, setDraft] = useState<{token: string; threshold: number} | null>(null);

  const cancel = () => {
    const attempt = attemptRef.current;
    attemptRef.current = null;
    if (attempt) useGaussianTransformStore.getState().cancelCulling(attempt.token);
    setDraft(null);
  };
  useEffect(() => () => {
    const attempt = attemptRef.current;
    attemptRef.current = null;
    if (attempt) useGaussianTransformStore.getState().cancelCulling(attempt.token);
  }, [token]);
  useEffect(() => { if (disabled) cancel(); }, [disabled]);

  if (!descriptor || !culling || culling.maximumThreshold <= MIN_PREVIEW_CULLING_VOTES) return null;
  const projectId = descriptor.projectId;
  const maximum = culling.maximumThreshold;
  const maximumStrength = maximum - MIN_PREVIEW_CULLING_VOTES;
  const current = savedThreshold ?? culling.defaultThreshold;
  const displayed = draft?.token === culling.token ? draft.threshold : current;
  const strength = maximum - displayed;
  const valid = (attempt: Attempt) => attemptRef.current === attempt && useGaussianTransformStore.getState().descriptor?.culling?.token === attempt.token;
  const finish = (attempt: Attempt) => {
    if (!valid(attempt) || !attempt.commit || attempt.result?.threshold !== attempt.latest) return;
    const result = attempt.result;
    attemptRef.current = null;
    useGaussianTransformStore.getState().commitCulling(attempt.token, result.threshold, result.mask);
    setDraft(null);
  };
  const pump = async (attempt: Attempt) => {
    if (attempt.running) return;
    attempt.running = true;
    try {
      while (valid(attempt)) {
        const threshold = attempt.latest;
        const mask = await readGaussianCullingMask(projectId, attempt.token, threshold);
        if (!valid(attempt)) return;
        if (threshold !== attempt.latest) continue;
        attempt.result = { threshold, mask };
        useGaussianTransformStore.getState().previewCulling(attempt.token, mask);
        finish(attempt);
        return;
      }
    } catch (error) {
      if (valid(attempt)) { cancel(); onError(error); }
    } finally { attempt.running = false; }
  };
  const change = (threshold: number) => {
    if (disabled || !ready) return;
    let attempt = attemptRef.current;
    if (attempt?.commit) { cancel(); attempt = null; }
    if (!attempt || attempt.token !== culling.token) {
      attempt = { token: culling.token, latest: threshold, running: false, commit: false };
      attemptRef.current = attempt;
      useGaussianTransformStore.getState().previewCulling(culling.token);
    }
    attempt.latest = threshold; attempt.result = undefined;
    setDraft({ token: culling.token, threshold });
    void pump(attempt);
  };
  const commit = () => {
    const attempt = attemptRef.current;
    if (!disabled && attempt) { attempt.commit = true; finish(attempt); }
  };
  return <section className="geometry-culling-control" title={t("viewer.cullingHint")}>
    <div className="geometry-culling-heading"><label htmlFor="geometry-culling-threshold">{t("viewer.cullingStrength")}</label><output>{strength}</output></div>
    <input id="geometry-culling-threshold" type="range" min={0} max={maximumStrength} step={1} value={strength}
      aria-valuetext={String(strength)} aria-description={t("viewer.cullingHint")} disabled={disabled || !ready}
      style={{ "--geometry-culling-progress": `${100 * strength / maximumStrength}%` } as CSSProperties}
      onChange={event => change(maximum - Number(event.currentTarget.value))}
      onPointerDown={() => { if (attemptRef.current?.commit) cancel(); }}
      onPointerUp={() => { if (!disabled) { commit(); onFocusCanvas(); } }} onPointerCancel={cancel} onBlur={commit}
      onKeyDown={event => { if (event.key === "Escape") { event.stopPropagation(); cancel(); } else if (event.key === "Enter") { commit(); onFocusCanvas(); } }}
      onKeyUp={event => { if (["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End", "PageUp", "PageDown"].includes(event.key)) commit(); }} />
  </section>;
}
