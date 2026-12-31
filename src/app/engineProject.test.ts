import { beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { confirm } from '@tauri-apps/plugin-dialog';
import type { ComponentCatalog, ComponentItem } from '../lib/optionalComponents';
import type { DesktopOperation, DesktopSnapshot, StepResult } from '../lib/desktopControl';
import type { MaterialInput } from '../types/inputs';
import type { ProjectTaskDetail } from '../types/pipeline';
import { createGenerationDraft, type TaskDraft } from './taskWorkspace';
import { draftIsRunnable, firstQueueInputIssue, queuedDraftIds } from './taskQueue';
import { preflightSnapshot } from './generationPreflight';
import { argumentIssue, argumentValue, defaultEngineArgs, defaultEngines, setArgument, type EngineSettings } from './engineSettings';
import { engineRunState } from './useEngineRun';
import { materialKey } from './engineMaterials';
import {
  absoluteInput, buildEngineRequest, componentBlock, continuationInputIssue, draftEngineRequest, engineInputIssue, engineOrigin,
  enginesReady, requiredCoreReady, startEngineProject,
} from './engineProject';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ confirm: vi.fn() }));

const settings: EngineSettings = { ...defaultEngines, sfm: 'flashsfm' };
const source: MaterialInput = {
  id: 'photos', source: { kind: 'imageFolder', path: 'D:/photos' }, identity: 'v1',
  projection: 'perspective', imageMatchingStrategy: 'exhaustive',
};
const draft = (item = source, count = 40): TaskDraft => {
  const data: TaskDraft = {
    ...createGenerationDraft(1), id: 'draft', engineSettings: settings,
    inputs: { mode: 'materials', items: [item] }, quality: 'high',
    inputPath: item.source.kind === 'images' ? item.source.paths[0] : item.source.path,
    inputType: item.source.kind === 'video' ? 'video' : 'images',
    inputAnalyses: { photos: {
      id: 'photos', identity: 'v1', plan: null, video: null,
      imageSequence: { imageCount: count, width: 100, height: 100, hasAlpha: false, requiresLargeSequenceConfirmation: false },
      projectionDetection: { confirmedErp: false, supportedErp: false, requiresChoice: false, reason: '', previewJpeg: [] },
    } },
    plan: { estimatedFrames: count, samplingFps: 8, retentionRatio: 1 },
  };
  if (item.source.kind === 'imageFolder') {
    data.engineMaterialCheck = { key: materialKey(data), frameCount: count, rgb8: true, rgb: true };
  }
  return data;
};
const catalogItem = {
  id: 'flashsfm', name: 'FlashSfM', installed: true, usable: true, available: true, online: false,
  compatibility: { state: 'supported', compatibleGpus: ['card-1'], reason: null, requirements: {} },
} as ComponentItem;
const catalog = { items: [catalogItem], root: 'D:/components', freeBytes: null } satisfies ComponentCatalog;
const device = { localDeviceId: 'card-1', colmapCompatible: true, colmapGpuIndex: 0 };

describe('engine argument editor', () => {
  it('uses the same flags in the text editor and the common controls', () => {
    const defaults = defaultEngineArgs.flashsfm;
    expect(defaults).toBe('--max-features 8192 --max-matches 4096');
    const custom = setArgument(defaults, '--opt-pp', true);
    expect(argumentValue(custom, '--opt-pp')).toBe('');
    expect(setArgument(custom, '--opt-pp', false)).toBe(defaults);
    expect(setArgument('--iterations=2000 --white-background', '--iterations', '1500'))
      .toBe('--iterations 1500 --white-background');
    expect(argumentValue('--image-size=320', '--image-size')).toBe('320');
    expect(argumentIssue('instantgs', '--iterations=751 --white-background')).toBeNull();
    expect(argumentIssue('flashsfm', '--max-features 512 --max-matches 20 --opt-pp')).toBeNull();
    expect(argumentIssue('vggt-mu', '--image-size 512')).toBeNull();
    expect(argumentIssue('instantgs', '--iterations 1000000 --skip-lpips')).toBeNull();
  });

  it.each([
    ['flashsfm', '--max-features 509'], ['flashsfm', '--max-features 512'], ['flashsfm', '--max-matches 21'],
    ['flashsfm', '--max-features=8192 --max-matches=8196'], ['flashsfm', '--opt-pp=false'],
    ['vggt-mu', '--image-size 250'], ['vggt-mu', '--image-size 528'], ['vggt-mu', '--image-size 128 --image-size 512'],
    ['instantgs', '--iterations 750'], ['instantgs', '--iterations 1000001'], ['instantgs', '--skip-lpips=false'],
    ['instantgs', '--output D:/files'], ['instantgs', '--iterations=900=1000'], ['instantgs', '--iterations'], ['instantgs', '=1'],
  ] as const)('rejects %s arguments %s before launch', (id, text) => {
    expect(argumentIssue(id, text)).toBeTruthy();
  });
});

describe('custom project input and request', () => {
  it('passes only explicit stock tuning and never replays SfM edits for a training-only continuation', () => {
    const tuned: EngineSettings = {
      ...defaultEngines, custom:true, quality:{ colmap:'fast', brush:'high' },
      args:{ colmap:'--max-image-size 1520 --max-features 7000', brush:'--steps 8500 --max-resolution 1300',
        flashsfm:'--max-features 512', instantgs:'--iterations 1000' },
    };
    const submit = buildEngineRequest(tuned, '/photos', 'test', 'balanced', 'card');
    expect(submit).toMatchObject({ sfm:'colmap',trainer:'brush', quality:'high',sfmQuality:'fast',
      brushTuning:{steps:8500,maxResolution:1300}, colmapTuning:{maxImageSize:1520,maxFeatures:7000} });
    expect(submit).not.toHaveProperty('sfmArgs');
    expect(submit).not.toHaveProperty('trainerArgs');
    const again = buildEngineRequest(tuned, '/photos', 'test', 'balanced', 'card',
      {projectId:'job',fromArtifact:'model',reconstructedBy:'colmap'});
    expect(again).toMatchObject({sfm:'colmap',brushTuning:submit.brushTuning});
    expect(again).not.toHaveProperty('colmapTuning');
    expect(again).not.toHaveProperty('sfmQuality');
    const defaults = buildEngineRequest({ ...tuned, args:{} }, '/photos', 'test', 'balanced', 'card');
    expect(defaults).not.toHaveProperty('brushTuning');
    expect(defaults).not.toHaveProperty('colmapTuning');
  });

  it('requires native absolute paths and never routes the default pair to the step command', () => {
    expect(['C:/input', 'C:\\foo\\input', '\\\\server\\share\\photos', '/home/input'].every(absoluteInput)).toBe(true);
    expect(['C:input', 'input', '../input', 'file:///home/input', null].some(absoluteInput)).toBe(false);
    expect(() => buildEngineRequest(defaultEngines, '/photos', 'test', 'fast', 'gpu')).toThrow();
    expect(() => buildEngineRequest(settings, '/photos', 'test', 'fast', 'gpu', { projectId: 'p', fromArtifact: '' })).toThrow();
    expect(preflightSnapshot(draft())).not.toEqual(preflightSnapshot({ ...draft(), engineSettings: defaultEngines }));
  });

  it('blocks unrepresentable input before generation and queue admission', () => {
    const sourceDraft = draft();
    const blocked = [
      draft({ ...source, source: { kind: 'images', paths: ['D:/photo.png'] } }),
      draft({ ...source, source: { kind: 'video', path: 'D:/lens.INSV' } }),
      draft({ ...source, projection: 'equirectangular' }),
      draft({ ...source, masks: { foreground: { kind: 'sourceAlpha' }, background: null } }),
      draft({ ...source, imageMatchingStrategy: 'sequential', confirmedImageOrder: true }),
      { ...sourceDraft, geometryAssistanceEnabled: true },
      { ...sourceDraft, kind: 'reshoot' as const },
      { ...sourceDraft, inputs: { mode: 'materials' as const, items: [source, { ...source, id: 'second' }] } },
      { ...sourceDraft, inputs: { mode: 'colmap' as const, input: { model: 'D:/sparse', images: 'D:/images' } } },
    ];
    for (const candidate of blocked) {
      expect(engineInputIssue(candidate)).toBeTruthy();
      expect(draftIsRunnable(candidate)).toBe(false);
      expect(firstQueueInputIssue([candidate])?.reason).toBe('engine');
      expect(() => draftEngineRequest(candidate, 'test', 'gpu', 'D:/root', {})).toThrow();
    }
    const alpha = draft();
    alpha.inputAnalyses!.photos.imageSequence!.hasAlpha = true;
    expect(engineInputIssue(alpha)).toBe('checking');
    alpha.engineMaterialCheck = { key: materialKey(alpha), issue: 'alpha' };
    expect(engineInputIssue(alpha)).toBe('alpha');
    alpha.engineMaterialCheck = { key: materialKey(alpha), frameCount: 5, rgb8: true };
    expect(engineInputIssue(alpha)).toBeNull();
    const ambiguous = draft();
    ambiguous.inputAnalyses!.photos.projectionDetection.requiresChoice = true;
    expect(engineInputIssue(ambiguous)).toBe('panorama');
    const wideVideo = draft({ ...source, source: { kind: 'video', path: 'D:/wide.mp4' } });
    wideVideo.inputAnalyses!.photos.video = { width: 1920, height: 960 } as NonNullable<TaskDraft['video']>;
    expect(engineInputIssue(wideVideo)).toBe('panorama');
    expect(engineInputIssue(draft(source, 2))).toBe('flashCount');
    expect(engineInputIssue({ ...draft(source, 33), engineSettings: { ...settings, sfm: 'vggt-mu' } })).toBe('vggtCount');
    expect(draftIsRunnable(draft(source, 121))).toBe(true);
    expect(draftIsRunnable({ ...draft(source, 121), engineSettings: defaultEngines })).toBe(false);
  });

  it('keeps matching only for COLMAP, quality only for built-in stages, and small-image consent explicit', () => {
    const photos = draft(source, 25);
    expect(draftEngineRequest(photos, 'test', 'gpu', 'D:/root', { 'draft:smallImages': 'accepted' })).toEqual({
      name: 'test', input: 'D:/photos', quality: 'high', projectsRoot: 'D:/root', gpu: 'gpu', acceptSmallImageWarning: true,
      sfm: 'flashsfm', sfmArgs: defaultEngineArgs.flashsfm, trainer: 'brush',
    });
    const training = { ...photos, engineSettings: { ...defaultEngines, trainer: 'instantgs' as const } };
    expect(draftEngineRequest(training, 'test', 'gpu', 'D:/root', {})).toEqual({
      name: 'test', input: 'D:/photos', quality: 'high', projectsRoot: 'D:/root', gpu: 'gpu',
      sfm: 'colmap', trainer: 'instantgs', trainerArgs: '--iterations 1000 --skip-lpips', matching: 'exhaustive',
    });
    const both = buildEngineRequest({ ...settings, trainer: 'instantgs' }, '/photos', 'job', 'fast', 'gpu');
    expect(both.quality).toBe('balanced');
    expect(both.sfmArgs).toBe(defaultEngineArgs.flashsfm);
    expect(both.trainerArgs).toBe(defaultEngineArgs.instantgs);
  });

  it('keeps mixed frame plans independent of training quality and invalidates stale measurements', () => {
    const left: MaterialInput = { ...source, source: { kind: 'video', path: 'D:/left.mov' }, frameRemovalFps: 2 };
    const right: MaterialInput = { ...source, id: 'right', source: { kind: 'video', path: 'D:/right.mp4' }, frameRemovalFps: 7 };
    const clips = draft(left);
    clips.inputs = { mode: 'materials', items: [left, right] };
    clips.engineSettings = { ...settings, quality: { brush: 'fast' } };
    clips.engineMaterialCheck = { key: materialKey(clips), frameCount: 30, rgb8: true };
    expect(draftEngineRequest(clips, 'pair', 'gpu', 'D:/root', {})).toMatchObject({
      input: 'D:/left.mov', additionalInputs: ['D:/right.mp4'], frameRemovalFps: [2, 7],
      samplingQuality: 'high', quality: 'fast',
    });
    clips.inputs = { mode: 'materials', items: [left, { ...right, frameRemovalFps: 8 }] };
    expect(engineInputIssue(clips)).toBe('checking');
    expect(() => draftEngineRequest(clips, 'pair', 'gpu', 'D:/root', {})).toThrow();
  });

  it('distinguishes grayscale from 16-bit RGB when choosing a trainer', () => {
    const photos = draft();
    photos.inputs = { mode: 'materials', items: [source, { ...source, id: 'other', source: { kind: 'imageFolder', path: 'D:/other' } }] };
    photos.engineSettings = { ...settings, trainer: 'instantgs', sfm: 'colmap' };
    photos.engineMaterialCheck = { key: materialKey(photos), frameCount: 30, rgb8: false, rgb: false };
    expect(engineInputIssue(photos)).toBe('rgbTraining');
    photos.engineMaterialCheck.rgb = true;
    expect(engineInputIssue(photos)).toBeNull();
  });

  it('submits the retained video rate and no image-only options', () => {
    const video = draft({ ...source, source: { kind: 'video', path: 'D:/clip.mov' }, frameRemovalFps: 26.5 });
    video.inputAnalyses!.photos.video = { fps: 30 } as NonNullable<TaskDraft['video']>;
    video.inputAnalyses!.photos.imageSequence = null;
    const request = draftEngineRequest(video, 'clip', 'gpu', 'D:/root', { 'draft:smallImages': 'accepted' });
    expect(request.frameSamplingFps).toBe(3.5);
    expect(request).not.toHaveProperty('matching');
    expect(request).not.toHaveProperty('acceptSmallImageWarning');
  });

  it('continues only an exact valid registered artifact and skips completed-stage arguments', () => {
    const receipt = { operationId: 'one', artifactId: 'registered', projectId: 'p', status: 'completed' as const, summary: 'flashsfm' };
    const result = { id: 'registered', operationId: 'one', status: 'candidate', stage: 'sfm' } as StepResult;
    const origin = engineOrigin(result, receipt)!;
    expect(origin).toEqual({ projectId: 'p', fromArtifact: 'registered', reconstructedBy: 'flashsfm' });
    expect(engineOrigin({ ...result, stage: 'map' }, receipt)).toEqual(origin);
    expect(engineOrigin({ ...result, stage: 'training' }, receipt)).toBeNull();
    expect(engineOrigin({ ...result, status: 'superseded' }, receipt)).toBeNull();
    expect(engineOrigin({ ...result, status: 'invalidated' }, receipt)).toBeNull();
    expect(engineOrigin({ ...result, operationId: 'other' }, receipt)).toBeNull();
    expect(engineOrigin({ ...result, id: 'foreign' }, receipt)).toBeNull();
    expect(buildEngineRequest(settings, '/original', 'job', 'fast', 'gpu', origin)).toEqual({
      projectId: 'p', fromArtifact: 'registered', input: '/original', name: 'job', quality: 'fast', gpu: 'gpu',
      sfm: 'flashsfm', trainer: 'brush',
    });
    const frames = engineOrigin({ ...result, stage: 'extract' }, receipt)!;
    expect(buildEngineRequest(settings, '/original', 'job', 'high', 'gpu', frames).sfmArgs).toBe(defaultEngineArgs.flashsfm);
    expect(enginesReady(settings, undefined, device, true)).toBe(true);
  });

  it('keeps original saved project constraints when resuming a registered step', () => {
    const detail = { project: { taskKind: 'steps' }, sourcePath: 'D:/photos', inputType: null } as ProjectTaskDetail;
    expect(continuationInputIssue(detail)).toBeNull();
    expect(continuationInputIssue({ ...detail, inputProjection: 'equirectangular' })).toBe('panorama');
    expect(continuationInputIssue({ ...detail, sourcePath: 'D:/clip.insv' })).toBe('insv');
    expect(continuationInputIssue({ ...detail, geometryAssistanceEffective: true })).toBe('geometry');
    expect(continuationInputIssue({ ...detail, sourceProjectId: 'reshoot' })).toBe('reshoot');
    const inputs = { request: { mode: 'materials' as const, items: [source] }, sources: [], importedReconstruction: false, unused: [] };
    expect(continuationInputIssue({ ...detail, inputs })).toBeNull();
    const second = { ...source, id:'more', source: { kind:'imageFolder' as const, path:'D:/photos2' } };
    expect(continuationInputIssue({ ...detail, inputs: { ...inputs, request: { mode: 'materials', items: [source, second] } } })).toBeNull();
    const masked: MaterialInput = { ...source, masks: { foreground: { kind: 'sourceAlpha' }, background: null } };
    expect(continuationInputIssue({ ...detail, inputs: { ...inputs, request: { mode: 'materials', items: [masked] } } })).toBe('mask');
  });
});

describe('component and desktop admission', () => {
  beforeEach(() => vi.resetAllMocks());

  it('checks hardware and local installation even when offline, and never skips a blocked queue entry', () => {
    expect(enginesReady(settings, catalog, device)).toBe(true);
    expect(enginesReady(settings, catalog, { ...device, localDeviceId: 'card-2' })).toBe(false);
    const vggt = { ...settings, sfm: 'vggt-mu' as const };
    const vggtCatalog = { ...catalog, items: [{ ...catalogItem, id: vggt.sfm }] };
    expect(enginesReady(vggt, vggtCatalog, device)).toBe(true);
    expect(enginesReady(vggt, vggtCatalog, { ...device, colmapCompatible: false })).toBe(false);
    expect(enginesReady(vggt, vggtCatalog, { ...device, colmapGpuIndex: null })).toBe(false);
    expect(enginesReady(vggt, undefined, { ...device, colmapGpuIndex: null }, true)).toBe(true);
    expect(componentBlock({ ...catalogItem, installed: false }, 'card-1')).toBe('parts.notAdded');
    expect(componentBlock({ ...catalogItem, usable: false }, 'card-1')).toBe('parts.needsDependencies');
    for (const state of ['unknown', 'unsupported'] as const) {
      expect(componentBlock({ ...catalogItem, compatibility: { ...catalogItem.compatibility, state } }, 'card-1')).toBeTruthy();
    }
    const blocked = draft();
    const queue = [{ ...draft(), id: 'active', running: true }, blocked, { ...draft(), id: 'next' }];
    const available = (item: TaskDraft) => item.id !== blocked.id;
    expect(firstQueueInputIssue(queue, available)).toEqual({ draft: blocked, reason: 'engine' });
    expect(queuedDraftIds(queue, 'active', true, true, available).size).toBe(0);
    const missing = [{ kind: 'colmap', canStart: false }] as Parameters<typeof requiredCoreReady>[1];
    expect(requiredCoreReady(settings, missing, true)).toBe(true);
    expect(requiredCoreReady({ ...settings, sfm: 'vggt-mu' }, missing, false)).toBe(false);
    expect(requiredCoreReady(defaultEngines, missing, false)).toBe(false);
  });

  it('checks the initiating control revision again after component confirmation', async () => {
    const request = buildEngineRequest(settings, '/input', 'Photos', 'fast', 'card-1');
    const limited = { ...catalogItem, compatibility: { ...catalogItem.compatibility, state: 'limited' } };
    vi.mocked(invoke).mockResolvedValue({ items: [limited] });
    vi.mocked(confirm).mockResolvedValueOnce(false);
    expect(await startEngineProject(request, 8, 'en', () => true)).toBeNull();
    vi.mocked(confirm).mockResolvedValueOnce(true);
    const current = vi.fn().mockReturnValueOnce(true).mockReturnValueOnce(false);
    expect(await startEngineProject(request, 8, 'en', current)).toBeNull();
    expect(confirm).toHaveBeenCalledTimes(2);
    expect(invoke).not.toHaveBeenCalledWith('start_engine_project', expect.anything());
    vi.mocked(invoke).mockResolvedValueOnce(catalog).mockResolvedValueOnce({ projectId: 'p', operationId: 'o' });
    await expect(startEngineProject(request, 8, 'en', () => true)).resolves.toEqual({ projectId: 'p', operationId: 'o' });
    expect(invoke).toHaveBeenLastCalledWith('start_engine_project', { controlRevision: 8, request });
  });

  it('waits through stage transitions and only advances on successful training in the same project', () => {
    const run = { projectId: 'p', operationId: 'first', revision: 8 };
    const extract = { ...run, source: 'gui', status: 'completed', startedAt: '2026-09-02', kind: 'extract' } as DesktopOperation;
    const sfm = { ...extract, operationId: 'second', kind: 'sfm', startedAt: '2026-09-03' };
    const train = { ...sfm, operationId: 'third', kind: 'training', startedAt: '2026-09-04' };
    const snapshot = { revision: 8, active: null, operations: [extract, sfm] } as DesktopSnapshot;
    expect(engineRunState(run, snapshot)).toBe('between');
    expect(engineRunState(run, { ...snapshot, active: 'second' })).toBe('running');
    const preparing = { ...sfm, projectId: null, status: 'preparing' as const };
    expect(engineRunState(run, { ...snapshot, active: 'second', operations: [extract, preparing] })).toBe('between');
    expect(engineRunState(run, { ...snapshot, active: 'second', operations: [extract, { ...preparing, projectId: 'q' }] })).toBe('stopped');
    expect(engineRunState(run, { ...snapshot, active: 'second', operations: [extract, { ...sfm, source: 'cli' }] })).toBe('stopped');
    expect(engineRunState(run, { ...snapshot, operations: [extract, { ...train, source: 'mcp' }] })).toBe('between');
    expect(engineRunState(run, { ...snapshot, active: 'another' })).toBe('stopped');
    expect(engineRunState(run, { ...snapshot, operations: [extract, { ...train, projectId: 'q' }] })).toBe('between');
    expect(engineRunState(run, { ...snapshot, operations: [extract, { ...train, startedAt: '2026-08-02' }] })).toBe('between');
    expect(engineRunState(run, { ...snapshot, operations: [sfm, train, extract] })).toBe('completed');
    expect(engineRunState(run, { ...snapshot, operations: [sfm, train, { ...extract, status: 'failed' }] })).toBe('stopped');
    expect(engineRunState(run, { ...snapshot, operations: [extract, { ...train, status: 'cancelled' }] })).toBe('stopped');
    expect(engineRunState(run, { ...snapshot, operations: [extract, { ...sfm, status: 'failed' }] })).toBe('stopped');
    expect(engineRunState(run, { ...snapshot, revision: 9 })).toBe('stopped');
    expect(engineRunState(run, { ...snapshot, agent: true })).toBe('stopped');
  });
});
