import { confirm } from '@tauri-apps/plugin-dialog';
import {
  BoxSelect, Brush, ChevronLeft, ChevronRight, CircleMinus, CirclePlus, Contrast,
  Eraser, Layers, Pause, Redo2, RotateCcw, Sparkles, Undo2, X,
} from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { localizePipelineMessage, useI18n } from '../i18n';
import { pipelineErrorMessage } from '../lib/pipelineError';
import { isTaskAdmissionConflict } from '../lib/taskAdmission';
import { pauseModel, requireMaskModels, useMaskModels } from '../lib/maskModels';
import { layerValidity, type MaskPixels } from './maskPainting';
import { aiLayer, assignAiLayers, targetKey } from '../lib/materialMasks';
import type { InputSource, MaskRecipe, MaskTarget, MaskRole, MaterialMasks } from '../types/inputs';
import type { GpuSelection } from '../types/pipeline';
import { MaskFilmstrip } from './MaskFilmstrip';
import { MaskCanvas, type Tool } from './MaskCanvas';
import { MaskLegend, mergedValidity, useCustomValidity } from './MaskPreview';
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
  selection: MaterialMasks;
  onClose: () => void;
  onSave: (selection: MaterialMasks) => void;
}

const presets = {
  background: ['subject'],
  foreground: ['shadow', 'sky', 'custom'],
} as const;
const presetLabels = { subject: 'ai.mainSubject', shadow: 'ai.personShadows', sky: 'ai.sky', custom: 'ai.custom' } as const;
type BatchPreset = keyof typeof presetLabels;

function useEditorLayer(material: PreviewSource, session: string, foreground: boolean, initial: MaskRecipe | null,
  frame: number, invalid: () => void, report: (error: unknown, failed?: number) => void) {
  const [configured, configure] = useState(!!initial);
  const [preset, setPreset] = useState<Preset>(() => initial ? presetOf(initial) : 'manual');
  const [flags, setFlags] = useState(new Map<number, string>());
  const editor = useMaskRecipe(initial, foreground, material.panorama, frame, invalid);
  const { recipe, current } = editor;
  const batch = useMaskBatch(material, session, recipe, foreground, report);
  const target = useMemo(() => targetOf(current.prompt ?? recipe, material.panorama),
    [current.prompt, recipe, material.panorama]);
  const remove = foreground !== !!target.inverted;
  // Old recipes can contain localized prompts. Do not silently discard them
  // when the user edits the other layer.
  const invalidTerm = foreground && preset === 'custom' && recipe.target !== initial?.target
    && !/[a-z]/i.test(recipe.target ?? '');
  const valid = !configured || (!invalidTerm && ready(recipe) && !recipe.overrides?.some(v => !ready(v)));
  const needsDino = configured && (!!recipe.target || !!recipe.overrides?.some(v => v.target));
  function clear() {
    configure(false);
    setPreset('manual');
    setFlags(new Map());
    batch.reset();
    editor.clear();
  }
  function choose(next: BatchPreset) {
    configure(true);
    setPreset(next);
    editor.group(presetTarget(next, foreground, material.panorama));
  }
  return { ...editor, batch, configured, configure, valid, target, remove, needsDino, flags, setFlags,
    preset, choose, clear, saved: configured ? recipe : null };
}

export function MaskEditor({ material, selection, onSave, onClose }: Props) {
  const { t, locale } = useI18n();
  const controlError = (error: unknown) => isTaskAdmissionConflict(error)
    ? localizePipelineMessage(locale, pipelineErrorMessage(error) ?? t('parts.busy')) : null;
  const dialog = useRef<HTMLDialogElement>(null);
  const [role, setRole] = useState<MaskRole>(() => aiLayer(selection.background) && !aiLayer(selection.foreground)
    ? 'background' : 'foreground');
  const foreground = role === 'foreground';
  const query = useRef<HTMLInputElement>(null);
  const [cache] = useState(() => new Map<string, MaskPixels>());
  const [mergeError, setMergeError] = useState(false);
  const [position,setPosition]=useState(0);
  const [scrub,setScrub]=useState<number|null>(null);
  const [error,setError]=useState<string>();
  const [saving,setSaving]=useState(false);
  const [expanded,setExpanded]=useState(false);
  const [merged,setMerged]=useState(true);
  const [tool,setTool]=useState<Tool>('point');
  const [radius,setRadius]=useState(230);
  const frame=material.frames?.[position]??position;
  const count=Math.max(1,material.frames?.length??material.count);
  const video=material.source.kind==='video';
  const insv=material.source.kind==='video' && /\.insv$/i.test(material.source.path);
  const brush=tool==='keep'||tool==='remove';
  const {photo,projection,session,ready:viewReady,error:viewError,retry,loaded}=useMaskView(material,frame,expanded);
  const custom=useCustomValidity(material,session,frame,selection,viewReady);
  const {transfer}=useMaskModels(false);
  const invalid = () => setError(t('ai.invalid'));
  const backgroundLayer = useEditorLayer(material, session, false, aiLayer(selection.background), frame, invalid, requestError);
  const foregroundLayer = useEditorLayer(material, session, true, aiLayer(selection.foreground), frame, invalid, requestError);
  const layer = foreground ? foregroundLayer : backgroundLayer;
  const other = foreground ? backgroundLayer : foregroundLayer;
  const { recipe, current, edit, step, group, canUndo, canRedo, target, remove, batch, flags, setFlags,
    preset, configured, valid } = layer;
  const enabled = viewReady && !saving && !batch.running && scrub === null;
  const mayEdit = enabled && (configured || count === 1);
  const canPredict = viewReady && scrub === null && !batch.running;
  // The host owns one inference slot per editor. Fetch the editable mask first,
  // then the other layer, sharing the bounded raw cache across tab switches.
  const preview = useMaskSelection(material, session, frame, target, foreground,
    canPredict && configured && valid, requestError, cache);
  const mask = viewReady && configured ? preview.mask : undefined;
  const empty = mask?.empty && !remove && !current.strokes.some(s => s.keep);
  const secondary = useMaskSelection(material, session, frame, other.target, !foreground,
    canPredict && other.configured && other.valid && (!configured || !!mask),
    () => setMergeError(true), cache);
  const otherMask = viewReady && other.configured && other.valid ? secondary.mask : undefined;
  const otherEmpty = otherMask?.empty && !other.remove && !other.current.strokes.some(s => s.keep);
  const locked = useMemo(() => {
    if (!merged) return;
    if (!otherMask) return custom.mask;
    const validity = layerValidity(otherMask, other.remove, other.recipe.strokes, frame);
    return custom.mask ? mergedValidity(validity, custom.mask) : validity;
  }, [merged, otherMask, other.remove, other.recipe.strokes, frame, custom.mask]);
  const canSave = enabled && valid && other.valid && (!configured || (!!mask && !empty))
    && (!other.configured || (!!otherMask && !otherEmpty));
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
    secondary.cancel();
    setMergeError(false);
    setPosition(to);
    setTool('point');
    setError(undefined);
  }
  function switchRole(next: MaskRole) {
    if (role === next || saving || batch.running) return;
    preview.cancel();
    secondary.cancel();
    setError(undefined);
    setMergeError(false);
    setTool('point');
    setRole(next);
  }
  function choose(next: BatchPreset) {
    if (configured && preset === next) return;
    preview.cancel();
    setError(undefined);
    setMergeError(false);
    setTool('point');
    layer.choose(next);
    if (next === 'custom') requestAnimationFrame(() => query.current?.focus());
  }
  function clear() {
    preview.cancel();
    layer.clear();
    setTool('point');
    setError(undefined);
    setMergeError(false);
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
    if (!configured) {
      layer.configure(true);
      group(next);
    } else edit({prompt:next,strokes:[]});
  }
  function invert() {
    setError(undefined);
    edit({prompt:{...target,inverted:!target.inverted},strokes:current.strokes.map(s=>({...s,keep:!s.keep}))});
  }
  async function finish() {
    if (!canSave) return;
    setSaving(true);
    try {
      // The active frame can use a box even though the other layer or
      // another frame still needs text detection. Check the entire draft.
      if ((configured || other.configured) &&
          !await requireMaskModels(layer.needsDino || other.needsDino)) return;
      if (dialog.current) onSave(assignAiLayers(selection, backgroundLayer.saved, foregroundLayer.saved));
    } catch(e) {requestError(e);}
    finally {setSaving(false);}
  }
  function run() {
    setError(undefined);
    if(batch.running){batch.pause();return;}
    preview.cancel();
    secondary.cancel();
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
    return <button type="button" disabled={!mayEdit || (!mask && (id==='remove'||id==='keep'))}
        aria-label={label} title={label} aria-pressed={tool===id} onClick={()=>setTool(id)}>
      <Icon size={15}/><span>{label}</span></button>;
  }
  const status=viewError ? controlError(viewError) ?? t(pipelineErrorMessage(viewError)?.includes('已发生变化')?'ai.changed':'ai.readFailed') :
    error ?? (merged && custom.error ? t('ai.customError') : empty ? t('ai.empty') :
      (other.configured && !otherMask && (mergeError || secondary.pendingInstall)) || otherEmpty ? t('ai.mergeError') : null);
  const hasDownload=transfer?.action==='download' && (batch.running || preview.busy || saving);
  const loading=preview.busy || secondary.busy || (merged && custom.hasCustom && !custom.mask && !custom.error);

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
      <span className="mask-spacer"/>
      <button type="button" className="mask-accept" disabled={!canSave}
        onClick={()=>void finish()}>{t('ai.complete')}</button>
      <span className="mask-divider"/>
      <button type="button" className="mask-cancel" onClick={onClose} aria-label={t('common.close')}><X size={17}/></button>
    </header>

    <div className="mask-roles" role="group" aria-label={t('ai.layers')}>
      {(['background', 'foreground'] as const).map(id => {
        const item = id === 'background' ? backgroundLayer : foregroundLayer;
        const label = t(id === 'background' ? 'inputs.backgroundMask' : 'inputs.foregroundMask');
        return <button type="button" key={id} data-mask-role={id} aria-pressed={id === role}
          disabled={saving || batch.running} onClick={() => switchRole(id)}>
          <strong>{label}</strong>
          <span data-configured={item.configured && item.valid}>
            {t(!item.configured ? 'ai.notSet' : item.valid ? 'ai.configured' : 'ai.needsTarget')}
          </span>
          <small>{t(id === 'background' ? 'ai.backgroundHint' : 'ai.foregroundHint')}</small>
        </button>;
      })}
    </div>
    <div className="mask-options">
      <span className="mask-scope"><Layers size={15}/>{t('ai.presets')}</span>
      <div className="mask-presets" role="group" aria-label={t('ai.presets')}>
        {presets[role].map(value => <button type="button" key={value} data-mask-preset={value}
          aria-pressed={configured && preset === value} disabled={batch.running || saving}
          onClick={() => choose(value)}>{t(presetLabels[value])}</button>)}
      </div>
      <button type="button" className="mask-clear" disabled={!configured || saving || batch.running}
        onClick={clear}>{t('ai.clearLayer')}</button>
      <span className="mask-spacer"/>
      {count>1 && <button type="button" className={'mask-batch'+(batch.complete?' finished':' mask-primary')}
        disabled={!batch.running && (saving || batch.complete || !configured || !valid || !viewReady)}
        onClick={run}>
        {batch.running?<Pause size={14}/>:!batch.complete&&<Sparkles size={14}/>}{batch.label}
      </button>}
    </div>
    {configured && preset === 'custom' && foreground && <label className="mask-object">
      {t('ai.target')}
      <input ref={query} className="mask-query" type="text" value={recipe.target ?? ''}
        aria-label={t('ai.target')} placeholder={t('ai.keyword')} maxLength={96} disabled={batch.running || saving}
        autoComplete="off" autoCapitalize="off" aria-invalid={!valid}
        onKeyDown={e=>{if(e.key==='Enter' && !e.nativeEvent.isComposing && valid)void preview.generate();}}
        onChange={e=>{
          setError(undefined);
          group({...presetTarget('custom',true,material.panorama),target:e.currentTarget.value});
        }}/>
    </label>}
    <div className="mask-stage">
      {photo && <MaskCanvas photo={photo} frame={frame} projection={projection} mask={mask}
        locked={locked} remove={remove} target={target} strokes={recipe.strokes}
        tool={tool} radius={radius} enabled={mayEdit} onPrompt={value=>void prompt(value)}
        onBrush={lines=>edit({prompt:current.prompt,strokes:[...current.strokes,...lines]})}
        onError={setError} onRatio={ratio=>flag(remove?ratio<.05:ratio<.003||ratio>.995)} />}
      {viewError ? <button type="button" onClick={retry}>{t('ai.retry')}</button>
        : hasDownload ? <button type="button" onClick={()=>void pauseModel(transfer.id)}>
          {t('ai.download')} {Math.floor(100*transfer.received/transfer.total)}% · {t('parts.pause')}
        </button>
        : !viewReady || loading ? <span role="status">{t(viewReady?'ai.working':photo?'ai.aligning':'ai.loading')}</span>
        : enabled && configured && valid && !mask && ready(target) && (preview.pendingInstall || error) &&
          <button type="button" className="mask-generate"
            onClick={()=>{setError(undefined);void preview.generate();}}>{t('ai.preview')}</button>}
    </div>
    <MaskLegend insv={insv} expanded={expanded} toggleView={()=>setExpanded(v=>!v)}
      merged={merged} allowMerge toggleMerge={()=>setMerged(v=>!v)}/>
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
      !configured && count > 1 ? <small className="mask-notice">{t('ai.pickPreset')}</small> :
      marked.has(frame)?<small className="mask-notice">{t('ai.review')}</small>:
      current.prompt && count>1 && <small className="mask-notice">{t('ai.batchEdited')}</small>}
  </dialog>,document.body);
}
