import { useEffect, useEffectEvent, useRef } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { customEngines } from './engineSettings';
import { batchInput, checkedMaterials, materialCheckNeeded, materialFailure, materialKey, type MaterialCheck } from './engineMaterials';
import type { PreflightQuestion } from './generationPreflight';
import type { TaskDraft } from './taskWorkspace';

/** Never launch probes just because the app started. A small-set question
 * may need a check before it can offer the optional VGGT action. */
export function useEngineMaterials(drafts: TaskDraft[], questions: PreflightQuestion[] | undefined,
  update: (id: string, patch: (draft: TaskDraft) => Partial<TaskDraft>) => void) {
  const active = useRef(new Map<string, Promise<MaterialCheck>>());
  const next = drafts.find(draft => !draft.running && !draft.inputChecking && !draft.needsValidation
    && !draft.inputPlanning && !!draft.inputPath && draft.kind === 'generation'
    && (customEngines(draft.engineSettings) || questions?.some(q => q.kind === 'smallImages' && q.draft.id === draft.id))
    && materialCheckNeeded(draft) && !checkedMaterials(draft));
  const id = next?.id;
  const key = next && materialKey(next);
  const currentInput = useEffectEvent((draftId: string, requested: string) =>
    next?.id === draftId && key === requested ? batchInput(next) : undefined);
  useEffect(() => {
    if (!key || !id) return;
    let current = true;
    const timer = window.setTimeout(() => {
      let check = active.current.get(key);
      if (!check) {
        const args = currentInput(id, key);
        if (!args) return;
        check = invoke<Pick<MaterialCheck, 'frameCount' | 'rgb8' | 'rgb'>>('inspect_engine_materials', args)
          .then(result => {
            if (!Number.isSafeInteger(result.frameCount) || typeof result.rgb8 !== 'boolean') throw new Error('No input proof');
            return { key, frameCount: result.frameCount, rgb8: result.rgb8, rgb: result.rgb };
          })
          .catch(error => ({ key, issue: materialFailure(error) }))
          .finally(() => active.current.delete(key));
        active.current.set(key, check);
      }
      void check.then(engineMaterialCheck => {
        if (current) update(id, draft => materialKey(draft) === key ? { engineMaterialCheck } : {});
      });
    }, 150);
    return () => { current = false; window.clearTimeout(timer); };
  }, [id, key, update]);
}
