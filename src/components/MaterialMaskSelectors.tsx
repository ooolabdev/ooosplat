import { Check, ChevronDown, Layers, WandSparkles, X } from 'lucide-react';
import { useCallback, useEffect, useId, useState, useRef, type ReactNode, type KeyboardEvent } from 'react';
import { createPortal } from 'react-dom';
import { useI18n } from '../i18n';
import type { InputSource, MaskRole, MaskSource, MaterialMasks } from '../types/inputs';
import { sourcePath } from '../types/inputs';
import { CustomMaskPreview } from './MaskPreview';
import { aiLayer, customLayer, assignAiMask, assignMaterialMask, effectiveMaterialMasks, maskSourceKey } from '../lib/materialMasks';
import { useViewportDropdown } from './useViewportDropdown';
import { MaskEditor, type PreviewSource } from './MaskEditor';
export { assignMaterialMask, effectiveMaterialMasks, maskSourceKey } from '../lib/materialMasks';

interface Props {
  material?: PreviewSource;
  saved?: MaterialMasks | null;
  sourceHasAlpha?: boolean | null;
  disabled?: boolean;
  readOnly?: boolean;
  onChange?: (selection: MaterialMasks) => void;
  onAdd?: (role: MaskRole, directory: boolean, path?: string) => Promise<InputSource | undefined> | void;
  extra?: (role: MaskRole) => ReactNode;
}

interface MaskOption {
  key: string;
  label: string;
  action?: 'files' | 'folder';
  title?: string;
}

function MaskDropdown({ id, label, hint, value, valueLabel, title, options, disabled, onChoose, extra }: {
  extra?: ReactNode;
  id: string;
  label: string;
  hint: string;
  value: string;
  valueLabel: string;
  title?: string;
  options: readonly MaskOption[];
  disabled: boolean;
  onChoose: (option: MaskOption) => void;
}) {
  const [open, setOpen] = useState(false);
  const { t } = useI18n();
  const [activeKey, setActiveKey] = useState<string | null>(null);
  const expanded = open && !disabled;
  const dismiss = useCallback(() => setOpen(false), []);
  const { trigger, popup, placement } = useViewportDropdown(expanded, dismiss, 172);
  const active = options.find(option => option.key === activeKey)
    ?? options.find(option => option.key === value) ?? options[0];
  const optionId = (option: MaskOption) => `${id}-option-${options.indexOf(option)}`;
  const activeOptionId = active ? optionId(active) : undefined;

  useEffect(() => { if (disabled) dismiss(); }, [disabled, dismiss]);
  useEffect(() => {
    if (expanded && placement && activeOptionId) document.getElementById(activeOptionId)?.scrollIntoView?.({ block: 'nearest' });
  }, [expanded, placement, activeOptionId]);

  const openMenu = () => {
    if (disabled) return;
    setActiveKey(options.find(option => option.key === value)?.key ?? options[0]?.key ?? null);
    setOpen(true);
  };
  const choose = (option: MaskOption) => {
    dismiss();
    trigger.current?.focus({ preventScroll: true });
    if (option.action || option.key !== value) onChoose(option);
  };
  const onKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
    if (disabled) return;
    if (event.key === 'Escape' && expanded) {
      event.preventDefault(); event.stopPropagation(); dismiss(); return;
    }
    if (event.key === 'Tab') { dismiss(); return; }
    if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      if (expanded && active) choose(active); else openMenu();
      return;
    }
    if (['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) {
      event.preventDefault();
      if (!expanded) openMenu();
      const index = expanded && active ? options.indexOf(active) : Math.max(0, options.findIndex(option => option.key === value));
      const next = event.key === 'Home' ? 0 : event.key === 'End' ? options.length - 1
        : !expanded ? index : event.key === 'ArrowDown' ? Math.min(index + 1, options.length - 1) : Math.max(index - 1, 0);
      setActiveKey(options[next]?.key ?? null);
    }
  };

  return <div className="material-mask-role">
    <div className="mask-role-header">
    <label className="material-mask-label capture-help" htmlFor={id} tabIndex={0} aria-describedby={id + '-hint'}>
      {label}
      <span role="tooltip" id={id + '-hint'} className="capture-help-tooltip">{hint}</span>
    </label>
    </div>
    <button ref={trigger} id={id} className="material-mask-trigger" type="button" role="combobox" aria-label={label}
      value={value} disabled={disabled} title={title} aria-describedby={id + '-value'}
      aria-haspopup="listbox" aria-expanded={expanded} aria-controls={expanded ? id + '-listbox' : undefined}
      aria-activedescendant={expanded && placement ? activeOptionId : undefined}
      onClick={() => { if (expanded) dismiss(); else openMenu(); }} onKeyDown={onKeyDown}
      onBlur={event => { if (event.relatedTarget instanceof Node && !popup.current?.contains(event.relatedTarget)) dismiss(); }}>
      <span id={id + '-value'} className="material-mask-value" title={title ?? valueLabel}>{valueLabel}</span>
      <span className="material-mask-arrow"><ChevronDown size={15} aria-hidden="true" /></span>
    </button>
    {extra}
    {expanded && placement && createPortal(<div ref={popup} id={id + '-listbox'} className="material-mask-menu" role="listbox" aria-label={label} style={placement}>
      {options.map(option => <div key={option.key} id={optionId(option)} role="option" aria-selected={!option.action && option.key === value}
          data-mask-key={option.key} title={option.title}
          className={`material-mask-option${active?.key === option.key ? ' active' : ''}`}
          onMouseDown={event => event.preventDefault()} onPointerEnter={() => setActiveKey(option.key)} onClick={() => choose(option)}>
          <span className="material-mask-option-name">{option.label}</span>
          <span className="material-mask-check">{!option.action && option.key === value && <Check size={15} aria-hidden="true" />}</span>
        </div>)}
    </div>, trigger.current?.closest("dialog") ?? document.body)}
  </div>;
}

/** The two layers are independently editable. A role may contain both. */
export function MaterialMaskSelectors(props: Props) {
  const { saved, sourceHasAlpha, disabled, readOnly, onChange, material } = props;
  const { t } = useI18n();
  const [panel, setPanel] = useState<{ kind: 'ai' | 'custom'; identity?: string; draft?: MaterialMasks; editing?: MaskRole }>();
  const selection = effectiveMaterialMasks(saved, sourceHasAlpha);
  const ai = !!(aiLayer(selection?.foreground) || aiLayer(selection?.background));
  const custom = !!(customLayer(selection?.foreground) || customLayer(selection?.background));
  const draft = panel?.draft ?? selection;
  const role = panel?.editing ?? (aiLayer(draft?.background) ? 'background' :
    aiLayer(draft?.foreground) || material?.panorama ? 'foreground' : 'background');
  // Old projects may have independently edited AI recipes in both roles.
  const bothAI = aiLayer(draft?.background) && aiLayer(draft?.foreground);
  const close = () => setPanel(undefined);
  const save = (next: MaterialMasks) => { close(); onChange?.(next); };
  const open = !!panel && !!selection && panel?.identity === material?.identity && !disabled && !readOnly;
  useEffect(() => { if (!open) setPanel(undefined); }, [open]);
  if (readOnly) return <CustomFields {...props} />;
  return <div className="material-mask-selectors mask-entries">
    {material && <button className="mask-ai-entry" type="button" disabled={disabled || !selection || !onChange}
      aria-haspopup="dialog" onClick={() => setPanel({ kind:'ai', identity:material.identity })}>
      <WandSparkles size={15}/><span>{t('ai.cut')}</span>{ai && <Check size={14} aria-label={t('ai.applied')}/>}
    </button>}
    <button className="mask-custom-entry" type="button" disabled={disabled || !selection || !onChange}
      aria-haspopup="dialog" onClick={() => setPanel({ kind:'custom', identity:material?.identity })}>
      <Layers size={15}/><span>{t('ai.masks')}</span>{custom && <Check size={14} aria-label={t('ai.applied')}/>}
    </button>
    {open && panel?.kind === 'ai' && material && draft &&
      <MaskEditor key={material.identity + ':' + role} material={material} role={role} source={draft[role]} selection={draft}
        onSwitch={bothAI ? recipe => setPanel({ ...panel, draft:assignAiMask(draft, role, recipe),
          editing:role === 'background' ? 'foreground' : 'background' }) : undefined}
        onClose={close} onSave={recipe => save(assignAiMask(draft, role, recipe))} />}
    {open && panel?.kind === 'custom' && selection &&
      <CustomEditor {...props} selection={selection} onClose={close} onSave={save}/>}
  </div>;
}

function CustomEditor({ selection, onSave, onClose, material, sourceHasAlpha, onAdd }: Props & {
  selection: MaterialMasks;
  onClose: () => void;
  onSave: (value: MaterialMasks) => void;
}) {
  const { t } = useI18n();
  const dialog = useRef<HTMLDialogElement>(null);
  const epoch = useRef(0);
  const [draft, setDraft] = useState(selection);
  const [pending, setPending] = useState(false);
  const [paths, setPaths] = useState({ background: '', foreground: '' });
  const [error, setError] = useState(false);
  useEffect(() => {
    const el = dialog.current!;
    if (el.showModal) el.showModal(); else el.open = true;
    return () => { epoch.current++; el.close?.(); };
  }, []);

  function change(next: MaterialMasks) {
    epoch.current++;
    setPending(false);
    setDraft(next);
    setError(false);
  }
  async function pick(role: MaskRole, directory: boolean, path?: string) {
    const token = ++epoch.current;
    setPending(true);
    setError(false);
    try {
      const source = await onAdd?.(role, directory, path);
      if (token !== epoch.current || !source) return;
      setDraft(prev => assignMaterialMask(prev, role, { kind:'external', source }));
      setPaths(prev => ({...prev, [role]:''}));
    } catch {
      if (token === epoch.current) setError(true);
    } finally {
      if (token === epoch.current) setPending(false);
    }
  }
  return createPortal(<dialog ref={dialog} className="mask-editor custom-mask-editor" aria-label={t('ai.masks')}
    onKeyDown={e => e.stopPropagation()} onCancel={e => { e.preventDefault(); onClose(); }}>
    <header>
      <Layers size={17}/><strong>{t('ai.masks')}</strong><span className="mask-spacer"/>
      <button type="button" className="mask-accept" disabled={pending || !!paths.background.trim() || !!paths.foreground.trim()}
        onClick={() => onSave(draft)}>{t('ai.complete')}</button>
      <span className="mask-divider"/>
      <button type="button" className="mask-cancel" onClick={onClose} aria-label={t('common.close')}><X size={17}/></button>
    </header>
    <CustomFields saved={draft} sourceHasAlpha={sourceHasAlpha} onChange={change}
      onAdd={onAdd ? (role,directory) => void pick(role,directory) : undefined}
      extra={role => {
        const bound = customLayer(draft[role]);
        const value = paths[role];
        const submit = () => void pick(role,false,value.trim().replace(/^"(.+)"$/, '$1'));
        return <div className="mask-path">
          {onAdd && <input aria-label={t(role==='background'?'inputs.backgroundMask':'inputs.foregroundMask') + ' · ' +t('ai.maskPath')}
            value={value} placeholder={bound?.kind === 'external' ? sourcePath(bound.source) : t('ai.maskPath')}
            disabled={pending} onChange={e => setPaths({...paths,[role]:e.target.value})}
            onKeyDown={e => { if (e.key==='Enter' && !e.nativeEvent.isComposing && value.trim()) submit(); }}/>}
          {value.trim() ? <button type="button" disabled={pending} onClick={submit} aria-label={t('ai.chooseMask')}><Check size={15}/></button>
            : bound && <button type="button" onClick={() => change(assignMaterialMask(draft,role,null))}
              aria-label={t('ai.removeLayer',{layer:t(role==='background'?'inputs.backgroundMask':'inputs.foregroundMask')})}><X size={14}/></button>}
        </div>;
      }}/>
    <small className="custom-note" role={error ? 'alert' : undefined}>{t(error?'inputs.maskPairing':'ai.masked')}</small>
    {material && <CustomMaskPreview material={material} selection={draft}/>}
  </dialog>,document.body);
}

function CustomFields({saved, sourceHasAlpha, disabled, readOnly, onChange, onAdd, extra}: Props) {
  const { t } = useI18n();
  const id = useId();
  const raw = effectiveMaterialMasks(saved, sourceHasAlpha);
  const selection = !raw || readOnly ? raw : {background:customLayer(raw.background),foreground:customLayer(raw.foreground)};
  const sources = new Map<string, MaskSource>();
  if (sourceHasAlpha === true || (saved && [saved.background, saved.foreground].map(customLayer).some(source => source?.kind === 'sourceAlpha'))) {
    sources.set('source-alpha', { kind: 'sourceAlpha' });
  }
  // Derive choices from the actual bindings. Once both roles release an
  // external source, adding it again requires an explicit file selection.
  for (const source of [selection?.background, selection?.foreground]) {
    if (source?.kind === 'external') sources.set(maskSourceKey(source), source);
  }
  const name = (source: MaskSource) => source.kind === 'sourceAlpha'
    ? t('inputs.sourceAlphaMask') : source.kind === 'combined' ? t('ai.cut') + ' + ' + t('ai.masks')
    : source.kind === 'ai' ? t('ai.cut')
    : (sourcePath(source.source).split(/[\\/]/).filter(Boolean).at(-1) ?? sourcePath(source.source));
  const options: MaskOption[] = [{ key: 'none', label: t('inputs.noMask') },
    ...[...sources].map(([key, source]) => ({ key, label: name(source), title: source.kind === 'external' ? sourcePath(source.source) : undefined }))];
  if (!readOnly && onAdd) {
    options.push({ key: 'add-files', label: t('inputs.files'), action: 'files' },
      { key: 'add-folder', label: t('inputs.folders'), action: 'folder' });
  }
  return <div className={'material-mask-selectors' + (readOnly ? ' read-only' : '')}>
    {(['background', 'foreground'] as const).map(role => {
      const label = t(role === 'background' ? 'inputs.backgroundMask' : 'inputs.foregroundMask');
      const hint = t(role === 'background' ? 'inputs.backgroundMaskHint' : 'inputs.foregroundMaskHint') + ' ' + t('inputs.maskPolarity');
      const source = selection?.[role];
      const controlId = id + '-' + role;
      return <MaskDropdown key={role} id={controlId} label={label} hint={hint}
          value={selection === undefined ? 'unknown' : source ? maskSourceKey(source) : 'none'}
          valueLabel={selection === undefined ? '—' : source ? name(source) : t('inputs.noMask')}
          extra={extra?.(role)}
          options={options} disabled={!!(disabled || readOnly || selection === undefined)}
          title={source?.kind === 'external' ? [
            sourcePath(source.source),
            ...(!readOnly && source.source.kind === 'video' && source.identity ? [t('inputs.maskVideoSelected')] : []),
          ].join('\n') : undefined}
          onChoose={option => {
            if (!selection || readOnly || disabled) return;
            if (option.action) {
              // The controlled value returns to its previous choice until
              // the owner completes the picker successfully.
              onAdd?.(role, option.action === 'folder');
            } else if (option.key === 'none' || sources.has(option.key)) {
              const all = effectiveMaterialMasks(saved, sourceHasAlpha);
              if (all) onChange?.(assignMaterialMask(all, role, sources.get(option.key) ?? null));
            }
          }} />;
    })}

  </div>;
}
