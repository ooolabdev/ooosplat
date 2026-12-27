import { useEffect, useRef, useState } from 'react';
import { maskModelsReady, requireMaskModels } from '../lib/maskModels';
import { targetKey } from '../lib/materialMasks';
import type { MaskTarget } from '../types/inputs';
import type { PreviewSource } from './MaskEditor';
import { fetchSelection } from './MaskPreview';
import type { MaskPixels } from './maskPainting';
import { stopPreview } from './useMaskView';
import { ready } from './useMaskRecipe';

export function useMaskSelection(material:PreviewSource, session:string, frame:number, target:MaskTarget,
    foreground:boolean, active:boolean, report:(e:unknown)=>void) {
  const key=frame+':'+targetKey({...target,inverted:false});
  const cache=useRef(new Map<string,MaskPixels>());
  const pending=useRef<string|null>(null);
  const [busy,setBusy]=useState(false);
  const [pendingInstall, setInstall]=useState(false);
  const [revision,bump]=useState(0);
  const available=cache.current.get(key);
  function cancel() {
    const id=pending.current;
    pending.current=null;
    if(id)stopPreview(id);
    setBusy(false);
  }
  async function generate(explicit:boolean) {
    if(!active || !ready(target) || pending.current || available)return;
    const id=crypto.randomUUID();
    pending.current=id;
    setBusy(true);
    try {
      // An automatic preview must never start a download or pop up a prompt.
      const installed=await (explicit?requireMaskModels:maskModelsReady)(!!target.target);
      if(id!==pending.current)return;
      setInstall(!installed);
      if(!installed)return;
      const image=await fetchSelection(material,session,id,frame,target,foreground,true);
      if(id!==pending.current)return;
      const recent=cache.current;
      recent.set(key,image);
      if(recent.size>7)recent.delete(recent.keys().next().value!);
      bump(n=>n+1);
    } catch(e) {
      if(id===pending.current)report(e);
    } finally {
      if(id===pending.current){pending.current=null;setBusy(false);}
    }
  }
  useEffect(()=>{
    setInstall(false);
    if(!active || available || !ready(target))return;
    const timer=setTimeout(()=>void generate(false),target.target && !target.shadows ? 450:140);
    return ()=>{clearTimeout(timer);cancel();};
  },[key,active,session,revision]);
  return { mask:available,busy,pendingInstall,cancel,generate:()=>generate(true) };
}
