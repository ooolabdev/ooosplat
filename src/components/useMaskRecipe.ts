import { useRef, useState } from 'react';
import { targetKey } from '../lib/materialMasks';
import type { MaskRecipe, MaskStroke, MaskTarget } from '../types/inputs';

export type Preset = 'subject' | 'shadow' | 'sky' | 'custom' | 'manual';

export function targetOf(value: MaskTarget, panorama?: boolean): MaskTarget {
  const { target, positive, negative, bounds } = value;
  const people = target === 'person';
  return { target, positive, negative, bounds, inverted: !!value.inverted, automatic: !!value.automatic,
    panorama: people && !!panorama, shadows: people && !!value.shadows };
}

export function ready(target: MaskTarget): boolean {
  if (target.target != null) return !!target.target && target.target.trim() === target.target &&
    new TextEncoder().encode(target.target).length <= 128;
  return !!(target.automatic || target.positive.length || target.bounds);
}

export function presetOf(target: MaskTarget): Preset {
  if (target.automatic) return 'subject';
  if (target.target === 'person' && target.shadows) return 'shadow';
  if (target.target === 'sky') return 'sky';
  return target.target == null ? 'manual' : 'custom';
}

export function presetTarget(preset: Exclude<Preset,'manual'>, foreground:boolean, panorama?: boolean): MaskTarget {
  const people = preset === 'shadow';
  return targetOf({ automatic:preset==='subject', target: people ? 'person' :
      preset==='sky' ? 'sky' : preset==='custom' ? '' : null, inverted:foreground !== (preset !== 'subject'),
    shadows:people, positive:[], negative:[], bounds:null },panorama);
}

type Patch = { prompt?: MaskTarget; strokes: MaskStroke[] };
type History = { past: Patch[]; future: Patch[] };

function snapshot(recipe: MaskRecipe, frame: number): Patch {
  return { prompt:recipe.overrides?.find(v=>v.frame===frame), strokes:recipe.strokes.filter(s=>s.frame===frame) };
}

function replace(recipe: MaskRecipe, frame: number, patch: Patch) {
  const overrides = recipe.overrides?.filter(v=>v.frame!==frame) ?? [];
  if (patch.prompt) overrides.push({ ...patch.prompt, frame });
  const strokes = [...recipe.strokes.filter(s=>s.frame!==frame), ...patch.strokes];
  if (overrides.length > 1024 || strokes.length > 1024 || strokes.reduce((n,s)=>n+s.points.length,0)>32768) return;
  return { ...recipe, overrides:overrides.sort((a,b)=>a.frame-b.frame), strokes };
}

// The local history contains only one source frame per entry. Applying an
// undo after changing the group target must not restore a previous batch.
export function useMaskRecipe(initial:MaskRecipe|null, foreground:boolean, panorama:boolean|undefined,
  frame:number, invalid:()=>void) {
  const [recipe,setRecipe]=useState<MaskRecipe>(()=>{
    const value = initial ?? { version:1, strokes:[], ...presetTarget(foreground?'shadow':'subject',foreground,panorama) };
    return {...value, ...targetOf(value,panorama),
      overrides:initial?.overrides?.map(v=>({ frame:v.frame, ...targetOf(v,panorama) })) };
  });
  const history=useRef(new Map<number,History>());
  function clear() {
    history.current.clear();
    setRecipe({version:1,strokes:[],...presetTarget(foreground?'shadow':'subject',foreground,panorama)});
  }
  const stack=history.current.get(frame) ?? {past:[],future:[]};
  const current=snapshot(recipe,frame);
  function edit(patch:Patch, direction:'edit'|'undo'|'redo'='edit') {
    const next=replace(recipe,frame,patch);
    if(!next)return invalid();
    if(direction==='undo'){
      stack.future.push(current);
      stack.past.pop();
    } else {
      stack.past=[...stack.past.slice(-39),current];
      if(direction==='redo')stack.future.pop();
      else stack.future=[];
    }
    // Bound history when scrubbing through a long video.
    history.current.delete(frame);
    history.current.set(frame,stack);
    if(history.current.size>64)history.current.delete(history.current.keys().next().value!);
    setRecipe(next);
  }
  function step(redo:boolean) {
    const saved=(redo?stack.future:stack.past).at(-1);
    if(saved)edit(saved,redo?'redo':'undo');
  }
  function group(prompt:MaskTarget) {
    if(targetKey(prompt)===targetKey(recipe))return;
    // Explicit per-frame prompts, including the base under brush corrections,
    // keep their meaning when a different preset is applied to the group.
    const overrides=[...(recipe.overrides??[])];
    const fixed=new Set(overrides.map(v=>v.frame));
    for (const {frame:index} of recipe.strokes) {
      if(fixed.has(index))continue;
      overrides.push({frame:index,...targetOf(recipe,panorama)});
      fixed.add(index);
    }
    if(overrides.length>1024)return invalid();
    setRecipe({...recipe,...targetOf(prompt,panorama),overrides:overrides.sort((a,b)=>a.frame-b.frame)});
  }
  return { recipe, current, edit, step, group, clear, canUndo:!!stack.past.length, canRedo:!!stack.future.length };
}
