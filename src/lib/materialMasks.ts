import type { CustomMaskSource, MaskRecipe, MaskRole, MaskSource, MaskTarget, MaterialAnalysis, MaterialInput, MaterialMasks } from '../types/inputs';

export function targetKey(prompt: MaskTarget): string {
  return JSON.stringify([!!prompt.automatic, prompt.target ?? null, !!prompt.panorama, !!prompt.shadows,
    prompt.positive, prompt.negative, prompt.bounds ?? null, !!prompt.inverted]);
}

export function maskSourceKey(source: MaskSource): string {
  if (source.kind === 'sourceAlpha') return 'source-alpha';
  if (source.kind === 'combined') return JSON.stringify(['combined',
    maskSourceKey(source.custom), maskSourceKey({ kind: 'ai', recipe: source.recipe })]);
  if (source.kind === 'ai') {
    const { version, strokes, overrides } = source.recipe;
    return JSON.stringify(['ai', version, targetKey(source.recipe),
      (overrides ?? []).map(view => [view.frame, targetKey(view)]),
      strokes.map(s => [s.frame, s.keep, s.radius, s.points])]);
  }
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

export function customLayer(value?: MaskSource | null): CustomMaskSource | null {
  if (!value || value.kind === 'ai') return null;
  return value.kind === 'combined' ? value.custom : value;
}

export function aiLayer(value?: MaskSource | null): MaskRecipe | null {
  return value && 'recipe' in value ? value.recipe : null;
}

export function customLayers(value: MaterialMasks): MaterialMasks {
  return { background: customLayer(value.background), foreground: customLayer(value.foreground) };
}

function compose(custom: CustomMaskSource | null, recipe: MaskRecipe | null): MaskSource | null {
  if (!recipe) return custom;
  return custom ? { kind: 'combined', custom, recipe } : { kind: 'ai', recipe };
}

export function assignMaterialMask(current: MaterialMasks, role: MaskRole, source: MaskSource | null): MaterialMasks {
  if (source && 'recipe' in source) return { ...current, [role]: compose(customLayer(source) ?? customLayer(current[role]), source.recipe) };
  const other = role === 'background' ? 'foreground' : 'background';
  const previous = customLayer(current[other]);
  const moved = source && previous && (maskSourceKey(source) === maskSourceKey(previous) ||
    (source.kind === 'external' && previous.kind === 'external' && source.identity && source.identity === previous.identity));
  return {
    ...current,
    [role]: compose(source, aiLayer(current[role])),
    [other]: moved ? compose(null, aiLayer(current[other])) : current[other],
  };
}

/** Leaving one editor cannot silently delete a layer owned by the other.
 * The AI editor always uses its starting polarity. When switching the group
 * role, convert each frame prompt too; brush strokes already mean keep/drop. */
export function assignAiMask(current: MaterialMasks, role: MaskRole, recipe: MaskRecipe | null): MaterialMasks {
  const other = role === 'background' ? 'foreground' : 'background';
  if (recipe?.inverted && (recipe.automatic || recipe.target) && !aiLayer(current[other])) {
    const moved = { ...recipe, inverted: false,
      overrides: recipe.overrides?.map(view => ({ ...view, inverted: !view.inverted })) };
    return { ...current, [role]: customLayer(current[role]), [other]: compose(customLayer(current[other]), moved) };
  }
  return { ...current, [role]: compose(customLayer(current[role]), recipe) };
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
    const supplied = customLayer(want);
    const frozenCustom = customLayer(actual);
    if (supplied?.kind === 'external' && frozenCustom?.kind === 'external') {
      if (supplied.identity && supplied.identity !== frozenCustom.identity) return 'inputs.maskChanged';
      if (!frozenCustom.identity) return 'inputs.maskPairing';
    }
  }
  return null;
}

export function maskSelectionReady(
  requested: MaterialMasks | null | undefined,
  frozen: MaterialMasks | null | undefined,
): boolean {
  return !requested || (
    [requested.background, requested.foreground].map(customLayer).every(source => source?.kind !== 'external' || !!source.identity)
    && !maskSelectionIssue(requested, frozen)
  );
}
