import { invoke } from '@tauri-apps/api/core';
import { confirm } from '@tauri-apps/plugin-dialog';
import { translate, type Locale, type TranslationKey } from '../i18n';
import { componentCatalog, componentMessage, hardwareAllows, type ComponentCatalog, type ComponentItem } from '../lib/optionalComponents';
import type { StepResult } from '../lib/desktopControl';
import type { ExecutionRecord } from './executionHistory';
import type { EngineStatus, GpuDeviceOption, ImageMatchingStrategy, ProjectTaskDetail, Quality, VideoInfo } from '../types/pipeline';
import type { TaskDraft } from './taskWorkspace';
import { resolvedProjection, type PreflightAnswers } from './generationPreflight';
import {
  argumentIssue, argumentValue, customEngines, engineArguments, engineNames, qualityEngine, requiredComponents, sfmEngines,
  type EngineSettings, type OptionalEngine, type SfmEngine,
} from './engineSettings';

export type EngineReceipt = { projectId: string; operationId: string };
export interface EngineOrigin {
  projectId: string;
  fromArtifact: string;
  /** An existing reconstruction only needs the training engine. */
  reconstructedBy?: SfmEngine;
}
export interface EngineRequest extends Pick<EngineSettings, 'sfm' | 'trainer'> {
  name: string;
  input: string;
  quality: Quality;
  sfmQuality?: Quality;
  sfmArgs?: string;
  trainerArgs?: string;
  colmapTuning?: { maxFeatures?: number; maxImageSize?: number };
  brushTuning?: { steps?: number; maxResolution?: number };
  gpu: string;
  projectsRoot?: string;
  matching?: ImageMatchingStrategy;
  acceptSmallImageWarning?: boolean;
  frameSamplingFps?: number;
  projectId?: string;
  fromArtifact?: string;
  expectedArtifactId?: string;
}

export interface OriginalTrainingRequest {
  original: true;
  projectId: string;
  expectedArtifactId: string | null;
  trainer: EngineSettings['trainer'];
  trainerArgs?: string;
  brushTuning?: EngineRequest['brushTuning'];
  quality: Quality;
  gpu: string;
}

export type GenerationRequest = EngineRequest | OriginalTrainingRequest;

export const absoluteInput = (path?: string | null): path is string =>
  !!path && /^(?:[a-z]:[\\/]|\\\\[^\\]+\\|\/)/i.test(path) && !path.includes('\0');

export function engineOrigin(result: StepResult, record: Pick<ExecutionRecord, 'operationId' | 'projectId' | 'artifactId' | 'status' | 'summary' | 'engine'>): EngineOrigin | null {
  if (!record.projectId || !record.operationId || record.status !== 'completed'
    || result.operationId !== record.operationId || result.id !== record.artifactId || !result.id
    || !['candidate', 'adopted'].includes(result.status)) return null;
  const origin = { projectId: record.projectId, fromArtifact: result.id };
  if (result.stage === 'extract') return origin;
  if (!['sfm', 'map'].includes(result.stage)) return null;
  const engine = (record.engine || record.summary).toLowerCase();
  const reconstructedBy = sfmEngines.find(id => id === engine) ?? 'colmap';
  return { ...origin, reconstructedBy };
}

export function engineCountIssue(sfm: SfmEngine, count?: number | null) {
  if (count != null) {
    if (sfm === 'flashsfm' && count < 3) return 'flashCount';
    if (count < 2) return 'minCount';
    if (sfm === 'vggt-mu' && count > 32) return 'vggtCount';
  }
  return null;
}

const panoramicVideo = (video?: VideoInfo | null) => !!video && video.height > 0 && video.width === 2 * video.height;

export function continuationInputIssue(detail: ProjectTaskDetail) {
  if (detail.sourceProjectId || detail.reshootRecipe || detail.project.taskKind === 'reshoot') return 'reshoot';
  if (detail.geometryAssistanceEffective || detail.generationPolicy?.geometryAssistanceEnabled) return 'geometry';
  const saved = detail.inputs;
  if (saved?.importedReconstruction || saved?.request.mode === 'colmap') return 'colmap';
  if (saved && (saved.request.items.length !== 1 || saved.sources.length > 1)) return 'multiple';
  const item = saved?.request.items[0];
  const source = saved?.sources[0];
  if (item?.source.kind === 'images') return 'looseImages';
  if (!absoluteInput(detail.sourcePath)) return 'path';
  if (/\.insv$/i.test(detail.sourcePath)) return 'insv';
  if ([detail.inputProjection, detail.videoProjection, item?.projection, source?.projection].includes('equirectangular')
    || panoramicVideo(source?.video ?? detail.video)) return 'panorama';
  if (item?.masks?.foreground || item?.masks?.background) return 'mask';
  if (detail.imageSequence?.hasAlpha || detail.video?.hasAlpha || source?.video?.hasAlpha || source?.imageSequence?.hasAlpha) return 'alpha';
  return null;
}

export function engineInputIssue(draft: TaskDraft) {
  const settings = draft.engineSettings;
  if (!settings || !customEngines(settings)) return null;
  if (draft.kind !== 'generation' || draft.sourceProjectId) return 'reshoot';
  if (draft.geometryAssistanceEnabled) return 'geometry';
  if (draft.inputs?.mode === 'colmap' || draft.colmapDiscovery) return 'colmap';
  const items = draft.inputs?.items;
  if (items && items.length > 1) return 'multiple';
  const item = items?.[0];
  if (item?.source.kind === 'images') return 'looseImages';
  const path = item?.source.path ?? draft.inputPath;
  if (!path) return null;
  if (!absoluteInput(path) || path !== draft.inputPath) return 'path';
  const analysis = item ? draft.inputAnalyses?.[item.id] : undefined;
  const detection = analysis?.projectionDetection ?? draft.projectionDetection;
  if (/\.insv$/i.test(path) || detection?.insvModel) return 'insv';
  if (detection?.confirmedErp || detection?.unsupported || detection?.requiresChoice || panoramicVideo(analysis?.video ?? draft.video)
    || (item?.projection ?? resolvedProjection(draft)) === 'equirectangular') return 'panorama';
  if (item?.masks?.background || item?.masks?.foreground || analysis?.masks?.background || analysis?.masks?.foreground) return 'mask';
  if (analysis?.imageSequence?.hasAlpha || analysis?.video?.hasAlpha || draft.video?.hasAlpha || draft.imageSequence?.hasAlpha) return 'alpha';
  if (settings.sfm !== 'colmap' && item?.source.kind === 'imageFolder' && item.imageMatchingStrategy === 'sequential') return 'matching';
  return engineCountIssue(settings.sfm, analysis?.imageSequence?.imageCount ?? draft.imageSequence?.imageCount
    ?? analysis?.plan?.estimatedFrames ?? draft.plan?.estimatedFrames);
}

export function customRecipeIssue(settings: EngineSettings, trainingOnly = false) {
  if (!customEngines(settings)) return false;
  const active = trainingOnly ? [settings.trainer] : [settings.sfm, settings.trainer];
  return active.some(id => !!argumentIssue(id, settings.args[id] ?? ''));
}

function numericOverride(text: string, flag: string) {
  const raw = argumentValue(text, flag);
  return raw == null ? undefined : Number(raw);
}

/** Only explicitly edited stock limits enter the request. Leaving a field
 * untouched lets the host resolve its normal hardware- and input-aware policy. */
function reconstructionOptions(settings: EngineSettings): Pick<EngineRequest, 'sfmArgs' | 'colmapTuning'> {
  if (settings.sfm !== 'colmap') return { sfmArgs: engineArguments(settings, settings.sfm).trim() };
  const text = settings.args.colmap;
  return !text ? {} : { colmapTuning: {
    maxFeatures: numericOverride(text, '--max-features'),
    maxImageSize: numericOverride(text, '--max-image-size'),
  } };
}

export function trainingOptions(settings: EngineSettings): Pick<EngineRequest, 'trainerArgs' | 'brushTuning'> {
  if (settings.trainer !== 'brush') return { trainerArgs: engineArguments(settings, settings.trainer).trim() };
  const text = settings.args.brush;
  return !text ? {} : { brushTuning: {
    steps: numericOverride(text, '--steps'),
    maxResolution: numericOverride(text, '--max-resolution'),
  } };
}

export type EngineDevice = Pick<GpuDeviceOption, 'localDeviceId' | 'colmapCompatible' | 'colmapGpuIndex'>;

export function hardwareBlock(item: ComponentItem | undefined, device?: EngineDevice | string): TranslationKey | null {
  if (!item) return 'parts.unreleased';
  if (!hardwareAllows(item)) return componentMessage(item.compatibility?.reason,
    item.compatibility?.state === 'unsupported' ? 'parts.unsupported' : 'parts.unknown');
  const gpu = typeof device === 'string' ? device : device?.localDeviceId;
  if (!gpu) return 'parts.gpuRequired';
  if (item.id === 'vggt-mu' && typeof device === 'object' && (!device.colmapCompatible || device.colmapGpuIndex == null)) return 'parts.gpuUnavailable';
  if (!item.compatibility.compatibleGpus?.includes(gpu)) return 'parts.gpuUnavailable';
  return null;
}

export function componentBlock(item: ComponentItem | undefined, device?: EngineDevice | string): TranslationKey | null {
  const block = hardwareBlock(item, device);
  if (block || !item) return block;
  if (item.invalid) return 'parts.needsRepair';
  if (!item.installed) return item.available ? 'parts.notAdded' : 'parts.unreleased';
  if (item.usable === false) return 'parts.needsDependencies';
  return null;
}

export function enginesReady(settings: EngineSettings, catalog: ComponentCatalog | undefined, device?: EngineDevice, trainingOnly = false) {
  return !!device && customEngines(settings) && !customRecipeIssue(settings, trainingOnly)
    && requiredComponents(settings, trainingOnly).every(id => !componentBlock(catalog?.items.find(item => item.id === id), device));
}

export function requiredCoreReady(settings: EngineSettings | undefined, engines: EngineStatus[], video: boolean, trainingOnly = false) {
  if (!settings || !customEngines(settings)) return engines.every(engine => engine.canStart);
  return engines.every(engine => {
    if (engine.kind === 'brush') return settings.trainer !== 'brush' || engine.canStart;
    if (engine.kind === 'colmap') return trainingOnly || settings.sfm === 'flashsfm' || engine.canStart;
    return !video || engine.canStart;
  });
}

export function buildEngineRequest(settings: EngineSettings, input: string, name: string,
  quality: Quality, gpu: string, origin?: EngineOrigin): EngineRequest {
  const trainingOnly = !!origin?.reconstructedBy;
  const core = qualityEngine(settings, trainingOnly);
  if (!absoluteInput(input) || !customEngines(settings) || customRecipeIssue(settings, trainingOnly)
    || !gpu || (origin && (!origin.projectId || !origin.fromArtifact || (trainingOnly && settings.sfm !== origin.reconstructedBy)))) {
    throw new Error('Invalid engine project request');
  }
  return {
    input, name, sfm: settings.sfm, trainer: settings.trainer, gpu,
    // The host requires a quality value even when neither stage consumes it.
    quality: core ? settings.quality?.[core] ?? quality : 'balanced',
    ...(!trainingOnly && settings.sfm === 'colmap' && core === 'brush'
      ? { sfmQuality: settings.quality?.colmap ?? quality } : {}),
    ...(!trainingOnly && reconstructionOptions(settings)),
    ...trainingOptions(settings),
    ...(origin ? { projectId: origin.projectId, fromArtifact: origin.fromArtifact } : {}),
  };
}

export function draftEngineRequest(draft: TaskDraft, name: string, gpu: string, projectsRoot: string, answers: PreflightAnswers) {
  if (!draft.engineSettings || !draft.inputPath || engineInputIssue(draft)) throw new Error('Invalid engine project input');
  const request = buildEngineRequest(draft.engineSettings, draft.inputPath, name, draft.quality, gpu);
  request.projectsRoot = projectsRoot;
  const item = draft.inputs?.mode === 'materials' ? draft.inputs.items[0] : undefined;
  if (draft.inputType === 'video') {
    const analysis = item && draft.inputAnalyses?.[item.id];
    const fps = analysis?.video?.fps ?? draft.video?.fps;
    const target = item?.frameRemovalFps != null && fps != null ? fps - item.frameRemovalFps
      : draft.frameSamplingFps ?? (fps && draft.frameSamplingRatio ? fps * draft.frameSamplingRatio : analysis?.plan?.samplingFps ?? draft.plan?.samplingFps);
    if (target && Number.isFinite(target) && target > 0) request.frameSamplingFps = target;
  } else {
    if (request.sfm === 'colmap') request.matching = item?.imageMatchingStrategy ?? 'exhaustive';
    if (answers[draft.id + ':smallImages'] === 'accepted') request.acceptSmallImageWarning = true;
  }
  return request;
}

/** Recheck the selected device and component state just before starting, including
 * background queue entries. Only the desktop may execute the actual arguments. */
export async function startEngineProject(request: GenerationRequest, controlRevision: number, locale: Locale, current: () => boolean) {
  const ids: OptionalEngine[] = [];
  if ('sfm' in request && request.sfm !== 'colmap' && request.sfmArgs != null) ids.push(request.sfm);
  if (request.trainer !== 'brush') ids.push(request.trainer);
  if (ids.length) {
    const catalog = await componentCatalog(false);
    if (!current()) return null;
    const warnings: string[] = [];
    for (const id of ids) {
      const item = catalog?.items?.find(item => item.id === id);
      const blocked = componentBlock(item, request.gpu);
      if (blocked) throw new Error(engineNames[id] + ' · ' + translate(locale, blocked));
      if (item?.compatibility.state === 'limited') {
        warnings.push(engineNames[id] + ' · ' + translate(locale, componentMessage(item.compatibility.reason, 'parts.limited')));
      }
    }
    if (warnings.length && !await confirm(warnings.join('\n'), { title: translate(locale, 'parts.limited') })) return null;
  }
  if (!current()) return null;
  if ('original' in request) {
    const { original: _, ...training } = request;
    return invoke<EngineReceipt>('start_project_retraining', { controlRevision, request: training });
  }
  return invoke<EngineReceipt>('start_engine_project', { controlRevision, request });
}
