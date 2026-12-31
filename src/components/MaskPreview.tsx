import { invoke } from '@tauri-apps/api/core';
import { Check, ChevronLeft, ChevronRight, Expand, Scan } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useI18n } from '../i18n';
import { aiLayer, customLayers } from '../lib/materialMasks';
import { maskModelsReady } from '../lib/maskModels';
import type { MaskTarget, MaterialMasks } from '../types/inputs';
import { MaskCanvas } from './MaskCanvas';
import type { PreviewSource } from './MaskEditor';
import { alignValidity, readMask, type MaskPixels } from './maskPainting';
import { stopPreview, useMaskView } from './useMaskView';

const blank: MaskTarget = { target:null, positive:[], negative:[], bounds:null };
const noop = () => {};

export async function fetchSelection(material: PreviewSource, session: string, id: string, frame: number,
  target: MaskTarget, foreground: boolean, raw: boolean): Promise<MaskPixels> {
  // For edits the client applies inversion and strokes to raw selection pixels.
  // Read-only custom previews request the final validity mask instead.
  const polarity = raw ? !!target.target || foreground : foreground;
  const bytes = await invoke<ArrayBuffer>('mask_preview', { preview: {
    id, frame, session, source: material.source, identity: material.identity,
    gpu: material.gpu ?? null, rigSide: material.rigSide, foreground: polarity,
    recipe: raw ? { ...target, version:1, inverted:false, strokes:[], overrides:[] } : target,
  }, ...(material.controlRevision == null ? {} : { controlRevision: material.controlRevision }) });
  const bitmap = await createImageBitmap(new Blob([bytes], { type:'image/png' }));
  try { return readMask(bitmap, raw && polarity, material.rigSide !== undefined); }
  finally { bitmap.close(); }
}

export function mergedValidity(a: MaskPixels, b: MaskPixels): MaskPixels {
  const combine = (x: Uint8Array, y: Uint8Array) => {
    const plane = alignValidity({...b, selected:y}, a.width, a.height);
    return x.map((v,i) => Math.min(v,plane[i]));
  };
  const eyes: MaskPixels['eyes'] = a.eyes || b.eyes
    ? [combine(a.eyes?.[0] ?? a.selected,b.eyes?.[0] ?? b.selected),
       combine(a.eyes?.[1] ?? a.selected,b.eyes?.[1] ?? b.selected)] : undefined;
  return {...a, selected:combine(a.selected,b.selected),eyes};
}

// Include the frozen identity, not just the file name: replacing a mask at
// the same path must invalidate the displayed pixels as well.
export function useCustomValidity(material: PreviewSource, session:string, frame:number,
  selection: MaterialMasks | undefined, ready:boolean) {
  const masks = selection && customLayers(selection);
  const hasCustom = !!(masks?.background || masks?.foreground);
  const key = JSON.stringify([session, material.identity, frame, masks]);
  const [entry, setEntry] = useState<{key:string; mask?: MaskPixels; error?:boolean}>();
  useEffect(() => {
    if (!ready || !hasCustom) return;
    let live = true;
    const id = crypto.randomUUID();
    const load = async () => {
      const bytes = await invoke<ArrayBuffer>('mask_custom_preview', { preview:{
        id, session, frame, source:material.source, identity:material.identity, masks,
      } });
      if (!live) return;
      const bitmap = await createImageBitmap(new Blob([bytes], { type:'image/png' }));
      try { if (live) setEntry({ key, mask:readMask(bitmap,false) }); }
      finally { bitmap.close(); }
    };
    void load().catch(() => { if (live) setEntry({ key, error:true }); });
    return () => { live=false; stopPreview(id); };
  }, [key,ready,hasCustom]);
  return {hasCustom, mask:entry?.key === key ? entry.mask : undefined, error:entry?.key === key && entry.error};
}

export function MaskLegend({ insv, expanded, toggleView, allowMerge, merged, toggleMerge, custom = false }: {
  insv: boolean; expanded: boolean; toggleView: () => void;
  allowMerge: boolean; merged: boolean; toggleMerge: () => void; custom?: boolean;
}) {
  const { t } = useI18n();
  return <div className="mask-preview-bar">
    {!custom && allowMerge && <label className="mask-merge" title={t('ai.mergedHint')}>
      <input type="checkbox" checked={merged} onChange={toggleMerge} />{t('ai.both')}
    </label>}
    <span className="mask-legend">{t('ai.legend')}</span><span className="mask-spacer"/>
    {custom && allowMerge && <button type="button" aria-pressed={merged} title={t('ai.mergedHint')} onClick={toggleMerge}>
      {merged && <Check size={14}/>}{t(merged?'ai.both':custom?'ai.onlyCustom':'ai.onlyAI')}
    </button>}
    {insv && <button type="button" onClick={toggleView}>
      {expanded?<Scan size={14}/>:<Expand size={14}/>}{t(expanded?'ai.lens':'ai.expanded')}
    </button>}
  </div>;
}

export function CustomMaskPreview({material, selection}: {material:PreviewSource; selection:MaterialMasks}) {
  const {t}=useI18n();
  const [position,setPosition]=useState(0);
  const [merged,setMerged]=useState(true);
  const [expanded,setExpanded]=useState(false);
  const count=material.frames?.length || material.count;
  const frame=material.frames?.[position] ?? position;
  const insv=material.source.kind==='video' && /\.insv$/i.test(material.source.path);
  const {photo,projection,session,ready,error, retry}=useMaskView(material,frame,expanded);
  const custom=useCustomValidity(material,session,frame,selection,ready);
  const roles = [aiLayer(selection.background),aiLayer(selection.foreground)];
  const hasAI = roles.some(Boolean);
  const key=JSON.stringify([material.identity,frame,roles]);
  const [result,setResult]=useState<{key:string; mask?:MaskPixels; error?:boolean}>();
  useEffect(()=>{
    if(!ready || !hasAI || !merged || result?.key===key) return;
    let live=true;
    let id='';
    async function load(){
      let mask: MaskPixels | undefined;
      for (const [i,recipe] of roles.entries()){
        if (!recipe) continue;
        const target=recipe.overrides?.find(v=>v.frame===frame)??recipe;
        if(!await maskModelsReady(!!target.target)) throw new Error('missing');
        if(!live)return;
        id=crypto.randomUUID();
        const current=await fetchSelection(material,session,id,frame,recipe,i===1,false);
        if(!live)return;
        mask=mask?mergedValidity(mask,current):current;
      }
      if(live)setResult({key,mask});
    }
    void load().catch(()=>{if(live)setResult({key,error:true})});
    return ()=>{live=false;if(id)stopPreview(id)};
  },[ready,merged,key,session]);
  const ai=merged&&result?.key===key?result:undefined;
  const busy=!ready || (merged && hasAI && !ai) || (custom.hasCustom && !custom.mask);
  const errorLabel=error?t('ai.readFailed'):custom.error?t('ai.customError'):ai?.error?t('ai.failed'):undefined;
  return <>
    <div className="mask-stage">
      {photo&&<MaskCanvas photo={photo} frame={frame} projection={projection} mask={ai?.mask} locked={custom.mask}
        remove={false} target={blank} strokes={[]} tool="point" radius={0} enabled={false}
        onPrompt={noop} onBrush={noop} onError={noop} onRatio={noop}/>}
      {error ? <button type="button" onClick={retry}>{t('ai.retry')}</button>
        : busy && !errorLabel && <span role="status">{t(ready?'ai.working':'ai.loading')}</span>}
    </div>
    <MaskLegend insv={insv} expanded={expanded} toggleView={()=>setExpanded(v=>!v)}
      custom allowMerge={hasAI} merged={merged} toggleMerge={()=>setMerged(v=>!v)}/>
    {errorLabel && <small role="alert" className="custom-note">{errorLabel}</small>}
    {count>1&&<div className="mask-navigator">
      <button type="button" aria-label={t('ai.prev')} disabled={!position} onClick={()=>setPosition(n=>n-1)}><ChevronLeft size={15}/></button>
      <input type="range" aria-label={t('ai.view')} min={0} max={count-1} value={position} onChange={e=>setPosition(e.currentTarget.valueAsNumber)}/>
      <output>{position+1} / {count}</output>
      <button type="button" aria-label={t('ai.next')} disabled={position>=count-1} onClick={()=>setPosition(n=>n+1)}><ChevronRight size={15}/></button>
    </div>}
  </>;
}
