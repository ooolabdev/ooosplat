import { useState, type ReactNode } from 'react';
import { CircleAlert, LoaderCircle, Play } from 'lucide-react';
import { cancelSharedTask, startGuiTask } from '../lib/backend';
import { pipelineErrorMessage, taskFailureContext } from '../lib/pipelineError';
import { liveTrainingRemainingSeconds } from '../lib/runtimeEstimate';
import { reviewBlocksContinuation, taskCanContinue, taskIsActive, type SharedTask } from '../types/tasks';
import type { ColmapAccelerationStatus, DeviceGeometryCapability, GpuSelection, ProjectSummary } from '../types/pipeline';
import { useI18n } from '../i18n';
import { taskProjectSummary } from '../app/taskPresentation';
import { savedTaskInputs, useTaskProjectDetail } from '../app/useTaskProjectDetail';
import { useProgressMessage } from '../app/useProgressMessage';
import { isProgressEvent } from '../lib/progressState';
import { useTaskElapsed } from '../app/useTaskElapsed';
import { useTaskActivityLog } from '../app/useTaskActivityLog';
import { useTaskSnapshotEvents } from '../app/useTaskSnapshotEvents';
import { CompactError } from './CompactError';
import { TaskConfiguration, type TaskConfigurationProps } from './TaskConfiguration';
import { agentParticipated, taskRecord } from '../app/executionHistory';
import { StepFacts } from './StepFacts';
import { phase } from '../app/stepTimeline';
import { TaskProgress } from './TaskProgress';
import { ProjectResultStats } from './ProjectResultStats';
import { GenerationNotices } from './InputAdoptionWarning';
import { MapperConnectionHint } from './MapperConnectionHint';
import type { ProjectHistoryProps } from './TaskHistory';
import { ReconstructionCandidates } from './ReconstructionCandidates';
import { SharedTaskReview } from './SharedTaskReview';

interface Props {
  history?: ProjectHistoryProps;
  task: SharedTask;
  project?: ProjectSummary | null;
  acceleration?: ColmapAccelerationStatus | null;
  onResume?: (project: ProjectSummary, expectedRunId?: string) => Promise<unknown> | void;
  showRuntimePanel?: boolean;
  canStart?: boolean;
  canContinue?: boolean;
  controlRevision?: number;
  canDecide?: boolean;
  onCandidatesChanged?: (adopted: boolean) => void;
  onStop?: (() => Promise<void> | void) | null;
  projectDetail?: ReturnType<typeof useTaskProjectDetail>;
  onBeforeStart?: () => boolean | void;
  onAfterStart?: () => void;
  onBeforeContinue?: () => void;
  externalError?: string | null;
  externalErrorCode?: string;
  gpuSelection?: GpuSelection;
  hardwareSelector?: ReactNode;
  geometryCapability?: DeviceGeometryCapability | null;
  onGeometryRefresh?: () => void;
}

export function SharedTaskDetail({ task, history, project: metadata, projectDetail, acceleration = null, onResume, showRuntimePanel = true, canStart = true, canContinue = canStart, controlRevision, canDecide = canContinue, onCandidatesChanged, onStop, onBeforeStart, onAfterStart, onBeforeContinue, externalError, externalErrorCode, gpuSelection, hardwareSelector, geometryCapability, onGeometryRefresh }: Props) {
  const { locale, t } = useI18n();
  const [actionError, setActionError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const fallbackDetail = useTaskProjectDetail(projectDetail === undefined ? task : null);
  const detail = projectDetail === undefined ? fallbackDetail : projectDetail;
  const savedInputs = savedTaskInputs(task, detail);
  const showCandidates = task.status === 'waiting' && task.substage === 'reconstruction'
    && task.task_kind === 'generation' && task.project_id && !task.project_deleted
    && (task.input_type ?? detail?.inputType) === 'images' && !task.imported_reconstruction
    && !savedInputs?.importedReconstruction && !task.gps_assistance && !savedInputs?.gpsAssistance
    && detail?.inputProjection !== 'equirectangular' && detail?.videoProjection !== 'equirectangular'
    && (!savedInputs || (savedInputs.request.mode === 'materials' && savedInputs.request.items.every(
      item => item.source.kind !== 'video' && item.projection === 'perspective')));
  const project = taskProjectSummary(task, metadata ?? detail?.project);
  const active = taskIsActive(task);
  // The desktop operation has its own progress and stop target. The original
  // task keeps its completed status and must not start polling its old run.
  const manualRun = !!task.project_id && history?.active?.projectId === task.project_id && history.active.manualGeneration === true;
  const completed = task.status === 'completed' && !manualRun;
  const elapsedMs = useTaskElapsed(task);
  const events = useTaskSnapshotEvents(task);
  const activity = useTaskActivityLog(task.task_id, task.run_id, active, events, locale);
  const action = async (fn: () => Promise<unknown> | void) => {
    setBusy(true); setActionError(null);
    try { await fn(); } catch (error) { setActionError(pipelineErrorMessage(error) ?? t('error.generic')); }
    finally { setBusy(false); }
  };
  // Project-backed continuations go through App.resume, which owns its gate.
  const startDirect = async (priorRun?: string) => {
    if (onBeforeStart?.() === false) return;
    try {
      if (priorRun) onBeforeContinue?.();
      if (controlRevision != null) await startGuiTask(task.task_id, priorRun, gpuSelection, controlRevision);
      else if (gpuSelection) await startGuiTask(task.task_id, priorRun, gpuSelection);
      else if (priorRun) await startGuiTask(task.task_id, priorRun);
      else await startGuiTask(task.task_id);
    } finally {
      onAfterStart?.();
    }
  };
  const runtime = task.runtime;
  const stage = task.error?.failed_stage ?? (['failed', 'cancelled', 'interrupted'].includes(task.status) && !phase(task.stage)
    ? [...events].reverse().find(event => isProgressEvent(event) && phase(event.stage))?.stage ?? detail?.stage
    : task.stage) ?? null;
  const continuable = !manualRun && taskCanContinue(task) && !project?.adoptedArtifactId;
  const reviewLocked = reviewBlocksContinuation(task.review);
  const currentRun = task.runs?.find(run => run.run_id === task.run_id);
  const inheritedRun = currentRun?.kind;
  const geometryObservation = currentRun?.run_observations;
  const actualMode = geometryObservation?.geometryMode;
  const savedPolicy = detail?.generationPolicy ?? task.generation_policy;
  const actualAssistance = (actualMode != null ? actualMode !== 'off' : detail?.geometryAssistanceEffective)
    ?? savedPolicy?.geometryAssistanceEnabled ?? task.generation_policy?.geometryAssistanceEnabled;
  const error = actionError ?? externalError ?? task.error?.message;
  const errorBanner = error ? <div className="inline-error detail-error" role="alert"><CircleAlert size={16} /><CompactError message={error} context={!actionError && !externalError ? taskFailureContext(task.error) : undefined} /></div> : null;
  const recoveryCode = actionError ? undefined : externalError ? externalErrorCode : task.error?.code;
  const checkOutput = !task.project_deleted && history?.onCheckOutput
    && (recoveryCode === 'ARTIFACT_UNAVAILABLE' || recoveryCode === 'MODEL_UNAVAILABLE' || (metadata?.adoptedArtifactId && !metadata.finalPly))
    ? <button type="button" className="recovery-action" onClick={history.onCheckOutput}>{t('history.checkOutput')}</button> : null;
  const mapperHintRun = !actionError && !externalError && task.status === 'failed' && task.error?.classification === 'mapper_source' ? task.run_id : null;
  const recordedAcceleration = [...events].reverse().find(event => event.acceleration)?.acceleration
    ?? [...(detail?.activityEvents ?? [])].reverse().find(event => event.acceleration && event.runId === task.run_id)?.acceleration ?? null;
  const message = useProgressMessage(task.status, stage, events, runtime, { current: task.current, total: task.total, substage: task.substage, unit: task.unit });
  const config: TaskConfigurationProps = {
    agentInvolved: agentParticipated(history?.records ?? [], task),
    customTraining: history?.customTraining || task.custom_training,
    retrained: history?.retrained || manualRun,
    engineSummary: history?.engineSummary,
    inputs: savedInputs, gpsAssistance: task.gps_assistance ?? detail?.inputs?.gpsAssistance,
    generationPolicy: savedPolicy, geometryAssistanceEffective: actualAssistance,
    automaticallyRetried: task.automatically_retried ?? detail?.automaticallyRetried,
    active: active || manualRun, reshootRecipe: detail?.reshootRecipe, sourcePath: task.input_path, projectsRoot: task.projects_root,
    inputType: task.input_type ?? detail?.inputType ?? (/\.(mp4|mov|insv)$/i.test(task.input_path) ? 'video' : 'images'),
    quality: task.quality, plannerEnabled: task.planner_enabled, completed,
    inheritedFrom: task.task_kind === 'reshoot' ? 'reshoot' : inheritedRun && ['continue', 'resume', 'retry'].includes(inheritedRun) ? 'resume' : null,
    acceleration: recordedAcceleration, resolvedHardware: history?.records.find(item =>
      item.kind === 'training' && item.published && item.resolvedHardware)?.resolvedHardware
      ?? task.resolved_hardware ?? detail?.resolvedHardware,
    savedSelection: task.gpu_selection ?? detail?.gpuSelection, geometryObservation, geometryCapability, onGeometryRefresh,
    hardwareSelector: reviewLocked || manualRun ? undefined : hardwareSelector, selectionAcceleration: acceleration,
    videoProjection: detail?.videoProjection, inputProjection: detail?.inputProjection,
    video: detail?.video, imageSequence: detail?.imageSequence, estimatedFrames: detail?.estimatedFrames,
  };
  const record = history?.records.find(row => !row.operationId && row.taskId === task.task_id && row.runId === task.run_id)
    ?? taskRecord(task, '');
  const progress = <TaskProgress importedReconstruction={detail?.inputs?.importedReconstruction ?? task.imported_reconstruction} progressKey={`${task.task_id}:${task.run_id ?? 'pending'}`} history={history} record={record} events={activity.events}
      video={config.inputType === 'video'} renderStep={step => {
        if (step.stage === 'masks' && !step.record?.operationId && step.record?.taskId === task.task_id) {
          const corrections = task.review?.history.filter(entry => entry.runId === step.record?.runId
            && entry.stage === 'masks' && entry.decision === 'correct').length;
          return <StepFacts step={step} config={config} maskCorrections={corrections} />;
        }
        if (step.record?.key !== record.key) return null;
        return <>
          <StepFacts step={step} config={config} project={project} detail={detail}
            registered={task.result?.registeredImages} inputImages={task.result?.inputImages} />
          {step.stage === 'reconstructing' && project?.adoptedArtifactId && notices}
        </>;
      }} substage={task.substage} progressUnit={task.unit} status={task.status} stage={stage} progress={task.display_progress ?? task.estimated_progress} stageProgress={task.progress} elapsedMs={elapsedMs} message={message} runtime={runtime} showRuntimePanel={showRuntimePanel} remainingSeconds={active ? liveTrainingRemainingSeconds(runtime ?? null, true, Date.now()) : null} logs={activity.logs} rawLogs={activity.rawLogs} logsUnavailable={activity.unavailable} logsTruncated={activity.journalPersisted && ((task.dropped_event_count ?? 0) > 0 || activity.truncated)} cancelling={busy || task.status === 'cancelling'}
      onCancel={task.run_id && onStop !== null ? () => void action(onStop ?? (() => cancelSharedTask(task.task_id, task.run_id!))) : undefined} />;
  const notices = <GenerationNotices project={project} inputs={detail?.inputs} warning={task.result?.warning} />;
  return <section className="project-detail-page shared-task-detail" aria-label={locale === 'zh-CN' ? '任务详情' : 'Task details'}>
    {task.review && <SharedTaskReview review={task.review} />}
    {task.status !== 'completed' && errorBanner && <div className="task-failure-detail">
      {errorBanner}
      {mapperHintRun && <MapperConnectionHint key={`${task.task_id}:${mapperHintRun}`} taskId={task.task_id} runId={mapperHintRun} />}
    </div>}
    {task.status !== 'completed' && checkOutput}
    {showCandidates && task.run_id && controlRevision != null && <ReconstructionCandidates
      key={`${task.task_id}:${task.run_id}`} taskId={task.task_id} runId={task.run_id} controlRevision={controlRevision}
      recovery={recoveryCode === 'ARTIFACT_INVALID'} canDecide={canDecide && !reviewLocked} onBusy={setBusy} onRefresh={onCandidatesChanged} />}
    {completed && project && <ProjectResultStats project={project} detail={detail}
      customTraining={project.adoptedArtifactId || project.taskKind === 'steps' ? history?.customTraining : config.customTraining}
      inputImages={task.result?.inputImages} registeredImages={task.result?.registeredImages} />}
    <TaskConfiguration {...config} />
    {!project?.adoptedArtifactId && notices}
    {task.status === 'completed' && <>{errorBanner}{checkOutput}</>}
    {task.status === 'created' && !reviewLocked && <button className="primary-action" type="button" disabled={busy || !canStart} onClick={() => void action(() => startDirect())}>{busy ? <LoaderCircle className="spin" size={16} /> : <Play size={16} fill="currentColor" />}{t('generate.start')}</button>}
    {continuable && !task.project_id && task.run_id && <button className="primary-action" type="button" disabled={busy || !canContinue} onClick={() => void action(() => startDirect(task.run_id!))}>{busy ? <LoaderCircle className="spin" size={16} /> : <Play size={16} fill="currentColor" />}{t('project.continue')}</button>}
    {continuable && project && onResume && task.run_id && <button className="primary-action" type="button" disabled={busy || !canContinue} onClick={() => { onBeforeContinue?.(); void action(() => onResume(project, task.run_id!)); }}>{busy ? <LoaderCircle className="spin" size={16} /> : <Play size={16} fill="currentColor" />}{t('project.continue')}</button>}
    {task.status !== 'created' && progress}
  </section>;
}
