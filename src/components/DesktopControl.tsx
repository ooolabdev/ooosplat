import { useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { Bot, CheckCheck, CircleAlert, MousePointer2, Square } from 'lucide-react';
import { sameDesktopTarget, type DesktopControl } from '../app/useDesktopControl';
import type { ExecutionRecord } from '../app/executionHistory';
import { taskStageLabels, taskStatusLabel } from '../app/taskPresentation';
import type { DesktopSnapshot } from '../lib/desktopControl';
import { getAgentIntegrations, needsAgentSetup, type AgentIntegrations } from '../lib/agentConnections';
import { useI18n, type TranslationKey } from '../i18n';
import './DesktopControl.css';

interface Props {
  control: DesktopControl;
  active: ExecutionRecord | null;
}

const kindKeys: Record<string, TranslationKey> = {
  generation: 'history.generate', generate: 'history.generate', reshoot: 'project.reshoot',
  resume: 'project.continue', continue: 'project.continue', retry: 'common.retry',
  extract: 'history.extract', process: 'history.process', mask: 'history.mask', geometry: 'history.geometry',
  sfm: 'stage.reconstruction', 'sfm features': 'stage.features', 'sfm match': 'stage.matching', 'sfm map': 'stage.reconstruction',
  features: 'stage.features', match: 'stage.matching', map: 'stage.reconstruction',
  train: 'stage.training', training: 'stage.training', render: 'history.render', export: 'history.export',
  candidate: 'candidate.title', adopt: 'candidate.adopt', reject: 'candidate.reject', import: 'import.title',
  exportHtml: 'history.export', exportVideo: 'history.export', adoptModel: 'history.adoptModel', rejectModel: 'history.rejectModel',
  project: 'history.newProject', delete: 'project.delete',
};

const stepStates: Record<string, TranslationKey> = {
  extract: 'history.extracted', mask: 'history.masked', sfm: 'history.mapped', map: 'history.mapped',
  match: 'history.matched', features: 'history.featuresReady', geometry: 'history.geometryReady',
  training: 'history.candidate', rejectModel: 'history.rejected',
};

export function useExecutionLabels() {
  const { t, locale } = useI18n();
  const status = (value: ExecutionRecord['status'] | 'unknown', awaitingAgent = false) => value == null || value === 'unknown'
    ? t('history.unknown') : value === 'preparing' ? t('task.preparing') : taskStatusLabel(locale, value, awaitingAgent);
  const parts = (item: ExecutionRecord) => {
    const kind = Object.hasOwn(kindKeys, item.kind) ? t(kindKeys[item.kind]) : item.kind;
    const extra = item.summary !== item.kind && item.summary !== kind ? item.summary : '';
    const source = item.agentCreated ? 'Agent' : '';
    const name = extra && (item.kind || item.summary !== item.taskId) ? extra : '';
    return { source, kind: kind || t('control.current'), name };
  };
  const title = (item: ExecutionRecord) => {
    const { source, kind, name } = parts(item);
    return [source, kind, name].filter(Boolean).join(' · ');
  };
  const progress = (item: ExecutionRecord) => item.progress != null && Number.isFinite(item.progress)
    ? `${Math.min(item.status === 'completed' ? 100 : 99.9, Math.max(0, item.progress)).toFixed(1)}%` : '';
  const stepStatus = (item?: ExecutionRecord) => !item ? t('history.stepNew')
    : item.status === 'completed' ? t(stepStates[item.kind] ?? 'history.stepNew') : status(item.status);
  return { parts, title, status, progress, stepStatus };
}

function useControlDescription({ control, active }: Props) {
  const { t } = useI18n();
  const labels = useExecutionLabels();
  const { snapshot, pending } = control;
  const connection = snapshot?.agent && !control.syncFailed
    ? snapshot.connected ? 'connected' : snapshot.offline ? 'offline' : 'waiting' : null;
  const stopping = pending === 'stop' || pending === 'exit' || active?.status === 'cancelling';
  const stage = active?.status === 'running' && active.stage;
  const step = stopping ? t('control.stopping') : snapshot?.settling ? t('control.finishing')
    : stage && Object.hasOwn(taskStageLabels, stage) ? t(taskStageLabels[stage])
    : active?.status ? labels.status(active.status) : '';
  const title = active ? labels.title(active) : '';
  const label = connection ? t(`control.${connection}`) : '';
  return { title, stopping, step, connection, label, description: [title, label, step].filter(Boolean).join(' · ') };
}

export function DesktopControlToggle({ control, active, settingsOpen, onAgentSetup }: Props & {
  settingsOpen: boolean;
  onAgentSetup: (data: AgentIntegrations | null) => void;
}) {
  const { t, locale } = useI18n();
  const { snapshot, syncFailed, pending } = control;
  const { connection, label, description } = useControlDescription({ control, active });
  const [takeover, setTakeover] = useState<DesktopSnapshot | null>(null);
  const [checking, setChecking] = useState(false);
  const setupRead = useRef<Promise<AgentIntegrations> | null>(null);
  const root = useRef<HTMLDivElement>(null);
  const manual = useRef<HTMLButtonElement>(null);
  const agent = useRef<HTMLButtonElement>(null);
  const descriptionId = useId();
  const choicesId = useId();
  const blocked = !control.enabled || !snapshot || snapshot.ready === false || syncFailed || !!pending
    || snapshot.settling || control.closeRequested || settingsOpen;
  const confirm = snapshot?.agent && snapshot.active != null;
  const open = takeover && snapshot && !blocked && sameDesktopTarget(takeover, snapshot);
  // A read started for one control revision or run must never grant a later one.
  useLayoutEffect(() => {
    setChecking(false);
    return () => { setupRead.current = null; };
  }, [blocked, snapshot?.agent, snapshot?.revision, snapshot?.active, snapshot?.activeRunId]);
  useEffect(() => {
    if (!takeover) return;
    if (!open) { setTakeover(null); return; }
    const outside = (event: PointerEvent) => {
      if (!root.current?.contains(event.target as Node)) setTakeover(null);
    };
    document.addEventListener('pointerdown', outside);
    return () => document.removeEventListener('pointerdown', outside);
  }, [open, takeover]);
  if (!control.enabled) return null;

  const dismiss = () => {
    setTakeover(null);
    manual.current?.focus({ preventScroll: true });
  };
  const choose = async (next: boolean) => {
    if (blocked || !snapshot) return;
    if (next === snapshot.agent) {
      setupRead.current = null;
      setChecking(false);
      setTakeover(null);
      return;
    }
    if (!next && confirm) { setTakeover(snapshot); return; }
    if (next) {
      if (setupRead.current) return;
      const read = getAgentIntegrations();
      setupRead.current = read;
      setChecking(true);
      const data = await read.catch(() => null);
      if (setupRead.current !== read) return;
      setupRead.current = null;
      setChecking(false);
      if (!data || needsAgentSetup(data)) { onAgentSetup(data); return; }
    }
    void control.change(snapshot, next);
  };
  const take = (stop: boolean) => {
    if (!open || !takeover) return;
    dismiss();
    void control.change(takeover, false, stop);
  };
  return <div ref={root} className="desktop-control" data-tauri-drag-region="false"
    onBlur={event => { if (event.relatedTarget && !event.currentTarget.contains(event.relatedTarget)) setTakeover(null); }}
    onKeyDown={event => {
      if (event.key === 'Escape' && open) { event.preventDefault(); event.stopPropagation(); dismiss(); }
      if (event.target !== manual.current && event.target !== agent.current) return;
      if (['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) {
        event.preventDefault();
        const toManual = event.key === 'Home' || (event.key !== 'End' && event.target === agent.current);
        (toManual ? manual : agent).current?.focus();
      }
    }}>
    {connection && <span className="desktop-agent-connection" role="status" data-agent-connection={connection}>
      {connection === 'offline' ? (locale === 'zh-CN' ? 'Agent 已断开' : 'Agent disconnected') : label}
    </span>}
    <div className="control-pair workspace-switch" role="group" aria-label={t('control.title')} aria-describedby={descriptionId}
      aria-busy={checking || pending === 'change'}>
      <button type="button" ref={manual} aria-label={t('control.manual')} aria-pressed={snapshot?.agent === false} aria-disabled={blocked}
        data-hint={t('control.manual')}
        aria-expanded={confirm ? Boolean(open) : undefined} aria-controls={open ? choicesId : undefined}
        aria-haspopup={confirm ? 'dialog' : undefined} onClick={() => void choose(false)}>
        <MousePointer2 size={15} aria-hidden="true" />
      </button>
      <button type="button" ref={agent} aria-label={t('control.agent')} aria-pressed={snapshot?.agent === true} aria-disabled={blocked || checking}
        data-hint={t('control.agent')}
        onClick={() => void choose(true)}>
        <Bot size={16} aria-hidden="true" />
      </button>
    </div>
    <span id={descriptionId} className="visually-hidden">{syncFailed ? t('control.syncError') : description}</span>
    {open && <div className="takeover-choices" id={choicesId} role="dialog" aria-label={t('control.manual')}>
      <strong>{locale === 'zh-CN' ? '如何接管当前任务？' : 'Take back control'}</strong>
      <p>{active && (active.summary !== active.kind && active.kind ? active.summary : description)}</p>
      <button type="button" autoFocus onClick={() => take(false)}>
        <CheckCheck size={16} aria-hidden="true" />{t('control.finishAndTake')}
      </button>
      <button type="button" className="takeover-stop" onClick={() => take(true)}>
        <Square size={13} aria-hidden="true" />{t('control.stopAndTake')}
      </button>
      <button type="button" className="takeover-cancel" onClick={dismiss}>{t('common.cancel')}</button>
    </div>}
  </div>;
}

export function DesktopControlIssue({ control }: Pick<Props, 'control'>) {
  const { t } = useI18n();
  const { failure, syncFailed } = control;
  const issue = syncFailed ? t('control.syncError') : failure === 'change' ? t('control.changeError')
    : failure === 'stop' ? t('control.stopError') : '';
  return issue ? <div className="inline-error desktop-issue" role="alert">
    <CircleAlert size={15} aria-hidden="true" />{issue}
  </div> : null;
}
/** Always put keyboard focus on the non-destructive action first. */
export function useConfirmationDialog() {
  const dialog = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const element = dialog.current;
    if (!element) return;
    if (element.showModal) element.showModal();
    else element.setAttribute('open', '');
    element.querySelector('button')?.focus();
    return () => element.close?.();
  }, []);
  return dialog;
}

/** Native close requests are vetoed by the host until it has reaped the active work. */
export function DesktopExitDialog({ control, active }: Props) {
  const { t } = useI18n();
  const { description } = useControlDescription({ control, active });
  const dialog = useConfirmationDialog();
  const titleId = useId();
  const hintId = useId();
  const busy = !!control.pending;
  return <dialog ref={dialog} role="dialog" className="desktop-confirm desktop-exit" aria-modal="true"
    aria-labelledby={titleId} aria-describedby={hintId}
    onCancel={event => { event.preventDefault(); if (!busy) control.stay(); }}>
    <h2 id={titleId}>{t('control.exitTitle')}</h2>
    <p id={hintId}>{t('control.exitHint')}</p>
    {description && <p role="status">{description}</p>}
    {control.pending !== 'exit' && (control.syncFailed || control.failure === 'exit' || control.closeChanged) &&
      <p role="alert">{t(control.syncFailed ? 'control.syncError' : 'control.exitError')}</p>}
    <footer>
      <button type="button" disabled={busy} onClick={control.stay}>{t('control.stay')}</button>
      {(control.syncFailed || control.closeChanged) && control.pending !== 'exit'
        ? <button type="button" disabled={busy} onClick={() => void control.refreshCloseTarget()}>{t('history.refresh')}</button>
        : <button type="button" className="takeover-stop" disabled={busy || !control.closeTarget} onClick={() => void control.exit()}>
          {t(control.pending === 'exit' ? 'control.stopping' : 'control.exit')}
        </button>}
    </footer>
  </dialog>;
}
