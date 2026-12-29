import { confirm } from '@tauri-apps/plugin-dialog';
import {
  BoxSelect, Brush, ChevronDown, ChevronLeft, ChevronRight, CircleMinus, CirclePlus, Contrast,
  Eraser, Layers, Pause, Redo2, RotateCcw, Sparkles, Trash2, Undo2, X,
} from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { localizePipelineMessage, useI18n } from '../i18n';
import { pipelineErrorMessage } from '../lib/pipelineError';
import { isTaskAdmissionConflict } from '../lib/taskAdmission';
import { pauseModel, requireMaskModels, useMaskModels } from '../lib/maskModels';
import { aiLayer, targetKey } from '../lib/materialMasks';
import type { InputSource, MaskRecipe, MaskTarget, MaskRole, MaskSource, MaterialMasks } from '../types/inputs';
import type { GpuSelection } from '../types/pipeline';
import { MaskFilmstrip } from './MaskFilmstrip';
import { MaskCanvas, type Tool } from './MaskCanvas';
import { MaskLegend, useCustomValidity } from './MaskPreview';
import { useMaskView } from './useMaskView';
import { useMaskBatch } from './useMaskBatch';
import { useMaskSelection } from './useMaskSelection';
import { presetOf, presetTarget, ready, targetOf, useMaskRecipe, type Preset } from './useMaskRecipe';
import './maskEditor.css';

export interface PreviewSource {
  controlRevision?: number;
  source: InputSource; identity: string; count: number; frames?: number[]; panorama?: boolean;
  gpu?: GpuSelection | null; rigSide?: number;
}

interface Props {
  material: PreviewSource;
  role: MaskRole;
  source: MaskSource | null;
  selection?: MaterialMasks;
  onClose: () => void;
  onSave: (recipe: MaskRecipe|null) => void;
  onSwitch?: (recipe: MaskRecipe) => void;
}

export function MaskEditor({ material, role, source, selection, onSave, onSwitch, onClose }: Props) {
  const { t, locale } = useI18n();
  const controlError = (error: unknown) => isTaskAdmissionConflict(error)
    ? localizePipelineMessage(locale, pipelineErrorMessage(error) ?? t('parts.busy')) : null;
  const dialog = useRef<HTMLDialogElement>(null);
  const foreground = role === 'foreground';
  const initial=aiLayer(source);
  const [position,setPosition]=useState(0);
  const [scrub,setScrub]=useState<number|null>(null);
  const [error,setError]=useState<string>();
  const [saving,setSaving]=useState(false);
  const [expanded,setExpanded]=useState(false);
  const [merged,setMerged]=useState(true);
  const [tool,setTool]=useState<Tool>('point');
  const [radius,setRadius]=useState(230);
  const [flags,setFlags]=useState(new Map<number,string>());
  const frame=material.frames?.[position]??position;
  const count=Math.max(1,material.frames?.length??material.count);
  const video=material.source.kind==='video';
  const insv=material.source.kind==='video' && /\.insv$/i.test(material.source.path);
  const brush=tool==='keep'||tool==='remove';
  const {recipe,current,edit,step,group,canUndo,canRedo}=useMaskRecipe(initial,foreground,material.panorama,
    frame,()=>setError(t('ai.invalid')));
  const target=useMemo(()=>targetOf(current.prompt??recipe,material.panorama),[current.prompt,recipe,material.panorama]);
  const [preset,setPreset]=useState<Preset>(()=>presetOf(recipe));
  const remove=foreground!==!!target.inverted;
  const {photo,projection,session,ready:viewReady,error:viewError,retry,loaded}=useMaskView(material,frame,expanded);
  const custom=useCustomValidity(material,session,frame,selection,viewReady);
  const {transfer}=useMaskModels(false);
  const batch=useMaskBatch(material,session,recipe,foreground,requestError);
  const preview=useMaskSelection(material,session,frame,target,foreground,
    viewReady && scrub===null && !batch.running,requestError);
  const enabled=viewReady && !saving && !batch.running && scrub===null;
  const mask=viewReady ? preview.mask : undefined;
  const empty=mask?.empty && !remove && !current.strokes.some(s=>s.keep);
  const valid=ready(recipe) && !recipe.overrides?.some(v=>!ready(v));
  const corrected=new Set([...recipe.strokes,...(recipe.overrides??[])].map(s=>s.frame));
  const marked=new Set(batch.marked);
  for (const [index,fingerprint] of flags) {
    if(targetKey(recipe.overrides?.find(v=>v.frame===index)??recipe)===fingerprint)marked.add(index);
  }

  function flag(warning:boolean) {
    setFlags(prev=>{
      const fingerprint=targetKey(target);
      if(warning?prev.get(frame)===fingerprint:!prev.has(frame))return prev;
      const next=new Map(prev);
      if(warning)next.set(frame,fingerprint);
      else next.delete(frame);
      return next;
    });
  }
  function requestError(e: unknown, failed?:number) {
    const conflict=controlError(e);
    if (conflict) { setError(conflict); return; }
    const issue=pipelineErrorMessage(e) ?? String(e);
    if(failed===undefined && issue.includes('未找到目标'))flag(true);
    const reason=t(issue.includes('未找到目标')?'ai.empty':issue.includes('已发生变化')?'ai.changed'
      :issue==='invalid'||issue.includes('安装或修复')?'ai.missing'
      :issue.includes('修正范围')?'ai.invalid':issue==='storage'?'parts.storage'
      :issue==='space'?'parts.space':issue==='network'?'parts.network'
      :issue==='busy'?'parts.busy':'ai.failed');
    const index=failed===undefined?-1:material.frames?.indexOf(failed)??failed;
    setError((index<0?'':t('ai.failedFrame',{ index:index+1 })+' ')+reason);
  }
  function move(to:number) {
    setScrub(null);
    if(to===position || to<0 || to>=count || saving)return;
    preview.cancel();
    setPosition(to);
    setTool('point');
    setError(undefined);
  }
  function choose(value:Preset) {
    if(preset===value || value==='manual')return;
    preview.cancel();
    setError(undefined);
    setTool('point');
    setPreset(value);
    group(presetTarget(value,foreground,material.panorama));
  }

  function undo(redo:boolean) {
    if(saving || batch.running)return;
    step(redo);
    setError(undefined);
    setTool('point');
  }
  async function prompt(value:MaskTarget) {
    const next=targetOf(value,material.panorama);
    if(targetKey(next)===targetKey(target))return;
    if(current.strokes.length) {
      setSaving(true);
      try {
        if(!await confirm(t('ai.resetLocal'),{title:t('ai.correct')}))return;
      } catch {setError(t('ai.invalid'));return;}
      finally {setSaving(false);}
    }
    setError(undefined);
    edit({prompt:next,strokes:[]});
  }
  function invert() {
    setError(undefined);
    edit({prompt:{...target,inverted:!target.inverted},strokes:current.strokes.map(s=>({...s,keep:!s.keep}))});
  }
  async function finish(clear=false) {
    setSaving(true);
    try {
      if(clear) {
        if(await confirm(t('ai.clearConfirm'),{ title:t('ai.clear') }) && dialog.current)onSave(null);
        return;
      }
      if(!valid || !mask || empty)return;
      // A box on this frame may not need DINO, while the group still does.
      if(!await requireMaskModels(!!recipe.target || !!recipe.overrides?.some(v=>v.target)))return;
      if(dialog.current)onSave(recipe);
    } catch(e) {requestError(e);}
    finally {setSaving(false);}
  }
  function run() {
    setError(undefined);
    if(batch.running){batch.pause();return;}
    preview.cancel();
    void batch.start();
  }

  useEffect(()=>{
    const el=dialog.current!;
    if(el.showModal)el.showModal();
    else el.setAttribute('open','');
    return ()=>el.close?.();
  },[]);
  // Commit a seek only after the thumb settles, not on every pointer event.
  useEffect(()=>{
    if(scrub===null)return;
    const timer=setTimeout(()=>move(scrub),120);
    return ()=>clearTimeout(timer);
  },[scrub,position,saving]);
  useEffect(()=>{if(!mask && brush)setTool('point');},[mask,brush]);

  const controls={point:CirclePlus, exclude:CircleMinus, box:BoxSelect, keep:Brush, remove:Eraser};
  function action(id:Tool,label:string) {
    const Icon=controls[id];
    return <button type="button" disabled={!enabled || (!mask && (id==='remove'||id==='keep'))}
        aria-label={label} title={label} aria-pressed={tool===id} onClick={()=>setTool(id)}>
      <Icon size={15}/><span>{label}</span></button>;
  }
  const status=viewError ? controlError(viewError) ?? t(pipelineErrorMessage(viewError)?.includes('已发生变化')?'ai.changed':'ai.readFailed') :
    error ?? (merged&&custom.error?t('ai.customError'):empty?t('ai.empty'):null);
  const hasDownload=transfer?.action==='download' && (batch.running || preview.busy || saving);
  const loading=preview.busy || (merged && custom.hasCustom && !custom.mask && !custom.error);

  return createPortal(<dialog ref={dialog} className="mask-editor ai-mask-editor" aria-label={t('ai.cut')}
    onCancel={e=>{e.preventDefault();onClose();}} onKeyDown={e=>{
      e.stopPropagation();
      if(e.target instanceof HTMLInputElement || e.target instanceof HTMLSelectElement)return;
      if(e.metaKey || e.ctrlKey) {
        const k=e.key.toLowerCase();
        if(k==='z' || k==='y'){e.preventDefault();undo(k==='y'||e.shiftKey);}
      } else if(e.key==='ArrowLeft'||e.key==='ArrowRight'){
        e.preventDefault();move(position+(e.key==='ArrowRight'?1:-1));
      }
    }}>
    <header>
      <Sparkles size={17}/><strong>{t('ai.cut')}</strong>
      {onSwitch && <div className="mask-preset">
        <select className="mask-role-select" value={role} disabled={!valid || saving || batch.running}
          aria-label={t('ai.correct')} onChange={()=>onSwitch(recipe)}>
          <option value="background">{t('inputs.backgroundMask')}</option>
          <option value="foreground">{t('inputs.foregroundMask')}</option>
        </select><ChevronDown size={14}/>
      </div>}
      <span className="mask-spacer"/>
      {initial && <button type="button" className="mask-clear" title={t('ai.clear')} aria-label={t('ai.clear')}
        disabled={saving || batch.running} onClick={()=>void finish(true)}><Trash2 size={15}/></button>}
      <button type="button" className="mask-accept" disabled={!enabled || !mask || empty || !valid}
        onClick={()=>void finish()}>{t('ai.complete')}</button>
      <span className="mask-divider"/>
      <button type="button" className="mask-cancel" onClick={onClose} aria-label={t('common.close')}><X size={17}/></button>
    </header>

    <div className="mask-options">
      <span className="mask-scope"><Layers size={15}/>{t(count>1?'ai.batch':'ai.picture')}</span>
      <div className="mask-preset">
        <select aria-label={t('ai.presets')} value={preset} disabled={batch.running || saving}
          onChange={e=>choose(e.currentTarget.value as Preset)}>
          <option value="subject">{t('ai.mainSubject')}</option>
          <option value="shadow">{t('ai.personShadows')}</option>
          <option value="sky">{t('ai.sky')}</option>
          <option value="custom">{t('ai.custom')}</option>
          {preset==='manual'&&<option value="manual">{t('ai.manual')}</option>}
        </select><ChevronDown size={14}/>
      </div>
      {preset==='custom' && <input className="mask-query" type="text" value={recipe.target??''}
        aria-label={t('ai.target')} placeholder={t('ai.keyword')} maxLength={96} disabled={batch.running || saving}
        onKeyDown={e=>{if(e.key==='Enter' && !e.nativeEvent.isComposing)void preview.generate();}}
        onChange={e=>{
          setError(undefined);
          group({...presetTarget('custom',foreground,material.panorama),target:e.currentTarget.value});
        }}/>}
      <span className="mask-spacer"/>
      {count>1 && <button type="button" className={'mask-batch'+(batch.complete?' finished':' mask-primary')}
        disabled={!batch.running && (saving || batch.complete || !valid || !viewReady)}
        onClick={run}>
        {batch.running?<Pause size={14}/>:!batch.complete&&<Sparkles size={14}/>}{batch.label}
      </button>}
    </div>
    <div className="mask-stage">
      {photo && <MaskCanvas photo={photo} frame={frame} projection={projection} mask={mask}
        locked={merged?custom.mask:undefined} remove={remove} target={target} strokes={recipe.strokes}
        tool={tool} radius={radius} enabled={enabled} onPrompt={value=>void prompt(value)}
        onBrush={lines=>edit({prompt:current.prompt,strokes:[...current.strokes,...lines]})}
        onError={setError} onRatio={ratio=>flag(remove?ratio<.05:ratio<.003||ratio>.995)} />}
      {viewError ? <button type="button" onClick={retry}>{t('ai.retry')}</button>
        : hasDownload ? <button type="button" onClick={()=>void pauseModel(transfer.id)}>
          {t('ai.download')} {Math.floor(100*transfer.received/transfer.total)}% · {t('parts.pause')}
        </button>
        : !viewReady || loading ? <span role="status">{t(viewReady?'ai.working':photo?'ai.aligning':'ai.loading')}</span>
        : enabled && !mask && ready(target) && (preview.pendingInstall || error) &&
          <button type="button" className="mask-generate"
            onClick={()=>{setError(undefined);void preview.generate();}}>{t('ai.preview')}</button>}
    </div>
    <MaskLegend insv={insv} expanded={expanded} toggleView={()=>setExpanded(v=>!v)}
      merged={merged} allowMerge={custom.hasCustom} toggleMerge={()=>setMerged(v=>!v)}/>
    {count>1 && <>
      <MaskFilmstrip loaded={loaded} material={material} position={position} count={count} onMove={move}
        marked={marked} corrected={corrected}/>
      <div className="mask-navigator">
        <button type="button" disabled={!position} aria-label={t('ai.prev')} onClick={()=>move(position-1)}>
          <ChevronLeft size={15}/></button>
        <input type="range" aria-label={t(video?'ai.scope':'ai.view')} min={0} max={count-1}
          value={scrub??position} onChange={e=>setScrub(e.currentTarget.valueAsNumber)}
          onPointerUp={e=>move(e.currentTarget.valueAsNumber)}/>
        <output>{(scrub??position)+1} / {count}{material.frames && ' · #'+material.frames[scrub??position]}</output>
        <button type="button" disabled={position===count-1} aria-label={t('ai.next')} onClick={()=>move(position+1)}>
          <ChevronRight size={15}/></button>
      </div>
    </>}
    <div className="mask-tools" role="group" aria-label={t('ai.local')}>
      <span className="mask-scope">{t(count===1?'ai.local':video?'ai.localFrame':'ai.localImage')}</span>
      {action('point',t('ai.choose'))}
      {action('box',t('ai.box'))}
      {(!!target.bounds || !!target.positive.length) && action('exclude',t('ai.exclude'))}
      <span className="mask-divider"/>
      {action('keep',t('ai.keep'))}
      {action('remove',t('ai.remove'))}
      {brush && <input type="range" min="25" max="1000" step="5" value={radius}
        aria-label={t('ai.size')} onChange={e=>setRadius(e.currentTarget.valueAsNumber)}/>}
      <button type="button" disabled={!enabled||!mask} aria-pressed={!!target.inverted!==!!recipe.inverted}
        title={t('ai.invert')} aria-label={t('ai.invert')} onClick={invert}><Contrast size={15}/><span>{t('ai.invert')}</span></button>
      <span className="mask-spacer"/>
      <button type="button" title={t('ai.undo')} aria-label={t('ai.undo')} disabled={!canUndo || !enabled}
        onClick={()=>undo(false)}><Undo2 size={16}/></button>
      <button type="button" title={t('ai.redo')} aria-label={t('ai.redo')} disabled={!canRedo || !enabled}
        onClick={()=>undo(true)}><Redo2 size={16}/></button>
      <button type="button" title={t('ai.resetFrame')} aria-label={t('ai.resetFrame')}
        disabled={!enabled||!corrected.has(frame)} onClick={()=>{setError(undefined);edit({strokes:[]});setTool('point');}}>
        <RotateCcw size={15}/></button>
    </div>
    {status ? <small className="mask-notice" role="alert">{status}</small> :
      marked.has(frame)?<small className="mask-notice">{t('ai.review')}</small>:
      current.prompt && count>1 && <small className="mask-notice">{t('ai.batchEdited')}</small>}
  </dialog>,document.body);
}
