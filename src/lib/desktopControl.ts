import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import type { TaskSource, TaskStatus } from '../types/tasks';

export interface DesktopOperation {
  operationId: string;
  engine?: string | null;
  engineParameters?: Record<string, number | boolean> | null;
  agentCreated?: boolean;
  format?: string | null;
  output?: string | null;
  artifactId?: string | null;
  manualGeneration?: boolean;
  /** Reused this project's sealed training set; an Agent result still requires adoption. */
  retraining?: boolean;
  resolvedHardware?: import('../types/pipeline').ResolvedHardwareSummary | null;
  fromArtifact?: string | null;
  published?: boolean;
  publicationStartedAt?: string | null;
  trainingSteps?: number | null;
  trainingQuality?: import('../types/pipeline').Quality | null;
  sfmQuality?: import('../types/pipeline').Quality | null;
  matching?: import('../types/pipeline').ImageMatchingStrategy | null;
  registeredImages?: number | null;
  frameCount?: number | null;
  samplingFps?: number | null;
  imageFormat?: string | null;
  splatCount?: number | null;
  fileSize?: number | null;
  revision?: number | null;
  source: TaskSource;
  kind: string;
  status: Exclude<TaskStatus, 'created' | 'starting'> | 'preparing';
  startedAt: string;
  endedAt: string | null;
  taskId: string | null;
  runId: string | null;
  projectId: string | null;
  summary: string;
  error: string | null;
  errorCode?: string | null;
  progress: number | null;
  current?: number | null;
  total?: number | null;
}

export interface DesktopSnapshot {
  agent: boolean;
  catalogRevision?: number;
  ready?: boolean;
  revision: number;
  connected: boolean;
  offline: boolean;
  settling: boolean;
  active: string | null;
  activeRunId: string | null;
  operations: DesktopOperation[];
}

export interface StepResult {
  reusable?: boolean;
  id: string; operationId: string; stage: string;
  dependencies?: string[];
  status: 'candidate' | 'adopted' | 'superseded' | 'rejected' | 'invalidated';
  revision: number; bytes: number; files: number; output: string;
}

export interface ProjectVersions {
  projectId: string;
  activeModel: string | null;
  results: StepResult[];
  previewHistoryArtifactIds?: string[];
  canRetrainOriginal?: boolean;
  originalInstantgs?: boolean;
}

export function projectStepResults(projectId: string) {
  return invoke<ProjectVersions>('project_step_results', { projectId });
}

export function decideProjectStep(request: {
  projectId: string; artifactId: string; revision: number; adopt: boolean; controlRevision: number;
}) {
  return invoke('decide_project_step', request);
}

export interface ReconstructionCandidate {
  id: string;
  revision: number;
  status: 'active' | 'candidate' | 'rejected';
  overrides: {
    matching?: 'sequential' | 'exhaustive';
    maxFeatures?: number;
    maxResolution?: number;
    maxSplats?: number;
    trainingSteps?: number;
  };
  inputImages: number;
  registeredImages: number;
  points3D: number;
  correction?: { foreground: boolean; preparedView: string; view: string };
  sourceNames?: Record<string, string>;
  unavailableReason?: 'foregroundMaskMissing';
  registered?: { name: string; cameraId: number; center: number[] }[];
  unregistered?: string[];
}

export interface ReconstructionList {
  revision: number;
  active: string;
  candidates: ReconstructionCandidate[];
}

export function listReconstructionCandidates(taskId: string, runId: string) {
  return invoke<ReconstructionList>('list_reconstruction_candidates', { taskId, runId });
}

export function inspectReconstructionCandidate(taskId: string, runId: string, candidateId: string, revision: number) {
  return invoke<ReconstructionCandidate>('inspect_reconstruction_candidate', { taskId, runId, candidateId, revision });
}

export function decideReconstructionCandidate(request: {
  taskId: string; runId: string; candidateId: string; revision: number; adopt: boolean; controlRevision: number;
}) {
  return invoke<ReconstructionCandidate>('decide_reconstruction_candidate', request);
}

export const desktopControlAvailable = () => typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

export async function getDesktopSnapshot(): Promise<DesktopSnapshot> {
  const snapshot = await invoke<DesktopSnapshot>('desktop_snapshot');
  if (!Number.isSafeInteger(snapshot?.revision) || snapshot.revision < 0
    || typeof snapshot.agent !== 'boolean' || typeof snapshot.settling !== 'boolean'
    || typeof snapshot.connected !== 'boolean' || typeof snapshot.offline !== 'boolean'
    || (snapshot.ready !== undefined && typeof snapshot.ready !== 'boolean')
    || (snapshot.active !== null && typeof snapshot.active !== 'string')
    || (snapshot.activeRunId !== null && typeof snapshot.activeRunId !== 'string')
    || !Array.isArray(snapshot.operations)) throw new Error('Invalid desktop snapshot');
  return snapshot;
}

/** A takeover must refer to the work the user saw, even if another run starts in the same mode. */
export function setDesktopControl(snapshot: DesktopSnapshot, agent: boolean, stop: boolean) {
  return invoke<void>('set_desktop_control', {
    agent, revision: snapshot.revision, stop,
    expectedActive: snapshot.active, expectedRunId: snapshot.activeRunId,
  });
}

export function cancelDesktopOperation(operationId: string, revision: number) {
  return invoke<void>('cancel_desktop_operation', { operationId, revision });
}

/** Payloads can be coalesced or delayed. They only invalidate the last read. */
export function onDesktopControl(refresh: () => void) {
  return listen('desktop-control', () => refresh());
}

export function onDesktopCloseRequested(request: () => void) {
  return listen('desktop-close-requested', () => request());
}

export function stopAndExitDesktop(snapshot: DesktopSnapshot) {
  return invoke<void>('stop_and_exit_desktop', {
    revision: snapshot.revision, expectedActive: snapshot.active, expectedRunId: snapshot.activeRunId,
  });
}

/** Subscribe before reserving the slot. A stop can arrive before begin_* returns its ID. */
export async function watchGaussianCancellation(kind: 'video' | 'import', cancel: () => void) {
  const event = kind === 'video' ? 'gaussian-video-export-cancel-requested' : 'gaussian-import-cancel-requested';
  const key = kind === 'video' ? 'exportId' : 'importId';
  const early = new Set<string>();
  let id: string | undefined;
  let done = false;
  const stop = () => {
    if (done) return;
    done = true;
    cancel();
  };
  const unlisten = await listen<Record<string, string>>(event, ({ payload }) => {
    const target = payload?.[key];
    if (!target || done) return;
    if (!id) early.add(target);
    else if (id === target) stop();
  });
  return {
    bind(sessionId: string) {
      id = sessionId;
      if (early.has(id)) stop();
      early.clear();
    },
    release() { done = true; unlisten(); },
  };
}
