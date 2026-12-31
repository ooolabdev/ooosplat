// @vitest-environment jsdom

import { beforeEach, describe, expect, it } from "vitest";
import type { GenerationInputs, MaterialMasks } from '../types/inputs';
import {
  createGenerationDraft,
  draftGenerationPolicy,
  draftDisplayName,
  createReshootDraft,
  loadTaskWorkspace,
  loadStartupTaskWorkspace,
  nextGenerationOrdinal,
  saveTaskWorkspace,
  TASK_WORKSPACE_STORAGE_KEY,
} from "./taskWorkspace";

describe("task workspace persistence", () => {
  it('uses policy v3 for new and restored custom-sampling drafts without changing user choices', () => {
    const draft = { ...createGenerationDraft(1), frameSamplingRatio: .755, autoRetryEnabled: false };
    expect(draftGenerationPolicy(draft)).toEqual({version:3,frameSamplingRatio:.755,autoRetryEnabled:false,geometryAssistanceEnabled:false});
    saveTaskWorkspace([draft], {kind:'draft',id:draft.id}, 2);
    expect(draftGenerationPolicy(loadTaskWorkspace().drafts[0])).toEqual(draftGenerationPolicy(draft));
  });
  it('persists retry consent and manual base sampling independently of legacy optimization', () => {
    const draft = { ...createGenerationDraft(1, false), autoRetryEnabled: false, frameSamplingRatio: .755 };
    saveTaskWorkspace([draft], {kind:'draft',id:draft.id}, 2);
    expect(loadTaskWorkspace().drafts[0]).toMatchObject({autoRetryEnabled:false,frameSamplingRatio:.755,plannerEnabled:false});
    const stored = JSON.parse(localStorage.getItem(TASK_WORKSPACE_STORAGE_KEY)!);
    delete stored.drafts[0].autoRetryEnabled; delete stored.drafts[0].frameSamplingRatio;
    localStorage.setItem(TASK_WORKSPACE_STORAGE_KEY,JSON.stringify(stored));
    expect(loadTaskWorkspace().drafts[0]).toMatchObject({autoRetryEnabled:true,frameSamplingRatio:null});
  });
  beforeEach(() => localStorage.clear());

  it('keeps each engine recipe per generation draft, even when its current engines are the defaults', () => {
    const a = { ...createGenerationDraft(1), engineSettings: {
      sfm: 'colmap' as const, trainer: 'brush' as const,
      quality: { colmap: 'fast' as const, brush: 'high' as const },
      args: { flashsfm: '--opt-pp', 'vggt-mu': '--image-size 320', instantgs: '--iterations 1200' },
    } };
    const b = { ...createGenerationDraft(2), engineSettings: {
      sfm: 'vggt-mu' as const, trainer: 'instantgs' as const, args: { 'vggt-mu': '--image-size 128' },
    } };
    const reshoot = { ...createReshootDraft(3, 'original', 'Original', 'high'), engineSettings: b.engineSettings };
    saveTaskWorkspace([a, b, reshoot], { kind: 'draft', id: b.id }, 4);
    const restored = loadTaskWorkspace();
    expect(restored.drafts.map(draft => draft.engineSettings)).toEqual([a.engineSettings, b.engineSettings, undefined]);
    expect(restored.selected.id).toEqual(b.id);
    const saved = JSON.parse(localStorage.getItem(TASK_WORKSPACE_STORAGE_KEY)!);
    saved.drafts[0].engineSettings.args.extra = '--unexpected';
    saved.drafts[1].engineSettings.sfm = 'bad-id';
    localStorage.setItem(TASK_WORKSPACE_STORAGE_KEY, JSON.stringify(saved));
    expect(loadTaskWorkspace().drafts.map(draft => draft.engineSettings)).toEqual([a.engineSettings, undefined, undefined]);
  });

  it.each(['materials', 'colmap'] as const)('drops legacy mask menu history but preserves current %s bindings on restoration and save', mode => {
    const masks: MaterialMasks = { background: { kind: 'external', source: { kind: 'imageFolder', path: 'E:/masks/current' }, identity: 'frozen' }, foreground: null };
    const inputs: GenerationInputs = mode === 'materials'
      ? { mode, items: [{ id: 'photos', source: { kind: 'imageFolder', path: 'E:/photos' }, projection: 'perspective', imageMatchingStrategy: 'exhaustive', masks }] }
      : { mode, input: { model: 'E:/sparse', images: 'E:/photos', identity: 'model-v1', masks } };
    const draft = { ...createGenerationDraft(1), inputType: 'images' as const, inputPath: 'E:/photos', inputs };
    saveTaskWorkspace([draft], { kind: 'draft', id: draft.id }, 2);
    const previous = JSON.parse(localStorage.getItem(TASK_WORKSPACE_STORAGE_KEY)!);
    previous.drafts[0].maskSources = { [mode === 'materials' ? 'photos' : 'colmap']: [masks.background, { kind: 'external', source: { kind: 'imageFolder', path: 'E:/masks/removed' }, identity: 'old' }] };
    localStorage.setItem(TASK_WORKSPACE_STORAGE_KEY, JSON.stringify(previous));
    const restored = loadTaskWorkspace();
    expect(restored.drafts[0].inputs).toEqual(inputs);
    expect(restored.drafts[0]).not.toHaveProperty('maskSources');
    expect(restored.drafts[0].needsValidation).toBe(true);
    saveTaskWorkspace(restored.drafts, restored.selected, restored.nextOrdinal);
    const raw = localStorage.getItem(TASK_WORKSPACE_STORAGE_KEY)!;
    expect(raw).not.toContain('"maskSources"');
    expect(raw).not.toContain('E:/masks/removed');
    expect(loadTaskWorkspace().drafts[0].inputs).toEqual(inputs);
  });

  it('persists concrete device choices independently across generation and reshoot drafts', () => {
    const first = { ...createGenerationDraft(1), gpuSelection: { localDeviceId:'gpu-0', deviceKind:'discreteGpu' as const, selectionConfidence:'uniqueModel' as const } };
    const second = { ...createReshootDraft(2,'source','Source','fast'), gpuSelection: { ...first.gpuSelection, localDeviceId:'gpu-1' } };
    saveTaskWorkspace([first,second], {kind:'draft',id:first.id}, 3);
    expect(loadTaskWorkspace().drafts.map(d=>d.gpuSelection)).toEqual([first.gpuSelection,second.gpuSelection]);
  });

  it('defaults new generation and reshoot drafts off but restores explicit choices independently of quality and retry', () => {
    const generation = createGenerationDraft(1);
    const reshoot = createReshootDraft(2, 'source', 'Source', 'balanced');
    expect(draftGenerationPolicy(generation).geometryAssistanceEnabled).toBe(false);
    expect(draftGenerationPolicy(reshoot).geometryAssistanceEnabled).toBe(false);
    const off = { ...generation, geometryAssistanceEnabled: false, autoRetryEnabled: false, quality: 'high' as const };
    const on = { ...reshoot, geometryAssistanceEnabled: true };
    const linkedOn = { ...createGenerationDraft(3), linkedProjectId: 'saved-on', geometryAssistanceEnabled: true };
    const linkedOff = { ...createGenerationDraft(4), linkedProjectId: 'saved-off', geometryAssistanceEnabled: false };
    const drafts = [off, on, linkedOn, linkedOff];
    saveTaskWorkspace(drafts, { kind: 'draft', id: off.id }, 5);
    const restored = loadStartupTaskWorkspace().drafts;
    expect(restored.map(draft => draft.geometryAssistanceEnabled)).toEqual([false, true, true, false]);
    expect(draftGenerationPolicy(restored[0])).toEqual(draftGenerationPolicy(off));
    expect(draftGenerationPolicy(restored[1])).toEqual(draftGenerationPolicy(on));
  });

  it('defaults only unsubmitted legacy drafts with no saved geometry choice to off', () => {
    const drafts = [
      createGenerationDraft(1),
      createReshootDraft(2, 'source', 'Source', 'balanced'),
      { ...createGenerationDraft(3), linkedProjectId: 'old-project' },
      { ...createReshootDraft(4, 'source', 'Source', 'fast'), running: true },
    ].map(draft => ({ ...draft, geometryAssistanceEnabled: undefined }));
    saveTaskWorkspace(drafts, { kind: 'draft', id: drafts[0].id }, 5);
    const restored = loadStartupTaskWorkspace().drafts;
    expect(restored.map(draft => draft.geometryAssistanceEnabled)).toEqual([false, false, undefined, undefined]);
  });

  it("hides display ordinals without changing draft identities or recovery order", () => {
    const drafts = [createGenerationDraft(1), createGenerationDraft(2)];
    expect(drafts.map(draft => draftDisplayName(draft, '新任务', '补拍'))).toEqual(['新任务', '新任务']);
    expect(draftDisplayName(drafts[0], 'New Task', 'Reshoot')).toBe('New Task');
    expect(draftDisplayName({ ...drafts[0], inputPath: 'E:/media/clip.mp4' }, '新任务', '补拍')).toBe('clip.mp4');
    saveTaskWorkspace(drafts, { kind: 'draft', id: drafts[1].id }, 3);
    const restored = loadTaskWorkspace();
    expect(restored.drafts.map(d => [d.id, d.ordinal])).toEqual(drafts.map(d => [d.id, d.ordinal]));
    expect(restored.selected).toEqual({ kind: 'draft', id: drafts[1].id });
    expect(loadStartupTaskWorkspace().selected).toEqual({ kind: 'draft', id: drafts[0].id });
  });

  it.each(['project', 'task'] as const)('opens the first draft instead of the last %s on application restart', kind => {
    const drafts = [createGenerationDraft(1), createGenerationDraft(2)];
    saveTaskWorkspace(drafts, { kind, id: 'historical-id' }, 3);
    expect(loadStartupTaskWorkspace().selected).toEqual({ kind: 'draft', id: drafts[0].id });
  });

  it("creates a standby generation draft by default", () => {
    const workspace = loadTaskWorkspace();
    expect(workspace.drafts).toHaveLength(1);
    expect(workspace.drafts[0]).toMatchObject({ kind: "generation", running: false, generationPolicyVersion: 9, geometryAssistanceEnabled: false });
    expect(workspace.drafts[0].id).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i);
  });

  it('preserves saved v6, v7 and v8 policies and the current v9 policy on restart', () => {
    const inputs = { mode: 'materials' as const, items: [{
      id: 'clip', source: { kind: 'video' as const, path: 'C:/clip.mp4' },
      projection: 'perspective' as const, imageMatchingStrategy: 'sequential' as const,
      frameRemovalFps: 0,
    }] };
    const previous = { ...createGenerationDraft(1), inputs, generationPolicyVersion: 6 as const, linkedProjectId: 'saved-v6' };
    const savedV7 = { ...createGenerationDraft(2), inputs, generationPolicyVersion: 7 as const, linkedProjectId: 'saved-v7' };
    const savedV8 = { ...createGenerationDraft(3), inputs, generationPolicyVersion: 8 as const, linkedProjectId: 'saved-v8' };
    const current = { ...createGenerationDraft(4), inputs, linkedProjectId: 'saved-v9' };
    saveTaskWorkspace([previous, savedV7, savedV8, current], { kind: 'draft', id: current.id }, 5);
    const restored = loadTaskWorkspace().drafts;
    expect(restored.find(draft => draft.id === previous.id)).toMatchObject({ generationPolicyVersion: 6, inputs });
    expect(restored.find(draft => draft.id === savedV7.id)).toMatchObject({ generationPolicyVersion: 7, inputs });
    expect(restored.find(draft => draft.id === savedV8.id)).toMatchObject({ generationPolicyVersion: 8, inputs });
    expect(restored.find(draft => draft.id === current.id)).toMatchObject({ generationPolicyVersion: 9, inputs });
    expect(draftGenerationPolicy(restored.find(draft => draft.id === current.id)!)).toMatchObject({ version: 9 });
  });

  it("persists source choices but discards stale analysis", () => {
    const draft = { ...createGenerationDraft(1, false), inputPath: "C:/capture.mov", video: { duration: 1 } as never, error: "old error", errorAt: 123 };
    saveTaskWorkspace([draft], { kind: "draft", id: draft.id }, 2);
    const restored = loadTaskWorkspace().drafts[0];
    expect(restored.inputPath).toBe("C:/capture.mov");
    expect(restored.video).toBeNull();
    expect(restored.needsValidation).toBe(true);
    expect(restored.plannerEnabled).toBe(false);
    expect(restored.plannerDefaultPending).toBe(false);
    expect(restored).toMatchObject({ error: null, errorAt: null });
  });

  it('upgrades only unsubmitted v5 drafts to the corrected v6 frame planner', () => {
    const input = { mode: 'materials' as const, items: [{
      id: 'clip', source: { kind: 'video' as const, path: 'C:/clip.mp4' },
      projection: 'perspective' as const, imageMatchingStrategy: 'sequential' as const,
      frameRemovalFps: 7,
    }] };
    const standby = { ...createGenerationDraft(1), inputs: input, generationPolicyVersion: 5 as const };
    const submitted = { ...createGenerationDraft(2), inputs: input, generationPolicyVersion: 5 as const, linkedProjectId: 'project-2' };
    saveTaskWorkspace([standby, submitted], { kind: 'draft', id: standby.id }, 3);

    const restored = loadTaskWorkspace().drafts;
    expect(restored.find(draft => draft.id === standby.id)).toMatchObject({
      generationPolicyVersion: 6,
      inputs: { mode: 'materials', items: [expect.objectContaining({ frameRemovalFps: 7 })] },
    });
    expect(restored.find(draft => draft.id === submitted.id)?.generationPolicyVersion).toBe(5);
  });
  it("persists the confirmed projection but not detection or preview data", () => {
    const draft = { ...createGenerationDraft(1), videoProjection: "equirectangular" as const, inputPath: "capture.mp4", projectionDetection: { confirmedErp: false, requiresChoice: true, supportedErp: true, reason: "ERP", previewJpeg: [1,2,3] } };
    saveTaskWorkspace([draft], { kind: "draft", id: draft.id }, 2);
    const restored = loadTaskWorkspace().drafts[0];
    expect(restored.videoProjection).toBe("equirectangular");
    expect(restored.projectionDetection).toBeNull();
    expect(restored.needsValidation).toBe(true);
  });

  it("marks legacy drafts for one-time planner default hydration", () => {
    localStorage.setItem(TASK_WORKSPACE_STORAGE_KEY, JSON.stringify({
      schemaVersion: 1,
      nextOrdinal: 2,
      selected: { kind: "draft", id: "legacy" },
      drafts: [{ id: "legacy", ordinal: 1, kind: "generation", inputType: "video", inputPath: null, quality: "balanced", sourceProjectId: null, sourceProjectName: null, linkedProjectId: null, running: false }],
    }));
    expect(loadTaskWorkspace().drafts[0].plannerDefaultPending).toBe(true);
  });

  it("recovers from damaged storage", () => {
    localStorage.setItem(TASK_WORKSPACE_STORAGE_KEY, "{");
    expect(loadTaskWorkspace().drafts).toHaveLength(1);
  });

  it("falls back to an existing draft when the saved selection is stale", () => {
    const draft = createGenerationDraft(1);
    saveTaskWorkspace([draft], { kind: "draft", id: "00000000-0000-4000-8000-000000000000" }, 2);
    expect(loadTaskWorkspace().selected).toEqual({ kind: "draft", id: draft.id });
  });

  it("numbers generation drafts from the largest visible generation ordinal", () => {
    expect(nextGenerationOrdinal([])).toBe(1);
    expect(nextGenerationOrdinal([createGenerationDraft(1), createGenerationDraft(3)])).toBe(4);
  });

  it("reuses the highest generation ordinal after that draft is deleted", () => {
    const remaining = [createGenerationDraft(1), createGenerationDraft(2)];
    expect(nextGenerationOrdinal(remaining)).toBe(3);
  });

  it("does not let reshoot drafts consume generation ordinals", () => {
    const drafts = [
      createGenerationDraft(1),
      createReshootDraft(99, "source-project", "Source project", "balanced"),
    ];
    expect(nextGenerationOrdinal(drafts)).toBe(2);
  });

  it("restores an old workspace without using its historical counter for a new standby task", () => {
    const running = { ...createGenerationDraft(1), running: true };
    const reshoot = createReshootDraft(99, "source-project", "Source project", "balanced");
    saveTaskWorkspace([running, reshoot], { kind: "draft", id: running.id }, 100);

    const restored = loadTaskWorkspace();
    expect(restored.drafts.find((draft) => draft.kind === "generation" && !draft.running)?.ordinal).toBe(2);
    expect(restored.nextOrdinal).toBe(100);
  });

  it("keeps at most one stale running marker and resets transient input checks", () => {
    const first = { ...createGenerationDraft(1), running: true, inputChecking: true };
    const second = { ...createGenerationDraft(2), running: true, inputChecking: true };
    saveTaskWorkspace([first, second], { kind: "draft", id: first.id }, 3);

    const restored = loadTaskWorkspace().drafts;
    expect(restored.filter((draft) => draft.running)).toHaveLength(1);
    expect(restored.every((draft) => !draft.inputChecking)).toBe(true);
  });
});
