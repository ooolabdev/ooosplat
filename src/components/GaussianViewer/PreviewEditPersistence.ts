import { beginGaussianEditSave, commitGaussianEditSave, saveGaussianTransform } from "../../lib/backend";
import { getCurrentLocale, translate } from "../../i18n";
import { cloneCrop, useGaussianTransformStore } from "../../stores/gaussianTransformStore";

const effectiveThreshold = (state: ReturnType<typeof useGaussianTransformStore.getState>) =>
  state.editing.cullingThreshold ?? state.descriptor?.culling?.defaultThreshold;

/** One preview-scoped writer for autosave, explicit save and export/exit barriers.
 * Subscribing to committed revisions avoids waiting for React effects to enqueue
 * the final input edit. Retrying never fetches the old on-disk deletion mask.
 */
export class PreviewEditPersistence {
  private readonly descriptor = useGaussianTransformStore.getState().descriptor;
  private queue: Promise<void> = Promise.resolve();
  private handledRevision = 0;
  private savedEditSerial = 0;
  private queuedThreshold: number | undefined;
  private pending = 0;
  private disposed = false;
  private unsubscribe: () => void;

  constructor(private readonly projectId: string) {
    const initial = this.current();
    this.queuedThreshold = initial ? effectiveThreshold(initial) : undefined;
    this.unsubscribe = useGaussianTransformStore.subscribe((state, previous) => {
      if (state.revision <= previous.revision || !this.current()) return;
      const cullingChanged = Boolean(state.descriptor?.culling) && state.automaticMask !== previous.automaticMask;
      // Slider commits and their undo/redo replace only the automatic bitmap.
      // Reset All explicitly resets both bitmaps and keeps its existing autosave.
      if (cullingChanged && state.deletedMask === previous.deletedMask) {
        this.handledRevision = state.revision;
        return;
      }
      this.enqueue(false, cullingChanged);
    });
  }

  private current() {
    const state = useGaussianTransformStore.getState();
    return !this.disposed && state.descriptor === this.descriptor && state.descriptor?.projectId === this.projectId
      && state.descriptor.historyArtifactId == null ? state : null;
  }

  private enqueue(force = false, saveCulling = false) {
    const state = this.current();
    if (!state) return;
    const changedThreshold = saveCulling && effectiveThreshold(state) !== this.queuedThreshold;
    if (!force && !changedThreshold && state.revision === this.handledRevision) return;
    if (saveCulling) this.queuedThreshold = effectiveThreshold(state);
    const revision = state.revision;
    this.handledRevision = revision;
    const transform = { ...state.transform, position: [...state.transform.position] as [number, number, number], rotation: [...state.transform.rotation] as [number, number, number] };
    const serial = state.editChangeSerial;
    const crop = cloneCrop(state.editing.crop);
    // Autosaving a crop or a manual deletion must not also approve a trial strength.
    const cullingThreshold = this.queuedThreshold;
    const mask = serial !== this.savedEditSerial || force || changedThreshold ? state.deletedMask.slice() : null;
    this.pending++;
    state.setSaveState("saving");
    this.queue = this.queue.then(async () => {
      if (!this.current()) return;
      try {
        await saveGaussianTransform(this.projectId, transform);
        const current = this.current();
        if (!current) return;
        if (mask && (serial !== this.savedEditSerial || force || changedThreshold)) {
          const reservation = cullingThreshold == null
            ? await beginGaussianEditSave(this.projectId, crop, current.editing.revision)
            : await beginGaussianEditSave(this.projectId, crop, current.editing.revision, cullingThreshold);
          if (!this.current()) return;
          if (reservation.expectedMaskBytes !== mask.byteLength) throw new Error(translate(getCurrentLocale(), "viewer.maskLength"));
          const editing = await commitGaussianEditSave(reservation.editId, mask);
          this.savedEditSerial = serial;
          const latest = this.current();
          if (latest) latest.applySavedEditing(effectiveThreshold(latest) === cullingThreshold
            ? editing : { ...editing, cullingThreshold: latest.editing.cullingThreshold }, serial);
        }
        const latest = this.current();
        if (latest) {
          const dirty = latest.revision !== revision || effectiveThreshold(latest) !== this.queuedThreshold
            || latest.transactionStart !== null || latest.cropTransactionStart !== undefined;
          latest.setSaveState(this.pending > 1 ? "saving" : dirty ? "dirty" : "saved");
        }
      } catch (error) {
        this.current()?.setSaveState("error", error instanceof Error ? error.message : String(error));
      } finally { this.pending--; }
    });
  }

  async flush(retry = false, { saveCulling = true } = {}) {
    if (!this.current()) throw new Error(translate(getCurrentLocale(), "viewer.editsUnsaved"));
    this.enqueue(retry, saveCulling);
    let queued: Promise<void>;
    do { queued = this.queue; await queued; } while (queued !== this.queue);
    const state = this.current();
    if (!state || state.saveState === "error") throw new Error(state?.saveError ?? translate(getCurrentLocale(), "viewer.editsUnsaved"));
    if (state.saveState === "dirty" && !state.transactionStart && state.cropTransactionStart === undefined
      && state.revision === this.handledRevision && effectiveThreshold(state) === this.queuedThreshold) state.setSaveState("saved");
  }

  destroy() {
    this.disposed = true;
    this.unsubscribe();
  }
}
