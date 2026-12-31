import type { TaskDraft } from './taskWorkspace';

export type MaterialCheck = {
  key: string;
  issue?: 'camera' | 'alpha' | 'panorama' | 'path';
  frameCount?: number;
  rgb8?: boolean;
  rgb?: boolean;
};

export function materialSources(draft: TaskDraft) {
  const sources = draft.inputs?.mode === 'materials' ? draft.inputs.items : [];
  return sources.length ? sources.flatMap(({ source }) => source.kind === 'images' ? source.paths : [source.path])
    : draft.inputPath ? [draft.inputPath] : [];
}

export function batchInput(draft: TaskDraft) {
  const [input, ...additionalInputs] = materialSources(draft);
  const frameRemovalFps = additionalInputs.length && draft.inputs?.mode === 'materials'
    ? draft.inputs.items.flatMap(item => item.source.kind === 'images'
      ? item.source.paths.map(() => null) : [item.source.kind === 'video' ? item.frameRemovalFps ?? null : null])
    : [];
  return { input, additionalInputs, frameRemovalFps, quality: draft.quality };
}

export function materialCheckNeeded(draft: TaskDraft) {
  const items = draft.inputs?.mode === 'materials' ? draft.inputs.items : [];
  // A single folder may mix lenses or contain grayscale / 16-bit photos.
  // The ordinary first-pass analysis does not prove component compatibility.
  return items.length > 1 || items.some(item => item.source.kind !== 'video'
    || draft.inputAnalyses?.[item.id]?.imageSequence?.hasAlpha) || !!draft.imageSequence?.hasAlpha;
}

export function materialKey(draft: TaskDraft) {
  const items = draft.inputs?.mode === 'materials' ? draft.inputs.items : [];
  return JSON.stringify([batchInput(draft), items.map(item => [
    item.id, item.identity, draft.inputAnalyses?.[item.id]?.identity,
    draft.inputAnalyses?.[item.id]?.imageSequence?.hasAlpha, draft.inputAnalyses?.[item.id]?.imageSequence?.imageCount,
  ])]);
}

export function checkedMaterials(draft: TaskDraft) {
  return draft.engineMaterialCheck?.key === materialKey(draft) ? draft.engineMaterialCheck : undefined;
}

export function materialFrameCount(draft: TaskDraft) {
  if (materialCheckNeeded(draft)) return checkedMaterials(draft)?.frameCount;
  return draft.imageSequence?.imageCount ?? draft.plan?.estimatedFrames;
}

export function materialFailure(error: unknown): NonNullable<MaterialCheck['issue']> {
  const reason = (error as { details?: { reason?: string } } | null)?.details?.reason;
  if (reason === 'alpha' || reason === 'camera' || reason === 'panorama') return reason;
  return 'path';
}
