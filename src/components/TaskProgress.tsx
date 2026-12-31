import { useLayoutEffect, useMemo, useRef, useState, type ReactNode, type RefObject, type UIEventHandler } from 'react';
import { LoaderCircle, Square } from 'lucide-react';
import { localizePipelineMessage, useI18n } from '../i18n';
import type { ExecutionRecord } from '../app/executionHistory';
import { useStepTimeline } from '../app/useStepTimeline';
import type { TimelineStep } from '../app/stepTimeline';
import { StepTimeline, useStepLabels, elapsedBetween, type ProjectHistoryProps } from './TaskHistory';
import type { PipelineEvent, RuntimeSnapshot } from '../types/pipeline';
import { formatClockDuration } from '../lib/runtimeEstimate';
import { RuntimePanel } from './RuntimePanel';
import { isTrainingPreparation, nextOverallPercent } from '../lib/progressState';

export interface TaskLogLine { key: string; text: string; source: string | null; timestamp?: string; level?: string }
interface Props {
  importedReconstruction?: boolean;
  status: string; stage: string | null; progress: number | null; stageProgress?: number | null;
  substage?: string | null;
  progressUnit?: string | null;
  events?: PipelineEvent[];
  history?: ProjectHistoryProps;
  record?: ExecutionRecord;
  standalone?: boolean;
  video?: boolean;
  renderStep?: (step: TimelineStep) => ReactNode;
  progressKey?: string; message?: string | null; elapsedMs?: number | null;
  remainingSeconds?: number | null; runtime?: RuntimeSnapshot | null; showRuntimePanel?: boolean;
  logs: TaskLogLine[]; historical?: boolean; cancelling?: boolean; onCancel?: () => void;
  logRef?: RefObject<HTMLDivElement | null>; onLogScroll?: UIEventHandler<HTMLDivElement>;
  logsTruncated?: boolean;
  rawLogs?: TaskLogLine[];
  logsUnavailable?: boolean;
}

function ProgressPercentage({ progress, completed }: { progress: number | null; completed: boolean }) {
  const [previous, setPrevious] = useState(0);
  const value = nextOverallPercent(previous, progress, completed);
  // Adjust this small keyed leaf during render: no stale frame or monitor remount.
  if (value !== previous) setPrevious(value);
  return <span className="mono">{value.toFixed(1)}%</span>;
}


export function StandaloneProgress({ history }: { history: ProjectHistoryProps }) {
  const { t } = useI18n();
  if (!history.records.length) return <section className="live-process">
    <ol className="stage-timeline project-executions" aria-label={t('history.stages')}>
      <li className="execution-empty">{t('history.noOperations')}</li>
    </ol>
  </section>;
  return <TaskProgress standalone history={history} status="completed" stage={null} progress={null} logs={[]} showRuntimePanel={false} />;
}

function localRecord(props: Props): ExecutionRecord {
  const { stage, status, progressKey = 'local', events } = props;
  return {
    key: progressKey, operationId: null, taskId: null, runId: null, projectId: null, summary: '',
    kind: 'generation', source: props.historical ? null : 'gui', stage,
    status: status as ExecutionRecord['status'], startedAt: events?.[0]?.timestamp ?? null,
    endedAt: null, error: null, progress: props.progress,
  };
}

export function TaskProgress(props: Props) {
  const { history, record, standalone, events, importedReconstruction, video, renderStep,
    stage, stageProgress, substage, progressUnit, runtime, showRuntimePanel = true, historical,
    cancelling, logRef, onLogScroll } = props;
  const { locale, t, formatDuration } = useI18n();
  const current = standalone ? undefined : record ?? localRecord(props);
  const { steps, selected, setOpened, scopedLogs, unavailable } =
    useStepTimeline(history, current, events, stage, importedReconstruction);
  const labels = useStepLabels(video);
  // A new project operation may run while the original model remains completed.
  // Its progress and cancellation belong to the operation, not to the old run.
  const focus = steps.find(s => s.terminal && s.record?.key === history?.active?.key)
    ?? (standalone ? steps.at(-1) : steps.find(s => s.terminal && s.record?.key === current?.key));
  const operation = focus?.record?.operationId ? focus.record : undefined;
  const status = operation?.status ?? props.status;
  const progress = operation ? operation.progress : props.progress;
  const progressKey = operation?.key ?? props.progressKey;
  const message = operation ? labels.status(operation.status) : props.message;
  const elapsedMs = operation ? elapsedBetween(operation) : props.elapsedMs;
  const onCancel = operation ? history?.onCancel : props.onCancel;
  const active = ['starting', 'running', 'preparing', 'cancelling'].includes(status);
  const shimmer = (!historical || !!operation) && !cancelling && (status === 'starting' || status === 'running')
    && !['completed', 'failed', 'cancelled', 'interrupted'].includes(operation ? '' : stage ?? '');
  const preparing = stage === 'trainingSplats' && isTrainingPreparation(substage);
  const currentRuntime = preparing && runtime?.training ? null : runtime;
  const mapperEstimate = stage === 'reconstructing' || (stage === 'validatingReconstruction' && progressUnit === 'registeredImages');
  const internalRef = useRef<HTMLDivElement>(null);
  const follow = useRef(true);
  const logTitle = selected ? t('step.log', { name: labels.title(selected) }) : t('progress.log');
  const stamp = selected && labels.time(selected.startedAt);
  // Standalone work has desktop receipts, not a pipeline journal. Display
  // only the recorded timestamps and outcome, never another run's engine log.
  const receipts = useMemo(() => steps.flatMap(step => {
    const item = step.record;
    if (!item?.operationId || step.status === 'pending' || (selected && step.key !== selected.key)) return [];
    const name = labels.title(step);
    const source = item.agentCreated ? 'Agent' : 'system';
    const entries: TaskLogLine[] = [];
    if (step.startedAt) entries.push({ key: step.key + ':start', source, timestamp: step.startedAt,
      text: `${name} · ${t('task.running')}` });
    if (step.endedAt) entries.push({ key: step.key + ':end', source, timestamp: step.endedAt,
      text: [name, labels.status(step.status), step.terminal && item.error && localizePipelineMessage(locale, item.error)].filter(Boolean).join(' · '),
      level: step.status === 'failed' ? 'error' : 'info' });
    return entries;
  }), [steps, selected, labels, locale, t]);
  const runLogs = scopedLogs ?? props.logs;
  const logs = receipts.length ? [...runLogs, ...receipts].sort((a, b) =>
    (a.timestamp ?? '').localeCompare(b.timestamp ?? '')).slice(-500) : runLogs;
  const rawLogs = selected ? undefined : props.rawLogs;
  const logsUnavailable = selected?.record?.operationId ? false : unavailable ?? props.logsUnavailable;
  const scrollRef = selected ? internalRef : logRef ?? internalRef;
  useLayoutEffect(() => {
    if (selected || !logRef) follow.current = true;
    const node = scrollRef.current;
    if (node) node.scrollTop = node.scrollHeight;
  }, [selected?.key, scrollRef, progressKey]);
  useLayoutEffect(() => {
    if (scrollRef === internalRef && internalRef.current && follow.current) internalRef.current.scrollTop = internalRef.current.scrollHeight;
  }, [logs, scrollRef]);
  const logRows = useMemo(() => logs.map(line => <div className={`log-line ${line.level ?? 'historical'}`} key={line.key}><time>{line.timestamp ? new Date(line.timestamp).toLocaleTimeString(locale, { hour12: false }) : ''}</time><span>{line.source ?? ''}</span><p>{line.text}</p></div>), [logs, locale]);
  const rawGroups = useMemo(() => {
    const sources = new Map<string, TaskLogLine[]>();
    for (const line of rawLogs ?? []) {
      const source = line.source ?? 'system';
      const group = sources.get(source) ?? [];
      group.push(line);
      sources.set(source, group);
    }
    return [...sources].map(([source, lines]) => <details className="legacy-source-log" key={source}>
      <summary>{source}</summary>
      {lines.map(line => <div className="log-line historical" key={line.key}><time /><span>{source}</span><p>{line.text}</p></div>)}
    </details>);
  }, [rawLogs]);
  return <section className={historical ? 'live-process historical' : 'live-process'}>
    <div className="live-heading">
      <div>{active && <span className="live-dot" />}<strong>{t('progress.title')}</strong></div>
      <span className="overall-label">{t('progress.total')} <ProgressPercentage key={progressKey ?? 'local'} progress={progress} completed={status === 'completed'} /></span>
    </div>
    {message && <p className="current-message"><span className={shimmer ? 'current-message-shimmer' : undefined}>{message}</span></p>}
    {!operation && !preparing && runtime?.training && props.remainingSeconds != null &&
      <p className="training-remaining">{t('runtime.remaining')} {formatClockDuration(props.remainingSeconds)}</p>}
    <div className="process-metrics">
      <span className="current-phase"><small>{t('progress.stage')}</small><b>{focus ? labels.title(focus) : '—'}</b></span>
      <span><small>{t('progress.elapsed')}</small><b>{elapsedMs == null ? '—' : formatDuration(elapsedMs)}</b></span>
    </div>
    <StepTimeline steps={steps} selected={selected} onSelect={setOpened} history={history} video={video}
      renderStep={renderStep} liveStep={focus && !operation ? {
        key: focus.key, progress: stageProgress, estimated: mapperEstimate && !substage?.startsWith('panorama'),
      } : undefined} />
    {!operation && showRuntimePanel && status !== 'completed' && (active || currentRuntime) &&
      <RuntimePanel snapshot={currentRuntime ?? null} running={active} waitingMessage={message} />}
    <div className="log-toolbar">
      <span>{logTitle}</span>
      <small>{selected ? [stamp, t('step.logs', { count: logs.length })].filter(Boolean).join(' · ')
        : t('progress.logCount', { count: logs.length + (rawLogs?.length ?? 0) })}</small>
    </div>
    {logsUnavailable && <p className="runtime-note" role="status">{t('progress.logsRetrying')}</p>}
    <div className="live-log" aria-live="polite" role="log" aria-label={[stamp, logTitle].filter(Boolean).join(' · ')}
      ref={scrollRef} onScroll={(!selected && onLogScroll) || (event => {
        const node = event.currentTarget;
        follow.current = node.scrollHeight - node.scrollTop - node.clientHeight < 24;
      })}>
      {selected && !logs.length && !logsUnavailable && <p className="step-no-logs">{t('step.noLogs')}</p>}
      {logRows}
      {rawGroups}
    </div>
    {active && onCancel && <button className="cancel-action" type="button" disabled={cancelling || status === 'cancelling'} onClick={onCancel}>{cancelling || status === 'cancelling' ? <LoaderCircle className="spin" size={13} /> : <Square size={12} fill="currentColor" />}{t(cancelling || status === 'cancelling' ? 'progress.terminating' : 'progress.cancel')}</button>}
  </section>;
}
