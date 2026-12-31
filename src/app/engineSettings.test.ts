// @vitest-environment jsdom
import { afterEach, describe, expect, it } from 'vitest';
import {
  argumentIssue, argumentLevel, customEngines, defaultEngineArgs, defaultEngines, engineLevels,
  engineArguments, profileFor, qualityEngine, requiredComponents, restoreEngineSettings, selectLevel,
  setArgumentLevel, updateProfile, type EngineSettings,
} from './engineSettings';
import { createGenerationDraft, loadTaskWorkspace, saveTaskWorkspace, TASK_WORKSPACE_STORAGE_KEY } from './taskWorkspace';

describe('custom generation quality', () => {
  afterEach(() => localStorage.removeItem(TASK_WORKSPACE_STORAGE_KEY));

  it('infers the mode only for older drafts and ignores malformed saved fields', () => {
    expect(customEngines()).toBe(false);
    expect(customEngines(defaultEngines)).toBe(false);
    expect(qualityEngine(defaultEngines)).toBeNull();
    const old = { ...defaultEngines, sfm: 'flashsfm', args: { flashsfm: '--opt-pp' } };
    const restored = restoreEngineSettings({ ...old, custom: 'false', quality: { colmap: 'other' } });
    expect(restored).toStrictEqual(old);
    expect(customEngines(restored)).toBe(true);
    expect(customEngines(restoreEngineSettings({ ...defaultEngines, trainer: 'instantgs' }))).toBe(true);
    expect(restoreEngineSettings({ ...old, trainer: 'unknown' })).toBeUndefined();
  });

  it('round-trips custom built-ins and inactive optional engines without requiring inactive components', () => {
    const active: EngineSettings = { ...defaultEngines, custom: true, quality: { colmap: 'fast', brush: 'high' } };
    const saved: EngineSettings = {
      ...active, custom: false, sfm: 'vggt-mu', trainer: 'instantgs',
      args: { 'vggt-mu': '--image-size=320', instantgs: '--iterations 2350 --white-background' },
    };
    const drafts = [active, saved].map((engineSettings, i) => ({ ...createGenerationDraft(i + 1), engineSettings }));
    saveTaskWorkspace(drafts, { kind: 'draft', id: drafts[0].id }, 3);
    const [builtIns, preset] = loadTaskWorkspace().drafts.map(draft => draft.engineSettings!);
    expect([builtIns, preset]).toStrictEqual([active, saved]);
    expect(customEngines(builtIns)).toBe(true);
    expect(qualityEngine(builtIns)).toBe('brush');
    expect(qualityEngine(builtIns, true)).toBe('brush');
    expect(customEngines(preset)).toBe(false);
    expect(qualityEngine(preset)).toBeNull();
    expect(requiredComponents(preset)).toEqual([]);
    const resumed = { ...preset, custom: true };
    expect(requiredComponents(resumed)).toEqual(['vggt-mu', 'instantgs']);
    expect(requiredComponents(resumed, true)).toEqual(['instantgs']);
    expect(qualityEngine(resumed)).toBeNull();
    const mixed = { ...resumed, sfm: 'colmap' as const };
    expect(qualityEngine(mixed)).toBe('colmap');
    expect(qualityEngine(mixed, true)).toBeNull();
    expect(qualityEngine({ ...resumed, trainer: 'brush' })).toBe('brush');
  });
});

describe('three levels and precise values', () => {
  it('restores edits by engine and level without leaking invalid input to a different level', () => {
    let draft = updateProfile(defaultEngines, 'colmap', 'fast', '--max-features 4200');
    draft = updateProfile(draft, 'brush', 'balanced', '--steps 10400 --max-resolution 1950');
    draft = updateProfile(draft, 'instantgs', 'high', '--iterations 750 --skip-lpips');
    const fast = selectLevel(draft, 'colmap', 'fast', 'high');
    const high = selectLevel(fast, 'instantgs', 'fast', 'balanced');
    expect(profileFor(high, 'colmap', 'fast')).toMatchObject({ level: 'high', adjusted: false, text: '' });
    expect(profileFor(high, 'instantgs', 'fast')).toMatchObject({ level: 'balanced', adjusted: false, issue: null });
    const saved = restoreEngineSettings(JSON.parse(JSON.stringify(high)))!;
    const working = selectLevel(saved, 'instantgs', 'balanced', 'high');
    expect(profileFor(working, 'instantgs', 'balanced')).toMatchObject({ issue:'--iterations', adjusted:true });
    const reset = updateProfile(working, 'instantgs', 'high');
    expect(engineArguments(reset, 'instantgs')).toContain('--iterations 3000');
    expect(selectLevel(reset, 'colmap', 'balanced', 'fast').args.colmap).toBe('--max-features 4200');
    expect(reset.args.brush).toBe('--steps 10400 --max-resolution 1950');
    expect(defaultEngines.args).toEqual({});
  });

  it('uses the selected optional level in both the panel and the request after restoring a partial draft', () => {
    const draft = restoreEngineSettings({ sfm:'vggt-mu', trainer:'instantgs',
      quality:{ 'vggt-mu':'high', instantgs:'fast' } })!;
    expect(engineArguments(draft, 'vggt-mu')).toBe('--image-size 384');
    expect(engineArguments(draft, 'instantgs')).toBe('--iterations 800 --skip-lpips');
    expect(profileFor(draft, 'instantgs', 'balanced').text).toBe(engineArguments(draft, 'instantgs'));
  });
  it.each([
    ['flashsfm', '--opt-pp', ['--max-features 4096 --max-matches 2048', '--max-features 8192 --max-matches 4096', '--max-features 16384 --max-matches 8192']],
    ['vggt-mu', '', ['--image-size 192', '--image-size 256', '--image-size 384']],
    ['instantgs', '--skip-lpips --white-background', ['--iterations 800', '--iterations 1000', '--iterations 3000']],
  ] as const)('maps %s both ways, respecting omitted defaults and switches', (id, switches, values) => {
    expect(argumentLevel(id, switches)).toBe('balanced');
    expect(argumentLevel(id, defaultEngineArgs[id])).toBe('balanced');
    let text: string = switches;
    engineLevels.forEach((level, index) => {
      text = setArgumentLevel(id, text, level);
      expect(text).toBe([switches, values[index]].filter(Boolean).join(' '));
      expect(argumentLevel(id, text)).toBe(level);
      expect(argumentIssue(id, text)).toBeNull();
    });
  });

  it('requires an exact match for each numeric field, including legacy inline values', () => {
    expect(argumentLevel('flashsfm', '--max-features=4096 --max-matches=4096')).toBeUndefined();
    expect(argumentLevel('vggt-mu', '--image-size=320')).toBeUndefined();
    expect(argumentLevel('instantgs', '--iterations=1001')).toBeUndefined();
    expect(argumentLevel('flashsfm', '--max-matches=2048 --max-features=4096')).toBe('fast');
  });
});
