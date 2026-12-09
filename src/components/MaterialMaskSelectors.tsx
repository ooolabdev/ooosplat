import { Check, ChevronDown } from 'lucide-react';
import { useCallback, useEffect, useId, useState, type KeyboardEvent } from 'react';
import { createPortal } from 'react-dom';
import { useI18n } from '../i18n';
import type { MaskRole, MaskSource, MaterialMasks } from '../types/inputs';
import { sourcePath } from '../types/inputs';
import { assignMaterialMask, effectiveMaterialMasks, maskSourceKey } from '../lib/materialMasks';
import { useViewportDropdown } from './useViewportDropdown';
export { assignMaterialMask, effectiveMaterialMasks, maskSourceKey } from '../lib/materialMasks';

interface Props {
  saved?: MaterialMasks | null;
  sourceHasAlpha?: boolean | null;
  disabled?: boolean;
  readOnly?: boolean;
  onChange?: (selection: MaterialMasks) => void;
  onAdd?: (role: MaskRole, directory: boolean) => void;
}

interface MaskOption {
  key: string;
  label: string;
  action?: 'files' | 'folder';
  title?: string;
}

function MaskDropdown({ id, label, hint, value, valueLabel, title, options, disabled, onChoose }: {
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
    <label className="material-mask-label capture-help" htmlFor={id} tabIndex={0} aria-describedby={id + '-hint'}>
      {label}
      <span role="tooltip" id={id + '-hint'} className="capture-help-tooltip">{hint}</span>
    </label>
    <button ref={trigger} id={id} className="material-mask-trigger" type="button" role="combobox" aria-label={label}
      value={value} disabled={disabled} title={title} aria-describedby={id + '-value'}
      aria-haspopup="listbox" aria-expanded={expanded} aria-controls={expanded ? id + '-listbox' : undefined}
      aria-activedescendant={expanded && placement ? activeOptionId : undefined}
      onClick={() => { if (expanded) dismiss(); else openMenu(); }} onKeyDown={onKeyDown}
      onBlur={event => { if (event.relatedTarget instanceof Node && !popup.current?.contains(event.relatedTarget)) dismiss(); }}>
      <span id={id + '-value'} className="material-mask-value" title={title ?? valueLabel}>{valueLabel}</span>
      <span className="material-mask-arrow"><ChevronDown size={15} aria-hidden="true" /></span>
    </button>
    {expanded && placement && createPortal(<div ref={popup} id={id + '-listbox'} className="material-mask-menu" role="listbox" aria-label={label} style={placement}>
      {options.map(option => <div key={option.key} id={optionId(option)} role="option" aria-selected={!option.action && option.key === value}
          data-mask-key={option.key} title={option.title}
          className={`material-mask-option${active?.key === option.key ? ' active' : ''}`}
          onMouseDown={event => event.preventDefault()} onPointerEnter={() => setActiveKey(option.key)} onClick={() => choose(option)}>
          <span className="material-mask-option-name">{option.label}</span>
          <span className="material-mask-check">{!option.action && option.key === value && <Check size={15} aria-hidden="true" />}</span>
        </div>)}
    </div>, document.body)}
  </div>;
}

/** Shared editable/read-only controls. Only the binding owner chooses files or
 * mutates the draft; the component itself has no filesystem side effects. */
export function MaterialMaskSelectors({
  saved, sourceHasAlpha, disabled, readOnly, onChange, onAdd,
}: Props) {
  const { t } = useI18n();
  const id = useId();
  const selection = effectiveMaterialMasks(saved, sourceHasAlpha);
  const sources = new Map<string, MaskSource>();
  if (sourceHasAlpha === true || (saved && [saved.background, saved.foreground].some(source => source?.kind === 'sourceAlpha'))) {
    sources.set('source-alpha', { kind: 'sourceAlpha' });
  }
  // Derive choices from the actual bindings. Once both roles release an
  // external source, adding it again requires an explicit file selection.
  for (const source of [selection?.background, selection?.foreground]) {
    if (source?.kind === 'external') sources.set(maskSourceKey(source), source);
  }
  const name = (source: MaskSource) => source.kind === 'sourceAlpha'
    ? t('inputs.sourceAlphaMask')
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
              onChange?.(assignMaterialMask(selection, role, sources.get(option.key) ?? null));
            }
          }} />;
    })}
  </div>;
}
