import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { RotateCcw } from 'lucide-react';
import { useI18n } from '../i18n';
import {
  decideReconstructionCandidate, inspectReconstructionCandidate, listReconstructionCandidates,
  type ReconstructionCandidate, type ReconstructionList,
} from '../lib/desktopControl';
import { useConfirmationDialog } from './DesktopControl';
import './ReconstructionCandidates.css';

interface Props {
  taskId: string;
  runId: string;
  controlRevision: number;
  canDecide: boolean;
  onBusy: (value: boolean) => void;
  onRefresh?: (adopted: boolean) => void;
  recovery?: boolean;
}

type Choice = { item: ReconstructionCandidate; label: string; adopt: boolean; revision: number; controlRevision: number };

function CameraPositions({ views, label }: { views: NonNullable<ReconstructionCandidate['registered']>; label: (name: string) => string }) {
  const { t } = useI18n();
  const points = views.filter(view => view.center?.length === 3 && view.center.every(Number.isFinite));
  if (!points.length) return null;
  // COLMAP coordinates have no fixed up axis. Show the widest two dimensions at equal scale.
  const [x, y] = [0, 1, 2].map(axis => {
    let min = Infinity, max = -Infinity;
    for (const { center } of points) { min = Math.min(min, center[axis]); max = Math.max(max, center[axis]); }
    return { axis, mid: (min + max) / 2, span: max - min };
  }).sort((a, b) => b.span - a.span);
  const scale = Math.min(266 / x.span, 98 / y.span, Number.MAX_VALUE);
  const title = t('candidate.cameras', { axes: 'XYZ'[x.axis] + 'XYZ'[y.axis] });
  return <>
    <small>{title}</small>
    <svg className="camera-positions" viewBox="0 0 280 112" role="img" aria-label={title}>
      {points.map(({ name, center }) => <circle key={name} r="1.8"
        cx={140 + (center[x.axis] - x.mid) * scale} cy={56 - (center[y.axis] - y.mid) * scale}>
        <title>{label(name)}</title>
      </circle>)}
    </svg>
  </>;
}

function CandidateStats({ item }: { item: ReconstructionCandidate }) {
  const { t, formatNumber } = useI18n();
  return <div className="candidate-stats">
    <span>{t('result.registered')} <b>{formatNumber(item.registeredImages)}/{formatNumber(item.inputImages)}</b></span>
    <span>{t('result.points')} <b>{formatNumber(item.points3D)}</b></span>
  </div>;
}

function CandidateDetails({ taskId, runId, revision, item, requestOpen, onValidity }: {
  taskId: string; runId: string; revision: number; item: ReconstructionCandidate;
  requestOpen?: number;
  onValidity: (id: string, revision: number, valid: boolean) => void;
}) {
  const { t, formatNumber } = useI18n();
  const [open, setOpen] = useState(false);
  const [retry, setRetry] = useState(0);
  const [detail, setDetail] = useState<ReconstructionCandidate | null>();
  const toggle = useRef<HTMLElement>(null);
  const handled = useRef(0);
  useLayoutEffect(() => {
    if (!requestOpen || requestOpen === handled.current) return;
    if (!open) { setOpen(true); return; }
    handled.current = requestOpen;
    toggle.current?.focus({ preventScroll: true });
    toggle.current?.scrollIntoView?.({ block: 'nearest' });
  }, [open, requestOpen]);
  useEffect(() => {
    if (!open || item.unavailableReason) return;
    let disposed = false;
    setDetail(undefined);
    const settle = (next: ReconstructionCandidate | null) => {
      if (disposed) return;
      setDetail(next);
      onValidity(item.id, revision, !!next);
    };
    void inspectReconstructionCandidate(taskId, runId, item.id, revision).then(next => {
      settle(next?.id === item.id && next.revision === revision ? next : null);
    }).catch(() => settle(null));
    return () => { disposed = true; };
  }, [open, taskId, runId, item.id, item.unavailableReason, revision, retry, onValidity]);
  const { overrides } = item;
  const current = detail?.revision === revision ? detail : undefined;
  const { registered, unregistered } = current ?? {};
  const label = (name: string) => (current?.sourceNames && Object.hasOwn(current.sourceNames, name)
    ? current.sourceNames[name] : undefined)
    ?? (/^(?:[^/]*\/)?(?:view|frame|image)[_-]?\d+\.[a-z0-9]+$/i.test(name)
      ? t('candidate.image') : name.split(/[\\/]/).pop() || t('candidate.image'));
  return <details open={open} onToggle={event => {
    if (event.currentTarget.open !== open) setOpen(event.currentTarget.open);
  }}>
    <summary ref={toggle} onClick={event => { event.preventDefault(); setOpen(value => !value); }}>
      {t('candidate.details')}
    </summary>
    {open && <>
      {item.correction && current && <small>{t('candidate.source')}: {label(item.correction.preparedView)}</small>}
      {overrides?.matching && <small>{t(`candidate.${overrides.matching}`)}</small>}
      {(['maxFeatures', 'maxResolution', 'trainingSteps', 'maxSplats'] as const).map(key => overrides?.[key] != null &&
        <small key={key}>{t(`candidate.${key}`)} {formatNumber(overrides[key])}</small>)}
      {item.unavailableReason && <small>{t('candidate.unavailable')}</small>}
      {!item.unavailableReason && detail === undefined && <small role="status">{t('candidate.loading')}</small>}
      {!item.unavailableReason && detail === null && <div role="alert">{t('candidate.inspectFailed')}{' '}
        <button type="button" onClick={() => setRetry(value => value + 1)}>{t('common.retry')}</button>
      </div>}
      {registered && registered.length > 0 && <>
        <CameraPositions views={registered} label={label} />
        <small>{t('result.registered')}</small>
        <ul tabIndex={0} aria-label={t('result.registered')}>{registered.map(view =>
          <li key={view.name}>{label(view.name)} · {view.center.map(formatNumber).join(', ')}</li>)}</ul>
      </>}
      {unregistered && unregistered.length > 0 && <>
        <small>{t('candidate.unregistered')}</small>
        <ul tabIndex={0} aria-label={t('candidate.unregistered')}>{unregistered.map(name => <li key={name}>{label(name)}</li>)}</ul>
      </>}
    </>}
  </details>;
}

function CandidateDecision({ choice, onCancel, onConfirm }: {
  choice: Choice; onCancel: () => void; onConfirm: () => void;
}) {
  const { t } = useI18n();
  const ref = useConfirmationDialog();
  const title = useId(), hint = useId();
  return <dialog ref={ref} role="dialog" aria-modal="true" aria-labelledby={title} aria-describedby={hint}
    className="desktop-confirm candidate-decision" onCancel={event => { event.preventDefault(); onCancel(); }}>
    <h2 id={title}>{t(choice.adopt ? 'candidate.adoptTitle' : 'candidate.rejectTitle')}</h2>
    <strong>{choice.label}</strong>
    <CandidateStats item={choice.item} />
    <p id={hint}>{t(choice.adopt ? 'candidate.adoptHint' : 'candidate.rejectHint')}</p>
    <footer>
      <button type="button" onClick={onCancel}>{t('common.cancel')}</button>
      <button type="button" data-confirm-candidate="" className={choice.adopt ? undefined : 'takeover-stop'}
        onClick={onConfirm}>{t(choice.adopt ? 'candidate.adopt' : 'candidate.reject')}</button>
    </footer>
  </dialog>;
}

/** Lists are scoped to one waiting run. A decision never submits a continuation. */
export function ReconstructionCandidates({ taskId, runId, controlRevision, canDecide, onBusy, onRefresh, recovery }: Props) {
  const { t } = useI18n();
  const [list, setList] = useState<ReconstructionList | null>(null);
  const [choice, setChoice] = useState<Choice | null>(null);
  const [loading, setLoading] = useState(false);
  const [failed, setFailed] = useState(false);
  const [stale, setStale] = useState(false);
  const [target, setTarget] = useState<{ id: string; tick: number } | null>(null);
  const [invalid, setInvalid] = useState<Record<string, number>>({});
  const onValidity = useCallback((id: string, version: number, valid: boolean) => {
    // A late inspection may invalidate an already open confirmation. Never
    // leave that choice armed while the user retries the inspection.
    if (!valid) setChoice(old => old?.adopt && old.item.id === id && old.revision === version ? null : old);
    setInvalid(old => {
      if (valid === (old[id] !== version)) return old;
      const updated = { ...old };
      if (valid) delete updated[id]; else updated[id] = version;
      return updated;
    });
  }, []);
  const request = useRef(0);
  const deciding = useRef(false);
  const mounted = useRef(false);
  const reload = useCallback(async () => {
    const sequence = ++request.current;
    setLoading(true);
    setChoice(null);
    try {
      const result = await listReconstructionCandidates(taskId, runId);
      if (sequence !== request.current) return;
      setList(result?.candidates?.length && Number.isSafeInteger(result.revision) ? result : null);
      setStale(false);
    } catch {
      // Older clients and unsupported inputs have no candidate capability.
      if (sequence === request.current) setStale(true);
    } finally {
      if (sequence === request.current) setLoading(false);
    }
  }, [taskId, runId]);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; request.current++; };
  }, []);
  useEffect(() => {
    if (!deciding.current) void reload();
  }, [reload, controlRevision, canDecide, recovery]);
  if (!list) return null;
  const disabled = !canDecide || loading || stale || deciding.current;
  const confirm = async (target: Choice) => {
    if (target.adopt && unavailable(target.item)) return;
    if (deciding.current || disabled || target.revision !== list.revision || target.controlRevision !== controlRevision) return;
    deciding.current = true;
    setChoice(null);
    setFailed(false);
    onBusy(true);
    let adopted = false;
    try {
      await decideReconstructionCandidate({ taskId, runId, candidateId: target.item.id,
        revision: target.revision, adopt: target.adopt, controlRevision: target.controlRevision });
      adopted = target.adopt;
      setTarget(null);
    } catch {
      if (mounted.current) setFailed(true);
    } finally {
      onRefresh?.(adopted);
      if (mounted.current) await reload();
      deciding.current = false;
      onBusy(false);
    }
  };
  // Pin the navigation intent to the version visible when the user clicked.
  const unavailable = (item: ReconstructionCandidate) =>
    !!item.unavailableReason || invalid[item.id] === list.revision;
  const alternatives = list.candidates.filter(item => item.id !== list.active
    && item.status === 'candidate' && !unavailable(item));
  const targetGone = !!target && !loading && !alternatives.some(item => item.id === target.id);
  const original = list.candidates[0];
  const labelOf = (item: ReconstructionCandidate) => {
    if (item.id === original.id) return t('candidate.original');
    if (item.correction) return t(item.correction.foreground ? 'candidate.foreground' : 'candidate.background');
    const count = item.overrides?.maxFeatures, base = original.overrides?.maxFeatures;
    if (count != null && base != null && count !== base) {
      return t(count > base ? 'candidate.moreFeatures' : 'candidate.fewerFeatures');
    }
    if (item.overrides?.matching !== original.overrides?.matching) return t('candidate.changeMatching');
    return t('candidate.label');
  };
  return <section className="reconstruction-candidates" aria-label={t('candidate.title')} aria-busy={loading || deciding.current}>
    <header><strong>{t('candidate.title')}</strong>
      <button type="button" className="refresh-action" aria-label={t('history.refresh')} title={t('history.refresh')}
        disabled={loading || deciding.current} onClick={() => { setFailed(false); void reload(); }}>
        <RotateCcw size={15} aria-hidden="true" />
      </button>
    </header>
    {recovery && (alternatives.length > 0 || target) &&
      <button type="button" className="recovery-action" disabled={deciding.current || stale || !alternatives.length}
        onClick={() => setTarget(old => ({ id: alternatives[0].id, tick: (old?.tick ?? 0) + 1 }))}>
        {t('history.checkVersions')}
      </button>}
    {(stale || failed || targetGone) && <p role="alert">{t(stale ? 'candidate.refreshFailed'
      : targetGone ? 'candidate.targetGone' : 'candidate.failed')}</p>}
    {list.candidates.map(item => {
      const status = list.active === item.id ? 'active' : item.status;
      const label = labelOf(item);
      const blocked = unavailable(item);
      return <div key={item.id} className="candidate-row" data-candidate-id={item.id} data-status={status}>
        <div className="candidate-overview">
          <strong>{label}</strong>
          <span>{blocked ? t('candidate.unavailable') : t(`candidate.${status}`)}</span>
          <CandidateStats item={item} />
        </div>
        {status === 'candidate' && <div className="candidate-actions">{(['adopt', 'reject'] as const).map(action =>
          <button key={action} type="button" disabled={disabled || (blocked && action === 'adopt')} data-candidate-action={action}
            aria-label={t(`candidate.${action}`) + ' ' + label}
            onClick={() => setChoice({ item, label, adopt: action === 'adopt', revision: list.revision, controlRevision })}>
            {t(`candidate.${action}`)}
          </button>)}</div>}
        <CandidateDetails taskId={taskId} runId={runId} revision={list.revision} item={item}
          onValidity={onValidity}
          requestOpen={recovery && !loading && !stale && !targetGone && target?.id === item.id ? target.tick : undefined} />
      </div>;
    })}
    {choice && !disabled && choice.controlRevision === controlRevision && <CandidateDecision choice={choice}
      onCancel={() => setChoice(null)} onConfirm={() => void confirm(choice)} />}
  </section>;
}
