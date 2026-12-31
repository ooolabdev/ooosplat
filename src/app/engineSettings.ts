import type { Quality } from '../types/pipeline';
import policy from '../../config/pipeline-optimization.json';

export const sfmEngines = ['colmap', 'flashsfm', 'vggt-mu'] as const;
export const trainingEngines = ['brush', 'instantgs'] as const;
export const engineLevels = ['fast', 'balanced', 'high'] as const;
export type SfmEngine = typeof sfmEngines[number];
export type TrainingEngine = typeof trainingEngines[number];
export type Engine = SfmEngine | TrainingEngine;
export type OptionalEngine = Exclude<SfmEngine | TrainingEngine, 'colmap' | 'brush'>;

export const engineNames = {
  colmap: 'COLMAP', flashsfm: 'FlashSfM', 'vggt-mu': 'VGGT-μ',
  brush: 'Brush', instantgs: 'InstantGS', ffmpeg: 'FFmpeg',
};

export const engineDescriptions: Record<Engine, [string, string]> = {
  colmap: ['重建较慢，定位精度优先', 'Slower reconstruction, precise camera positions'],
  flashsfm: ['重建快，先看整体结构', 'Fast reconstruction for a first look at the structure'],
  'vggt-mu': ['少图定位快，注重结构', 'Fast poses from a few photos, focused on structure'],
  brush: ['训练较慢，纹理细节优先', 'Slower training, finer texture detail'],
  instantgs: ['训练快，先看整体效果', 'Fast training for a first look at the model'],
};

export interface EngineSettings {
  /** Older drafts infer this from the selected engines. Presets keep the custom recipe intact. */
  custom?: boolean;
  sfm: SfmEngine;
  trainer: TrainingEngine;
  /** A level stays selected even when its numbers have been edited. */
  quality?: Partial<Record<Engine, Quality>>;
  /** Active profile per engine. Stock options are converted to typed IPC fields. */
  args: Partial<Record<Engine, string>>;
  /** Park edits here when leaving a level, including incomplete input. */
  otherLevels?: Partial<Record<Engine, Partial<Record<Quality, string>>>>;
}

export const defaultEngines: EngineSettings = { sfm: 'colmap', trainer: 'brush', args: {} };
export const defaultEngineArgs: Record<OptionalEngine, string> = {
  flashsfm: '--max-features 8192 --max-matches 4096',
  'vggt-mu': '--image-size 256',
  instantgs: '--iterations 1000 --skip-lpips',
};

export function customEngines(settings?: EngineSettings): boolean {
  return !!settings && (settings.custom ?? (settings.sfm !== 'colmap' || settings.trainer !== 'brush'));
}

export function qualityEngine(settings: EngineSettings, trainingOnly = false) {
  if (!customEngines(settings)) return null;
  if (settings.trainer === 'brush') return 'brush';
  return !trainingOnly && settings.sfm === 'colmap' ? 'colmap' : null;
}

export function restoreEngineSettings(value: unknown): EngineSettings | undefined {
  if (!value || typeof value !== 'object') return;
  const { custom, sfm, trainer, args, quality, otherLevels } = value as EngineSettings;
  if (!sfmEngines.includes(sfm) || !trainingEngines.includes(trainer)) return;
  const restored: EngineSettings = { sfm, trainer, args: {} };
  if (typeof custom === 'boolean') restored.custom = custom;
  for (const engine of [...sfmEngines, ...trainingEngines]) {
    const preset = quality?.[engine];
    if (preset && engineLevels.includes(preset)) {
      restored.quality = { ...restored.quality, [engine]: preset };
    }
    if (typeof args?.[engine] === 'string') restored.args[engine] = args[engine];
    for (const level of engineLevels) {
      const saved = otherLevels?.[engine]?.[level];
      if (typeof saved !== 'string' || saved.length > 2048 || level === preset) continue;
      restored.otherLevels ??= {};
      (restored.otherLevels[engine] ??= {})[level] = saved;
    }
  }
  return restored;
}

export function engineArguments(settings: EngineSettings, id: OptionalEngine) {
  return settings.args[id] ?? defaultText(id, settings.quality?.[id] ?? 'balanced');
}

export function requiredComponents(settings: EngineSettings, trainingOnly = false) {
  const ids: OptionalEngine[] = [];
  if (!customEngines(settings)) return ids;
  if (!trainingOnly && settings.sfm !== 'colmap') ids.push(settings.sfm);
  if (settings.trainer !== 'brush') ids.push(settings.trainer);
  return ids;
}

export type Field = 'features' | 'matches' | 'image' | 'steps' | 'trainingEdge';
type NumericEngineFlag = '--max-features' | '--max-matches' | '--image-size' | '--max-image-size'
  | '--iterations' | '--steps' | '--max-resolution';
export interface Parameter {
  key: Field;
  option: NumericEngineFlag;
  values: readonly (number | 'source')[];
  min: number;
  max: number;
  step: number;
}

const profiles = [policy.brushProfiles.fast, policy.brushProfiles.balanced, policy.brushProfiles.highStandard];
const features = engineLevels.map(level => policy.qualities[level].automaticOptimizationOn.sfmMaxFeatures);

// One control vocabulary, with only the flags an engine actually accepts.
// Built-in limits and iteration counts come from the same policy as the host.
export const engineFields: Record<Engine, Parameter[]> = {
  colmap: [
    { key: 'features', option: '--max-features', values: features, min: 1, max: 65536, step: 1 },
    { key: 'image', option: '--max-image-size', values: profiles.map(p => p.sfmMaxImageSize), min: 1, max: 16384, step: 1 },
  ],
  flashsfm: [
    { key: 'features', option: '--max-features', values: [4096, 8192, 16384], min: 512, max: 65536, step: 4 },
    { key: 'matches', option: '--max-matches', values: [2048, 4096, 8192], min: 20, max: 65536, step: 4 },
  ],
  'vggt-mu': [
    { key: 'image', option: '--image-size', values: [192, 256, 384], min: 128, max: 512, step: 16 },
  ],
  brush: [
    { key: 'steps', option: '--steps', values: profiles.map(p => p.totalSteps), min: 1, max: 1000000, step: 1 },
    // High uses the registered images' true long edge, not the memory profile's working size.
    { key: 'trainingEdge', option: '--max-resolution', values: [profiles[0].maxResolution, profiles[1].maxResolution, 'source'], min: 1, max: 16384, step: 1 },
  ],
  instantgs: [
    { key: 'steps', option: '--iterations', values: [800, 1000, 3000], min: 751, max: 1000000, step: 1 },
  ],
};

const legacySwitches: Partial<Record<Engine, string[]>> = {
  flashsfm: ['--opt-pp'], instantgs: ['--skip-lpips', '--white-background'],
};

export function argumentLevel(id: OptionalEngine, text: string) {
  return engineLevels.find((_, index) => engineFields[id].every(({ option, values }) =>
    Number(argumentValue(text, option) ?? values[1]) === values[index]));
}

export function setArgumentLevel(id: OptionalEngine, text: string, level: Quality) {
  const index = engineLevels.indexOf(level);
  for (const { option, values } of engineFields[id]) text = setArgument(text, option, String(values[index]));
  return text;
}

export function argumentRange(field: Parameter, text: string) {
  if (field.key !== 'matches') return field;
  const points = Number(argumentValue(text, '--max-features'));
  return { ...field, max: points >= 512 && points <= 65536 && points % 4 === 0 ? points : 8192 };
}

/** Includes restored drafts from the old text editor. The host validates again on launch. */
export function argumentIssue(id: Engine, text: string) {
  if (text.length > 2048 || /[^\t\n\f\r\x20-\x7e]/.test(text)) return 'text';
  const fields = engineFields[id];
  const seen = new Set<string>();
  const tokens = text.trim().split(/\s+/).filter(Boolean);
  for (let index = 0; index < tokens.length; index++) {
    const [option, inline, extra] = tokens[index].split('=');
    // Duplicates and unsupported fields cannot be repaired by editing a single number.
    const field = fields.find(item => item.option === option);
    if ((!field && !legacySwitches[id]?.includes(option)) || seen.has(option)) return 'text';
    seen.add(option);
    if (field) {
      const range = argumentRange(field, text);
      const raw = inline ?? tokens[++index];
      const value = Number(raw);
      if (extra != null || !/^\d+$/.test(raw) || value < range.min || value > range.max || value % range.step) return option;
    } else if (inline != null) return 'text';
  }
  if (id === 'flashsfm' && Number(argumentValue(text, '--max-matches') ?? 4096)
    > Number(argumentValue(text, '--max-features') ?? 8192)) return '--max-matches';
  return null;
}

/** Support both saved forms, e.g. --iterations=1000 and --iterations 1000. */
export function argumentValue(text: string, option: string) {
  const tokens = text.trim().split(/\s+/);
  const index = tokens.findIndex(token => token === option || token.startsWith(option + '='));
  if (index < 0) return undefined;
  if (tokens[index].includes('=')) return tokens[index].slice(option.length + 1);
  const value = tokens[index + 1];
  return !value || value.startsWith('--') ? '' : value;
}

export function setArgument(text: string, option: string, value: string | boolean) {
  const tokens = text.trim().split(/\s+/).filter(Boolean);
  const index = tokens.findIndex(token => token === option || token.startsWith(option + '='));
  const hasValue = tokens[index] === option && tokens[index + 1] != null && !tokens[index + 1].startsWith('--');
  const replacement = value === false ? [] : typeof value === 'string' && value ? [option, value] : [option];
  tokens.splice(index < 0 ? tokens.length : index, index < 0 ? 0 : hasValue ? 2 : 1, ...replacement);
  return tokens.join(' ');
}

function defaultText(id: Engine, level: Quality) {
  if (id === 'colmap' || id === 'brush') return '';
  return setArgumentLevel(id, defaultEngineArgs[id], level);
}

export function profileFor(settings: EngineSettings, id: Engine, fallback: Quality) {
  const stock = id === 'colmap' || id === 'brush';
  const level = settings.quality?.[id] ?? (stock ? fallback : argumentLevel(id, engineArguments(settings, id)) ?? 'balanced');
  const text = settings.args[id] ?? defaultText(id, level);
  const value = (field: Parameter) => argumentValue(text, field.option)
    ?? String(field.values[engineLevels.indexOf(stock ? level : 'balanced')]);
  const issue = argumentIssue(id, text);
  const adjusted = !!issue || engineFields[id].some(field => {
    const expected = field.values[engineLevels.indexOf(level)];
    return expected === 'source' ? value(field) !== 'source' : Number(value(field)) !== expected;
  })
    || !!legacySwitches[id]?.some(flag => flag !== '--skip-lpips' && argumentValue(text, flag) !== undefined);
  return { level, text, value, issue, adjusted };
}

export function updateProfile(settings: EngineSettings, id: Engine, level: Quality, text = defaultText(id, level)) {
  return { ...settings, custom: true, quality: { ...settings.quality, [id]: level },
    args: { ...settings.args, [id]: text } };
}

export function selectLevel(settings: EngineSettings, id: Engine, fallback: Quality, next: Quality): EngineSettings {
  const current = profileFor(settings, id, fallback);
  if (current.level === next) return settings;
  const parked = { ...settings.otherLevels?.[id] };
  const nextText = parked[next];
  delete parked[next];
  if (current.adjusted) parked[current.level] = current.text;
  const result: EngineSettings = updateProfile(settings, id, next, nextText);
  if (id === 'colmap' || id === 'brush') {
    if (!result.args[id]) delete result.args[id];
  }
  if (Object.keys(parked).length || settings.otherLevels?.[id]) {
    result.otherLevels = { ...settings.otherLevels, [id]: parked };
  }
  return result;
}
