import { useCallback, useEffect, useId, useRef, useState } from 'react';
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
  onRefresh?: () => void;
}

type Choice = { item: ReconstructionCandidate; label: string; adopt: boolean; revision: number; controlRevision: number };

function CameraPositions({ views }: { views: NonNullable<ReconstructionCandidate['registered']> }) {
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
  const label = t('candidate.cameras', { axes: 'XYZ'[x.axis] + 'XYZ'[y.axis] });
  return <>
    <small>{label}</small>
    <svg className="camera-positions" viewBox="0 0 280 112" role="img" aria-label={label}>
      {points.map(({ name, center }) => <circle key={name} r="1.8"
        cx={140 + (center[x.axis] - x.mid) * scale} cy={56 - (center[y.axis] - y.mid) * scale}>
        <title>{name}</title>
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

function CandidateDetails({ taskId, runId, revision, item }: {
  taskId: string; runId: string; revision: number; item: ReconstructionCandidate;
}) {
  const { t, formatNumber } = useI18n();
  const [open, setOpen] = useState(false);
  const [retry, setRetry] = useState(0);
  const [detail, setDetail] = useState<ReconstructionCandidate | null>();
  useEffect(() => {
    if (!open) return;
    let disposed = false;
    setDetail(undefined);
    void inspectReconstructionCandidate(taskId, runId, item.id, revision).then(next => {
      if (!disposed) setDetail(next?.id === item.id && next.revision === revision ? next : null);
    }).catch(() => { if (!disposed) setDetail(null); });
    return () => { disposed = true; };
  }, [open, taskId, runId, item.id, revision, retry]);
  const { overrides } = item;
  const { registered, unregistered } = detail ?? {};
  return <details onToggle={event => {
    setOpen(event.currentTarget.open);
    if (!event.currentTarget.open) setDetail(undefined);
  }}>
    <summary>{t('candidate.details')}</summary>
    {open && <>
      {overrides?.matching && <small>{t(`candidate.${overrides.matching}`)}</small>}
      {(['maxFeatures', 'maxResolution', 'trainingSteps', 'maxSplats'] as const).map(key => overrides?.[key] != null &&
        <small key={key}>{t(`candidate.${key}`)} {formatNumber(overrides[key])}</small>)}
      {detail === undefined && <small role="status">{t('candidate.loading')}</small>}
      {detail === null && <div role="alert">{t('candidate.inspectFailed')}{' '}
        <button type="button" onClick={() => setRetry(value => value + 1)}>{t('common.retry')}</button>
      </div>}
      {registered && registered.length > 0 && <>
        <CameraPositions views={registered} />
        <small>{t('result.registered')}</small>
        <ul tabIndex={0} aria-label={t('result.registered')}>{registered.map(view =>
          <li key={view.name}>{view.name} · {view.center.map(formatNumber).join(', ')}</li>)}</ul>
      </>}
      {unregistered && unregistered.length > 0 && <>
        <small>{t('candidate.unregistered')}</small>
        <ul tabIndex={0} aria-label={t('candidate.unregistered')}>{unregistered.map(name => <li key={name}>{name}</li>)}</ul>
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
export function ReconstructionCandidates({ taskId, runId, controlRevision, canDecide, onBusy, onRefresh }: Props) {
  const { t } = useI18n();
  const [list, setList] = useState<ReconstructionList | null>(null);
  const [choice, setChoice] = useState<Choice | null>(null);
  const [loading, setLoading] = useState(false);
  const [failed, setFailed] = useState(false);
  const [stale, setStale] = useState(false);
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
  }, [reload, controlRevision, canDecide]);
  if (!list) return null;
  const disabled = !canDecide || loading || stale || deciding.current;
  const confirm = async (target: Choice) => {
    if (deciding.current || disabled || target.revision !== list.revision || target.controlRevision !== controlRevision) return;
    deciding.current = true;
    setChoice(null);
    setFailed(false);
    onBusy(true);
    try {
      await decideReconstructionCandidate({ taskId, runId, candidateId: target.item.id,
        revision: target.revision, adopt: target.adopt, controlRevision: target.controlRevision });
    } catch {
      if (mounted.current) setFailed(true);
    } finally {
      onRefresh?.();
      if (mounted.current) await reload();
      deciding.current = false;
      onBusy(false);
    }
  };
  return <section className="reconstruction-candidates" aria-label={t('candidate.title')} aria-busy={loading || deciding.current}>
    <header><strong>{t('candidate.title')}</strong>
      <button type="button" className="refresh-action" aria-label={t('history.refresh')} title={t('history.refresh')}
        disabled={loading || deciding.current} onClick={() => { setFailed(false); void reload(); }}>
        <RotateCcw size={15} aria-hidden="true" />
      </button>
    </header>
    {(stale || failed) && <p role="alert">{t(stale ? 'candidate.refreshFailed' : 'candidate.failed')}</p>}
    {list.candidates.map(item => {
      const status = list.active === item.id ? 'active' : item.status;
      const label = item.overrides?.matching ? t(`candidate.${item.overrides.matching}`)
        : item.overrides?.maxFeatures ? `${t('candidate.maxFeatures')} ${item.overrides.maxFeatures}`
        : t('candidate.label');
      return <div key={item.id} className="candidate-row" data-candidate-id={item.id} data-status={status}>
        <div className="candidate-overview">
          <strong>{label}</strong>
          <span>{t(`candidate.${status}`)}</span>
          <CandidateStats item={item} />
        </div>
        {status === 'candidate' && <div className="candidate-actions">{(['adopt', 'reject'] as const).map(action =>
          <button key={action} type="button" disabled={disabled} data-candidate-action={action}
            aria-label={t(`candidate.${action}`) + ' ' + label}
            onClick={() => setChoice({ item, label, adopt: action === 'adopt', revision: list.revision, controlRevision })}>
            {t(`candidate.${action}`)}
          </button>)}</div>}
        <CandidateDetails key={list.revision} taskId={taskId} runId={runId} revision={list.revision} item={item} />
      </div>;
    })}
    {choice && !disabled && choice.controlRevision === controlRevision && <CandidateDecision choice={choice}
      onCancel={() => setChoice(null)} onConfirm={() => void confirm(choice)} />}
  </section>;
}
