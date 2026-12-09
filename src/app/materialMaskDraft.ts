import type { ColmapInput, GenerationInputs, MaterialAnalysis, MaterialInput } from '../types/inputs';
import { analyzedSourceAlpha, effectiveMaterialMasks, maskSourceKey } from '../lib/materialMasks';
import { resolvedProjection } from './generationPreflight';
import type { TaskDraft } from './taskWorkspace';

/** The legacy single-source draft can be edited without losing its confirmed
 * projection or converting its original media into an external mask. */
export function inputsForDraft(draft: TaskDraft): GenerationInputs | null {
  return draft.inputs ?? (!draft.colmapDiscovery && draft.inputPath ? {
    mode: 'materials',
    items: [{
      id: draft.id,
      source: draft.inputType === 'video' ? { kind: 'video', path: draft.inputPath } : { kind: 'imageFolder', path: draft.inputPath },
      projection: resolvedProjection(draft),
      identity: draft.projectionDetection?.sourceIdentity ? `legacy:${draft.projectionDetection.sourceIdentity}` : null,
      imageMatchingStrategy: 'exhaustive',
    }],
  } : null);
}

export function analysesForDraft(draft: TaskDraft): Record<string, MaterialAnalysis> {
  const detection = draft.projectionDetection;
  return draft.inputAnalyses ?? (!draft.inputs && draft.inputPath && detection ? {
    [draft.id]: {
      id: draft.id,
      identity: detection.sourceIdentity ?? '',
      legacyIdentity: detection.sourceIdentity,
      video: draft.video,
      imageSequence: draft.imageSequence,
      plan: draft.plan,
      projectionDetection: detection,
    },
  } : {});
}

type MaterialGroup = MaterialInput | ColmapInput;
function groups(inputs: GenerationInputs | null): [string, MaterialGroup][] {
  return !inputs ? [] : inputs.mode === 'materials'
    ? inputs.items.map(item => [item.id, item])
    : [['colmap', inputs.input]];
}

function groupSourceKey(group: MaterialGroup): string {
  return 'source' in group ? maskSourceKey({ kind: 'external', source: group.source })
    : JSON.stringify(['colmap', group.model, group.images, group.database ?? null]);
}

function sameGroupSource(previous: MaterialGroup | undefined, next: MaterialGroup | undefined): boolean {
  return !!previous && !!next && groupSourceKey(previous) === groupSourceKey(next);
}

export function sameMaterialGroup(before: GenerationInputs | null, after: GenerationInputs, id: string): boolean {
  const previous = groups(before).find(([key]) => key === id)?.[1];
  const next = groups(after).find(([key]) => key === id)?.[1];
  return sameGroupSource(previous, next);
}

export function retainedMaterialGroups(before: GenerationInputs | null, after: GenerationInputs): Set<string> {
  const previous = new Map(groups(before));
  return new Set(groups(after).flatMap(([id, item]) => sameGroupSource(previous.get(id), item) ? [id] : []));
}

export function maskSelectionForDraft(draft: TaskDraft, id: string) {
  const inputs = inputsForDraft(draft);
  if (!inputs) return null;
  const group = groups(inputs).find(([key]) => key === id)?.[1];
  if (!group) return null;
  const sourceHasAlpha = 'source' in group
    ? analyzedSourceAlpha(group, analysesForDraft(draft)[id])
    : draft.colmapInspection?.sourceHasAlpha;
  const masks = effectiveMaterialMasks(group.masks, sourceHasAlpha);
  return masks ? { inputs, masks } : null;
}
