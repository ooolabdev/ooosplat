import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { Bot, ChevronRight, Eye, MapPin } from 'lucide-react';
import { trainingHistory, type TrainingSource } from '../app/trainingHistory';
import type { ExecutionRecord } from '../app/executionHistory';
import type { TimelineStep } from '../app/stepTimeline';
import { taskBasename, taskFormatBytes, taskStageLabels } from '../app/taskPresentation';
import { localizePipelineMessage, useI18n } from '../i18n';
import { decideProjectStep, projectStepResults, type StepResult } from '../lib/desktopControl';
import { displayPath } from '../lib/displayPath';
import { pipelineErrorMessage } from '../lib/pipelineError';
import { useConfirmationDialog, useExecutionLabels } from './DesktopControl';
import { StepFacts } from './StepFacts';
import './TaskHistory.css';

type Decision = Parameters<typeof decideProjectStep>[0];
interface Confirmation { request: Decision; label: string }
function VersionConfirmation({ confirmation, onClose, onConfirm, busy }: {
  confirmation: Confirmation; onClose: () => void; onConfirm: () => void; busy: boolean;
}) {
  const { request: decision, label } = confirmation;
  const { t } = useI18n();
  const dialog = useConfirmationDialog();
  return <dialog ref={dialog} className="step-confirm" aria-labelledby="version-name version-note" onCancel={event => {
    event.preventDefault();
    if (!busy) onClose();
  }}>
    <strong id="version-name">{label}</strong>
    <p id="version-note">{t(decision.adopt ? 'history.adoptPrompt' : 'history.rejectPrompt')}</p>
    <div><button type="button" disabled={busy} onClick={onClose}>{t('common.cancel')}</button>
      <button className="step-primary" type="button" disabled={busy} onClick={onConfirm}>
        {t(decision.adopt ? 'history.useModel' : 'candidate.reject')}
      </button></div>
  </dialog>;
}

export interface ProjectHistoryProps {
  projectId?: string | null;
  records: ExecutionRecord[];
  active: ExecutionRecord | null;
  currentRun?: string | null;
  revision?: number;
  canDecide: boolean;
  hasModel: boolean;
  customTraining?: boolean;
  retrained?: boolean;
  engineSummary?: string;
  onPreview?: (historyArtifactId?: string) => void;
  onLocateModel?: () => void;
  onCheckOutput?: () => void;
  onRetrain?: (source: TrainingSource, record: ExecutionRecord, parameters?: TimelineStep['parameters']) => void;
  onContinue?: (source: TrainingSource, record: ExecutionRecord, sfm?: ExecutionRecord | null, training?: ExecutionRecord | null) => void;
  onCancel?: () => void;
  onRefresh: () => void;
}


function formatOf(record: ExecutionRecord) {
  const format = record.format ?? (record.kind.startsWith('export') ? record.summary : '');
  if (['compressedPly', 'compressed-ply', 'Compressed PLY'].includes(format)) return 'compressed';
  return /^(ply|spz|sog|html|mp4|png|jpeg|jpg)$/i.test(format) ? format.toUpperCase() : '';
}

export function useStepLabels(video = false) {
  const { t, locale, formatDate } = useI18n();
  const labels = useExecutionLabels();
  const title = (step: TimelineStep) => {
    const { record, stage } = step;
    if (step.frameRole === 'preparation') return t('stage.frames');
    if (stage === 'imported') return t('inputs.imported');
    if (stage === 'masks') return t('step.mask');
    if (stage === 'extract' || (stage === 'extractingFrames' && (record?.inputType ?? (video ? 'video' : 'images')) === 'video')) return t('step.frames');
    if (Object.hasOwn(taskStageLabels, stage)) return t(taskStageLabels[stage]);
    if (!record || !record.operationId || ['generate', 'resume', 'continue', 'retry'].includes(stage)) return t('history.generate');
    const format = formatOf(record);
    return [labels.parts(record).kind, format === 'compressed' ? t('export.format.compressedPly') : format].filter(Boolean).join(' ');
  };
  const clock = useMemo(() => new Intl.DateTimeFormat(locale, {
    hour: '2-digit', minute: '2-digit', second: '2-digit', hourCycle: 'h23',
  }), [locale]);
  const time = (value?: string | null) => value && Number.isFinite(Date.parse(value))
    ? clock.format(new Date(value)) : '';
  const fullTime = (value?: string | null) => value && Number.isFinite(Date.parse(value)) ? formatDate(value) : undefined;
  return { title, time, fullTime, status: labels.status };
}

export function elapsedBetween(item: Pick<TimelineStep, 'startedAt' | 'endedAt'>) {
  if (!item.startedAt || !item.endedAt) return null;
  const duration = Date.parse(item.endedAt) - Date.parse(item.startedAt);
  return Number.isFinite(duration) && duration >= 0 ? duration : null;
}

export function FrameStats({ item }: { item: ExecutionRecord }) {
  const { t, formatNumber, formatDuration } = useI18n();
  const duration = elapsedBetween(item);
  return <dl className="project-detail-stats frame-metrics">
    <div><dt>{t('step.frameCount')}</dt><dd>{item.frameCount == null ? '—' : formatNumber(item.frameCount)}</dd></div>
    <div><dt>{t('step.fps')}</dt><dd>{item.samplingFps ? `${formatNumber(item.samplingFps)} FPS` : '—'}</dd></div>
    <div><dt>{t('step.imageFormat')}</dt><dd>{item.imageFormat?.toUpperCase() || '—'}</dd></div>
    <div><dt>{t('step.elapsed')}</dt><dd>{duration == null ? '—' : formatDuration(duration)}</dd></div>
  </dl>;
}

interface TimelineProps {
  steps: TimelineStep[];
  selected?: TimelineStep;
  onSelect: (key: string | null) => void;
  history?: ProjectHistoryProps;
  video?: boolean;
  renderStep?: (step: TimelineStep) => ReactNode;
  liveStep?: { key: string; progress?: number | null; estimated: boolean };
}

function stateClass(status: TimelineStep['status']) {
  switch (status) {
    case 'completed': return 'done';
    case 'starting': case 'running': case 'preparing': case 'cancelling': return 'active';
    default: return status ?? 'unknown';
  }
}

export function StepTimeline({ steps, selected, onSelect, history, video, renderStep, liveStep }: TimelineProps) {
  const { t, formatNumber, locale, formatDuration } = useI18n();
  const labels = useStepLabels(video);
  const { projectId, records = [], revision, canDecide, hasModel } = history ?? {};
  const onRefresh = () => history?.onRefresh();
  const [versions, setVersions] = useState<Awaited<ReturnType<typeof projectStepResults>>>();
  const [confirm, setConfirm] = useState<Confirmation>();
  const [busy, setBusy] = useState(false);
  const deciding = useRef(false);
  const [failure, setFailure] = useState('');
  const [refresh, setRefresh] = useState(0);
  const resultsKey = records.some(r => r.artifactId)
    ? records.filter(r => r.artifactId || ['adopt', 'reject', 'adoptModel', 'rejectModel'].includes(r.kind))
      .map(r => r.key + ':' + r.status).join('|') : hasModel && history?.onPreview ? 'model' : '';
  useEffect(() => {
    if (!projectId || !resultsKey) return;
    let dropped = false;
    void projectStepResults(projectId).then(next => {
      if (!dropped && next?.projectId === projectId) setVersions(next);
    }).catch(() => { if (!dropped) setFailure(t('history.loadError')); });
    return () => { dropped = true; };
  }, [projectId, resultsKey, refresh, t]);
  const results = useMemo(() => new Map(
    versions?.projectId === projectId ? versions?.results.map(result => [result.operationId, result]) : [],
  ), [projectId, versions]);
  const training = useMemo(() => trainingHistory(steps, versions?.projectId === projectId ? versions : undefined),
    [steps, projectId, versions]);
  const branched = training.some(node => node.rail);
  const decide = async () => {
    if (deciding.current || !confirm || revision !== confirm.request.controlRevision || !canDecide) return;
    deciding.current = true;
    setBusy(true);
    setFailure('');
    try {
      await decideProjectStep(confirm.request);
    } catch (error) {
      setFailure(pipelineErrorMessage(error) ?? t('error.generic'));
    } finally {
      deciding.current = false;
      setBusy(false);
      setConfirm(undefined);
      setRefresh(tick => tick + 1);
      onRefresh();
    }
  };
  const actions = (result: StepResult, title: string) => {
    if (!projectId || !['train', 'training'].includes(result.stage)) return null;
    const selected = versions?.activeModel === result.id;
    const status = selected ? 'history.currentModel' : result.status === 'rejected' ? 'history.rejected'
      : result.status === 'invalidated' ? 'history.invalid' : result.status === 'candidate' ? 'history.candidate' : 'history.olderModel';
    const ask = (adopt: boolean) => {
      if (revision == null || !canDecide || busy) return;
      setConfirm({
        label: [taskBasename(result.output), title].filter(Boolean).join(' · '),
        request: {projectId, artifactId: result.id, revision: result.revision, adopt, controlRevision: revision},
      });
    };
    return <div className="version-actions">
      <strong>{t(status)}</strong>
      {!selected && ['candidate', 'superseded'].includes(result.status) && <>
        <button type="button" className="step-primary" disabled={!canDecide || busy} onClick={() => ask(true)}>{t('history.useModel')}</button>
        {result.status === 'candidate' && <button type="button" disabled={!canDecide || busy} onClick={() => ask(false)}>{t('candidate.reject')}</button>}
      </>}
    </div>;
  };

  return <>
    {failure && <p className="execution-error" role="alert">{localizePipelineMessage(locale, failure)}</p>}
    <ol className={`stage-timeline project-executions${branched ? ' branched' : ''}`} aria-label={t('history.stages')}>
      {!steps.length && <li className="execution-empty">{t('history.noOperations')}</li>}
      {steps.map((step, index) => {
        const item = step.record;
        const { rail, preview, source } = training[index];
        const again = source && canDecide && !busy && (source.continuation ? history?.onContinue : hasModel && history?.onRetrain);
        const title = labels.title(step);
        if (!item || step.status === 'pending') return <li className="pending" key={step.key} data-stage={step.stage}>
          <span /><button type="button" disabled aria-label={`${title}, ${t('step.pending')}`}><b>{title}</b></button>
        </li>;
        const open = selected?.key === step.key;
        const status = labels.status(step.status, item.awaitingAgent);
        const time = labels.time(step.startedAt);
        const actor = item.agentCreated ? t('step.agent') :
          item.agentCreated === false || item.source === 'gui' ? t('step.manual') : '';
        const publication = item.manualGeneration && step.stage === 'exporting';
        const registered = item.operationId && !publication ? results.get(item.operationId) : undefined;
        const result = item.artifactId && registered?.id === item.artifactId ? registered : undefined;
        const stats = open ? selected.observations : undefined;
        const duration = elapsedBetween(step);
        const stopped = ['failed', 'cancelled', 'interrupted'].includes(step.status ?? '');
        const retained = open && step.terminal && stopped && hasModel && item.kind === 'training';
        let upstream = -1;
        if (open && step.terminal && stopped && item.kind === 'training'
          && ['INPUT_CHANGED', 'ARTIFACT_INVALID', 'ARTIFACT_UNAVAILABLE', 'UPSTREAM_MISSING'].includes(item.errorCode ?? '')) {
          for (let i = index - 1; i >= 0; i--) {
            const node = steps[i];
            if (item.fromArtifact ? node.record?.artifactId === item.fromArtifact
              : node.record && !node.record.operationId && ['reconstructing', 'imported'].includes(node.stage)) {
              upstream = i;
              break;
            }
          }
        }
        const pending = stateClass(step.status) === 'active';
        const live = step.key === liveStep?.key ? liveStep : undefined;
        // An indeterminate live operation must not inherit its last operation's
        // result. A stopped step can fall back to the last saved percentage.
        const value = pending && live ? live.progress : live?.progress ?? step.progress;
        const percent = (pending || stopped) && value != null && Number.isFinite(value)
          ? Math.min(100, Math.max(0, value)).toFixed(1) : null;
        const estimate = live?.estimated && percent ? t('progress.estimated', { value: percent }) : undefined;
        const metric = percent ? `${percent}%` : !pending && duration != null ? formatDuration(duration) : '';
        const summary = open && [
          stats?.iterations != null && t('history.trainingSteps', { count: formatNumber(stats.iterations) }),
          stats?.splats != null && `${formatNumber(stats.splats)} Splat`,
          !publication && item.operationId && item.current != null && item.total != null && `${formatNumber(item.current)} / ${formatNumber(item.total)}`,
        ].filter(Boolean).join(' · ');
        return <li key={step.key} className={`execution-row ${stateClass(step.status)}${again ? ' retrainable' : ''}`}
          data-branch={rail}
          data-stage={step.stage} data-task-id={item.taskId ?? undefined} data-run-id={item.runId ?? undefined}
          data-operation-id={publication ? undefined : item.operationId ?? undefined} data-source={item.source ?? undefined}
          data-status={step.status ?? 'unknown'}>
          <span />
          {rail && <i className={`branch-rail ${rail}`} aria-hidden="true" />}
          <button className="step-toggle" type="button"
            aria-expanded={open} title={status} aria-label={[title, actor, status, estimate ?? metric, time].filter(Boolean).join(', ')}
            onClick={() => onSelect(open ? null : step.key)}>
            <b className="execution-title">{title}</b>
            {item.agentCreated && <span className="by-agent"><Bot size={13} aria-hidden="true" />Agent</span>}
            <span className={percent ? 'stage-percentage' : 'step-duration'} title={estimate} aria-label={estimate}>{metric}</span>
            <ChevronRight className="execution-arrow" size={13} aria-hidden="true" />
          </button>
          {again && <button type="button" className="step-retrain" aria-haspopup="dialog"
            data-action={source.continuation ?? 'retrain'}
            onClick={() => source.continuation
              ? history?.onContinue?.(source, item, training[index].previousSfm, training[index].previousTraining)
              : history?.onRetrain?.(source, item, step.parameters)}>
            {source.continuation === 'extract' ? (locale === 'zh-CN' ? '继续重建' : 'Reconstruct')
              : source.continuation === 'sfm' ? (locale === 'zh-CN' ? '继续训练' : 'Train')
                : (locale === 'zh-CN' ? '再次训练' : 'Train again')}
          </button>}
          {open && <div className="one-step execution-details" role="region" aria-label={title}>
            {renderStep?.(selected) ?? <StepFacts step={selected} />}
            <div className="step-head">
              <strong className="execution-status">{status}</strong>
              {summary && <span className="step-result">{summary}</span>}
              {time && <time dateTime={step.startedAt ?? undefined} title={labels.fullTime(step.startedAt)}>{time}</time>}
              {actor && <span className="step-actor">{actor}</span>}
            </div>
            {step.terminal && item.error && <p className="execution-error">{localizePipelineMessage(locale, item.error)}</p>}
            {retained && <p>{t('history.modelRetained')}{' '}
              {history?.onPreview && <button type="button" className="recovery-action" onClick={() => history.onPreview?.()}>
                {t('history.previewRetained')}
              </button>}
            </p>}
            {upstream >= 0 && <button type="button" className="recovery-action" onClick={event => {
              const row = event.currentTarget.closest('ol.project-executions')?.children[upstream];
              onSelect(steps[upstream].key);
              row?.querySelector<HTMLButtonElement>('.step-toggle')?.focus({preventScroll: true});
              row?.scrollIntoView?.({block: 'nearest'});
            }}>{t('history.checkUpstream')}</button>}
            {preview && history?.onPreview && <div className="training-model">
              <span>{preview === 'current' ? t('history.currentModel') : locale === 'zh-CN' ? '此前生成' : 'Previously generated'}</span>
              {item.manualGeneration && item.fileSize != null && <span>PLY · {taskFormatBytes(item.fileSize, locale)}</span>}
              <button type="button" className="step-preview" onClick={() => history.onPreview?.(preview === 'current' ? undefined : preview)}>
                <Eye size={13} aria-hidden="true" />{preview === 'current'
                  ? locale === 'zh-CN' ? '预览模型' : 'Preview model'
                  : locale === 'zh-CN' ? '预览原模型' : 'Preview previous model'}
              </button>
              {preview === 'current' && history.onLocateModel &&
                <button type="button" className="step-locate" onClick={history.onLocateModel}>
                  <MapPin size={13} aria-hidden="true" />{t('history.locateModel')}
                </button>}
            </div>}
            {result && !item.manualGeneration && !(preview && item.source === 'gui') && actions(result, title)}
            {item.output && !item.manualGeneration && <div className="execution-output" title={displayPath(item.output)}>
              <span>{t('history.result')}</span><span>{displayPath(item.output)}</span>
              {item.fileSize != null ? <span>{taskFormatBytes(item.fileSize, locale)}</span> : result && (
                <span>{t(result.files === 1 ? 'history.stepFile' : 'history.stepFiles', { count: formatNumber(result.files) })} · {taskFormatBytes(result.bytes, locale)}</span>
              )}
            </div>}
          </div>}
        </li>;
      })}
    </ol>
    {confirm && (busy || (canDecide && revision === confirm.request.controlRevision)) && <VersionConfirmation
      confirmation={confirm} onClose={() => setConfirm(undefined)} onConfirm={() => void decide()} busy={busy} />}
  </>;
}
