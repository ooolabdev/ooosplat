import type { MaskRole, MaskSource, MaterialAnalysis, MaterialInput, MaterialMasks } from '../types/inputs';

export function maskSourceKey(source: MaskSource): string {
  if (source.kind === 'sourceAlpha') return 'source-alpha';
  const paths = source.source.kind === 'images' ? [...source.source.paths].sort() : [source.source.path];
  return JSON.stringify([source.source.kind, paths]);
}

export function effectiveMaterialMasks(
  saved: MaterialMasks | null | undefined,
  sourceHasAlpha: boolean | null | undefined,
): MaterialMasks | undefined {
  if (saved) return saved;
  if (typeof sourceHasAlpha !== 'boolean') return undefined;
  return { background: sourceHasAlpha ? { kind: 'sourceAlpha' } : null, foreground: null };
}

export function analyzedSourceAlpha(item: MaterialInput, analysis?: MaterialAnalysis): boolean | undefined {
  if (!analysis || (item.identity && item.identity !== analysis.identity
    && item.identity !== `legacy:${analysis.legacyIdentity ?? ''}`)) return undefined;
  return item.source.kind === 'video' ? analysis.video?.hasAlpha : analysis.imageSequence?.hasAlpha;
}

export function assignMaterialMask(
  current: MaterialMasks,
  role: MaskRole,
  source: MaskSource | null,
): MaterialMasks {
  const other: MaskRole = role === 'background' ? 'foreground' : 'background';
  const old = current[other];
  const same = source && old && (
    maskSourceKey(source) === maskSourceKey(old) ||
    (source.kind === 'external' && old.kind === 'external' && source.identity && source.identity === old.identity)
  );
  return { ...current, [role]: source, [other]: same ? null : old };
}

/** An explicit selection must be acknowledged by the inspection. In particular,
 * an omitted result is not permission to fall back to the source's Alpha. */
export function maskSelectionIssue(
  requested: MaterialMasks | null | undefined,
  frozen: MaterialMasks | null | undefined,
): 'inputs.maskPairing' | 'inputs.maskChanged' | null {
  if (!requested) return null;
  if (!frozen) return 'inputs.maskPairing';
  for (const role of ['background', 'foreground'] as const) {
    const want = requested[role];
    const actual = frozen[role];
    if (!want && !actual) continue;
    if (!want || !actual || maskSourceKey(want) !== maskSourceKey(actual)) return 'inputs.maskPairing';
    if (want.kind === 'external' && actual.kind === 'external') {
      if (want.identity && want.identity !== actual.identity) return 'inputs.maskChanged';
      if (!actual.identity) return 'inputs.maskPairing';
    }
  }
  return null;
}

export function maskSelectionReady(
  requested: MaterialMasks | null | undefined,
  frozen: MaterialMasks | null | undefined,
): boolean {
  return !requested || (
    [requested.background, requested.foreground].every(source => source?.kind !== 'external' || !!source.identity)
    && !maskSelectionIssue(requested, frozen)
  );
}
