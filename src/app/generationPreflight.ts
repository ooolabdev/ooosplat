import type { TaskDraft } from './taskWorkspace';
import type { ImageMatchingStrategy, VideoProjection } from '../types/pipeline';
import {sourcePath,type GenerationInputs} from '../types/inputs';

export type PreflightKind = 'smallImages' | 'reshootCondition' | 'reshootCamera';
export interface PreflightQuestion { id: string; kind: PreflightKind; draft: TaskDraft; snapshot: string; sourceId?:string; imageCount?:number }
export type PreflightAnswers = Record<string, string>;
export const projectionIdentity = (draft: TaskDraft) => draft.projectionDetection?.sourceIdentity || draft.inputPath || '';
export const preflightSnapshot = (draft: TaskDraft) => JSON.stringify([draft.id,draft.inputs,draft.frameSamplingFps, draft.inputPath, draft.inputType, draft.quality, draft.autoRetryEnabled, draft.geometryAssistanceEnabled, draft.gpuSelection, draft.frameSamplingRatio, projectionIdentity(draft), draft.imageSequence?.imageCount, draft.projectionDetection?.confirmedErp, draft.projectionDetection?.supportedErp, resolvedProjection(draft), draft.reshootSource?.sourceIdentity, draft.reshootPlan?.sourceIdentity, draft.reshootPlan?.imageCount, draft.reshootSource?.warmAvailable, draft.inputs?.mode === 'materials' ? draft.inputs.items.map(item => {
  const analysis = draft.inputAnalyses?.[item.id];
  return [item.id, analysis?.identity, analysis?.imageSequence?.imageCount, Boolean(analysis?.video)];
}) : null, draft.engineSettings]);

/** Actual still-image membership only. Video estimates and ERP faces do not count. */
export function generationInputCount(draft: TaskDraft): { images: number; hasVideo: boolean } | null {
  if (draft.inputs?.mode === 'colmap') return null;
  if (!draft.inputs) {
    if (draft.inputType === 'video') return { images: 0, hasVideo: true };
    const count = draft.imageSequence?.imageCount;
    return count == null ? null : { images: count, hasVideo: false };
  }
  let images = 0, hasVideo = false;
  for (const item of draft.inputs.items) {
    const analysis = draft.inputAnalyses?.[item.id];
    if (!analysis || !item.identity || analysis.identity !== item.identity) return null;
    if (item.source.kind === 'video') {
      if (!analysis.video) return null;
      hasVideo = true;
    } else {
      const count = analysis.imageSequence?.imageCount;
      if (count == null || !Number.isSafeInteger(count) || count < 1) return null;
      images += count;
    }
  }
  return { images, hasVideo };
}

export function insufficientImageGeneration(draft: TaskDraft): boolean {
  const count = generationInputCount(draft);
  return draft.kind === 'generation' && count != null && !count.hasVideo && count.images === 1;
}

function smallImageCount(draft: TaskDraft): number | null {
  const count = generationInputCount(draft);
  return draft.kind === 'generation' && count && !count.hasVideo && count.images >= 2 && count.images < 30 ? count.images : null;
}
export function resolvedProjection(draft: TaskDraft): VideoProjection {
  const detection = draft.projectionDetection;
  if (detection?.confirmedErp) return 'equirectangular';
  const answer = draft.projectionAnswer;
  if (answer?.identity === projectionIdentity(draft) && (answer.projection !== 'equirectangular' || detection?.supportedErp)) return answer.projection;
  return 'auto';
}
export function collectPreflightQuestions(drafts: TaskDraft[]): PreflightQuestion[] {
  return drafts.filter(d => !d.running && !!d.inputPath).flatMap(draft => {
    if(draft.inputs){
      if(draft.inputs.mode==='colmap')return [];
      const snapshot=preflightSnapshot(draft);const questions:PreflightQuestion[]=draft.kind==='reshoot'?[{id:`${draft.id}:reshootCondition`,kind:'reshootCondition',draft,snapshot}]:[];
      if (draft.kind === 'reshoot') for(const item of draft.inputs.items) {
        if (item.projection !== 'perspective') continue;
        const a=draft.inputAnalyses?.[item.id];
        const virtual={...draft,inputPath:sourcePath(item.source),inputType:item.source.kind==='video'?'video' as const:'images' as const,imageSequence:a?.imageSequence??null,reshootPlan:null};
        questions.push({id:`${draft.id}:${item.id}:reshootCamera`,kind:'reshootCamera',draft:virtual,snapshot,sourceId:item.id});
      }
      const count = smallImageCount(draft);
      if (count != null) questions.push({id:`${draft.id}:smallImages`,kind:'smallImages',draft,snapshot,imageCount:count});
      return questions;
    }
    if (draft.kind === 'reshoot') return [
    { id: `${draft.id}:reshootCondition`, kind: 'reshootCondition' as const, draft, snapshot: preflightSnapshot(draft) },
    ...(draft.reshootSource?.projection === 'equirectangular' ? [] : [{ id: `${draft.id}:reshootCamera`, kind: 'reshootCamera' as const, draft, snapshot: preflightSnapshot(draft) }]),
    ];
    const count = smallImageCount(draft);
    return count == null ? [] : [{ id: `${draft.id}:smallImages`, kind: 'smallImages', draft, snapshot: preflightSnapshot(draft), imageCount: count }];
  });
}
export function confirmedInputs(draft:TaskDraft,answers:PreflightAnswers):GenerationInputs{
  if(!draft.inputs)throw new Error('Missing inputs');if(draft.inputs.mode==='colmap')return draft.inputs;
  const accepted = answers[`${draft.id}:smallImages`] === 'accepted';
  return {mode:'materials',items:draft.inputs.items.map(item=>({...item,cameraRelation:(answers[`${draft.id}:${item.id}:reshootCamera`] as typeof item.cameraRelation) ?? item.cameraRelation,confirmedSmallImages:draft.kind==='reshoot'||(item.source.kind !== 'video' && accepted)}))};
}
export function answerIsValid(question: PreflightQuestion, answer?: string) {
  if (question.kind === 'reshootCondition') return ['good','appearance','geometry','unsure'].includes(answer ?? '');
  if (question.kind === 'reshootCamera') return ['same','different','unsure'].includes(answer ?? '');
  return answer === 'accepted';
}
export function imageMatchingStrategy(_draft: TaskDraft, _answers: PreflightAnswers): ImageMatchingStrategy {
  return 'exhaustive';
}
