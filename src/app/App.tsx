import { taskAwaitingAgent, taskStatusLabel, taskProjectSummary } from "./taskPresentation";
import { NewTaskRow } from "../components/NewTaskRow";
import { LibraryRow, useRowActions } from "../components/ProjectRow";
import { BrowsableDetail, BrowsableProjects } from '../components/BrowsableProjects';
import { useHistoryMilestones } from './useHistoryMilestones';
import { getStartupProjects } from '../lib/backend';
import { ProjectResultStats } from "../components/ProjectResultStats";
import { GenerationNotices, InputAdoptionWarning } from "../components/InputAdoptionWarning";
import { savedNormalsOnly, TaskConfiguration, type TaskConfigurationProps } from "../components/TaskConfiguration";
import { savedTaskInputs, useTaskProjectDetail } from "./useTaskProjectDetail";
import { GeometryAssistanceSwitch } from "../components/GeometryAssistanceSwitch";
import { FrameSamplingControl } from '../components/FrameSamplingControl';
import { FrameFpsControl } from '../components/FrameFpsControl';
import { MaterialInputs } from '../components/MaterialInputs';
import { sourcePath, type GenerationInputs, type MaterialAnalysis, type MaterialMasks } from '../types/inputs';
import { selectMaterialPaths,selectColmapDatabase,selectColmapFolder,classifyMaterialPaths,classifyGenerationPaths,inspectMaterialInputs,estimateMaterialInputs,startInputsPipeline,detectMaterialGps } from '../lib/backend';
import { maskSelectionIssue } from '../lib/materialMasks';
import { analysesForDraft, inputsForDraft, maskSelectionForDraft, retainedMaterialGroups, sameMaterialGroup } from './materialMaskDraft';
import { EngineStatusPopover } from '../components/EngineStatusPopover';
import { isProgressEvent, stagePercent } from '../lib/progressState';
import { StandaloneProgress, TaskProgress } from "../components/TaskProgress";
import { MapperConnectionHintContent, prepareMapperConnectionHint, type PreparedMapperConnectionHint } from "../components/MapperConnectionHint";
import { HistoricalTaskProgress } from '../components/HistoricalTaskProgress';
import { taskIsActive } from "../types/tasks";
import { SharedTaskDetail } from "../components/SharedTaskDetail";
import { useSharedTasks } from "./useSharedTasks";
import { useDesktopControl } from "./useDesktopControl";
import { useEngineRun } from "./useEngineRun";
import { useComponentRequests } from "./useComponentRequests";
import { componentHardwareMessage, useOptionalComponents } from "../lib/optionalComponents";
import { EngineSettingsPanel, engineInputMessage, GenerationBlockNotice, type ManageEngines } from "../components/EngineSettingsPanel";
import { customEngines, defaultEngines, engineNames, type EngineSettings } from "./engineSettings";
import { componentBlock, draftEngineRequest, engineInputIssue, continuationInputIssue, enginesReady, hardwareBlock, requiredCoreReady, startEngineProject, type GenerationRequest } from "./engineProject";
import { RetrainDialog, type Retraining } from "../components/RetrainDialog";
import { ProjectState } from "../components/ProjectState";
import { activeExecution, agentParticipated, executionRecords, latestProjectOperations, projectExecutions, projectTasks } from "./executionHistory";
import { DesktopControlIssue, DesktopControlToggle, DesktopExitDialog, useExecutionLabels } from "../components/DesktopControl";
import { FrameStats, type ProjectHistoryProps } from "../components/TaskHistory";
import { useProgressMessage } from "./useProgressMessage";
import { useTaskActivityLog } from './useTaskActivityLog';
import { useGpsDetection } from './useGpsDetection';
import { useAccelerationRetry } from './useAccelerationRetry';
import { lazy, Suspense, useCallback, useEffect, useId, useMemo, useRef, useState, type CSSProperties, type PointerEvent as ReactPointerEvent } from "react";
import {
  BellDot, ChevronDown, ChevronRight, CircleAlert, CircleHelp, Clapperboard,
  FolderOpen, Images, Languages, LoaderCircle, Minus, Play, Plus, RotateCcw, Settings2,
  Send, Upload, X, Lock,
} from "lucide-react";
import packageMetadata from "../../package.json";
import { WindowControls, currentWindowChrome, windowChromeClass } from "../components/WindowControls";
import { TelemetryPreferences } from "../components/TelemetryPreferences";
import { SettingsDialog, type SettingsStart } from "../components/SettingsDialog";
import { UpdateNoticeDialog, UpdateSettingsRow } from "../components/UpdateNotice";
import { useUpdateNotice } from "./useUpdateNotice";
import { ErrorReportDialog } from "../components/ErrorReportDialog";
import { CompactError } from "../components/CompactError";
import { failureCopy, failureGuidanceKind } from "../lib/failureGuidance";
import { taskFailureContext, type FailureContext } from "../lib/pipelineError";
import { GaussianImportDialog } from "../components/GaussianImportDialog";
import { UnsupportedInputDialog } from "../components/UnsupportedInputDialog";
import { inputAdmissionMessageKey, inputAdmissionReason, type InputAdmissionReason } from "../lib/inputAdmission";
import { isTaskAdmissionConflict, isTaskWaiting } from '../lib/taskAdmission';
import { ImportedProjectDetails } from "../components/ImportedProjectDetails";
import {
  cancelPipeline, checkColmapAcceleration, classifyDroppedInput, confirmAndDeleteProject,
  estimateProjectRuntime, getAppRuntimeStatus, getProjectOverview, getProjectTaskDetail, probeAndPlan, revealProject, revealCurrentModel, checkProjectOutput, revealProjectLogs,
  selectImageSequence, selectProjectsRoot, selectVideo,
  setProjectsRoot, startPipeline, prepareGaussianPreview, releaseGaussianPreview,
  initializeTelemetry, inspectReshootSource, onInputDragDrop, probeReshootInput, setTelemetryConsent, resumePipeline, startReshootPipeline,
  selectGaussianImportSource, revealImportedSource, relinkImportedProject,
} from "../lib/backend";
import { startElapsedTicker } from "../lib/elapsedTimer";
import { useTaskElapsed } from "./useTaskElapsed";
import { liveTrainingRemainingSeconds } from "../lib/runtimeEstimate";
import { pipelineCommandError, pipelineErrorMessage, pipelineWasCancelled, projectPathBudgetErrorLine, type PipelineFailureKind } from "../lib/pipelineError";
import { displayPath } from "../lib/displayPath";
import { localizePipelineMessage, translate, useI18n, type TranslationKey } from "../i18n";
import { useAppStore } from "../stores/appStore";
import { useGaussianTransformStore } from "../stores/gaussianTransformStore";
import type { EngineStatus, GpuSelection, InputType, PipelineEvent, PipelineResult, ProjectStatus, ProjectSummary, ProjectTaskDetail, Quality } from "../types/pipeline";
import type { TelemetryPreferences as TelemetryPreferencesState } from "../types/telemetry";
import { createGenerationDraft, createReshootDraft, draftDisplayName, draftGenerationPolicy, loadStartupTaskWorkspace, nextGenerationOrdinal, saveTaskWorkspace, type TaskDraft, type TaskSelection } from "./taskWorkspace";
import { displayStatusForDraft, draftIsRunnable, draftProjectionReady, engineControlsMatching, firstQueueInputIssue, queuedDraftIds, reorderDrafts, type DraftDisplayStatus } from "./taskQueue";
import { loadUiPreferences, saveUiPreferences } from "./uiPreferences";
import { isRenameShortcut, useProjectAliases } from "./projectAliases";
import { DEFAULT_APPEARANCE, useAppearance, type Appearance } from "./appearance";
import { GenerationPreflightDialog, type PreflightSession, type VggtAdvice } from '../components/GenerationPreflightDialog';
import { useEngineMaterials } from './useEngineMaterials';
import { materialFrameCount } from './engineMaterials';
import { GenerationGpuSelector, GenerationHardwarePanel, GenerationHardwareSection, capabilityReady, defaultDevice, deviceSelection, selectedDevice } from '../components/GenerationHardwarePanel';
import { useGenerationHardware } from './useGenerationHardware';
import { answerIsValid, collectPreflightQuestions,confirmedInputs, imageMatchingStrategy, insufficientImageGeneration, preflightSnapshot, projectionIdentity, resolvedProjection, type PreflightAnswers, type PreflightQuestion } from './generationPreflight';

const GaussianViewer = lazy(() => import("../components/GaussianViewer").then((module) => ({ default: module.GaussianViewer })));
const CANCELLATION_OVERLAY_DELAY_MS = 300;
const PREVIEW_CLOSE_TIMEOUT_MS = 8_000;
const NATIVE_ACTION_TIMEOUT_MS = 8_000;
const DRAFT_DRAG_START_DISTANCE = 4;
const DRAFT_DRAG_HOLD_MS = 200;
const TASK_GROUPS_STORAGE_KEY = "ooo-splat-task-groups-v1";
type TaskGroupKey = "new" | "completed" | "unfinished";
type TaskGroupVisibility = Record<TaskGroupKey, boolean>;
const DEFAULT_TASK_GROUP_VISIBILITY: TaskGroupVisibility = { new: true, completed: true, unfinished: true };
type DetailErrorSource = "action" | "detail" | "draft" | "persisted" | "global";
type DetailErrorRecord = { message: string; occurredAt: number; source: DetailErrorSource; contextKey: string; errorContext?: FailureContext };
type DraftDragHold = { pointerId: number; draftId: string; startX: number; startY: number; target: HTMLElement; timer: number; active: boolean };
const ERROR_SOURCE_PRIORITY: Record<DetailErrorSource, number> = { action: 4, draft: 4, detail: 3, persisted: 2, global: 1 };

function CaptureAdviceHelp() {
  const { t } = useI18n();
  const tooltipId = useId();
  return <span className="capture-help">
    <button className="capture-help-trigger" type="button" aria-label={t("captureAdvice.title")} aria-describedby={tooltipId}>
      <CircleHelp size={16} aria-hidden="true" />
    </button>
    <span className="capture-help-tooltip" id={tooltipId} role="tooltip">
      <strong>{t("captureAdvice.title")}</strong>
      <ul>
        <li>{t("captureAdvice.coverage")}</li>
        <li>{t("captureAdvice.overlap")}</li>
        <li>{t("captureAdvice.multiInput")}</li>
        <li>{t("captureAdvice.consistency")}</li>
      </ul>
      <small>{t("captureAdvice.aiWarning")}</small>
    </span>
  </span>;
}

const timestampOf = (value: string | null | undefined): number => {
  const parsed = value ? Date.parse(value) : Number.NaN;
  return Number.isFinite(parsed) ? parsed : 0;
};

function groupTaskRows<T>(rows: T[], groupFor: (row: T) => TaskGroupKey) {
  const groups: Record<TaskGroupKey, T[]> = { new: [], completed: [], unfinished: [] };
  for (const row of rows) groups[groupFor(row)].push(row);
  return groups;
}

const loadTaskGroupVisibility = (): TaskGroupVisibility => {
  try {
    const saved = JSON.parse(window.localStorage.getItem(TASK_GROUPS_STORAGE_KEY) ?? "null") as Partial<TaskGroupVisibility> | null;
    if (!saved) return DEFAULT_TASK_GROUP_VISIBILITY;
    return {
      new: typeof saved.new === "boolean" ? saved.new : true,
      completed: typeof saved.completed === "boolean" ? saved.completed : true,
      unfinished: typeof saved.unfinished === "boolean" ? saved.unfinished : true,
    };
  } catch {
    return DEFAULT_TASK_GROUP_VISIBILITY;
  }
};
type FailureDialogState = {
  kind: PipelineFailureKind | "generic";
  classificationVersion?: number;
  projectId: string | null;
  taskId: string | null;
  runId: string | null;
  rawMessage: string;
  failureId: string | null;
  engine: string;
};
type PreparedFailureDialogState = FailureDialogState & { mapperHint: PreparedMapperConnectionHint | null };
type FailurePresentation = { phase: "loading" } | { phase: "ready"; failure: PreparedFailureDialogState };

const withTimeout = <T,>(operation: Promise<T>, timeoutMs: number, timeoutMessage: string): Promise<T> => new Promise<T>((resolve, reject) => {
  const timer = window.setTimeout(() => reject(new Error(timeoutMessage)), timeoutMs);
  operation.then(
    (value) => { window.clearTimeout(timer); resolve(value); },
    (error) => { window.clearTimeout(timer); reject(error); },
  );
});

const inferFailureDialog = (error: unknown, fallbackProjectId?: string): FailureDialogState | null => {
  const structured = pipelineCommandError(error);
  if (structured?.code === "cancelled") return null;
  const rawMessage = structured?.message ?? pipelineErrorMessage(error) ?? "";
  const kind = failureGuidanceKind(error);
  if (kind == null) return null;
  return { kind, classificationVersion: structured?.classificationVersion, projectId: structured?.projectId ?? fallbackProjectId ?? null, taskId: structured?.taskId ?? null, runId: structured?.runId ?? null, rawMessage, failureId: structured?.failureId ?? null, engine: structured?.engine ?? "OOOSplat" };
};

function FailureGuidanceDialog({ failure, action, onClose, onOpenLogs }: {
  failure: PreparedFailureDialogState;
  action: "logs" | null;
  onClose: () => void;
  onOpenLogs: () => void;
}) {
  const { locale, t } = useI18n();
  const dialogRef = useRef<HTMLDivElement>(null);
  const [reportOpen, setReportOpen] = useState(false);
  const [reportSent, setReportSent] = useState(false);
  useEffect(() => { setReportOpen(false); setReportSent(false); }, [failure]);
  useEffect(() => { if (!reportOpen) dialogRef.current?.focus(); }, [failure, reportOpen]);
  const mapper = failure.kind === "mapper_source" || failure.kind === "mapper_storage" || failure.kind === "colmap_crash";
  const deviceLost = failure.kind === "brush_device_lost";
  const generic = failure.kind === "generic";
  const copy = failureCopy(failure.kind, failure.classificationVersion);
  const protectionMessage = failure.rawMessage.replace(/^外部进程执行失败：/, "");
  const memoryProtection = /^初始点数（\d+）超过本次生成的显存保护上限（\d+）。建议降低档位或减少素材量后重新生成。$/.test(protectionMessage);
  const pathBudget = projectPathBudgetErrorLine(failure.rawMessage) !== undefined;
  const title = t(copy.title), description = pathBudget ? t('project.pathTooLong') : memoryProtection ? localizePipelineMessage(locale, protectionMessage) : t(copy.description), tips = pathBudget || memoryProtection ? [] : copy.tips;

  useEffect(() => {
    const closeOnEscape = (event: KeyboardEvent) => {
      if (event.key === "Escape" && action === null && !reportOpen) onClose();
    };
    window.addEventListener("keydown", closeOnEscape);
    return () => window.removeEventListener("keydown", closeOnEscape);
  }, [action, onClose, reportOpen]);

  if (reportOpen && failure.failureId) return <ErrorReportDialog key={failure.failureId} failureId={failure.failureId} onBack={() => setReportOpen(false)} onSent={() => setReportSent(true)} />;

  return <div ref={dialogRef} tabIndex={-1} className="failure-guidance-backdrop" role="dialog" aria-modal="true" aria-labelledby="failure-guidance-title" onKeyDown={event => {
    if (event.key !== "Tab") return;
    const targets = event.currentTarget.querySelectorAll<HTMLElement>("button:not(:disabled), summary");
    const first = targets[0], last = targets[targets.length - 1];
    if (!first) { event.preventDefault(); return; }
    if (event.shiftKey && (document.activeElement === first || document.activeElement === event.currentTarget)) {
      event.preventDefault(); last.focus();
    } else if (!event.shiftKey && (document.activeElement === last || document.activeElement === event.currentTarget)) {
      event.preventDefault(); first.focus();
    }
  }}>
    <section className="failure-guidance-dialog">
      <div className="failure-guidance-heading">
        <span><CircleAlert size={22} /></span>
        <div><small>{generic ? failure.engine : mapper ? "COLMAP" : "Brush"}</small><h2 id="failure-guidance-title">{title}</h2></div>
        <button type="button" aria-label={t("common.close")} disabled={action !== null} onClick={onClose}><X size={17} /></button>
      </div>
      <p>{description}</p>
      {failure.mapperHint && <MapperConnectionHintContent prepared={failure.mapperHint} />}
      {tips.length > 0 && <><strong>{t("failure.solutions")}</strong><ul>{tips.map((key) => <li key={key}>{t(key)}</li>)}</ul></>}
      {failure.rawMessage && <details><summary>{t("failure.details")}</summary><pre>{deviceLost || memoryProtection ? localizePipelineMessage(locale, failure.rawMessage) : failure.rawMessage}</pre></details>}
      <div className="failure-guidance-actions">
        <button type="button" className="secondary" disabled={action !== null || !failure.projectId} onClick={onOpenLogs}>{action === "logs" ? <LoaderCircle className="spin" size={14} /> : <FolderOpen size={14} />}{t("failure.openLogs")}</button>
        <button type="button" className="secondary" disabled={action !== null || !failure.failureId || reportSent} title={!failure.failureId ? t("report.notAvailable") : undefined} onClick={() => setReportOpen(true)}><Send size={14} />{t(reportSent ? "report.sentShort" : "report.open")}</button>
        <button type="button" className="primary" disabled={action !== null} onClick={onClose}>{t("common.close")}</button>
      </div>
    </section>
  </div>;
}

function FailureGuidanceLoading() {
  const { t } = useI18n();
  const dialogRef = useRef<HTMLDivElement>(null);
  useEffect(() => { dialogRef.current?.focus(); }, []);
  return <div ref={dialogRef} tabIndex={-1} className="failure-guidance-backdrop failure-guidance-loading-backdrop" role="dialog" aria-modal="true" aria-label={t("runtime.loading")} onKeyDown={event => {
    // No focusable actions until the actual dialog is ready.
    if (event.key === "Tab") event.preventDefault();
  }}>
    <div className="failure-guidance-loading" role="status" aria-label={t("runtime.loading")}>
      <LoaderCircle className="spin" size={22} aria-hidden="true" />
    </div>
  </div>;
}

const qualities: Array<{ value: Quality; label: TranslationKey; description: TranslationKey }> = [
  { value: "fast", label: "quality.fast", description: "quality.fastHint" },
  { value: "balanced", label: "quality.balanced", description: "quality.balancedHint" },
  { value: "high", label: "quality.high", description: "quality.highHint" },
];

const rawMessageOf = pipelineErrorMessage;
const basename = (path: string) => displayPath(path).split(/[\\/]/).at(-1) ?? displayPath(path);
const completedProjectSummary = (result: PipelineResult, draft: TaskDraft): ProjectSummary => ({
  id: result.projectId,
  workspaceTaskId: draft.id,
  taskKind: draft.kind,
  name: basename(result.projectPath),
  status: "completed",
  projectPath: result.projectPath,
  finalPly: result.finalPly,
  fileSize: result.fileSize,
  splatCount: result.splatCount,
  createdAt: result.completedAt,
  completedAt: result.completedAt,
  durationMs: result.durationMs,
  quality: draft.quality,
  sourceName: basename(draft.inputPath ?? result.projectPath),
  registeredRatio: result.registeredRatio,
  points3d: result.points3d,
  failureMessage: null,
});
const resumedProjectSummary = (result: PipelineResult, project: ProjectSummary): ProjectSummary => ({
  ...project,
  id: result.projectId,
  status: "completed",
  projectPath: result.projectPath,
  finalPly: result.finalPly,
  fileSize: result.fileSize,
  splatCount: result.splatCount,
  completedAt: result.completedAt,
  durationMs: result.durationMs,
  registeredRatio: result.registeredRatio,
  points3d: result.points3d,
  failureMessage: null,
});
const parentPath = (path: string) => path.replace(/[\\/][^\\/]+[\\/]?$/, "") || path;
const qualityKey: Record<Quality, TranslationKey> = { fast: "quality.fast", balanced: "quality.balanced", high: "quality.high" };
const statusKey: Record<ProjectStatus, TranslationKey> = { running: "status.running", completed: "status.completed", failed: "status.failed", cancelled: "status.cancelled", interrupted: "status.interrupted", waiting: "status.waiting" };
const readSavedNumber = (key: string, fallback: number) => {
  try {
    const value = Number(window.localStorage.getItem(key));
    return Number.isFinite(value) && value > 0 ? value : fallback;
  } catch {
    return fallback;
  }
};

function customRecipe(draft: TaskDraft): EngineSettings {
  const settings = draft.engineSettings ?? defaultEngines;
  return { ...settings, custom: true,
    quality: { colmap: draft.quality, brush: draft.quality, ...settings.quality } };
}

function engineReady(engine: EngineStatus) {
  return engine.canStart;
}

function DraftRow({ draft, title, selected, status, insertion, dragging, onSelect, onDelete, onPointerDown, onPointerMove, onPointerEnd, onKeyboardMove }: {
  draft: TaskDraft;
  title: string;
  selected: boolean;
  status: DraftDisplayStatus;
  insertion: "before" | "after" | null;
  dragging: boolean;
  onSelect: () => void;
  onDelete: () => void;
  onPointerDown: (event: ReactPointerEvent<HTMLElement>) => void;
  onPointerMove: (event: ReactPointerEvent<HTMLElement>) => void;
  onPointerEnd: (event: ReactPointerEvent<HTMLElement>) => void;
  onKeyboardMove: (offset: -1 | 1) => void;
}) {
  const { t } = useI18n();
  const statusKeyByValue: Record<DraftDisplayStatus, TranslationKey> = { standby: "task.idle", preparing: "task.preparing", queued: "task.queued", running: "task.running" };
  return <NewTaskRow draftId={draft.id} quality={customEngines(draft.engineSettings) ? 'custom' : draft.quality} title={title} path={draft.inputPath} status={status} statusLabel={t(statusKeyByValue[status])} selected={selected} canReorder={!draft.running} error={draft.error} errorContext={draft.errorContext} insertion={insertion} dragging={dragging} onSelect={onSelect} onDelete={onDelete} onPointerDown={onPointerDown} onPointerMove={onPointerMove} onPointerEnd={onPointerEnd} onKeyboardMove={onKeyboardMove} />;
}


export function App({ initialAppearance = DEFAULT_APPEARANCE, initialProjects }: {
  initialAppearance?: Appearance;
  initialProjects?: Promise<ProjectSummary[]>;
}) {
  const appearance = useAppearance(initialAppearance);
  const { locale, t, toggleLocale } = useI18n();
  const store = useAppStore();
  const desktop = useDesktopControl();
  const engineRun = useEngineRun(desktop);
  const labels = useExecutionLabels();
  const controlRevision = desktop.snapshot?.revision;
  const controlArgs: [] | [number] = controlRevision == null ? [] : [controlRevision];
  const desktopBusy = Boolean(desktop.snapshot?.active || desktop.snapshot?.settling);
  const { tasks: sharedTasks, syncError: taskSyncError, refreshTasks, initialSnapshotReady } = useSharedTasks();
  const loadGaussian = useGaussianTransformStore((state) => state.load);
  const closeGaussian = useGaussianTransformStore((state) => state.close);
  const isRunning = store.phase === "running" || Object.values(sharedTasks).some(taskIsActive);
  const systemAcceleration = store.colmapAcceleration;
  const systemDetectionTemporary = systemAcceleration?.detectionState === "temporarilyUnavailable";
  const liveLogRef = useRef<HTMLDivElement>(null);
  const followLiveLogRef = useRef(true);
  const workspaceRef = useRef<HTMLElement>(null);
  const controlPaneRef = useRef<HTMLElement>(null);
  const projectsPaneRef = useRef<HTMLElement>(null);
  const inputDropZoneRef = useRef<HTMLDivElement>(null);
  const taskScrollPositions = useRef({ control: 0, projects: 0 });
  const previewReleasePromises = useRef(new Map<string, Promise<void>>());
  const releasedPreviewProjects = useRef(new Set<string>());
  const previewSessionSequence = useRef(0);
  const activePreviewSession = useRef<{ projectId: string; sessionId: number; name: string } | null>(null);
  const previewCloseWatchdog = useRef<number | null>(null);
  const pipelineCommandPending = useRef(false);
  const pipelineCommandRevision = useRef(0);
  const autoRunNextRef = useRef(false);
  const queueRevisionRef = useRef(0);
  const inputAnalysisPromises = useRef(new Map<string, Promise<boolean>>());
  const inputAnalysisRevisions = useRef(new Map<string, number>());
  const inputRejectionNotices = useRef(new Set<string>());
  const gaussianSelectionRevision = useRef(0);
  const runStartedAt = useRef<number | null>(null);
  const runElapsedOffset = useRef(0);
  const cancellationOverlayTimer = useRef<number | null>(null);
  const pipelineRunningRef = useRef(isRunning);
  const accelerationRequestRevision = useRef(0);
  const engineRequestRevision = useRef(0);
  const [fallbackLiveElapsedMs, setLiveElapsedMs] = useState(0);
  const sharedElapsedMs = useTaskElapsed(store.liveTask);
  const liveElapsedMs = sharedElapsedMs ?? fallbackLiveElapsedMs;
  const [elapsedAnchorRevision, setElapsedAnchorRevision] = useState(0);
  const [isCancellationRequested, setIsCancellationRequested] = useState(false);
  const [showCancellationOverlay, setShowCancellationOverlay] = useState(false);
  const [leftPanePercent, setLeftPanePercent] = useState(() => Math.min(68, Math.max(32, readSavedNumber("ooo-splat-left-pane", 44))));
  const [uiScale, setUiScale] = useState(() => Math.min(140, Math.max(80, readSavedNumber("ooo-splat-ui-scale", 100))));
  const [isResizing, setIsResizing] = useState(false);
  const [viewMode, setViewMode] = useState<"tasks" | "preview">("tasks");
  const [openingPreviewProjectId, setOpeningPreviewProjectId] = useState<string | null>(null);
  const [closingPreviewProjectId, setClosingPreviewProjectId] = useState<string | null>(null);
  const [previewSessionId, setPreviewSessionId] = useState(0);
  const [deletingProjectId, setDeletingProjectId] = useState<string | null>(null);
  const [revealingProjectId, setRevealingProjectId] = useState<string | null>(null);
  const [failurePresentation, setFailurePresentation] = useState<FailurePresentation | null>(null);
  const failureDialog = failurePresentation?.phase === "ready" ? failurePresentation.failure : null;
  const failurePreparationRevision = useRef(0);
  const invalidateFailurePreparation = useCallback(() => {
    failurePreparationRevision.current += 1;
    setFailurePresentation(current => current?.phase === "loading" ? null : current);
  }, []);
  const setFailureDialog = useCallback((failure: FailureDialogState | null) => {
    const revision = ++failurePreparationRevision.current;
    if (!failure) { setFailurePresentation(null); return; }
    if (failure.kind !== 'mapper_source' || !failure.taskId || !failure.runId) {
      setFailurePresentation({ phase: "ready", failure: { ...failure, mapperHint: null } });
      return;
    }
    // Show a loading indicator until the evidence is ready, without mounting
    // an incomplete error dialog or delaying the task's catch/finally path.
    setFailurePresentation({ phase: "loading" });
    void prepareMapperConnectionHint(failure.taskId, failure.runId).then(mapperHint => {
      if (revision === failurePreparationRevision.current) setFailurePresentation({ phase: "ready", failure: { ...failure, mapperHint } });
    });
  }, []);
  useEffect(() => () => { failurePreparationRevision.current += 1; }, []);
  const [failureDialogAction, setFailureDialogAction] = useState<"logs" | null>(null);
  const [showZoomControls, setShowZoomControls] = useState(false);
  const [telemetryPreferences, setTelemetryPreferences] = useState<TelemetryPreferencesState | null>(null);
  const [settingsStart, setSettingsStart] = useState<SettingsStart | null>(null);
  useComponentRequests(setSettingsStart);
  const settingsOpen = settingsStart !== null;
  const closeSettings = useCallback(() => setSettingsStart(null), []);
  const manageEngines: ManageEngines = (initialComponent, initialEngine) => setSettingsStart({ initialSection: 'components', initialComponent, initialEngine });
  const updates = useUpdateNotice();
  const checkUpdatesManually = async () => {
    const result = await updates.check(true);
    if (result?.status === "updateAvailable") closeSettings();
  };
  const [uiPreferences, setUiPreferences] = useState(loadUiPreferences);
  const aliases = useProjectAliases();
  const [editingRecord, setEditingRecord] = useState<{ projectId: string; taskId?: string } | null>(null);
  const draftTitle = (draft: TaskDraft) => draftDisplayName(draft, t("workspace.newTask"), t("project.reshoot"), t("inputs.mixed"), aliases.get(draft.sourceProjectId));
  const [telemetryBusy, setTelemetryBusy] = useState(false);
  const telemetryRequestRevision = useRef(0);
  const telemetryRequestPending = useRef(false);
  const [inputMenuOpen, setInputMenuOpen] = useState(false);
  const [taskWorkspace, setTaskWorkspace] = useState(loadStartupTaskWorkspace);
  const taskWorkspaceRef = useRef(taskWorkspace);
  taskWorkspaceRef.current = taskWorkspace;
  const startupSelectionPending = useRef(true);
  const [overviewReady, setOverviewReady] = useState(false);
  const [verifiedOverview, setVerifiedOverview] = useState(false);
  const [browsable, setBrowsable] = useState<ProjectSummary[]>([]);
  const overviewApplied = useRef(false);
  const applyProjects = useCallback((overview: import('../types/pipeline').ProjectOverview) => {
    overviewApplied.current = true;
    useAppStore.getState().setProjects(overview.projects);
    setBrowsable(overview.pendingProjects ?? []);
    setVerifiedOverview(true);
  }, []);
  useEffect(() => {
    if (!desktop.enabled || overviewApplied.current) return;
    let disposed = false;
    const selected = taskWorkspaceRef.current.selected;
    const request = initialProjects ?? getStartupProjects(selected.kind === 'project' ? selected.id : undefined);
    void request.then(rows => {
      if (!disposed && !overviewApplied.current && rows?.length) setBrowsable(rows);
    }).catch(() => { /* The disposable summary never blocks a full read. */ });
    return () => { disposed = true; };
  }, [desktop.enabled, initialProjects]);
  const [runtimeReady, setRuntimeReady] = useState(false);
  const [engineCheckComplete, setEngineCheckComplete] = useState(false);
  const [runGateBusy, setRunGateBusy] = useState(false);
  const [autoRunNext, setAutoRunNext] = useState(false);
  const [retraining, setRetraining] = useState<Retraining>();
  // Cover the short gap between accepting the dialog and the first desktop
  // event as well. A preview opened here must never retain write access.
  const retrainingProject = useRef<string | undefined>(undefined);
  const [preflight, setPreflight] = useState<PreflightSession | null>(null);
  const preflightRef = useRef<PreflightSession | null>(null);
  const queueCheckingRef = useRef(false);
  const queueCompletionRef = useRef<Promise<void> | null>(null);
  const [queueChecking, setQueueChecking] = useState(false);
  const [queueInputNotice, setQueueInputNotice] = useState<string | null>(null);
  const queueIssueDraftIdRef = useRef<string | null>(null);
  useEffect(() => () => {
    preflightRef.current?.resolve(null); preflightRef.current = null;
  }, []);
  const [inputDropActive, setInputDropActive] = useState(false);
  const [advancedSamplingOpen, setAdvancedSamplingOpen] = useState(false);
  const inputSelectionRevisions = useRef(new Map<string, number>());
  const pendingMaskPicker = useRef<{ draftId: string; revision: number } | null>(null);
  const [draftDrag, setDraftDrag] = useState<{ id: string; insertionIndex: number } | null>(null);
  const draftDragRef = useRef(draftDrag);
  draftDragRef.current = draftDrag;
  const draftDragHoldRef = useRef<DraftDragHold | null>(null);
  const suppressDraftSelectionRef = useRef<string | null>(null);
  const [reorderAnnouncement, setReorderAnnouncement] = useState("");
  const [activeDraftId, setActiveDraftId] = useState<string | null>(() => taskWorkspace.drafts.find((draft) => draft.running)?.id ?? null);
  const [activeProjectId, setActiveProjectId] = useState<string | null>(null);
  const [projectDetail, setProjectDetail] = useState<ProjectTaskDetail | null>(null);
  const [projectEstimate, setProjectEstimate] = useState<{ projectId: string; value: Awaited<ReturnType<typeof estimateProjectRuntime>> } | null>(null);
  const [projectDetailLoading, setProjectDetailLoading] = useState(false);
  const [projectDetailError, setProjectDetailError] = useState<{ projectId: string; message: string; occurredAt: number } | null>(null);
  const [projectActionError, setProjectActionError] = useState<{ projectId: string; runId?: string; code?: string; message: string; occurredAt: number; errorContext?: FailureContext } | null>(null);
  const [globalDetailError, setGlobalDetailError] = useState<DetailErrorRecord | null>(null);
  const dismissedErrorThrough = useRef(new Map<string, number>());
  const [dismissedErrorRevision, setDismissedErrorRevision] = useState(0);
  const [expandedGroups, setExpandedGroups] = useState<TaskGroupVisibility>(loadTaskGroupVisibility);
  const [reshootBusy, setReshootBusy] = useState(false);
  const [importMenuOpen, setImportMenuOpen] = useState(false);
  const [gaussianImportSelectionId, setGaussianImportSelectionId] = useState<string | null>(null);
  const [unsupportedInput, setUnsupportedInput] = useState<InputAdmissionReason | null>(null);
  const gaussianImportSelectionRef = useRef(gaussianImportSelectionId);
  gaussianImportSelectionRef.current = gaussianImportSelectionId;
  const inputModalOpen = useRef(false);
  inputModalOpen.current = Boolean(!desktop.writable || unsupportedInput || gaussianImportSelectionId || preflight || retraining || settingsOpen || failurePresentation || showCancellationOverlay || (telemetryPreferences && !telemetryPreferences.consentDecided));
  const drafts = taskWorkspace.drafts;
  const catalog = useMemo(() => new Map(store.projects.map(project => [project.id, project])), [store.projects]);
  // The catalog may discover the ready project before its owner has bound it.
  // Keep the task row and its continuation action, without giving it a project path.
  const reservedRows = useMemo(() => {
    const rows = new Map<string, string>();
    for (const task of Object.values(sharedTasks)) {
      if (task.project_id || task.project_deleted || !task.reserved_project_id) continue;
      const project = catalog.get(task.reserved_project_id);
      if (project && project.workspaceTaskId === task.task_id && project.taskKind !== "steps"
        && !project.adoptedArtifactId && !project.finalPly && project.status !== "completed") {
        rows.set(project.id, task.task_id);
      }
    }
    return rows;
  }, [catalog, sharedTasks]);
  const selectedOwner = taskWorkspace.selected.kind === "project" && reservedRows.get(taskWorkspace.selected.id);
  const selectedTask: TaskSelection = selectedOwner ? { kind: "task", id: selectedOwner } : taskWorkspace.selected;
  const provisional = useMemo(() => {
    const rows = new Map(browsable.filter(project => !catalog.has(project.id)).map(project => [project.id, project]));
    for (const task of Object.values(sharedTasks)) {
      if (task.project_id && (taskIsActive(task) || task.project_deleted)) rows.delete(task.project_id);
    }
    return rows;
  }, [catalog, browsable, sharedTasks]);
  const selectedPreview = provisional.get(selectedTask.kind === 'project' ? selectedTask.id
    : selectedTask.kind === 'task' ? sharedTasks[selectedTask.id]?.project_id ?? '' : '');
  const submittedTasks = useMemo(() => projectTasks(sharedTasks)
    .filter(task => !task.project_id || !provisional.has(task.project_id)), [sharedTasks, provisional]);
  const selectedSharedTask = selectedPreview ? null : selectedTask.kind === "task" ? sharedTasks[selectedTask.id] : selectedTask.kind === "project" ? submittedTasks.find(task => task.project_id === selectedTask.id) : null;
  const submittedGroup = useCallback((task: import("../types/tasks").SharedTask): TaskGroupKey => {
    const project = task.project_id && catalog.get(task.project_id);
    // Once a model has been adopted, the catalog owns its availability independently of the original run.
    if (project && project.adoptedArtifactId) {
      return project.status === "completed" && project.finalPly ? "completed" : "unfinished";
    }
    if (task.status === "created" || taskIsActive(task)) return "new";
    return task.status === "completed" ? "completed" : "unfinished";
  }, [catalog]);
  const { new: submittedNew, completed: submittedCompleted, unfinished: submittedUnfinished } =
    useMemo(() => groupTaskRows(submittedTasks, submittedGroup), [submittedTasks, submittedGroup]);
  const liveOperation = desktop.snapshot?.operations.find(item => item.operationId === desktop.snapshot?.active);
  const activeProjectIds = new Set(submittedTasks.filter(taskIsActive).map(task => task.project_id));
  if (liveOperation?.projectId) activeProjectIds.add(liveOperation.projectId);
  if (engineRun.run) activeProjectIds.add(engineRun.run.projectId);
  if (activeProjectId) activeProjectIds.add(activeProjectId);
  const editingUnavailable = Boolean(editingRecord && (activeProjectIds.has(editingRecord.projectId)
    || (editingRecord.taskId ? sharedTasks[editingRecord.taskId]?.project_id !== editingRecord.projectId
      : !catalog.has(editingRecord.projectId) || catalog.get(editingRecord.projectId)?.status === "running")));
  useEffect(() => setEditingRecord(null), [selectedTask.kind, selectedTask.id, viewMode, editingUnavailable]);
  useEffect(() => {
    // Focused rows handle their own shortcut. A click on empty space returns
    // keyboard focus to the page, where F2 targets the visible selection only.
    const renameSelection = (event: KeyboardEvent) => {
      if (!isRenameShortcut(event) || inputModalOpen.current || document.activeElement !== document.body) return;
      if (event.target !== document.body && event.target !== document && event.target !== window) return;
      const pane = projectsPaneRef.current;
      if (!pane || pane.querySelector(".record-name-editor") || document.querySelector('[aria-modal="true"], [role="menu"], [role="listbox"], .engine-diagnostics-panel')) return;
      const pencil = pane.querySelector<HTMLButtonElement>(".project-group-content:not([hidden]) .project-row.selected .record-rename");
      if (pencil) { event.preventDefault(); pencil.click(); }
    };
    window.addEventListener("keydown", renameSelection);
    return () => window.removeEventListener("keydown", renameSelection);
  }, []);
  const externalTaskIds = useRef(new Set<string>());
  externalTaskIds.current = new Set(Object.values(sharedTasks)
    .filter(task => task.source === 'cli' || task.source === 'mcp' || task.agent_created).map(task => task.task_id));
  const submittedIdsRef = useRef(new Set<string>());
  submittedIdsRef.current = new Set(Object.values(sharedTasks)
    .filter(task => !externalTaskIds.current.has(task.task_id)).map(task => task.task_id));
  // Keep the submitted draft as an in-memory queue position until training ends.
  // Its desktop project owns the visible row and all recovery after admission.
  if (engineRun.run?.draftId) submittedIdsRef.current.add(engineRun.run.draftId);
  const submittedIdsKey = [...submittedIdsRef.current].sort().join('|');
  const visibleDrafts = drafts.filter(draft => !submittedIdsRef.current.has(draft.id));
  const selectedDraft = selectedTask.kind === "draft" ? drafts.find((draft) => draft.id === selectedTask.id) ?? null : null;
  const selectedEngines = selectedDraft?.engineSettings ?? defaultEngines;
  const selectedCustom = selectedDraft?.kind === 'generation' && customEngines(selectedEngines);
  const selectedHasVideoInput = selectedDraft?.inputs
    ? selectedDraft.inputs.mode === 'materials' && selectedDraft.inputs.items.some(item => item.source.kind === 'video' && !!item.source.path)
    : !!(selectedDraft?.inputPath && !selectedDraft.colmapDiscovery && selectedDraft.inputType === 'video');
  useEffect(() => setAdvancedSamplingOpen(false), [selectedTask.kind, selectedTask.id, selectedHasVideoInput]);
  const selectedProject = !selectedPreview && selectedTask.kind === "project"
    ? catalog.get(selectedTask.id)
      ?? (projectDetail?.project.id === selectedTask.id ? projectDetail.project : null)
    : null;
  const detailContextKey = selectedSharedTask ? `task:${selectedSharedTask.task_id}` : selectedDraft ? `draft:${selectedDraft.id}` : selectedProject ? `project:${selectedProject.id}` : "global";
  const missingEngines = store.engines.filter((engine) => !engineReady(engine));
  const generationReady = engineCheckComplete && initialSnapshotReady && overviewReady && missingEngines.length === 0;
  const catalogProjects = useMemo(() => {
    const sharedProjectIds = new Set(submittedTasks.map(task => task.project_id));
    return store.projects.filter(project => !sharedProjectIds.has(project.id) && !reservedRows.has(project.id) && (project.status === "completed" ||
      !drafts.some(draft => draft.running && (draft.linkedProjectId === project.id || draft.id === project.workspaceTaskId))));
  }, [drafts, store.projects, submittedTasks, reservedRows]);
  const activitySyncKey = desktop.snapshot?.operations.filter(item => item.projectId)
    .map(item => [item.projectId, item.operationId, item.status].join(":")).join("|") ?? "";
  const projectSyncKey = (desktop.snapshot?.catalogRevision ? desktop.snapshot.catalogRevision + ':' : '') + activitySyncKey + ";" + Object.values(sharedTasks).filter(task => task.project_id && !task.project_deleted)
    .map(task => `${task.project_id}:${task.run_id}:${task.status}`).sort().join("|");
  const lastProjectSyncKey = useRef<string | null>(null);
  useEffect(() => {
    // The initial overview already discovers the catalog and reconciles task
    // status. Do not rescan it just because the initial task list arrived.
    if (!initialSnapshotReady) return;
    if (lastProjectSyncKey.current === null) { lastProjectSyncKey.current = projectSyncKey; return; }
    if (!overviewReady || lastProjectSyncKey.current === projectSyncKey) return;
    lastProjectSyncKey.current = projectSyncKey;
    if (projectSyncKey === ";" && !desktop.enabled) return;
    let disposed = false;
    void getProjectOverview().then(overview => {
      if (!disposed) applyProjects(overview);
    }).catch(() => { /* Shared snapshots still supply status and results; manual refresh retries metadata. */ });
    return () => { disposed = true; };
  }, [projectSyncKey, initialSnapshotReady, overviewReady, desktop.enabled, applyProjects]);
  const progressEvent = useMemo(() => {
    if (!store.latestEvent || !["failed", "cancelled"].includes(store.latestEvent.stage)) return store.latestEvent;
    return [...store.events].reverse().find((event) => isProgressEvent(event) && !["failed", "cancelled"].includes(event.stage)) ?? null;
  }, [store.events, store.latestEvent]);
  const currentMessage = useProgressMessage(store.phase, progressEvent?.stage ?? null, store.events, store.latestRuntime, progressEvent ?? undefined);
  const liveActivity = useTaskActivityLog(selectedSharedTask ? null : store.liveTask?.task_id, store.liveTask?.run_id,
    store.phase === 'running', store.events, locale);
  const messageOf = useCallback((error: unknown) => rawMessageOf(error) ?? t("error.generic"), [t]);
  const runBusy = isRunning || runGateBusy || desktopBusy || !desktop.writable;
  const [continuationSelections, setContinuationSelections] = useState<Record<string, GpuSelection>>({});
  const resumeContext = selectedSharedTask && !taskIsActive(selectedSharedTask) && selectedSharedTask.status !== "completed"
    ? { key: `task:${selectedSharedTask.task_id}`, saved: selectedSharedTask.gpu_selection, resolved: selectedSharedTask.resolved_hardware, frozen: Boolean(selectedSharedTask.resolved_hardware) }
    : !selectedSharedTask && selectedProject && selectedProject.taskKind !== "steps" && selectedProject.status !== "completed" && selectedProject.status !== "running"
      && projectDetail?.project.id === selectedProject.id
      ? { key: `project:${selectedProject.id}`, saved: projectDetail.gpuSelection, resolved: projectDetail.resolvedHardware, frozen: Boolean(projectDetail.resolvedHardware) }
      : null;
  // Use the saved material mode for both the row and its device hint.
  const sharedDetail = useTaskProjectDetail(selectedSharedTask);
  const savedDetail = selectedSharedTask ? sharedDetail
    : projectDetail?.project.id === selectedProject?.id ? projectDetail : null;
  const continuationNormalsOnly = Boolean(resumeContext) && savedNormalsOnly(
    selectedSharedTask ? savedTaskInputs(selectedSharedTask, sharedDetail) : savedDetail?.inputs,
    selectedSharedTask?.runs?.find(run => run.run_id === selectedSharedTask.run_id)?.run_observations,
    savedDetail?.video, savedDetail?.imageSequence,
  );
  const hardware = useGenerationHardware(selectedDraft,
    // Resource metadata and the ordinary GPU inventory load in parallel.
    engineCheckComplete && (runtimeReady || initialSnapshotReady) && viewMode === "tasks" && !runBusy && !settingsOpen && !selectedCustom
      && !openingPreviewProjectId && !closingPreviewProjectId && !selectedDraft?.running && !submittedIdsRef.current.has(selectedDraft?.id ?? ""),
    settingsOpen, resumeContext
      ? [resumeContext.resolved?.selection ?? resumeContext.saved, resumeContext.frozen ? undefined : continuationSelections[resumeContext.key]]
      : [], continuationNormalsOnly);
  const geometryStatusId = useId();
  const selectedGenerationDevice = selectedDevice(hardware.hardware, hardware.selection);
  const fewPhotos = preflight?.questions.some(question => question.kind === 'smallImages');
  const components = useOptionalComponents(!!hardware.hardware && (fewPhotos || selectedCustom || drafts.some(d => !d.running && customEngines(d.engineSettings))));
  // A queue may outlive the inspector that started it, including an installation
  // or hardware refresh. Read the current catalog for every queued draft.
  const componentsRef = useRef(components);
  componentsRef.current = components;
  const draftEnginesAvailable = (draft: TaskDraft) => {
    const settings = draft.engineSettings;
    if (!settings || !customEngines(settings)) return true;
    const { catalog, loading, active } = componentsRef.current;
    return controlRevision != null && !loading && !active
      && requiredCoreReady(settings, useAppStore.getState().engines, draft.inputType === 'video'
        || (draft.inputs?.mode === 'materials' && draft.inputs.items.some(i => i.source.kind === 'video')))
      && enginesReady(settings, catalog, hardware.deviceFor(draft));
  };
  const draftReady = (draft: TaskDraft) => customEngines(draft.engineSettings)
    ? engineCheckComplete && initialSnapshotReady && overviewReady && draftEnginesAvailable(draft) && !engineInputIssue(draft)
    : generationReady;
  const queuedDrafts = queuedDraftIds(drafts, activeDraftId, autoRunNext, !!store.projectsRoot, draftReady);
  const assistanceReady = capabilityReady(hardware.capability);
  const assistanceBlocked = !autoRunNext && selectedDraft?.geometryAssistanceEnabled && !assistanceReady;
  useEffect(() => {
    if (startupSelectionPending.current) {
      if (!initialSnapshotReady || !overviewReady) return;
      startupSelectionPending.current = false;
      setTaskWorkspace(workspace => {
        // Match the visible new-task list: submitted new/active tasks first,
        // then the editable drafts in their saved order.
        const firstTask = submittedNew[0];
        const firstDraft = workspace.drafts.find(draft => !submittedIdsRef.current.has(draft.id));
        const selected: TaskSelection | null = firstTask ? { kind: "task", id: firstTask.task_id }
          : firstDraft ? { kind: "draft", id: firstDraft.id } : null;
        if (selected) return workspace.selected.kind === selected.kind && workspace.selected.id === selected.id
          ? workspace : { ...workspace, selected };
        const ordinal = nextGenerationOrdinal(workspace.drafts);
        const draft = createGenerationDraft(ordinal, useAppStore.getState().plannerEnabled);
        return { ...workspace, drafts: [...workspace.drafts, draft], selected: { kind: "draft", id: draft.id }, nextOrdinal: Math.max(workspace.nextOrdinal, ordinal + 1) };
      });
      return;
    }
    setTaskWorkspace(workspace => workspace.selected.kind === "draft" && submittedIdsRef.current.has(workspace.selected.id)
      ? { ...workspace, selected: { kind: "task", id: workspace.selected.id } }
      : workspace);
  }, [initialSnapshotReady, overviewReady, submittedTasks, catalog]);

  const mutateTaskWorkspace = useCallback((updater: (workspace: typeof taskWorkspace) => typeof taskWorkspace) => {
    const previous = taskWorkspaceRef.current;
    let next = updater(previous);
    if (next.selected.kind !== previous.selected.kind || next.selected.id !== previous.selected.id) startupSelectionPending.current = false;
    const pending = pendingMaskPicker.current;
    if (pending && (next.selected.kind !== previous.selected.kind || next.selected.id !== previous.selected.id)) {
      pendingMaskPicker.current = null;
      next = { ...next, drafts: next.drafts.map(draft => draft.id === pending.draftId ? { ...draft, maskSelectionPending: false } : draft) };
    }
    taskWorkspaceRef.current = next;
    setTaskWorkspace(next);
  }, []);

  const updateDraft = useCallback((id: string, update: Partial<TaskDraft> | ((draft: TaskDraft) => Partial<TaskDraft>)) => {
    mutateTaskWorkspace((workspace) => ({
      ...workspace,
      drafts: workspace.drafts.map((draft) => {
        if (draft.id !== id) return draft;
        const patch = typeof update === "function" ? update(draft) : update;
        const errorStamp = Object.prototype.hasOwnProperty.call(patch, "error")
          ? { errorAt: patch.error ? Date.now() : null, errorContext: patch.errorContext }
          : {};
        return { ...draft, ...patch, ...errorStamp };
      }),
    }));
  }, [mutateTaskWorkspace]);

  useEngineMaterials(drafts, preflight?.questions, updateDraft);

  const cancelPendingMaskPicker = useCallback(() => {
    const pending = pendingMaskPicker.current;
    if (!pending) return;
    pendingMaskPicker.current = null;
    updateDraft(pending.draftId, { maskSelectionPending: false });
  }, [updateDraft]);

  // Returning to a draft must not revive a native picker from its old inspector.
  useEffect(() => { cancelPendingMaskPicker(); }, [selectedTask.kind, selectedTask.id, viewMode, cancelPendingMaskPicker]);

  useEffect(() => {
    if (selectedDraft && !selectedDraft.running && !selectedDraft.gpuSelection && selectedGenerationDevice) {
      updateDraft(selectedDraft.id, { gpuSelection: deviceSelection(selectedGenerationDevice) });
    }
  }, [selectedDraft?.id, selectedDraft?.running, selectedDraft?.gpuSelection, selectedGenerationDevice, updateDraft]);

  useGpsDetection(drafts, updateDraft);
  useEffect(() => {
    const task = store.liveTask;
    const summary = task?.gps_assistance;
    const draft = drafts.find(candidate => candidate.id === activeDraftId && candidate.running);
    if (!task || !summary || !draft?.inputAnalyses || task.task_id !== draft.id || draft.inputs?.mode !== 'materials'
      || (draft.linkedProjectId && task.project_id !== draft.linkedProjectId)) return;
    // Only structured summaries from this live run may update known sources.
    // A task-wide log line cannot establish which source supplied usable GPS.
    const detected = new Set(summary.detectedSourceIds);
    let changed = false;
    const inputAnalyses = Object.fromEntries(Object.entries(draft.inputAnalyses).map(([id, analysis]) => {
      if (!detected.has(id)) return [id, analysis];
      const gpsFallback = summary.status === 'fallback' || summary.status === 'unavailable';
      if (analysis.gpsDetected && analysis.gpsFallback === gpsFallback) return [id, analysis];
      changed = true;
      return [id, { ...analysis, gpsDetected: true, gpsFallback }];
    }));
    if (changed) updateDraft(draft.id, { inputAnalyses });
  }, [store.liveTask, drafts, activeDraftId, updateDraft]);

  useEffect(() => {
    if (!store.error) {
      setGlobalDetailError(null);
      return;
    }
    const occurredAt = store.errorAt ?? Date.now();
    setGlobalDetailError((current) => current?.occurredAt === occurredAt && current.message === store.error
      ? current
      : { message: store.error!, occurredAt, source: "global", contextKey: detailContextKey });
  }, [detailContextKey, store.error, store.errorAt]);

  const visibleDetailError = useMemo<DetailErrorRecord | null>(() => {
    const candidates: DetailErrorRecord[] = [];
    if (selectedDraft?.error && selectedDraft.error !== selectedDraft.inputError) candidates.push({
      message: selectedDraft.error,
      errorContext: selectedDraft.errorContext,
      occurredAt: selectedDraft.errorAt ?? 0,
      source: "draft",
      contextKey: detailContextKey,
    });
    if (selectedProject) {
      if (projectActionError?.projectId === selectedProject.id) candidates.push({ ...projectActionError, source: "action", contextKey: detailContextKey });
      if (projectDetailError?.projectId === selectedProject.id) candidates.push({ ...projectDetailError, source: "detail", contextKey: detailContextKey });
      if (selectedProject.failureMessage) candidates.push({
        message: selectedProject.failureMessage,
        occurredAt: timestampOf(selectedProject.completedAt ?? selectedProject.createdAt),
        source: "persisted",
        contextKey: detailContextKey,
      });
    }
    if (globalDetailError?.contextKey === detailContextKey) candidates.push(globalDetailError);
    const dismissedAt = dismissedErrorThrough.current.get(detailContextKey) ?? -1;
    return candidates
      .filter((error) => error.occurredAt > dismissedAt)
      .sort((left, right) => right.occurredAt - left.occurredAt || ERROR_SOURCE_PRIORITY[right.source] - ERROR_SOURCE_PRIORITY[left.source])[0] ?? null;
  }, [detailContextKey, dismissedErrorRevision, globalDetailError, projectActionError, projectDetailError, selectedDraft, selectedProject]);

  const closeVisibleDetailError = useCallback(() => {
    if (!visibleDetailError) return;
    dismissedErrorThrough.current.set(visibleDetailError.contextKey, visibleDetailError.occurredAt);
    setDismissedErrorRevision((revision) => revision + 1);
    if (visibleDetailError.source === "draft" && selectedDraft) updateDraft(selectedDraft.id, { error: null });
    if (visibleDetailError.source === "action") setProjectActionError(null);
    if (visibleDetailError.source === "detail") setProjectDetailError(null);
    if (visibleDetailError.source === "global") store.setError(null);
  }, [selectedDraft, store.setError, updateDraft, visibleDetailError]);

  const changeRuntimePanelPreference = useCallback((showRuntimePanel: boolean) => {
    setUiPreferences((current) => {
      const next = { ...current, showRuntimePanel };
      saveUiPreferences(next);
      return next;
    });
  }, []);

  const claimRunGate = useCallback(() => {
    if (!desktop.canStart(controlRevision) || pipelineCommandPending.current || useAppStore.getState().phase === "running") return false;
    // A new operation supersedes a failure that has not yet been presented.
    invalidateFailurePreparation();
    pipelineCommandPending.current = true;
    pipelineCommandRevision.current += 1;
    setRunGateBusy(true);
    return true;
  }, [controlRevision, desktop.canStart, invalidateFailurePreparation]);

  const releaseRunGate = useCallback(() => {
    pipelineCommandPending.current = false;
    setRunGateBusy(false);
  }, []);

  const setAutoQueueEnabled = useCallback((enabled: boolean) => {
    autoRunNextRef.current = enabled;
    queueRevisionRef.current += 1;
    setAutoRunNext(enabled);
  }, []);

  const queueControlRevision = useRef(controlRevision);
  useEffect(() => {
    const switched = queueControlRevision.current != null && queueControlRevision.current !== controlRevision;
    queueControlRevision.current = controlRevision;
    if (switched || desktop.snapshot?.agent || desktop.snapshot?.settling || desktop.syncFailed || desktop.closeRequested) {
      setAutoQueueEnabled(false);
      queueIssueDraftIdRef.current = null;
      setQueueInputNotice(null);
    }
  }, [controlRevision, desktop.snapshot?.agent, desktop.snapshot?.settling, desktop.syncFailed, desktop.closeRequested, setAutoQueueEnabled]);

  const stopDesktopExecution = () => {
    if (activeDraftId && autoRunNextRef.current && (desktop.snapshot?.active === activeDraftId
      || (engineRun.run?.draftId === activeDraftId && liveOperation?.projectId === engineRun.run.projectId))) setAutoQueueEnabled(false);
    return desktop.stop();
  };

  async function refreshStoppedCommand() {
    const command = pipelineCommandRevision.current;
    setAutoQueueEnabled(false);
    queueIssueDraftIdRef.current = null;
    setQueueInputNotice(null);
    const [refreshed] = await Promise.all([refreshTasks().catch(() => null), desktop.refresh()]);
    const current = useAppStore.getState();
    // Only retire this command's optimistic start after a successful snapshot
    // proves no task is active. New live events and failed refreshes win.
    if (refreshed && !refreshed.hasActiveTask && pipelineCommandPending.current
      && pipelineCommandRevision.current === command && current.phase === 'running'
      && !current.liveTask && !current.latestEvent) current.setPhase('idle');
  }

  const showUnsupportedInput = useCallback((reason: InputAdmissionReason) => {
    setAutoQueueEnabled(false);
    setUnsupportedInput(reason);
    setInputDropActive(false);
  }, [setAutoQueueEnabled]);

  useEffect(() => {
    if (!selectedDraft?.inputRejection || selectedDraft.running) return;
    const key = `${selectedDraft.id}:${selectedDraft.inputPath}:${selectedDraft.inputRejection}`;
    if (inputRejectionNotices.current.has(key)) return;
    inputRejectionNotices.current.add(key);
    showUnsupportedInput(selectedDraft.inputRejection);
  }, [selectedDraft?.id, selectedDraft?.inputPath, selectedDraft?.inputRejection, selectedDraft?.running, showUnsupportedInput]);

  function finishPreflight(answers: PreflightAnswers | null) {
    const session = preflightRef.current;
    preflightRef.current = null;
    setPreflight(null);
    session?.resolve(answers);
  }

  function vggtEligibility({ draft }: PreflightQuestion): VggtAdvice {
    const engineSettings: EngineSettings = { ...customRecipe(draft), sfm: 'vggt-mu' };
    const current = drafts.find(item => item.id === draft.id);
    const issue = engineInputIssue({ ...draft, engineMaterialCheck: current?.engineMaterialCheck, engineSettings });
    if (issue === 'checking') return { state: 'checking' };
    if (issue) return { state: 'input', reason: engineInputMessage(locale, issue) };
    if (components.loading || components.active) return { state: 'checking' };
    const item = components.catalog?.items.find(item => item.id === 'vggt-mu');
    const device = hardware.deviceFor(draft);
    if (!item) return { state: 'device', reason: t(components.error ?? 'parts.catalogError') };
    if (!device) return { state: 'device', reason: t('parts.gpuRequired') };
    const hardwareIssue = hardwareBlock(item, device);
    if (hardwareIssue) return { state: 'device', reason: componentHardwareMessage(item, locale, device, hardwareIssue) };
    const blocked = componentBlock(item, device);
    return blocked ? { state: 'missing', reason: t(blocked) } : { state: 'ready' };
  }

  function selectVggt(question: PreflightQuestion) {
    if (vggtEligibility(question).state !== 'ready') return;
    const draft = taskWorkspaceRef.current.drafts.find(item => item.id === question.draft.id);
    if (!draft || !desktop.writable || draft.running || preflightSnapshot(draft) !== question.snapshot) return;
    queueRevisionRef.current += 1;
    setAutoQueueEnabled(false);
    updateDraft(draft.id, { engineSettings: { ...customRecipe(draft), sfm: 'vggt-mu' }, error: null });
    selectDraft(draft.id);
  }

  async function confirmPreflight(questions: PreflightQuestion[], finalLabel: string): Promise<PreflightAnswers | null> {
    if (!questions.length) return {};
    if (preflightRef.current) return null;
    const answers = await new Promise<PreflightAnswers | null>(resolve => {
      const session = { questions, finalLabel, resolve };
      preflightRef.current = session;
      setPreflight(session);
    });
    if (!answers || !questions.every(question => answerIsValid(question, answers[question.id]))) return null;
    // Apply answers atomically only to the exact task/input snapshots shown.
    for (const question of questions) {
      const current = taskWorkspaceRef.current.drafts.find(draft => draft.id === question.draft.id);
      if (!current || current.inputChecking || current.maskSelectionPending || preflightSnapshot(current) !== question.snapshot) {
        if (current) updateDraft(current.id, { error: t('preflight.changed') });
        return null;
      }
    }
    return answers;
  }

  // Queued drafts may target a different card from the visible preview.
  // The generation admission call waits for that card and stops the queue on failure.
  const canStartWithAssistance = (draft: TaskDraft, gpu: GpuSelection) =>
    !draft.geometryAssistanceEnabled || autoRunNextRef.current || hardware.readyFor(draft, gpu);
  const chooseDraftDevice = (selection: GpuSelection) => {
    if (!selectedDraft || selectedDraft.running || runGateBusy) return;
    queueRevisionRef.current += 1;
    updateDraft(selectedDraft.id, { gpuSelection: selection, error: null });
  };

  function continuationGpu(key: string, saved?: GpuSelection | null, frozen = false): { ready: boolean; selection?: GpuSelection } {
    // Never require a new hardware probe merely to reconcile a saved
    // publication. The backend validates the actual saved route if it needs
    // to run engines, and no replacement device is supplied here.
    if (frozen || saved) return { ready: true };
    const selected = continuationSelections[key];
    if (selectedDevice(hardware.hardware, selected)) return { ready: true, selection: selected };
    if (!selected && hardware.hardware?.inventory.devices.length === 1) {
      const device = defaultDevice(hardware.hardware);
      if (device) return { ready: true, selection: deviceSelection(device) };
    }
    return { ready: false };
  }

  const resumeChoice = resumeContext ? continuationGpu(resumeContext.key, resumeContext.saved, resumeContext.frozen) : { ready: true };
  const needsResumeChoice = Boolean(resumeContext && !resumeContext.frozen && !resumeContext.saved);
  useEffect(() => {
    if (!resumeContext || !needsResumeChoice || resumeContext.saved || continuationSelections[resumeContext.key]) return;
    const device = defaultDevice(hardware.hardware);
    if (device) setContinuationSelections(current => ({ ...current, [resumeContext.key]: deviceSelection(device) }));
  }, [resumeContext?.key, resumeContext?.saved, needsResumeChoice, hardware.hardware, continuationSelections]);
  const resumeHardwareSelector = needsResumeChoice && resumeContext
    ? <GenerationGpuSelector hardware={hardware.hardware} probe={hardware.probe}
      selection={continuationSelections[resumeContext.key] ?? resumeContext.saved}
      disabled={runBusy} onRefresh={hardware.refresh} onSelect={selection => setContinuationSelections(current => ({ ...current, [resumeContext.key]: selection }))} />
    : null;
  const resumeSelectedDevice = needsResumeChoice && resumeContext
    ? selectedDevice(hardware.hardware, continuationSelections[resumeContext.key] ?? resumeContext.saved) : undefined;
  const resumeSelectionAcceleration = resumeSelectedDevice
    ? hardware.hardware?.accelerations?.[resumeSelectedDevice.localDeviceId] ?? null : null;
  // A historical read-only device must match its saved identity. For a
  // continuation with an editable selector, show the prospective device.
  const resumeGeometrySelection = resumeContext
    ? resumeContext.resolved?.selection ?? resumeChoice.selection ?? resumeContext.saved ?? continuationSelections[resumeContext.key]
    : selectedSharedTask
      ? selectedSharedTask.resolved_hardware?.selection ?? selectedSharedTask.gpu_selection
      : projectDetail?.resolvedHardware?.selection ?? projectDetail?.gpuSelection;
  const resumeGeometryCapability = hardware.capabilityFor(resumeGeometrySelection);
  const generationHardwarePanel = <GenerationHardwarePanel hardware={hardware.hardware} selection={hardware.selection}
    probe={hardware.probe} check={hardware.selectedCapability?.check}
    status={selectedGenerationDevice ? hardware.hardware?.accelerations?.[selectedGenerationDevice.localDeviceId]
      ?? (selectedGenerationDevice.recommended ? systemAcceleration : null) : null}
    capability={hardware.capability} checking={hardware.selectedCapability?.checking} modelState={hardware.selectedCapability?.modelState} statusId={geometryStatusId} normalsOnly={hardware.onlyNormals}
    disabled={runGateBusy || Boolean(selectedDraft?.running)} onSelect={chooseDraftDevice} onRefresh={hardware.refresh} />;

  function showQueueInputIssue(issue: NonNullable<ReturnType<typeof firstQueueInputIssue>>, starting = false) {
    setAutoQueueEnabled(false);
    queueIssueDraftIdRef.current = issue.draft.id;
    const unresolved=issue.draft.inputs?.mode==='materials'?issue.draft.inputs.items.find(item=>item.projection==='auto'||!issue.draft.inputAnalyses?.[item.id]||(issue.reason==='imageOrder'&&(issue.draft.inputAnalyses?.[item.id]?.imageSequence?.imageCount??0)>100&&!item.confirmedImageOrder)):undefined;
    const inputType=unresolved?(unresolved.source.kind==='video'?'video':'images'):issue.draft.inputType;
    const name=unresolved?basename(sourcePath(unresolved.source)):draftTitle(issue.draft);
    if (issue.draft.inputRejection) {
      setQueueInputNotice(t(inputAdmissionMessageKey(issue.draft.inputRejection)));
      showUnsupportedInput(issue.draft.inputRejection);
    } else if (issue.reason === 'insufficientImages') {
      setQueueInputNotice(t('input.insufficientImages'));
      if (starting) showUnsupportedInput('insufficient_images');
    } else if (issue.reason === 'engine') {
      setQueueInputNotice(locale === 'zh-CN' ? '请检查“' + name + '”的自定义档位和素材。' : 'Check engines and media for “' + name + '”.');
    } else setQueueInputNotice(t(issue.reason==='imageOrder'?'source.queueChooseImageOrder':issue.reason==='colmap'?'source.queueResolveColmap':issue.reason==='projection'?(inputType==='images'?'source.queueChooseImageType':'source.queueChooseType'):issue.reason==='checking'?'source.queueChecking':'source.queueAnalysisFailed',{name}));
    selectDraft(issue.draft.id);
  }

  function chooseVideoProjection(id: string, identity: string, value: import('../types/pipeline').VideoProjection) {
    const draft = taskWorkspaceRef.current.drafts.find(item => item.id === id);
    if (!draft || draft.running || draft.inputChecking || projectionIdentity(draft) !== identity || !draft.projectionDetection?.requiresChoice) return;
    if (value === 'equirectangular' && !draft.projectionDetection.supportedErp) return;
    queueRevisionRef.current += 1;
    updateDraft(id, { videoProjection: value, projectionAnswer: value === 'auto' ? null : { identity, projection: value }, error: null });
    queueIssueDraftIdRef.current = null;
    setQueueInputNotice(null);
  }

  async function checkQueueInputs(enable: boolean) {
    if (!desktop.writable || queueCheckingRef.current || preflightRef.current) return;
    queueCheckingRef.current = true;
    setQueueChecking(true);
    setQueueInputNotice(null);
    let complete!: () => void;
    const revision = queueRevisionRef.current;
    queueCompletionRef.current = new Promise<void>(resolve => { complete = resolve; });
    try {
      while (true) {
        const draft = taskWorkspaceRef.current.drafts.find(item => !item.running && item.inputPath && (item.needsValidation || item.inputChecking || (!(item.kind === 'reshoot' ? item.reshootPlan : item.plan) && !item.inputError && !item.error)));
        if (!draft?.inputPath) break;
        const pending = inputAnalysisPromises.current.get(draft.id);
        if (pending) await pending;
        else if (!draft.inputChecking) {
          if (draft.kind === 'reshoot' && draft.sourceProjectId) await analyzeReshoot(draft.id, draft.sourceProjectId, draft.inputPath, draft.inputType);
          else await analyze(draft.id, draft.inputPath, draft.quality, draft.plannerEnabled);
        }
        else break;
      }
      const issue = firstQueueInputIssue(taskWorkspaceRef.current.drafts, draftEnginesAvailable);
      if (issue) showQueueInputIssue(issue, !enable);
      else {
        queueIssueDraftIdRef.current = null;
        if (enable && revision === queueRevisionRef.current) setAutoQueueEnabled(true);
      }
    } catch (error) {
      setAutoQueueEnabled(false);
      useAppStore.getState().setError(messageOf(error));
    } finally { queueCheckingRef.current = false; queueCompletionRef.current = null; complete(); setQueueChecking(false); }
  }

  // A new ambiguous source stops the queue; type selection stays in its media picker.
  useEffect(() => {
    if (autoRunNext && !queueChecking) {
      const issue = firstQueueInputIssue(drafts, draftEnginesAvailable);
      if (issue && issue.reason !== 'checking') showQueueInputIssue(issue);
    }
  // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [autoRunNext, drafts, queueChecking, components.catalog, components.loading, components.active]);

  const selectDraft = useCallback((id: string) => {
    mutateTaskWorkspace((workspace) => ({ ...workspace, selected: { kind: "draft", id } }));
    setProjectDetail(null);
    setProjectEstimate(null);
    setProjectDetailError(null);
    setProjectActionError(null);
  }, [mutateTaskWorkspace]);

  const selectProject = useCallback((project: ProjectSummary) => {
    // Reselecting the same row doesn't rerun the detail-loading effect.
    const selected = taskWorkspaceRef.current.selected;
    if (selected.kind === 'project' && selected.id === project.id) return;
    mutateTaskWorkspace((workspace) => ({ ...workspace, selected: { kind: "project", id: project.id } }));
    setProjectDetail(null);
    setProjectEstimate(null);
    setProjectDetailError(null);
    setProjectActionError((error) => error?.projectId === project.id ? error : null);
  }, [mutateTaskWorkspace]);

  const promoteCompletedDraft = useCallback((draft: TaskDraft, result: PipelineResult) => {
    const project = completedProjectSummary(result, draft);
    const currentProjects = useAppStore.getState().projects;
    useAppStore.getState().setProjects([
      project,
      ...currentProjects.filter((item) => item.id !== project.id),
    ]);
    const nextIndex = Math.max(0, taskWorkspaceRef.current.drafts.findIndex((item) => item.id === draft.id));
    mutateTaskWorkspace((workspace) => ({
      ...workspace,
      drafts: workspace.drafts.filter((item) => item.id !== draft.id),
      selected: { kind: "project", id: project.id },
    }));
    setProjectDetail(null);
    setProjectEstimate(null);
    setProjectDetailError(null);
    setProjectActionError(null);
    return { project, nextIndex };
  }, [mutateTaskWorkspace]);

  const addGenerationDraft = useCallback(() => {
    queueRevisionRef.current += 1;
    setExpandedGroups((groups) => ({ ...groups, new: true }));
    mutateTaskWorkspace((workspace) => {
      const ordinal = nextGenerationOrdinal(workspace.drafts);
      const draft = createGenerationDraft(ordinal, useAppStore.getState().plannerEnabled);
      return { drafts: [...workspace.drafts, draft], selected: { kind: "draft", id: draft.id }, nextOrdinal: Math.max(workspace.nextOrdinal, ordinal + 1) };
    });
  }, [mutateTaskWorkspace]);

  const toggleTaskGroup = useCallback((group: TaskGroupKey) => {
    setExpandedGroups((groups) => ({ ...groups, [group]: !groups[group] }));
  }, []);

  const chooseGaussianImport = useCallback(async (kind: "file" | "folder") => {
    const revision = ++gaussianSelectionRevision.current;
    setImportMenuOpen(false);
    try {
      const selection = await selectGaussianImportSource(kind);
      if (gaussianSelectionRevision.current !== revision) return;
      if (selection) setGaussianImportSelectionId(selection.selectionId);
    } catch (error) {
      if (gaussianSelectionRevision.current !== revision) return;
      const reason = inputAdmissionReason(error);
      if (reason) showUnsupportedInput(reason);
      else useAppStore.getState().setError(messageOf(error));
    }
  }, [messageOf, showUnsupportedInput]);

  const finishGaussianImport = useCallback((project: ProjectSummary) => {
    useAppStore.getState().setProjects([project, ...useAppStore.getState().projects.filter(item => item.id !== project.id)]);
    setGaussianImportSelectionId(null);
    setExpandedGroups(groups => ({ ...groups, completed: true }));
    selectProject(project);
  }, [selectProject]);

  const relinkImportedSource = useCallback(async (projectId: string) => {
    try {
      const selection = await selectGaussianImportSource("file");
      if (!selection || !desktop.canStart(controlRevision)) return;
      const updated = await relinkImportedProject(projectId, selection.selectionId, controlRevision);
      const projects = useAppStore.getState().projects;
      useAppStore.getState().setProjects(projects.map(item => item.id === updated.id ? updated : item));
      setProjectDetail(null);
    } catch (error) {
      setProjectActionError({ projectId, message: messageOf(error), occurredAt: Date.now() });
    }
  }, [messageOf, desktop.canStart, controlRevision]);

  const removeDraft = useCallback((id: string) => {
    queueRevisionRef.current += 1;
    mutateTaskWorkspace((workspace) => {
      const target = workspace.drafts.find((draft) => draft.id === id);
      if (!target || target.running) return workspace;
      let drafts = workspace.drafts.filter((draft) => draft.id !== id);
      let nextOrdinal = workspace.nextOrdinal;
      if (!drafts.some((draft) => draft.kind === "generation" && !draft.running)) {
        const ordinal = nextGenerationOrdinal(drafts);
        drafts = [...drafts, createGenerationDraft(ordinal, useAppStore.getState().plannerEnabled)];
        nextOrdinal = Math.max(nextOrdinal, ordinal + 1);
      }
      const selected = workspace.selected.kind === "draft" && workspace.selected.id === id
        ? { kind: "draft" as const, id: drafts[0].id }
        : workspace.selected;
      return { drafts, selected, nextOrdinal };
    });
  }, [mutateTaskWorkspace]);

  const applyDraftOrder = useCallback((draftId: string, insertionIndex: number) => {
    if (submittedIdsRef.current.has(draftId)) return;
    queueRevisionRef.current += 1;
    mutateTaskWorkspace((workspace) => ({
      ...workspace,
      drafts: reorderDrafts(workspace.drafts, draftId, insertionIndex),
    }));
  }, [mutateTaskWorkspace]);

  const moveDraftWithKeyboard = useCallback((draftId: string, offset: -1 | 1) => {
    if (submittedIdsRef.current.has(draftId)) return;
    queueRevisionRef.current += 1;
    mutateTaskWorkspace(workspace => {
      const visible = workspace.drafts.filter(draft => !draft.running && !submittedIdsRef.current.has(draft.id));
      const position = visible.findIndex(draft => draft.id === draftId);
      const target = visible[position + offset];
      if (position < 0 || !target) return workspace;
      const boundary = workspace.drafts.findIndex(draft => draft.id === target.id) + (offset === 1 ? 1 : 0);
      const drafts = reorderDrafts(workspace.drafts, draftId, boundary);
      setReorderAnnouncement(t("workspace.reordered", { position: position + offset + 1 }));
      return { ...workspace, drafts };
    });
  }, [mutateTaskWorkspace, t]);

  const activateDraftDrag = useCallback((hold: DraftDragHold) => {
    if (draftDragHoldRef.current !== hold || hold.active) return false;
    const currentDraft = taskWorkspaceRef.current.drafts.find((draft) => draft.id === hold.draftId);
    if (!currentDraft || currentDraft.running || submittedIdsRef.current.has(hold.draftId)) {
      if (hold.target.hasPointerCapture(hold.pointerId)) hold.target.releasePointerCapture(hold.pointerId);
      draftDragHoldRef.current = null;
      return false;
    }
    hold.active = true;
    const insertionIndex = taskWorkspaceRef.current.drafts.findIndex((draft) => draft.id === hold.draftId);
    const next = { id: hold.draftId, insertionIndex };
    draftDragRef.current = next;
    setDraftDrag(next);
    return true;
  }, []);

  const beginDraftDrag = useCallback((event: ReactPointerEvent<HTMLElement>, draftId: string) => {
    const origin = event.target instanceof Element ? event.target : null;
    if (event.button !== 0 || origin?.closest("button, a, input, textarea, select") || submittedIdsRef.current.has(draftId) || taskWorkspaceRef.current.drafts.find((draft) => draft.id === draftId)?.running) return;
    event.currentTarget.setPointerCapture(event.pointerId);
    const hold = {
      pointerId: event.pointerId,
      draftId,
      startX: event.clientX,
      startY: event.clientY,
      target: event.currentTarget,
      timer: 0,
      active: false,
    };
    hold.timer = window.setTimeout(() => activateDraftDrag(hold), DRAFT_DRAG_HOLD_MS);
    draftDragHoldRef.current = hold;
  }, [activateDraftDrag]);

  const updateDraftDrag = useCallback((event: ReactPointerEvent<HTMLElement>) => {
    const hold = draftDragHoldRef.current;
    if (!hold || hold.pointerId !== event.pointerId || !event.currentTarget.hasPointerCapture(event.pointerId)) return;
    if (!hold.active) {
      if (Math.hypot(event.clientX - hold.startX, event.clientY - hold.startY) < DRAFT_DRAG_START_DISTANCE) return;
      if (!activateDraftDrag(hold)) return;
    }
    const current = draftDragRef.current;
    if (!hold.active || !current || submittedIdsRef.current.has(current.id)) return;
    event.preventDefault();
    const rows = Array.from(projectsPaneRef.current?.querySelectorAll<HTMLElement>(".new-task-group .draft-row[data-draft-id]:not(.drag-disabled)") ?? []);
    const fullDrafts = taskWorkspaceRef.current.drafts;
    let insertionIndex = rows.length ? fullDrafts.findIndex(draft => draft.id === rows.at(-1)!.dataset.draftId) + 1 : 0;
    for (let index = 0; index < rows.length; index += 1) {
      const bounds = rows[index].getBoundingClientRect();
      if (event.clientY < bounds.top + bounds.height / 2) {
        insertionIndex = fullDrafts.findIndex(draft => draft.id === rows[index].dataset.draftId);
        break;
      }
    }
    if (insertionIndex !== current.insertionIndex) {
      const next = { ...current, insertionIndex };
      draftDragRef.current = next;
      setDraftDrag(next);
    }
  }, [activateDraftDrag]);

  const endDraftDrag = useCallback((event: ReactPointerEvent<HTMLElement>) => {
    const hold = draftDragHoldRef.current;
    if (!hold || hold.pointerId !== event.pointerId) return;
    window.clearTimeout(hold.timer);
    const current = hold.active && event.type !== "pointercancel" ? draftDragRef.current : null;
    if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId);
    draftDragHoldRef.current = null;
    draftDragRef.current = null;
    setDraftDrag(null);
    if (current) {
      suppressDraftSelectionRef.current = current.id;
      applyDraftOrder(current.id, current.insertionIndex);
      window.setTimeout(() => {
        if (suppressDraftSelectionRef.current === current.id) suppressDraftSelectionRef.current = null;
      }, 0);
    }
  }, [applyDraftOrder]);

  useEffect(() => () => {
    const hold = draftDragHoldRef.current;
    if (hold) window.clearTimeout(hold.timer);
  }, []);

  const clearCancellationFeedback = useCallback(() => {
    if (cancellationOverlayTimer.current != null) {
      window.clearTimeout(cancellationOverlayTimer.current);
      cancellationOverlayTimer.current = null;
    }
    setIsCancellationRequested(false);
    setShowCancellationOverlay(false);
  }, []);

  const refreshProjects = async () => {
    const overview = await getProjectOverview();
    const plannerDefault = overview.plannerEnabled ?? true;
    store.setProjectsRoot(overview.projectsRoot);
    store.setPlannerEnabled(plannerDefault);
    applyProjects(overview);
    setTaskWorkspace((workspace) => ({
      ...workspace,
      drafts: workspace.drafts.map((draft) => draft.plannerDefaultPending
        ? { ...draft, plannerEnabled: plannerDefault, plannerDefaultPending: false }
        : draft),
    }));
    return overview;
  };

  const refreshCompletedProject = async (project: ProjectSummary) => {
    try {
      const overview = await refreshProjects();
      if (!overview.projects.some((item) => item.id === project.id)) {
        throw new Error(t("project.syncMissing"));
      }
      setProjectActionError(null);
    } catch (error) {
      const currentProjects = useAppStore.getState().projects;
      if (!currentProjects.some((item) => item.id === project.id)) {
        useAppStore.getState().setProjects([project, ...currentProjects]);
      }
      setProjectActionError({
        projectId: project.id,
        message: t("project.syncFailed", { detail: messageOf(error) }),
        occurredAt: Date.now(),
      });
    }
  };

  const reconcileRuntimeState = useCallback(async () => {
    const runtime = await getAppRuntimeStatus();
    const appState = useAppStore.getState();
    appState.setTaskColmapAcceleration(runtime.taskAcceleration ?? null);
    // Legacy browser callers may lack a workspace id. An external desktop
    // operation must never claim whichever editable draft happens to be open.
    const localRun = !desktop.enabled || taskWorkspaceRef.current.drafts.some(draft =>
      draft.id === runtime.pipelineWorkspaceTaskId && !externalTaskIds.current.has(draft.id));
    if (runtime.pipelineRunning && localRun) {
      runElapsedOffset.current = runtime.pipelineElapsedOffsetMs ?? 0;
      const runElapsed = runtime.pipelineRunElapsedMs ?? 0;
      runStartedAt.current = Date.now() - runElapsed;
      setLiveElapsedMs(runElapsedOffset.current + runElapsed);
      setElapsedAnchorRevision((revision) => revision + 1);
      if (appState.phase !== "running") appState.setPhase("running");
      setTaskWorkspace((workspace) => {
        const persistedId = runtime.pipelineWorkspaceTaskId;
        const fallbackId = workspace.drafts.find((draft) => draft.running)?.id
          ?? (workspace.selected.kind === "draft" ? workspace.selected.id : undefined);
        const runningId = persistedId ?? fallbackId ?? null;
        if (!runningId) return workspace;
        setActiveDraftId(runningId);
        return {
          ...workspace,
          drafts: workspace.drafts.map((draft) => draft.id === runningId
            ? { ...draft, running: true, linkedProjectId: runtime.pipelineProjectId ?? draft.linkedProjectId }
            : { ...draft, running: false }),
        };
      });
    } else if (!runtime.pipelineRunning && !pipelineCommandPending.current) {
      setTaskWorkspace((workspace) => ({
        ...workspace,
        drafts: workspace.drafts.map((draft) => draft.running ? { ...draft, running: false } : draft),
      }));
    }
    if (localRun) setActiveProjectId(runtime.pipelineProjectId ?? null);
    if (!runtime.pipelineRunning && !pipelineCommandPending.current && !(appState.liveTask && taskIsActive(appState.liveTask))) {
      runStartedAt.current = null;
      if (appState.phase === "running") appState.setPhase("idle");
      clearCancellationFeedback();
      setActiveDraftId(null);
      setActiveProjectId(null);
    }
    const active = activePreviewSession.current;
    if (viewMode === "tasks" && active && runtime.previewProjectId !== active.projectId) {
      if (previewCloseWatchdog.current != null) {
        window.clearTimeout(previewCloseWatchdog.current);
        previewCloseWatchdog.current = null;
      }
      activePreviewSession.current = null;
      if (useGaussianTransformStore.getState().descriptor?.projectId === active.projectId) closeGaussian();
      setClosingPreviewProjectId((current) => current === active.projectId ? null : current);
    }
    setRuntimeReady(true);
    return runtime;
  }, [clearCancellationFeedback, closeGaussian, viewMode, desktop.enabled]);

  const refreshSystemAcceleration = useCallback(async (isCurrent: () => boolean) => {
    if (!isCurrent() || pipelineRunningRef.current || pipelineCommandPending.current) return;
    const revision = ++accelerationRequestRevision.current;
    const acceleration = await checkColmapAcceleration();
    if (isCurrent() && !pipelineRunningRef.current && !pipelineCommandPending.current && revision === accelerationRequestRevision.current && acceleration) {
      useAppStore.getState().setColmapAcceleration(acceleration);
    }
  }, []);

  useEffect(() => {
    let disposed = false;
    void getProjectOverview()
      .then((overview) => {
        if (disposed || overviewApplied.current) return;
        const plannerDefault = overview.plannerEnabled ?? true;
        store.setError(null);
        store.setProjectsRoot(overview.projectsRoot);
        store.setPlannerEnabled(plannerDefault);
        applyProjects(overview);
        setTaskWorkspace((workspace) => {
          const linked = new Set(overview.projects.map((project) => project.workspaceTaskId)
            .filter(id => id && !externalTaskIds.current.has(id)));
          let drafts = workspace.drafts
            .filter((draft) => !linked.has(draft.id))
            .map((draft) => draft.plannerDefaultPending
              ? { ...draft, plannerEnabled: plannerDefault, plannerDefaultPending: false }
              : draft);
          let nextOrdinal = workspace.nextOrdinal;
          if (!drafts.length) {
            const ordinal = nextGenerationOrdinal(drafts);
            drafts = [createGenerationDraft(ordinal, plannerDefault)];
            nextOrdinal = Math.max(nextOrdinal, ordinal + 1);
          }
          if (startupSelectionPending.current) {
            // No historical details (or logs) are needed just to open the app.
            // The one-shot selector will finish once the task snapshot arrives.
            const first = drafts.find(draft => !draft.running && !draft.linkedProjectId) ?? drafts[0];
            return { ...workspace, drafts, selected: { kind: "draft", id: first.id }, nextOrdinal };
          }
          const promotedProject = workspace.selected.kind === "draft" && linked.has(workspace.selected.id)
            ? overview.projects.find((project) => project.workspaceTaskId === workspace.selected.id)
            : null;
          const selectedExists = workspace.selected.kind === "draft"
            ? drafts.some((draft) => draft.id === workspace.selected.id)
            : workspace.selected.kind === "task" || overview.projects.some((project) => project.id === workspace.selected.id)
              || overview.pendingProjects?.some(project => project.id === workspace.selected.id);
          const selected = promotedProject
            ? { kind: "project" as const, id: promotedProject.id }
            : selectedExists
              ? workspace.selected
              : { kind: "draft" as const, id: drafts[0].id };
          return { ...workspace, drafts, selected, nextOrdinal };
        });
      })
      .catch((error) => { if (!disposed && !overviewApplied.current) store.setError(messageOf(error)); })
      .finally(() => { if (!disposed) setOverviewReady(true); });
    const core = ++engineRequestRevision.current;
    const revision = ++accelerationRequestRevision.current;
    void hardware.initialize()
      .then((engines) => {
        if (disposed || core !== engineRequestRevision.current) return;
        store.setEngines(engines);
        setEngineCheckComplete(true);
        if (revision === accelerationRequestRevision.current) {
          store.setColmapAcceleration(engines.find((engine) => engine.kind === "colmap")?.acceleration ?? null);
        }
      })
      .catch(() => undefined);
    return () => { disposed = true; };
  }, [store.setEngines, applyProjects, store.setProjectsRoot, store.setPlannerEnabled, store.setColmapAcceleration, store.setError, hardware.initialize]);

  useAccelerationRetry(systemDetectionTemporary, runBusy, refreshSystemAcceleration);

  useEffect(() => {
    if (viewMode === "tasks") void reconcileRuntimeState().catch(() => undefined);
    const onFocus = () => {
      void reconcileRuntimeState().catch(() => undefined);
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [reconcileRuntimeState, viewMode]);

  useEffect(() => {
    let disposed = false;
    const revision = telemetryRequestRevision.current;
    void initializeTelemetry()
      .then((preferences) => {
        if (!disposed && telemetryRequestRevision.current === revision) setTelemetryPreferences(preferences);
      })
      .catch((error) => {
        if (!disposed && telemetryRequestRevision.current === revision) {
          setTelemetryPreferences({ analyticsEnabled: false, consentDecided: true, deliveryStatus: "notConfigured", settingsError: rawMessageOf(error) ?? String(error) });
        }
      });
    return () => { disposed = true; };
  }, []);

  // The install guard must read live state: a download can outlive many renders.
  useEffect(() => { pipelineRunningRef.current = isRunning; }, [isRunning]);

  // The log keeps only the most recent 500 events, so depend on the replaced array rather
  // than its length. Updating scrollTop directly confines auto-follow to the log viewport
  // and never moves the surrounding task pane.
  useEffect(() => {
    if (store.events.length === 0) {
      followLiveLogRef.current = true;
      return;
    }
    const log = liveLogRef.current;
    if (log && followLiveLogRef.current) log.scrollTop = log.scrollHeight;
  }, [store.events]);

  const updateLiveLogFollow = useCallback(() => {
    const log = liveLogRef.current;
    if (!log) return;
    followLiveLogRef.current = log.scrollHeight - log.scrollTop - log.clientHeight <= 24;
  }, []);

  useEffect(() => {
    if (!isRunning || store.liveTask) return;
    const startedAt = runStartedAt.current;
    if (startedAt == null) return;
    return startElapsedTicker(startedAt, (elapsed) => {
      setLiveElapsedMs(runElapsedOffset.current + elapsed);
    });
  }, [elapsedAnchorRevision, isRunning, store.liveTask?.run_id]);

  useEffect(() => {
    if (!isRunning) clearCancellationFeedback();
  }, [clearCancellationFeedback, isRunning]);

  useEffect(() => () => {
    if (cancellationOverlayTimer.current != null) window.clearTimeout(cancellationOverlayTimer.current);
    if (previewCloseWatchdog.current != null) window.clearTimeout(previewCloseWatchdog.current);
  }, []);

  useEffect(() => {
    try { window.localStorage.setItem("ooo-splat-left-pane", leftPanePercent.toFixed(1)); } catch { /* optional preference */ }
  }, [leftPanePercent]);

  useEffect(() => {
    try { window.localStorage.setItem("ooo-splat-ui-scale", String(uiScale)); } catch { /* optional preference */ }
  }, [uiScale]);

  useEffect(() => {
    try { window.localStorage.setItem(TASK_GROUPS_STORAGE_KEY, JSON.stringify(expandedGroups)); } catch { /* optional preference */ }
  }, [expandedGroups]);

  useEffect(() => {
    saveTaskWorkspace(taskWorkspace.drafts.filter(draft => !submittedIdsRef.current.has(draft.id)), taskWorkspace.selected, taskWorkspace.nextOrdinal);
  }, [taskWorkspace, submittedIdsKey]);

  useEffect(() => { setInputDropActive(false); }, [selectedTask.kind, selectedTask.id]);

  useEffect(() => {
    if (selectedTask.kind !== "project" || selectedSharedTask || selectedPreview) return;
    if (isRunning && selectedTask.id === activeProjectId) {
      setProjectDetail(null);
      setProjectEstimate(null);
      setProjectDetailLoading(false);
      return;
    }
    let cancelled = false;
    setProjectDetailLoading(true);
    setProjectDetailError(null);
    setProjectEstimate(null);
    void getProjectTaskDetail(selectedTask.id)
      .then((detail) => {
        if (!cancelled) {
          setProjectDetail(detail);
          setProjectDetailError(null);
        }
      })
      .catch((error) => {
        if (!cancelled) setProjectDetailError({ projectId: selectedTask.id, message: messageOf(error), occurredAt: Date.now() });
      })
      .finally(() => { if (!cancelled) setProjectDetailLoading(false); });
    const selected = useAppStore.getState().projects.find((project) => project.id === selectedTask.id);
    if (selected && selected.status !== "completed" && selected.taskKind !== "steps") {
      void estimateProjectRuntime(selectedTask.id)
        .then((value) => { if (!cancelled) setProjectEstimate({ projectId: selectedTask.id, value }); })
        .catch(() => undefined);
    }
    return () => { cancelled = true; };
  }, [selectedTask.kind, selectedTask.id, activeProjectId, isRunning, messageOf, selectedSharedTask?.task_id, selectedProject?.adoptedArtifactId, selectedPreview?.id]);

  useEffect(() => {
    if (viewMode !== "tasks") return;
    const timer = window.setTimeout(() => {
      if (controlPaneRef.current) controlPaneRef.current.scrollTop = taskScrollPositions.current.control;
      if (projectsPaneRef.current) projectsPaneRef.current.scrollTop = taskScrollPositions.current.projects;
    }, 0);
    return () => window.clearTimeout(timer);
  }, [viewMode]);

  const resizePanes = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (!isResizing || !workspaceRef.current) return;
    const bounds = workspaceRef.current.getBoundingClientRect();
    const next = ((event.clientX - bounds.left) / bounds.width) * 100;
    setLeftPanePercent(Math.min(68, Math.max(32, next)));
  };

  const stopResizing = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId);
    setIsResizing(false);
  };

  const changeScale = (delta: number) => setUiScale((current) => Math.min(140, Math.max(80, current + delta)));

  const changeTelemetryConsent = async (enabled: boolean) => {
    if (telemetryRequestPending.current) return;
    telemetryRequestPending.current = true;
    const revision = ++telemetryRequestRevision.current;
    setTelemetryBusy(true);
    if (!enabled) {
      setTelemetryPreferences((previous) => ({ ...previous ?? { consentDecided: true, deliveryStatus: "notConfigured" }, analyticsEnabled: false }));
    }
    try {
      const preferences = await setTelemetryConsent(enabled);
      if (telemetryRequestRevision.current === revision) {
        setTelemetryPreferences((previous) => ({ ...preferences, analyticsEnabled: enabled && preferences.analyticsEnabled, consentDecided: preferences.settingsError && previous?.consentDecided === false ? false : preferences.consentDecided }));
      }
    } catch (error) {
      if (telemetryRequestRevision.current === revision) {
        setTelemetryPreferences((previous) => ({ ...previous ?? { consentDecided: true, deliveryStatus: "notConfigured" }, analyticsEnabled: false, settingsError: messageOf(error) }));
      }
    } finally {
      if (telemetryRequestRevision.current === revision) {
        telemetryRequestPending.current = false;
        setTelemetryBusy(false);
      }
    }
  };

  const rejectDraftInput = (draftId: string, reason: InputAdmissionReason) => {
    updateDraft(draftId, {
      inputChecking: false, inputPlanning: false, inputPlanningMaterialId: null,
      needsValidation: false, plan: null, reshootPlan: null, colmapInspection: null,
      inputRejection: reason, error: null,
      inputError: t(inputAdmissionMessageKey(reason)),
    });
  };

  const analyzeColmapDiscovery = (draftId: string): Promise<boolean> => {
    const draft = taskWorkspaceRef.current.drafts.find(item => item.id === draftId);
    const model = draft?.colmapDiscovery?.selectedModel ?? draft?.colmapDiscovery?.models[0]?.model;
    if (!draft || !model) return Promise.resolve(false);
    const revision = (inputAnalysisRevisions.current.get(draftId) ?? 0) + 1;
    inputAnalysisRevisions.current.set(draftId, revision);
    updateDraft(draftId, { inputChecking: true, needsValidation: false });
    const promise = classifyGenerationPaths([model]).then(() => {
      if (inputAnalysisRevisions.current.get(draftId) === revision) updateDraft(draftId, { inputChecking: false });
      return false;
    }).catch(error => {
      if (inputAnalysisRevisions.current.get(draftId) !== revision) return false;
      const reason = inputAdmissionReason(error);
      if (reason) rejectDraftInput(draftId, reason);
      else updateDraft(draftId, { inputChecking: false, inputError: messageOf(error) });
      return false;
    });
    inputAnalysisPromises.current.set(draftId, promise);
    void promise.finally(() => { if (inputAnalysisPromises.current.get(draftId) === promise) inputAnalysisPromises.current.delete(draftId); });
    return promise;
  };

  const analyzeCollection = (draftId: string): Promise<boolean> => {
    const revision = (inputAnalysisRevisions.current.get(draftId) ?? 0) + 1;
    inputAnalysisRevisions.current.set(draftId, revision);
    const draft = taskWorkspaceRef.current.drafts.find(d => d.id === draftId);
    if (!draft?.inputs) return Promise.resolve(false);
    const request = draft.inputs;
    const snapshotOf = (value: TaskDraft) => JSON.stringify([value.inputs, value.quality, value.frameSamplingFps,
      value.frameSamplingRatio, value.generationPolicyVersion]);
    const snapshot = snapshotOf(draft);
    const latestDraft = () => inputAnalysisRevisions.current.get(draftId) === revision
      ? taskWorkspaceRef.current.drafts.find(d => d.id === draftId) : undefined;
    updateDraft(draftId, {
      inputChecking: true, inputPlanning: draft.inputPlanning || !!draft.plan || Object.values(draft.inputAnalyses ?? {}).some(analysis => analysis.plan != null),
      estimate: null, inputErrors: {}, inputError: null, error: null, needsValidation: false,
    });
    const promise = (async () => {
      try {
        const result = await inspectMaterialInputs(request.mode === 'colmap'
          ? { mode: 'colmap', input: { ...request.input, identity: null } } : request,
          draft.quality, draftGenerationPolicy(draft));
        const current = latestDraft();
        if (!current?.inputs) return false;
        if (snapshotOf(current) !== snapshot) return analyzeCollection(draftId);
        if (draft.frameSamplingRatio != null && draft.frameSamplingFps == null && result.materials.length === 1
          && result.materials[0].video && draft.frameSamplingRatio * result.materials[0].video.fps >= .1) {
          updateDraft(draftId, { frameSamplingFps: Math.max(.1, draft.frameSamplingRatio * result.materials[0].video.fps), frameSamplingRatio: null });
          return analyzeCollection(draftId);
        }

        const errors = { ...result.errors };
        const returned = new Map(result.materials.map(analysis => [analysis.id, analysis]));
        const analyses: Record<string, MaterialAnalysis> = {};
        let colmapInspection = result.colmap;
        let inputs: GenerationInputs;
        if (current.inputs.mode === 'colmap') {
          const input = current.inputs.input;
          const issue = maskSelectionIssue(input.masks, result.colmap?.masks);
          if (issue) errors.colmap ??= translate('zh-CN', issue);
          if (errors.colmap) {
            // Keep the displayed binding and last known source metadata, but
            // do not let a failed inspection authorize this draft to start.
            inputs = current.inputs;
            colmapInspection = current.colmapInspection ?? null;
          } else {
            inputs = { mode: 'colmap', input: { ...input, identity: result.colmap?.identity,
              ...(input.masks ? { masks: result.colmap?.masks } : {}) } };
          }
        } else {
          inputs = { mode: 'materials', items: current.inputs.items.map(item => {
            const analysis = returned.get(item.id);
            const issue = maskSelectionIssue(item.masks, analysis?.masks);
            if (issue) errors[item.id] ??= translate('zh-CN', issue);
            if (!analysis || errors[item.id]) {
              if (item.masks) {
                // Mask validation is separate from media identity. Keep the
                // user's projection/order and the last source Alpha fact so
                // the invalid binding can be cleared, replaced or retried.
                const previous = current.inputAnalyses?.[item.id];
                if (previous && (!item.identity || item.identity === previous.identity
                  || item.identity === `legacy:${previous.legacyIdentity ?? ''}`)) {
                  analyses[item.id] = { ...previous, plan: null };
                }
                return item;
              }
              return { ...item, identity: null, projection: 'auto' as const };
            }
            analyses[item.id] = result.maskFrames?.[item.id]
              ? { ...analysis, maskFrames: result.maskFrames[item.id] } : analysis;
            const changed = item.identity !== analysis.identity && item.identity !== `legacy:${analysis.legacyIdentity ?? ''}`;
            return {
              ...item, identity: analysis.identity,
              ...(item.masks ? { masks: analysis.masks } : {}),
              projection: !changed && item.projection !== 'auto' && (item.projection !== 'equirectangular' || analysis.projectionDetection.supportedErp)
                ? item.projection : analysis.projectionDetection.confirmedErp ? 'equirectangular'
                  : analysis.projectionDetection.requiresChoice ? 'auto' : 'perspective',
              ...(changed ? { confirmedSmallImages: false, confirmedImageOrder: false } : {}),
            };
          }) };
        }
        const validAnalyses = Object.values(analyses).filter(analysis => !errors[analysis.id]);
        const count = colmapInspection?.imageCount ?? validAnalyses.reduce((n, a) => n + (a.plan?.estimatedFrames ?? a.imageSequence?.imageCount ?? 0), 0);
        const video = Object.values(analyses).find(a => a.video)?.video ?? null;
        const source = current.kind === 'reshoot' && current.sourceProjectId ? await inspectReshootSource(current.sourceProjectId) : null;
        const latest = latestDraft();
        if (!latest?.inputs) return false;
        if (snapshotOf(latest) !== snapshot) return analyzeCollection(draftId);
        const hasErrors = Object.keys(errors).length > 0;
        const inputType = inputs.mode === 'materials' && inputs.items.some(item => item.source.kind === 'video') ? 'video' : 'images';
        updateDraft(draftId, {
          inputs, inputAnalyses: analyses, colmapInspection,
          inputChecking: false, inputPlanning: false, inputPlanningMaterialId: null, needsValidation: false,
          video, inputType,
          imageSequence: inputType === 'video' ? null : {
            imageCount: count, width: Math.max(0, ...validAnalyses.map(a => a.imageSequence?.width ?? 0)),
            height: Math.max(0, ...validAnalyses.map(a => a.imageSequence?.height ?? 0)),
            hasAlpha: validAnalyses.some(a => a.imageSequence?.hasAlpha), requiresLargeSequenceConfirmation: false,
          },
          inputErrors: errors,
          plan: hasErrors ? null : { estimatedFrames: count, samplingFps: current.frameSamplingFps ?? ({ fast: 6, balanced: 8, high: 12 }[current.quality]), retentionRatio: 0 },
          error: null, inputError: Object.values(errors)[0] ?? null,
          ...(source ? { reshootSource: source, reshootPlan: hasErrors ? null : {
            compatible: source.eligible, sourceIdentity: JSON.stringify(validAnalyses.map(a => a.identity)), inputType,
            imageCount: count, duration: null, preparedWidth: 0, preparedHeight: 0, estimatedFrames: count,
            hasAlpha: false, maskCount: 0, incompatibilityReason: source.reason,
            estimate: { estimatedMs: 0, lowerBoundMs: 0, upperBoundMs: 0, confidence: 'low', sampleCount: 0, basis: '' },
          } } : {}),
        });
        if (!hasErrors) void estimateMaterialInputs(inputs, draft.quality, draftGenerationPolicy(draft)).then(estimate => {
          const latest = latestDraft();
          if (latest && latest.quality === draft.quality && latest.frameSamplingFps === draft.frameSamplingFps
            && latest.generationPolicyVersion === draft.generationPolicyVersion) updateDraft(draftId, { estimate });
        }).catch(() => {});
        if (inputs.mode === 'materials') for (const item of inputs.items) {
          const analysis = analyses[item.id];
          if (analysis?.imageSequence && !errors[item.id]) void detectMaterialGps(item, analysis.identity).then(detected => {
            const latest = latestDraft();
            if (latest?.inputAnalyses?.[item.id]?.identity === analysis.identity) updateDraft(draftId, {
              inputAnalyses: { ...latest.inputAnalyses, [item.id]: { ...latest.inputAnalyses[item.id], gpsDetected: detected } },
            });
          }).catch(() => {});
        }
        return !hasErrors;
      } catch (error) {
        const latest = latestDraft();
        if (!latest?.inputs) return false;
        if (snapshotOf(latest) !== snapshot) return analyzeCollection(draftId);
        const reason = inputAdmissionReason(error);
        if (reason) rejectDraftInput(draftId, reason);
        else updateDraft(draftId, {
          inputChecking: false, inputPlanning: false, inputPlanningMaterialId: null, plan: null,
          reshootPlan: null, inputError: messageOf(error), error: messageOf(error),
        });
        return false;
      }
    })();
    inputAnalysisPromises.current.set(draftId, promise);
    void promise.finally(() => { if (inputAnalysisPromises.current.get(draftId) === promise) inputAnalysisPromises.current.delete(draftId); });
    return promise;
  };
  const setCollection = (draftId: string, inputs: GenerationInputs) => {
    const draft = taskWorkspaceRef.current.drafts.find(item => item.id === draftId);
    if (!draft || draft.running) return;
    if (inputs.mode === 'colmap' && draft.kind === 'reshoot') {
      updateDraft(draftId, { error: t('reshoot.colmapUnsupported') });
      return;
    }
    if (pendingMaskPicker.current?.draftId === draftId) cancelPendingMaskPicker();
    inputSelectionRevisions.current.set(draftId, (inputSelectionRevisions.current.get(draftId) ?? 0) + 1);
    inputAnalysisRevisions.current.set(draftId, (inputAnalysisRevisions.current.get(draftId) ?? 0) + 1);
    const path = inputs.mode === 'colmap' ? inputs.input.model : inputs.items[0] ? sourcePath(inputs.items[0].source) : null;
    const retained = retainedMaterialGroups(inputsForDraft(draft), inputs);
    const inputAnalyses = Object.fromEntries(Object.entries(analysesForDraft(draft))
      .filter(([id]) => retained.has(id)));
    queueRevisionRef.current += 1;
    updateDraft(draftId, {
      inputs, inputAnalyses,
      colmapInspection: retained.has('colmap') ? draft.colmapInspection : null,
      colmapDiscovery: null, inputPath: path || null, plan: null, reshootPlan: null,
      inputPlanningMaterialId: null, error: null, inputError: null, inputErrors: {}, inputRejection: null, needsValidation: true,
      ...(inputs.mode !== 'materials' || inputs.items.length !== 1 || inputs.items[0].source.kind !== 'video' ? { frameSamplingRatio: null } : {}),
    });
    if (path && (inputs.mode !== 'colmap' || inputs.input.images)) void analyzeCollection(draftId);
    else updateDraft(draftId, { inputChecking: false, inputPlanning: false, needsValidation: false, inputAnalyses: {}, colmapInspection: null });
  };
  const addMaterialPaths=async(draftId:string,paths:string[],selectionRevision?:number)=>{
    if(!paths.length)return;
    const draft=taskWorkspaceRef.current.drafts.find(d=>d.id===draftId);if(!draft||draft.running)return;
    if(draft.inputs?.mode==='colmap'||draft.colmapDiscovery){updateDraft(draftId,{error:t('inputs.exclusive')});return;}
    const revision=selectionRevision??(inputSelectionRevisions.current.get(draftId)??0)+1;
    if(selectionRevision!=null&&inputSelectionRevisions.current.get(draftId)!==selectionRevision)return;
    if(pendingMaskPicker.current?.draftId===draftId)cancelPendingMaskPicker();
    inputSelectionRevisions.current.set(draftId,revision);
    try{const selection=await classifyGenerationPaths(paths);if(inputSelectionRevisions.current.get(draftId)!==revision)return;const current=taskWorkspaceRef.current.drafts.find(d=>d.id===draftId);if(!current||current.running)return;
      if (current.kind === 'reshoot' && selection.kind !== 'materials') { showUnsupportedInput('colmap_disabled'); return; }
      if(current.inputs?.mode==='colmap'||current.colmapDiscovery){updateDraft(draftId,{error:t('inputs.exclusive')});return;}
      const existing=inputsForDraft(current);
      const previous=existing?.mode==='materials'?existing.items:[];
      if (selection.kind === 'materials') {
        // Both lens files are normalized to the same primary path by the host.
        // Dropping the other file later must not reset the first item's options.
        const known = new Set(previous.flatMap(({ source }) =>
          source.kind === 'video' && /\.insv$/i.test(source.path) ? [source.path] : []));
        const added = selection.items.filter(({ source }) => source.kind !== 'video' || !known.has(source.path));
        if (added.length) setCollection(draftId, { mode: 'materials', items: [...previous, ...added] });
      }
      else if(previous.length)updateDraft(draftId,{error:t('inputs.exclusive')});
      else if(selection.kind==='colmap')setCollection(draftId,{mode:'colmap',input:selection.input});
      else {
        const selectedModel=selection.discovery.models.length===1?selection.discovery.models[0].model:null;
        const discovery={...selection.discovery,selectedModel};
        queueRevisionRef.current+=1;
        updateDraft(draftId,{inputs:null,colmapDiscovery:discovery,inputPath:selectedModel||selection.discovery.models[0]?.model||null,inputChecking:false,needsValidation:false,inputAnalyses:{},colmapInspection:null,plan:null,error:null,inputError:null});
      }
    }catch(error){if(inputSelectionRevisions.current.get(draftId)===revision){const reason=inputAdmissionReason(error);if(reason){const selected=taskWorkspaceRef.current.selected;if(selected.kind==='draft'&&selected.id===draftId)showUnsupportedInput(reason);}else updateDraft(draftId,{error:messageOf(error)});}}
  };
  const chooseMaterials=async(directory:boolean)=>{
    const id=selectedDraft?.id;if(!id)return;
    if(pendingMaskPicker.current?.draftId===id)cancelPendingMaskPicker();
    const revision=(inputSelectionRevisions.current.get(id)??0)+1;inputSelectionRevisions.current.set(id,revision);
    try{const paths=await selectMaterialPaths(directory);if(inputSelectionRevisions.current.get(id)!==revision)return;await addMaterialPaths(id,paths,revision);}
    catch(error){if(inputSelectionRevisions.current.get(id)!==revision)return;const selected=taskWorkspaceRef.current.selected;if(selected.kind!=='draft'||selected.id!==id||!taskWorkspaceRef.current.drafts.some(draft=>draft.id===id))return;const reason=inputAdmissionReason(error);if(reason)showUnsupportedInput(reason);else updateDraft(id,{error:messageOf(error)});}
  };
  const chooseColmapField=async(field:'model'|'images'|'database')=>{
    const draft=selectedDraft;if(!draft)return;
    if(draft.colmapDiscovery&&field==='images'){
      const model=draft.colmapDiscovery.selectedModel;if(!model)return;
      const images=await selectColmapFolder('images');if(images)setCollection(draft.id,{mode:'colmap',input:{model,images,database:draft.colmapDiscovery.database??null}});
      return;
    }
    if(draft.inputs?.mode!=='colmap')return;
    const before=JSON.stringify([draft.inputs.input.model,draft.inputs.input.images,draft.inputs.input.database]);
    const path=field==='database'?await selectColmapDatabase():await selectColmapFolder(field);
    if(!path)return;
    const current=taskWorkspaceRef.current.drafts.find(d=>d.id===draft.id);
    if(current?.inputs?.mode==='colmap'&&JSON.stringify([current.inputs.input.model,current.inputs.input.images,current.inputs.input.database])===before)
      setCollection(draft.id,{mode:'colmap',input:{...current.inputs.input,[field]:path,identity:null}});
  };
  const chooseColmapModel=(draftId:string,model:string)=>{const draft=taskWorkspaceRef.current.drafts.find(item=>item.id===draftId);const discovery=draft?.colmapDiscovery;if(!draft||!discovery)return;const candidate=discovery.models.find(item=>item.model===model);if(!candidate)return;if(candidate.imageCandidates.length===1){setCollection(draftId,{mode:'colmap',input:{model,images:candidate.imageCandidates[0],database:discovery.database??null}});return;}queueRevisionRef.current+=1;updateDraft(draftId,{colmapDiscovery:{...discovery,selectedModel:model},inputPath:model,error:null});};

  const editableMaskTarget = (draftId: string, materialId: string) => {
    const workspace = taskWorkspaceRef.current;
    if (workspace.selected.kind !== 'draft' || workspace.selected.id !== draftId) return null;
    const draft = workspace.drafts.find(item => item.id === draftId);
    if (!draft || draft.running || submittedIdsRef.current.has(draftId) || draft.inputRejection === 'colmap_disabled') return null;
    const target = maskSelectionForDraft(draft, materialId);
    return target ? { draft, ...target } : null;
  };

  const changeDraftMasks = (draftId: string, materialId: string, masks: MaterialMasks) => {
    const target = editableMaskTarget(draftId, materialId);
    if (!target) return;
    const { inputs } = target;
    setCollection(draftId, inputs.mode === 'colmap'
      ? { mode: 'colmap', input: { ...inputs.input, masks } }
      : { mode: 'materials', items: inputs.items.map(item => item.id === materialId ? { ...item, masks } : item) });
  };

  const chooseDraftMask = async (draftId: string, materialId: string, directory: boolean, path?: string) => {
    const target = editableMaskTarget(draftId, materialId);
    if (!target) return;
    cancelPendingMaskPicker();
    const revision = (inputSelectionRevisions.current.get(draftId) ?? 0) + 1;
    inputSelectionRevisions.current.set(draftId, revision);
    const request = { draftId, revision };
    pendingMaskPicker.current = request;
    updateDraft(draftId, { maskSelectionPending: true });
    const currentTarget = () => {
      if (pendingMaskPicker.current !== request || inputSelectionRevisions.current.get(draftId) !== revision) return null;
      const current = editableMaskTarget(draftId, materialId);
      return current && sameMaterialGroup(target.inputs, current.inputs, materialId) ? current : null;
    };
    const rejectSelection = (message: string) => {
      const current = currentTarget();
      if (!current) return;
      // Do not silently run without the mask after a non-cancelled invalid selection.
      queueRevisionRef.current += 1;
      inputAnalysisRevisions.current.set(draftId, (inputAnalysisRevisions.current.get(draftId) ?? 0) + 1);
      updateDraft(draftId, {
        inputChecking: false, inputPlanning: false, inputPlanningMaterialId: null, needsValidation: false,
        plan: null, reshootPlan: null, estimate: null, inputError: message, error: null,
        inputErrors: { ...current.draft.inputErrors, [materialId]: message },
      });
    };
    try {
      const paths = path ? [path] : await selectMaterialPaths(directory, true);
      if (!currentTarget() || !paths.length) return;
      const classified = await classifyMaterialPaths(paths,true);
      const current = currentTarget();
      if (!current) return;
      if (classified.length !== 1) {
        throw new Error(translate('zh-CN', classified.length ? 'inputs.maskPairing' : 'inputs.maskRequired'));
      }
      // The modal owns an unsaved draft. Only its Done action may change
      // the material or trigger another inspection.
      return classified[0].source;
    } catch (error) {
      if (!currentTarget()) return;
      rejectSelection(inputAdmissionReason(error) ? translate('zh-CN', 'inputs.maskPairing') : messageOf(error));
      throw error;
    } finally {
      if (pendingMaskPicker.current === request) cancelPendingMaskPicker();
    }
  };

  const materialPicker = (draft: TaskDraft) => {
    return <div ref={inputDropZoneRef} className={`material-drop-zone${inputDropActive ? ' material-drop-active' : ''}`}>
      <MaterialInputs key={draft.id} inputs={inputsForDraft(draft)} discovery={draft.colmapDiscovery} analyses={analysesForDraft(draft)}
        fixedMatching={engineControlsMatching(draft)} customEngines={customEngines(draft.engineSettings)}
        colmapBlocked={draft.inputRejection === 'colmap_disabled'}
        errors={draft.inputErrors} checking={draft.inputChecking || draft.needsValidation} disabled={draft.running || !desktop.editable} dragActive={inputDropActive}
        maskControls={{
          controlRevision,
          gpu: hardware.selectionFor(draft),
          colmapHasAlpha: draft.colmapInspection?.sourceHasAlpha,
          onChange: (id, masks) => changeDraftMasks(draft.id, id, masks),
          quality: draft.quality,
          onAdd: (id, _role, directory, path) => chooseDraftMask(draft.id, id, directory, path),
          onInspectorChange: cancelPendingMaskPicker,
        }}
        error={draft.inputError} onFiles={() => void chooseMaterials(false)} onFolders={() => void chooseMaterials(true)}
        onColmapField={field => void chooseColmapField(field)} onColmapModel={model => chooseColmapModel(draft.id, model)}
        onColmapImages={(model, images) => setCollection(draft.id, { mode: 'colmap', input: { model, images, database: draft.colmapDiscovery?.database ?? null } })}
        onRemove={id => {
          if (pendingMaskPicker.current?.draftId === draft.id) cancelPendingMaskPicker();
          inputSelectionRevisions.current.set(draft.id,(inputSelectionRevisions.current.get(draft.id)??0)+1);
          if (id === 'colmap-discovery') {
            queueRevisionRef.current += 1;
            inputAnalysisRevisions.current.set(draft.id, (inputAnalysisRevisions.current.get(draft.id) ?? 0) + 1);
            updateDraft(draft.id, { inputs: null, colmapDiscovery: null, inputPath: null, plan: null, error: null, inputError: null, inputErrors: {}, inputRejection: null, needsValidation: false });
          } else if (draft.inputs?.mode === 'materials') {
            setCollection(draft.id, { mode: 'materials', items: draft.inputs.items.filter(item => item.id !== id) });
          } else setCollection(draft.id, { mode: 'materials', items: [] });
        }}
        onProjection={(id, value) => {
          if (!draft.inputs) { chooseVideoProjection(draft.id, projectionIdentity(draft) ?? '', value); return; }
          if (draft.inputs.mode === 'materials') {
            queueRevisionRef.current += 1;
            queueIssueDraftIdRef.current = null;
            setQueueInputNotice(null);
            updateDraft(draft.id, current => current.inputs?.mode === 'materials'
              ? { inputs: { mode: 'materials', items: current.inputs.items.map(item => item.id === id ? { ...item, projection: value } : item) } } : {});
          }
        }}
        onImageMatchingStrategy={(id, value) => {
          if (draft.inputs?.mode === 'materials') {
            queueRevisionRef.current += 1;
            queueIssueDraftIdRef.current = null;
            setQueueInputNotice(null);
            updateDraft(draft.id, current => current.inputs?.mode === 'materials'
              ? { inputs: { mode: 'materials', items: current.inputs.items.map(item => item.id === id ? { ...item, imageMatchingStrategy: value, confirmedImageOrder: true } : item) } } : {});
          }
        }} onRetry={() => {
          const current = taskWorkspaceRef.current.drafts.find(item => item.id === draft.id);
          if (!current?.inputPath || current.running) return;
          if (current.kind === 'reshoot' && current.sourceProjectId) void analyzeReshoot(current.id, current.sourceProjectId, current.inputPath, current.inputType);
          else void analyze(current.id, current.inputPath, current.quality, current.plannerEnabled);
        }} />
    </div>;
  };
  const fpsPicker=(draft:TaskDraft)=>{
    if(!draft.inputs)return draft.inputType==='video'?<FrameSamplingControl video={draft.video} quality={draft.quality} value={draft.frameSamplingRatio} disabled={draft.running} onChange={changeFrameSampling}/>:null;
    if(draft.inputs.mode!=='materials')return null;
    const materialItems=draft.inputs.items;
    const defaultTarget={fast:6,balanced:8,high:12}[draft.quality];
    if(draft.generationPolicyVersion<5&&materialItems.length===1){
      const analysis=draft.inputAnalyses?.[materialItems[0].id];
      if(analysis?.video){
        const legacyRatio=draft.frameSamplingFps!=null?draft.frameSamplingFps/analysis.video.fps:draft.frameSamplingRatio;
        return <FrameSamplingControl video={analysis.video} quality={draft.quality} value={legacyRatio} disabled={draft.running} onChange={ratio=>{
          queueRevisionRef.current+=1;
          updateDraft(draft.id,{frameSamplingRatio:ratio,frameSamplingFps:null,inputPlanningMaterialId:null});
          void analyzeCollection(draft.id);
        }}/>;
      }
    }
    const materials=materialItems.flatMap(item=>{const analysis=draft.inputAnalyses?.[item.id];if(!analysis?.video)return[];const legacyTarget=draft.frameSamplingFps??(draft.frameSamplingRatio!=null&&materialItems.length===1?draft.frameSamplingRatio*analysis.video.fps:null)??Math.min(defaultTarget,analysis.video.fps);const legacyRemoval=Math.max(.1,analysis.video.fps-Math.min(analysis.video.fps,legacyTarget));return[{id:item.id,name:basename(sourcePath(item.source)),video:analysis.video,plan:analysis.plan,frameSamplingRange:analysis.frameSamplingRange??null,planning:Boolean(draft.inputPlanning&&(draft.inputPlanningMaterialId==null||draft.inputPlanningMaterialId===item.id)),removalFps:draft.generationPolicyVersion>=5?(item.frameRemovalFps??null):legacyRemoval,defaultRemovalFps:draft.generationPolicyVersion===5?defaultTarget:draft.generationPolicyVersion>=6?undefined:Math.max(.1,analysis.video.fps-Math.min(analysis.video.fps,defaultTarget))}];});
    return <FrameFpsControl materials={materials} quality={draft.quality} disabled={draft.running} onChange={(id,value)=>{
      const inputs={mode:'materials' as const,items:materialItems.map(item=>{if(draft.generationPolicyVersion>=5)return item.id===id?{...item,frameRemovalFps:value}:item;const analysis=draft.inputAnalyses?.[item.id];if(!analysis?.video)return item;const target=draft.frameSamplingFps??(draft.frameSamplingRatio!=null&&materialItems.length===1?draft.frameSamplingRatio*analysis.video.fps:null)??Math.min(defaultTarget,analysis.video.fps);return{...item,frameRemovalFps:item.id===id?value:Math.max(.1,analysis.video.fps-Math.min(analysis.video.fps,target))};})};
      const inputAnalyses=draft.inputAnalyses
        ? Object.fromEntries(Object.entries(draft.inputAnalyses).map(([materialId,analysis])=>[materialId,materialId===id?{...analysis,plan:null}:analysis]))
        : draft.inputAnalyses;
      updateDraft(draft.id,{inputs,inputAnalyses,inputPlanning:true,generationPolicyVersion:draft.generationPolicyVersion,frameSamplingFps:null,frameSamplingRatio:null,inputPlanningMaterialId:id});
      void analyzeCollection(draft.id);
    }}/>;
  };

  const analyze = (draftId: string, path: string, quality: Quality, plannerEnabled: boolean, reuseVideo = false) => {
    const draft = taskWorkspaceRef.current.drafts.find(item => item.id === draftId);
    if(draft?.colmapDiscovery)return analyzeColmapDiscovery(draftId);
    if(draft?.inputs)return analyzeCollection(draftId);
    let videoAnalysis: import('../types/pipeline').InputAnalysis | undefined = reuseVideo && draft?.inputPath === path && (draft.video || draft.imageSequence) && draft.projectionDetection?.sourceIdentity
      ? { inputType: draft.inputType, video: draft.video, imageSequence: draft.imageSequence, projectionDetection: draft.projectionDetection } : undefined;
    const revision = (inputAnalysisRevisions.current.get(draftId) ?? 0) + 1;
    inputAnalysisRevisions.current.set(draftId, revision);
    updateDraft(draftId, { error: null, inputError: null, needsValidation: false, inputChecking: true, inputPlanning: !!videoAnalysis });
    const analysis = (async () => {
      try {
        let result: Awaited<ReturnType<typeof probeAndPlan>>;
        // A pending probe/plan owns this draft until its result matches the latest settings.
        // Quality changes during detection must not launch another FFprobe process.
        for (;;) {
          const settings = taskWorkspaceRef.current.drafts.find(item => item.id === draftId);
          const policy = settings ? draftGenerationPolicy(settings) : undefined;
          result = await probeAndPlan(path, quality, plannerEnabled, videoAnalysis, metadata => {
            if (inputAnalysisRevisions.current.get(draftId) !== revision) return;
            const current = taskWorkspaceRef.current.drafts.find(item => item.id === draftId);
            if (!current || current.inputPath !== path) return;
            const changed = current.projectionAnswer && current.projectionAnswer.identity !== metadata.projectionDetection.sourceIdentity;
            updateDraft(draftId, { ...metadata, inputPlanning: true, ...(changed ? { projectionAnswer: null, videoProjection: 'auto' as const } : {}) });
            videoAnalysis = metadata;
          }, policy);
          if (inputAnalysisRevisions.current.get(draftId) !== revision) return false;
          const latest = taskWorkspaceRef.current.drafts.find(item => item.id === draftId);
          if (!latest || latest.inputPath !== path) return false;
          if (latest.quality === quality && latest.frameSamplingRatio === policy?.frameSamplingRatio) break;
          quality = latest.quality;
          plannerEnabled = latest.plannerEnabled;
          videoAnalysis = result.projectionDetection?.sourceIdentity
            ? { inputType: result.inputType, video: result.video, imageSequence: result.imageSequence, projectionDetection: result.projectionDetection } : undefined;
        }
        if (inputAnalysisRevisions.current.get(draftId) !== revision) return false;
        const current = taskWorkspaceRef.current.drafts.find(item => item.id === draftId);
        const changedIdentity = current?.projectionAnswer && current.projectionAnswer.identity !== result.projectionDetection?.sourceIdentity;
        updateDraft(draftId, { inputType: result.inputType, video: result.video, projectionDetection: result.projectionDetection ?? null, imageSequence: result.imageSequence, plan: result.plan, estimate: result.estimate, error: null, inputError: null, inputChecking: false, inputPlanning: false, ...(changedIdentity ? { projectionAnswer: null, videoProjection: 'auto' as const } : {}) });
        return true;
      } catch (error) {
        if (inputAnalysisRevisions.current.get(draftId) !== revision) return false;
        updateDraft(draftId, { video: null, projectionDetection: null, imageSequence: null, plan: null, estimate: null, error: messageOf(error), inputError: messageOf(error), inputChecking: false, inputPlanning: false });
        return false;
      }
    })();
    inputAnalysisPromises.current.set(draftId, analysis);
    void analysis.finally(() => {
      if (inputAnalysisPromises.current.get(draftId) === analysis) inputAnalysisPromises.current.delete(draftId);
    });
    return analysis;
  };

  const analyzeReshoot = (draftId: string, sourceProjectId: string, path: string, inputType: InputType) => {
    if(taskWorkspaceRef.current.drafts.find(d=>d.id===draftId)?.colmapDiscovery)return analyzeColmapDiscovery(draftId);
    if(taskWorkspaceRef.current.drafts.find(d=>d.id===draftId)?.inputs)return analyzeCollection(draftId);
    const revision = (inputAnalysisRevisions.current.get(draftId) ?? 0) + 1;
    inputAnalysisRevisions.current.set(draftId, revision);
    updateDraft(draftId, { error: null, needsValidation: false, inputChecking: true, reshootPlan: null });
    setReshootBusy(true);
    const analysis = (async () => {
      try {
        const source = await inspectReshootSource(sourceProjectId);
        if (inputAnalysisRevisions.current.get(draftId) !== revision) return false;
        const current = taskWorkspaceRef.current.drafts.find(item => item.id === draftId);
        updateDraft(draftId, { reshootSource: source, ...(current?.plannerDefaultPending && !source.imported ? { plannerEnabled: source.plannerEnabled, plannerDefaultPending: false } : {}) });
        if (!source.eligible) {
          updateDraft(draftId, { error: source.reason ?? t("reshoot.ineligible"), inputChecking: false });
          return false;
        }
        let settings = taskWorkspaceRef.current.drafts.find(item => item.id === draftId);
        let cached = settings?.video && settings.projectionDetection ? {video:settings.video,projectionDetection:settings.projectionDetection} : undefined;
        let plan: Awaited<ReturnType<typeof probeReshootInput>>;
        for (;;) {
          const policy = settings ? draftGenerationPolicy(settings) : undefined;
          plan = await probeReshootInput(sourceProjectId, path, inputType, settings?.quality, true, policy, cached);
          if (inputAnalysisRevisions.current.get(draftId) !== revision) return false;
          const latest = taskWorkspaceRef.current.drafts.find(item => item.id === draftId);
          if (!latest || latest.inputPath !== path) return false;
          if (latest.quality === settings?.quality && latest.frameSamplingRatio === policy?.frameSamplingRatio) break;
          settings = latest;
          cached = plan.video && plan.projectionDetection ? {video:plan.video,projectionDetection:plan.projectionDetection} : undefined;
        }
        if (inputAnalysisRevisions.current.get(draftId) !== revision) return false;
        updateDraft(draftId, { reshootPlan: plan, video: plan.video ?? null, projectionDetection: plan.projectionDetection ?? null, imageSequence: plan.imageSequence ?? null, estimate: plan.estimate, error: plan.compatible ? null : plan.incompatibilityReason ?? t("reshoot.ineligible"), inputChecking: false });
        return plan.compatible;
      } catch (error) {
        if (inputAnalysisRevisions.current.get(draftId) !== revision) return false;
        updateDraft(draftId, { error: messageOf(error), inputChecking: false });
        return false;
      } finally {
        setReshootBusy(false);
      }
    })();
    inputAnalysisPromises.current.set(draftId, analysis);
    void analysis.finally(() => {
      if (inputAnalysisPromises.current.get(draftId) === analysis) inputAnalysisPromises.current.delete(draftId);
    });
    return analysis;
  };

  const applyInputToDraft = async (draftId: string, path: string, inputType: InputType) => {
    const draft = taskWorkspaceRef.current.drafts.find((item) => item.id === draftId);
    if (!draft || draft.running) return false;
    queueRevisionRef.current += 1;
    updateDraft(draftId, {
      ...(draft.inputPath !== path ? { videoProjection: "auto" as const, projectionDetection: null, projectionAnswer: null, frameSamplingRatio: null } : {}),
      inputPath: path, inputType, video: null, imageSequence: null, plan: null, inputError: null,
      estimate: null, reshootPlan: null, error: null,
    });
    if (draft.kind === "generation") {
      if (!isRunning) {
        store.setInputPath(path, inputType);
        setActiveDraftId(null);
      }
      return analyze(draftId, path, draft.quality, draft.plannerEnabled);
    }
    if (!draft.sourceProjectId) return false;
    return analyzeReshoot(draftId, draft.sourceProjectId, path, inputType);
  };

  const chooseInput = async (inputType: InputType) => {
    if (!selectedDraft || (selectedDraft.kind !== "generation" && !selectedDraft.reshootSource?.imported)) return;
    try {
      const selected = inputType === "images" ? await selectImageSequence() : await selectVideo();
      if (selected) await applyInputToDraft(selectedDraft.id, selected, inputType);
    } catch (error) {
      updateDraft(selectedDraft.id, { error: messageOf(error) });
    }
  };

  const chooseInputType = (inputType: InputType) => {
    setInputMenuOpen(false);
    if (selectedDraft && inputType !== selectedDraft.inputType) {
      inputAnalysisRevisions.current.set(selectedDraft.id, (inputAnalysisRevisions.current.get(selectedDraft.id) ?? 0) + 1);
      queueRevisionRef.current += 1;
      updateDraft(selectedDraft.id, {
        inputPath: null,
        inputType,
        video: null,
        imageSequence: null,
        plan: null,
        estimate: null,
        reshootPlan: null,
        projectionDetection: null,
        projectionAnswer: null,
        videoProjection: 'auto',
        inputChecking: false,
        error: null,
      });
    }
  };

  useEffect(() => {
    let unlisten: undefined | (() => void);
    void onInputDragDrop((event) => {
      const zone = inputDropZoneRef.current;
      if (event.type === "leave" || !zone || inputModalOpen.current) {
        setInputDropActive(false);
        return;
      }
      const bounds = zone.getBoundingClientRect();
      const inside = event.x >= bounds.left && event.x <= bounds.right && event.y >= bounds.top && event.y <= bounds.bottom;
      setInputDropActive(inside);
      if (event.type !== "drop") return;
      setInputDropActive(false);
      if (!inside) return;
      const selection = taskWorkspaceRef.current.selected;
      const draft = selection.kind === "draft" ? taskWorkspaceRef.current.drafts.find((item) => item.id === selection.id) : null;
      if (!draft || draft.running) return;
      void addMaterialPaths(draft.id,event.paths);
    }).then((dispose) => { unlisten = dispose; });
    return () => unlisten?.();
  // Native listener reads the latest workspace through refs and is installed once per locale.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [messageOf, t]);

  const chooseRoot = async () => {
    const selected = await selectProjectsRoot(store.projectsRoot);
    if (!selected) return;
    try {
      const settings = await setProjectsRoot(selected);
      store.setProjectsRoot(settings.projectsRoot);
      store.setPlannerEnabled(settings.plannerEnabled);
      await refreshProjects();
      store.setError(null);
    } catch (error) { store.setError(messageOf(error)); }
  };

  const chooseQuality = async (quality: Quality) => {
    if (!selectedDraft || selectedDraft.running || (!selectedCustom && selectedDraft.quality === quality)) return;
    queueRevisionRef.current += 1;
    const engineSettings = selectedCustom ? { ...selectedEngines, custom: false } : selectedDraft.engineSettings;
    if (quality === selectedDraft.quality) {
      updateDraft(selectedDraft.id, { engineSettings, error: null });
      return;
    }
    const inputAnalyses=selectedDraft.inputAnalyses
      ? Object.fromEntries(Object.entries(selectedDraft.inputAnalyses).map(([materialId,analysis])=>[materialId,{...analysis,plan:null}]))
      : selectedDraft.inputAnalyses;
    updateDraft(selectedDraft.id, { quality, engineSettings, generationPolicyVersion:selectedDraft.generationPolicyVersion,
      ...(!selectedCustom && { inputs:selectedDraft.inputs?.mode==='materials'?{mode:'materials' as const,items:selectedDraft.inputs.items.map(item=>({...item,frameRemovalFps:null}))}:selectedDraft.inputs,
        frameSamplingRatio: null, frameSamplingFps:null }),
      inputAnalyses, inputPlanning:true, inputPlanningMaterialId:null, plan: null, estimate: null, error: null });
    if (selectedDraft.kind === "generation" && selectedDraft.inputPath && !selectedDraft.inputChecking) await analyze(selectedDraft.id, selectedDraft.inputPath, quality, selectedDraft.plannerEnabled, true);
    if (selectedDraft.kind === "reshoot" && selectedDraft.sourceProjectId && selectedDraft.inputPath && !selectedDraft.inputChecking) await analyzeReshoot(selectedDraft.id, selectedDraft.sourceProjectId, selectedDraft.inputPath, selectedDraft.inputType);
  };

  const changeEngines = (engineSettings: EngineSettings) => {
    if (selectedDraft?.kind !== 'generation' || selectedDraft.running || !desktop.writable) return;
    queueRevisionRef.current += 1;
    queueIssueDraftIdRef.current = null;
    setQueueInputNotice(null);
    updateDraft(selectedDraft.id, { engineSettings, error: null });
  };

  const acceptEngineMatching = () => {
    if (selectedDraft?.inputs?.mode !== 'materials' || selectedDraft.running || !desktop.writable) return;
    queueRevisionRef.current += 1;
    updateDraft(selectedDraft.id, { inputs: { mode: 'materials', items: selectedDraft.inputs.items.map(item => ({
      ...item, imageMatchingStrategy: 'exhaustive', confirmedImageOrder: false,
    })) }, error: null });
  };

  const changePlannerEnabled = async () => {
    if (!selectedDraft || selectedDraft.running) return;
    const enabled = !selectedDraft.autoRetryEnabled;
    queueRevisionRef.current += 1;
    updateDraft(selectedDraft.id, { autoRetryEnabled: enabled });
  };

  const changeGeometryAssistance = (enabled: boolean) => {
    if (!selectedDraft || selectedDraft.running || runGateBusy || (enabled && !assistanceReady)) return;
    queueRevisionRef.current += 1;
    updateDraft(selectedDraft.id, draft => ({
      geometryAssistanceEnabled: enabled,
      ...(draft.error === translate('zh-CN', 'geometry.unavailable') || draft.error === translate('en', 'geometry.unavailable')
        ? { error: null, errorContext: undefined } : {}),
    }));
  };

  const assistanceSwitch = typeof selectedDraft?.geometryAssistanceEnabled === "boolean" && <GeometryAssistanceSwitch
    enabled={selectedDraft.geometryAssistanceEnabled} disabled={selectedDraft.running || runGateBusy || (!selectedDraft.geometryAssistanceEnabled && !assistanceReady)}
    statusId={geometryStatusId} onChange={changeGeometryAssistance} />;

  const handleGeometryAdmission = (error: unknown, draft: TaskDraft, gpu: GpuSelection) => {
    if (!error || typeof error !== 'object' || !('code' in error) || error.code !== 'GEOMETRY_UNAVAILABLE') return false;
    updateDraft(draft.id, { error: translate('zh-CN', 'geometry.unavailable'), errorContext: undefined });
    store.setPhase('idle');
    setAutoQueueEnabled(false);
    hardware.admissionFailed(draft, gpu);
    return true;
  };

  const changeFrameSampling = (ratio: number | null) => {
    if (!selectedDraft || selectedDraft.running) return;
    queueRevisionRef.current += 1;
    updateDraft(selectedDraft.id, { frameSamplingRatio: ratio });
    if (!selectedDraft.inputPath || selectedDraft.inputChecking) return;
    if (selectedDraft.kind === 'generation') void analyze(selectedDraft.id, selectedDraft.inputPath, selectedDraft.quality, true, true);
    else if (selectedDraft.sourceProjectId) void analyzeReshoot(selectedDraft.id, selectedDraft.sourceProjectId, selectedDraft.inputPath, selectedDraft.inputType);
  };

  const requestCancellation = async () => {
    if (!isRunning || isCancellationRequested) return;
    if (desktop.enabled) {
      if (store.liveTask && desktop.snapshot?.active === store.liveTask.task_id
        && desktop.snapshot.activeRunId === store.liveTask.run_id) await stopDesktopExecution();
      else await desktop.refresh();
      return;
    }
    if (activeDraftId && autoRunNextRef.current) setAutoQueueEnabled(false);
    setIsCancellationRequested(true);
    cancellationOverlayTimer.current = window.setTimeout(() => {
      cancellationOverlayTimer.current = null;
      setShowCancellationOverlay(true);
    }, CANCELLATION_OVERLAY_DELAY_MS);
    try {
      await cancelPipeline();
    } catch (error) {
      clearCancellationFeedback();
      const message = t("progress.cancelError", { detail: messageOf(error) });
      if (selectedTask.kind === "draft") updateDraft(selectedTask.id, { error: message });
      else setProjectActionError({ projectId: selectedTask.id, message, occurredAt: Date.now() });
    }
  };

  function markDraftRunning(draft: TaskDraft) {
    setActiveDraftId(draft.id);
    mutateTaskWorkspace((workspace) => {
      let drafts = workspace.drafts.map((item) => item.id === draft.id ? { ...item, running: true, error: null } : { ...item, running: false });
      let nextOrdinal = workspace.nextOrdinal;
      if (!drafts.some((item) => item.kind === "generation" && !item.running)) {
        const ordinal = nextGenerationOrdinal(drafts);
        drafts = [...drafts, createGenerationDraft(ordinal, useAppStore.getState().plannerEnabled)];
        nextOrdinal = Math.max(nextOrdinal, ordinal + 1);
      }
      return { ...workspace, drafts, nextOrdinal };
    });
  }

  // The caller holds the same run gate as the ordinary pipeline. A desktop
  // receipt means "admitted"; the desktop publishes a manual training before completion.
  async function runEngineProject(request: GenerationRequest, draft?: TaskDraft) {
    let admitted = false;
    let succeeded = false;
    let nextIndex = -1;
    const snapshot = draft && preflightSnapshot(draft);
    const current = () => {
      if (!desktop.canStart(controlRevision)) return false;
      const workspace = taskWorkspaceRef.current;
      if (!draft) return workspace.selected.kind === selectedTask.kind && workspace.selected.id === selectedTask.id;
      const latest = workspace.drafts.find(item => item.id === draft.id);
      return !!latest && preflightSnapshot(latest) === snapshot && !latest.inputChecking && draftProjectionReady(latest)
        && draftReady(latest) && useAppStore.getState().projectsRoot === ('projectsRoot' in request ? request.projectsRoot : undefined);
    };
    try {
      if (controlRevision == null || !current()) return;
      retrainingProject.current = request.projectId;
      if (draft) updateDraft(draft.id, { running: true, error: null });
      setProjectActionError(null);
      setFailureDialog(null);
      const receipt = await startEngineProject(request, controlRevision, locale, current);
      if (!receipt) return;
      admitted = true;
      if (draft) markDraftRunning(draft);
      setExpandedGroups(groups => ({ ...groups, new: true }));
      mutateTaskWorkspace(workspace => ({ ...workspace, selected: { kind: 'project', id: receipt.projectId } }));
      setProjectDetail(previous => previous?.project.id === receipt.projectId ? previous : null);
      setProjectDetailError(null);
      setProjectEstimate(null);
      succeeded = await engineRun.track({ ...receipt, revision: controlRevision, draftId: draft?.id });
    } catch (error) {
      const message = messageOf(error);
      if (draft) {
        updateDraft(draft.id, { error: message, errorContext: pipelineCommandError(error) ?? undefined });
        selectDraft(draft.id);
      } else if (request.projectId) {
        setProjectActionError({ projectId: request.projectId, message, occurredAt: Date.now() });
      }
      void desktop.refresh();
    } finally {
      retrainingProject.current = undefined;
      if (!succeeded || !draft) setAutoQueueEnabled(false);
      if (draft) {
        if (admitted) {
          nextIndex = taskWorkspaceRef.current.drafts.findIndex(item => item.id === draft.id);
          mutateTaskWorkspace(workspace => ({ ...workspace, drafts: workspace.drafts.filter(item => item.id !== draft.id) }));
        } else updateDraft(draft.id, { running: false });
        setActiveDraftId(null);
      }
      releaseRunGate();
    }
    if (succeeded && nextIndex >= 0 && autoRunNextRef.current) await continueAutoQueue(nextIndex);
  }


  const generate = async (draftId = selectedDraft?.id) => {
    const draft = taskWorkspaceRef.current.drafts.find((item) => item.id === draftId);
    // A previous queue entry may have refreshed the configured root.
    const projectsRoot = useAppStore.getState().projectsRoot;
    if (!draft || !draftReady(draft) || (draft.kind !== "generation"&&!draft.inputs) || !draft.inputPath || !draft.plan || !store.projectsRoot) return;
    if (draft.inputChecking || draft.needsValidation || !draftProjectionReady(draft) || (draft.kind==='reshoot'&&!draft.reshootSource?.eligible)) return;
    if (preflightRef.current || queueCheckingRef.current) return;
    if (insufficientImageGeneration(draft)) {
      showUnsupportedInput('insufficient_images');
      return;
    }
    if (!claimRunGate()) return;
    let preflightAnswers: PreflightAnswers | null = null;
    try {
      const snapshot = preflightSnapshot(draft);
      preflightAnswers = await confirmPreflight(collectPreflightQuestions([draft]), t('generate.start'));
      const current = taskWorkspaceRef.current.drafts.find(item => item.id === draftId);
      if (!current || snapshot !== preflightSnapshot(current) || current.inputChecking || !current.inputPath || !current.plan || !draftProjectionReady(current)) preflightAnswers = null;
    } catch (error) {
      updateDraft(draft.id, { error: messageOf(error) });
      preflightAnswers = null;
    }
    if (!preflightAnswers || !desktop.canStart(controlRevision)) {
      releaseRunGate();
      if (autoRunNextRef.current) setAutoQueueEnabled(false);
      return;
    }
    const latestDraft = taskWorkspaceRef.current.drafts.find(item => item.id === draft.id) ?? draft;
    const gpuSelection = hardware.selectionFor(latestDraft);
    if (!gpuSelection) {
      if (latestDraft.gpuSelection) updateDraft(draft.id, { error: t("gpu.selectedUnavailable") });
      selectDraft(draft.id);
      releaseRunGate();
      if (autoRunNextRef.current) setAutoQueueEnabled(false);
      return;
    }
    if (customEngines(latestDraft.engineSettings)) {
      if (!draftReady(latestDraft) || !projectsRoot || projectsRoot !== useAppStore.getState().projectsRoot) {
        setAutoQueueEnabled(false);
        releaseRunGate();
        selectDraft(draft.id);
        return;
      }
      const request = draftEngineRequest(latestDraft, draftTitle(latestDraft), gpuSelection.localDeviceId, projectsRoot, preflightAnswers);
      await runEngineProject(request, latestDraft);
      return;
    }
    if (!canStartWithAssistance(latestDraft, gpuSelection)) {
      releaseRunGate();
      return;
    }
    const executionPolicy = draftGenerationPolicy(latestDraft);
    updateDraft(draft.id, { gpuSelection });
    if (!draft?.inputPath || !draft.plan) { releaseRunGate(); return; }
    clearCancellationFeedback();
    runElapsedOffset.current = 0;
    runStartedAt.current = Date.now();
    setLiveElapsedMs(0);
    setFailureDialog(null);
    selectDraft(draft.id);
    markDraftRunning(draft);
    store.beginRun();
    let succeeded = false;
    let promoted = false;
    let nextIndex = 0;
    try {
      const options=draft.kind==='reshoot'?{condition:preflightAnswers[`${draft.id}:reshootCondition`] as import('../types/pipeline').ReshootCondition,allowFallback:draft.autoRetryEnabled,sourceIdentity:draft.reshootSource!.sourceIdentity!,inputIdentity:JSON.stringify(Object.values(draft.inputAnalyses??{}).map(a=>a.identity)),projection:'perspective' as const,imageMatchingStrategy:'exhaustive' as const}:undefined;
      const result = draft.inputs
        ? await startInputsPipeline(confirmedInputs(draft, preflightAnswers), draft.quality, store.projectsRoot, draft.id,
          executionPolicy, draft.sourceProjectId, options, gpuSelection, ...controlArgs)
        : await startPipeline(draft.inputPath, draft.quality, store.projectsRoot, true, draft.id,
          resolvedProjection(taskWorkspaceRef.current.drafts.find(item => item.id === draft.id) ?? draft),
          draft.projectionDetection?.sourceIdentity, imageMatchingStrategy(draft, preflightAnswers), executionPolicy, gpuSelection, ...controlArgs);
      setLiveElapsedMs((current) => Math.max(current, result.durationMs));
      store.setResult(result);
      store.setPhase("completed");
      succeeded = true;
      const promotion = promoteCompletedDraft(draft, result);
      promoted = true;
      nextIndex = promotion.nextIndex;
      await refreshCompletedProject(promotion.project);
      const queueIssueDraftId = queueIssueDraftIdRef.current;
      if (queueIssueDraftId && taskWorkspaceRef.current.drafts.some(item => item.id === queueIssueDraftId)) selectDraft(queueIssueDraftId);
    } catch (error) {
      if (handleGeometryAdmission(error, latestDraft, gpuSelection)) return;
      if (isTaskWaiting(error) || isTaskAdmissionConflict(error)) {
        if (!isTaskWaiting(error)) store.setError(messageOf(error));
        await refreshStoppedCommand();
        return;
      }
      if (runStartedAt.current != null) {
        const backendElapsed = useAppStore.getState().latestEvent?.elapsedMs ?? 0;
        setLiveElapsedMs(Math.max(backendElapsed, Date.now() - runStartedAt.current));
      }
      const admission = inputAdmissionReason(error);
      if (admission) {
        if (admission === 'insufficient_images') showUnsupportedInput(admission);
        else rejectDraftInput(draft.id, admission);
        store.setPhase('idle');
        return;
      }
      const message = messageOf(error);
      updateDraft(draft.id, { error: message, errorContext: pipelineCommandError(error) ?? undefined });
      const latestStage = useAppStore.getState().latestEvent?.stage;
      const cancelled = pipelineWasCancelled(error, latestStage);
      const inputChanged=typeof error==='object' && error!==null && 'code' in error && error.code==='INPUT_CHANGED';
      if (inputChanged) {
        store.setPhase('idle');
        await analyze(draft.id, draft.inputPath, draft.quality, draft.plannerEnabled);
        updateDraft(draft.id, { error: t('preflight.changed') });
      } else store.setPhase(cancelled ? "cancelled" : "failed");
      if (!cancelled && !inputChanged) {
        setFailureDialog(inferFailureDialog(error));
      }
    } finally {
      if (!succeeded) {
        try {
          const overview = await refreshProjects();
          const project = overview.projects.find((item) => item.workspaceTaskId === draft.id);
          nextIndex = Math.max(0, taskWorkspaceRef.current.drafts.findIndex((item) => item.id === draft.id));
          if (project) {
            promoted = true;
            mutateTaskWorkspace((workspace) => ({ ...workspace, drafts: workspace.drafts.filter((item) => item.id !== draft.id), selected: { kind: "project", id: project.id } }));
          } else {
            updateDraft(draft.id, { running: false });
          }
        } catch { updateDraft(draft.id, { running: false }); }
      }
      setActiveDraftId(null);
      releaseRunGate();
    }
    if (!succeeded || !promoted) {
      if (autoRunNextRef.current) setAutoQueueEnabled(false);
      return;
    }
    await continueAutoQueue(nextIndex);
  };

  const resume = async (project: ProjectSummary, expectedRunId?: string) => {
    if (!claimRunGate()) return;
    // A deliberate continuation is one operation, never a queue trigger.
    setAutoQueueEnabled(false);
    queueIssueDraftIdRef.current = null;
    setQueueInputNotice(null);
    const savedTask = submittedTasks.find(task => task.project_id === project.id);
    let detail = projectDetail?.project.id === project.id ? projectDetail : null;
    if (!savedTask && !detail) {
      // A row's Continue action can precede the async detail render. Read
      // the saved selection before allowing any replacement on an old task.
      try { detail = await getProjectTaskDetail(project.id); }
      catch (error) {
        setProjectActionError({ projectId: project.id, message: messageOf(error), occurredAt: Date.now() });
        selectProject(project); releaseRunGate(); return;
      }
    }
    const choice = continuationGpu(savedTask ? `task:${savedTask.task_id}` : `project:${project.id}`,
      savedTask?.gpu_selection ?? detail?.gpuSelection, Boolean(savedTask?.resolved_hardware ?? detail?.resolvedHardware));
    if (!choice.ready) { selectProject(project); releaseRunGate(); return; }
    const gpuSelection = choice.selection;
    // Bind the displayed execution before any asynchronous refresh. Only old
    // catalog-only projects without a task record use the project-ID adapter.
    const boundRunId = expectedRunId ?? savedTask?.run_id ?? undefined;
    selectProject(project);
    setProjectActionError(null);
    setActiveProjectId(project.id);
    clearCancellationFeedback();
    runElapsedOffset.current = project.durationMs ?? 0;
    runStartedAt.current = Date.now();
    setLiveElapsedMs(runElapsedOffset.current);
    try {
      store.setEstimate(await estimateProjectRuntime(project.id));
    } catch {
      store.setEstimate(null);
    }
    if (!desktop.canStart(controlRevision)) {
      setActiveProjectId(null);
      releaseRunGate();
      return;
    }
    setFailureDialog(null);
    store.beginRun();
    let completedProject: ProjectSummary | null = null;
    try {
      const result = await resumePipeline(project.id, boundRunId, gpuSelection, ...controlArgs);
      setLiveElapsedMs((current) => Math.max(current, result.durationMs));
      store.setResult(result);
      store.setPhase("completed");
      completedProject = resumedProjectSummary(result, project);
      selectProject(completedProject);
      await refreshCompletedProject(completedProject);
      await refreshTasks();
    } catch (error) {
      if (isTaskWaiting(error) || isTaskAdmissionConflict(error)) {
        if (!isTaskWaiting(error)) setProjectActionError({ projectId: project.id, message: messageOf(error), occurredAt: Date.now() });
        await refreshStoppedCommand();
        return;
      }
      const backendElapsed = useAppStore.getState().latestEvent?.elapsedMs ?? 0;
      setLiveElapsedMs(runElapsedOffset.current + backendElapsed);
      const code = typeof error === 'object' && error && 'code' in error && typeof error.code === 'string' ? error.code : undefined;
      const details = typeof error === 'object' && error && 'details' in error ? error.details : undefined;
      const message = code === 'ARTIFACT_INVALID' && savedTask?.substage === 'reconstruction'
        ? t(details && typeof details === 'object' && 'reason' in details && details.reason === 'foregroundMaskMissing'
          ? 'candidate.missingForeground' : 'candidate.invalid')
        : messageOf(error);
      setProjectActionError({ projectId: project.id, message, code, runId: boundRunId, occurredAt: Date.now(), errorContext: pipelineCommandError(error) ?? undefined });
      if (code === 'ARTIFACT_INVALID' && savedTask?.status === 'waiting') {
        await refreshStoppedCommand();
        return;
      }
      const latestStage = useAppStore.getState().latestEvent?.stage;
      const cancelled = pipelineWasCancelled(error, latestStage);
      store.setPhase(cancelled ? "cancelled" : "failed");
      if (!cancelled) {
        setFailureDialog(inferFailureDialog(error, project.id));
      }
    } finally {
      if (!completedProject) {
        try {
          const overview = await refreshProjects();
          const refreshed = overview.projects.find((item) => item.id === project.id);
          if (refreshed) selectProject(refreshed);
        } catch { /* the project remains on disk */ }
      }
      releaseRunGate();
      setActiveProjectId(null);
    }
  };

  const removeProject = async (project: ProjectSummary) => {
    if (deletingProjectId) return;
    invalidateFailurePreparation();
    setProjectActionError(null);
    setDeletingProjectId(project.id);
    try {
      await reconcileRuntimeState();
      if (await confirmAndDeleteProject(project, undefined, aliases.get(project.id) ?? project.name, controlRevision)) {
        aliases.save(project.id, null);
        await refreshProjects();
        await refreshTasks();
        if ((selectedTask.kind === "project" && selectedTask.id === project.id) || (selectedTask.kind === "task" && sharedTasks[selectedTask.id]?.project_id === project.id)) {
          const fallback = drafts.find((draft) => !draft.running) ?? drafts[0];
          if (fallback) selectDraft(fallback.id);
        }
      }
    } catch (error) {
      setProjectActionError({ projectId: project.id, message: messageOf(error), occurredAt: Date.now() });
    } finally {
      setDeletingProjectId((current) => current === project.id ? null : current);
    }
  };

  const showProject = async (project: ProjectSummary, target: 'project' | 'model' | 'output' = 'project') => {
    if (revealingProjectId) return;
    setProjectActionError(null);
    setRevealingProjectId(project.id);
    try {
      const action = target === 'model' ? revealCurrentModel(project.id)
        : target === 'output' ? checkProjectOutput(project.id) : revealProject(project);
      await withTimeout(action, NATIVE_ACTION_TIMEOUT_MS, t("error.timeout"));
    } catch (error) {
      setProjectActionError({ projectId: project.id, code: target === 'model' ? 'MODEL_UNAVAILABLE' : undefined,
        message: target === 'model' ? t('history.locateFailed')
        : t("error.openFolder", { detail: messageOf(error) }), occurredAt: Date.now() });
    } finally {
      setRevealingProjectId((current) => current === project.id ? null : current);
    }
  };

  const releasePreviewSession = useCallback((projectId: string) => {
    if (releasedPreviewProjects.current.has(projectId)) return Promise.resolve();
    const pending = previewReleasePromises.current.get(projectId);
    if (pending) return pending;
    const release = releaseGaussianPreview(projectId)
      .then(() => { releasedPreviewProjects.current.add(projectId); })
      .finally(() => { previewReleasePromises.current.delete(projectId); });
    previewReleasePromises.current.set(projectId, release);
    return release;
  }, []);

  const clearPreviewSession = useCallback((projectId: string, sessionId: number) => {
    const active = activePreviewSession.current;
    if (!active || active.projectId !== projectId || active.sessionId !== sessionId) return;
    if (previewCloseWatchdog.current != null) {
      window.clearTimeout(previewCloseWatchdog.current);
      previewCloseWatchdog.current = null;
    }
    activePreviewSession.current = null;
    if (useGaussianTransformStore.getState().descriptor?.projectId === projectId) closeGaussian();
    setClosingPreviewProjectId((current) => current === projectId ? null : current);
  }, [closeGaussian]);

  const finishPreviewClose = useCallback(async (projectId: string, sessionId: number, forced = false) => {
    const active = activePreviewSession.current;
    if (!active || active.projectId !== projectId || active.sessionId !== sessionId) return;
    if (forced) {
      clearPreviewSession(projectId, sessionId);
      setProjectActionError({ projectId, message: t("error.previewCleanupTimeout"), occurredAt: Date.now() });
      void releasePreviewSession(projectId).catch(() => undefined);
      return;
    }
    try {
      await withTimeout(releasePreviewSession(projectId), PREVIEW_CLOSE_TIMEOUT_MS, t("error.previewCleanupTimeout"));
    } catch (error) {
      setProjectActionError({ projectId, message: messageOf(error), occurredAt: Date.now() });
    } finally {
      clearPreviewSession(projectId, sessionId);
    }
  }, [clearPreviewSession, messageOf, releasePreviewSession, t]);

  const previewProject = async (project: ProjectSummary, historyArtifactId?: string) => {
    if (project.status !== "completed" || openingPreviewProjectId || closingPreviewProjectId === project.id) return;
    invalidateFailurePreparation();
    const previous = useGaussianTransformStore.getState().descriptor?.projectId;
    setOpeningPreviewProjectId(project.id);
    setProjectActionError(null);
    try {
      closeGaussian();
      if (previous) await withTimeout(releasePreviewSession(previous), PREVIEW_CLOSE_TIMEOUT_MS, t("error.previewCleanupTimeout"));
      const publishing = retrainingProject.current === project.id || engineRun.run?.projectId === project.id
        || (liveOperation?.manualGeneration && liveOperation.projectId === project.id);
      const version = historyArtifactId ?? (publishing ? `pinned:${project.adoptedArtifactId ?? 'original'}` : undefined);
      const descriptor = version ? await prepareGaussianPreview(project.id, version)
        : desktop.writable ? await prepareGaussianPreview(project.id) : await prepareGaussianPreview(project.id, true);
      releasedPreviewProjects.current.delete(project.id);
      loadGaussian(descriptor);
      const sessionId = ++previewSessionSequence.current;
      activePreviewSession.current = { projectId: project.id, name: project.name, sessionId };
      setPreviewSessionId(sessionId);
      taskScrollPositions.current = {
        control: controlPaneRef.current?.scrollTop ?? 0,
        projects: projectsPaneRef.current?.scrollTop ?? 0,
      };
      setViewMode("preview");
    } catch (error) {
      setProjectActionError({ projectId: project.id, message: messageOf(error), occurredAt: Date.now() });
    } finally {
      setOpeningPreviewProjectId(null);
    }
  };

  const openReshoot = (project: ProjectSummary) => {
    if (reshootBusy) return;
    queueRevisionRef.current += 1;
    const draft = createReshootDraft(taskWorkspace.nextOrdinal, project.id, project.name, project.quality ?? "balanced", useAppStore.getState().plannerEnabled);
    setExpandedGroups((groups) => ({ ...groups, new: true }));
    setProjectActionError(null);
    setTaskWorkspace((workspace) => ({ drafts: [...workspace.drafts, draft], selected: { kind: "draft", id: draft.id }, nextOrdinal: workspace.nextOrdinal + 1 }));
  };

  const chooseReshootInput = async (inputType: InputType) => {
    const draft = selectedDraft;
    if (!draft || draft.kind !== "reshoot" || !draft.sourceProjectId || reshootBusy) return;
    const selected = inputType === "images" ? await selectImageSequence() : await selectVideo();
    if (!selected) return;
    await applyInputToDraft(draft.id, selected, inputType);
  };

  const runReshoot = async (draftId = selectedDraft?.id) => {
    const draft = taskWorkspaceRef.current.drafts.find((item) => item.id === draftId);
    if(draft?.inputs){await generate(draftId);return;}
    if (!generationReady || !draft || draft.kind !== "reshoot" || !draft.sourceProjectId || !draft.inputPath || !draft.reshootPlan?.compatible || !store.projectsRoot || !draftProjectionReady(draft)) return;
    if (!claimRunGate()) return;
    let preflightPassed = false;
    let reshootAnswers: PreflightAnswers | null = null;
    let gpuSelection: GpuSelection | null = null;
    let confirmedDraft = draft;
    try {
      const source = await inspectReshootSource(draft.sourceProjectId);
      if (!source.eligible) {
        updateDraft(draft.id, { reshootSource: source, error: source.reason ?? t("reshoot.ineligible") });
        if (autoRunNextRef.current) setAutoQueueEnabled(false);
        return;
      }
      const finalPlan = await probeReshootInput(draft.sourceProjectId, draft.inputPath, draft.inputType, draft.quality, true, draftGenerationPolicy(draft), draft.video && draft.projectionDetection ? {video:draft.video,projectionDetection:draft.projectionDetection} : undefined);
      if (!finalPlan.compatible) {
        updateDraft(draft.id, { reshootPlan: finalPlan, error: finalPlan.incompatibilityReason ?? t("reshoot.ineligible") });
        if (autoRunNextRef.current) setAutoQueueEnabled(false);
        return;
      }
      updateDraft(draft.id, { reshootSource: source, reshootPlan: finalPlan, projectionDetection: finalPlan.projectionDetection ?? null });
      confirmedDraft = taskWorkspaceRef.current.drafts.find(item => item.id === draft.id) ?? draft;
      if (!draftProjectionReady(confirmedDraft)) return;
      reshootAnswers = await confirmPreflight(collectPreflightQuestions([confirmedDraft]), t('generate.start'));
      if (!reshootAnswers) { if (autoRunNextRef.current) setAutoQueueEnabled(false); return; }
      const latestSource = await inspectReshootSource(draft.sourceProjectId);
      const latestPlan = await probeReshootInput(draft.sourceProjectId, draft.inputPath, draft.inputType, confirmedDraft.quality, true, draftGenerationPolicy(confirmedDraft), confirmedDraft.video && confirmedDraft.projectionDetection ? {video:confirmedDraft.video,projectionDetection:confirmedDraft.projectionDetection} : undefined);
      if (latestSource.sourceIdentity !== source.sourceIdentity || latestPlan.sourceIdentity !== finalPlan.sourceIdentity) throw new Error(t('preflight.changed'));
      const current = taskWorkspaceRef.current.drafts.find(item => item.id === draft.id);
      if (!current || current.inputChecking || current.maskSelectionPending || preflightSnapshot(current) !== preflightSnapshot(confirmedDraft) || useAppStore.getState().projectsRoot !== store.projectsRoot) throw new Error(t('preflight.changed'));
      gpuSelection = hardware.selectionFor(current) ?? null;
      if (!gpuSelection) { if (autoRunNextRef.current) setAutoQueueEnabled(false); return; }
      if (!canStartWithAssistance(current, gpuSelection) || !desktop.canStart(controlRevision)) return;
      confirmedDraft = current;
      updateDraft(draft.id, { gpuSelection });
      preflightPassed = true;
    } catch (error) {
      updateDraft(draft.id, { error: messageOf(error) });
      if (autoRunNextRef.current) setAutoQueueEnabled(false);
      return;
    } finally {
      if (!preflightPassed) releaseRunGate();
    }
    clearCancellationFeedback();
    runElapsedOffset.current = 0;
    runStartedAt.current = Date.now();
    setLiveElapsedMs(0);
    setFailureDialog(null);
    setActiveDraftId(draft.id);
    selectDraft(draft.id);
    updateDraft(draft.id, { running: true, error: null });
    store.beginRun();
    let succeeded = false;
    let promoted = false;
    let nextIndex = 0;
    try {
      const result = await startReshootPipeline({
        sourceProjectId: draft.sourceProjectId,
        reshootPath: draft.inputPath,
        inputType: draft.inputType,
        projectsRoot: store.projectsRoot,
        workspaceTaskId: draft.id,
        quality: confirmedDraft.quality,
        plannerEnabled: true,
        generationPolicy: draftGenerationPolicy(confirmedDraft),
        reshootOptions: {
          condition: reshootAnswers![`${draft.id}:reshootCondition`] as import('../types/pipeline').ReshootCondition,
          cameraRelation: confirmedDraft.reshootSource!.projection === 'equirectangular' ? undefined : reshootAnswers![`${draft.id}:reshootCamera`] as import('../types/pipeline').ReshootCameraRelation,
          allowFallback: confirmedDraft.autoRetryEnabled,
          sourceIdentity: confirmedDraft.reshootSource!.sourceIdentity!,
          inputIdentity: confirmedDraft.reshootPlan!.sourceIdentity!,
          projection: confirmedDraft.reshootSource!.projection ?? 'perspective',
          imageMatchingStrategy: imageMatchingStrategy(confirmedDraft,reshootAnswers!),
        },
        gpuSelection,
      }, ...controlArgs);
      store.setResult(result);
      store.setPhase("completed");
      succeeded = true;
      const promotion = promoteCompletedDraft(draft, result);
      promoted = true;
      nextIndex = promotion.nextIndex;
      await refreshCompletedProject(promotion.project);
    } catch (error) {
      if (handleGeometryAdmission(error, confirmedDraft, gpuSelection)) return;
      if (isTaskWaiting(error) || isTaskAdmissionConflict(error)) {
        if (!isTaskWaiting(error)) store.setError(messageOf(error));
        await refreshStoppedCommand();
        return;
      }
      const admission = inputAdmissionReason(error);
      if (admission) {
        rejectDraftInput(draft.id, admission);
        store.setPhase('idle');
        return;
      }
      const message = messageOf(error);
      updateDraft(draft.id, { error: message, errorContext: pipelineCommandError(error) ?? undefined });
      const latestStage = useAppStore.getState().latestEvent?.stage;
      const cancelled = pipelineWasCancelled(error, latestStage);
      store.setPhase(cancelled ? "cancelled" : "failed");
      if (!cancelled) {
        setFailureDialog(inferFailureDialog(error));
      }
    } finally {
      if (!succeeded) {
        try {
          const overview = await refreshProjects();
          const project = overview.projects.find((item) => item.workspaceTaskId === draft.id);
          nextIndex = Math.max(0, taskWorkspaceRef.current.drafts.findIndex((item) => item.id === draft.id));
          if (project) {
            promoted = true;
            mutateTaskWorkspace((workspace) => ({ ...workspace, drafts: workspace.drafts.filter((item) => item.id !== draft.id), selected: { kind: "project", id: project.id } }));
          }
          else updateDraft(draft.id, { running: false });
        } catch { updateDraft(draft.id, { running: false }); }
      }
      setActiveDraftId(null);
      releaseRunGate();
    }
    if (!succeeded || !promoted) {
      if (autoRunNextRef.current) setAutoQueueEnabled(false);
      return;
    }
    await continueAutoQueue(nextIndex);
  };

  async function continueAutoQueue(nextIndex: number): Promise<void> {
    if (queueCompletionRef.current) await queueCompletionRef.current;
    if (autoRunNextRef.current && desktop.enabled) await desktop.refresh();
    while (autoRunNextRef.current) {
      if (queueCompletionRef.current) { await queueCompletionRef.current; if (!autoRunNextRef.current) return; }
      if (!desktop.canStart(controlRevision)) { setAutoQueueEnabled(false); return; }
      await checkQueueInputs(false);
      if (!autoRunNextRef.current) return;
      if (!desktop.canStart(controlRevision)) { setAutoQueueEnabled(false); return; }
      const revision = queueRevisionRef.current;
      let candidate = taskWorkspaceRef.current.drafts[nextIndex];
      if (!candidate || !candidate.inputPath || !store.projectsRoot) {
        setAutoQueueEnabled(false);
        return;
      }
      selectDraft(candidate.id);
      const pending = inputAnalysisPromises.current.get(candidate.id);
      if (pending) await pending;
      else if (candidate.needsValidation) {
        if (candidate.kind === "generation") await analyze(candidate.id, candidate.inputPath, candidate.quality, candidate.plannerEnabled);
        else if (candidate.sourceProjectId) await analyzeReshoot(candidate.id, candidate.sourceProjectId, candidate.inputPath, candidate.inputType);
      }
      if (!autoRunNextRef.current) return;
      if (!desktop.canStart(controlRevision)) { setAutoQueueEnabled(false); return; }
      if (revision !== queueRevisionRef.current) continue;
      candidate = taskWorkspaceRef.current.drafts[nextIndex];
      if (!candidate || !draftIsRunnable(candidate) || !draftReady(candidate) || !useAppStore.getState().projectsRoot) {
        setAutoQueueEnabled(false);
        return;
      }
      if (candidate.kind === "generation") await generate(candidate.id);
      else await runReshoot(candidate.id);
      return;
    }
  }

  useEffect(() => {
    const draft = selectedDraft;
    if (!initialSnapshotReady || !overviewReady || !draft?.needsValidation || draft.running || submittedIdsRef.current.has(draft.id)) return;
    if (draft.kind === "generation") {
      if (draft.inputPath) void analyze(draft.id, draft.inputPath, draft.quality, draft.plannerEnabled);
      return;
    }
    if (!draft.sourceProjectId) return;
    if (draft.inputPath) void analyzeReshoot(draft.id, draft.sourceProjectId, draft.inputPath, draft.inputType);
    else {
      const revision = (inputAnalysisRevisions.current.get(draft.id) ?? 0) + 1;
      inputAnalysisRevisions.current.set(draft.id, revision);
      updateDraft(draft.id, { inputChecking: true, needsValidation: false });
      void inspectReshootSource(draft.sourceProjectId)
        .then((source) => {
          if (inputAnalysisRevisions.current.get(draft.id) !== revision) return;
          const current = taskWorkspaceRef.current.drafts.find(item => item.id === draft.id);
          updateDraft(draft.id, { reshootSource: source, ...(current?.plannerDefaultPending && !source.imported ? { plannerEnabled: source.plannerEnabled, plannerDefaultPending: false } : {}), error: source.eligible ? null : source.reason ?? t("reshoot.ineligible"), inputChecking: false });
        })
        .catch((error) => { if (inputAnalysisRevisions.current.get(draft.id) === revision) updateDraft(draft.id, { error: messageOf(error), inputChecking: false }); });
    }
  // Validate just the selected draft, once startup has identified submitted
  // tasks. Never re-open old historical sources simply because the app starts.
  // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selectedTask.kind, selectedTask.id, initialSnapshotReady, overviewReady]);

  const closeFailureDialog = useCallback(() => {
    if (failureDialogAction === null) setFailureDialog(null);
  }, [failureDialogAction, setFailureDialog]);

  const openFailureLogs = async () => {
    const projectId = failureDialog?.projectId;
    if (!projectId || failureDialogAction) return;
    setFailureDialogAction("logs");
    try {
      await withTimeout(revealProjectLogs(projectId), NATIVE_ACTION_TIMEOUT_MS, t("error.timeout"));
    } catch (error) {
      setProjectActionError({ projectId, message: t("error.openFolder", { detail: messageOf(error) }), occurredAt: Date.now() });
    } finally {
      setFailureDialogAction(null);
    }
  };

  const exitPreview = async () => {
    const active = activePreviewSession.current;
    if (!active || closingPreviewProjectId) return;
    setClosingPreviewProjectId(active.projectId);
    setViewMode("tasks");
    if (previewCloseWatchdog.current != null) window.clearTimeout(previewCloseWatchdog.current);
    previewCloseWatchdog.current = window.setTimeout(() => {
      previewCloseWatchdog.current = null;
      void finishPreviewClose(active.projectId, active.sessionId, true);
    }, PREVIEW_CLOSE_TIMEOUT_MS);
  };

  const previewRendererDisposed = useCallback((projectId: string, disposedSessionId: number) => {
    void finishPreviewClose(projectId, disposedSessionId);
  }, [finishPreviewClose]);

  useEffect(() => () => {
    const active = activePreviewSession.current;
    if (active) {
      void releasePreviewSession(active.projectId).catch(() => undefined);
    }
  }, [releasePreviewSession]);

  const selectedShowsLiveRun = (isRunning || store.events.length > 0) && (
    (selectedTask.kind === "draft" && selectedTask.id === activeDraftId && (!store.liveTask || store.liveTask.task_id === activeDraftId))
    || (selectedTask.kind === "project" && selectedTask.id === activeProjectId && (!store.liveTask || store.liveTask.project_id === activeProjectId))
  );
  const trainingRemainingSeconds = selectedShowsLiveRun
    ? liveTrainingRemainingSeconds(store.latestRuntime, isRunning, Date.now())
    : null;
  const activeStageProgress = store.latestEvent == null
    ? null
    : stagePercent(store.latestEvent);
  const detailErrorDismissible = !selectedProject || selectedProject.status === "completed";
  const detailErrorBanner = visibleDetailError
    ? <div className="inline-error detail-error" role="alert"><CircleAlert size={16} /><CompactError message={visibleDetailError.message} context={visibleDetailError.errorContext} />{detailErrorDismissible && <button type="button" onClick={closeVisibleDetailError}>{t("common.close")}</button>}</div>
    : null;
  const projectConfig: TaskConfigurationProps | undefined = selectedProject && projectDetail &&
    selectedProject.taskKind !== "steps" && !projectDetail.imported ? {
      inputs: projectDetail.inputs, generationPolicy: projectDetail.generationPolicy,
      geometryAssistanceEffective: projectDetail.geometryAssistanceEffective,
      automaticallyRetried: projectDetail.automaticallyRetried, active: selectedProject.status === "running",
      reshootRecipe: projectDetail.reshootRecipe, sourcePath: projectDetail.sourcePath ?? selectedProject.sourceName,
      projectsRoot: projectDetail.projectsRoot ?? parentPath(selectedProject.projectPath),
      inputType: projectDetail.inputType!, quality: selectedProject.quality!, plannerEnabled: projectDetail.plannerEnabled!,
      completed: selectedProject.status === "completed",
      inheritedFrom: selectedProject.status === "completed" ? null : projectDetail.sourceProjectId ? "reshoot" : "resume",
      acceleration: [...(projectDetail.activityEvents ?? [])].reverse().find(event => event.acceleration)?.acceleration ?? null,
      resolvedHardware: projectDetail.resolvedHardware, savedSelection: projectDetail.gpuSelection,
      hardwareSelector: resumeHardwareSelector, geometryCapability: resumeGeometryCapability,
      onGeometryRefresh: runBusy ? undefined : hardware.refresh, selectionAcceleration: resumeSelectionAcceleration,
      videoProjection: projectDetail.videoProjection, inputProjection: projectDetail.inputProjection,
      video: projectDetail.video, imageSequence: projectDetail.imageSequence, estimatedFrames: projectDetail.estimatedFrames,
      estimate: projectEstimate?.projectId === selectedProject.id ? projectEstimate.value : null,
    } : undefined;

  const rowActions = useRowActions({
    onSelect: selectProject,
    selectTask: id => mutateTaskWorkspace(workspace => ({ ...workspace, selected: { kind: 'task', id } })),
    onPreview: item => void previewProject(item),
    onReshoot: item => void openReshoot(item),
    onResume: (item, expectedRunId) => void resume(item, expectedRunId),
    onReveal: item => void showProject(item),
    onDelete: item => void removeProject(item),
    edit: (projectId, taskId, editing) => {
      if (editing && (inputModalOpen.current || updates.dialogRequested || editingUnavailable)) return;
      setEditingRecord(editing ? { projectId, taskId } : null);
    },
    save: aliases.save,
  });
  const sharedTitle = useCallback((task: import("../types/tasks").SharedTask) => {
    const own = aliases.get(task.project_id);
    if (own) return own;
    // A checkpoint is still the same task. Keep the input title while waiting
    // rather than switching to the timestamped output directory mid-run.
    if (!taskIsActive(task) && task.status !== "created" && task.status !== "waiting") {
      return taskProjectSummary(task, task.project_id ? catalog.get(task.project_id) : null)?.name ?? basename(task.input_path);
    }
    if (task.task_kind === "reshoot") {
      const source = aliases.get(task.source_project_id) ?? (task.source_project_id && catalog.get(task.source_project_id)?.name);
      return `${source ?? basename(task.input_path)} · ${t("project.reshoot")}`;
    }
    return basename(task.input_path);
  }, [aliases, catalog, t]);
  const displayProject = (project: ProjectSummary) => aliases.get(project.id) ?? project.name;
  const detailTitle = selectedPreview ? displayProject(selectedPreview) : selectedSharedTask ? sharedTitle(selectedSharedTask)
    : selectedProject ? aliases.get(selectedProject.id) ?? selectedProject.name
    : selectedDraft?.kind === "reshoot" ? draftTitle(selectedDraft) : t("task.create");

  const projectCountLabel = (count: number) => count === 1 ? t('history.singleProject') : t('history.projects', { count });
  const renderSharedNewRows = () => submittedNew.map(task => {
    const title = sharedTitle(task);
    return <NewTaskRow key={task.task_id} taskId={task.task_id} title={title} path={task.input_path}
      activity={latest.get(task.project_id ?? "")}
      status={taskIsActive(task) ? "running" : task.status} statusLabel={taskStatusLabel(locale, task.status, taskAwaitingAgent(task))}
      selected={(selectedTask.kind === "task" && selectedTask.id === task.task_id) || (selectedTask.kind === "project" && selectedTask.id === task.project_id)}
      canReorder={false} task={task} error={task.error?.message} errorContext={taskFailureContext(task.error)}
      onSelect={() => mutateTaskWorkspace(workspace => ({ ...workspace, selected: { kind: "task", id: task.task_id } }))} />;
  });

  const row = (id: string | null, project: ProjectSummary | null, task?: import('../types/tasks').SharedTask) =>
    <LibraryRow key={task ? 'task:' + task.task_id : 'project:' + id} actions={rowActions}
      project={project} task={task} activity={latest.get(id ?? '')} alias={aliases.get(id)}
      customTraining={customProject(project) || !!(id && flexibleProjects.has(id)) || task?.custom_training}
      editing={!!id && editingRecord?.projectId === id && editingRecord.taskId === task?.task_id}
      canRename={!!id && desktop.writable && !activeProjectIds.has(id)} readOnly={!desktop.writable}
      selected={(selectedTask.kind === 'task' && selectedTask.id === task?.task_id) || (selectedTask.kind === 'project' && selectedTask.id === id)}
      busy={runBusy} previewing={!!id && openingPreviewProjectId === id}
      previewDisabled={openingPreviewProjectId !== null || (!!id && closingPreviewProjectId === id)}
      deleting={!!id && deletingProjectId === id} revealing={!!id && revealingProjectId === id} />;
  const renderSharedRow = (task: import('../types/tasks').SharedTask) =>
    row(task.project_id ?? null, task.project_id ? catalog.get(task.project_id) ?? null : null, task);
  const renderProjectRow = (project: ProjectSummary) => row(project.id, project);

  const running = useMemo(() => activeExecution(desktop.snapshot, sharedTasks, sharedTitle), [desktop.snapshot, sharedTasks, sharedTitle]);
  const active = running?.operationId && running.projectId
    ? { ...running, summary: aliases.get(running.projectId) ?? catalog.get(running.projectId)?.name ?? running.summary }
    : running;
  // The takeover prompt needs the project name; the timeline needs the original
  // operation summary (for example "SPZ" while an export is pending).
  const records = useMemo(() => executionRecords(desktop.snapshot, sharedTasks, sharedTitle, running),
    [desktop.snapshot, sharedTasks, sharedTitle, running]);
  const latest = useMemo(() => latestProjectOperations(records), [records]);
  const flexibleProjects = useMemo(() => new Set(records.filter(item => item.projectId && (item.manualGeneration
    || (item.kind === 'training' && (item.engine || item.agentCreated || item.trainingSteps != null)))).map(item => item.projectId)), [records]);
  const customProject = (project?: ProjectSummary | null) => !!project &&
    (flexibleProjects.has(project.id) || !!project.adoptedArtifactId);
  const projectGroup = useCallback((project: ProjectSummary): TaskGroupKey => {
    if (project.status === "completed" && (!project.adoptedArtifactId || project.finalPly)) return "completed";
    if (project.id === liveOperation?.projectId || project.id === engineRun.run?.projectId || project.status === "running") return "new";
    // A standalone extraction can finish without publishing a Gaussian model.
    const step = latest.get(project.id);
    if (project.taskKind === "steps" && project.status === "interrupted" && !project.adoptedArtifactId &&
      step?.operationId && step.kind === "extract" && step.status === "completed") {
      return "completed";
    }
    return "unfinished";
  }, [latest, liveOperation?.projectId, engineRun.run?.projectId]);
  const { new: runningProjects, completed, unfinished } = useMemo(() => groupTaskRows(catalogProjects, projectGroup), [catalogProjects, projectGroup]);
  const completedRows = useMemo(() => [
    ...submittedCompleted.map(task => ({ kind: "task" as const, id: task.task_id, time: timestampOf((task.project_id ? catalog.get(task.project_id)?.completedAt : null) ?? task.result?.completedAt ?? task.updated_at), task })),
    ...completed.map(project => ({ kind: "project" as const, id: project.id, project,
      time: timestampOf(project.completedAt ?? (project.taskKind === "steps" ? latest.get(project.id)?.endedAt : null) ?? project.createdAt) })),
  ].sort((left, right) => right.time - left.time || right.id.localeCompare(left.id)), [completed, submittedCompleted, catalog, latest]);
  const newTaskCount = submittedNew.length + runningProjects.length + visibleDrafts.length;
  const unfinishedCount = submittedUnfinished.length + unfinished.length;
  const historyReady = verifiedOverview && initialSnapshotReady
    && (!desktop.enabled || Boolean(desktop.snapshot && desktop.snapshot.ready !== false && !desktop.syncFailed));
  const selectableGpus = hardware.probe?.running
    ? hardware.probe.progress.partial?.devices : hardware.hardware?.inventory.devices;
  useHistoryMilestones(projectsPaneRef, !!(provisional.size || catalog.size || submittedTasks.length), historyReady,
    !!selectableGpus?.length, hardware.probe?.running === false);
  const pendingEngineProject = selectedTask.kind === 'project' && selectedTask.id === engineRun.run?.projectId && !selectedProject;
  const selectedId = selectedSharedTask?.project_id ?? selectedProject?.id ?? (pendingEngineProject ? selectedTask.id : null);
  const selectedResult = selectedSharedTask
    ? taskProjectSummary(selectedSharedTask, selectedId ? catalog.get(selectedId) : null) : selectedProject;
  const retrainingValid = retraining && selectedId === retraining.projectId && retraining.revision === controlRevision
    && desktop.writable && !runBusy && (selectedResult?.adoptedArtifactId ?? null) === retraining.source.expectedArtifactId;
  useEffect(() => {
    if (retraining && !retrainingValid) setRetraining(undefined);
  }, [retraining, retrainingValid]);
  const stepProject = selectedProject?.taskKind === "steps";
  const refreshHistory = () => {
    desktop.clearFailure();
    // Retrying an auxiliary probe cannot clear a failed core engine check.
    if ((!engineCheckComplete || missingEngines.length) && !runBusy) {
      const core = ++engineRequestRevision.current;
      const ticket = ++accelerationRequestRevision.current;
      void hardware.initialize().then(engines => {
        if (core !== engineRequestRevision.current) return;
        store.setEngines(engines);
        setEngineCheckComplete(true);
        if (ticket === accelerationRequestRevision.current) {
          store.setColmapAcceleration(engines.find(engine => engine.kind === 'colmap')?.acceleration ?? null);
        }
      }).catch(error => {
        if (core === engineRequestRevision.current) store.setError(messageOf(error));
      });
    }
    void desktop.refresh();
    void refreshTasks();
    void refreshProjects().catch(error => store.setError(messageOf(error)));
  };
  const selectedRecords = useMemo(() => projectExecutions(records, selectedId, selectedSharedTask?.task_id),
    [records, selectedId, selectedSharedTask?.task_id]);
  const selectedOperation = active?.operationId && active.projectId === selectedId ? active : null;
  const liveGeneration = selectedOperation?.manualGeneration;
  const detailStatus = liveGeneration || selectedShowsLiveRun ? 'running'
    : stepProject && selectedProject.status !== 'completed' ? latest.get(selectedProject.id)?.status ?? selectedProject.status
    : selectedSharedTask?.status ?? selectedProject?.status ?? 'idle';
  const detailLabel = liveGeneration ? t('task.running')
    : stepProject && selectedProject.status !== 'completed' ? labels.stepStatus(latest.get(selectedProject.id))
    : selectedSharedTask ? taskStatusLabel(locale, selectedSharedTask.status, taskAwaitingAgent(selectedSharedTask))
    : selectedProject ? t(statusKey[selectedProject.status]) : selectedShowsLiveRun ? t('task.running') : t('task.idle');
  const selectedCustomQuality = customProject(selectedResult) || !!selectedSharedTask?.custom_training;
  const trainingRows = selectedRecords.filter(item => item.kind === 'training');
  const trainingHardware = trainingRows.find(item => item.resolvedHardware && item.status === 'completed')?.resolvedHardware;
  const retrained = trainingRows.some(item => item.manualGeneration || item.retraining) && (!stepProject || trainingRows.length > 1);
  const engineSummary = (['sfm', 'training'] as const).flatMap(kind => {
    const record = selectedRecords.find(item => item.kind === kind);
    const id = record?.engine || record?.summary;
    return id && Object.hasOwn(engineNames, id) ? [engineNames[id as keyof typeof engineNames]] : [];
  }).join(' → ');
  const currentProjectError = projectActionError?.projectId === selectedId
    && (!projectActionError?.runId || projectActionError.runId === selectedSharedTask?.run_id) ? projectActionError : null;
  const history: ProjectHistoryProps = {
    engineSummary,
    projectId: selectedId, records: selectedRecords, customTraining: selectedCustomQuality, retrained,
    onPreview: selectedResult?.finalPly && !openingPreviewProjectId && closingPreviewProjectId !== selectedId
      ? version => void previewProject(selectedResult, version) : undefined,
    onLocateModel: selectedResult?.finalPly && !savedDetail?.imported && !revealingProjectId
      ? () => void showProject(selectedResult, 'model') : undefined,
    onCheckOutput: selectedResult && !savedDetail?.imported && !revealingProjectId
      ? () => void showProject(selectedResult, 'output') : undefined,
    onRetrain: selectedId && selectedResult?.finalPly && !savedDetail?.sourceProjectId
      && savedDetail && !savedDetail.imported && controlRevision != null && desktop.writable
      ? (source, item, parameters) => setRetraining({
        source, projectId: selectedId, revision: controlRevision, name: detailTitle, input: savedDetail.sourcePath,
        quality: item.trainingQuality ?? selectedResult.quality ?? selectedSharedTask?.quality ?? 'balanced',
        registeredImages: item.registeredImages ?? (!source.origin ? savedDetail.registeredImages : null),
        parameters: item.engineParameters ?? (parameters?.max_resolution
          ? { requestedMaxResolution: parameters.max_resolution } : undefined),
        trainingSteps: item.trainingSteps ?? parameters?.training_steps,
        trainer: (item.engine ?? item.summary) === 'instantgs' ? 'instantgs' : 'brush',
        gpu: item.resolvedHardware?.selection ?? savedDetail.resolvedHardware?.selection ?? savedDetail.gpuSelection,
      }) : undefined,
    active,
    currentRun: selectedSharedTask?.run_id, revision: controlRevision,
    onCancel: active?.operationId && active.projectId === selectedId && !desktop.syncFailed && !desktop.pending && !desktop.snapshot?.settling
      ? () => void stopDesktopExecution() : undefined,
    canDecide: !runBusy && controlRevision != null, onRefresh: refreshHistory,
    hasModel: !!selectedResult?.finalPly,
    onContinue: selectedId && savedDetail && savedDetail.project.id === selectedId && !savedDetail.imported
      && controlRevision != null && desktop.writable && !continuationInputIssue(savedDetail)
      ? (source, item, sfm, training) => {
        if (source.origin?.projectId !== selectedId || source.origin.fromArtifact !== item.artifactId) return;
        setRetraining({
          source, projectId: selectedId, revision: controlRevision, input: savedDetail.sourcePath,
          name: detailTitle, quality: training?.trainingQuality ?? 'balanced',
          frameCount: item.frameCount, registeredImages: item.registeredImages,
          photos: savedDetail.inputType === 'images' || (!savedDetail.inputType && !/\.(mp4|mov)$/i.test(savedDetail.sourcePath)),
          parameters: training?.engineParameters, trainingSteps: training?.trainingSteps,
          trainer: (training?.engine ?? training?.summary) === 'instantgs' ? 'instantgs' : 'brush',
          previousSfm: sfm,
          gpu: training?.resolvedHardware?.selection ?? sfm?.resolvedHardware?.selection
            ?? item.resolvedHardware?.selection ?? savedDetail.resolvedHardware?.selection ?? savedDetail.gpuSelection,
        });
      } : undefined,
  };
  const closeDialog = desktop.closeRequested && <DesktopExitDialog control={desktop} active={active} />;
  const chrome = currentWindowChrome();
  if (viewMode === "preview") {
    const preview = activePreviewSession.current;
    return <main className="app-shell preview-mode">
      {closeDialog}
      <Suspense fallback={<section className="preview-pane active preview-workspace">
        {chrome !== "browser" && <header className={`preview-loading-header${windowChromeClass(chrome)}`} data-tauri-drag-region=""><div className="titlebar-drag-space" data-tauri-drag-region="" /><WindowControls chrome={chrome} /></header>}
        <div className="preview-empty"><LoaderCircle className="spin" size={24} /><strong>{t("preview.preparingModule")}</strong></div>
      </section>}>
        <GaussianViewer previewSessionId={previewSessionId} displayName={aliases.get(preview?.projectId) ?? preview?.name}
          onExit={exitPreview} onDisposed={previewRendererDisposed} pipelineRunning={isRunning || desktopBusy}
          readOnly={!desktop.editable} controlRevision={controlRevision} />
      </Suspense>
    </main>;
  }

  return <main className={isResizing ? "app-shell resizing" : "app-shell"}>
    {closeDialog}
    <div className="interface-frame" style={{ "--ui-scale": uiScale / 100, "--ui-size": `${10000 / uiScale}%` } as CSSProperties}>
    <header className={`topbar${windowChromeClass(chrome)}`} data-tauri-drag-region="">
      <div className="brand-lockup" data-tauri-drag-region="deep"><span className="brand-name">OOO<span>Splat</span></span><span className="version-tag">{packageMetadata.version}</span></div>
      <div className="titlebar-drag-space" data-tauri-drag-region="" aria-hidden="true" />
      <div className="topbar-actions" data-tauri-drag-region="false">
        {updates.release && <button className="settings-action update-notice-action" type="button" aria-label={t("update.found")} onClick={updates.open}>
          <BellDot size={16} aria-hidden="true" /><span className="visually-hidden">{t("update.found")}</span>
        </button>}
        <DesktopControlToggle control={desktop} active={active} settingsOpen={settingsOpen}
          onAgentSetup={agentOnboarding => setSettingsStart({ initialSection: "mcp", agentOnboarding })} />
        <button className="settings-action language-action" type="button" title={t("language.switchTo")} aria-label={t("language.switchTo")} onClick={toggleLocale}>
          <Languages size={16} aria-hidden="true" /><span className="visually-hidden">{t("language.target")}</span>
        </button>
        <button className="settings-action" type="button" aria-label={t("top.settings")} onClick={() => setSettingsStart({ initialSection: "interface" })}>
          <Settings2 size={16} aria-hidden="true" /><span className="visually-hidden">{t("top.settings")}</span>
        </button>
        <EngineStatusPopover engines={store.engines} model={hardware.model} onManage={() => setSettingsStart({ initialSection: "components" })} />
      </div>
      <WindowControls chrome={chrome} />
    </header>

    <section className="workspace" ref={workspaceRef} data-history-ready={initialSnapshotReady && overviewReady} style={{ "--left-pane-width": `${leftPanePercent}%` } as CSSProperties}
      onPointerDownCapture={() => { startupSelectionPending.current = false; }}
      onClickCapture={() => { startupSelectionPending.current = false; }}
      onKeyDownCapture={() => { startupSelectionPending.current = false; }}>
      <section className="control-pane" ref={controlPaneRef} aria-label={t("task.console")}>
        <div className="pane-header">
          <h1>{detailTitle}</h1>
          {!selectedPreview && <ProjectState status={detailStatus} progress={selectedOperation?.progress} label={detailLabel} />}
        </div>
        {selectedPreview && <BrowsableDetail project={selectedPreview} pending={overviewReady} />}

        {selectedSharedTask && <SharedTaskDetail key={`${selectedSharedTask.task_id}:${selectedSharedTask.run_id}`} task={selectedSharedTask} history={history}
          externalError={currentProjectError?.message} externalErrorCode={currentProjectError?.code}
          project={store.projects.find(item => item.id === selectedSharedTask.project_id)} acceleration={resumeSelectionAcceleration}
          showRuntimePanel={uiPreferences.showRuntimePanel} canStart={!runBusy && generationReady && resumeChoice.ready}
          canContinue={!runBusy && resumeChoice.ready} controlRevision={controlRevision}
          canDecide={!runBusy} onCandidatesChanged={adopted => {
            if (adopted) setProjectActionError(previous => previous?.projectId === selectedId ? null : previous);
            void desktop.refresh();
            void refreshTasks();
            void refreshProjects().catch(error => store.setError(messageOf(error)));
          }}
          onStop={!desktop.enabled ? undefined : !desktop.syncFailed && active?.taskId === selectedSharedTask.task_id
            && !active.operationId && active.runId === selectedSharedTask.run_id ? stopDesktopExecution : null}
          gpuSelection={resumeChoice.selection} hardwareSelector={resumeHardwareSelector} geometryCapability={resumeGeometryCapability}
          onGeometryRefresh={runBusy ? undefined : hardware.refresh} projectDetail={sharedDetail}
          onBeforeStart={claimRunGate} onAfterStart={releaseRunGate} onBeforeContinue={() => { invalidateFailurePreparation(); setAutoQueueEnabled(false); queueIssueDraftIdRef.current = null; setQueueInputNotice(null); }} onResume={resume} />}

        {selectedDraft?.kind === "generation" && <><div className="form-section">
          <div className="field-label-row input-label-row"><label className="field-label">{t("input.label")}</label><CaptureAdviceHelp /></div>
          {materialPicker(selectedDraft)}
        </div>

        <div className="form-section">
          <label className="field-label">{t("project.root")}</label>
          <button className="path-picker compact" type="button" disabled={selectedDraft.running || !desktop.writable} onClick={() => void chooseRoot()}>
            <FolderOpen size={18} /><span><strong>{store.projectsRoot ? basename(store.projectsRoot) : t("project.readingRoot")}</strong><small>{store.projectsRoot ? displayPath(store.projectsRoot) : "Documents / SplatStudio / Projects"}</small></span><ChevronRight size={16} />
          </button>
          <p className="field-note">{t("project.rootHint")}</p>
        </div>

        <div className="form-section">
          <div className="field-label-row engine-label-row">
            <label className="field-label">{t("quality.label")}</label>
            <span className="quality-header-actions">
              {selectedHasVideoInput && <button className="more-settings-button" type="button" aria-expanded={advancedSamplingOpen} onClick={() => setAdvancedSamplingOpen(open => !open)}>{t(advancedSamplingOpen ? 'sampling.less' : 'sampling.more')}</button>}
            </span>
          </div>
          <div className="quality-settings">
            {selectedHasVideoInput&&advancedSamplingOpen&&fpsPicker(selectedDraft)}
            <div className="quality-list" role="radiogroup" aria-label={t("quality.label")}>
              {qualities.map(quality => {
                const checked = !selectedCustom && selectedDraft.quality === quality.value;
                return <button key={quality.value} type="button" role="radio" disabled={selectedDraft.running || !desktop.writable}
                  aria-checked={checked} className={checked ? "quality-option selected" : "quality-option"} onClick={() => void chooseQuality(quality.value)}>
                  <span className="radio-mark"><span /></span><span><strong>{t(quality.label)}</strong><small>{t(quality.description)}</small></span>
                </button>;
              })}
              <button type="button" role="radio" disabled={selectedDraft.running || !desktop.writable} aria-checked={selectedCustom}
                className={selectedCustom ? "quality-option selected" : "quality-option"}
                onClick={() => !selectedCustom && changeEngines(customRecipe(selectedDraft))}>
                <span className="radio-mark"><span /></span><span><strong>{t("quality.custom")}</strong><small>{t("quality.customHint")}</small></span>
              </button>
            </div>
            {selectedCustom ? <>
              <EngineSettingsPanel settings={selectedEngines} quality={selectedDraft.quality} onChange={changeEngines}
                issue={engineInputIssue(selectedDraft)} onResetMatching={acceptEngineMatching}
                frameCount={materialFrameCount(selectedDraft)} onPreset={() => void chooseQuality('balanced')}
                components={components} device={selectedGenerationDevice}
                disabled={selectedDraft.running || !desktop.writable} onManage={manageEngines} />
              {selectedDraft.geometryAssistanceEnabled && assistanceSwitch}
              {!requiredCoreReady(selectedEngines, store.engines, selectedHasVideoInput) &&
                <p role="status" className="execution-error">{t('parts.packageMissing')}</p>}
            </> : <>
            <button className="planner-switch" type="button" role="switch" aria-checked={selectedDraft.autoRetryEnabled} disabled={selectedDraft.running} onClick={() => void changePlannerEnabled()}>
              <span><strong>{t("retry.label")}</strong><small>{t("retry.hint")}</small></span>
              <i aria-hidden="true"><span /></i>
            </button>
            {assistanceSwitch}
            </>}
          </div>
        </div>

        {selectedCustom ? <GenerationHardwareSection>
          <GenerationGpuSelector hardware={hardware.hardware} selection={hardware.selection} onSelect={chooseDraftDevice}
            probe={hardware.probe}
            onRefresh={hardware.refresh} disabled={runGateBusy || selectedDraft.running || !desktop.writable} />
        </GenerationHardwareSection> : generationHardwarePanel}

        {!selectedDraft.running && !runBusy && !!selectedDraft.inputPath && !selectedDraft.inputChecking
          && !selectedDraft.needsValidation && engineCheckComplete && overviewReady && desktop.writable &&
          !selectedGenerationDevice && !engineInputIssue(selectedDraft) && <GenerationBlockNotice
            settings={selectedCustom ? selectedEngines : undefined} components={components} device={selectedGenerationDevice}
            issue={engineInputIssue(selectedDraft)} disabled={runGateBusy || queueChecking || !!preflight}
            onPreset={() => void chooseQuality(engineInputIssue(selectedDraft) === 'mask' ? 'balanced' : selectedDraft.quality)}
            onManage={manageEngines} onRefresh={hardware.refresh} />}
        <button className="primary-action" type="button" disabled={!draftReady(selectedDraft) || runBusy || queueChecking || !!preflight || !selectedGenerationDevice || assistanceBlocked || selectedDraft.inputChecking || selectedDraft.needsValidation || !draftProjectionReady(selectedDraft) || !selectedDraft.inputPath || !selectedDraft.plan || !store.projectsRoot} onClick={() => void generate()}><Play size={16} fill="currentColor" />{t("generate.start")}</button>
        {detailErrorBanner}
        </>}

        {selectedDraft?.kind === "reshoot" && <section className="reshoot-task-page">
          <p className="reshoot-task-intro">{t(selectedDraft.inputs?'reshoot.multiCameraHint':selectedDraft.reshootSource?.projection === 'equirectangular' ? 'reshoot.panoramaHint' : 'reshoot.multiCameraHint')}</p>

          <div className="form-section">
            <div className="field-label-row input-label-row"><label className="field-label">{t("input.label")}</label><CaptureAdviceHelp /></div>
            {materialPicker(selectedDraft)}
          </div>

          <div className="form-section">
            <label className="field-label">{t("project.root")}</label>
            <button className="path-picker compact" type="button" disabled={selectedDraft.running || !desktop.writable} onClick={() => void chooseRoot()}>
              <FolderOpen size={18} /><span><strong>{store.projectsRoot ? basename(store.projectsRoot) : t("project.readingRoot")}</strong><small>{store.projectsRoot ? displayPath(store.projectsRoot) : "Documents / SplatStudio / Projects"}</small></span><ChevronRight size={16} />
            </button>
            <p className="field-note">{t("project.rootHint")}</p>
          </div>

          <div className="form-section">
            <div className="field-label-row"><label className="field-label">{t("quality.label")}</label>{selectedHasVideoInput&&<button className="more-settings-button" type="button" aria-expanded={advancedSamplingOpen} onClick={()=>setAdvancedSamplingOpen(open=>!open)}>{t(advancedSamplingOpen?'sampling.less':'sampling.more')}</button>}</div>
            <div className="quality-settings">
              {selectedHasVideoInput&&advancedSamplingOpen&&fpsPicker(selectedDraft)}
              <div className="quality-list" role="radiogroup" aria-label={t("quality.label")}>
                {qualities.map((quality) => <button key={quality.value} type="button" role="radio" disabled={selectedDraft.running} aria-checked={selectedDraft.quality === quality.value} className={selectedDraft.quality === quality.value ? "quality-option selected" : "quality-option"} onClick={() => void chooseQuality(quality.value)}>
                  <span className="radio-mark"><span /></span><span><strong>{t(quality.label)}</strong><small>{t(quality.description)}</small></span>
                </button>)}
              </div>
              <button className="planner-switch" type="button" role="switch" aria-checked={selectedDraft.autoRetryEnabled} disabled={selectedDraft.running} onClick={() => void changePlannerEnabled()}>
                <span><strong>{t("retry.label")}</strong><small>{t("retry.hint")}</small></span>
                <i aria-hidden="true"><span /></i>
              </button>
              {assistanceSwitch}
            </div>
          </div>

          {generationHardwarePanel}

          {!selectedDraft.inputs && selectedDraft.reshootPlan && !selectedDraft.reshootPlan.compatible && <div className="reshoot-plan incompatible"><strong>{selectedDraft.inputPath ? basename(selectedDraft.inputPath) : ""}</strong><span>{selectedDraft.reshootPlan.preparedWidth} × {selectedDraft.reshootPlan.preparedHeight}</span><span>{selectedDraft.reshootPlan.incompatibilityReason}</span></div>}
          <button className="primary-action" type="button" disabled={!generationReady || runBusy || reshootBusy || !!preflight || !selectedGenerationDevice || assistanceBlocked || selectedDraft.inputChecking || !draftProjectionReady(selectedDraft) || !selectedDraft.reshootPlan?.compatible || !store.projectsRoot} onClick={() => void runReshoot()}><Play size={16} fill="currentColor" />{t("generate.start")}</button>
          {detailErrorBanner}
        </section>}

        {pendingEngineProject && <StandaloneProgress history={history} />}
        {selectedProject && !selectedSharedTask && <section key={selectedProject.id} className="project-detail-page">
          {stepProject ? <>
            {selectedProject.finalPly
              ? <ProjectResultStats project={selectedProject} detail={projectDetail} customTraining={selectedCustomQuality} />
              : history.records[0]?.kind === "extract" && history.records[0].status === "completed" &&
                <FrameStats item={history.records[0]} />}
            {projectDetail?.project.id === selectedProject.id && projectDetail.sourcePath &&
              <TaskConfiguration sourcePath={projectDetail.sourcePath}
                projectsRoot={projectDetail.projectsRoot ?? parentPath(selectedProject.projectPath)}
                inputType={projectDetail.inputType ?? (history.records.some(item => item.kind === 'extract') ? 'video' : 'images')}
                quality={selectedProject.quality ?? 'balanced'} customTraining retrained={retrained}
                engineSummary={engineSummary} plannerEnabled={false} active={!!liveGeneration}
                completed={!!selectedProject.finalPly} acceleration={null}
                resolvedHardware={trainingHardware ?? projectDetail.resolvedHardware} savedSelection={projectDetail.gpuSelection} />}
            {detailErrorBanner}
            {((selectedProject.adoptedArtifactId && !selectedProject.finalPly) || currentProjectError?.code === 'MODEL_UNAVAILABLE')
              && history.onCheckOutput && <button type="button" className="recovery-action" onClick={history.onCheckOutput}>{t('history.checkOutput')}</button>}
            <StandaloneProgress history={history} />
          </> : projectDetailLoading && !projectDetail ? <div className="task-detail-loading"><LoaderCircle className="spin" size={20} />{t("workspace.loadingTask")}</div> : <>
            {selectedProject.status === "completed" && <ProjectResultStats project={selectedProject} detail={projectDetail} customTraining={selectedCustomQuality} />}
            {projectDetail?.imported && <ImportedProjectDetails detail={projectDetail}
              onRevealSource={() => void revealImportedSource(selectedProject.id).catch(error => setProjectActionError({ projectId: selectedProject.id, message: messageOf(error), occurredAt: Date.now() }))}
              onRelink={runBusy ? undefined : () => void relinkImportedSource(selectedProject.id)} />}
            {projectConfig && <TaskConfiguration {...projectConfig} agentInvolved={agentParticipated(history.records)}
              retrained={retrained} engineSummary={engineSummary} customTraining={selectedCustomQuality} />}
            {detailErrorBanner}
            {selectedProject.status === "completed"
              ? !selectedProject.adoptedArtifactId && <GenerationNotices project={selectedProject} inputs={projectDetail?.inputs} />
              : projectConfig && !selectedShowsLiveRun && <div className="unfinished-task-detail">
                <InputAdoptionWarning inputs={projectDetail?.inputs} />
                <button className="primary-action" type="button" disabled={runBusy || !resumeChoice.ready || selectedProject.status === "running"} onClick={() => void resume(selectedProject)}><Play size={16} fill="currentColor" />{t("project.continue")}</button>
              </div>}
            {!selectedShowsLiveRun && (projectConfig && projectDetail
              ? <HistoricalTaskProgress project={selectedProject} detail={projectDetail} config={projectConfig} history={history} />
              : history.records.length > 0 && <StandaloneProgress history={history} />)}
          </>}
        </section>}

        {!selectedSharedTask && !stepProject && selectedShowsLiveRun && <TaskProgress importedReconstruction={store.liveTask?.imported_reconstruction||selectedDraft?.inputs?.mode==='colmap'||projectDetail?.inputs?.importedReconstruction} progressKey={store.liveTask ? `${store.liveTask.task_id}:${store.liveTask.run_id ?? 'pending'}` : progressEvent?.runId ? `${progressEvent.taskId}:${progressEvent.runId}` : `local:${runStartedAt.current}`} events={liveActivity.events} history={history} video={selectedDraft?.inputType === 'video' || projectDetail?.inputType === 'video'} substage={progressEvent?.substage} progressUnit={progressEvent?.unit} status={store.phase} stage={progressEvent?.stage ?? null} progress={store.progress} stageProgress={activeStageProgress} message={currentMessage} elapsedMs={liveElapsedMs} remainingSeconds={trainingRemainingSeconds} runtime={store.latestRuntime} showRuntimePanel={uiPreferences.showRuntimePanel} logs={liveActivity.logs} rawLogs={liveActivity.rawLogs} logsUnavailable={liveActivity.unavailable} logsTruncated={liveActivity.journalPersisted && liveActivity.truncated} cancelling={isCancellationRequested} onCancel={() => void requestCancellation()} logRef={liveLogRef} onLogScroll={updateLiveLogFollow} />}


      </section>

      <div
        className="pane-resizer"
        role="separator"
        tabIndex={0}
        aria-label={t("layout.resize")}
        aria-orientation="vertical"
        aria-valuemin={32}
        aria-valuemax={68}
        aria-valuenow={Math.round(leftPanePercent)}
        onPointerDown={(event) => {
          if (event.button !== 0) return;
          event.currentTarget.setPointerCapture(event.pointerId);
          setIsResizing(true);
        }}
        onPointerMove={resizePanes}
        onPointerUp={stopResizing}
        onPointerCancel={stopResizing}
        onDoubleClick={() => setLeftPanePercent(44)}
        onKeyDown={(event) => {
          if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
            event.preventDefault();
            setLeftPanePercent((current) => Math.min(68, Math.max(32, current + (event.key === "ArrowLeft" ? -2 : 2))));
          }
          if (event.key === "Home") setLeftPanePercent(44);
        }}
      ><span /></div>

      <section className="projects-pane" ref={projectsPaneRef} aria-label={t("history.aria")}>
        <DesktopControlIssue control={desktop} />
        <div className="pane-header">
          <h2>{t("history.title")}</h2>
          <button className="refresh-action" type="button" onClick={refreshHistory}><RotateCcw size={14} aria-hidden="true" />{t("history.refresh")}</button>
        </div>
        <div className="archive-summary task-summary">
          <span><b>{newTaskCount}</b><small>{t("workspace.newTasks")}</small></span>
          <span><b>{overviewReady ? completedRows.length : '—'}</b><small>{t("history.completed")}</small></span>
          <span><b>{overviewReady ? unfinishedCount : '—'}</b><small>{t("history.unfinished")}</small></span>
        </div>
        <div className="project-group new-task-group">
          <div className="group-heading">
            <button className="group-toggle" type="button" aria-expanded={expandedGroups.new} aria-controls="new-task-group-content" aria-label={t(expandedGroups.new ? "workspace.collapseGroup" : "workspace.expandGroup", { group: t("workspace.newTasks") })} onClick={() => toggleTaskGroup("new")}><ChevronDown size={14} aria-hidden="true" /><span>{t("workspace.newTasks")}</span></button>
            <button className="group-add-action" type="button" onClick={addGenerationDraft}><Plus size={13} aria-hidden="true" />{t("workspace.addTask")}</button>
            <button className="queue-toggle" type="button" role="switch" aria-checked={autoRunNext} disabled={!desktop.writable || queueChecking || !!preflight} onClick={() => autoRunNext ? setAutoQueueEnabled(false) : void checkQueueInputs(true)}><i aria-hidden="true"><span /></i><span>{t("workspace.autoRunNext")}</span></button>
            <small className="group-count">{projectCountLabel(newTaskCount)}</small>
          </div>
          {queueInputNotice && <p className="queue-input-notice" role="status">{queueInputNotice}</p>}
          {taskSyncError && <p role="status">{taskSyncError}</p>}
          <div id="new-task-group-content" className="project-group-content" hidden={!expandedGroups.new}>
            {renderSharedNewRows()}
            {runningProjects.map(renderProjectRow)}
            {visibleDrafts.map((draft, index) => <DraftRow key={draft.id} draft={draft} title={draftTitle(draft)} status={displayStatusForDraft(draft, queuedDrafts)} insertion={draftDrag?.insertionIndex === drafts.findIndex(item => item.id === draft.id) ? "before" : draftDrag?.insertionIndex === drafts.findIndex(item => item.id === draft.id) + 1 && index === visibleDrafts.length - 1 ? "after" : null} dragging={draftDrag?.id === draft.id} selected={selectedTask.kind === "draft" && selectedTask.id === draft.id} onSelect={() => {
              if (suppressDraftSelectionRef.current !== draft.id) selectDraft(draft.id);
            }} onDelete={() => removeDraft(draft.id)} onPointerDown={(event) => beginDraftDrag(event, draft.id)} onPointerMove={updateDraftDrag} onPointerEnd={endDraftDrag} onKeyboardMove={(offset) => moveDraftWithKeyboard(draft.id, offset)} />)}
          </div>
          <span className="visually-hidden" aria-live="polite">{reorderAnnouncement}</span>
        </div>
        <BrowsableProjects projects={[...provisional.values()]} selected={selectedPreview?.id} pending={overviewReady}
          onSelect={selectProject} name={displayProject} />
        <div className="project-group completed-task-group">
          <div className="group-heading"><button className="group-toggle" type="button" aria-expanded={expandedGroups.completed} aria-controls="completed-task-group-content" aria-label={t(expandedGroups.completed ? "workspace.collapseGroup" : "workspace.expandGroup", { group: t("history.completed") })} onClick={() => toggleTaskGroup("completed")}><ChevronDown size={14} aria-hidden="true" /><span>{t("history.completed")}</span></button><div className="completed-import-actions"><button className="group-add-action" type="button" disabled={runBusy} aria-haspopup="menu" aria-expanded={!runBusy && importMenuOpen} onClick={() => setImportMenuOpen(open => !open)}><Plus size={13} />{t("import.add")}</button>{!runBusy && importMenuOpen && <div className="completed-import-menu" role="menu"><button type="button" role="menuitem" onClick={() => void chooseGaussianImport("file")}><Upload size={14} />{t("import.file")}</button><button type="button" role="menuitem" onClick={() => void chooseGaussianImport("folder")}><FolderOpen size={14} />{t("import.folder")}</button></div>}</div><small className="group-count">{projectCountLabel(completedRows.length)}</small></div>
          <div id="completed-task-group-content" className="project-group-content" hidden={!expandedGroups.completed}
            data-long-list={completedRows.length >= 80 || undefined}>
            {completedRows.map(item => item.kind === "task" ? renderSharedRow(item.task) : renderProjectRow(item.project))}
          </div>
        </div>
        <div className="project-group unfinished">
          <div className="group-heading"><button className="group-toggle" type="button" aria-expanded={expandedGroups.unfinished} aria-controls="unfinished-task-group-content" aria-label={t(expandedGroups.unfinished ? "workspace.collapseGroup" : "workspace.expandGroup", { group: t("history.unfinished") })} onClick={() => toggleTaskGroup("unfinished")}><ChevronDown size={14} aria-hidden="true" /><span>{t("history.unfinished")}</span><small>{projectCountLabel(unfinishedCount)}</small></button></div>
          <div id="unfinished-task-group-content" className="project-group-content" hidden={!expandedGroups.unfinished}
            data-long-list={unfinishedCount >= 80 || undefined}>
            {submittedUnfinished.map(renderSharedRow)}
            {unfinished.map(renderProjectRow)}
          </div>
        </div>
      </section>
    </section>
    </div>

    <aside className={showZoomControls ? "zoom-dock open" : "zoom-dock"} aria-label={t("zoom.aria")}>
      {showZoomControls && <div className="zoom-controls">
        <button type="button" aria-label={t("zoom.out")} disabled={uiScale <= 80} onClick={() => changeScale(-10)}><Minus size={16} /></button>
        <button className="zoom-reset" type="button" title={t("zoom.resetTitle")} onClick={() => setUiScale(100)}>{t("zoom.reset")}</button>
        <button type="button" aria-label={t("zoom.in")} disabled={uiScale >= 140} onClick={() => changeScale(10)}><Plus size={16} /></button>
      </div>}
      <button className="zoom-trigger" type="button" aria-expanded={showZoomControls} onClick={() => setShowZoomControls((visible) => !visible)}>{uiScale}%</button>
    </aside>
    {showCancellationOverlay && isRunning && <div className="cancellation-backdrop" role="dialog" aria-modal="true" aria-labelledby="cancellation-title" aria-describedby="cancellation-description">
      <div className="cancellation-status" aria-live="assertive" aria-busy="true">
        <span className="cancellation-spinner" aria-hidden="true"><LoaderCircle className="spin" size={26} /></span>
        <div>
          <strong id="cancellation-title">{t("cancel.title")}</strong>
          <p id="cancellation-description">{t("cancel.description")}</p>
        </div>
      </div>
    </div>}
    {failurePresentation && !settingsOpen && !gaussianImportSelectionId && !showCancellationOverlay && !(telemetryPreferences && !telemetryPreferences.consentDecided) && (failureDialog
      ? <FailureGuidanceDialog failure={failureDialog} action={failureDialogAction} onClose={closeFailureDialog} onOpenLogs={() => void openFailureLogs()} />
      : <FailureGuidanceLoading />)}
    {telemetryPreferences && !telemetryPreferences.consentDecided && <TelemetryPreferences mode="consent" preferences={telemetryPreferences} busy={telemetryBusy} onChange={(enabled) => void changeTelemetryConsent(enabled)} />}
    {retraining && retrainingValid &&
      <RetrainDialog target={retraining} hardware={hardware.hardware} engines={store.engines}
        onRefresh={hardware.refresh} onManage={manageEngines} onClose={() => setRetraining(undefined)}
        onStart={request => {
          if (!claimRunGate()) return;
          setRetraining(undefined);
          setAutoQueueEnabled(false);
          queueIssueDraftIdRef.current = null;
          setQueueInputNotice(null);
          void runEngineProject(request);
        }} />}
    {settingsStart && <SettingsDialog {...settingsStart} agentRemovalLocked={!desktop.writable} engines={store.engines} model={hardware.model}
      componentDownload={updates.result ? updates.result.componentDownload ?? null : undefined}
      agentMode={desktop.syncFailed || !desktop.snapshot ? 'unknown' : !desktop.snapshot.agent ? 'manual'
        : desktop.snapshot.connected ? 'connected' : desktop.snapshot.offline ? 'offline' : 'waiting'}
      appearance={appearance} preferences={telemetryPreferences} telemetryBusy={telemetryBusy} showRuntimePanel={uiPreferences.showRuntimePanel} onTelemetryChange={(enabled) => void changeTelemetryConsent(enabled)} onRuntimePanelChange={changeRuntimePanelPreference} onClose={closeSettings} updatePanel={<UpdateSettingsRow result={updates.result} busy={updates.busy} failed={updates.failed} cooldownSeconds={updates.cooldownSeconds} onCheck={() => void checkUpdatesManually()} />} onHardwareSaved={hardware.adoptHardware} />}
    {unsupportedInput && !settingsOpen && !failurePresentation && !showCancellationOverlay && !gaussianImportSelectionId && !(telemetryPreferences && !telemetryPreferences.consentDecided) && <UnsupportedInputDialog reason={unsupportedInput} onClose={() => setUnsupportedInput(null)} />}
    {preflight && !unsupportedInput && !settingsOpen && !failurePresentation && !showCancellationOverlay && !gaussianImportSelectionId && !(telemetryPreferences && !telemetryPreferences.consentDecided) && <GenerationPreflightDialog key={preflight.questions.map(item => item.snapshot).join('|')} session={preflight} eligibility={vggtEligibility} onFinish={finishPreflight}
      onManageVggt={desktop.writable ? () => manageEngines('sfm', 'vggt-mu') : undefined} onSelectVggt={desktop.writable ? selectVggt : undefined} />}
    {updates.dialogRequested && updates.release && !unsupportedInput && !gaussianImportSelectionId && !preflight && !queueChecking && !settingsOpen && !failurePresentation && !showCancellationOverlay && !(telemetryPreferences && !telemetryPreferences.consentDecided) && <UpdateNoticeDialog currentVersion={updates.result!.currentVersion} release={updates.release} onClose={updates.dismiss} />}
    {gaussianImportSelectionId && <GaussianImportDialog selectionId={gaussianImportSelectionId} controlRevision={controlRevision} disabled={runBusy} onClose={() => { gaussianSelectionRevision.current += 1; setGaussianImportSelectionId(null); }} onImported={finishGaussianImport} onUnsupportedInput={reason => { if (gaussianImportSelectionRef.current !== gaussianImportSelectionId) return; gaussianSelectionRevision.current += 1; setGaussianImportSelectionId(null); showUnsupportedInput(reason); }} />}
  </main>;
}
