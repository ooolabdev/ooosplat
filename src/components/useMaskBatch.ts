import { Channel, invoke } from '@tauri-apps/api/core';
import { useEffect, useMemo, useRef, useState } from 'react';
import { useI18n } from '../i18n';
import { requireMaskModels } from '../lib/maskModels';
import { targetKey } from '../lib/materialMasks';
import type { MaskRecipe } from '../types/inputs';
import type { PreviewSource } from './MaskEditor';
import { stopPreview } from './useMaskView';

interface Progress { frame: number; review: boolean }
interface Receipt { key: string; review: boolean }

/** Progress belongs to exact frame prompts, never to positions in the strip.
 * A hand-painted stroke doesn't need another model inference. */
export function useMaskBatch(material: PreviewSource, session: string, recipe: MaskRecipe, foreground: boolean,
  report: (error: unknown, frame?: number) => void) {
  const { t } = useI18n();
  const [running,setRunning] = useState(false);
  const [done,setDone] = useState(0);
  const [revision,bump] = useState(0);
  const request = useRef<string | null>(null);
  const cache = useRef(new Map<number, Receipt>());
  const plan = useMemo(() => {
    const frames = material.frames ?? Array.from({length:material.count},(_,i)=>i);
    const group = targetKey(recipe);
    const fixed = new Map(recipe.overrides?.map(v => [v.frame,targetKey(v)]));
    const keys = new Map<number,string>();
    const marked = new Set<number>();
    const todo: number[] = [];
    for (const f of frames) {
      const k = fixed.get(f) ?? group;
      keys.set(f,k);
      const hit = cache.current.get(f);
      if (hit?.key !== k) todo.push(f);
      else if (hit.review) marked.add(f);
    }
    return { frames, keys, todo, marked };
  },[material.frames, material.count, recipe, revision]);
  const count=plan.frames.length;
  const completed=count-plan.todo.length;
  const label=running?t('ai.pause',{done,count}):completed===count?t('ai.done',{count}):
    completed?t('ai.resume',{done:completed,count}):
      t(material.source.kind==='video'?'ai.runFrames':'ai.runImages',{count});
  function cancel() {
    const id=request.current;
    request.current=null;
    if (id) stopPreview(id);
  }
  useEffect(()=>cancel,[]);
  function pause() {
    cancel();
    setRunning(false);
    bump(n=>n+1);
  }

  async function start() {
    if (request.current || !plan.todo.length) return;
    const id=crypto.randomUUID();
    request.current=id;
    setDone(completed);
    setRunning(true);
    let received=0;
    try {
      if(!await requireMaskModels(!!recipe.target || !!recipe.overrides?.some(v=>v.target)) || request.current!==id)return;
      const onProgress = new Channel<Progress>();
      onProgress.onmessage=({frame,review})=>{
        if(request.current!==id || plan.todo[received]!==frame)return;
        received++;
        if (received < plan.todo.length) cache.current.set(frame,{key:plan.keys.get(frame)!,review});
        setDone(completed+received);
      };
      const checks = await invoke<number[]>('mask_batch',{request:{
        id,session,source:material.source,identity:material.identity,frames:plan.todo,
        gpu:material.gpu??null,rigSide:material.rigSide,recipe,foreground,
      },onProgress,...(material.controlRevision == null ? {} : { controlRevision: material.controlRevision })});
      if (request.current!==id) return;
      const warnings = new Set(checks);
      for (const frame of plan.todo) {
        cache.current.set(frame,{key:plan.keys.get(frame)!,review:warnings.has(frame)});
      }
    } catch (e) {
      if(request.current===id) {
        // A failed decoder mapping is not a completed batch. Retry from a
        // clean selection; the native cache still checks each image hash.
        for (const frame of plan.todo) cache.current.delete(frame);
        report(e,plan.todo[received]);
      }
    } finally {
      if(request.current===id) {
        request.current=null;
        setRunning(false);
        bump(n=>n+1);
      }
    }
  }
  function reset() {
    cache.current.clear();
    bump(n=>n+1);
  }
  return { running, start, pause, reset, label, complete: completed===count, marked:plan.marked };
}
