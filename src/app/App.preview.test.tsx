// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useAppStore } from "../stores/appStore";
import { useGaussianTransformStore } from "../stores/gaussianTransformStore";
import { LanguageProvider } from "../i18n";
import type { EngineStatus, GeometryModelHealth, PipelineEvent, ProjectSummary } from "../types/pipeline";
import type { TaskLogPage } from "../lib/backend";
import packageMetadata from '../../package.json';
import { createGenerationDraft, loadTaskWorkspace, saveTaskWorkspace, TASK_WORKSPACE_STORAGE_KEY } from './taskWorkspace';
import type { GenerationInputs, InputSource, InputsInspection, MaskRole, MaskSource, MaterialInput, MaterialMasks } from '../types/inputs';
import { sourcePath } from '../types/inputs';
import { maskSourceKey } from '../lib/materialMasks';
import * as maskModels from "../lib/maskModels";
import * as desktopApi from "../lib/desktopControl";
import * as tauri from "@tauri-apps/api/core";
import * as agentApi from "../lib/agentConnections";

// Preserve real helpers, but expose a configurable module object for the
// conditional desktop command spies below (the package itself is native ESM).
vi.mock("@tauri-apps/api/core", async importOriginal => ({
  ...await importOriginal<typeof import("@tauri-apps/api/core")>(),
}));

const mocks = vi.hoisted(() => ({
  selectMaterialPaths:vi.fn(),selectColmapDatabase:vi.fn(),classifyMaterialPaths:vi.fn(),classifyGenerationPaths:vi.fn(),inspectMaterialInputs:vi.fn(),estimateMaterialInputs:vi.fn(),startInputsPipeline:vi.fn(),detectMaterialGps:vi.fn(),
  cancelPipeline: vi.fn(),
  cancelSharedTask: vi.fn(),
  checkAppUpdate: vi.fn(),
  estimateProjectRuntime: vi.fn(),
  exportPly: vi.fn(),
  prepareGaussianPreview: vi.fn(),
  releaseGaussianPreview: vi.fn(),
  revealFile: vi.fn(),
  resumePipeline: vi.fn(),
  continueTaskPipeline: vi.fn(),
  getSharedTasks: vi.fn(),
  getSharedTask: vi.fn(),
  readSharedTaskLogs: vi.fn<typeof import("../lib/backend").readSharedTaskLogs>(),
  getMapperConnectionHint: vi.fn(),
  onTaskUpdate: vi.fn(),
  getAppRuntimeStatus: vi.fn(),
  getProjectOverview: vi.fn(),
  getStartupProjects: vi.fn(),
  getProjectTaskDetail: vi.fn(),
  initializeTelemetry: vi.fn(),
  inspectReshootSource: vi.fn(),
  probeReshootInput: vi.fn(),
  startReshootPipeline: vi.fn(),
  setTelemetryConsent: vi.fn(),
  selectVideo: vi.fn(),
  selectImageSequence: vi.fn(),
  selectGaussianImportSource: vi.fn(),
  probeGaussianImport: vi.fn(),
  probeAndPlan: vi.fn(),
  confirmLargeImageSequence: vi.fn(),
  confirmSmallImageSequence: vi.fn(),
  startPipeline: vi.fn(),
  revealProject: vi.fn(),
  revealProjectLogs: vi.fn(),
  notifyPreviewDisposed: vi.fn(),
  prepareErrorReport: vi.fn(),
  sendErrorReport: vi.fn(),
  classifyDroppedInput: vi.fn(),
  onInputDragDrop: vi.fn(),
  getGpuSettings: vi.fn(),
  setGpuSettings: vi.fn(),
  checkGeometryModel: vi.fn(),
  checkGeometryCapability: vi.fn(),
  checkGeometryCapabilities: vi.fn(),
  cancelGeometryCapability: vi.fn(),
}));

vi.mock("../lib/updates", () => ({ checkAppUpdate: mocks.checkAppUpdate, copyUpdateText: vi.fn() }));

vi.mock("../lib/backend", () => ({
  selectColmapFolder:()=>mocks.selectImageSequence(),
  selectMaterialPaths:mocks.selectMaterialPaths,selectColmapDatabase:mocks.selectColmapDatabase,classifyMaterialPaths:mocks.classifyMaterialPaths,classifyGenerationPaths:mocks.classifyGenerationPaths,inspectMaterialInputs:mocks.inspectMaterialInputs,estimateMaterialInputs:mocks.estimateMaterialInputs,startInputsPipeline:mocks.startInputsPipeline,detectMaterialGps:mocks.detectMaterialGps,
  cancelPipeline: mocks.cancelPipeline,
  cancelSharedTask: mocks.cancelSharedTask,
  prepareErrorReport: mocks.prepareErrorReport,
  sendErrorReport: mocks.sendErrorReport,
  checkEngines: vi.fn().mockResolvedValue([]),
  checkColmapAcceleration: vi.fn().mockResolvedValue(null),
  classifyDroppedInput: mocks.classifyDroppedInput,
  confirmAndDeleteProject: vi.fn().mockResolvedValue(false),
  confirmLargeImageSequence: mocks.confirmLargeImageSequence,
  confirmSmallImageSequence: mocks.confirmSmallImageSequence,
  estimateProjectRuntime: mocks.estimateProjectRuntime,
  exportPly: mocks.exportPly,
  getSharedTasks: mocks.getSharedTasks,
  getSharedTask: mocks.getSharedTask,
  readSharedTaskLogs: mocks.readSharedTaskLogs,
  getMapperConnectionHint: mocks.getMapperConnectionHint,
  onTaskUpdate: mocks.onTaskUpdate,
  getAppRuntimeStatus: mocks.getAppRuntimeStatus,
  getProjectOverview: mocks.getProjectOverview,
  getStartupProjects: mocks.getStartupProjects,
  getProjectTaskDetail: mocks.getProjectTaskDetail,
  initializeTelemetry: mocks.initializeTelemetry,
  inspectReshootSource: mocks.inspectReshootSource,
  probeReshootInput: mocks.probeReshootInput,
  onPipelineEvent: vi.fn().mockResolvedValue(() => undefined),
  onInputDragDrop: mocks.onInputDragDrop,
  prepareGaussianPreview: mocks.prepareGaussianPreview,
  probeAndPlan: mocks.probeAndPlan,
  releaseGaussianPreview: mocks.releaseGaussianPreview,
  resumePipeline: mocks.resumePipeline,
  continueTaskPipeline: mocks.continueTaskPipeline,
  revealProject: mocks.revealProject,
  revealProjectLogs: mocks.revealProjectLogs,
  revealFile: mocks.revealFile,
  selectProjectsRoot: vi.fn(),
  selectImageSequence: mocks.selectImageSequence,
  selectGaussianImportSource: mocks.selectGaussianImportSource,
  probeGaussianImport: mocks.probeGaussianImport,
  selectVideo: mocks.selectVideo,
  setProjectsRoot: vi.fn(),
  setTelemetryConsent: mocks.setTelemetryConsent,
  startPipeline: mocks.startPipeline,
  startReshootPipeline: mocks.startReshootPipeline,
  getGpuSettings: mocks.getGpuSettings,
  setGpuSettings: mocks.setGpuSettings,
  checkGeometryModel: mocks.checkGeometryModel,
  checkGeometryCapability: mocks.checkGeometryCapability,
  checkGeometryCapabilities: mocks.checkGeometryCapabilities,
  cancelGeometryCapability: mocks.cancelGeometryCapability,
}));

vi.mock("../components/GaussianViewer", () => ({
  GaussianViewer: ({ previewSessionId, displayName, onExit, onDisposed }: { previewSessionId: number; displayName?: string; onExit: () => void | Promise<void>; onDisposed: (projectId: string, previewSessionId: number) => void }) => <section className="preview-workspace"><h1>高斯泼溅预览</h1><span className="preview-project-name">{displayName}</span><button type="button" onClick={() => {
    void onExit();
    mocks.notifyPreviewDisposed(onDisposed, "11111111-1111-1111-1111-111111111111", previewSessionId);
  }}>返回任务</button></section>,
}));

import { App } from "./App";

const project: ProjectSummary = {
  id: "11111111-1111-1111-1111-111111111111",
  name: "示例项目",
  status: "completed",
  projectPath: "E:\\Projects\\示例项目",
  finalPly: "E:\\Projects\\示例项目\\final.ply",
  fileSize: 73_729_603,
  splatCount: 312_407,
  createdAt: "2026-08-22T14:00:00Z",
  completedAt: "2026-08-22T15:00:00Z",
  durationMs: 3_600_000,
  quality: "balanced",
  sourceName: "input.mp4",
  registeredRatio: 0.9,
  points3d: 10_000,
  failureMessage: null,
};
const brush: EngineStatus = {
  kind: "brush", path: "E:/engines/brush.exe", exists: true, canStart: true, version: null, cpuOnly: null, acceleration: null, detail: "",
};
const emptyLogPage: TaskLogPage = {
  entries: [], next_cursor: null, has_more: false, cursor_reset: false, reset_reason: null,
};

const flush = async () => {
  await act(async () => {
    await Promise.resolve();
    await new Promise((resolve) => window.setTimeout(resolve, 0));
  });
};

const maskItem = (id: string, source: InputSource): MaterialInput => ({
  id, source, projection: 'auto', imageMatchingStrategy: 'exhaustive',
});
const externalMask = (source: InputSource, identity?: string): MaskSource => ({
  kind: 'external', source, ...(identity ? { identity } : {}),
});
const maskStamp = (source: InputSource) => 'frozen:' + sourcePath(source);
const freezeMasks = (masks: MaterialMasks): MaterialMasks => {
  const freeze = (source: MaskSource | null) => source?.kind === 'external'
    ? { ...source, identity: source.identity ?? maskStamp(source.source) } : source;
  return { background: freeze(masks.background), foreground: freeze(masks.foreground) };
};
function maskInspection(inputs: GenerationInputs, options: { alphaIds?: string[]; choiceIds?: string[]; imageCount?: number } = {}): InputsInspection {
  if (inputs.mode !== 'materials') throw new Error('Material inspection fixture expected');
  return {
    materials: inputs.items.map(item => {
      const video = item.source.kind === 'video', hasAlpha = options.alphaIds?.includes(item.id) ?? false;
      const requiresChoice = options.choiceIds?.includes(item.id) ?? false;
      const identity = 'media:' + item.id;
      return {
        id: item.id, identity,
        ...(item.masks ? { masks: freezeMasks(item.masks) } : {}),
        video: video ? { width: 1920, height: 1080, fps: 30, duration: 6, totalFrames: 180,
          codec: 'prores', pixelFormat: hasAlpha ? 'rgba' : 'rgb', hasAlpha, rotation: 0 } : null,
        imageSequence: video ? null : { imageCount: options.imageCount ?? 40, width: 800, height: 400, hasAlpha, requiresLargeSequenceConfirmation: false },
        projectionDetection: { sourceIdentity: identity, confirmedErp: false, requiresChoice, supportedErp: requiresChoice, reason: '', previewJpeg: [] },
        plan: video ? { estimatedFrames: 48, samplingFps: 8, retentionRatio: 48 / 180 } : null,
      };
    }),
    colmap: null, errors: {},
  };
}

describe("App preview workspace", () => {
  let container: HTMLDivElement;
  let root: Root;

  const timeline = "ol.stage-timeline.project-executions";
  const stepRows = () => [...container.querySelectorAll<HTMLLIElement>(`${timeline} > li.execution-row`)];
  const stepToggle = (row: HTMLElement) => row.querySelector<HTMLButtonElement>(":scope > button.step-toggle")!;
  const expandedStep = (row: HTMLElement) => {
    expect(stepToggle(row).getAttribute("aria-expanded")).toBe("true");
    expect(container.querySelectorAll(`${timeline} > li > button.step-toggle[aria-expanded=true]`)).toHaveLength(1);
    expect(container.querySelectorAll(`${timeline} > li > .one-step`)).toHaveLength(1);
    const detail = row.querySelector<HTMLElement>(":scope > .one-step[role=region]")!;
    expect(detail).not.toBeNull();
    return detail;
  };
  const openStep = async (stage: string, runId?: string) => {
    const matches = stepRows().filter(row => row.dataset.stage === stage && (!runId || row.dataset.runId === runId));
    expect(matches, `Expected one ${stage} step`).toHaveLength(1);
    const toggle = stepToggle(matches[0]);
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    await act(async () => toggle.click());
    await flush();
    return expandedStep(matches[0]);
  };

  const maskEditor = () => document.body.querySelector<HTMLDialogElement>('dialog.custom-mask-editor');
  const openMaskEditor = async () => {
    expect(maskEditor()).toBeNull();
    const entry = container.querySelector<HTMLButtonElement>('.material-mask-selectors .mask-custom-entry')!;
    expect(entry.disabled).toBe(false);
    await act(async () => entry.click());
    const dialog = maskEditor()!;
    expect(dialog.open).toBe(true);
    expect(dialog.querySelectorAll('.material-mask-trigger')).toHaveLength(2);
    return dialog;
  };
  const closeMaskEditor = async (action: 'accept' | 'cancel') => {
    const button = maskEditor()!.querySelector<HTMLButtonElement>('.mask-' + action)!;
    expect(button.disabled).toBe(false);
    await act(async () => button.click());
    await flush();
    expect(maskEditor()).toBeNull();
  };
  const maskControl = (role: MaskRole) => maskEditor()!.querySelectorAll<HTMLButtonElement>('.material-mask-trigger')[role === 'background' ? 0 : 1];
  const maskOptions = () => [...maskEditor()!.querySelectorAll<HTMLElement>('.material-mask-menu [role=option]')];
  const readMaskValues = async () => {
    await openMaskEditor();
    const values = [maskControl('background').value, maskControl('foreground').value];
    await closeMaskEditor('cancel');
    return values;
  };
  const maskOptionKeys = async (role: MaskRole) => {
    await openMaskEditor();
    const control = maskControl(role);
    await act(async () => control.click());
    const keys = maskOptions().map(option => option.dataset.maskKey);
    expect(keys).toContain('none');
    expect(keys).not.toContain('ai');
    await act(async () => control.click());
    await closeMaskEditor('cancel');
    return keys;
  };
  const chooseDraftMask = async (role: MaskRole, value: string) => {
    const control = maskControl(role);
    expect(control?.disabled).toBe(false);
    await act(async () => control.click());
    const option = maskOptions().find(option => option.dataset.maskKey === value);
    expect(option).toBeDefined();
    await act(async () => option!.click());
    await flush();
  };
  const chooseMask = async (role: MaskRole, value: string) => {
    await openMaskEditor();
    await chooseDraftMask(role, value);
    expect(maskControl(role).value).toBe(value);
    await closeMaskEditor('accept');
  };
  const submitMaskPath = async (role: MaskRole, path: string) => {
    const input = maskControl(role).closest('.material-mask-role')!.querySelector<HTMLInputElement>('.mask-path input')!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, path);
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(maskEditor()!.querySelector<HTMLButtonElement>('.mask-accept')?.disabled).toBe(true);
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    });
    await flush();
  };
  const addMask = async (role: MaskRole, source: InputSource, directory = source.kind === 'imageFolder') => {
    mocks.selectMaterialPaths.mockResolvedValueOnce(source.kind === 'images' ? source.paths : [source.path]);
    mocks.classifyMaterialPaths.mockResolvedValueOnce([maskItem('mask-only', source)]);
    const inspections = mocks.inspectMaterialInputs.mock.calls.length;
    await openMaskEditor();
    await chooseDraftMask(role, directory ? 'add-folder' : 'add-files');
    expect(mocks.selectMaterialPaths).toHaveBeenLastCalledWith(directory, true);
    expect(maskControl(role).value).toBe(maskSourceKey(externalMask(source)));
    expect(mocks.inspectMaterialInputs).toHaveBeenCalledTimes(inspections);
    await closeMaskEditor('accept');
  };
  const addMaskTestMaterials = async (items: MaterialInput[]) => {
    mocks.selectMaterialPaths.mockResolvedValueOnce(items.flatMap(item => item.source.kind === 'images' ? item.source.paths : [item.source.path]));
    mocks.classifyGenerationPaths.mockResolvedValueOnce({ kind: 'materials', items });
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click());
    await flush();
  };
  const addVideo = async (id: string) => {
    mocks.inspectMaterialInputs.mockImplementation(inputs => Promise.resolve(maskInspection(inputs)));
    await addMaskTestMaterials([maskItem(id, { kind: "video", path: "E:/" + id + ".mov" })]);
  };
  const selectMaterial = async (id: string) => {
    await act(async () => container.querySelector<HTMLButtonElement>(`[data-material-id="${id}"] .material-row-main`)!.click());
    await flush();
  };
  const savedDraft = () => {
    const workspace = loadTaskWorkspace();
    return workspace.drafts.find(draft => draft.id === workspace.selected.id)!;
  };
  const savedMaterialMasks = (id: string) => {
    const inputs = savedDraft().inputs;
    return inputs?.mode === 'materials' ? inputs.items.find(item => item.id === id)?.masks : undefined;
  };
  const expectNoMaskHistory = () => {
    expect(savedDraft()).not.toHaveProperty('maskSources');
    expect(localStorage.getItem(TASK_WORKSPACE_STORAGE_KEY)).not.toContain('"maskSources"');
  };

  beforeEach(async () => {
    (globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
    // jsdom does not implement scrollIntoView, and starting a run renders the live log,
    // whose auto-scroll effect then calls it.
    Element.prototype.scrollIntoView = vi.fn();
    window.localStorage.setItem("ooo-splat-language", "zh-CN");
    if (!window.requestAnimationFrame) {
      window.requestAnimationFrame = (callback) => window.setTimeout(() => callback(performance.now()), 0);
      window.cancelAnimationFrame = (handle) => window.clearTimeout(handle);
    }
    useGaussianTransformStore.getState().close();
    mocks.checkAppUpdate.mockReset().mockResolvedValue(null);
    mocks.getSharedTasks.mockReset().mockResolvedValue([]);
    mocks.getStartupProjects.mockReset().mockResolvedValue([]);
    mocks.getSharedTask.mockReset().mockResolvedValue(null);
    mocks.readSharedTaskLogs.mockReset().mockResolvedValue(emptyLogPage);
    mocks.getMapperConnectionHint.mockReset().mockResolvedValue(null);
    mocks.onTaskUpdate.mockReset().mockResolvedValue(() => undefined);
    useAppStore.setState({
      inputPath: null, inputType: "video", projectsRoot: "E:\\Projects", projects: [], quality: "balanced", colmapAcceleration: null, taskColmapAcceleration: null,
      video: null, imageSequence: null, plan: null, estimate: null, engines: [], phase: "idle", progress: 0, progressMessage: "",
      latestEvent: null, latestRuntime: null, lastEventSequence: 0, events: [], liveTask: null, result: null, error: null, errorAt: null,
    });
    mocks.prepareGaussianPreview.mockReset();
    mocks.classifyDroppedInput.mockReset().mockResolvedValue({ inputType: "video" });
    mocks.selectGaussianImportSource.mockReset().mockResolvedValue(null);
    mocks.probeGaussianImport.mockReset();
    mocks.onInputDragDrop.mockReset().mockResolvedValue(() => undefined);
    mocks.getGpuSettings.mockReset().mockResolvedValue({
      settings: { defaultGpu: null, askOnMultipleGpus: true },
      inventory: { recommendedDeviceId: "test-gpu", devices: [{
        localDeviceId: "test-gpu", name: "Test GPU", vendor: "NVIDIA",
        deviceKind: "discreteGpu", adapterIndex: 0, totalMemoryMb: 8192,
        driver: "test", colmapCompatible: true, colmapGpuIndex: 0,
        recommended: true, selectionConfidence: "uniqueModel", duplicateModel: false,
      }] },
    });
    mocks.setGpuSettings.mockReset();
    mocks.checkGeometryModel.mockReset().mockResolvedValue({ state: "ready", path: "E:/models/moge2.onnx", detail: "" });
    mocks.checkGeometryCapability.mockReset().mockResolvedValue({ state: "gpu", reason: null });
    mocks.cancelGeometryCapability.mockReset().mockResolvedValue(undefined);
    mocks.checkGeometryCapabilities.mockReset().mockResolvedValue({
      full: { state: "gpu", reason: null }, normalsOnly: { state: "gpu", reason: null },
    });
    mocks.cancelPipeline.mockReset().mockResolvedValue(undefined);
    mocks.estimateProjectRuntime.mockReset().mockResolvedValue({
      estimatedMs: 4_000_000,
      lowerBoundMs: 3_000_000,
      upperBoundMs: 5_000_000,
      confidence: "medium",
      sampleCount: 3,
      basis: "按同档位历史任务校准",
    });
    mocks.releaseGaussianPreview.mockReset().mockResolvedValue(undefined);
    mocks.getAppRuntimeStatus.mockReset().mockImplementation(async () => ({
      pipelineRunning: false,
      pipelineRunElapsedMs: 0,
      pipelineElapsedOffsetMs: 0,
      previewProjectId: useGaussianTransformStore.getState().descriptor?.projectId ?? null,
      taskAcceleration: null,
    }));
    mocks.exportPly.mockReset().mockResolvedValue("E:\\Exports\\final.ply");
    mocks.revealFile.mockReset().mockResolvedValue(undefined);
    mocks.revealProject.mockReset().mockResolvedValue(undefined);
    mocks.revealProjectLogs.mockReset().mockResolvedValue(undefined);
    mocks.prepareErrorReport.mockReset();
    mocks.sendErrorReport.mockReset();
    mocks.resumePipeline.mockReset().mockResolvedValue({
      projectId: project.id, projectPath: project.projectPath, finalPly: project.finalPly,
      fileSize: project.fileSize, splatCount: project.splatCount, inputImages: 100,
      registeredImages: 90, registeredRatio: 0.9, points3d: 10_000,
      durationMs: project.durationMs, completedAt: project.completedAt, warning: null,
      logsDirectory: `${project.projectPath}\\logs`,
    });
    mocks.continueTaskPipeline.mockReset().mockResolvedValue({
      projectId: project.id, projectPath: project.projectPath, finalPly: project.finalPly,
      fileSize: project.fileSize, splatCount: project.splatCount, inputImages: 100,
      registeredImages: 90, registeredRatio: .9, points3d: 10000,
      durationMs: project.durationMs, completedAt: project.completedAt, warning: null,
      logsDirectory: `${project.projectPath}\\logs`,
    });
    mocks.getProjectOverview.mockReset().mockResolvedValue({ projectsRoot: "E:\\Projects", projects: [project] });
    mocks.getProjectTaskDetail.mockReset().mockResolvedValue({
      project,
      inputType: "video",
      sourcePath: "E:\\Capture\\input.mp4",
      projectsRoot: "E:\\Projects",
      plannerEnabled: true,
      estimatedFrames: 320,
      stage: "completed",
      progress: 100,
      inputImages: 100,
      registeredImages: 90,
      video: null,
      imageSequence: null,
      sourceProjectId: null,
      logs: [],
    });
    mocks.initializeTelemetry.mockReset().mockResolvedValue({ analyticsEnabled: true, consentDecided: true, deliveryStatus: "configured" });
    mocks.inspectReshootSource.mockReset().mockResolvedValue({
      projectId: project.id,
      projectName: project.name,
      quality: project.quality,
      plannerEnabled: true,
      cameraId: 1,
      cameraModel: "SIMPLE_RADIAL",
      width: 1920,
      height: 1080,
      sourceImageCount: 100,
      eligible: true,
      reason: null,
      imported: false,
    });
    mocks.probeReshootInput.mockReset();
    mocks.startReshootPipeline.mockReset();
    mocks.setTelemetryConsent.mockReset().mockResolvedValue({ analyticsEnabled: true, consentDecided: true, deliveryStatus: "configured" });
    mocks.selectVideo.mockReset().mockResolvedValue(null);
    mocks.selectImageSequence.mockReset().mockResolvedValue(null);
    mocks.probeAndPlan.mockReset();
    mocks.confirmLargeImageSequence.mockReset().mockResolvedValue(true);
    mocks.confirmSmallImageSequence.mockReset().mockResolvedValue(true);
    mocks.startPipeline.mockReset();
    // Keep the existing single-source fixtures while exercising the new transport
    // and unified input UI. Dedicated collection tests below assert its wire shape.
    const cache=new Map<string,any>();
    const pending=new Map<string,Promise<any>>();
    let inputId=0;
    mocks.selectMaterialPaths.mockReset().mockImplementation(async(directory:boolean)=>{
      const path=await (directory?mocks.selectImageSequence():mocks.selectVideo());return path?[path]:[];
    });
    mocks.selectColmapDatabase.mockReset().mockResolvedValue(null);
    mocks.detectMaterialGps.mockReset().mockResolvedValue(false);
    mocks.estimateMaterialInputs.mockReset().mockImplementation(async inputs=>cache.get(inputs.items?.[0]?.source.path)?.estimate??null);
    mocks.classifyMaterialPaths.mockReset().mockImplementation(async(paths:string[])=>paths.map(path=>({id:`source-${++inputId}`,source:/\.(mp4|mov)$/i.test(path)?{kind:'video',path}:{kind:'imageFolder',path},projection:'auto',imageMatchingStrategy:'exhaustive'})));
    mocks.classifyGenerationPaths.mockReset().mockImplementation(async(paths:string[])=>({kind:'materials',items:await mocks.classifyMaterialPaths(paths)}));
    mocks.inspectMaterialInputs.mockReset().mockImplementation(async(inputs,quality,policy)=>{
      const materials=await Promise.all(inputs.items.map(async(item:any)=>{
        const path=item.source.path;const old=cache.get(path);let raw=old;
        const key=JSON.stringify([path,quality,policy.frameSamplingFps]);
        if(!old||old.key!==key){
          let job=pending.get(key);
          if(!job){job=(async()=>{
            let result=await mocks.probeAndPlan(path,quality,true,old?.metadata,()=>{},policy);
            if(!result&&mocks.probeReshootInput.getMockImplementation()){
              const plan=await mocks.probeReshootInput(project.id,path,item.source.kind==='video'?'video':'images',quality,true,policy,undefined);
              if(plan)result={...plan,inputType:plan.inputType,video:plan.video??(plan.inputType==='video'?{width:plan.preparedWidth,height:plan.preparedHeight,duration:plan.duration,fps:30}:null),imageSequence:plan.imageSequence??(plan.inputType==='images'?{imageCount:plan.imageCount,width:plan.preparedWidth,height:plan.preparedHeight,hasAlpha:plan.hasAlpha}:null),plan:{estimatedFrames:plan.estimatedFrames}};
            }
            result??=old?.metadata;
            if(!result)throw new Error('Missing input fixture');
            const metadata={inputType:result.inputType,video:result.video,imageSequence:result.imageSequence,projectionDetection:result.projectionDetection??{sourceIdentity:path,confirmedErp:false,requiresChoice:false,supportedErp:false,reason:'',previewJpeg:[]}};
            const value={...result,metadata,key};cache.set(path,value);return value;
          })();pending.set(key,job);void job.finally(()=>pending.delete(key)).catch(()=>{});}
          raw=await job;
        }
        const video=raw.video?{fps:30,...raw.video}:null;
        if(policy.version>=5&&video?.duration>0&&video.fps>0){
          const total=video.totalFrames??Math.max(1,Math.round(video.duration*video.fps));
          const minimumTarget=policy.version>=6?Math.min(video.fps,Math.max(1,30/video.duration)):.1;
          const maximumTarget=policy.version>=6?video.fps:Math.max(.1,video.fps-.1);
          const makePlan=(target:number)=>{const count=Math.min(total,Math.max(Math.min(30,total),Math.round(video.duration*target)));return{estimatedFrames:count,samplingFps:count/video.duration,retentionRatio:count/total};};
          const tierValue={fast:6,balanced:8,high:12}[quality as 'fast'|'balanced'|'high'];
          const defaultRemoval=policy.version>=6?Math.max(0,video.fps-tierValue):tierValue;
          const removal=Math.min(video.fps-minimumTarget,Math.max(0,item.frameRemovalFps??defaultRemoval));
          return {id:item.id,identity:raw.metadata.projectionDetection.sourceIdentity,legacyIdentity:raw.metadata.projectionDetection.sourceIdentity,video,imageSequence:raw.imageSequence,projectionDetection:raw.metadata.projectionDetection,plan:makePlan(video.fps-removal),frameSamplingRange:{minimumTargetFps:minimumTarget,maximumTargetFps:maximumTarget,minimum:makePlan(minimumTarget),maximum:makePlan(maximumTarget)}};
        }
        return {id:item.id,identity:raw.metadata.projectionDetection.sourceIdentity,legacyIdentity:raw.metadata.projectionDetection.sourceIdentity,video,imageSequence:raw.imageSequence,projectionDetection:raw.metadata.projectionDetection,plan:raw.plan};
      }));return {materials,colmap:null,errors:{}};
    });
    mocks.startInputsPipeline.mockReset().mockImplementation((inputs,quality,projectsRoot,workspaceTaskId,policy,sourceId,options)=>{
      const item=inputs.items[0];
      if(sourceId)return mocks.startReshootPipeline({sourceProjectId:sourceId,inputPath:item.source.path,inputType:item.source.kind==='video'?'video':'images',quality,projectsRoot,plannerEnabled:true,workspaceTaskId,reshootOptions:{...options,cameraRelation:item.cameraRelation},generationPolicy:policy});
      return mocks.startPipeline(item.source.path,quality,projectsRoot,true,workspaceTaskId,item.projection,item.identity,item.imageMatchingStrategy,policy);
    });
    mocks.notifyPreviewDisposed.mockReset().mockImplementation((callback: (projectId: string, previewSessionId: number) => void, projectId: string, previewSessionId: number) => {
      queueMicrotask(() => callback(projectId, previewSessionId));
    });
    mocks.prepareGaussianPreview.mockResolvedValue({
      projectId: project.id,
      modelPath: project.finalPly,
      assetPath: `${project.projectPath}\\work\\preview\\preview-session-a.ply`,
      assetUrl: "http://asset.localhost/final.ply",
      format: "ply",
      fileSize: project.fileSize,
      splatCount: project.splatCount,
      transform: { position: [0, 0, 0], rotation: [0, 0, 0], scale: 1 },
    });
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    await act(async () => { root.render(<LanguageProvider><App /></LanguageProvider>); });
    await flush();
  });

  afterEach(async () => {
    await act(async () => { root.unmount(); });
    container.remove();
    window.localStorage.clear();
  });

  it("exposes the specific failed engine and its diagnostics", async () => {
    await act(async () => {
      useAppStore.setState({ engines: [{
        kind: "ffprobe", path: "E:\\engines\\ffprobe.exe", exists: true,
        canStart: false, version: null, cpuOnly: null, acceleration: null,
        detail: "exit code -1073741515\nMissing runtime dependency",
      }, {
        kind: "ffmpeg", path: "E:\\engines\\ffmpeg.exe", exists: false,
        canStart: false, version: null, cpuOnly: null, acceleration: null,
        detail: "Executable not found",
      }] });
    });
    const { checkEngines } = await import('../lib/backend');
    const previousChecks = vi.mocked(checkEngines).mock.calls.length;
    const details = container.querySelector<HTMLElement>(".engine-diagnostics")!;
    const trigger = details.querySelector<HTMLButtonElement>(".engine-summary")!;
    expect(trigger.getAttribute("aria-label")).toBe("2 个引擎异常");
    expect(trigger.querySelector(".visually-hidden")?.textContent).toBe("2 个引擎异常");
    expect(trigger.textContent).not.toMatch(/ffmpeg|ffprobe|colmap|brush/i);
    expect(details.querySelector(".engine-diagnostics-panel")).toBeNull();
    await act(async () => { trigger.focus(); });
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    expect(details.textContent).toContain("FFprobe");
    expect(details.textContent).toContain("缺少运行库");
    expect(details.textContent).toContain("文件缺失");
    expect(details.textContent).not.toContain("ffprobe.exe");
    await act(async () => details.querySelector<HTMLButtonElement>('[aria-label="FFprobe"] button')!.click());
    expect(details.textContent).toContain("E:\\engines\\ffprobe.exe");
    expect(details.querySelector('.engine-item-flags')?.textContent).toContain("可启动否");
    expect(details.textContent).toContain("Missing runtime dependency");
    expect(vi.mocked(checkEngines).mock.calls.length).toBe(previousChecks);
  });

  it("keeps engine diagnostics on hover and opens component management directly on click", async () => {
    const models = vi.spyOn(maskModels, "useMaskModels").mockReturnValue({ items: [] });
    vi.useFakeTimers();
    try {
      await act(async () => { useAppStore.setState({ engines: [brush] }); });
      const trigger = container.querySelector<HTMLButtonElement>(".topbar .engine-summary")!;
      expect(trigger.querySelector(".engine-shortcut")).toBeNull();
      expect(trigger.querySelector("svg")).not.toBeNull();
      await act(async () => { trigger.dispatchEvent(new MouseEvent("mouseover", { bubbles: true })); });
      await act(async () => { vi.advanceTimersByTime(150); });
      expect(container.querySelector(".engine-diagnostics-panel")?.textContent).toContain("Brush");
      expect(container.querySelector(".settings-dialog")).toBeNull();
      expect(models).not.toHaveBeenCalled();
      await act(async () => trigger.click());
      expect(container.querySelector(".engine-diagnostics-panel")).toBeNull();
      expect(container.querySelector('[role="tab"][aria-selected="true"]')?.id).toBe("settings-tab-components");
      expect(container.querySelector("#settings-panel-components .part-choice[aria-pressed=true]")?.textContent).toContain("智能抠图");
      await act(async () => container.querySelector<HTMLButtonElement>('[aria-label="关闭设置"]')!.click());
      await act(async () => container.querySelector<HTMLButtonElement>('.topbar [aria-label="设置"]')!.click());
      expect(container.querySelector('[role="tab"][aria-selected="true"]')?.id).toBe("settings-tab-interface");
    } finally {
      models.mockRestore();
      vi.useRealTimers();
    }
  });

  it("shows the current package version and a start action without a trailing arrow", () => {
    expect(container.querySelector(".brand-name")?.textContent).toBe("OOOSplat");
    expect(container.querySelector(".version-tag")?.textContent).toBe(packageMetadata.version);
    const startButton = container.querySelector(".primary-action");
    expect(startButton?.textContent?.trim()).toBe("开始生成");
    expect(startButton?.querySelectorAll("svg")).toHaveLength(1);
  });

  it("shows shared capture advice beside the material label", () => {
    const trigger = container.querySelector<HTMLButtonElement>(".capture-help-trigger");
    const tooltip = container.querySelector<HTMLElement>(".capture-help-tooltip");
    expect(trigger?.getAttribute("aria-label")).toBe("拍摄建议");
    expect(trigger?.getAttribute("aria-describedby")).toBe(tooltip?.id);
    expect(tooltip?.getAttribute("role")).toBe("tooltip");
    expect(tooltip?.textContent).toContain("正面、侧面、背面以及高低视角");
    expect(tooltip?.textContent).toContain("60%–80% 重叠");
    expect(tooltip?.textContent).toContain("不同素材之间拍到部分相同区域");
    expect(tooltip?.textContent).toContain("固定镜头、焦距、分辨率和曝光");
    expect(tooltip?.textContent).toContain("AI 生成图片容易出现");
  });

  it('accepts a portrait MOV as ordinary video without a panorama warning or extra confirmation', async () => {
    mocks.selectVideo.mockResolvedValueOnce('E:/Download/LocalSend/IMG_8023.MOV');
    mocks.probeAndPlan.mockResolvedValueOnce({
      inputType: 'video', video: { duration: 10, width: 1920, height: 1080, rotation: -90 }, imageSequence: null,
      plan: { estimatedFrames: 60 }, projectionDetection: { sourceIdentity: 'phone-mov', confirmedErp: false, requiresChoice: false, supportedErp: false, unsupported: false, reason: '', previewJpeg: [] },
    });
    mocks.startPipeline.mockImplementationOnce(() => new Promise(() => {}));
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click()); await flush();
    expect(container.querySelector('.material-row-meta')?.textContent).toContain('普通视频');
    expect(container.querySelector('.media-source-warning, .video-type-select')).toBeNull();
    expect(container.querySelector<HTMLButtonElement>('.primary-action')?.disabled).toBe(false);
    await act(async () => container.querySelector<HTMLButtonElement>('.primary-action')!.click()); await flush();
    expect(container.querySelector('.preflight-dialog')).toBeNull();
    expect(mocks.startPipeline).toHaveBeenCalledTimes(1);
    expect(mocks.startInputsPipeline.mock.calls.at(-1)?.[4]).toMatchObject({geometryAssistanceEnabled:false});
    expect(mocks.startPipeline).toHaveBeenCalledWith('E:/Download/LocalSend/IMG_8023.MOV', 'balanced', 'E:\\Projects', true, expect.any(String), 'perspective', 'phone-mov', 'exhaustive', { version: 9, autoRetryEnabled: true, geometryAssistanceEnabled: false, frameSamplingRatio: null, frameSamplingFps:null });
  });

  it("requires an inline choice for ambiguous ERP and never opens a projection dialog", async () => {
    mocks.selectVideo.mockResolvedValueOnce("E:/panorama.mp4");
    mocks.probeAndPlan.mockResolvedValueOnce({ inputType: "video", video: { duration: 10, width: 3840, height: 1920 }, imageSequence: null, plan: { estimatedFrames: 60 }, projectionDetection: { sourceIdentity: 'source-A', confirmedErp: false, requiresChoice: true, supportedErp: true, reason: "2:1", previewJpeg: [] } });
    await act(async () => container.querySelector<HTMLButtonElement>(".material-input-menu button:first-child")!.click()); await flush();
    const select = container.querySelector<HTMLSelectElement>('.video-type-select')!;
    expect(select.value).toBe('');
    expect(container.querySelector<HTMLButtonElement>(".primary-action")!.disabled).toBe(true);
    expect(container.querySelector(".panorama-preview")).toBeNull();
    await act(async () => { select.value = 'equirectangular'; select.dispatchEvent(new Event('change', { bubbles: true })); });
    expect(container.querySelector('.media-source-type-line > strong')?.getAttribute('title')).toContain('已选择完整全景视频');
    expect(container.querySelector('.media-source-type-line > strong')?.getAttribute('title')).not.toContain('已识别完整 ERP 元数据');
    expect(container.querySelector<HTMLButtonElement>(".primary-action")!.disabled).toBe(false);
    // The choice remains editable, and only the final choice is submitted.
    await act(async () => { select.value = 'perspective'; select.dispatchEvent(new Event('change', { bubbles: true })); });
    mocks.startPipeline.mockImplementationOnce(() => new Promise(() => {}));
    await act(async () => container.querySelector<HTMLButtonElement>(".primary-action")!.click()); await flush();
    expect(container.querySelector('.preflight-dialog')).toBeNull();
    expect(mocks.startPipeline).toHaveBeenCalledTimes(1);
    expect(mocks.startPipeline.mock.calls[0].slice(5, 8)).toEqual(['perspective', 'source-A', 'exhaustive']);
  });

  it("keeps settings available and persists the runtime monitor preference locally", async () => {
    const settingsButton = container.querySelector<HTMLButtonElement>(".settings-action:not(.language-action)")!;
    expect(settingsButton).not.toBeNull();
    await act(async () => settingsButton.click());
    expect(container.querySelector(".settings-dialog")).not.toBeNull();
    expect(container.querySelector('[role="tab"][aria-selected="true"]')?.textContent).toContain("界面");
    await act(async () => container.querySelector<HTMLButtonElement>(".settings-switch")!.click());
    expect(window.localStorage.getItem("ooo-splat-ui-preferences-v1")).toContain('"showRuntimePanel":true');
  });

  it('requires inline choices for all drafts before enabling the queue without starting any task', async () => {
    const probe = { inputType: 'video', video: { duration: 10, width: 3840, height: 1920 }, imageSequence: null, plan: { estimatedFrames: 60 }, projectionDetection: { sourceIdentity: 'first', confirmedErp: false, requiresChoice: true, supportedErp: true, reason: '2:1', previewJpeg: [] } };
    mocks.probeAndPlan.mockResolvedValueOnce(probe).mockResolvedValueOnce({ ...probe, projectionDetection: { ...probe.projectionDetection, sourceIdentity: 'second' } });
    mocks.selectVideo.mockResolvedValueOnce('E:/first.mp4').mockResolvedValueOnce('E:/second.mp4');
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click()); await flush();
    await act(async () => container.querySelector<HTMLButtonElement>('.group-add-action')!.click());
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click()); await flush();
    await act(async () => container.querySelector<HTMLButtonElement>('.queue-toggle')!.click()); await flush();
    expect(container.querySelector('.preflight-dialog')).toBeNull();
    expect(container.querySelector('.queue-input-notice')?.textContent).toContain('first.mp4');
    expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('false');
    const choose = async (value: string) => {
      let select = container.querySelector<HTMLSelectElement>('.video-type-select');
      if (!select) {
        await act(async () => container.querySelector<HTMLButtonElement>('.material-row.needs-action .material-row-main')?.click());
        await flush();
        select = container.querySelector<HTMLSelectElement>('.video-type-select');
      }
      expect(select).not.toBeNull();
      await act(async () => { select!.value = value; select!.dispatchEvent(new Event('change', { bubbles: true })); });
      await flush();
    };
    await choose('equirectangular');
    await act(async () => container.querySelector<HTMLButtonElement>('.queue-toggle')!.click()); await flush();
    expect(container.querySelector('.queue-input-notice')?.textContent).toContain('second.mp4');
    await choose('perspective');
    expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('false');
    await act(async () => container.querySelector<HTMLButtonElement>('.queue-toggle')!.click()); await flush();
    expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('true');
    expect(mocks.startPipeline).not.toHaveBeenCalled();
    const saved = JSON.parse(localStorage.getItem('ooo-splat-task-workspace-v1')!);
    expect(saved.drafts.flatMap((d: {inputs?:{items?:Array<{projection:string}>}})=>d.inputs?.items?.map(i=>i.projection)??[])).toEqual(['equirectangular', 'perspective']);
  });

  it('disables the queue for new ambiguous input and requires manual re-enabling after choosing', async () => {
    await act(async () => container.querySelector<HTMLButtonElement>('.queue-toggle')!.click()); await flush();
    expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('true');
    mocks.selectVideo.mockResolvedValueOnce('E:/later.mp4');
    mocks.probeAndPlan.mockResolvedValueOnce({ inputType: 'video', video: { duration: 1, width: 200, height: 100 }, imageSequence: null, plan: { estimatedFrames: 6 }, projectionDetection: { sourceIdentity: 'later', confirmedErp: false, requiresChoice: true, supportedErp: true, reason: '', previewJpeg: [] } });
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click()); await flush();
    expect(container.querySelector('.preflight-dialog')).toBeNull();
    expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('false');
    expect(container.querySelector('.queue-input-notice')?.textContent).toContain('later.mp4');
    await act(async () => { const select = container.querySelector<HTMLSelectElement>('.video-type-select')!; select.value = 'perspective'; select.dispatchEvent(new Event('change', { bubbles: true })); });
    expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('false');
    expect(mocks.startPipeline).not.toHaveBeenCalled();
    expect(mocks.cancelPipeline).not.toHaveBeenCalled();
  });

  it('automatically starts confirmed ERP without a projection question', async () => {
    mocks.selectVideo.mockResolvedValueOnce('E:/confirmed.mp4');
    mocks.probeAndPlan.mockResolvedValueOnce({ inputType: 'video', video: { duration: 1, width: 200, height: 100 }, imageSequence: null, plan: { estimatedFrames: 6 }, projectionDetection: { sourceIdentity: 'confirmed', confirmedErp: true, requiresChoice: false, supportedErp: true, reason: '', previewJpeg: [] } });
    mocks.startPipeline.mockImplementationOnce(() => new Promise(() => {}));
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click()); await flush();
    await act(async () => container.querySelector<HTMLButtonElement>('.primary-action')!.click()); await flush();
    expect(container.querySelector('.preflight-dialog')).toBeNull();
    expect(mocks.startPipeline.mock.calls.at(-1)?.slice(5, 8)).toEqual(['equirectangular', 'confirmed', 'exhaustive']);
  });

  it.each([false, true])('shows sampling settings only while the selected draft contains video (reshoot: %s)', async reshoot => {
    if (reshoot) {
      await act(async () => container.querySelector<HTMLButtonElement>('.reshoot-link')!.click());
      await flush();
    }
    expect(container.querySelector('.more-settings-button')).toBeNull();
    expect(container.querySelector('.frame-sampling-control')).toBeNull();
    mocks.selectVideo.mockResolvedValue('E:/sampling.mov');
    mocks.selectImageSequence.mockResolvedValue('E:/photos');
    mocks.probeAndPlan.mockImplementation(async (path: string) => path.endsWith('.mov') ? {
      inputType: 'video', video: { duration: 60, width: 1920, height: 1080, fps: 30, totalFrames: 1800 },
      imageSequence: null, plan: { estimatedFrames: 480 },
    } : {
      inputType: 'images', video: null, imageSequence: { imageCount: 40, width: 800, height: 600, hasAlpha: false },
      plan: { estimatedFrames: 40 },
    });
    const addVideo = async () => {
      await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click());
      await flush();
    };
    const removeInput = async () => {
      await act(async () => container.querySelector<HTMLButtonElement>('.material-remove')!.click());
      await flush();
    };
    await addVideo();
    expect(container.querySelector('.more-settings-button')?.textContent).toBe('更多设置');
    await act(async () => container.querySelector<HTMLButtonElement>('.more-settings-button')!.click());
    expect(container.querySelector('.frame-sampling-control')).not.toBeNull();
    await removeInput();
    expect(container.querySelector('.more-settings-button')).toBeNull();
    expect(container.querySelector('.frame-sampling-control')).toBeNull();
    await addVideo();
    expect(container.querySelector('.more-settings-button')?.getAttribute('aria-expanded')).toBe('false');
    expect(container.querySelector('.frame-sampling-control')).toBeNull();
    await removeInput();
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:last-child')!.click());
    await flush();
    expect(container.querySelector('.more-settings-button')).toBeNull();
    expect(container.querySelector('.frame-sampling-control')).toBeNull();
  });

  it.each([.5,.001])('restores an old standby ratio %s with its legacy control without losing a verified projection choice',async ratio=>{
    await act(async()=>root.unmount());
    const draft={...createGenerationDraft(1),inputPath:'E:/legacy.mp4',frameSamplingRatio:ratio,projectionAnswer:{identity:'old-id',projection:'equirectangular' as const}};
    saveTaskWorkspace([draft],{kind:'draft',id:draft.id},2);
    const legacy=JSON.parse(localStorage.getItem('ooo-splat-task-workspace-v1')!);delete legacy.drafts[0].generationPolicyVersion;localStorage.setItem('ooo-splat-task-workspace-v1',JSON.stringify(legacy));
    const legacyFrames=Math.max(30,1800*ratio);
    mocks.probeAndPlan.mockResolvedValue({inputType:'video',video:{duration:60,width:200,height:100,fps:30,totalFrames:1800},imageSequence:null,plan:{estimatedFrames:legacyFrames,samplingFps:legacyFrames/60,retentionRatio:legacyFrames/1800},projectionDetection:{sourceIdentity:'old-id',confirmedErp:false,requiresChoice:true,supportedErp:true,reason:'',previewJpeg:[]}});
    root=createRoot(container);
    await act(async()=>root.render(<LanguageProvider><App/></LanguageProvider>));await flush();
    expect(container.querySelector<HTMLButtonElement>('.more-settings-button')?.textContent).toBe('更多设置');
    await act(async()=>container.querySelector<HTMLButtonElement>('.more-settings-button')!.click());
    expect(container.querySelector<HTMLButtonElement>('.more-settings-button')?.textContent).toBe('更少设置');
    expect(container.querySelector('.frame-sampling-control output')?.textContent).toBe(ratio===.5?'50.0%':'0.1%');
    expect(container.querySelector<HTMLSelectElement>('.video-type-select')?.value).toBe('equirectangular');
    const stored=JSON.parse(localStorage.getItem('ooo-splat-task-workspace-v1')!).drafts[0];
    expect(stored.inputs.items[0]).toMatchObject({identity:'old-id',projection:'equirectangular'});
    expect(mocks.inspectMaterialInputs.mock.calls.at(-1)?.[2]).toMatchObject(ratio===.001?{version:4,frameSamplingRatio:ratio,frameSamplingFps:null}:{version:4,frameSamplingRatio:null,frameSamplingFps:15});
    await act(async()=>container.querySelector<HTMLButtonElement>('.frame-sampling-control button')!.click());await flush();
    expect(container.querySelector('.frame-sampling-control output')?.textContent).toBe('26.7%');
    expect(mocks.inspectMaterialInputs.mock.calls.at(-1)?.[2]).toMatchObject({version:4,frameSamplingRatio:null,frameSamplingFps:null});
  });

  it('drops a legacy projection answer when the rechecked input identity changed',async()=>{
    await act(async()=>root.unmount());
    const draft={...createGenerationDraft(1),inputPath:'E:/changed.mp4',projectionAnswer:{identity:'old-id',projection:'equirectangular' as const}};
    saveTaskWorkspace([draft],{kind:'draft',id:draft.id},2);
    mocks.probeAndPlan.mockResolvedValue({inputType:'video',video:{duration:60,width:200,height:100,fps:30},imageSequence:null,plan:{estimatedFrames:480},projectionDetection:{sourceIdentity:'new-id',confirmedErp:false,requiresChoice:true,supportedErp:true,reason:'',previewJpeg:[]}});
    root=createRoot(container);
    await act(async()=>root.render(<LanguageProvider><App/></LanguageProvider>));await flush();
    expect(container.querySelector<HTMLSelectElement>('.video-type-select')?.value).toBe('');
    expect(container.querySelector<HTMLButtonElement>('.primary-action')!.disabled).toBe(true);
  });

  it('replans manual base sampling from cached metadata, resets on quality change, and does not replan retry consent', async () => {
    const video = { duration:60,width:1920,height:1080,fps:30,totalFrames:1800,hasAlpha:false };
    const projectionDetection = {sourceIdentity:'sampling-input',confirmedErp:false,requiresChoice:false,supportedErp:false,reason:'',previewJpeg:[]};
    mocks.selectVideo.mockResolvedValueOnce('E:/sampling.mp4');
    const metadata = {inputType:'video',video,projectionDetection,imageSequence:null,plan:{estimatedFrames:480}};
    mocks.probeAndPlan.mockResolvedValue(metadata);
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click()); await flush();
    await act(async()=>container.querySelector<HTMLButtonElement>('.more-settings-button')!.click());
    expect(container.querySelector('.frame-sampling-control output')?.textContent).toBe('8 FPS');
    const slider = container.querySelector<HTMLInputElement>('.frame-sampling-control input')!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value')!.set!.call(slider,'8');
      slider.dispatchEvent(new Event('input',{bubbles:true}));
      slider.dispatchEvent(new Event('change',{bubbles:true}));
    }); await flush();
    expect(container.querySelector('.frame-sampling-control output')?.textContent).toBe('9 FPS');
    expect(mocks.probeAndPlan).toHaveBeenCalledTimes(1);
    expect(mocks.inspectMaterialInputs.mock.calls.at(-1)?.[0]).toMatchObject({mode:'materials',items:[expect.objectContaining({frameRemovalFps:21})]});
    expect(mocks.inspectMaterialInputs.mock.calls.at(-1)?.[2]).toEqual({version:9,autoRetryEnabled:true,geometryAssistanceEnabled:false,frameSamplingRatio:null,frameSamplingFps:null});
    const calls = mocks.probeAndPlan.mock.calls.length;
    await act(async () => container.querySelector<HTMLButtonElement>('.planner-switch')!.click()); await flush();
    expect(mocks.probeAndPlan).toHaveBeenCalledTimes(calls);
    await act(async () => container.querySelectorAll<HTMLButtonElement>('.quality-option')[2].click()); await flush();
    expect(container.querySelector('.frame-sampling-control output')?.textContent).toBe('12 FPS');
    expect(mocks.inspectMaterialInputs.mock.calls.at(-1)?.[2]).toEqual({version:9,autoRetryEnabled:false,geometryAssistanceEnabled:false,frameSamplingRatio:null,frameSamplingFps:null});
  });

  it('repairs an old draft GPU explicitly on Apple Silicon while keeping assistance off and the default unchanged', async () => {
    const selection = { localDeviceId: "mac", deviceKind: "integratedGpu", selectionConfidence: "uniqueModel" };
    mocks.getGpuSettings.mockResolvedValue({
      settings: { defaultGpu: null, askOnMultipleGpus: true },
      appleSilicon: { unifiedMemoryMb: 24576 },
      inventory: { recommendedDeviceId: "mac", devices: [{
        ...selection, name: "Apple M4 Pro", vendor: "Apple", adapterIndex: 0, totalMemoryMb: null, driver: null,
        colmapCompatible: false, colmapGpuIndex: null, recommended: true, duplicateModel: false,
      }] },
    });
    mocks.checkGeometryCapabilities.mockClear();
    // The initial mount has already saved a concrete selection in this draft.
    await act(async () => root.render(<LanguageProvider><App key="apple-silicon" /></LanguageProvider>));
    await flush();
    const hardware = () => container.querySelector(".generation-hardware")!;
    expect(hardware().textContent).toContain("无法确认所选显卡");
    expect(hardware().textContent).not.toContain("Metal");
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
    const choose = [...hardware().querySelectorAll("button")].find(item => item.textContent === "选择 Apple M4 Pro")!;
    await act(async () => choose.click());
    await flush();
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
    expect(hardware().textContent).toContain("运行时确认");
    const control = container.querySelector<HTMLButtonElement>(".geometry-assistance-switch")!;
    expect(control.disabled).toBe(false);
    expect(control.getAttribute("aria-checked")).toBe("false");
    expect(control.getAttribute("aria-describedby")?.split(" ")).toContain(hardware().querySelector("dl > div:last-child")?.id);
    expect(mocks.setGpuSettings).not.toHaveBeenCalled();
  });

  it('keeps the Beta assistance switch independent of quality, retry and material analysis', async () => {
    const control = () => container.querySelector<HTMLButtonElement>('.geometry-assistance-switch')!;
    expect(control().getAttribute('aria-checked')).toBe('false');
    expect(control().disabled).toBe(false);
    expect(control().textContent).toContain('Beta');
    const priorCalls = mocks.inspectMaterialInputs.mock.calls.length;
    await act(async () => control().click()); await flush();
    expect(control().getAttribute('aria-checked')).toBe('true');
    expect(mocks.inspectMaterialInputs).toHaveBeenCalledTimes(priorCalls);
    await act(async () => container.querySelector<HTMLButtonElement>('.planner-switch')!.click());
    await act(async () => container.querySelectorAll<HTMLButtonElement>('.quality-option')[2].click());
    await flush();
    expect(control().getAttribute('aria-checked')).toBe('true');
    const saved = JSON.parse(localStorage.getItem('ooo-splat-task-workspace-v1')!);
    expect(saved.drafts.find((draft: { id: string }) => draft.id === saved.selected.id)).toMatchObject({ geometryAssistanceEnabled: true, autoRetryEnabled: false, quality: 'high' });
    await act(async () => control().click()); await flush();
    expect(control().getAttribute('aria-checked')).toBe('false');
    const off = JSON.parse(localStorage.getItem('ooo-splat-task-workspace-v1')!);
    expect(off.drafts.find((draft: { id: string }) => draft.id === off.selected.id)).toMatchObject({ geometryAssistanceEnabled: false, autoRetryEnabled: false, quality: 'high' });
  });

  it('leaves the editable draft intact when geometry resources fail admission', async () => {
    mocks.selectVideo.mockResolvedValueOnce('E:/clip.mp4');
    mocks.probeAndPlan.mockResolvedValueOnce({ inputType: 'video', video: { duration:60,width:1920,height:1080,fps:30,totalFrames:1800,hasAlpha:false }, projectionDetection: { sourceIdentity:'clip',confirmedErp:false,requiresChoice:false,supportedErp:false,reason:'',previewJpeg:[] }, imageSequence:null, plan:{estimatedFrames:480} });
    mocks.startInputsPipeline.mockRejectedValueOnce({ code: 'GEOMETRY_UNAVAILABLE', message: '深度与法线辅助暂不可用，请关闭该选项后再生成。' });
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click()); await flush();
    await act(async () => container.querySelector<HTMLButtonElement>('.geometry-assistance-switch')!.click()); await flush();
    expect(container.querySelector('.geometry-assistance-switch')?.getAttribute('aria-checked')).toBe('true');
    await act(async () => container.querySelector<HTMLButtonElement>('.primary-action')!.click()); await flush();
    expect(mocks.startInputsPipeline.mock.calls.at(-1)?.[4]).toMatchObject({geometryAssistanceEnabled:true});
    expect(container.querySelector('.detail-error')?.textContent).toContain('深度与法线辅助暂不可用，请关闭该选项后再生成。');
    expect(container.querySelector('.failure-guidance-dialog')).toBeNull();
    expect(container.querySelector('.material-row')?.textContent).toContain('clip.mp4');
    const control = container.querySelector<HTMLButtonElement>('.geometry-assistance-switch')!;
    expect(control.disabled).toBe(false);
    await act(async () => control.click()); await flush();
    expect(control.getAttribute('aria-checked')).toBe('false');
    expect(container.querySelector('.detail-error')).toBeNull();
  });

  it('starts all three reads in parallel without running inference, even after core readiness', async () => {
    const { checkEngines } = await import("../lib/backend");
    let finish!: (engines: EngineStatus[]) => void;
    vi.mocked(checkEngines).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    mocks.checkGeometryModel.mockClear();
    mocks.getGpuSettings.mockClear();
    mocks.checkGeometryCapabilities.mockClear();
    await act(async () => root.render(<LanguageProvider><App key="slow-core" /></LanguageProvider>));
    await flush();
    expect(mocks.checkGeometryModel).toHaveBeenCalledExactlyOnceWith(false);
    expect(mocks.getGpuSettings).toHaveBeenCalledExactlyOnceWith(false);
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
    await addVideo("slow-core");
    expect(container.querySelector<HTMLButtonElement>(".primary-action")!.disabled).toBe(true);
    await act(async () => finish([brush]));
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
    expect(container.querySelector<HTMLButtonElement>(".primary-action")!.disabled).toBe(false);
  });

  it('keeps the result of an explicit core refresh when the first probe finishes late', async () => {
    const { checkEngines } = await import('../lib/backend');
    let complete!: (engines: EngineStatus[]) => void;
    vi.mocked(checkEngines)
      .mockImplementationOnce(() => new Promise(resolve => { complete = resolve; }))
      .mockResolvedValueOnce([brush]);
    await act(async () => root.render(<LanguageProvider><App key="core-retry" /></LanguageProvider>));
    await flush();
    await act(async () => container.querySelector<HTMLButtonElement>('.projects-pane .refresh-action')!.click());
    await flush();
    expect(useAppStore.getState().engines).toEqual([brush]);
    await act(async () => complete([{ ...brush, canStart: false, detail: 'obsolete timeout' }]));
    await flush();
    expect(useAppStore.getState().engines).toEqual([brush]);
  });

  it.each([false, true])('allows ordinary generation during optional resource checks (queue=%s)', async queued => {
    const { checkEngines } = await import("../lib/backend");
    vi.mocked(checkEngines).mockResolvedValueOnce([brush]);
    let finish!: (model: GeometryModelHealth) => void;
    mocks.checkGeometryModel.mockClear().mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    mocks.checkGeometryCapabilities.mockClear();
    await act(async () => root.render(<LanguageProvider><App key="slow-resources" /></LanguageProvider>));
    await flush();
    await addVideo("ordinary");
    const control = container.querySelector<HTMLButtonElement>(".geometry-assistance-switch")!;
    expect(control.disabled).toBe(true);
    expect(control.getAttribute("aria-checked")).toBe("false");
    expect(container.querySelector(".generation-hardware")?.textContent).toContain("正在检查辅助资源");
    const top = container.querySelector<HTMLButtonElement>(".engine-summary")!;
    await act(async () => top.focus());
    expect(top.getAttribute("data-engines-ready")).toBe("true");
    expect(container.querySelector('[aria-label="MoGe-2"]')?.textContent).toContain("检测中");
    if (queued) {
      await act(async () => container.querySelector<HTMLButtonElement>(".queue-toggle")!.click());
      expect(container.querySelector(".queue-toggle")?.getAttribute("aria-checked")).toBe("true");
    }
    mocks.startInputsPipeline.mockImplementationOnce(() => new Promise(() => undefined));
    const start = container.querySelector<HTMLButtonElement>(".primary-action")!;
    expect(start.disabled).toBe(false);
    await act(async () => start.click());
    expect(mocks.startInputsPipeline.mock.calls[0][4]).toMatchObject({ geometryAssistanceEnabled: false });
    await act(async () => finish({ state: "ready", path: "E:/models/moge2.onnx", detail: "" }));
    expect(container.querySelector('[aria-label="MoGe-2"] .engine-available')?.textContent).toBe("正常");
    expect(mocks.checkGeometryModel).toHaveBeenCalledExactlyOnceWith(false);
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
  });

  const deferModelCheck = async () => {
    const { checkEngines } = await import("../lib/backend");
    vi.mocked(checkEngines).mockResolvedValueOnce([brush]);
    let finish!: (model: GeometryModelHealth) => void;
    mocks.checkGeometryModel.mockClear().mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    mocks.checkGeometryCapability.mockClear();
    mocks.checkGeometryCapabilities.mockClear();
    await act(async () => root.render(<LanguageProvider><App key="pending-model" /></LanguageProvider>));
    await flush();
    return () => act(async () => finish({ state: "ready", path: "E:/models/moge2.onnx", detail: "" }));
  };

  it('keeps the model metadata across completed normals-only and new RGB drafts without probing', async () => {
    const finishModel = await deferModelCheck();
    mocks.inspectMaterialInputs.mockImplementation(async inputs => maskInspection(inputs, { alphaIds: ["alpha"] }));
    await addMaskTestMaterials([maskItem("alpha", { kind: "imageFolder", path: "E:/photos/alpha" })]);
    expect(await readMaskValues()).toEqual(['source-alpha', 'none']);
    expect(mocks.checkGeometryCapability).not.toHaveBeenCalled();
    await finishModel();
    expect(mocks.checkGeometryCapability).not.toHaveBeenCalled();
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
    await act(async () => container.querySelector<HTMLButtonElement>(".geometry-assistance-switch")!.click());
    mocks.startInputsPipeline.mockResolvedValueOnce({
      projectId: project.id, projectPath: project.projectPath, finalPly: project.finalPly, fileSize: 10, splatCount: 10,
      inputImages: 40, registeredImages: 40, registeredRatio: 1, points3d: 10, durationMs: 1, completedAt: project.completedAt,
      warning: null, logsDirectory: "E:/logs",
    });
    await act(async () => container.querySelector<HTMLButtonElement>(".primary-action")!.click());
    await flush();
    expect(mocks.startInputsPipeline.mock.calls[0][4]).toMatchObject({ geometryAssistanceEnabled: true });
    expect(useAppStore.getState().phase).toBe("completed");
    expect(container.querySelector("#completed-task-group-content .project-row.selected")).not.toBeNull();
    expect(mocks.checkGeometryCapability).not.toHaveBeenCalled();
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();

    await act(async () => container.querySelector<HTMLButtonElement>(".new-task-group .group-add-action")!.click());
    await addVideo("rgb");
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
    expect(mocks.checkGeometryCapability).not.toHaveBeenCalled();
    expect(mocks.checkGeometryModel).toHaveBeenCalledExactlyOnceWith(false);
    expect(container.querySelector(".generation-hardware")?.textContent).toContain("运行时确认");
  });

  it('opens a resumable project without starting auxiliary work', async () => {
    const finishModel = await deferModelCheck();
    await act(async () => container.querySelector<HTMLElement>("#completed-task-group-content .project-row")!.click());
    await finishModel();
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
    const failed = { ...project, id: "failed-project", status: "failed" as const, finalPly: null };
    await act(async () => useAppStore.getState().setProjects([project, failed]));
    let finishDetail!: () => void;
    mocks.getProjectTaskDetail.mockImplementationOnce(() => new Promise(resolve => {
      finishDetail = () => resolve({
        project: failed, inputType: "video", sourcePath: "E:/rgb.mov", projectsRoot: "E:/Projects",
        plannerEnabled: true, stage: "failed", progress: 10, video: null, imageSequence: null, logs: [],
      });
    }));
    await act(async () => container.querySelector<HTMLElement>("#unfinished-task-group-content .project-row")!.click());
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
    await act(async () => finishDetail());
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
    expect(mocks.checkGeometryCapability).not.toHaveBeenCalled();
  });

  it.each([true, false])('resumes an interrupted normals check only on the same card after preview (same=%s)', async same => {
    const gpu = { localDeviceId: "test-gpu", deviceKind: "discreteGpu", selectionConfidence: "uniqueModel" };
    if (!same) {
      const hardware = await mocks.getGpuSettings();
      const other = { ...gpu, localDeviceId: "other-gpu" };
      const device = { ...hardware.inventory.devices[0], ...other, adapterIndex: 1, recommended: false, name: "Other GPU" };
      mocks.getGpuSettings.mockResolvedValue({
        settings: { ...hardware.settings, defaultGpu: other },
        inventory: { ...hardware.inventory, devices: [...hardware.inventory.devices, device] },
      });
    }
    const finishModel = await deferModelCheck();
    mocks.inspectMaterialInputs.mockImplementation(async inputs => maskInspection(inputs, { alphaIds: ["alpha"] }));
    await addMaskTestMaterials([maskItem("alpha", { kind: "imageFolder", path: "E:/photos/alpha" })]);
    await finishModel();
    expect(mocks.checkGeometryCapability).not.toHaveBeenCalled();
    await act(async () => container.querySelector<HTMLButtonElement>(".preview-link")!.click());
    await flush();
    expect(mocks.cancelGeometryCapability).not.toHaveBeenCalled();
    await act(async () => container.querySelector<HTMLButtonElement>(".preview-workspace button")!.click());
    await flush();
    expect(mocks.checkGeometryCapability).not.toHaveBeenCalled();
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
    await act(async () => container.querySelector<HTMLElement>(".draft-row")!.click());
    expect(mocks.checkGeometryCapability).not.toHaveBeenCalled();
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
  });

  it('shares resource refresh with the open top bar and keeps a saved reshoot choice until qualified', async () => {
    const { checkEngines } = await import("../lib/backend");
    vi.mocked(checkEngines).mockResolvedValueOnce([brush]);
    await act(async () => container.querySelector<HTMLButtonElement>(".reshoot-link")!.click());
    await flush();
    await act(async () => container.querySelector<HTMLButtonElement>(".geometry-assistance-switch")!.click());
    mocks.checkGeometryModel.mockClear().mockResolvedValueOnce({ state: "invalid", path: null, detail: "hash mismatch" });
    mocks.checkGeometryCapabilities.mockClear();
    await act(async () => root.render(<LanguageProvider><App key="reshoot-retry" /></LanguageProvider>));
    await flush();
    const reshootId = loadTaskWorkspace().drafts.find(item => item.kind === "reshoot")!.id;
    await act(async () => container.querySelector<HTMLButtonElement>(`[data-draft-id="${reshootId}"]`)!.click());
    await flush();
    await addVideo("reshoot");
    const control = container.querySelector<HTMLButtonElement>(".reshoot-task-page .geometry-assistance-switch")!;
    const start = container.querySelector<HTMLButtonElement>(".reshoot-task-page .primary-action")!;
    expect(control.getAttribute("aria-checked")).toBe("true");
    expect(control.disabled).toBe(false);
    expect(start.disabled).toBe(true);
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
    expect(container.querySelector(".generation-hardware")?.textContent).toContain("模型资源不完整");
    await act(async () => container.querySelector<HTMLButtonElement>(".engine-summary")!.focus());
    expect(container.querySelector('[aria-label="MoGe-2"]')?.textContent).toContain("资源校验失败");
    await act(async () => container.querySelector<HTMLButtonElement>('[aria-label="MoGe-2"] button')!.click());
    expect(container.querySelector('[aria-label="MoGe-2"]')?.textContent).toContain("hash mismatch");
    let finish!: (model: GeometryModelHealth) => void;
    mocks.checkGeometryModel.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    await act(async () => container.querySelector<HTMLButtonElement>(".hardware-check-again")!.click());
    expect(container.querySelector('[aria-label="MoGe-2"]')?.textContent).toContain("检测中");
    expect(container.querySelector(".generation-hardware")?.textContent).toContain("正在检查辅助资源");
    expect(mocks.checkGeometryModel.mock.calls).toEqual([[false], [true]]);
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
    expect(start.disabled).toBe(true);
    await act(async () => finish({ state: "ready", path: "E:/models/moge2.onnx", detail: "" }));
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
    expect(container.querySelector('[aria-label="MoGe-2"] .engine-available')?.textContent).toBe("正常");
    expect(start.disabled).toBe(false);
    mocks.startInputsPipeline.mockImplementationOnce(() => new Promise(() => undefined));
    await act(async () => start.click());
    for (const answer of ["good", "same"]) {
      await act(async () => container.querySelector<HTMLInputElement>(`.preflight-dialog input[value="${answer}"]`)!.click());
      await act(async () => container.querySelector<HTMLButtonElement>(".preflight-dialog footer .primary-action")!.click());
    }
    expect(mocks.startInputsPipeline.mock.calls[0][4]).toMatchObject({ geometryAssistanceEnabled: true });
    expect(mocks.startInputsPipeline.mock.calls[0][5]).toBe(project.id);
  });

  it('leaves preview without competing for the renderer device', async () => {
    mocks.checkGeometryCapabilities.mockClear();
    await act(async () => root.render(<LanguageProvider><App key="preview-priority" /></LanguageProvider>));
    await flush();
    expect(container.querySelector(".generation-hardware")?.textContent).toContain("运行时确认");
    await act(async () => container.querySelector<HTMLButtonElement>(".preview-link")!.click());
    await flush();
    expect(mocks.cancelGeometryCapability).not.toHaveBeenCalled();
    expect(container.querySelector(".preview-workspace")).not.toBeNull();
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
    await act(async () => container.querySelector<HTMLButtonElement>(".preview-workspace button")!.click());
    await flush();
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
    expect(container.querySelector(".generation-hardware-states")).toBeNull();
    await act(async () => container.querySelector<HTMLElement>(".draft-row")!.click());
    expect(container.querySelector(".generation-hardware")?.textContent).toContain("运行时确认");
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
  });

  it('retains requested assistance for queue admission while qualification is pending and pauses on failure', async () => {
    await act(async () => container.querySelector<HTMLButtonElement>('.geometry-assistance-switch')!.click());
    mocks.checkGeometryModel.mockImplementationOnce(() => new Promise(() => undefined));
    await act(async () => root.render(<LanguageProvider><App key="queued-capability" /></LanguageProvider>));
    await flush();
    mocks.selectVideo.mockResolvedValueOnce('E:/queue.mp4');
    mocks.probeAndPlan.mockResolvedValueOnce({inputType:'video',video:{duration:60,width:1920,height:1080,fps:30,totalFrames:1800,hasAlpha:false},
      projectionDetection:{sourceIdentity:'queue',confirmedErp:false,requiresChoice:false,supportedErp:false,reason:'',previewJpeg:[]},
      imageSequence:null,plan:{estimatedFrames:480}});
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click());
    await flush();
    expect(container.querySelector<HTMLButtonElement>('.primary-action')!.disabled).toBe(true);
    expect(container.querySelector('.geometry-assistance-switch')?.getAttribute('aria-checked')).toBe('true');
    expect(container.querySelector<HTMLButtonElement>('.geometry-assistance-switch')!.disabled).toBe(false);
    await act(async () => container.querySelector<HTMLButtonElement>('.queue-toggle')!.click());
    await flush();
    expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('true');
    mocks.startInputsPipeline.mockRejectedValueOnce({code:'GEOMETRY_UNAVAILABLE'});
    await act(async () => container.querySelector<HTMLButtonElement>('.primary-action')!.click());
    await flush();
    expect(mocks.startInputsPipeline.mock.calls.at(-1)?.[4]).toMatchObject({geometryAssistanceEnabled:true});
    expect(mocks.startInputsPipeline.mock.calls.at(-1)?.[7]).toMatchObject({ localDeviceId: "test-gpu" });
    expect(mocks.cancelGeometryCapability).not.toHaveBeenCalled();
    expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('false');
    expect(container.querySelector('.geometry-assistance-switch')?.getAttribute('aria-checked')).toBe('true');
    expect(container.querySelector('.detail-error')?.textContent).toContain('深度与法线辅助暂不可用');
  });

  it('submits the next draft on its own card with its saved assistance and pauses on failed admission', async () => {
    const primary = { localDeviceId: "test-gpu", deviceKind: "discreteGpu", selectionConfidence: "uniqueModel" } as const;
    const secondary = { ...primary, localDeviceId: "other-gpu" };
    const first = { ...createGenerationDraft(1), gpuSelection: primary, inputPath: "E:/ordinary.mov" };
    const next = { ...createGenerationDraft(2), gpuSelection: secondary, inputPath: "E:/assisted.mov", geometryAssistanceEnabled: true };
    const third = { ...createGenerationDraft(3), gpuSelection: primary, inputPath: "E:/third.mov" };
    const hardware = await mocks.getGpuSettings();
    const otherGpu = { ...hardware.inventory.devices[0], ...secondary, adapterIndex: 1, recommended: false, name: "Other GPU" };
    mocks.getGpuSettings.mockResolvedValue({ ...hardware, inventory: { ...hardware.inventory, devices: [...hardware.inventory.devices, otherGpu] } });
    mocks.checkGeometryModel.mockResolvedValueOnce({ state: "invalid", path: null, detail: "mismatch" });
    mocks.checkGeometryCapabilities.mockClear();
    mocks.inspectMaterialInputs.mockImplementation(inputs => Promise.resolve(maskInspection(inputs)));
    saveTaskWorkspace([first, next, third], { kind: "draft", id: first.id }, 4);
    await act(async () => root.render(<LanguageProvider><App key="queue-admission-cards" /></LanguageProvider>));
    await flush();
    mocks.startInputsPipeline.mockResolvedValueOnce({
      projectId: project.id, projectPath: project.projectPath, finalPly: project.finalPly, fileSize: 10, splatCount: 10,
      inputImages: 48, registeredImages: 48, registeredRatio: 1, points3d: 10, durationMs: 1, completedAt: project.completedAt,
      warning: null, logsDirectory: "E:/logs",
    }).mockRejectedValueOnce({ code: "GEOMETRY_UNAVAILABLE" });
    mocks.getProjectOverview.mockResolvedValue({ projectsRoot: "E:/Projects", projects: [{ ...project, workspaceTaskId: first.id }] });
    await act(async () => container.querySelector<HTMLButtonElement>(".queue-toggle")!.click());
    await flush();
    expect(container.querySelector(".queue-toggle")?.getAttribute("aria-checked")).toBe("true");
    await act(async () => container.querySelector<HTMLButtonElement>(".primary-action")!.click());
    await flush();
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
    expect(mocks.startInputsPipeline.mock.calls.map(call => [call[3], call[4].geometryAssistanceEnabled, call[7]]))
      .toEqual([[first.id, false, primary], [next.id, true, secondary]]);
    expect(container.querySelector(".queue-toggle")?.getAttribute("aria-checked")).toBe("false");
    expect(container.querySelector(".geometry-assistance-switch")?.getAttribute("aria-checked")).toBe("true");
    expect(loadTaskWorkspace().drafts.find(item => item.id === next.id)).toMatchObject({ geometryAssistanceEnabled: true, gpuSelection: secondary });
  });

  it('requires explicitly turning off saved assistance before starting without a valid capability', async () => {
    await act(async () => container.querySelector<HTMLButtonElement>('.geometry-assistance-switch')!.click()); await flush();
    expect(container.querySelector('.geometry-assistance-switch')?.getAttribute('aria-checked')).toBe('true');
    mocks.checkGeometryModel.mockResolvedValueOnce({ state: "invalid", path: null });
    await act(async()=>root.render(<LanguageProvider><App key="unavailable-capability" /></LanguageProvider>));
    await flush();
    const control=container.querySelector<HTMLButtonElement>('.geometry-assistance-switch')!;
    expect(control.disabled).toBe(false);
    expect(control.getAttribute('aria-checked')).toBe('true');
    expect(container.querySelector('.generation-hardware')?.textContent).toContain('模型资源不完整');
    mocks.selectVideo.mockResolvedValueOnce('E:/clip.mp4');
    mocks.probeAndPlan.mockResolvedValueOnce({inputType:'video',video:{duration:60,width:1920,height:1080,fps:30,totalFrames:1800,hasAlpha:false},
      projectionDetection:{sourceIdentity:'clip',confirmedErp:false,requiresChoice:false,supportedErp:false,reason:'',previewJpeg:[]},
      imageSequence:null,plan:{estimatedFrames:480}});
    mocks.startInputsPipeline.mockImplementationOnce(()=>new Promise(()=>undefined));
    await act(async()=>container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click());
    await flush();
    const start=container.querySelector<HTMLButtonElement>('.primary-action')!;
    expect(start.disabled).toBe(true);
    await act(async()=>start.click());await flush();
    expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
    await act(async()=>control.click());await flush();
    expect(control.getAttribute('aria-checked')).toBe('false');
    expect(control.disabled).toBe(true);
    expect(start.disabled).toBe(false);
    await act(async()=>start.click());await flush();
    expect(mocks.startInputsPipeline.mock.calls.at(-1)?.[4]).toMatchObject({geometryAssistanceEnabled:false});
  });

  it.each(['perspective', 'equirectangular'] as const)('replans quality without redetecting %s or resetting the chosen type', async projection => {
    const video = { duration: 10, width: 200, height: 100 };
    const projectionDetection = { sourceIdentity: 'same-source', confirmedErp: false, requiresChoice: true, supportedErp: true, reason: '', previewJpeg: [] };
    const probe = { inputType: 'video', video, projectionDetection, imageSequence: null, plan: { estimatedFrames: 20 } };
    mocks.selectVideo.mockResolvedValueOnce('E:/clip.mp4');
    mocks.probeAndPlan.mockResolvedValueOnce(probe);
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click()); await flush();
    await act(async () => { const select = container.querySelector<HTMLSelectElement>('.video-type-select')!; select.value = projection; select.dispatchEvent(new Event('change', { bubbles: true })); });
    await act(async()=>container.querySelector<HTMLButtonElement>('.more-settings-button')!.click());
    let finish!: (value: unknown) => void;
    mocks.probeAndPlan.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    await act(async () => container.querySelector<HTMLButtonElement>('.quality-option:not(.selected)')!.click()); await flush();
    expect(container.querySelector('.frame-sampling-control output')?.textContent).toBe('分析中');
    expect(mocks.probeAndPlan).toHaveBeenLastCalledWith('E:/clip.mp4', 'fast', true, { inputType: 'video', video, imageSequence: null, projectionDetection }, expect.any(Function), { version: 9, autoRetryEnabled: true, geometryAssistanceEnabled: false, frameSamplingRatio: null, frameSamplingFps:null });
    expect(container.querySelector('.media-source-status.checking')).toBeNull();
    expect(container.querySelector<HTMLSelectElement>('.video-type-select')?.value).toBe(projection);
    expect(container.querySelector<HTMLButtonElement>('.primary-action')?.disabled).toBe(true);
    // A rapid second change is folded into the pending plan, never another source probe.
    await act(async () => container.querySelectorAll<HTMLButtonElement>('.quality-option')[2].click()); await flush();
    expect(mocks.probeAndPlan).toHaveBeenCalledTimes(2);
    mocks.probeAndPlan.mockResolvedValueOnce({ ...probe, plan: { estimatedFrames: 80 } });
    await act(async () => finish(probe)); await flush();
    expect(mocks.probeAndPlan).toHaveBeenLastCalledWith('E:/clip.mp4', 'high', true, { inputType: 'video', video, imageSequence: null, projectionDetection }, expect.any(Function), { version: 9, autoRetryEnabled: true, geometryAssistanceEnabled: false, frameSamplingRatio: null, frameSamplingFps:null });
    expect(container.querySelector<HTMLSelectElement>('.video-type-select')?.value).toBe(projection);
    expect(container.querySelector<HTMLButtonElement>('.primary-action')?.disabled).toBe(false);
    await act(async () => container.querySelector<HTMLButtonElement>('.quality-option.selected')!.click()); await flush();
    expect(mocks.probeAndPlan).toHaveBeenCalledTimes(3);
    mocks.probeAndPlan.mockResolvedValueOnce(probe);
    await act(async () => container.querySelector<HTMLButtonElement>('.planner-switch')!.click()); await flush();
    expect(mocks.probeAndPlan).toHaveBeenCalledTimes(3);
    expect(container.querySelector('.planner-switch')?.getAttribute('aria-checked')).toBe('false');
  });

  it('finishes the initial video detection once and plans with the latest quality', async () => {
    const video = { duration: 10, width: 200, height: 100 };
    const projectionDetection = { sourceIdentity: 'initial', confirmedErp: true, requiresChoice: false, supportedErp: true, reason: '', previewJpeg: [] };
    const probe = { inputType: 'video', video, projectionDetection, imageSequence: null, plan: { estimatedFrames: 20 } };
    let finish!: (value: unknown) => void;
    mocks.selectVideo.mockResolvedValueOnce('E:/clip.mp4');
    mocks.probeAndPlan.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click()); await flush();
    await act(async () => container.querySelector<HTMLButtonElement>('.quality-option:not(.selected)')!.click()); await flush();
    expect(mocks.probeAndPlan).toHaveBeenCalledTimes(1);
    expect(container.querySelector('.media-source-status.checking')).not.toBeNull();
    mocks.probeAndPlan.mockResolvedValueOnce(probe);
    await act(async () => finish(probe)); await flush();
    expect(mocks.probeAndPlan).toHaveBeenLastCalledWith('E:/clip.mp4', 'fast', true, { inputType: 'video', video, imageSequence: null, projectionDetection }, expect.any(Function), { version: 9, autoRetryEnabled: true, geometryAssistanceEnabled: false, frameSamplingRatio: null, frameSamplingFps:null });
    expect(container.querySelector('.media-source-status.checking')).toBeNull();
    expect(container.querySelector('.media-source-type-line > strong')?.getAttribute('title')).toContain('已识别完整 ERP');
    expect(container.querySelector('.media-source-metadata')).not.toBeNull();
  });

  it('shows an empty prompt and loading, ignores late analysis and invalidates changed-source choices', async () => {
    expect(container.querySelector('.material-empty p')?.textContent).toBe('点击添加，或将视频、图片和图片文件夹拖到这里');
    expect([...container.querySelectorAll('.material-empty button')].map(button => button.textContent)).toEqual(['添加文件','添加文件夹']);
    const probe = { inputType: 'video', video: { duration: 1, width: 200, height: 100 }, imageSequence: null, plan: { estimatedFrames: 6 }, projectionDetection: { sourceIdentity: 'A', confirmedErp: false, requiresChoice: true, supportedErp: true, reason: '', previewJpeg: [] } };
    let first!: (value: unknown) => void, second!: (value: unknown) => void;
    mocks.probeAndPlan.mockImplementationOnce(() => new Promise(resolve => { first = resolve; })).mockImplementationOnce(() => new Promise(resolve => { second = resolve; }));
    mocks.selectVideo.mockResolvedValueOnce('E:/first.mp4').mockResolvedValueOnce('E:/second.mp4');
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click()); await flush();
    expect(container.querySelector('.media-source-status.checking')?.textContent).toBe('正在检测视频类型…');
    expect(container.querySelector<HTMLButtonElement>('.primary-action')!.disabled).toBe(true);
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click()); await flush();
    await act(async () => first({ ...probe, projectionDetection: { ...probe.projectionDetection, confirmedErp: true, requiresChoice: false } })); await flush();
    expect(container.querySelector('.checking')).not.toBeNull();
    expect(container.querySelector('.media-source-status')?.textContent).not.toContain('已识别');
    await act(async () => second(probe)); await flush();
    await act(async () => { const select = container.querySelector<HTMLSelectElement>('.video-type-select')!; select.value = 'equirectangular'; select.dispatchEvent(new Event('change', { bubbles: true })); });
    mocks.probeAndPlan.mockResolvedValueOnce({ ...probe, projectionDetection: { ...probe.projectionDetection, sourceIdentity: 'B' } });
    await act(async () => container.querySelector<HTMLButtonElement>('.quality-option:not(.selected)')!.click()); await flush();
    expect(container.querySelector<HTMLSelectElement>('.video-type-select')!.value).toBe('');
    expect(container.querySelector<HTMLButtonElement>('.primary-action')!.disabled).toBe(true);
    expect(mocks.startPipeline).not.toHaveBeenCalled();
  });

  it('does not auto-start an unconfirmed input when it finishes analysis after the current task', async () => {
    const probe = { inputType: 'video', video: { duration: 1, width: 200, height: 100 }, imageSequence: null, plan: { estimatedFrames: 6 } };
    let finishAnalysis!: (value: unknown) => void;
    mocks.probeAndPlan.mockResolvedValueOnce(probe).mockImplementationOnce(() => new Promise(resolve => { finishAnalysis = resolve; }));
    mocks.selectVideo.mockResolvedValueOnce('E:/running.mp4').mockResolvedValueOnce('E:/unknown.mp4');
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click()); await flush();
    await act(async () => container.querySelector<HTMLButtonElement>('.queue-toggle')!.click()); await flush();
    let finishRun!: (value: unknown) => void;
    mocks.startPipeline.mockImplementationOnce(() => new Promise(resolve => { finishRun = resolve; }));
    await act(async () => container.querySelector<HTMLButtonElement>('.primary-action')!.click()); await flush();
    const workspaceTaskId = mocks.startPipeline.mock.calls[0][4];
    mocks.getProjectOverview.mockResolvedValue({ projectsRoot: 'E:/Projects', projects: [{ ...project, workspaceTaskId }] });
    await act(async () => container.querySelectorAll<HTMLElement>('.draft-row')[1].click());
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click()); await flush();
    expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('true');
    await act(async () => finishRun({ projectId: project.id, projectPath: project.projectPath, finalPly: project.finalPly, fileSize: 10, splatCount: 10, inputImages: 6, registeredImages: 6, registeredRatio: 1, points3d: 10, durationMs: 1, completedAt: project.completedAt, warning: null, logsDirectory: 'E:/logs' })); await flush();
    expect(mocks.startPipeline).toHaveBeenCalledTimes(1);
    await act(async () => finishAnalysis({ ...probe, projectionDetection: { sourceIdentity: 'unknown', confirmedErp: false, requiresChoice: true, supportedErp: true, reason: '', previewJpeg: [] } })); await flush();
    expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('false');
    expect(container.querySelector('.video-type-select')).not.toBeNull();
    expect(container.querySelector('.preflight-dialog')).toBeNull();
    expect(mocks.startPipeline).toHaveBeenCalledTimes(1);
    expect(mocks.cancelPipeline).not.toHaveBeenCalled();
  });

  it.each(['completed', 'failed'] as const)('shows saved panorama processing in the %s project media box', async status => {
    await act(async () => useAppStore.getState().setProjects([{ ...project, status }]));
    mocks.getProjectTaskDetail.mockResolvedValueOnce({ project: { ...project, status }, inputType: 'video', videoProjection: 'equirectangular', sourcePath: 'E:/old.mp4', projectsRoot: 'E:/Projects', plannerEnabled: true, stage: status === 'completed' ? 'completed' : 'trainingSplats', progress: status === 'completed' ? 100 : 60, logs: [] });
    const group = status === 'completed' ? '#completed-task-group-content' : '#unfinished-task-group-content';
    await act(async () => container.querySelector<HTMLElement>(`${group} .project-row`)!.click()); await flush();
    expect(container.querySelector('.source-input-card')).not.toBeNull();
    const media = container.querySelector('.project-detail-page > .project-configuration-detail')!;
    expect((await openStep('probingVideo')).querySelector('.source-input-card')).toBeNull();
    expect(media.querySelector('.source-input-card.readonly .media-source-type-line > strong')?.textContent).toBe('全景视频');
    expect(media.querySelector('.source-input-card.readonly .media-source-status')?.textContent).not.toContain('本任务按');
    expect(media.querySelector('.source-input-card .video-type-select')).toBeNull();
    const masks = [...media.querySelectorAll<HTMLButtonElement>('.source-input-card .material-mask-trigger')];
    expect(masks.map(select => [select.value, select.disabled])).toEqual([['unknown', true], ['unknown', true]]);
    expect(container.querySelector('.mask-ai-entry, .mask-custom-entry')).toBeNull();
    expect(document.body.querySelector('.material-mask-menu')).toBeNull();
    expect(mocks.probeAndPlan).not.toHaveBeenCalled();
  });

  it.each(['completed', 'failed'] as const)('uses saved frozen mask bindings on the actual %s project page without a probe', async status => {
    const saved = {
      background: externalMask({ kind: 'imageFolder', path: 'E:/masks/saved-bg' }, 'saved-bg-v1'),
      foreground: externalMask({ kind: 'images', paths: ['E:/masks/saved-fg.png'] }, 'saved-fg-v1'),
    };
    const item = { ...maskItem('history', { kind: 'imageFolder', path: 'E:/photos' }), identity: 'history-v1', projection: 'perspective', masks: saved };
    const previous = { ...project, status };
    await act(async () => useAppStore.getState().setProjects([previous]));
    mocks.getProjectTaskDetail.mockResolvedValueOnce({
      project: previous, inputType: 'images', sourcePath: 'E:/photos', projectsRoot: 'E:/Projects', plannerEnabled: true, logs: [],
      stage: status === 'completed' ? 'completed' : 'extractingFeatures', progress: status === 'completed' ? 100 : 25,
      inputs: { request: { mode: 'materials', items: [item] }, sources: [], importedReconstruction: false, unused: [] },
    });
    const group = status === 'completed' ? '#completed-task-group-content' : '#unfinished-task-group-content';
    await act(async () => container.querySelector<HTMLElement>(`${group} .project-row`)!.click());
    await flush();
    expect(container.querySelector('.source-input-card')).not.toBeNull();
    const media = container.querySelector('.project-detail-page > .project-configuration-detail')!;
    expect((await openStep('probingVideo')).querySelector('.source-input-card')).toBeNull();
    const controls = [...media.querySelectorAll<HTMLButtonElement>('.source-input-card .material-mask-trigger')];
    expect(controls.map(control => [control.querySelector('.material-mask-value')?.textContent, control.disabled]))
      .toEqual([['saved-bg', true], ['saved-fg.png', true]]);
    expect(container.querySelector('.mask-ai-entry, .mask-custom-entry')).toBeNull();
    expect(document.body.querySelector('.material-mask-menu')).toBeNull();
    expect(mocks.inspectMaterialInputs).not.toHaveBeenCalled();
    expect(mocks.selectMaterialPaths).not.toHaveBeenCalled();
  });

  it('keeps an inline image-order answer across quality replanning', async () => {
    const probe = { inputType: 'images', video: null, imageSequence: { imageCount: 101, width: 200, height: 100, requiresLargeSequenceConfirmation: false }, plan: { estimatedFrames: 101 }, projectionDetection: null };
    mocks.selectVideo.mockResolvedValueOnce('E:/photos');
    mocks.probeAndPlan.mockResolvedValue(probe);
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click()); await flush();
    const order = container.querySelector<HTMLInputElement>('.material-order-options input[value="sequential"]')!;
    await act(async () => order.click());
    await act(async () => container.querySelector<HTMLButtonElement>('.quality-option:not(.selected)')!.click()); await flush();
    expect(container.querySelector<HTMLInputElement>('.material-order-options input[value="sequential"]')?.checked).toBe(true);
    expect(container.querySelector('.preflight-dialog')).toBeNull();
  });

  it('waits for in-flight analysis when a running task finishes during queue activation', async () => {
    const probe = { inputType: 'video', video: { duration: 1, width: 200, height: 100 }, imageSequence: null, plan: { estimatedFrames: 6 } };
    let finishAnalysis!: (value: unknown) => void;
    mocks.probeAndPlan.mockResolvedValueOnce(probe).mockImplementationOnce(() => new Promise(resolve => { finishAnalysis = resolve; }));
    mocks.selectVideo.mockResolvedValueOnce('E:/running.mp4').mockResolvedValueOnce('E:/next.mp4');
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click()); await flush();
    let finishRun!: (value: unknown) => void;
    mocks.startPipeline.mockImplementationOnce(() => new Promise(resolve => { finishRun = resolve; })).mockImplementationOnce(() => new Promise(() => {}));
    await act(async () => container.querySelector<HTMLButtonElement>('.primary-action')!.click()); await flush();
    const workspaceTaskId = mocks.startPipeline.mock.calls[0][4];
    mocks.getProjectOverview.mockResolvedValue({ projectsRoot: 'E:/Projects', projects: [{ ...project, workspaceTaskId }] });
    await act(async () => container.querySelectorAll<HTMLElement>('.draft-row')[1].click());
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click()); await flush();
    await act(async () => container.querySelector<HTMLButtonElement>('.queue-toggle')!.click()); await flush();
    expect(container.querySelector('.preflight-dialog')).toBeNull();
    await act(async () => finishRun({ projectId: project.id, projectPath: project.projectPath, finalPly: project.finalPly, fileSize: 10, splatCount: 10, inputImages: 6, registeredImages: 6, registeredRatio: 1, points3d: 10, durationMs: 1, completedAt: project.completedAt, warning: null, logsDirectory: 'E:/logs' })); await flush();
    expect(mocks.startPipeline).toHaveBeenCalledTimes(1);
    await act(async () => finishAnalysis(probe)); await flush(); await flush();
    expect(mocks.startPipeline).toHaveBeenCalledTimes(2);
    expect(mocks.startPipeline.mock.calls[1][0]).toBe('E:/next.mp4');
  });

  it("adds, selects, and deletes independent standby drafts while retaining one", async () => {
    expect(Array.from(container.querySelectorAll(".group-toggle > span"), (node) => node.textContent)).toEqual(["新任务", "已完成", "未完成"]);
    expect(Array.from(container.querySelectorAll(".task-summary b"), (node) => node.textContent)).toEqual(["1", "1", "0"]);
    const heading = container.querySelector<HTMLElement>(".new-task-group .group-heading")!;
    const add = heading.querySelector<HTMLButtonElement>(".group-add-action")!;
    const newTasksToggle = heading.querySelector<HTMLButtonElement>(".group-toggle")!;
    const queueToggle = heading.querySelector<HTMLButtonElement>(".queue-toggle")!;
    const projectCount = heading.querySelector<HTMLElement>(".group-count")!;
    expect(projectCount.textContent).toBe("1 个项目");
    expect([...heading.children]).toEqual([newTasksToggle, add, queueToggle, projectCount]);
    expect(add.textContent).toBe("新增");
    expect(queueToggle.getAttribute("aria-checked")).toBe("false");
    expect(container.querySelectorAll(".draft-row")).toHaveLength(1);
    await act(async () => add.click());
    expect(container.querySelectorAll(".draft-row")).toHaveLength(2);
    expect(projectCount.textContent).toBe("2 个项目");
    expect(container.querySelector(".task-summary b")?.textContent).toBe("2");
    expect(container.querySelectorAll(".draft-row.selected")).toHaveLength(1);

    const remove = container.querySelectorAll<HTMLButtonElement>(".draft-row .danger-link");
    await act(async () => remove[1].click());
    await act(async () => container.querySelector<HTMLButtonElement>(".draft-row .danger-link")?.click());
    expect(container.querySelectorAll(".draft-row")).toHaveLength(1);
  });

  it("offers file and folder imports from the completed group", async () => {
    const heading = container.querySelector<HTMLElement>(".completed-task-group .group-heading")!;
    const toggle = heading.querySelector<HTMLButtonElement>(".group-toggle")!;
    const add = container.querySelector<HTMLButtonElement>(".completed-import-actions .group-add-action")!;
    const count = heading.querySelector<HTMLElement>(".group-count")!;
    expect(add.textContent).toContain("导入");
    expect(heading.children[0]).toBe(toggle);
    expect(heading.children[1]).toBe(add.parentElement);
    expect(heading.children[2]).toBe(count);
    await act(async () => add.click());
    const actions = container.querySelectorAll<HTMLButtonElement>(".completed-import-menu button");
    expect(Array.from(actions, button => button.textContent)).toEqual(["导入文件", "导入文件夹"]);
    await act(async () => actions[0].click());
    expect(mocks.selectGaussianImportSource).toHaveBeenCalledWith("file");
  });

  it("uses the completed-project layout for imported models and hides irrelevant detail sections", async () => {
    const importedProject: ProjectSummary = {
      ...project,
      id: "33333333-3333-3333-3333-333333333333",
      name: "WuKong",
      taskKind: "import",
      durationMs: null,
      quality: null,
      modelFormat: "ply",
      registeredRatio: null,
      points3d: 618_770,
    };
    mocks.getProjectTaskDetail.mockResolvedValueOnce({
      project: importedProject,
      inputType: null,
      sourcePath: "E:\\GaussianSplatting\\WuKong\\wukong_final.ply",
      projectsRoot: "E:\\Projects",
      plannerEnabled: null,
      estimatedFrames: null,
      stage: null,
      progress: null,
      inputImages: null,
      registeredImages: null,
      video: null,
      imageSequence: null,
      sourceProjectId: null,
      logs: [],
      imported: {
        sourceModelPath: "E:\\GaussianSplatting\\WuKong\\wukong_final.ply",
        format: "ply",
        sourceAvailable: true,
        colmapRoot: "E:\\GaussianSplatting\\WuKong",
        sparseModelPath: "E:\\GaussianSplatting\\WuKong",
        databaseAvailable: false,
        imagesAvailable: false,
        reshootEligible: false,
        reshootReason: "缺少 database.db",
      },
    });
    await act(async () => useAppStore.getState().setProjects([importedProject]));
    await flush();

    const row = container.querySelector<HTMLElement>("#completed-task-group-content .project-row")!;
    expect(Array.from(row.querySelectorAll(".project-stats dt"), node => node.textContent)).toEqual(["PLY", "生成日期", "耗时", "档位"]);
    expect(Array.from(row.querySelectorAll(".project-stats dd"), node => node.textContent).slice(2)).toEqual(["/", "/"]);
    expect(row.querySelector(".project-stats")?.textContent).not.toContain("Gaussian 模型");

    await act(async () => row.click());
    await flush();
    const detail = container.querySelector<HTMLElement>(".project-detail-page")!;
    expect(detail.querySelector(".project-detail-stats")?.children).toHaveLength(4);
    expect(detail.querySelector(".project-configuration-detail")).not.toBeNull();
    expect(detail.querySelector(".path-picker")?.textContent).toContain("wukong_final.ply");
    expect(detail.querySelectorAll(".form-section")).toHaveLength(1);
    expect(detail.textContent).not.toContain("COLMAP");
    expect(detail.querySelector(".quality-settings")).toBeNull();
    expect(detail.querySelector(".acceleration-status")).toBeNull();
    expect(detail.querySelector(".live-process")).toBeNull();
  });

  it("sorts completed projects newest first so a fresh import appears at the top", async () => {
    const oldest = { ...project, id: "00000000-0000-0000-0000-000000000001", name: "Old", completedAt: "2026-10-15T08:00:00Z" };
    const generated = { ...project, id: "00000000-0000-0000-0000-000000000002", name: "Generated", completedAt: "2026-10-16T08:00:00Z" };
    const imported = { ...project, id: "00000000-0000-0000-0000-000000000003", name: "Imported", taskKind: "import" as const, quality: null, completedAt: "2026-10-17T08:00:00Z" };
    await act(async () => useAppStore.getState().setProjects([generated, oldest, imported]));
    await flush();

    expect(Array.from(container.querySelectorAll("#completed-task-group-content .project-title-line strong"), node => node.textContent)).toEqual(["Imported", "Generated", "Old"]);
  });

  it("keeps auto-run session-only and uses a non-button drag indicator", async () => {
    const toggle = container.querySelector<HTMLButtonElement>(".queue-toggle")!;
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    await act(async () => toggle.click());
    expect(toggle.getAttribute("aria-checked")).toBe("true");
    expect(window.localStorage.getItem("ooo-splat-task-workspace-v1")).not.toContain("autoRunNext");

    await act(async () => container.querySelector<HTMLButtonElement>(".group-add-action")?.click());
    const before = Array.from(container.querySelectorAll(".draft-row strong"), (node) => node.textContent);
    expect(container.querySelector(".draft-drag-handle")).toBeNull();
    expect(container.querySelector(".draft-drag-indicator")).not.toBeNull();
    expect(container.querySelector(".draft-drag-indicator")?.tagName).toBe("SPAN");
    const rows = container.querySelectorAll<HTMLElement>(".draft-row");
    await act(async () => rows[1].dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", altKey: true, bubbles: true })));
    const after = Array.from(container.querySelectorAll(".draft-row strong"), (node) => node.textContent);
    expect(after).toEqual([before[1], before[0]]);
    await flush();
    const persisted = JSON.parse(window.localStorage.getItem("ooo-splat-task-workspace-v1") ?? "{}");
    expect(persisted.drafts.map((draft: { ordinal: number }) => draft.ordinal)).toEqual([2, 1]);
  });

  it("starts pointer reordering as soon as a held task card moves beyond the drag threshold", async () => {
    await act(async () => container.querySelector<HTMLButtonElement>(".group-add-action")?.click());
    const before = Array.from(container.querySelectorAll(".draft-row strong"), (node) => node.textContent);
    const rows = container.querySelectorAll<HTMLElement>(".draft-row");
    rows.forEach((row, index) => {
      let captured = false;
      row.setPointerCapture = vi.fn(() => { captured = true; });
      row.hasPointerCapture = vi.fn(() => captured);
      row.releasePointerCapture = vi.fn(() => { captured = false; });
      row.getBoundingClientRect = () => ({ x: 0, y: index * 100, left: 0, top: index * 100, right: 400, bottom: index * 100 + 100, width: 400, height: 100, toJSON: () => ({}) });
    });
    const pointer = (type: string, x: number, y: number) => {
      const event = new MouseEvent(type, { bubbles: true, button: 0, clientX: x, clientY: y });
      Object.defineProperty(event, "pointerId", { value: 7 });
      return event;
    };

    await act(async () => rows[1].dispatchEvent(pointer("pointerdown", 200, 150)));
    expect(container.querySelector(".draft-row.dragging")).toBeNull();
    await act(async () => rows[1].dispatchEvent(pointer("pointermove", 202, 152)));
    expect(container.querySelector(".draft-row.dragging")).toBeNull();
    await act(async () => rows[1].dispatchEvent(pointer("pointermove", 200, 20)));
    expect(rows[1].classList.contains("dragging")).toBe(true);
    await act(async () => rows[1].dispatchEvent(pointer("pointerup", 200, 20)));

    const after = Array.from(container.querySelectorAll(".draft-row strong"), (node) => node.textContent);
    expect(after).toEqual([before[1], before[0]]);
  });

  it("also starts pointer reordering after a stationary 200ms hold", async () => {
    await act(async () => container.querySelector<HTMLButtonElement>(".group-add-action")?.click());
    const before = Array.from(container.querySelectorAll(".draft-row strong"), (node) => node.textContent);
    const rows = container.querySelectorAll<HTMLElement>(".draft-row");
    rows.forEach((row, index) => {
      let captured = false;
      row.setPointerCapture = vi.fn(() => { captured = true; });
      row.hasPointerCapture = vi.fn(() => captured);
      row.releasePointerCapture = vi.fn(() => { captured = false; });
      row.getBoundingClientRect = () => ({ x: 0, y: index * 100, left: 0, top: index * 100, right: 400, bottom: index * 100 + 100, width: 400, height: 100, toJSON: () => ({}) });
    });
    const pointer = (type: string, x: number, y: number) => {
      const event = new MouseEvent(type, { bubbles: true, button: 0, clientX: x, clientY: y });
      Object.defineProperty(event, "pointerId", { value: 8 });
      return event;
    };

    vi.useFakeTimers();
    try {
      await act(async () => rows[1].dispatchEvent(pointer("pointerdown", 200, 150)));
      await act(async () => { vi.advanceTimersByTime(199); });
      expect(container.querySelector(".draft-row.dragging")).toBeNull();
      await act(async () => { vi.advanceTimersByTime(1); });
      expect(rows[1].classList.contains("dragging")).toBe(true);
      await act(async () => {
        rows[1].dispatchEvent(pointer("pointermove", 200, 20));
        rows[1].dispatchEvent(pointer("pointerup", 200, 20));
      });
    } finally {
      vi.useRealTimers();
    }

    const after = Array.from(container.querySelectorAll(".draft-row strong"), (node) => node.textContent);
    expect(after).toEqual([before[1], before[0]]);
  });

  it("accepts one native dropped video inside the material picker and reuses analysis", async () => {
    mocks.classifyDroppedInput.mockResolvedValueOnce({ inputType: "video" });
    mocks.probeAndPlan.mockResolvedValueOnce({
      inputType: "video",
      video: { duration: 12, width: 1920, height: 1080, fps: 30, estimatedFrames: 360, hasAlpha: false, pixelFormat: "yuv420p" },
      imageSequence: null,
      plan: { retentionRatio: 1, samplingFps: 2, estimatedFrames: 24 },
      estimate: { estimatedMs: 1, lowerBoundMs: 1, upperBoundMs: 2, confidence: "low", sampleCount: 0, basis: "drop" },
    });
    const zone = container.querySelector<HTMLElement>(".material-drop-zone")!;
    zone.getBoundingClientRect = () => ({ x: 10, y: 10, left: 10, top: 10, right: 410, bottom: 90, width: 400, height: 80, toJSON: () => ({}) });
    const handler = mocks.onInputDragDrop.mock.calls.at(-1)?.[0] as (event:
      | { type: "enter" | "over" | "drop"; paths: string[]; x: number; y: number }
      | { type: "leave"; paths: [] }) => void;

    await act(async () => handler({ type: "enter", paths: ["E:\\素材\\测试 clip.mov"], x: 20, y: 20 }));
    expect(container.querySelector(".material-drop-prompt")?.textContent).toContain("松开以导入素材");
    expect(container.querySelector(".material-input-content")?.getAttribute("aria-hidden")).toBe("true");
    await act(async () => handler({ type: "leave", paths: [] }));
    expect(container.querySelector(".material-empty")).not.toBeNull();
    expect(container.querySelector(".material-input-content")?.hasAttribute("aria-hidden")).toBe(false);

    await act(async () => handler({ type: "enter", paths: ["E:\\素材\\测试 clip.mov"], x: 20, y: 20 }));
    await act(async () => handler({ type: "drop", paths: ["E:\\素材\\测试 clip.mov"], x: 20, y: 20 }));
    await flush();

    expect(mocks.classifyMaterialPaths).toHaveBeenCalledWith(["E:\\素材\\测试 clip.mov"]);
    expect(mocks.probeAndPlan).toHaveBeenCalledWith("E:\\素材\\测试 clip.mov", "balanced", true, undefined, expect.any(Function), { version: 9, autoRetryEnabled: true, geometryAssistanceEnabled: false, frameSamplingRatio: null, frameSamplingFps:null });
    expect(container.querySelector(".draft-row .project-path")?.textContent).toContain("测试 clip.mov");
  });

  it("serializes rapid starts and automatically runs only the immediate next ready draft", async () => {
    const probe = {
      inputType: "video" as const,
      video: { duration: 12, width: 1920, height: 1080, fps: 30, totalFrames: 360, codec: "h264", rotation: 0, hasAlpha: false, pixelFormat: "yuv420p" },
      imageSequence: null,
      plan: { retentionRatio: 1, samplingFps: 2, estimatedFrames: 24 },
      estimate: { estimatedMs: 1, lowerBoundMs: 1, upperBoundMs: 2, confidence: "low" as const, sampleCount: 0, basis: "queue" },
    };
    mocks.selectVideo.mockResolvedValueOnce("E:\\Media\\first.mp4");
    mocks.selectImageSequence.mockResolvedValueOnce("E:\\Media\\second-images");
    mocks.probeAndPlan.mockImplementation(async (path: string) => path.endsWith("second-images") ? {
      ...probe,
      inputType: "images",
      video: null,
      imageSequence: { imageCount: 29, width: 1920, height: 1080, hasAlpha: false, requiresLargeSequenceConfirmation: false },
      plan: { retentionRatio: 1, samplingFps: 0, estimatedFrames: 29 },
    } : probe);
    await act(async () => container.querySelector<HTMLButtonElement>(".material-input-menu button:first-child")?.click());
    await flush();
    await act(async () => container.querySelector<HTMLButtonElement>(".group-add-action")?.click());
    await act(async () => container.querySelector<HTMLButtonElement>(".material-input-toolbar summary")?.click());
    const imageOption = [...container.querySelectorAll(".material-input-menu button")].find((button) => button.textContent?.includes("添加文件夹"));
    await act(async () => imageOption?.dispatchEvent(new MouseEvent("click", { bubbles: true })));
    await act(async () => container.querySelector<HTMLButtonElement>(".material-input-menu button:first-child")?.click());
    await flush();

    const completedTaskIds: string[] = [];
    let activeStarts = 0;
    let maximumActiveStarts = 0;
    mocks.startPipeline.mockImplementation(async (_path, _quality, _root, _planner, workspaceTaskId: string) => {
      activeStarts += 1;
      maximumActiveStarts = Math.max(maximumActiveStarts, activeStarts);
      await Promise.resolve();
      activeStarts -= 1;
      completedTaskIds.push(workspaceTaskId);
      const suffix = completedTaskIds.length === 1 ? "111111111111" : "222222222222";
      return {
        projectId: `22222222-2222-4222-8222-${suffix}`,
        projectPath: `E:\\Projects\\${suffix}`,
        finalPly: `E:\\Projects\\${suffix}\\final.ply`,
        fileSize: 10, splatCount: 10, inputImages: 24, registeredImages: 24,
        registeredRatio: 1, points3d: 10, durationMs: 10, completedAt: "2026-10-04T00:00:00Z",
        warning: null, logsDirectory: `E:\\Projects\\${suffix}\\logs`,
      };
    });
    mocks.getProjectOverview.mockImplementation(async () => ({
      projectsRoot: "E:\\Projects",
      projects: completedTaskIds.map((workspaceTaskId, index) => ({
        ...project,
        id: index === 0 ? "22222222-2222-4222-8222-111111111111" : "22222222-2222-4222-8222-222222222222",
        name: `queued-${index}`,
        workspaceTaskId,
      })),
    }));

    await act(async () => container.querySelectorAll<HTMLElement>(".draft-row")[0].click());
    await act(async () => container.querySelector<HTMLButtonElement>(".queue-toggle")?.click());
    const start = container.querySelector<HTMLButtonElement>(".primary-action")!;
    await act(async () => {
      start.click();
      start.click();
    });
    await flush();
    await flush();
    await flush();

    expect(container.querySelector('.preflight-dialog')?.textContent).toContain('29');
    expect(mocks.startPipeline).toHaveBeenCalledTimes(1);
    await act(async()=>container.querySelector<HTMLInputElement>('.preflight-accept input')!.click());
    await act(async()=>container.querySelector<HTMLButtonElement>('.preflight-dialog .primary-action')!.click());await flush();await flush();
    expect(mocks.startPipeline).toHaveBeenCalledTimes(2);
    expect(mocks.startPipeline.mock.calls.map((call) => call[0])).toEqual(["E:\\Media\\first.mp4", "E:\\Media\\second-images"]);
    expect(mocks.confirmSmallImageSequence).not.toHaveBeenCalled();
    expect(maximumActiveStarts).toBe(1);
    expect(container.querySelector<HTMLButtonElement>(".queue-toggle")?.getAttribute("aria-checked")).toBe("false");
  });

  it("keeps another draft's media summary and planner toggle independent while a task is running", async () => {
    const probe = {
      inputType: "video" as const,
      video: { duration: 12, width: 1920, height: 1080, fps: 30, totalFrames: 360, codec: "h264", rotation: 0, hasAlpha: false, pixelFormat: "yuv420p" },
      imageSequence: null,
      plan: { retentionRatio: 1, samplingFps: 2, estimatedFrames: 24 },
      estimate: { estimatedMs: 1, lowerBoundMs: 1, upperBoundMs: 2, confidence: "low" as const, sampleCount: 0, basis: "draft isolation" },
    };
    mocks.selectVideo.mockResolvedValueOnce("E:\\Media\\running.mp4").mockResolvedValueOnce("E:\\Media\\next.mp4");
    mocks.probeAndPlan.mockResolvedValue(probe);
    await act(async () => container.querySelector<HTMLButtonElement>(".material-input-menu button:first-child")?.click());
    await flush();
    await act(async () => container.querySelector<HTMLButtonElement>(".group-add-action")?.click());
    await act(async () => container.querySelectorAll<HTMLElement>(".draft-row")[0]?.click());

    let finishRun!: (value: Awaited<ReturnType<typeof mocks.startPipeline>>) => void;
    mocks.startPipeline.mockImplementationOnce(() => new Promise((resolve) => { finishRun = resolve; }));
    await act(async () => container.querySelector<HTMLButtonElement>(".primary-action")?.click());
    await act(async () => Promise.resolve());

    await act(async () => container.querySelectorAll<HTMLElement>(".draft-row")[1]?.click());
    const planner = container.querySelector<HTMLButtonElement>(".planner-switch")!;
    expect(planner.disabled).toBe(false);
    await act(async () => container.querySelector<HTMLButtonElement>(".material-input-menu button:first-child")?.click());
    await flush();
    expect(container.querySelector(".source-metrics")).toBeNull();
    expect(container.querySelector(".material-inspector .media-source-metadata")?.textContent).toContain("1920 × 1080");
    expect(container.querySelector(".material-row-meta")?.textContent).toBe("普通视频");
    await act(async () => planner.click());
    await flush();
    expect(planner.getAttribute("aria-checked")).toBe("false");
    expect(mocks.probeAndPlan).toHaveBeenLastCalledWith("E:\\Media\\next.mp4", "balanced", true, undefined, expect.any(Function), { version: 9, autoRetryEnabled: true, geometryAssistanceEnabled: false, frameSamplingRatio: null, frameSamplingFps:null });
    await act(async () => container.querySelector<HTMLButtonElement>(".group-add-action")?.click());
    expect(container.querySelector<HTMLButtonElement>(".planner-switch")?.getAttribute("aria-checked")).toBe("true");

    await act(async () => finishRun({
      projectId: project.id,
      projectPath: project.projectPath,
      finalPly: project.finalPly!,
      fileSize: project.fileSize!,
      splatCount: project.splatCount!,
      inputImages: 24,
      registeredImages: 24,
      registeredRatio: 1,
      points3d: 10,
      durationMs: 10,
      completedAt: project.completedAt!,
      warning: null,
      logsDirectory: `${project.projectPath}\\logs`,
    }));
    await flush();
  });

  it("keeps another project's historical detail isolated from the active draft", async () => {
    mocks.selectVideo.mockResolvedValueOnce("E:\\Media\\running.mp4");
    mocks.probeAndPlan.mockResolvedValueOnce({
      inputType: "video",
      video: { duration: 12, width: 1920, height: 1080, fps: 30, totalFrames: 360, codec: "h264", rotation: 0, hasAlpha: false, pixelFormat: "yuv420p" },
      imageSequence: null,
      plan: { retentionRatio: 1, samplingFps: 2, estimatedFrames: 24 },
      estimate: { estimatedMs: 1, lowerBoundMs: 1, upperBoundMs: 2, confidence: "low", sampleCount: 0, basis: "detail isolation" },
    });
    await act(async () => container.querySelector<HTMLButtonElement>(".material-input-menu button:first-child")?.click());
    await flush();

    let finishRun!: (value: Awaited<ReturnType<typeof mocks.startPipeline>>) => void;
    mocks.startPipeline.mockImplementationOnce(() => new Promise((resolve) => { finishRun = resolve; }));
    await act(async () => container.querySelector<HTMLButtonElement>(".primary-action")?.click());
    await act(async () => Promise.resolve());
    await act(async () => container.querySelector<HTMLElement>("#completed-task-group-content .project-row")?.click());
    await flush();

    expect(container.querySelector(".project-detail-stats")).not.toBeNull();
    expect(container.querySelector(".cancel-action")).toBeNull();
    expect(container.querySelector(".live-process:not(.historical)")).toBeNull();

    await act(async () => finishRun({
      projectId: project.id,
      projectPath: project.projectPath,
      finalPly: project.finalPly!,
      fileSize: project.fileSize!,
      splatCount: project.splatCount!,
      inputImages: 24,
      registeredImages: 24,
      registeredRatio: 1,
      points3d: 10,
      durationMs: 10,
      completedAt: project.completedAt!,
      warning: null,
      logsDirectory: `${project.projectPath}\\logs`,
    }));
    await flush();
  });

  it("promotes a successful task even when the project overview refresh fails", async () => {
    mocks.selectVideo.mockResolvedValueOnce("E:\\Media\\successful.mp4");
    mocks.probeAndPlan.mockResolvedValueOnce({
      inputType: "video",
      video: { duration: 12, width: 1920, height: 1080, fps: 30, totalFrames: 360, codec: "h264", rotation: 0, hasAlpha: false, pixelFormat: "yuv420p" },
      imageSequence: null,
      plan: { retentionRatio: 1, samplingFps: 2, estimatedFrames: 24 },
      estimate: { estimatedMs: 1, lowerBoundMs: 1, upperBoundMs: 2, confidence: "low", sampleCount: 0, basis: "refresh failure" },
    });
    const completedResult = {
      projectId: "33333333-3333-3333-3333-333333333333",
      projectPath: "E:\\Projects\\新完成项目",
      finalPly: "E:\\Projects\\新完成项目\\final.ply",
      fileSize: 12_345,
      splatCount: 678,
      inputImages: 24,
      registeredImages: 23,
      registeredRatio: 23 / 24,
      points3d: 456,
      durationMs: 10,
      completedAt: "2026-10-06T01:00:00Z",
      warning: null,
      logsDirectory: "E:\\Projects\\新完成项目\\logs",
    };
    mocks.startPipeline.mockResolvedValueOnce(completedResult);
    mocks.getProjectOverview.mockRejectedValueOnce(new Error("project-index busy"));

    await act(async () => container.querySelector<HTMLButtonElement>(".material-input-menu button:first-child")?.click());
    await flush();
    await act(async () => container.querySelector<HTMLButtonElement>(".primary-action")?.click());
    await flush();

    expect(useAppStore.getState().phase).toBe("completed");
    expect(useAppStore.getState().projects.some((item) => item.id === completedResult.projectId)).toBe(true);
    expect(container.querySelector(".pane-header h1")?.textContent).toBe("新完成项目");
    expect(container.querySelector(".project-detail-page .inline-error")?.textContent).toContain("任务已完成，但刷新项目列表失败");
    expect(container.querySelector(".project-detail-page .inline-error")?.textContent).toContain("project-index busy");
    expect(mocks.cancelPipeline).not.toHaveBeenCalled();
  });

  it("ignores a late historical detail response after the active task completes", async () => {
    mocks.selectVideo.mockResolvedValueOnce("E:\\Media\\running-with-history.mp4");
    mocks.probeAndPlan.mockResolvedValueOnce({
      inputType: "video",
      video: { duration: 12, width: 1920, height: 1080, fps: 30, totalFrames: 360, codec: "h264", rotation: 0, hasAlpha: false, pixelFormat: "yuv420p" },
      imageSequence: null,
      plan: { retentionRatio: 1, samplingFps: 2, estimatedFrames: 24 },
      estimate: { estimatedMs: 1, lowerBoundMs: 1, upperBoundMs: 2, confidence: "low", sampleCount: 0, basis: "late history" },
    });
    await act(async () => container.querySelector<HTMLButtonElement>(".material-input-menu button:first-child")?.click());
    await flush();

    let finishRun!: (value: unknown) => void;
    mocks.startPipeline.mockImplementationOnce(() => new Promise((resolve) => { finishRun = resolve; }));
    let finishDetail!: (value: unknown) => void;
    mocks.getProjectTaskDetail.mockImplementationOnce(() => new Promise((resolve) => { finishDetail = resolve; }));
    await act(async () => container.querySelector<HTMLButtonElement>(".primary-action")?.click());
    await act(async () => Promise.resolve());
    await act(async () => container.querySelector<HTMLElement>("#completed-task-group-content .project-row")?.click());
    expect(container.querySelector(".task-detail-loading")).not.toBeNull();

    const completedResult = {
      projectId: "44444444-4444-4444-4444-444444444444",
      projectPath: "E:\\Projects\\并发完成项目",
      finalPly: "E:\\Projects\\并发完成项目\\final.ply",
      fileSize: 42_000,
      splatCount: 1_234,
      inputImages: 24,
      registeredImages: 24,
      registeredRatio: 1,
      points3d: 789,
      durationMs: 20,
      completedAt: "2026-10-06T01:30:00Z",
      warning: null,
      logsDirectory: "E:\\Projects\\并发完成项目\\logs",
    };
    await act(async () => finishRun(completedResult));
    await flush();
    expect(container.querySelector(".pane-header h1")?.textContent).toBe("并发完成项目");

    await act(async () => finishDetail({
      project,
      inputType: "video",
      sourcePath: "E:\\Capture\\input.mp4",
      projectsRoot: "E:\\Projects",
      plannerEnabled: true,
      estimatedFrames: 320,
      stage: "completed",
      progress: 100,
      inputImages: 100,
      registeredImages: 90,
      video: null,
      imageSequence: null,
      sourceProjectId: null,
      logs: [],
    }));
    await flush();

    expect(container.querySelector(".pane-header h1")?.textContent).toBe("并发完成项目");
    expect(useAppStore.getState().phase).toBe("completed");
    expect(mocks.cancelPipeline).not.toHaveBeenCalled();
  });

  it("collapses task groups, persists the preference, and expands new tasks when adding one", async () => {
    const newTasksToggle = container.querySelector<HTMLButtonElement>('[aria-controls="new-task-group-content"]')!;
    await act(async () => newTasksToggle.click());

    expect(newTasksToggle.getAttribute("aria-expanded")).toBe("false");
    expect(container.querySelector<HTMLElement>("#new-task-group-content")?.hidden).toBe(true);
    expect(JSON.parse(window.localStorage.getItem("ooo-splat-task-groups-v1") ?? "{}").new).toBe(false);

    await act(async () => container.querySelector<HTMLButtonElement>(".group-add-action")?.click());
    expect(newTasksToggle.getAttribute("aria-expanded")).toBe("true");
    expect(container.querySelector<HTMLElement>("#new-task-group-content")?.hidden).toBe(false);
  });

  it("offers a reshoot entry on a completed project and creates an incremental reshoot task", async () => {
    // Selected by class rather than by label: the row is translated, so asserting
    // on text would couple this test to the active interface language.
    const reshootButton = container.querySelector<HTMLButtonElement>(".reshoot-link");
    expect(reshootButton).not.toBeNull();

    await act(async () => { reshootButton?.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
    await flush();

    expect(mocks.inspectReshootSource).toHaveBeenCalledWith(project.id);
    expect(mocks.prepareGaussianPreview).not.toHaveBeenCalled();
    expect(container.querySelector(".reshoot-workflow-dialog")).toBeNull();
    expect(container.querySelector(".reshoot-task-page")).not.toBeNull();
    expect(container.querySelector(".reshoot-source-summary")).toBeNull();
    expect(container.querySelector('.reshoot-capture-tips')).toBeNull();
    expect(container.querySelector('.reshoot-task-page')?.textContent).not.toContain('让补拍画面与原素材保持足够重叠，缓慢移动并避免模糊和大量运动物体。');
    expect(container.querySelectorAll(".reshoot-task-page .quality-option:disabled")).toHaveLength(0);
    expect(container.querySelector(".reshoot-task-page .locked-setting")).toBeNull();
    expect(container.querySelector(".reshoot-task-page .quality-option.selected")).not.toBeNull();
    expect(container.querySelector<HTMLButtonElement>(".reshoot-task-page .planner-switch")?.disabled).toBe(false);
    expect(container.querySelector<HTMLButtonElement>(".reshoot-task-page .planner-switch")?.getAttribute("aria-checked")).toBe("true");
    expect(container.querySelector(".reshoot-task-page .planner-switch em")).toBeNull();
  });

  it("defaults automatic retry to enabled independently of legacy source optimization", async () => {
    mocks.inspectReshootSource.mockResolvedValueOnce({
      projectId: project.id,
      projectName: project.name,
      quality: project.quality,
      plannerEnabled: false,
      cameraId: 1,
      cameraModel: "SIMPLE_RADIAL",
      width: 1920,
      height: 1080,
      sourceImageCount: 100,
      eligible: true,
      reason: null,
    });

    await act(async () => container.querySelector<HTMLButtonElement>(".reshoot-link")?.click());
    await flush();

    const planner = container.querySelector<HTMLButtonElement>(".reshoot-task-page .planner-switch");
    expect(planner?.disabled).toBe(false);
    expect(planner?.getAttribute("aria-checked")).toBe("true");
    expect(planner?.textContent).not.toContain("继承源任务");
  });

  it("lets imported projects choose the reshoot quality and automatic optimization", async () => {
    const importedProject: ProjectSummary = {
      ...project,
      taskKind: "import",
      quality: null,
      modelFormat: "spz",
      reshootEligible: true,
    };
    mocks.inspectReshootSource.mockResolvedValueOnce({
      projectId: importedProject.id,
      projectName: importedProject.name,
      quality: "balanced",
      plannerEnabled: true,
      cameraId: 1,
      cameraModel: "SIMPLE_RADIAL",
      width: 1920,
      height: 1080,
      sourceImageCount: 100,
      eligible: true,
      reason: null,
      imported: true,
    });
    await act(async () => useAppStore.setState({ projects: [importedProject] }));
    await act(async () => container.querySelector<HTMLButtonElement>(".reshoot-link")?.click());
    await flush();

    const qualityButtons = container.querySelectorAll<HTMLButtonElement>(".reshoot-task-page .quality-option");
    expect(Array.from(qualityButtons).every(button => !button.disabled)).toBe(true);
    expect(container.querySelector(".reshoot-task-page .locked-setting")).toBeNull();
    await act(async () => qualityButtons[2].click());
    expect(qualityButtons[2].getAttribute("aria-checked")).toBe("true");
    const planner = container.querySelector<HTMLButtonElement>(".reshoot-task-page .planner-switch")!;
    expect(planner.disabled).toBe(false);
    await act(async () => planner.click());
    expect(planner.getAttribute("aria-checked")).toBe("false");
  });

  it.each([false, true].flatMap(allowFallback => ['same', 'different', 'unsure'].map(cameraRelation => ({ allowFallback, cameraRelation }))))('starts reshoot after both answers (Auto Optimize=$allowFallback, camera=$cameraRelation)', async ({ allowFallback, cameraRelation }) => {
    mocks.inspectReshootSource.mockResolvedValue({ projectId:project.id,projectName:project.name,quality:'balanced',plannerEnabled:true,cameraId:1,cameraModel:'SIMPLE_RADIAL',width:1920,height:1080,sourceImageCount:100,eligible:true,reason:null,sourceIdentity:'source-v1',projection:'perspective',warmAvailable:true });
    mocks.selectVideo.mockResolvedValue('E:/new-camera.mov');
    mocks.probeReshootInput.mockResolvedValue({ inputType:'video',imageCount:null,duration:12,preparedWidth:1280,preparedHeight:1920,estimatedFrames:30,hasAlpha:false,maskCount:0,compatible:true,incompatibilityReason:null,sourceIdentity:'input-v1',estimate:{estimatedMs:1000,lowerBoundMs:500,upperBoundMs:2000,confidence:'low',sampleCount:0,basis:''} });
    mocks.startReshootPipeline.mockImplementation(() => new Promise(() => {}));
    await act(async () => container.querySelector<HTMLButtonElement>('.reshoot-link')!.click()); await flush();
    await act(async () => container.querySelector<HTMLButtonElement>('.reshoot-task-page .material-input-menu button:first-child')!.click()); await flush();
    if (!allowFallback) await act(async () => container.querySelector<HTMLButtonElement>('.reshoot-task-page .planner-switch')!.click());
    expect(container.querySelector<HTMLButtonElement>('.reshoot-task-page .planner-switch')?.getAttribute('aria-checked')).toBe(String(allowFallback));
    expect(container.querySelector('.reshoot-task-page .geometry-assistance-switch')?.getAttribute('aria-checked')).toBe('false');
    await act(async () => container.querySelector<HTMLButtonElement>('.reshoot-task-page .primary-action')!.click()); await flush();
    expect(mocks.startReshootPipeline).not.toHaveBeenCalled();
    expect(container.querySelectorAll('.preflight-dialog input:checked')).toHaveLength(0);
    await act(async () => container.querySelector<HTMLInputElement>('.preflight-dialog input[value="good"]')!.click());
    expect(container.querySelector('.preflight-dialog input[type="checkbox"]')).toBeNull();
    expect(container.querySelector('.preflight-dialog')?.textContent).not.toContain('补拍方案');
    expect(mocks.startReshootPipeline).not.toHaveBeenCalled();
    await act(async () => container.querySelector<HTMLButtonElement>('.preflight-dialog footer .primary-action')!.click()); await flush();
    expect(mocks.startReshootPipeline).not.toHaveBeenCalled();
    expect(container.querySelector('.preflight-dialog h2')?.textContent).toBe('补拍素材与原素材的拍摄设置相同吗？');
    expect(container.querySelector('.preflight-dialog input:checked')).toBeNull();
    expect(container.querySelector<HTMLButtonElement>('.preflight-dialog .primary-action')?.disabled).toBe(true);
    await act(async () => container.querySelector<HTMLInputElement>(`.preflight-dialog input[value="${cameraRelation}"]`)!.click());
    await act(async () => container.querySelector<HTMLButtonElement>('.preflight-dialog footer .primary-action')!.click()); await flush();
    expect(mocks.startReshootPipeline).toHaveBeenCalledTimes(1);
    expect(mocks.startReshootPipeline).toHaveBeenCalledWith(expect.objectContaining({plannerEnabled:true,generationPolicy:expect.objectContaining({autoRetryEnabled:allowFallback,geometryAssistanceEnabled:false}),reshootOptions:expect.objectContaining({condition:'good',cameraRelation,allowFallback,sourceIdentity:'source-v1',inputIdentity:expect.any(String),projection:'perspective'})}));
  });

  it("accepts different reshoot resolution while keeping source integrity errors blocking",async()=>{
    mocks.selectVideo.mockResolvedValue("E:/Capture/reshoot.mov");
    mocks.probeAndPlan.mockResolvedValue({inputType:"video",video:{duration:12,fps:30,width:1080,height:1920,hasAlpha:true},imageSequence:null,plan:{estimatedFrames:180}});
    await act(async()=>container.querySelector<HTMLButtonElement>(".reshoot-link")!.click());await flush();
    await act(async()=>container.querySelector<HTMLButtonElement>(".reshoot-task-page .material-input-menu button:first-child")!.click());await flush();
    expect(container.querySelector(".material-inspector .media-source-metadata")?.textContent).toContain("1080 × 1920");
    expect(container.querySelector(".material-row-meta")?.textContent).toBe("普通视频");
    expect(container.querySelector<HTMLButtonElement>(".reshoot-task-page .primary-action")?.disabled).toBe(false);
    expect(container.querySelector(".reshoot-plan.incompatible")).toBeNull();
    mocks.inspectReshootSource.mockResolvedValue({projectId:project.id,eligible:false,reason:"The source reconstruction is unavailable"});
    await act(async()=>container.querySelector<HTMLButtonElement>(".material-input-menu button:first-child")!.click());await flush();
    // Changing only the camera dimensions is allowed; source failure is not.
    expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
  });

  it("keeps an ineligible reshoot source disabled without rendering zero camera metrics", async () => {
    mocks.inspectReshootSource.mockResolvedValue({
      projectId: project.id,
      projectName: project.name,
      quality: project.quality,
      plannerEnabled: false,
      cameraId: 0,
      cameraModel: "",
      width: 0,
      height: 0,
      sourceImageCount: 0,
      eligible: false,
      reason: "The source reconstruction is unavailable",
    });

    await act(async () => {
      container.querySelector<HTMLButtonElement>(".reshoot-link")?.click();
    });
    await flush();

    expect(container.querySelector(".reshoot-source-summary")).toBeNull();
    expect(container.querySelector(".reshoot-task-page .inline-error")).not.toBeNull();
    expect(
      Array.from(container.querySelectorAll<HTMLButtonElement>(".reshoot-task-page .input-picker button"))
        .every((button) => button.disabled),
    ).toBe(true);
  });

  it("shows the original-media rejection inside the reshoot task", async () => {
    mocks.selectVideo.mockResolvedValue("E:\\Capture\\original.mov");
    mocks.probeReshootInput.mockRejectedValue(
      new Error("补拍时不能再次使用原素材，请选择新拍摄的视频或图片序列。"),
    );
    await act(async () => {
      container.querySelector<HTMLButtonElement>(".reshoot-link")?.click();
    });
    await flush();
    await act(async () => {
      container.querySelector<HTMLButtonElement>(".reshoot-task-page .material-input-menu button:first-child")?.click();
    });
    await flush();

    expect(container.querySelector(".reshoot-task-page .material-error")?.textContent).toContain(
      "补拍时不能再次使用原素材",
    );
    expect(container.querySelector<HTMLButtonElement>(".reshoot-task-page .primary-action")?.disabled).toBe(true);
  });

  it("opens a plain preview without the reshoot workflow", async () => {
    const previewButton = container.querySelector<HTMLButtonElement>(".preview-link");

    await act(async () => { previewButton?.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
    await flush();

    expect(container.querySelector(".preview-workspace")).not.toBeNull();
  });

  it("defers a late startup update until preview closes without remounting the viewer", async () => {
    let resolve!: (value: unknown) => void;
    mocks.checkAppUpdate.mockReturnValueOnce(new Promise(done => { resolve = done; }));
    await act(async () => root.unmount());
    root = createRoot(container);
    await act(async () => root.render(<LanguageProvider><App /></LanguageProvider>));
    await flush();
    await act(async () => container.querySelector<HTMLButtonElement>(".preview-link")!.click());
    await flush();
    const viewer = container.querySelector(".preview-workspace");
    await act(async () => resolve({ currentVersion: "0.6.0", status: "updateAvailable", checkedAt: "2026-10-11T08:00:00Z", fromCache: true,
      release: { version: "0.6.1", publishedAt: "2026-10-11T08:00:00Z", notes: { "zh-CN": ["更新"], en: ["Update"] },
        downloads: { github: "https://github.com/ooolabdev/ooosplat/releases/tag/0.6.1", quark: null, quarkCode: null } } }));
    expect(container.querySelector(".preview-workspace")).toBe(viewer);
    expect(container.querySelector(".update-notice-dialog")).toBeNull();
    const back = Array.from(container.querySelectorAll<HTMLButtonElement>("button")).find(button => button.textContent === "返回任务")!;
    await act(async () => back.click());
    await flush();
    expect(container.querySelector(".update-notice-dialog")).not.toBeNull();
  });

  it("keeps the reshoot entry away from unfinished projects", async () => {
    const unfinished = { ...project, status: "cancelled" as const, finalPly: null, completedAt: null };
    await act(async () => { useAppStore.setState({ projects: [unfinished] }); });

    expect(container.querySelector(".reshoot-link")).toBeNull();
    expect(container.querySelector(".resume-link")).not.toBeNull();
  });

  it("switches the complete task workspace to English without reloading", async () => {
    const languageButton = container.querySelector<HTMLButtonElement>(".language-action");
    expect(languageButton?.textContent).toContain("EN");
    expect(languageButton?.title).toBe("中英文切换 / Switch language");

    await act(async () => languageButton?.dispatchEvent(new MouseEvent("click", { bubbles: true })));

    expect(container.textContent).toContain("Create New Task");
    expect(container.querySelector(".projects-pane .pane-header h2")?.textContent).toBe("Task List");
    expect(Array.from(container.querySelectorAll(".group-toggle > span"), node => node.textContent)).toEqual(["New Tasks", "Completed", "Unfinished"]);
    expect(container.textContent).toContain("Start Generation");
    expect(container.textContent).toContain("Checking engines");
    expect(languageButton?.textContent).toContain("中文");
    expect(languageButton?.title).toBe("中英文切换 / Switch language");
    expect(window.localStorage.getItem("ooo-splat-language")).toBe("en");
  });

  it("shows only the selected video's Alpha channel result inside the input box", async () => {
    mocks.selectVideo.mockResolvedValueOnce("E:\\Media\\alpha.mov");
    mocks.probeAndPlan.mockResolvedValueOnce({
      inputType: "video",
      video: {
        duration: 10,
        width: 1920,
        height: 1080,
        fps: 30,
        totalFrames: 300,
        codec: "prores",
        rotation: 0,
        pixelFormat: "yuva444p10le",
        hasAlpha: true,
      },
      imageSequence: null,
      plan: { retentionRatio: 0.5, samplingFps: 15, estimatedFrames: 150 },
      estimate: { estimatedMs: 120_000, lowerBoundMs: 60_000, upperBoundMs: 180_000, confidence: "low", sampleCount: 0, basis: "video" },
    });
    await act(async () => { container.querySelector<HTMLButtonElement>(".material-input-menu button:first-child")?.click(); });
    await flush();

    expect(container.querySelector('.material-inspector .alpha-source-status')?.getAttribute('title')).toBe("检测到 Alpha 通道");
    expect(container.querySelector('.material-inspector .alpha-source-status')?.textContent).toBe("透明通道");
    expect(container.textContent).not.toContain("将自动提取透明画面和 COLMAP Mask");
    expect(container.querySelector('.source-metrics')).toBeNull();

    mocks.selectVideo.mockResolvedValueOnce("E:\\Media\\opaque.mp4");
    mocks.probeAndPlan.mockResolvedValueOnce({
      inputType: "video",
      video: {
        duration: 10,
        width: 1920,
        height: 1080,
        fps: 30,
        totalFrames: 300,
        codec: "h264",
        rotation: 0,
        pixelFormat: "yuv420p",
        hasAlpha: false,
      },
      imageSequence: null,
      plan: { retentionRatio: 0.5, samplingFps: 15, estimatedFrames: 150 },
      estimate: { estimatedMs: 120_000, lowerBoundMs: 60_000, upperBoundMs: 180_000, confidence: "low", sampleCount: 0, basis: "video" },
    });
    await act(async () => { container.querySelector<HTMLButtonElement>(".material-input-menu button:first-child")?.click(); });
    await flush();
    expect(container.querySelectorAll(".material-item")).toHaveLength(2);
    await act(async()=>container.querySelectorAll<HTMLButtonElement>('.material-row-main')[1].click());
    expect(container.querySelector('.alpha-source-status')).toBeNull();
    await act(async()=>container.querySelectorAll<HTMLButtonElement>('.material-row-main')[0].click());
    expect(container.querySelector('.alpha-source-status')?.textContent).toBe("透明通道");
    await act(async()=>container.querySelector<HTMLButtonElement>(".material-remove")!.click());await flush();
    expect(container.querySelector('.alpha-source-status')).toBeNull();
  });

  it("hides the previous live process after selecting new media but keeps new analysis notices", async () => {
    mocks.getAppRuntimeStatus.mockResolvedValueOnce({ pipelineRunning: true, pipelineProjectId: null, pipelineWorkspaceTaskId: null, previewProjectId: null, taskAcceleration: null });
    act(() => window.dispatchEvent(new Event("focus")));
    await flush();
    act(() => useAppStore.setState({
      phase: "failed",
      progress: 64,
      progressMessage: "old task output",
      latestEvent: {
        sequence: 1, timestamp: new Date().toISOString(), kind: "log", level: "error", stage: "failed",
        engine: "system", progress: 64, stageProgress: null, indeterminate: false, message: "old task output",
        current: null, total: null, unit: null, elapsedMs: 1_000, acceleration: null,
      },
      events: [{
        sequence: 1, timestamp: new Date().toISOString(), kind: "log", level: "error", stage: "failed",
        engine: "system", progress: 64, stageProgress: null, indeterminate: false, message: "old task output",
        current: null, total: null, unit: null, elapsedMs: 1_000, acceleration: null,
      }],
    }));
    mocks.selectVideo.mockResolvedValueOnce("E:\\Media\\alpha.mov");
    mocks.probeAndPlan.mockResolvedValueOnce({
      inputType: "video",
      video: { duration: 10, width: 1920, height: 1080, fps: 30, totalFrames: 300, codec: "prores", rotation: 0, pixelFormat: "yuva444p10le", hasAlpha: true },
      imageSequence: null,
      plan: { retentionRatio: 0.5, samplingFps: 15, estimatedFrames: 150 },
      estimate: { estimatedMs: 120_000, lowerBoundMs: 60_000, upperBoundMs: 180_000, confidence: "low", sampleCount: 0, basis: "video" },
    });

    expect(container.querySelector(".live-process")).not.toBeNull();
    mocks.getAppRuntimeStatus.mockResolvedValueOnce({ pipelineRunning: false, pipelineProjectId: null, pipelineWorkspaceTaskId: null, previewProjectId: null, taskAcceleration: null });
    act(() => window.dispatchEvent(new Event("focus")));
    await flush();
    await act(async () => { container.querySelector<HTMLButtonElement>(".material-input-menu button:first-child")?.click(); });
    await flush();

    expect(container.querySelector(".live-process")).toBeNull();
    expect(container.querySelector(".alpha-source-status")).not.toBeNull();
    expect(container.textContent).not.toContain("old task output");
  });

  it("shows a new-media analysis error without restoring the previous process log", async () => {
    act(() => useAppStore.setState({
      events: [{
        sequence: 1, timestamp: new Date().toISOString(), kind: "log", level: "info", stage: "completed",
        engine: "system", progress: 100, stageProgress: 100, indeterminate: false, message: "old completed log",
        current: null, total: null, unit: null, elapsedMs: 1_000, acceleration: null,
      }],
    }));
    mocks.selectVideo.mockResolvedValueOnce("E:\\Media\\broken.mov");
    mocks.probeAndPlan.mockRejectedValueOnce(new Error("Unable to read the selected media"));

    await act(async () => { container.querySelector<HTMLButtonElement>(".material-input-menu button:first-child")?.click(); });
    await flush();

    expect(container.querySelector(".live-process")).toBeNull();
    expect(container.querySelector(".source-analysis-error")?.textContent).toContain("Unable to read the selected media");
    expect(container.querySelector(".inline-error")).toBeNull();
    expect(container.textContent).not.toContain("old completed log");
    mocks.probeAndPlan.mockResolvedValueOnce({ inputType: 'video', video: { duration: 1, width: 1920, height: 1080 }, imageSequence: null, plan: { estimatedFrames: 6 } });
    await act(async () => container.querySelector<HTMLButtonElement>('.media-retry')!.click()); await flush();
    expect(container.querySelector('.source-analysis-error')).toBeNull();
    expect(container.querySelector('.media-source-type-line > strong')?.textContent).toBe('普通视频');
    expect(container.querySelector('.material-inspector .media-source-metadata')?.textContent).toContain('1920 × 1080');
    expect(container.querySelector('.media-source-status')?.textContent).not.toContain('将按');
  });

  it("offers to continue an unfinished project from its checkpoint", async () => {
    const unfinished = { ...project, status: "cancelled" as const, finalPly: null, completedAt: null };
    await act(async () => { useAppStore.setState({ projects: [unfinished] }); });

    const resumeButton = [...container.querySelectorAll("button")].find((button) => button.textContent === "继续生成");
    await act(async () => { resumeButton?.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
    await flush();

    expect(mocks.resumePipeline).toHaveBeenCalledWith(project.id, undefined, expect.any(Object));
    expect(mocks.estimateProjectRuntime).toHaveBeenCalledWith(project.id);
  });

  it('turns off the automatic queue when continuing, even when no engine is ready', async () => {
    await act(async () => container.querySelector<HTMLButtonElement>('.queue-toggle')!.click());
    await flush();
    expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('true');
    const unfinished = { ...project, status: 'failed' as const, finalPly: null, completedAt: null };
    await act(async () => useAppStore.setState({ projects: [unfinished], engines: [{ kind: 'brush', exists: false, canStart: false, path: 'missing', detail: '', version: null, cpuOnly: null, acceleration: null }] }));
    await act(async () => container.querySelector<HTMLElement>('#unfinished-task-group-content .project-row')!.click());
    await flush();
    const action = container.querySelector<HTMLButtonElement>('.unfinished-task-detail .primary-action')!;
    expect(action.disabled).toBe(false);
    let finish!: (result: unknown) => void;
    mocks.resumePipeline.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    await act(async () => action.click());
    await flush();
    expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('false');
    await act(async () => finish({ projectId: project.id, projectPath: project.projectPath, finalPly: project.finalPly,
      fileSize: 100, splatCount: 10, inputImages: 100, registeredImages: 90, registeredRatio: .9,
      points3d: 1, durationMs: 1000, completedAt: project.completedAt, warning: null, logsDirectory: 'logs' }));
    await flush();
    expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('false');
    expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
    expect(mocks.startPipeline).not.toHaveBeenCalled();
  });

  it("keeps a resumed project in the completed list when the first catalog refresh misses it", async () => {
    const unfinished = { ...project, status: "failed" as const, finalPly: null, completedAt: null };
    await act(async () => { useAppStore.setState({ projects: [unfinished] }); });
    mocks.getProjectOverview.mockResolvedValue({ projectsRoot: "E:\\Projects", projects: [] });

    const resumeButton = [...container.querySelectorAll("button")].find((button) => button.textContent === "继续生成");
    await act(async () => { resumeButton?.click(); });
    await flush();

    const completed = useAppStore.getState().projects.find((item) => item.id === project.id);
    expect(completed).toMatchObject({ status: "completed", finalPly: project.finalPly });
    expect(container.querySelector(`#completed-task-group-content .project-row`)).not.toBeNull();
    expect(container.querySelector(`#unfinished-task-group-content .project-row`)).toBeNull();
  });

  it("shows actionable mapper guidance and opens the validated project log folder", async () => {
    const unfinished = { ...project, status: "failed" as const, finalPly: null, completedAt: null };
    mocks.getProjectOverview.mockResolvedValue({ projectsRoot: "E:\\Projects", projects: [unfinished] });
    mocks.resumePipeline.mockRejectedValueOnce({
      code: "pipeline_failed",
      message: "Could not find a good initial image pair",
      failedStage: "reconstructing",
      engine: "colmap",
      failureKind: "mapper_source",
      projectId: project.id,
    });
    await act(async () => { useAppStore.setState({ projects: [unfinished] }); });

    const resumeButton = [...container.querySelectorAll("button")].find((button) => button.textContent === "继续生成");
    await act(async () => { resumeButton?.click(); });
    await flush();

    const dialog = container.querySelector<HTMLElement>(".failure-guidance-dialog");
    expect(dialog).not.toBeNull();
    expect(dialog?.textContent).toContain("COLMAP");
    expect(dialog?.textContent).toContain("Could not find a good initial image pair");

    await act(async () => { dialog?.querySelector<HTMLButtonElement>("button.secondary")?.click(); });
    await flush();
    expect(mocks.revealProjectLogs).toHaveBeenCalledWith(project.id);

    const closeButton = dialog?.querySelector<HTMLButtonElement>("button.primary");
    expect(closeButton?.textContent).toBe("关闭");
    expect(dialog?.textContent).not.toContain("继续生成");
    await act(async () => { closeButton?.click(); });
    await flush();
    expect(container.querySelector(".failure-guidance-dialog")).toBeNull();
    expect(mocks.resumePipeline).toHaveBeenCalledOnce();
    expect([...container.querySelectorAll<HTMLButtonElement>("button")].some(button => button.textContent === "继续生成" && !button.disabled)).toBe(true);
  });

  it('opens the failure dialog only after the evidence and both thumbnail decodes finish', async () => {
    const unfinished = { ...project, status:'failed' as const, finalPly:null, completedAt:null };
    const hint: import('../types/tasks').MapperConnectionHint = {taskId:'failed-task',runId:'failed-run',kind:'initialization',views:[
      {name:'first.jpg',source:null,timestampMs:null,thumbnail:[255,216,255,217]},
      {name:'second.jpg',source:null,timestampMs:null,thumbnail:[255,216,255,217]},
    ]};
    let resolveHint!: (hint: import('../types/tasks').MapperConnectionHint)=>void;
    mocks.getMapperConnectionHint.mockImplementationOnce(()=>new Promise(resolve=>{resolveHint=resolve;}));
    mocks.resumePipeline.mockRejectedValueOnce({code:'pipeline_failed',message:'Failed to create any sparse model',failedStage:'reconstructing',engine:'colmap',failureKind:'mapper_source',projectId:project.id,taskId:hint.taskId,runId:hint.runId});
    mocks.getProjectOverview.mockResolvedValue({projectsRoot:'E:/Projects',projects:[unfinished]});
    const resolves: Array<()=>void> = [];
    const decode = vi.fn(()=>new Promise<void>(resolve=>resolves.push(resolve)));
    const original = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype,'decode');
    Object.defineProperty(HTMLImageElement.prototype,'decode',{configurable:true,value:decode});
    try {
      await act(async()=>useAppStore.setState({projects:[unfinished]}));
      await act(async()=>[...container.querySelectorAll<HTMLButtonElement>('button')].find(button=>button.textContent==='继续生成')!.click());
      await flush();
      expect(mocks.getMapperConnectionHint).toHaveBeenCalledWith(hint.taskId,hint.runId);
      expect(container.querySelector('.failure-guidance-dialog')).toBeNull();
      expect(container.querySelector('.failure-guidance-loading')?.textContent).toBe('');
      expect(container.querySelector('.failure-guidance-loading-backdrop')?.getAttribute('aria-label')).toBe('加载数据');
      expect(container.querySelector('.failure-guidance-loading .spin')).not.toBeNull();
      expect(document.activeElement).toBe(container.querySelector('.failure-guidance-backdrop'));
      await act(async()=>resolveHint(hint));
      await flush();
      expect(decode).toHaveBeenCalledTimes(2);
      expect(container.querySelector('.failure-guidance-dialog')).toBeNull();
      expect(container.querySelector('.failure-guidance-loading')).not.toBeNull();
      await act(async()=>resolves[0]());
      expect(container.querySelector('.failure-guidance-dialog')).toBeNull();
      expect(container.querySelector('.failure-guidance-loading')).not.toBeNull();
      await act(async()=>resolves[1]());
      await flush();
      const dialog=container.querySelector('.failure-guidance-dialog');
      expect(container.querySelector('.failure-guidance-loading')).toBeNull();
      expect(document.activeElement).toBe(container.querySelector('.failure-guidance-backdrop'));
      expect(dialog?.textContent).toContain('无法从素材中还原拍摄空间');
      expect([...dialog!.querySelectorAll('img')].map(image=>image.alt)).toEqual(['first.jpg','second.jpg']);
      expect(mocks.getMapperConnectionHint).toHaveBeenCalledTimes(1);
      expect(dialog?.querySelector<HTMLButtonElement>('.primary')?.disabled).toBe(false);
      expect(dialog?.querySelector<HTMLButtonElement>('.primary')?.textContent).toBe('关闭');
    } finally {
      if(original) Object.defineProperty(HTMLImageElement.prototype,'decode',original);
      else Reflect.deleteProperty(HTMLImageElement.prototype,'decode');
    }
  });

  it.each([false,true])('still opens the error dialog if the optional evidence is absent or unreadable (%s)',async reject=>{
    const unfinished={...project,status:'failed' as const,finalPly:null};
    mocks.getProjectOverview.mockResolvedValue({projectsRoot:'E:/Projects',projects:[unfinished]});
    if(reject) mocks.getMapperConnectionHint.mockRejectedValueOnce(new Error('hint unavailable'));
    else mocks.getMapperConnectionHint.mockResolvedValueOnce(null);
    mocks.resumePipeline.mockRejectedValueOnce({code:'pipeline_failed',message:'Failed to create any sparse model',failedStage:'reconstructing',engine:'colmap',failureKind:'mapper_source',projectId:project.id,taskId:'failed-task',runId:'failed-run'});
    await act(async()=>useAppStore.setState({projects:[unfinished]}));
    await act(async()=>[...container.querySelectorAll<HTMLButtonElement>('button')].find(button=>button.textContent==='继续生成')!.click());
    await flush();
    expect(container.querySelector('.failure-guidance-dialog h2')?.textContent).toBe('无法从素材中还原拍摄空间');
    expect(container.querySelector('.failure-guidance-dialog .mapper-connection-hint')).toBeNull();
    expect(container.querySelector('.failure-guidance-loading')).toBeNull();
  });

  it('does not reopen an old failure after a new attempt supersedes its pending evidence',async()=>{
    const unfinished={...project,status:'failed' as const,finalPly:null};
    const hint: import('../types/tasks').MapperConnectionHint={taskId:'failed-task',runId:'old-run',kind:'initialization',views:[
      {name:'first.jpg',source:null,timestampMs:null,thumbnail:null},{name:'second.jpg',source:null,timestampMs:null,thumbnail:null},
    ]};
    let resolveHint!: (hint:import('../types/tasks').MapperConnectionHint)=>void;
    mocks.getMapperConnectionHint.mockImplementationOnce(()=>new Promise(resolve=>{resolveHint=resolve;}));
    mocks.getProjectOverview.mockResolvedValue({projectsRoot:'E:/Projects',projects:[unfinished]});
    mocks.resumePipeline.mockRejectedValueOnce({code:'pipeline_failed',message:'Failed to create any sparse model',failedStage:'reconstructing',engine:'colmap',failureKind:'mapper_source',projectId:project.id,taskId:hint.taskId,runId:hint.runId})
      .mockRejectedValueOnce({code:'pipeline_failed',message:'Unable to read database',failedStage:'reconstructing',engine:'colmap',failureKind:'mapper_storage',classificationVersion:1,projectId:project.id});
    await act(async()=>useAppStore.setState({projects:[unfinished]}));
    const clickContinue=()=>act(async()=>[...container.querySelectorAll<HTMLButtonElement>('button')].find(button=>button.textContent==='继续生成')!.click());
    await clickContinue(); await flush();
    expect(container.querySelector('.failure-guidance-dialog')).toBeNull();
    expect(container.querySelector('.failure-guidance-loading')).not.toBeNull();
    await clickContinue(); await flush();
    expect(mocks.resumePipeline).toHaveBeenCalledTimes(2);
    expect(container.querySelector('.failure-guidance-dialog h2')?.textContent).toBe('重建文件访问失败');
    expect(container.querySelector('.failure-guidance-loading')).toBeNull();
    await act(async()=>resolveHint(hint)); await flush();
    expect(container.querySelector('.failure-guidance-dialog h2')?.textContent).toBe('重建文件访问失败');
    expect(container.querySelector('.failure-guidance-dialog .mapper-connection-hint')).toBeNull();
    expect(container.querySelector('.failure-guidance-loading')).toBeNull();
  });

  it('shows the approved memory protection suggestion directly in the failure dialog', async () => {
    const message = '初始点数（4000001）超过本次生成的显存保护上限（4000000）。建议降低档位或减少素材量后重新生成。';
    mocks.resumePipeline.mockRejectedValueOnce({ code: 'pipeline_failed', message: `外部进程执行失败：${message}`, failedStage: 'trainingSplats', engine: 'system', projectId: project.id });
    await act(async () => useAppStore.setState({ projects: [{ ...project, status: 'failed', finalPly: null }] }));
    await act(async () => { [...container.querySelectorAll('button')].find(button => button.textContent === '继续生成')?.click(); });
    await flush();
    expect(container.querySelector('.failure-guidance-dialog > p')?.textContent).toBe(message);
    expect(container.querySelector('.failure-guidance-dialog > ul')).toBeNull();
  });

  it('shows the approved project path explanation without speculative reconstruction tips', async () => {
    const message = '项目路径过长，请选择层级较少的保存位置，或缩短项目名称。';
    const raw = `文件读写失败：${message}\nengine_path_budget_role=undistort_output_image; path_utf16_units=260; limit=259`;
    mocks.resumePipeline.mockRejectedValueOnce({ code: 'pipeline_failed', message: raw, failedStage: 'extractingFeatures', engine: 'system', classificationVersion: 1, projectId: project.id });
    await act(async () => useAppStore.setState({ projects: [{ ...project, status: 'failed', finalPly: null }] }));
    await act(async () => { [...container.querySelectorAll('button')].find(button => button.textContent === '继续生成')?.click(); });
    await flush();
    expect(container.querySelector('.failure-guidance-dialog > p')?.textContent).toBe(message);
    expect(container.querySelector('.failure-guidance-dialog > ul')).toBeNull();
    expect(container.querySelector('.failure-guidance-dialog .mapper-connection-hint')).toBeNull();
    expect(container.querySelector('.inline-error .compact-error')?.textContent).toBe(message);
  });

  it.each([
    ["brush_out_of_memory", "trainingSplats", "brush", "训练显存不足", "Not enough GPU memory for training"],
    ["brush_resource_limit", "trainingSplats", "brush", "GPU 资源超出限制", "GPU resource limit exceeded"],
    ["colmap_crash", "reconstructing", "colmap", "COLMAP 进程异常终止", "COLMAP terminated abnormally"],
    ["mapper_storage", "reconstructing", "colmap", "重建文件访问失败", "Reconstruction file access failed"],
    ["brush_dataset", "trainingSplats", "brush", "训练数据读取失败", "Training data could not be read"],
    [undefined, "reconstructing", "colmap", "任务未能完成", "The task could not finish"],
  ])("shows versioned %s guidance without inferring a different cause from raw logs", async (failureKind, failedStage, engine, zh, en) => {
    const message = "wgpu error: Out of Memory\nAn IO error happened\nFailed to create any sparse model";
    mocks.resumePipeline.mockRejectedValueOnce({ code: "pipeline_failed", message, failedStage, engine, failureKind, classificationVersion: 1, projectId: project.id });
    await act(async () => useAppStore.setState({ projects: [{ ...project, status: "failed", finalPly: null, completedAt: null }] }));
    await act(async () => [...container.querySelectorAll("button")].find(button => button.textContent === "继续生成")?.click());
    await flush();
    expect(container.querySelector(".failure-guidance-dialog h2")?.textContent).toBe(zh);
    expect(container.querySelector(".inline-error .compact-error")?.textContent).toBe(zh);
    expect(container.querySelector(".failure-guidance-dialog pre")?.textContent).toBe(message);
    expect(container.querySelector(".failure-guidance-dialog")?.textContent).not.toContain("重新拍摄时缓慢");
    expect(container.querySelector(".failure-guidance-dialog .primary")?.textContent).toBe("关闭");
    await act(async () => container.querySelector<HTMLButtonElement>(".language-action")?.click());
    expect(container.querySelector(".failure-guidance-dialog h2")?.textContent).toBe(en);
    expect(container.querySelector(".failure-guidance-dialog .primary")?.textContent).toBe("Close");
  });

  it("classifies Brush dataset read errors separately and translates the open dialog", async () => {
    const unfinished = { ...project, status: "failed" as const, finalPly: null, completedAt: null };
    mocks.resumePipeline.mockRejectedValueOnce({
      code: "pipeline_failed",
      message: "IO error while loading dataset: early eof",
      failedStage: "trainingSplats",
      engine: "brush",
      failureKind: "brush_dataset",
      projectId: project.id,
    });
    await act(async () => { useAppStore.setState({ projects: [unfinished] }); });
    const resumeButton = [...container.querySelectorAll("button")].find((button) => button.textContent === "继续生成");
    await act(async () => { resumeButton?.click(); });
    await flush();

    const heading = container.querySelector<HTMLElement>(".failure-guidance-dialog h2")!;
    const chineseHeading = heading.textContent;
    expect(container.querySelector(".failure-guidance-dialog")?.textContent).toContain("early eof");
    await act(async () => { container.querySelector<HTMLButtonElement>(".language-action")?.click(); });
    expect(heading.textContent).not.toBe(chineseHeading);
  });

  it("does not show failure guidance for a cancelled run", async () => {
    const unfinished = { ...project, status: "cancelled" as const, finalPly: null, completedAt: null };
    mocks.resumePipeline.mockRejectedValueOnce({ code: "cancelled", message: "cancelled", projectId: project.id });
    await act(async () => { useAppStore.setState({ projects: [unfinished] }); });
    const resumeButton = [...container.querySelectorAll("button")].find((button) => button.textContent === "继续生成");
    await act(async () => { resumeButton?.click(); });
    await flush();
    expect(container.querySelector(".failure-guidance-dialog")).toBeNull();
  });

  it.each([false, true])('closes a failure before project creation without repeating the run (newer snapshot: %s)', async stale => {
    mocks.selectMaterialPaths.mockResolvedValueOnce(['E:/before-project.mov']);
    mocks.probeAndPlan.mockResolvedValueOnce({ inputType: 'video', video: { duration: 10, fps: 30, width: 800, height: 600 }, imageSequence: null, plan: { estimatedFrames: 80 } });
    mocks.startInputsPipeline.mockImplementationOnce(async (...args) => {
      throw { code: 'pipeline_failed', message: 'Preparation failed before project binding', engine: 'system',
        taskId: args[3], runId: 'failed-before-project', projectId: null };
    });
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click());
    await flush();
    await act(async () => container.querySelector<HTMLButtonElement>('.primary-action')!.click());
    await flush();
    const taskId = mocks.startInputsPipeline.mock.calls[0][3];
    const action = container.querySelector<HTMLButtonElement>('.failure-guidance-dialog .primary')!;
    expect(action.textContent).toBe('关闭');
    expect(action.disabled).toBe(false);
    expect(container.querySelector('.failure-guidance-dialog')?.textContent).not.toContain('继续生成');
    expect(container.querySelector<HTMLButtonElement>('.failure-guidance-dialog .secondary')!.disabled).toBe(true);
    if (stale) {
      await publishTask(sharedTask({ task_id: taskId, run_id: 'newer-run', project_id: null, project_path: null,
        status: 'failed', stage: null, revision: 2, result: null }));
    }
    await act(async () => action.click());
    await flush();
    expect(mocks.continueTaskPipeline).not.toHaveBeenCalled();
    expect(mocks.resumePipeline).not.toHaveBeenCalled();
    expect(mocks.startInputsPipeline).toHaveBeenCalledOnce();
    expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('false');
    expect(container.querySelector('.failure-guidance-dialog')).toBeNull();
  });

  it("offers voluntary reporting for a generic failure even with analytics off", async () => {
    mocks.initializeTelemetry.mockResolvedValue({ analyticsEnabled: false, consentDecided: true, deliveryStatus: "configured" });
    await act(async () => { root.render(<LanguageProvider><App key="analytics-disabled" /></LanguageProvider>); }); await flush();
    mocks.resumePipeline.mockRejectedValueOnce({ code: "pipeline_failed", message: "engine failed", failedStage: "matching", engine: "colmap", projectId: project.id, failureId: "failure-token" });
    await act(async () => { useAppStore.setState({ projects: [{ ...project, status: "failed", finalPly: null }] }); });
    await act(async () => { [...container.querySelectorAll("button")].find(button => button.textContent === "继续生成")?.click(); }); await flush();
    const report = [...container.querySelectorAll("button")].find(button => button.textContent === "发送错误报告");
    expect(report?.disabled).toBe(false); expect(mocks.sendErrorReport).not.toHaveBeenCalled();
    expect(container.querySelector(".failure-guidance-dialog h2")?.textContent).toBe("任务未能完成");
    expect(mocks.setTelemetryConsent).not.toHaveBeenCalled();
  });

  it("turns analytics off immediately and preserves the task error when saving fails", async () => {
    let rejectSave!: (reason: Error) => void;
    mocks.setTelemetryConsent.mockImplementationOnce(() => new Promise((_, reject) => { rejectSave = reject; }));
    await act(async () => useAppStore.getState().setError("Original generation failure"));
    await act(async () => container.querySelector<HTMLButtonElement>('.settings-action:not(.language-action)')!.click());
    await act(async () => container.querySelector<HTMLButtonElement>('#settings-tab-privacy')!.click());
    const toggle = () => container.querySelector<HTMLButtonElement>('.privacy-switch')!;
    expect(toggle().getAttribute('aria-checked')).toBe('true');
    await act(async () => toggle().click());
    expect(toggle().getAttribute('aria-checked')).toBe('false');
    expect(toggle().disabled).toBe(true);
    expect(mocks.setTelemetryConsent).toHaveBeenCalledExactlyOnceWith(false);
    await act(async () => rejectSave(new Error('settings write denied'))); await flush();
    expect(toggle().getAttribute('aria-checked')).toBe('false');
    expect(toggle().disabled).toBe(false);
    expect(container.querySelector('.settings-dialog [role="alert"]')?.textContent).toContain('settings write denied');
    expect(useAppStore.getState().error).toBe('Original generation failure');
    expect(mocks.prepareErrorReport).not.toHaveBeenCalled();
  });

  it("enables analytics only after a successful save without clearing a generation error", async () => {
    mocks.initializeTelemetry.mockResolvedValueOnce({ analyticsEnabled: false, consentDecided: true, deliveryStatus: 'configured' });
    await act(async () => root.render(<LanguageProvider><App key="privacy-save" /></LanguageProvider>)); await flush();
    await act(async () => useAppStore.getState().setError('Existing engine failure'));
    await act(async () => container.querySelector<HTMLButtonElement>('.settings-action:not(.language-action)')!.click());
    await act(async () => container.querySelector<HTMLButtonElement>('#settings-tab-privacy')!.click());
    let finishSave!: (value: { analyticsEnabled: boolean; consentDecided: boolean; deliveryStatus: string }) => void;
    mocks.setTelemetryConsent.mockImplementationOnce(() => new Promise(resolve => { finishSave = resolve; }));
    const toggle = () => container.querySelector<HTMLButtonElement>('.privacy-switch')!;
    await act(async () => toggle().click());
    expect(toggle().getAttribute('aria-checked')).toBe('false');
    expect(toggle().disabled).toBe(true);
    await act(async () => finishSave({ analyticsEnabled: true, consentDecided: true, deliveryStatus: 'configured' })); await flush();
    expect(toggle().getAttribute('aria-checked')).toBe('true');
    expect(useAppStore.getState().error).toBe('Existing engine failure');
  });

  it("honors fail-closed preference responses and confines their errors to privacy settings", async () => {
    mocks.setTelemetryConsent.mockResolvedValueOnce({ analyticsEnabled: false, consentDecided: true, deliveryStatus: 'configured', settingsError: 'cannot persist privacy choice' });
    await act(async () => useAppStore.getState().setError('Keep original task error'));
    await act(async () => container.querySelector<HTMLButtonElement>('.settings-action:not(.language-action)')!.click());
    await act(async () => container.querySelector<HTMLButtonElement>('#settings-tab-privacy')!.click());
    await act(async () => container.querySelector<HTMLButtonElement>('.privacy-switch')!.click()); await flush();
    expect(container.querySelector('.privacy-switch')?.getAttribute('aria-checked')).toBe('false');
    expect(container.querySelector('.settings-dialog [role="alert"]')?.textContent).toContain('cannot persist privacy choice');
    expect(useAppStore.getState().error).toBe('Keep original task error');
    mocks.setTelemetryConsent.mockResolvedValueOnce({ analyticsEnabled: false, consentDecided: true, deliveryStatus: 'configured', settingsError: 'enable save failed' });
    await act(async () => container.querySelector<HTMLButtonElement>('.privacy-switch')!.click()); await flush();
    expect(container.querySelector('.privacy-switch')?.getAttribute('aria-checked')).toBe('false');
    expect(container.querySelector('.settings-dialog [role="alert"]')?.textContent).toContain('enable save failed');
    expect(useAppStore.getState().error).toBe('Keep original task error');
  });

  it("keeps initialization failures fail-closed and ignores an unmounted initialization response", async () => {
    let completeOld!: (value: { analyticsEnabled: boolean; consentDecided: boolean; deliveryStatus: string }) => void;
    mocks.initializeTelemetry.mockImplementationOnce(() => new Promise(resolve => { completeOld = resolve; }));
    await act(async () => root.render(<LanguageProvider><App key="old-privacy-init" /></LanguageProvider>));
    mocks.initializeTelemetry.mockRejectedValueOnce(new Error('damaged privacy configuration'));
    await act(async () => root.render(<LanguageProvider><App key="new-privacy-init" /></LanguageProvider>)); await flush();
    await act(async () => useAppStore.getState().setError('Unrelated task failure'));
    await act(async () => completeOld({ analyticsEnabled: true, consentDecided: true, deliveryStatus: 'configured' })); await flush();
    await act(async () => container.querySelector<HTMLButtonElement>('.settings-action:not(.language-action)')!.click());
    await act(async () => container.querySelector<HTMLButtonElement>('#settings-tab-privacy')!.click());
    expect(container.querySelector('.privacy-switch')?.getAttribute('aria-checked')).toBe('false');
    expect(container.querySelector('.settings-dialog [role="alert"]')?.textContent).toContain('damaged privacy configuration');
    expect(useAppStore.getState().error).toBe('Unrelated task failure');
  });

  it("blocks the interface while a slow cancellation is still terminating processes", async () => {
    mocks.getAppRuntimeStatus.mockResolvedValueOnce({ pipelineRunning: true, pipelineProjectId: null, pipelineWorkspaceTaskId: null, previewProjectId: null, taskAcceleration: null });
    act(() => useAppStore.setState({ phase: "running" }));
    act(() => window.dispatchEvent(new Event("focus")));
    await flush();

    const cancelButton = [...container.querySelectorAll("button")].find((button) => button.textContent === "取消任务并终止所有进程");
    await act(async () => { cancelButton?.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
    expect(mocks.cancelPipeline).toHaveBeenCalledTimes(1);
    expect(container.querySelector(".cancellation-backdrop")).toBeNull();

    await act(async () => { await new Promise((resolve) => window.setTimeout(resolve, 350)); });
    expect(container.querySelector(".cancellation-backdrop")).not.toBeNull();
    expect(container.textContent).toContain("正在关闭当前阶段及其子进程");

    act(() => useAppStore.setState({ phase: "cancelled" }));
    await flush();
    expect(container.querySelector(".cancellation-backdrop")).toBeNull();
  });

  it("keeps material analysis without rendering standalone time or frame estimates", async () => {
    mocks.selectVideo.mockResolvedValueOnce("E:\\Media\\estimate.mp4");
    mocks.probeAndPlan.mockResolvedValueOnce({
      inputType: "video",
      video: {
        duration: 10,
        width: 1920,
        height: 1080,
        fps: 30,
        totalFrames: 300,
        codec: "h264",
        rotation: 0,
        pixelFormat: "yuv420p",
        hasAlpha: false,
      },
      imageSequence: null,
      plan: { retentionRatio: 0.5, samplingFps: 15, estimatedFrames: 150 },
      estimate: {
        estimatedMs: 120_000,
        lowerBoundMs: 60_000,
        upperBoundMs: 180_000,
        confidence: "medium",
        sampleCount: 3,
        basis: "本机历史任务校准",
      },
    });
    await act(async () => { container.querySelector<HTMLButtonElement>(".material-input-menu button:first-child")?.click(); });
    await flush();

    expect(mocks.probeAndPlan).toHaveBeenCalled();
    expect(container.querySelector('.material-inspector .media-source-metadata')?.textContent).toContain('1920 × 1080');
    expect(container.querySelector('.material-row-meta')?.textContent).toBe('普通视频');
    expect(container.querySelector('.source-metrics')).toBeNull();
    expect(container.textContent).not.toContain("预计时长");
    expect(container.textContent).not.toContain("约 2 分 0 秒");
    expect(container.querySelector('[title="本机历史任务校准"]')).toBeNull();
  });

  it("does not turn a Brush heartbeat into completed training steps", async () => {
    mocks.getAppRuntimeStatus.mockResolvedValueOnce({ pipelineRunning: true, pipelineProjectId: null, pipelineWorkspaceTaskId: null, previewProjectId: null, taskAcceleration: null });
    act(() => useAppStore.setState({
      phase: "running",
      progress: 79,
      progressMessage: "Brush 训练进程仍在运行",
      latestEvent: {
        sequence: 7,
        timestamp: new Date().toISOString(),
        kind: "heartbeat",
        level: "info",
        stage: "trainingSplats",
        engine: "brush",
        progress: 79,
        stageProgress: 50,
        indeterminate: false,
        message: "Brush 训练进程仍在运行",
        current: null,
        total: 15_000,
        unit: null,
        elapsedMs: 120_000,
        acceleration: null,
      },
    }));
    act(() => window.dispatchEvent(new Event("focus")));
    await flush();

    expect(container.querySelector(".current-message")?.textContent).toBe("正在生成高斯泼溅…。此步骤可能耗时较长，请耐心等待");
    expect(container.textContent).not.toContain("7,500/15,000");
  });

  it("shows only the task panes until a completed project is opened", async () => {
    expect(container.textContent).toContain("创建新任务");
    expect(container.querySelector(".projects-pane .pane-header h2")?.textContent).toBe("任务列表");
    expect(container.querySelector(".preview-workspace")).toBeNull();

    const controlPane = container.querySelector<HTMLElement>(".control-pane");
    const projectsPane = container.querySelector<HTMLElement>(".projects-pane");
    if (controlPane) controlPane.scrollTop = 48;
    if (projectsPane) projectsPane.scrollTop = 96;

    const previewButton = [...container.querySelectorAll("button")].find((button) => button.textContent === "预览");
    await act(async () => { previewButton?.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
    await flush();

    expect(container.querySelector(".topbar")).toBeNull();
    expect(container.textContent).toContain("高斯泼溅预览");
    expect(container.textContent).not.toContain("创建新任务");

    const backButton = [...container.querySelectorAll("button")].find((button) => button.textContent === "返回任务");
    await act(async () => { backButton?.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
    await flush();

    expect(container.textContent).toContain(project.name);
    expect(container.querySelector(".projects-pane .pane-header h2")?.textContent).toBe("任务列表");
    expect(container.querySelector<HTMLElement>(".control-pane")?.scrollTop).toBe(48);
    expect(container.querySelector<HTMLElement>(".projects-pane")?.scrollTop).toBe(96);
    expect(mocks.releaseGaussianPreview).toHaveBeenCalledWith(project.id);
  });

  it("opens another completed project while a generation task keeps running", async () => {
    await publishTask(sharedTask({
      task_id: "running-task",
      project_id: null,
      project_path: null,
      status: "running",
      stage: "trainingSplats",
      estimated_progress: 45,
      result: null,
    }));
    const runtimeReads = mocks.getAppRuntimeStatus.mock.calls.length;
    mocks.getAppRuntimeStatus.mockImplementation(() => new Promise(() => undefined));

    const previewButton = container.querySelector<HTMLButtonElement>("#completed-task-group-content .preview-link");
    expect(previewButton?.disabled).toBe(false);
    await act(async () => previewButton?.click());
    await flush();

    expect(mocks.prepareGaussianPreview).toHaveBeenCalledWith(project.id);
    expect(container.querySelector(".preview-workspace")).not.toBeNull();
    expect(mocks.getAppRuntimeStatus).toHaveBeenCalledTimes(runtimeReads);
    expect(useAppStore.getState().phase).toBe("running");
  });

  it("keeps the task workspace visible when preview preparation fails", async () => {
    mocks.prepareGaussianPreview.mockRejectedValueOnce(new Error("PLY 无法读取"));
    const previewButton = [...container.querySelectorAll("button")].find((button) => button.textContent === "预览");
    await act(async () => { previewButton?.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
    await flush();

    expect(container.textContent).toContain(project.name);
    expect(container.querySelector(".projects-pane .pane-header h2")?.textContent).toBe("任务列表");
    expect(container.textContent).toContain("PLY 无法读取");
    expect(container.querySelector(".preview-workspace")).toBeNull();
  });

  it("restores the task workspace before preview resource release settles", async () => {
    let finishRelease: (() => void) | undefined;
    mocks.releaseGaussianPreview.mockImplementationOnce(() => new Promise<void>((resolve) => { finishRelease = resolve; }));
    const previewButton = [...container.querySelectorAll("button")].find((button) => button.textContent === "预览");
    await act(async () => { previewButton?.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
    await flush();

    const backButton = [...container.querySelectorAll("button")].find((button) => button.textContent === "返回任务");
    await act(async () => { backButton?.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
    await flush();

    expect(container.textContent).toContain(project.name);
    expect(container.querySelector(".projects-pane .pane-header h2")?.textContent).toBe("任务列表");
    expect(container.querySelector(".preview-workspace")).toBeNull();
    expect(mocks.releaseGaussianPreview).toHaveBeenCalledWith(project.id);

    await act(async () => { finishRelease?.(); });
    await flush();
    expect(useGaussianTransformStore.getState().descriptor).toBeNull();
  });

  it("does not revoke the PLY permission before the renderer is disposed", async () => {
    let finishDisposal: (() => void) | undefined;
    mocks.notifyPreviewDisposed.mockImplementationOnce((callback: (projectId: string, previewSessionId: number) => void, projectId: string, previewSessionId: number) => {
      finishDisposal = () => callback(projectId, previewSessionId);
    });
    const previewButton = [...container.querySelectorAll("button")].find((button) => button.textContent === "预览");
    await act(async () => { previewButton?.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
    await flush();

    const backButton = [...container.querySelectorAll("button")].find((button) => button.textContent === "返回任务");
    await act(async () => { backButton?.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
    await flush();
    expect(container.textContent).toContain(project.name);
    expect(mocks.releaseGaussianPreview).not.toHaveBeenCalled();

    await act(async () => { finishDisposal?.(); });
    await flush();
    expect(mocks.releaseGaussianPreview).toHaveBeenCalledWith(project.id);
  });

  it("unlocks the project after the preview disposal watchdog and ignores a late callback", async () => {
    let finishDisposal: (() => void) | undefined;
    mocks.notifyPreviewDisposed.mockImplementationOnce((callback: (projectId: string, previewSessionId: number) => void, projectId: string, previewSessionId: number) => {
      finishDisposal = () => callback(projectId, previewSessionId);
    });
    const previewButton = [...container.querySelectorAll("button")].find((button) => button.textContent === "预览");
    await act(async () => { previewButton?.click(); });
    await flush();

    vi.useFakeTimers();
    try {
      const backButton = [...container.querySelectorAll("button")].find((button) => button.textContent === "返回任务");
      await act(async () => { backButton?.click(); });
      await act(async () => { await vi.advanceTimersByTimeAsync(8_001); });

      const reopenedButton = [...container.querySelectorAll<HTMLButtonElement>("button")].find((button) => button.textContent === "预览");
      expect(reopenedButton?.disabled).toBe(false);
      expect(useGaussianTransformStore.getState().descriptor).toBeNull();
      expect(mocks.releaseGaussianPreview).toHaveBeenCalledTimes(1);

      await act(async () => { finishDisposal?.(); });
      expect(mocks.releaseGaussianPreview).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps the task workspace visible when preview resource release fails", async () => {
    mocks.releaseGaussianPreview.mockRejectedValueOnce(new Error("预览资源释放失败"));
    const previewButton = [...container.querySelectorAll("button")].find((button) => button.textContent === "预览");
    await act(async () => { previewButton?.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
    await flush();

    const backButton = [...container.querySelectorAll("button")].find((button) => button.textContent === "返回任务");
    await act(async () => { backButton?.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
    await flush();

    expect(container.textContent).toContain(project.name);
    expect(container.querySelector(".projects-pane .pane-header h2")?.textContent).toBe("任务列表");
    expect(container.textContent).toContain("预览资源释放失败");
    expect(container.querySelector(".preview-workspace")).toBeNull();
  });

  it("can dispose and reopen the same project repeatedly", async () => {
    let session = 0;
    mocks.prepareGaussianPreview.mockImplementation(async () => ({
      projectId: project.id,
      modelPath: project.finalPly,
      assetPath: `${project.projectPath}\\work\\preview\\preview-session-${session + 1}.ply`,
      assetUrl: `http://asset.localhost/final.ply?previewSession=${++session}`,
      format: "ply",
      fileSize: project.fileSize,
      splatCount: project.splatCount,
      transform: { position: [0, 0, 0], rotation: [0, 0, 0], scale: 1 },
    }));

    for (let cycle = 1; cycle <= 3; cycle += 1) {
      const previewButton = [...container.querySelectorAll("button")].find((button) => button.textContent === "预览");
      await act(async () => { previewButton?.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
      await flush();
      expect(useGaussianTransformStore.getState().descriptor?.assetUrl).toContain(`previewSession=${cycle}`);

      const backButton = [...container.querySelectorAll("button")].find((button) => button.textContent === "返回任务");
      await act(async () => { backButton?.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
      await flush();
      expect(container.textContent).toContain(project.name);
      expect(useGaussianTransformStore.getState().descriptor).toBeNull();
    }

    expect(mocks.prepareGaussianPreview).toHaveBeenCalledTimes(3);
    expect(mocks.releaseGaussianPreview).toHaveBeenCalledTimes(3);
  });

  it('publishes image type independently of the deferred estimate and reuses analysis on quality change',async()=>{
    const projectionDetection={sourceIdentity:'photos-A',confirmedErp:false,requiresChoice:true,supportedErp:true,reason:'',previewJpeg:[]};
    const metadata={inputType:'images',video:null,imageSequence:{imageCount:94,width:4096,height:2048,hasAlpha:false,requiresLargeSequenceConfirmation:false},projectionDetection,plan:{estimatedFrames:94}};
    let finish!:(v:unknown)=>void;
    mocks.estimateMaterialInputs.mockImplementationOnce(()=>new Promise(resolve=>{finish=resolve;}));
    mocks.selectImageSequence.mockResolvedValueOnce('E:/Ballintoy/Input');
    mocks.probeAndPlan.mockResolvedValue(metadata);
    await act(async()=>container.querySelector<HTMLButtonElement>('.material-input-menu button:nth-child(2)')!.click());await flush();
    expect(container.querySelector('.media-source-status.checking')).toBeNull();
    expect(container.querySelector<HTMLSelectElement>('select.video-type-select')?.getAttribute('aria-label')).toBe('请选择图片类型');
    await act(async()=>container.querySelector<HTMLButtonElement>('.queue-toggle')!.click());await flush();
    expect(container.querySelector('.queue-input-notice')?.textContent).toBe('请先为「Input」选择图片类型，再开启自动执行。');
    await act(async()=>{const select=container.querySelector<HTMLSelectElement>('select.video-type-select')!;select.value='equirectangular';select.dispatchEvent(new Event('change',{bubbles:true}));});
    expect(container.querySelector<HTMLButtonElement>('.primary-action')?.disabled).toBe(false);
    await act(async()=>container.querySelector<HTMLButtonElement>('.quality-option:not(.selected)')!.click());await flush();
    expect(mocks.probeAndPlan.mock.calls.at(-1)?.[3]).toMatchObject({imageSequence:metadata.imageSequence,projectionDetection});
    expect(container.querySelector<HTMLSelectElement>('select.video-type-select')?.value).toBe('equirectangular');
    await act(async()=>finish({estimatedMs:1}));await flush();
    expect(container.querySelector('.preflight-dialog')).toBeNull();
  });

  it("uses two empty-state input actions and opens folders without a type switch",async()=>{
    expect(container.querySelector('[aria-label="选择输入素材类型"]')).toBeNull();
    expect(container.querySelector(".material-add-menu")).toBeNull();
    expect([...container.querySelectorAll(".material-input-menu button")].map(b=>b.textContent)).toEqual(["添加文件","添加文件夹"]);
    mocks.selectImageSequence.mockResolvedValueOnce("E:/Photos/object");
    mocks.probeAndPlan.mockResolvedValueOnce({inputType:"images",video:null,imageSequence:{imageCount:24,width:1920,height:1080,hasAlpha:true},plan:{estimatedFrames:24}});
    await act(async()=>container.querySelector<HTMLButtonElement>(".material-input-menu button:nth-child(2)")!.click());await flush();
    expect(mocks.selectMaterialPaths).toHaveBeenCalledWith(true);
    expect(container.querySelectorAll(".material-item")).toHaveLength(1);
    expect(container.querySelector(".material-row-copy")?.textContent).toContain("object");
    expect(container.querySelector(".material-row-main > svg")).not.toBeNull();
    expect(container.textContent).toContain("24 张图片");
    expect(container.querySelector(".frame-sampling-control")).toBeNull();
  });

  it("shows the image-order question inline, not in the generation dialog, above 500 images", async () => {
    mocks.selectImageSequence.mockResolvedValueOnce("E:\\Photos\\large");
    mocks.probeAndPlan.mockResolvedValueOnce({
        inputType: "images",
        video: null,
        imageSequence: {
          imageCount: 501,
          width: 1920,
          height: 1080,
          hasAlpha: false,
          requiresLargeSequenceConfirmation: true,
        },
        plan: { retentionRatio: 1, samplingFps: 0, estimatedFrames: 501 },
        estimate: { estimatedMs: 1, lowerBoundMs: 1, upperBoundMs: 2, confidence: "low", sampleCount: 0, basis: "test" },
    });
    mocks.confirmLargeImageSequence.mockResolvedValueOnce(false);
    await act(async () => { container.querySelector<HTMLButtonElement>('.material-input-toolbar summary')?.click(); });
    const imageOption = [...container.querySelectorAll(".material-input-menu button")].find((button) => button.textContent?.includes("添加文件夹"));
    await act(async () => { imageOption?.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
    await act(async () => { container.querySelector<HTMLButtonElement>(".material-input-menu button:first-child")?.click(); });
    await flush();

    expect(container.querySelector('.material-order-question')?.textContent).toContain('501');
    expect(container.querySelector('.material-order-question')?.textContent).toContain('未按顺序排列时，生成可能耗时更长');
    expect(container.querySelector('.material-order-question')?.textContent).toContain('若为微距合成图片');
    expect(container.querySelectorAll('.material-order-question input[type="radio"]')).toHaveLength(2);
    expect(container.querySelector<HTMLButtonElement>('.primary-action')?.disabled).toBe(true);
    expect(container.querySelector('.preflight-dialog')).toBeNull();
    expect(mocks.confirmLargeImageSequence).not.toHaveBeenCalled();
    expect(mocks.startPipeline).not.toHaveBeenCalled();
  });

  it.each([
    [100, 'perspective', 'exhaustive'],
    [101, 'perspective', 'sequential'],
    [500, 'equirectangular', 'exhaustive'],
    [501, 'equirectangular', 'sequential'],
  ] as const)('passes the confirmed strategy for %i %s images (%s)', async (count, projection, strategy) => {
    mocks.selectVideo.mockResolvedValueOnce('E:/photos');
    mocks.probeAndPlan.mockResolvedValueOnce({ inputType: 'images', video: null, imageSequence: { imageCount: count, width: 200, height: 100, hasAlpha: false, requiresLargeSequenceConfirmation: count > 500 }, plan: { estimatedFrames: count }, projectionDetection: { sourceIdentity: 'photos-identity', confirmedErp: projection === 'equirectangular', requiresChoice: false, supportedErp: projection === 'equirectangular', reason: '', previewJpeg: [] } });
    mocks.startPipeline.mockImplementation(() => new Promise(() => {}));
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click()); await flush();
    if (count > 100) {
      expect(container.querySelector<HTMLButtonElement>('.primary-action')!.disabled).toBe(true);
      expect(container.querySelector('.material-order-question input:checked')).toBeNull();
      expect(mocks.startPipeline).not.toHaveBeenCalled();
      await act(async () => container.querySelector<HTMLInputElement>(`input[value="${strategy}"]`)!.click());
    }
    await act(async () => { container.querySelector<HTMLButtonElement>('.primary-action')!.click(); container.querySelector<HTMLButtonElement>('.primary-action')!.click(); }); await flush();
    expect(container.querySelector('.preflight-dialog')).toBeNull();
    expect(mocks.startPipeline).toHaveBeenCalledTimes(1);
    expect(mocks.startPipeline.mock.calls[0][7]).toBe(strategy);
    expect(container.querySelector('.preflight-dialog')).toBeNull();
  });

  it.each(['unanswered', 'sequential', 'exhaustive'] as const)('waits on queued inline image order without skipping (%s)', async answer => {
    const video = { inputType: 'video', video: { duration: 1, width: 200, height: 100 }, imageSequence: null, plan: { estimatedFrames: 6 } };
    const images = { inputType: 'images', video: null, imageSequence: { imageCount: 101, width: 200, height: 100, hasAlpha: false, requiresLargeSequenceConfirmation: false }, plan: { estimatedFrames: 101 } };
    mocks.probeAndPlan.mockResolvedValueOnce(video).mockResolvedValueOnce(images).mockResolvedValueOnce(video);
    mocks.selectVideo.mockResolvedValueOnce('E:/running.mp4').mockResolvedValueOnce('E:/photos').mockResolvedValueOnce('E:/later.mp4');
    let finishRun!: (result: unknown) => void;
    mocks.startPipeline.mockImplementationOnce(() => new Promise(resolve => { finishRun = resolve; })).mockImplementationOnce(() => new Promise(() => {}));
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click()); await flush();
    await act(async () => container.querySelector<HTMLButtonElement>('.primary-action')!.click()); await flush();
    const workspaceTaskId = mocks.startPipeline.mock.calls[0][4];
    mocks.getProjectOverview.mockResolvedValue({ projectsRoot: 'E:/Projects', projects: [{ ...project, workspaceTaskId }] });
    await act(async () => container.querySelectorAll<HTMLElement>('.draft-row')[1].click());
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click()); await flush();
    await act(async () => container.querySelector<HTMLButtonElement>('.group-add-action')!.click());
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click()); await flush();
    await act(async () => container.querySelector<HTMLButtonElement>('.queue-toggle')!.click()); await flush();
    expect(container.querySelector('.preflight-dialog')).toBeNull();
    await act(async () => finishRun({ projectId: project.id, projectPath: project.projectPath, finalPly: project.finalPly, fileSize: 10, splatCount: 10, inputImages: 6, registeredImages: 6, registeredRatio: 1, points3d: 10, durationMs: 1, completedAt: project.completedAt, warning: null, logsDirectory: 'E:/logs' })); await flush();
    expect(container.querySelector('.preflight-dialog')).toBeNull();
    expect(container.querySelector('.material-order-question')?.textContent).toContain('当前共 101 张图片');
    expect(mocks.startPipeline).toHaveBeenCalledTimes(1);
    if (answer === 'unanswered') {
      expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('false');
      expect(mocks.startPipeline).toHaveBeenCalledTimes(1);
    } else {
      await act(async () => container.querySelector<HTMLInputElement>(`input[value="${answer}"]`)!.click());
      expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('false');
      await act(async () => container.querySelector<HTMLButtonElement>('.queue-toggle')!.click()); await flush();
      expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('true');
    }
  });

  it("warns for fewer than 30 images, cancels the queue, and starts only after explicit confirmation", async () => {
    mocks.selectImageSequence.mockResolvedValueOnce("E:\\Photos\\small");
    mocks.probeAndPlan.mockResolvedValueOnce({
      inputType: "images",
      video: null,
      imageSequence: { imageCount: 29, width: 1920, height: 1080, hasAlpha: false, requiresLargeSequenceConfirmation: false },
      plan: { retentionRatio: 1, samplingFps: 0, estimatedFrames: 29 },
      estimate: { estimatedMs: 1, lowerBoundMs: 1, upperBoundMs: 2, confidence: "low", sampleCount: 0, basis: "test" },
    });
    mocks.confirmSmallImageSequence
      .mockResolvedValueOnce(false)
      .mockRejectedValueOnce(new Error("dialog failed"))
      .mockResolvedValueOnce(true);
    mocks.startPipeline.mockResolvedValueOnce({
      projectId: project.id, projectPath: project.projectPath, finalPly: project.finalPly,
      fileSize: project.fileSize, splatCount: project.splatCount, inputImages: 29,
      registeredImages: 29, registeredRatio: 1, points3d: 10, durationMs: 10,
      completedAt: project.completedAt, warning: null, logsDirectory: `${project.projectPath}\\logs`,
    });

    await act(async () => container.querySelector<HTMLButtonElement>(".material-input-toolbar summary")?.click());
    const imageOption = [...container.querySelectorAll(".material-input-menu button")].find((button) => button.textContent?.includes("添加文件夹"));
    await act(async () => imageOption?.dispatchEvent(new MouseEvent("click", { bubbles: true })));
    await act(async () => container.querySelector<HTMLButtonElement>(".material-input-menu button:first-child")?.click());
    await flush();

    await act(async () => container.querySelector<HTMLButtonElement>(".queue-toggle")?.click());
    await act(async () => container.querySelector<HTMLButtonElement>(".primary-action")?.click());
    await flush();
    expect(container.querySelector('.preflight-dialog')?.textContent).toContain('29');
    expect(mocks.startPipeline).not.toHaveBeenCalled();
    await act(async () => container.querySelector<HTMLButtonElement>('.preflight-dialog footer > button')!.click()); await flush();
    expect(container.querySelector<HTMLButtonElement>(".queue-toggle")?.getAttribute("aria-checked")).toBe("false");

    await act(async () => container.querySelector<HTMLButtonElement>(".primary-action")?.click());
    await flush();
    expect(container.querySelector('.preflight-dialog')).not.toBeNull();
    expect(mocks.startPipeline).not.toHaveBeenCalled();
    await act(async () => container.querySelector<HTMLInputElement>('.preflight-accept input')!.click());
    await act(async () => container.querySelector<HTMLButtonElement>('.preflight-dialog .primary-action')!.click());
    await flush();
    expect(mocks.startPipeline).toHaveBeenCalledTimes(1);
  });

  it("starts an image task with exactly 30 images without the small-sequence warning", async () => {
    mocks.selectImageSequence.mockResolvedValueOnce("E:\\Photos\\thirty");
    mocks.probeAndPlan.mockResolvedValueOnce({
      inputType: "images",
      video: null,
      imageSequence: { imageCount: 30, width: 1920, height: 1080, hasAlpha: false, requiresLargeSequenceConfirmation: false },
      plan: { retentionRatio: 1, samplingFps: 0, estimatedFrames: 30 },
      estimate: { estimatedMs: 1, lowerBoundMs: 1, upperBoundMs: 2, confidence: "low", sampleCount: 0, basis: "test" },
    });
    mocks.startPipeline.mockRejectedValueOnce(new Error("stop after launch"));
    await act(async () => container.querySelector<HTMLButtonElement>(".material-input-toolbar summary")?.click());
    const imageOption = [...container.querySelectorAll(".material-input-menu button")].find((button) => button.textContent?.includes("添加文件夹"));
    await act(async () => imageOption?.dispatchEvent(new MouseEvent("click", { bubbles: true })));
    await act(async () => container.querySelector<HTMLButtonElement>(".material-input-menu button:first-child")?.click());
    await flush();
    await act(async () => container.querySelector<HTMLButtonElement>(".primary-action")?.click());
    await flush();
    expect(mocks.confirmSmallImageSequence).not.toHaveBeenCalled();
    expect(mocks.startPipeline).toHaveBeenCalledTimes(1);
  });

  it('adds a video and a loose image set together without replacing existing inputs',async()=>{
    mocks.selectMaterialPaths.mockResolvedValueOnce(['E:/clip.mov','E:/1.jpg','F:/2.png']);
    const items=[{id:'clip',source:{kind:'video',path:'E:/clip.mov'},projection:'auto',imageMatchingStrategy:'sequential'},{id:'loose',source:{kind:'images',paths:['E:/1.jpg','F:/2.png']},projection:'auto',imageMatchingStrategy:'exhaustive'}];
    mocks.classifyMaterialPaths.mockResolvedValueOnce(items);
    mocks.inspectMaterialInputs.mockResolvedValueOnce({materials:items.map(i=>({id:i.id,identity:i.id+'-id',video:i.id==='clip'?{width:1920,height:1080,fps:24}:null,imageSequence:i.id==='loose'?{imageCount:2,width:800,height:600}:null,plan:i.id==='clip'?{estimatedFrames:80}:null,projectionDetection:{sourceIdentity:i.id+'-id',requiresChoice:false,supportedErp:false,confirmedErp:false,reason:'',previewJpeg:[]}})),colmap:null,errors:{}});
    await act(async()=>container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click());await flush();
    expect(mocks.classifyMaterialPaths).toHaveBeenCalledWith(['E:/clip.mov','E:/1.jpg','F:/2.png']);
    expect(container.querySelectorAll('.material-item')).toHaveLength(2);
    await act(async()=>container.querySelectorAll<HTMLButtonElement>('.material-item .material-row-main')[1].click());
    expect(container.querySelector('.material-members')?.textContent).toContain('F:/2.png');
    expect(container.querySelector('.source-metrics')).toBeNull(); // never borrow the first clip's dimensions
    expect(container.querySelector<HTMLButtonElement>('.material-input-menu button:last-child')?.disabled).toBe(false);
    const saved=JSON.parse(localStorage.getItem('ooo-splat-task-workspace-v1')!);expect(saved.drafts[0].inputs.items.map((i:any)=>i.id)).toEqual(['clip','loose']);
  });

  it('ignores an older path-classification response after a newer selection completes', async () => {
    let finishOld!: (value: unknown) => void;
    const recent = { id: 'recent', source: { kind: 'video' as const, path: 'E:/recent.mov' }, projection: 'auto' as const, imageMatchingStrategy: 'sequential' as const };
    mocks.selectMaterialPaths.mockResolvedValueOnce(['E:/old.mov']).mockResolvedValueOnce(['E:/recent.mov']);
    mocks.classifyGenerationPaths.mockImplementationOnce(() => new Promise(resolve => { finishOld = resolve; }))
      .mockResolvedValueOnce({ kind: 'materials', items: [recent] });
    mocks.inspectMaterialInputs.mockResolvedValueOnce({ materials: [{ id: recent.id, identity: 'recent-id', video: { width: 1280, height: 720, fps: 30 }, imageSequence: null, plan: { estimatedFrames: 30 }, projectionDetection: { sourceIdentity: 'recent-id', requiresChoice: false, confirmedErp: false, supportedErp: false, reason: '', previewJpeg: [] } }], colmap: null, errors: {} });

    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click());
    await flush();
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click());
    await flush();
    expect(container.textContent).toContain('recent.mov');
    await act(async () => finishOld({ kind: 'materials', items: [{ ...recent, id: 'old', source: { kind: 'video', path: 'E:/old.mov' } }] }));
    await flush();
    expect(container.textContent).not.toContain('old.mov');
    expect(container.querySelectorAll('.material-item')).toHaveLength(1);
  });

  it.each([false, true])('shows a typed COLMAP rejection for a new file/folder selection (folder=%s)', async directory => {
    mocks.selectMaterialPaths.mockResolvedValueOnce([directory ? 'E:/sparse' : 'E:/database.db']);
    mocks.classifyGenerationPaths.mockRejectedValueOnce({code:'UNSUPPORTED_INPUT',reason:'colmap_disabled'});
    await act(async()=>container.querySelector<HTMLButtonElement>(`.material-input-menu button:${directory?'last':'first'}-child`)!.click());await flush();
    expect(container.querySelector('[role="alertdialog"]')?.textContent).toContain('暂不支持导入 COLMAP 文件或文件夹。');
    expect(container.querySelector('.material-empty')).not.toBeNull();
    expect(container.querySelector('.colmap-inspector,.colmap-discovery')).toBeNull();
    expect(container.querySelector('.draft-row')?.textContent).not.toContain('COLMAP 处理失败');
    expect(mocks.inspectMaterialInputs).not.toHaveBeenCalled();
    expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
    await act(async()=>container.querySelector<HTMLElement>('.unsupported-input-dialog')!.dispatchEvent(new KeyboardEvent('keydown',{key:'Escape',bubbles:true})));
    await flush();
    expect(container.querySelector('[role="alertdialog"]')).toBeNull();
  });

  it.each(['colmap', 'colmapDiscovery'] as const)('rejects %s immediately during reshoot selection without replacing existing materials', async kind => {
    await act(async () => container.querySelector<HTMLButtonElement>('.reshoot-link')!.click());
    await flush();
    const existing = { id: 'existing', source: { kind: 'video', path: 'E:/new-capture.mov' }, projection: 'perspective', imageMatchingStrategy: 'sequential' };
    mocks.selectMaterialPaths.mockResolvedValueOnce(['E:/new-capture.mov']);
    mocks.classifyGenerationPaths.mockResolvedValueOnce({ kind: 'materials', items: [existing] });
    mocks.inspectMaterialInputs.mockResolvedValue({ materials: [{ id: existing.id, identity: 'new-id', video: { width: 1920, height: 1080, fps: 30, duration: 2 }, imageSequence: null, plan: { estimatedFrames: 30 }, projectionDetection: { sourceIdentity: 'new-id', confirmedErp: false, supportedErp: false, requiresChoice: false, reason: '', previewJpeg: [] } }], colmap: null, errors: {} });
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click());
    await flush();
    expect(container.querySelectorAll('.material-item')).toHaveLength(1);
    const inspectCalls = mocks.inspectMaterialInputs.mock.calls.length;
    mocks.selectMaterialPaths.mockResolvedValueOnce(['E:/sparse']);
    mocks.classifyGenerationPaths.mockResolvedValueOnce(kind === 'colmap'
      ? { kind, input: { model: 'E:/sparse/0', images: 'E:/images' } }
      : { kind, discovery: { models: [{ model: 'E:/sparse/0', imageCandidates: [] }] } });
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click());
    await flush();
    expect(container.querySelector('[role="alertdialog"]')?.textContent).toContain('暂不支持导入 COLMAP 文件或文件夹。');
    expect(container.querySelectorAll('.material-item')).toHaveLength(1);
    expect(container.querySelector('.material-item')?.textContent).toContain('new-capture.mov');
    expect(container.querySelector('.colmap-inspector,.colmap-discovery')).toBeNull();
    expect(mocks.inspectMaterialInputs).toHaveBeenCalledTimes(inspectCalls);
    expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
  });

  it('rejects a mixed unsupported addition atomically and retains the existing source and answers', async () => {
    mocks.selectVideo.mockResolvedValueOnce('E:/original.mov');
    await act(async()=>container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click());await flush();
    const before=localStorage.getItem('ooo-splat-task-workspace-v1');
    const calls=mocks.inspectMaterialInputs.mock.calls.length;
    mocks.selectMaterialPaths.mockResolvedValueOnce(['E:/another.mov','E:/unknown.zip']);
    mocks.classifyGenerationPaths.mockRejectedValueOnce({code:'UNSUPPORTED_INPUT',reason:'unsupported_input'});
    await act(async()=>container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click());await flush();
    expect(container.querySelector('[role="alertdialog"]')?.textContent).toContain('不支持所选文件或文件夹，请选择当前入口支持的文件类型。');
    expect(container.querySelectorAll('.material-item')).toHaveLength(1);
    expect(container.querySelector('.material-item')?.textContent).toContain('original.mov');
    expect(localStorage.getItem('ooo-splat-task-workspace-v1')).toBe(before);
    expect(mocks.inspectMaterialInputs).toHaveBeenCalledTimes(calls);
  });

  it.each(['file','folder'] as const)('uses the same unsupported popup from Completed import (%s), without stacked dialogs', async kind => {
    mocks.selectGaussianImportSource.mockResolvedValueOnce({selectionId:'unsupported-selection',displayName:'database.db'});
    mocks.probeGaussianImport.mockRejectedValueOnce({code:'UNSUPPORTED_INPUT',reason:'colmap_disabled'});
    await act(async()=>container.querySelector<HTMLButtonElement>('.completed-import-actions .group-add-action')!.click());
    await act(async()=>container.querySelector<HTMLButtonElement>(`.completed-import-menu button:${kind==='file'?'first':'last'}-child`)!.click());await flush();
    expect(mocks.selectGaussianImportSource).toHaveBeenCalledWith(kind);
    expect(container.querySelector('.gaussian-import-dialog')).toBeNull();
    expect(container.querySelectorAll('[aria-modal="true"]')).toHaveLength(1);
    expect(container.querySelector('[role="alertdialog"]')?.textContent).toContain('暂不支持导入 COLMAP 文件或文件夹。');
    expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
  });

  it('rejects a native unsupported drop and ignores drops while its notice is open', async () => {
    const zone=container.querySelector<HTMLElement>('.material-drop-zone')!;
    zone.getBoundingClientRect=()=>({x:10,y:10,left:10,top:10,right:410,bottom:90,width:400,height:80,toJSON:()=>({})});
    const handler=mocks.onInputDragDrop.mock.calls.at(-1)![0];
    mocks.classifyGenerationPaths.mockRejectedValueOnce({code:'UNSUPPORTED_INPUT',reason:'unsupported_input'});
    await act(async()=>handler({type:'drop',paths:['E:/unknown.zip'],x:20,y:20}));await flush();
    const count=mocks.classifyGenerationPaths.mock.calls.length;
    expect(container.querySelectorAll('[role="alertdialog"]')).toHaveLength(1);
    await act(async()=>handler({type:'drop',paths:['E:/other.zip'],x:20,y:20}));await flush();
    expect(mocks.classifyGenerationPaths).toHaveBeenCalledTimes(count);
    expect(container.querySelectorAll('.material-item')).toHaveLength(0);
  });

  it('ignores an old rejection after a newer source selection succeeds', async () => {
    let rejectOld!: (error: unknown) => void;
    mocks.selectMaterialPaths.mockResolvedValueOnce(['E:/database.db']).mockResolvedValueOnce(['E:/current.mov']);
    mocks.classifyGenerationPaths.mockImplementationOnce(()=>new Promise((_,reject)=>{rejectOld=reject;}));
    await act(async()=>container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click());await flush();
    await act(async()=>container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click());await flush();
    await act(async()=>rejectOld({code:'UNSUPPORTED_INPUT',reason:'colmap_disabled'}));await flush();
    expect(container.querySelector('[role="alertdialog"]')).toBeNull();
    expect(container.querySelector('.material-item')?.textContent).toContain('current.mov');
  });

  it('does not revive a removed input from a late analysis rejection', async () => {
    let rejectAnalysis!: (error: unknown) => void;
    mocks.selectMaterialPaths.mockResolvedValueOnce(['E:/pending.mov']);
    mocks.inspectMaterialInputs.mockImplementationOnce(()=>new Promise((_,reject)=>{rejectAnalysis=reject;}));
    await act(async()=>container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click());await flush();
    await act(async()=>container.querySelector<HTMLButtonElement>('.material-remove')!.click());await flush();
    await act(async()=>rejectAnalysis({code:'UNSUPPORTED_INPUT',reason:'unsupported_input'}));await flush();
    expect(container.querySelector('[role="alertdialog"]')).toBeNull();
    expect(container.querySelector('.material-empty')).not.toBeNull();
  });

  it('does not show an old native-picker rejection in a newly selected draft', async () => {
    let rejectPicker!: (error:unknown)=>void;
    mocks.selectMaterialPaths.mockImplementationOnce(()=>new Promise((_,reject)=>{rejectPicker=reject;}));
    await act(async()=>container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click());
    await act(async()=>container.querySelector<HTMLButtonElement>('.new-task-group .group-add-action')!.click());await flush();
    await act(async()=>rejectPicker({code:'UNSUPPORTED_INPUT',reason:'unsupported_input'}));await flush();
    expect(container.querySelector('[role="alertdialog"]')).toBeNull();
    expect(container.querySelector('.material-empty')).not.toBeNull();
  });

  it.each(['colmap', 'colmapDiscovery'] as const)('retains a blocked saved %s draft without reopening its editors or re-alerting', async kind => {
    await act(async()=>root.unmount());
    const draft={...createGenerationDraft(1),inputPath:'E:/sparse/0',...(kind==='colmap'
      ? {inputs:{mode:'colmap' as const,input:{model:'E:/sparse/0',images:'E:/photos'}}}
      : {colmapDiscovery:{models:[{model:'E:/sparse/0',imageCandidates:[]}]}})};
    saveTaskWorkspace([draft],{kind:'draft',id:draft.id},2);
    if(kind==='colmap')mocks.inspectMaterialInputs.mockRejectedValue({code:'UNSUPPORTED_INPUT',reason:'colmap_disabled'});
    else mocks.classifyGenerationPaths.mockRejectedValue({code:'UNSUPPORTED_INPUT',reason:'colmap_disabled'});
    root=createRoot(container);
    await act(async()=>root.render(<LanguageProvider><App/></LanguageProvider>));await flush();
    expect(container.querySelectorAll('[role="alertdialog"]')).toHaveLength(1);
    expect(container.querySelector('.material-list')).not.toBeNull();
    expect(container.querySelectorAll('.colmap-path')).toHaveLength(0);
    expect(container.querySelector('.material-mask-selectors')).toBeNull();
    expect(container.querySelector<HTMLButtonElement>('.primary-action')!.disabled).toBe(true);
    await act(async()=>container.querySelector<HTMLButtonElement>('.unsupported-input-dialog footer button')!.click());await flush();
    await act(async()=>container.querySelector<HTMLButtonElement>('.quality-option:not(.selected)')!.click());await flush();
    expect(container.querySelector('[role="alertdialog"]')).toBeNull();
    expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
    await act(async()=>container.querySelector<HTMLButtonElement>('.material-remove')!.click());await flush();
    expect(container.querySelector('.material-empty')).not.toBeNull();
  });

  it('keeps the first INSV item and its settings when a later selection normalizes to the same path', async () => {
    const source = { kind: 'video', path: 'E:/capture/VID_20250101_123456_00_001.insv' } as const;
    mocks.inspectMaterialInputs.mockImplementation(async inputs => {
      const result = maskInspection(inputs);
      const analysis = result.materials[0];
      analysis.video = { ...analysis.video!, width: 7680, height: 3840, totalFrames: 1435,
        fps: 30000 / 1001, duration: 47.881, codec: 'hevc' };
      analysis.projectionDetection = { ...analysis.projectionDetection, insvModel: 'Insta360 X6',
        confirmedErp: true, supportedErp: true };
      return result;
    });
    await addMaskTestMaterials([{ ...maskItem('original', source), frameRemovalFps: 3 }]);
    const original = savedDraft().inputs;
    expect(original).toMatchObject({ mode: 'materials', items: [{ id: 'original', source,
      projection: 'equirectangular', frameRemovalFps: 3 }] });
    await addMaskTestMaterials([maskItem('later', source)]);
    expect(mocks.selectMaterialPaths.mock.calls).toEqual([[false], [false]]);
    expect(mocks.classifyGenerationPaths).toHaveBeenCalledTimes(2);
    expect(savedDraft().inputs).toEqual(original);
    expect(container.querySelectorAll('.material-item')).toHaveLength(1);
    const status = container.querySelector('.material-inspector .media-source-status')!;
    expect(status.querySelector('.media-source-type-line strong')?.textContent).toBe('Insta360 X6 · 全景视频');
    expect(status.querySelector('.media-source-metadata')?.textContent).toBe('8K · 29.97 FPS · 00:48');
    expect(status.querySelector('.video-type-select')).toBeNull();
  });

  it.each([
    ['请将同一段视频的两份 INSV 原片放在同一文件夹。',
      'Keep both INSV files from the same recording in one folder.'],
    ['无法拼接这段视频，请用 Insta360 Studio 导出全景 MP4 后再导入。',
      'This video could not be stitched. Export a panoramic MP4 from Insta360 Studio and import it instead.'],
  ])('shows the full localized INSV error with the invalid-video prefix in the input (%s)', async (zh, en) => {
    mocks.inspectMaterialInputs.mockResolvedValue({ materials: [], colmap: null, errors: { clip: '视频无效：' + zh } });
    await addMaskTestMaterials([maskItem('clip', { kind: 'video', path: 'E:/clip.insv' })]);
    const error = () => container.querySelector('.material-inspector .source-analysis-error .compact-error')?.textContent;
    expect(error()).toBe(zh);
    await act(async () => container.querySelector<HTMLButtonElement>('.language-action')!.click());
    expect(error()).toBe(en);
    expect(container.querySelector<HTMLButtonElement>('.primary-action')!.disabled).toBe(true);
    expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
  });

  it('edits and submits independent frozen mask roles without remembering replaced or cleared sources', async () => {
    const items = [
      maskItem('alpha', { kind: 'imageFolder', path: 'E:/photos/alpha' }),
      maskItem('opaque', { kind: 'imageFolder', path: 'E:/photos/opaque' }),
    ];
    mocks.inspectMaterialInputs.mockImplementation(async inputs => maskInspection(inputs, { alphaIds: ['alpha'], choiceIds: ['alpha'], imageCount: 101 }));
    await addMaskTestMaterials(items);
    expect(container.querySelector('.material-row .material-mask-selectors')).toBeNull();
    expect(container.querySelector('.material-mask-selectors .mask-ai-entry')).not.toBeNull();
    expect(container.querySelector('.material-mask-trigger')).toBeNull();
    expect(await readMaskValues()).toEqual(['source-alpha', 'none']);
    expect(savedMaterialMasks('alpha')).toBeUndefined(); // untouched default retains the legacy wire shape
    await act(async () => {
      const projection = container.querySelector<HTMLSelectElement>('.video-type-select')!;
      projection.value = 'equirectangular';
      projection.dispatchEvent(new Event('change', { bubbles: true }));
      container.querySelector<HTMLInputElement>('.material-order-options input[value="sequential"]')!.click();
    });
    await flush();
    await selectMaterial('opaque');
    await act(async () => container.querySelector<HTMLInputElement>('.material-order-options input[value="exhaustive"]')!.click());
    await flush();
    expect(await readMaskValues()).toEqual(['none', 'none']);
    expect(await maskOptionKeys('background')).not.toContain('source-alpha');
    await selectMaterial('alpha');

    await chooseMask('foreground', 'source-alpha');
    expect(savedMaterialMasks('alpha')).toEqual({ background: null, foreground: { kind: 'sourceAlpha' } });
    const imageFiles: InputSource = { kind: 'images', paths: ['E:/masks/a.png', 'F:/masks/b.png'] };
    const folder: InputSource = { kind: 'imageFolder', path: 'E:/masks/foreground' };
    await addMask('background', imageFiles);
    expect(mocks.classifyMaterialPaths).toHaveBeenLastCalledWith(imageFiles.paths,true);
    expect(mocks.inspectMaterialInputs.mock.calls.at(-1)?.[0].items[0].masks).toEqual({
      background: externalMask(imageFiles), foreground: { kind: 'sourceAlpha' },
    });
    await addMask('foreground', folder);
    const filesFrozen = externalMask(imageFiles, maskStamp(imageFiles)), folderFrozen = externalMask(folder, maskStamp(folder));
    expect(savedMaterialMasks('alpha')).toEqual({ background: filesFrozen, foreground: folderFrozen });
    expect(mocks.classifyGenerationPaths).toHaveBeenCalledTimes(1); // masks are not extra generation groups
    expect(container.querySelectorAll('.material-item')).toHaveLength(2);

    const fileKey = maskSourceKey(filesFrozen), folderKey = maskSourceKey(folderFrozen);
    await chooseMask('foreground', fileKey);
    expect(savedMaterialMasks('alpha')).toEqual({ background: null, foreground: filesFrozen });
    const afterMove = await maskOptionKeys('background');
    expect(afterMove).toContain(fileKey);
    expect(afterMove).not.toContain(folderKey);
    expectNoMaskHistory();
    expect(localStorage.getItem(TASK_WORKSPACE_STORAGE_KEY)).not.toContain(folder.path);
    await addMask('background', folder);
    expect(mocks.inspectMaterialInputs.mock.calls.at(-1)?.[0].items[0].masks.background).toEqual(externalMask(folder));
    expect(savedMaterialMasks('alpha')).toEqual({ background: folderFrozen, foreground: filesFrozen });
    const inspections = mocks.inspectMaterialInputs.mock.calls.length;
    const classifications = mocks.classifyMaterialPaths.mock.calls.length;
    for (const [role, value] of [['background', 'add-files'], ['foreground', 'add-folder']] as const) {
      mocks.selectMaterialPaths.mockResolvedValueOnce([]);
      await openMaskEditor();
      await chooseDraftMask(role, value);
      expect(mocks.selectMaterialPaths).toHaveBeenLastCalledWith(value === 'add-folder', true);
      expect([maskControl('background').value, maskControl('foreground').value]).toEqual([folderKey, fileKey]);
      await closeMaskEditor('cancel');
      expect(savedMaterialMasks('alpha')).toEqual({ background: folderFrozen, foreground: filesFrozen });
    }
    expect(mocks.inspectMaterialInputs).toHaveBeenCalledTimes(inspections);
    expect(mocks.classifyMaterialPaths).toHaveBeenCalledTimes(classifications);
    await selectMaterial('opaque');
    expect(await maskOptionKeys('foreground')).toEqual(['none', 'add-files', 'add-folder']);
    expect(savedMaterialMasks('opaque')).toBeUndefined();
    await selectMaterial('alpha');
    await chooseMask('foreground', 'none');
    const afterClear = await maskOptionKeys('foreground');
    expect(afterClear).not.toContain(fileKey);
    expect(afterClear).toContain(folderKey);
    expectNoMaskHistory();
    expect(localStorage.getItem(TASK_WORKSPACE_STORAGE_KEY)).not.toContain(imageFiles.paths[0]);
    await addMask('foreground', imageFiles);
    expect(mocks.inspectMaterialInputs.mock.calls.at(-1)?.[0].items[0].masks.foreground).toEqual(externalMask(imageFiles));
    expect(savedMaterialMasks('alpha')).toEqual({ background: folderFrozen, foreground: filesFrozen });
    expectNoMaskHistory();
    expect(container.querySelector<HTMLInputElement>('.material-order-options input[value="sequential"]')?.checked).toBe(true);
    expect(container.querySelector<HTMLSelectElement>('.video-type-select')?.value).toBe('equirectangular');

    mocks.startInputsPipeline.mockImplementationOnce(() => new Promise(() => undefined));
    await act(async () => container.querySelector<HTMLButtonElement>('.primary-action')!.click());
    await flush();
    expect(mocks.startInputsPipeline).toHaveBeenCalledTimes(1);
    expect(mocks.startInputsPipeline.mock.calls[0][0]).toMatchObject({ mode: 'materials', items: [
      { id: 'alpha', identity: 'media:alpha', projection: 'equirectangular', imageMatchingStrategy: 'sequential',
        confirmedImageOrder: true, masks: { background: folderFrozen, foreground: filesFrozen } },
      { id: 'opaque', identity: 'media:opaque' },
    ] });
    expect(mocks.startInputsPipeline.mock.calls[0][0].items[1].masks).toBeUndefined();
  });

  it.each(['cancel', 'accept'] as const)('keeps a pasted path and an Alpha move local to the custom editor until %s', async action => {
    mocks.inspectMaterialInputs.mockImplementation(async inputs => maskInspection(inputs, { alphaIds: ['alpha'] }));
    await addMaskTestMaterials([maskItem('alpha', { kind: 'imageFolder', path: 'E:/photos' })]);
    const source: InputSource = { kind: 'imageFolder', path: 'E:/masks/manual mask' };
    mocks.classifyMaterialPaths.mockResolvedValueOnce([maskItem('pasted', source)]);
    const inspections = mocks.inspectMaterialInputs.mock.calls.length;
    const pickers = mocks.selectMaterialPaths.mock.calls.length;
    await openMaskEditor();
    await chooseDraftMask('foreground', 'source-alpha');
    await submitMaskPath('background', '  "' + source.path + '"  ');
    expect(mocks.selectMaterialPaths).toHaveBeenCalledTimes(pickers);
    expect(mocks.classifyMaterialPaths).toHaveBeenLastCalledWith([source.path], true);
    expect(maskControl('background').value).toBe(maskSourceKey(externalMask(source)));
    expect(maskControl('foreground').value).toBe('source-alpha');
    expect(savedMaterialMasks('alpha')).toBeUndefined();
    expect(localStorage.getItem(TASK_WORKSPACE_STORAGE_KEY)).not.toContain(source.path);
    expect(mocks.inspectMaterialInputs).toHaveBeenCalledTimes(inspections);
    await closeMaskEditor(action);
    if (action === 'cancel') {
      expect(await readMaskValues()).toEqual(['source-alpha', 'none']);
      expect(savedMaterialMasks('alpha')).toBeUndefined();
      expect(mocks.inspectMaterialInputs).toHaveBeenCalledTimes(inspections);
    } else {
      expect(mocks.inspectMaterialInputs).toHaveBeenCalledTimes(inspections + 1);
      expect(savedMaterialMasks('alpha')).toEqual({
        background: externalMask(source, maskStamp(source)), foreground: { kind: 'sourceAlpha' },
      });
    }
    expectNoMaskHistory();
  });

  it('keeps the saved binding and blocks generation and the queue after an unsupported pasted mask path', async () => {
    mocks.inspectMaterialInputs.mockImplementation(async inputs => maskInspection(inputs));
    await addMaskTestMaterials([maskItem('photos', { kind: 'imageFolder', path: 'E:/photos' })]);
    const original: InputSource = { kind: 'imageFolder', path: 'E:/valid-mask' };
    await addMask('foreground', original);
    const inspections = mocks.inspectMaterialInputs.mock.calls.length;
    const pickers = mocks.selectMaterialPaths.mock.calls.length;
    mocks.classifyMaterialPaths.mockRejectedValueOnce({ code: 'UNSUPPORTED_INPUT', reason: 'unsupported_input' });
    await openMaskEditor();
    await submitMaskPath('foreground', 'E:/invalid.zip');
    expect(maskEditor()!.querySelector('.custom-note[role="alert"]')?.textContent).toContain('遮罩与素材无法一一对应');
    expect(mocks.selectMaterialPaths).toHaveBeenCalledTimes(pickers);
    expect(mocks.classifyMaterialPaths).toHaveBeenLastCalledWith(['E:/invalid.zip'], true);
    expect(maskControl('foreground').value).toBe(maskSourceKey(externalMask(original)));
    await closeMaskEditor('cancel');
    expect(savedMaterialMasks('photos')).toEqual({ background: null, foreground: externalMask(original, maskStamp(original)) });
    expect(mocks.inspectMaterialInputs).toHaveBeenCalledTimes(inspections);
    expect(container.querySelector('.source-analysis-error')?.textContent).toContain('遮罩与素材无法一一对应，请检查文件名和分辨率。');
    expect(container.querySelector<HTMLButtonElement>('.primary-action')?.disabled).toBe(true);
    const queue = container.querySelector<HTMLButtonElement>('.queue-toggle')!;
    await act(async () => queue.click());
    await flush();
    expect(queue.getAttribute('aria-checked')).toBe('false');
    expect(container.querySelector('.queue-input-notice')?.textContent).toContain('素材或任务问题');
    expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
    await act(async () => container.querySelector<HTMLButtonElement>('.media-retry')!.click());
    await flush();
    expect(container.querySelector('.source-analysis-error')).toBeNull();
    expect(container.querySelector<HTMLButtonElement>('.primary-action')?.disabled).toBe(false);
  });

  it.each(['generation', 'reshoot'] as const)('blocks %s on an invalid pairing, keeps the chosen source and revalidates it on retry', async kind => {
    if (kind === 'reshoot') {
      mocks.inspectReshootSource.mockResolvedValue({ projectId: project.id, projectName: project.name, quality: 'balanced',
        eligible: true, plannerEnabled: true, sourceIdentity: 'ancestor-v1', projection: 'perspective', warmAvailable: true });
      await act(async () => container.querySelector<HTMLButtonElement>('.reshoot-link')!.click());
      await flush();
    }
    const source: InputSource = { kind: 'imageFolder', path: 'E:/masks/invalid' };
    let invalid = true;
    mocks.inspectMaterialInputs.mockImplementation(async (inputs: GenerationInputs) => {
      const result = maskInspection(inputs, { alphaIds: ['alpha'] });
      if (invalid && inputs.mode === 'materials' && inputs.items[0].masks?.foreground) {
        return { ...result, materials: [], errors: { alpha: '遮罩与素材无法一一对应，请检查文件名和分辨率。' } };
      }
      return result;
    });
    await addMaskTestMaterials([maskItem('alpha', { kind: 'imageFolder', path: 'E:/capture' })]);
    await addMask('foreground', source);
    expect(container.querySelector('.source-analysis-error')?.textContent).toContain('遮罩与素材无法一一对应');
    expect(await readMaskValues()).toEqual(['source-alpha', maskSourceKey(externalMask(source))]);
    expect(container.querySelector<HTMLButtonElement>('.primary-action')?.disabled).toBe(true);
    await act(async () => container.querySelector<HTMLButtonElement>('.primary-action')!.click());
    expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
    expect(savedMaterialMasks('alpha')).toEqual({ background: { kind: 'sourceAlpha' }, foreground: externalMask(source) });
    const classifications = mocks.classifyMaterialPaths.mock.calls.length;
    invalid = false;
    await act(async () => container.querySelector<HTMLButtonElement>('.media-retry')!.click());
    await flush();
    expect(mocks.classifyMaterialPaths).toHaveBeenCalledTimes(classifications);
    expect(savedMaterialMasks('alpha')).toEqual({ background: { kind: 'sourceAlpha' }, foreground: externalMask(source, maskStamp(source)) });
    expect(container.querySelector('.source-analysis-error')).toBeNull();
    expect(container.querySelector<HTMLButtonElement>('.primary-action')?.disabled).toBe(false);
    mocks.startInputsPipeline.mockImplementationOnce(() => new Promise(() => undefined));
    await act(async () => container.querySelector<HTMLButtonElement>('.primary-action')!.click());
    await flush();
    if (kind === 'reshoot') {
      await act(async () => container.querySelector<HTMLInputElement>('.preflight-dialog input[value="good"]')!.click());
      await act(async () => container.querySelector<HTMLButtonElement>('.preflight-dialog footer .primary-action')!.click());
      await flush();
      await act(async () => container.querySelector<HTMLInputElement>('.preflight-dialog input[value="same"]')!.click());
      await act(async () => container.querySelector<HTMLButtonElement>('.preflight-dialog footer .primary-action')!.click());
      await flush();
    }
    expect(mocks.startInputsPipeline).toHaveBeenCalledTimes(1);
    expect(mocks.startInputsPipeline.mock.calls[0][0]).toMatchObject({ mode: 'materials', items: [
      { id: 'alpha', masks: { background: { kind: 'sourceAlpha' }, foreground: externalMask(source, maskStamp(source)) } },
    ] });
    expect(mocks.startInputsPipeline.mock.calls[0][5]).toBe(kind === 'reshoot' ? project.id : null);
    if (kind === 'reshoot') expect(mocks.startInputsPipeline.mock.calls[0][6]).toMatchObject({ sourceIdentity: 'ancestor-v1' });
  });

  it.each(['picker', 'classification'] as const)('discards a late mask %s after changing the active group, even when returning to it', async stage => {
    mocks.inspectMaterialInputs.mockImplementation(async inputs => maskInspection(inputs));
    await addMaskTestMaterials([
      maskItem('a', { kind: 'imageFolder', path: 'E:/a' }), maskItem('b', { kind: 'imageFolder', path: 'E:/b' }),
    ]);
    const path = 'E:/masks/old.mov';
    let finish!: () => void;
    if (stage === 'picker') {
      mocks.selectMaterialPaths.mockImplementationOnce(() => new Promise<string[]>(resolve => { finish = () => resolve([path]); }));
    } else {
      mocks.selectMaterialPaths.mockResolvedValueOnce([path]);
      mocks.classifyMaterialPaths.mockImplementationOnce(() => new Promise<MaterialInput[]>(resolve => {
        finish = () => resolve([maskItem('late-mask', { kind: 'video', path })]);
      }));
    }
    const inspections = mocks.inspectMaterialInputs.mock.calls.length;
    const classifications = mocks.classifyMaterialPaths.mock.calls.length;
    const editor = await openMaskEditor();
    await chooseDraftMask('background', 'add-files');
    expect(editor.querySelector<HTMLButtonElement>('.mask-accept')?.disabled).toBe(true);
    expect(container.querySelector<HTMLButtonElement>('.primary-action')?.disabled).toBe(true);
    await selectMaterial('b');
    expect(maskEditor()).toBeNull();
    await selectMaterial('a');
    expect(container.querySelector<HTMLButtonElement>('.primary-action')?.disabled).toBe(false);
    await openMaskEditor();
    await act(async () => finish());
    await flush();
    expect(mocks.classifyMaterialPaths).toHaveBeenCalledTimes(classifications + (stage === 'classification' ? 1 : 0));
    expect(mocks.inspectMaterialInputs).toHaveBeenCalledTimes(inspections);
    expect(savedMaterialMasks('a')).toBeUndefined();
    expect(savedMaterialMasks('b')).toBeUndefined();
    expect(maskControl('background').value).toBe('none');
    await closeMaskEditor('cancel');
    expectNoMaskHistory();
  });

  it.each(['success', 'failure'] as const)('ignores a superseded mask inspection (%s) after moving the source to another role', async outcome => {
    const item = maskItem('video', { kind: 'video', path: 'E:/capture.mov' });
    mocks.inspectMaterialInputs.mockImplementation(async inputs => maskInspection(inputs));
    await addMaskTestMaterials([item]);
    const source: InputSource = { kind: 'video', path: 'E:/mask.mov' };
    let finishOld!: () => void;
    mocks.inspectMaterialInputs.mockImplementationOnce((inputs: GenerationInputs) => new Promise((resolve, reject) => {
      finishOld = () => outcome === 'success' ? resolve(maskInspection(inputs)) : reject(new Error('遮罩文件已发生变化，请重新选择遮罩。'));
    }));
    await addMask('background', source);
    await openMaskEditor();
    expect(maskControl('background').value).toBe(maskSourceKey(externalMask(source)));
    expect(container.querySelector<HTMLButtonElement>('.primary-action')?.disabled).toBe(true);
    expect(container.querySelector('.generation-hardware-states')?.textContent).toContain('当前素材仅使用法线辅助');
    await chooseDraftMask('foreground', maskSourceKey(externalMask(source)));
    expect(maskControl('background').value).toBe('none');
    await closeMaskEditor('accept');
    const latest = { background: null, foreground: externalMask(source, maskStamp(source)) };
    expect(savedMaterialMasks('video')).toEqual(latest);
    await act(async () => finishOld());
    await flush();
    expect(savedMaterialMasks('video')).toEqual(latest);
    expect(container.querySelector('.material-error, .source-analysis-error')).toBeNull();
    await openMaskEditor();
    expect(maskControl('background').value).toBe('none');
    expect(maskControl('foreground').value).toBe(maskSourceKey(externalMask(source)));
    expect(maskControl('foreground').title).toContain('遮罩视频已选择');
    expect(container.querySelector('.generation-hardware-states')?.textContent).not.toContain('当前素材仅使用法线辅助');
    const capabilityChecks = mocks.checkGeometryCapabilities.mock.calls.length;
    await chooseDraftMask('foreground', 'none');
    await closeMaskEditor('accept');
    expect(savedMaterialMasks('video')).toEqual({ background: null, foreground: null });
    expect(container.querySelector('.generation-hardware-states')?.textContent).not.toContain('当前素材仅使用法线辅助');
    expect(mocks.checkGeometryCapabilities.mock.calls.length).toBe(capabilityChecks);
  });

  it('invalidates a pending mask classification on a newer binding or removal rather than writing into the old group', async () => {
    mocks.inspectMaterialInputs.mockImplementation(async inputs => maskInspection(inputs, { alphaIds: ['alpha'] }));
    await addMaskTestMaterials([maskItem('alpha', { kind: 'imageFolder', path: 'E:/photos' })]);
    const path = 'E:/masks/late';
    for (const action of ['move', 'remove'] as const) {
      let finish!: () => void;
      mocks.selectMaterialPaths.mockResolvedValueOnce([path]);
      mocks.classifyMaterialPaths.mockImplementationOnce(() => new Promise<MaterialInput[]>(resolve => {
        finish = () => resolve([maskItem('late', { kind: 'imageFolder', path })]);
      }));
      const editor = await openMaskEditor();
      await chooseDraftMask('background', 'add-folder');
      expect(editor.querySelector<HTMLButtonElement>('.mask-accept')?.disabled).toBe(true);
      if (action === 'move') {
        await chooseDraftMask('foreground', 'source-alpha');
        await closeMaskEditor('accept');
      } else {
        await act(async () => container.querySelector<HTMLButtonElement>('.material-remove')!.click());
        await flush();
        expect(maskEditor()).toBeNull();
      }
      const inspections = mocks.inspectMaterialInputs.mock.calls.length;
      await act(async () => finish());
      await flush();
      expect(mocks.inspectMaterialInputs).toHaveBeenCalledTimes(inspections);
      expect(savedMaterialMasks('alpha')).toEqual(action === 'move' ? { background: null, foreground: { kind: 'sourceAlpha' } } : undefined);
      expectNoMaskHistory();
    }
  });

  it('does not revive a mask picker when switching drafts and returning to the original material', async () => {
    mocks.inspectMaterialInputs.mockImplementation(async inputs => maskInspection(inputs));
    await addMaskTestMaterials([maskItem('first', { kind: 'video', path: 'E:/first.mov' })]);
    const firstId = savedDraft().id;
    let finish!: (paths: string[]) => void;
    mocks.selectMaterialPaths.mockImplementationOnce(() => new Promise<string[]>(resolve => { finish = resolve; }));
    const classifications = mocks.classifyMaterialPaths.mock.calls.length;
    await openMaskEditor();
    await chooseDraftMask('foreground', 'add-files');
    await act(async () => container.querySelector<HTMLButtonElement>('.new-task-group .group-add-action')!.click());
    await flush();
    expect(maskEditor()).toBeNull();
    expect(container.querySelector('.material-empty')).not.toBeNull();
    await act(async () => container.querySelector<HTMLElement>(`[data-draft-id="${firstId}"]`)!.click());
    await flush();
    expect(container.querySelector<HTMLButtonElement>('.primary-action')?.disabled).toBe(false);
    await act(async () => finish(['E:/late-mask.mov']));
    await flush();
    expect(mocks.classifyMaterialPaths).toHaveBeenCalledTimes(classifications);
    expect(savedMaterialMasks('first')).toBeUndefined();
  });

  it('uses the approved pairing error for an ambiguous mask selection without replacing the old binding', async () => {
    mocks.inspectMaterialInputs.mockImplementation(async inputs => maskInspection(inputs, { alphaIds: ['alpha'] }));
    await addMaskTestMaterials([maskItem('alpha', { kind: 'imageFolder', path: 'E:/photos' })]);
    mocks.selectMaterialPaths.mockResolvedValueOnce(['E:/masks/one', 'E:/masks/two']);
    mocks.classifyMaterialPaths.mockResolvedValueOnce([
      maskItem('one', { kind: 'imageFolder', path: 'E:/masks/one' }),
      maskItem('two', { kind: 'imageFolder', path: 'E:/masks/two' }),
    ]);
    const inspections = mocks.inspectMaterialInputs.mock.calls.length;
    await openMaskEditor();
    await chooseDraftMask('foreground', 'add-folder');
    expect(mocks.inspectMaterialInputs).toHaveBeenCalledTimes(inspections);
    expect(maskControl('background').value).toBe('source-alpha');
    expect(maskControl('foreground').value).toBe('none');
    await closeMaskEditor('cancel');
    expect(savedMaterialMasks('alpha')).toBeUndefined();
    expect(container.querySelector('.source-analysis-error')?.textContent).toContain('遮罩与素材无法一一对应');
    expect(container.querySelector<HTMLButtonElement>('.primary-action')?.disabled).toBe(true);
    await act(async () => container.querySelector<HTMLButtonElement>('.media-retry')!.click());
    await flush();
    expect(container.querySelector<HTMLButtonElement>('.primary-action')?.disabled).toBe(false);
  });

  it('restores frozen current mask bindings, drops legacy history and requires explicit reselection when identity changes', async () => {
    const source: InputSource = { kind: 'imageFolder', path: 'E:/masks/old' };
    const spare: InputSource = { kind: 'imageFolder', path: 'E:/masks/spare' };
    const original = externalMask(source, 'old-stamp');
    const item = { ...maskItem('restored', { kind: 'imageFolder', path: 'E:/capture' }), identity: 'media:restored',
      projection: 'perspective' as const, masks: { background: original, foreground: null } };
    const draft = { ...createGenerationDraft(1), inputPath: sourcePath(item.source), inputType: 'images' as const,
      inputs: { mode: 'materials' as const, items: [item] } };
    await act(async () => root.unmount());
    saveTaskWorkspace([draft], { kind: 'draft', id: draft.id }, 2);
    const legacy = JSON.parse(localStorage.getItem(TASK_WORKSPACE_STORAGE_KEY)!);
    legacy.drafts[0].maskSources = { restored: [original, externalMask(spare, 'spare-stamp')], orphan: [externalMask(spare)] };
    localStorage.setItem(TASK_WORKSPACE_STORAGE_KEY, JSON.stringify(legacy));
    mocks.inspectMaterialInputs.mockImplementation(async (inputs: GenerationInputs) => {
      const selection = inputs.mode === 'materials' ? inputs.items[0].masks?.background : null;
      if (selection?.kind === 'external' && selection.identity === 'old-stamp') {
        throw new Error('遮罩文件已发生变化，请重新选择遮罩。');
      }
      return maskInspection(inputs);
    });
    root = createRoot(container);
    await act(async () => root.render(<LanguageProvider><App /></LanguageProvider>));
    await flush();
    expect(mocks.inspectMaterialInputs.mock.calls.at(-1)?.[0].items[0].masks.background).toEqual(original);
    expect(container.querySelector<HTMLButtonElement>('.primary-action')?.disabled).toBe(true);
    expect(container.textContent).toContain('遮罩文件已发生变化，请重新选择遮罩。');
    expectNoMaskHistory();
    const restoredKeys = await maskOptionKeys('background');
    expect(restoredKeys).toContain(maskSourceKey(original));
    expect(restoredKeys).not.toContain(maskSourceKey(externalMask(spare)));
    expect(localStorage.getItem(TASK_WORKSPACE_STORAGE_KEY)).not.toContain(spare.path);
    await addMask('background', source);
    expect(mocks.inspectMaterialInputs.mock.calls.at(-1)?.[0].items[0].masks.background).toEqual(externalMask(source));
    expect(savedMaterialMasks('restored')).toEqual({ background: externalMask(source, maskStamp(source)), foreground: null });
    expect(container.querySelector<HTMLButtonElement>('.primary-action')?.disabled).toBe(false);
    await act(async () => container.querySelector<HTMLButtonElement>('.material-remove')!.click());
    await flush();
    expectNoMaskHistory();
  });

  it('does not accept a successful raw-media analysis that omits an explicit mask selection', async () => {
    mocks.inspectMaterialInputs.mockImplementation(async inputs => maskInspection(inputs, { alphaIds: ['alpha'] }));
    await addMaskTestMaterials([maskItem('alpha', { kind: 'imageFolder', path: 'E:/photos' })]);
    mocks.inspectMaterialInputs.mockImplementationOnce(async inputs => {
      const result = maskInspection(inputs, { alphaIds: ['alpha'] });
      delete result.materials[0].masks;
      return result;
    });
    await chooseMask('background', 'none');
    expect(savedMaterialMasks('alpha')).toEqual({ background: null, foreground: null });
    expect(container.querySelector('.source-analysis-error')?.textContent).toContain('遮罩与素材无法一一对应');
    expect(container.querySelector<HTMLButtonElement>('.primary-action')?.disabled).toBe(true);
    await act(async () => container.querySelector<HTMLButtonElement>('.media-retry')!.click());
    await flush();
    expect(container.querySelector<HTMLButtonElement>('.primary-action')?.disabled).toBe(false);
  });

  it('keeps successful source detection visible while another source failed, blocking generation',async()=>{
    mocks.selectMaterialPaths.mockResolvedValueOnce(['E:/a.mp4','E:/b.mov']);
    mocks.inspectMaterialInputs.mockResolvedValueOnce({materials:[{id:'source-1',identity:'a1',video:{width:100,height:80,fps:30},imageSequence:null,plan:{estimatedFrames:30},projectionDetection:{sourceIdentity:'a1',requiresChoice:false,confirmedErp:false,supportedErp:false,reason:'',previewJpeg:[]}}],colmap:null,errors:{'source-2':'读取失败'}});
    await act(async()=>container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click());await flush();
    expect(container.querySelectorAll('.material-item')).toHaveLength(2);
    expect(container.querySelectorAll('.media-source-status.checking')).toHaveLength(0);
    expect(container.querySelector('.material-item')?.textContent).toContain('普通视频');
    expect(container.textContent).toContain('读取失败');expect(container.querySelector<HTMLButtonElement>('.primary-action')!.disabled).toBe(true);
    expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
  });

  it('shows a mixed-dimension image-set error inside its input and blocks generation and automatic queueing', async () => {
    mocks.selectMaterialPaths.mockResolvedValueOnce(['E:/Photos/consistent', 'E:/Photos/mixed']);
    const mismatch = '视频无效：图片序列分辨率不一致：E:/Photos/mixed/second.png 为 1024×768，预期 800×600';
    mocks.inspectMaterialInputs.mockResolvedValueOnce({
      materials: [{ id: 'source-1', identity: 'consistent-identity', video: null,
        imageSequence: { imageCount: 30, width: 800, height: 600, hasAlpha: false, requiresLargeSequenceConfirmation: false },
        plan: { estimatedFrames: 30 }, projectionDetection: { sourceIdentity: 'consistent-identity', requiresChoice: false, supportedErp: false, confirmedErp: false, reason: '', previewJpeg: [] } }],
      colmap: null, errors: { 'source-2': mismatch },
    });
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click());
    await flush();
    const failure = container.querySelector('.material-inspector [role="alert"]')!;
    expect(failure.textContent).toContain('图片序列分辨率不一致');
    expect(failure.textContent).toContain('1024×768');
    expect(failure.textContent).toContain('800×600');
    expect(container.querySelectorAll('.material-item')).toHaveLength(2);
    expect(container.querySelector<HTMLButtonElement>('.primary-action')!.disabled).toBe(true);
    await act(async () => container.querySelector<HTMLButtonElement>('.primary-action')!.click());
    await act(async () => container.querySelector<HTMLButtonElement>('.queue-toggle')!.click());
    await flush();
    expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('false');
    expect(container.querySelector('.queue-input-notice')).not.toBeNull();
    expect(container.querySelector('.preflight-dialog')).toBeNull();
    expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
    expect(mocks.startPipeline).not.toHaveBeenCalled();
    expect(mocks.startReshootPipeline).not.toHaveBeenCalled();
  });

  it('accepts one ordinary image set containing orientation-swapped dimensions', async () => {
    mocks.selectMaterialPaths.mockResolvedValueOnce(['E:/Photos/mixed-orientation']);
    mocks.inspectMaterialInputs.mockResolvedValueOnce({
      materials: [{ id: 'source-1', identity: 'mixed-orientation-identity', video: null,
        imageSequence: { imageCount: 30, width: 600, height: 600, hasAlpha: false, requiresLargeSequenceConfirmation: false },
        dimensions: [[400, 600], [600, 400]], plan: { estimatedFrames: 30 },
        projectionDetection: { sourceIdentity: 'mixed-orientation-identity', requiresChoice: false,
          supportedErp: false, confirmedErp: false, reason: '', previewJpeg: [] } }],
      colmap: null, errors: {},
    });
    mocks.startInputsPipeline.mockImplementationOnce(() => new Promise(() => undefined));
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click());
    await flush();
    expect(container.querySelector('.material-inspector [role="alert"]')).toBeNull();
    expect(container.querySelector('.material-inspector')?.textContent).toContain('400 × 600 / 600 × 400');
    expect(container.querySelector<HTMLButtonElement>('.primary-action')!.disabled).toBe(false);
    await act(async () => container.querySelector<HTMLButtonElement>('.primary-action')!.click());
    await flush();
    expect(mocks.startInputsPipeline.mock.calls[0][0]).toMatchObject({
      mode: 'materials', items: [expect.objectContaining({
        id: 'source-1', identity: 'mixed-orientation-identity', projection: 'perspective',
      })],
    });
  });

  it('allows different dimensions across separate internally consistent image sources', async () => {
    mocks.selectMaterialPaths.mockResolvedValueOnce(['E:/Photos/camera-one', 'E:/Photos/camera-two']);
    mocks.inspectMaterialInputs.mockResolvedValueOnce({
      materials: [[800, 600], [1024, 768]].map(([width, height], index) => ({
        id: `source-${index + 1}`, identity: `camera-${index + 1}-identity`, video: null,
        imageSequence: { imageCount: 30, width, height, hasAlpha: false, requiresLargeSequenceConfirmation: false },
        dimensions: [[width, height]], plan: { estimatedFrames: 30 },
        projectionDetection: { sourceIdentity: `camera-${index + 1}-identity`, requiresChoice: false, supportedErp: false, confirmedErp: false, reason: '', previewJpeg: [] },
      })), colmap: null, errors: {},
    });
    mocks.startInputsPipeline.mockImplementationOnce(() => new Promise(() => undefined));
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:first-child')!.click());
    await flush();
    expect(container.querySelectorAll('.material-item')).toHaveLength(2);
    expect(container.querySelector('.material-inspector [role="alert"]')).toBeNull();
    expect(container.querySelector<HTMLButtonElement>('.primary-action')!.disabled).toBe(false);
    expect(container.querySelector('.material-inspector')?.textContent).toContain('800 × 600');
    await act(async () => container.querySelectorAll<HTMLButtonElement>('.material-row-main')[1].click());
    expect(container.querySelector('.material-inspector')?.textContent).toContain('1024 × 768');
    await act(async () => container.querySelector<HTMLButtonElement>('.queue-toggle')!.click());
    await flush();
    expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('true');
    expect(container.querySelector('.queue-input-notice')).toBeNull();
    await act(async () => container.querySelector<HTMLButtonElement>('.primary-action')!.click());
    await flush();
    expect(mocks.startInputsPipeline).toHaveBeenCalledTimes(1);
    expect(mocks.startInputsPipeline.mock.calls[0][0]).toMatchObject({ mode: 'materials', items: [
      { id: 'source-1', identity: 'camera-1-identity', projection: 'perspective' },
      { id: 'source-2', identity: 'camera-2-identity', projection: 'perspective' },
    ] });
    expect(container.querySelector('.preflight-dialog')).toBeNull();
  });

  it('hides the reshoot plan and inherited-setting badge in a running legacy project detail', async () => {
    const running: ProjectSummary = { ...project, id: '22222222-2222-2222-2222-222222222222', status: 'running', finalPly: null };
    mocks.getProjectTaskDetail.mockResolvedValue({
      project: running, inputType: 'video', sourcePath: 'E:/new-captures.mov', projectsRoot: 'E:/Projects',
      plannerEnabled: true, estimatedFrames: 90, stage: 'trainingSplats', progress: 65, video: null, imageSequence: null,
      sourceProjectId: project.id, logs: [], reshootRecipe: {
        options: { condition: 'appearance', allowFallback: true, sourceIdentity: 'source', inputIdentity: 'input', projection: 'perspective', imageMatchingStrategy: 'exhaustive' },
        initial: { reconstruction: 'incremental', training: 'cold' }, actual: { reconstruction: 'incremental', training: 'cold' },
      },
    });
    await act(async () => useAppStore.getState().setProjects([running]));
    await flush();
    await act(async () => container.querySelector<HTMLElement>(`#new-task-group-content .project-row[data-project-id="${running.id}"]`)!.click());
    await flush();
    const detail = container.querySelector('.project-detail-page')!;
    expect(detail.querySelector('.project-configuration-detail')).not.toBeNull();
    expect(detail.querySelector('li.active')?.getAttribute('data-stage')).toBe('trainingSplats');
    const media = detail.querySelector('.project-configuration-detail')!;
    await openStep('probingVideo');
    expect(media.querySelector('.path-picker.readonly')?.textContent).toContain('new-captures.mov');
    for (const caption of ['补拍方案', '整体结构正常，但生成效果不满意', '增量重建', '允许失败后']) expect(detail.textContent).not.toContain(caption);
    expect(detail.querySelector('.locked-setting')).toBeNull();
    expect(detail.querySelectorAll('.quality-option:disabled, .planner-switch:disabled')).toHaveLength(5);
    const training = await openStep('trainingSplats');
    expect(training.textContent).toContain('平衡');
    expect(training.querySelector('.source-input-card, .quality-settings, .planner-switch')).toBeNull();
    expect(detail.querySelector('.project-configuration-detail')).toBe(media);
    expect(mocks.startReshootPipeline).not.toHaveBeenCalled();
  });

  it.each([false, true])("shows completed-project statistics without plan details or a duplicate action bar (reshoot: %s)", async reshoot => {
    mocks.getProjectTaskDetail.mockResolvedValueOnce({
      project,
      resolvedHardware: { selection: { localDeviceId: 'recorded-gpu', deviceKind: 'discreteGpu', selectionConfidence: 'pciIdentity' }, deviceName: 'NVIDIA GeForce RTX 3060 Ti', colmapBackend: 'gpu', brushTotalMemoryMb: 8192 },
      inputType: "video",
      sourcePath: "E:\\Capture\\input.mp4",
      projectsRoot: "E:\\Projects",
      plannerEnabled: true,
      estimatedFrames: 90,
      stage: "completed",
      progress: 100,
      inputImages: 90,
      registeredImages: 90,
      video: { duration: 3, width: 2560, height: 3840, fps: 30, totalFrames: 90, codec: "h264", rotation: 0, hasAlpha: true, pixelFormat: "rgba" },
      imageSequence: null,
      sourceProjectId: reshoot ? 'original-project' : null,
      reshootRecipe: reshoot ? {
        options: { condition: 'appearance', allowFallback: true, sourceIdentity: 'source', inputIdentity: 'input', projection: 'perspective', imageMatchingStrategy: 'exhaustive' },
        initial: { reconstruction: 'incremental', training: 'cold' }, actual: { reconstruction: 'incremental', training: 'cold' },
      } : null,
      logs: [],
      activityEvents: [{
        sequence: 1, timestamp: '2026-11-29T10:00:00Z', kind: 'capability', level: 'info', stage: 'reconstructing', engine: 'colmap',
        progress: 20, stageProgress: null, indeterminate: false, message: 'historical accelerator',
        current: null, total: null, unit: null, elapsedMs: 1000,
        acceleration: {
          backend: 'gpu', detectionState: 'ready', reasonCode: 'gpuReady', reason: 'NVIDIA GeForce RTX 3060 Ti',
          device: { index: 0, name: 'NVIDIA GeForce RTX 3060 Ti', driverVersion: '616.92', computeCapability: '8.6', totalMemoryMb: 8192 },
          requirements: { minimumDriverVersion: '580.00', minimumComputeCapability: '7.5' }, detectedNvidiaDeviceCount: 1,
        },
      }],
    });
    await act(async () => useAppStore.getState().setColmapAcceleration({
      backend: "cpu",
      detectionState: "unavailable",
      reasonCode: "noNvidiaGpu",
      reason: "No NVIDIA GPU on current device",
      device: null,
      requirements: { minimumDriverVersion: "580.00", minimumComputeCapability: "7.5" },
      detectedNvidiaDeviceCount: 0,
    }));
    await act(async () => { container.querySelector<HTMLElement>(".project-group:not(.new-task-group):not(.unfinished) .project-row")?.click(); });
    await flush();

    const detail = container.querySelector(".project-detail-page")!;
    expect(detail).not.toBeNull();
    expect(detail.querySelector('.result-actions')).toBeNull();
    expect(detail.querySelector(":scope > .project-path")).toBeNull();
    const stats = detail.querySelector(':scope > .project-detail-stats')!;
    expect([...stats.querySelectorAll('dd')].map(value => value.textContent)).toEqual([
      '312,407', '70.3 MB', '90 / 90', '10,000', '1 小时 0 分', '平衡',
    ]);
    expect(detail.querySelector('.one-step')).toBeNull();
    expect(detail.querySelectorAll('.quality-option:disabled, .planner-switch:disabled')).toHaveLength(5);
    const media = detail.querySelector('.project-configuration-detail')!;
    expect((await openStep('probingVideo')).querySelector('.project-configuration-detail')).toBeNull();
    expect(media.querySelector(".path-picker.readonly")?.textContent).toContain("input.mp4");
    expect(media.querySelector('.source-input-card .material-inspector .alpha-source-status.readonly')?.textContent).toBe("透明通道");
    expect(media.textContent).not.toContain("已自动提取透明画面和 COLMAP Mask");
    expect(detail.querySelector('.source-metrics, .generation-hardware, .locked-setting')).toBeNull();
    for (const caption of ['补拍方案', '整体结构正常，但生成效果不满意', '增量重建', '允许失败后']) expect(detail.textContent).not.toContain(caption);
    const training = await openStep('trainingSplats');
    expect(training.querySelector('.source-input-card, .quality-settings, .planner-switch, .locked-setting')).toBeNull();
    expect(detail.querySelector('.project-configuration-detail')).toBe(media);
    expect(training.textContent).toContain("平衡");
    expect(training.textContent).toContain("312,407 Splat");
    expect(training.querySelector('.step-notes')?.textContent).toContain('NVIDIA GeForce RTX 3060 Ti');
    expect(detail.querySelector('.generation-gpu-trigger, .generation-hardware-states')).toBeNull();
    expect(detail.textContent).not.toContain("COLMAP GPU 加速开启");
    expect(detail.textContent).not.toContain("COLMAP GPU 加速已开启");
    expect(detail.querySelector(':scope > .project-detail-stats')).toBe(stats);
    expect(detail.querySelector(".primary-action")).toBeNull();
    expect(container.querySelector(".project-detail-actions")).toBeNull();
    expect(container.querySelector("#completed-task-group-content .preview-link")).not.toBeNull();
    expect(container.querySelector("#completed-task-group-content .reshoot-link")).not.toBeNull();
    expect(container.querySelectorAll("#completed-task-group-content .project-actions button")).toHaveLength(4);
  });

  it("removes detail actions for unfinished projects while retaining their card actions", async () => {
    const failed = { ...project, id: "22222222-2222-2222-2222-222222222222", status: "failed" as const, finalPly: null };
    mocks.getProjectTaskDetail.mockResolvedValueOnce({
      project: failed, inputType: "video", sourcePath: "E:/input.mp4", projectsRoot: "E:/Projects",
      plannerEnabled: true, stage: "trainingSplats", progress: 70, logs: [],
    });
    await act(async () => useAppStore.getState().setProjects([failed]));
    await flush();
    await act(async () => container.querySelector<HTMLElement>("#unfinished-task-group-content .project-row")?.click());
    await flush();

    expect(container.querySelector(".project-detail-actions")).toBeNull();
    expect(container.querySelector(".unfinished-task-detail")).not.toBeNull();
    expect(container.querySelectorAll('.quality-settings, .planner-switch, .source-input-card')).toHaveLength(3);
    const gpu = container.querySelector<HTMLButtonElement>(".project-configuration-detail .generation-gpu-trigger")!;
    expect(gpu.dataset.deviceId).toBe('test-gpu');
    expect(gpu.disabled).toBe(false);
    const training = await openStep('trainingSplats');
    expect(training.textContent).toContain("平衡");
    expect(training.querySelector(".generation-hardware, .quality-settings")).toBeNull();
    expect(container.querySelectorAll(".generation-gpu-trigger")).toHaveLength(1);
    expect(container.querySelector(".project-configuration-detail .generation-gpu-trigger")).toBe(gpu);
    expect(container.querySelector(".unfinished-task-detail .primary-action")?.textContent).toContain("继续生成");
    expect(container.querySelector("#unfinished-task-group-content .resume-link")).not.toBeNull();
    expect(container.querySelectorAll("#unfinished-task-group-content .project-actions button")).toHaveLength(3);
  });

  it("keeps a task-detail load error scoped to that project", async () => {
    mocks.getProjectTaskDetail.mockRejectedValueOnce(new Error("找不到所需文件"));
    await act(async () => container.querySelector<HTMLElement>("#completed-task-group-content .project-row")?.click());
    await flush();

    expect(container.querySelector(".project-detail-page .inline-error")?.textContent).toContain("找不到所需文件");
    expect(useAppStore.getState().error).toBeNull();

    await act(async () => container.querySelector<HTMLElement>("#new-task-group-content .draft-row")?.click());
    expect(container.querySelector(".inline-error")).toBeNull();
  });

  it("shows only the latest unfinished-project error without a close action", async () => {
    const persisted = { ...project, status: "failed" as const, finalPly: null, failureMessage: "older persisted failure" };
    await act(async () => useAppStore.getState().setProjects([persisted]));
    mocks.revealProject.mockRejectedValueOnce(new Error("newest action failure"));
    await flush();
    await act(async () => container.querySelector<HTMLElement>("#unfinished-task-group-content .project-row")?.click());
    await flush();
    await act(async () => container.querySelector<HTMLButtonElement>("#unfinished-task-group-content .project-actions button:not(.resume-link):not(.danger-link)")?.click());
    await flush();

    const errors = container.querySelectorAll(".project-detail-page .inline-error");
    expect(errors).toHaveLength(1);
    expect(errors[0].textContent).toContain("newest action failure");
    expect(errors[0].textContent).not.toContain("older persisted failure");
    expect(errors[0].querySelector("button")).toBeNull();
  });

  it("restores the low-registration warning from historical project data", async () => {
    await act(async () => {
      useAppStore.getState().setProjects([{ ...project, registeredRatio: 0.62 }]);
    });
    await flush();
    expect(container.querySelector(".project-row .project-quality-warning")?.textContent).toContain("62.0%");
    await act(async () => container.querySelector<HTMLElement>("#completed-task-group-content .project-row")!.click());
    await flush();
    const warning = container.querySelector(".project-detail-page > .project-quality-warning[role=status]")!;
    expect(warning.textContent).toContain("62.0%");
    await openStep("reconstructing");
    expect(container.querySelector(".project-detail-page > .project-quality-warning")).toBe(warning);
  });

  it("does not treat imported COLMAP provenance as this task's registration rate", async () => {
    await act(async () => {
      useAppStore.getState().setProjects([{ ...project, taskKind: "import", registeredRatio: 0 }]);
    });
    await flush();
    expect(container.querySelector(".project-quality-warning")).toBeNull();
  });

  it("summarizes long errors in both task panes and reveals their full detail on hover", async () => {
    const detail = "Brush exited with code 1\n" + "Detailed engine output\n".repeat(100);
    await act(async () => {
      useAppStore.setState({ projects: [{ ...project, status: "failed", finalPly: null, failureMessage: detail }] });
      useAppStore.getState().setError(detail);
    });
    for (const selector of [".inline-error .compact-error", ".project-failure .compact-error"]) {
      const error = container.querySelector<HTMLElement>(selector)!;
      expect(error.textContent).toBe("模型训练失败");
      expect(container.textContent).not.toContain("Detailed engine output");
      await act(async () => error.dispatchEvent(new MouseEvent("mouseover", { bubbles: true })));
      expect(document.querySelector(".error-detail-tooltip[role=tooltip]")?.textContent).toBe(detail);
      await act(async () => window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })));
    }
    await act(async () => container.querySelector<HTMLButtonElement>(".inline-error button")!.click());
    expect(container.querySelector(".inline-error")).toBeNull();
    expect(container.querySelector(".project-failure")).not.toBeNull();
  });
  const sharedTask = (overrides: Partial<import("../types/tasks").SharedTask> = {}): import("../types/tasks").SharedTask => ({
    task_id: "shared-1", run_id: "run-1", project_id: project.id, project_path: project.projectPath,
    input_path: "E:\\Media\\orbit.mov", input_type: "video", quality: "balanced", source: "mcp", task_kind: "generation",
    planner_enabled: false, projects_root: "E:\\Projects", status: "completed", stage: "completed",
    revision: 1, sequence: 0, created_at: project.createdAt, updated_at: project.completedAt!, elapsed_ms: 60000,
    progress: 100, estimated_progress: 100, current: null, total: null, eta_seconds: null,
    error: null, result: null, recent_events: [], ...overrides,
  });
  const publishTask = async (task: import("../types/tasks").SharedTask) => {
    const handler = mocks.onTaskUpdate.mock.calls.at(-1)![0];
    await act(async () => handler({ task, events: [], dropped_event_count: 0 }));
    await flush();
  };

  it("keeps legacy engine output grouped by source without assigning unsequenced text to a step", async () => {
    mocks.getProjectTaskDetail.mockResolvedValueOnce({
      project, inputType: 'video', sourcePath: 'E:/input.mp4', projectsRoot: 'E:/Projects',
      plannerEnabled: true, stage: 'completed', progress: 100, logs: [
        { source: 'colmap', message: 'Registered 89 images' },
        { source: 'brush', message: 'Loaded 89 images' },
        { source: 'brush', message: 'Brush 训练 · 7/15000 步' },
      ],
    });
    await act(async () => container.querySelector<HTMLElement>('#completed-task-group-content .project-row')!.click());
    await flush();
    const sources = () => [...container.querySelectorAll('.live-log .legacy-source-log')].map(group => [
      group.querySelector('summary')?.textContent,
      [...group.querySelectorAll('.log-line p')].map(line => line.textContent),
    ]);
    const expected = [['colmap', ['Registered 89 images']], ['brush', ['Loaded 89 images', 'Brush 训练 · 7/15000 步']]];
    expect(sources()).toEqual(expected);
    const training = await openStep('trainingSplats');
    expect(training.querySelector('.step-actor')).toBeNull();
    expect(container.querySelector('.live-log .step-no-logs')?.textContent).toBe('这一步没有可用的日志。');
    expect(container.querySelector('.live-log .legacy-source-log, .live-log .log-line')).toBeNull();
    await act(async () => container.querySelector<HTMLButtonElement>('.step-toggle[aria-expanded=true]')!.click());
    expect(sources()).toEqual(expected);
    expect(mocks.readSharedTaskLogs).not.toHaveBeenCalled();
  });

  it("uses each run's own steps, trigger and journal when a manual continuation follows an Agent failure", async () => {
    const event = (runId: string, sequence: number, stage: string, kind: 'stage' | 'log', message: string): PipelineEvent => ({
      taskId: 'shared-1', runId, sequence, stage, kind, message, level: 'info',
      timestamp: new Date(Date.parse(project.createdAt) + (runId === 'old' ? 0 : 1_800_000) + sequence * 1000).toISOString(),
      engine: stage === 'trainingSplats' ? 'brush' : stage === 'reconstructing' ? 'colmap' : 'system',
      progress: 50, stageProgress: null, indeterminate: true, current: null, total: null, unit: null,
      elapsedMs: sequence * 1000, acceleration: null,
    });
    const old = [
      event('old', 1, 'reconstructing', 'stage', 'Mapping started'),
      event('old', 2, 'reconstructing', 'log', 'Registered 89 images'),
      event('old', 3, 'trainingSplats', 'stage', 'Original training'),
      event('old', 4, 'trainingSplats', 'log', 'GPU device lost'),
    ];
    const current = [
      event('run-1', 1, 'trainingSplats', 'stage', 'Training from checkpoint'),
      event('run-1', 2, 'trainingSplats', 'log', 'Brush finished'),
      event('run-1', 3, 'exporting', 'stage', 'Writing final.ply'),
    ];
    // The old registry only points at its journal. The new one retains
    // boundaries even when its journal tail starts midway through a step.
    const task = sharedTask({ agent_created: true, runs: [
      { run_id: 'old', kind: 'initial', source: 'mcp', agent_created: true, status: 'failed',
        started_at: old[0].timestamp, has_activity: true, error: {
          code: 'pipeline_failed', message: '旧训练设备失去响应', failed_stage: 'trainingSplats', engine: 'brush',
          exit_code: 2, failure_id: null, classification: 'brush_gpu', classification_is_heuristic: true,
        } },
      { run_id: 'run-1', kind: 'continue', source: 'cli', agent_created: false, status: 'completed',
        started_at: current[0].timestamp,
        step_history: [current[0], current[2]].map(({ stage, sequence, timestamp }) => ({ stage, sequence, timestamp })) },
    ] });
    mocks.readSharedTaskLogs.mockImplementation(async (_taskId, runId) => ({
      ...emptyLogPage, activity_journal_persisted: true,
      activity_events: runId === 'old' ? [...old,
        { ...event('old', 5, 'matching', 'stage', 'foreign task'), taskId: 'other' },
        event('run-1', 6, 'exporting', 'stage', 'foreign run'),
      ] : [...current.slice(1), old[3]],
      entries: [{ source: 'brush', text: 'unsequenced duplicate', partial_line: false }],
    }));
    await publishTask(task);
    const row = container.querySelector<HTMLElement>('.completed-task-group .project-row[data-task-id="shared-1"]')!;
    expect(row.querySelector('.task-origin')).toBeNull();
    await act(async () => row.click());
    await flush();
    const steps = stepRows();
    expect(steps.map(({ dataset: data }) => [data.taskId, data.runId, data.source, data.stage, data.status])).toEqual([
      ['shared-1', 'old', 'mcp', 'reconstructing', 'completed'],
      ['shared-1', 'old', 'mcp', 'trainingSplats', 'failed'],
      ['shared-1', 'run-1', 'cli', 'trainingSplats', 'completed'],
      ['shared-1', 'run-1', 'cli', 'exporting', 'completed'],
    ]);
    expect(steps.map(step => !!stepToggle(step).querySelector('.by-agent'))).toEqual([true, true, false, false]);
    expect(steps.map(step => stepToggle(step).querySelector('b')?.textContent)).toEqual(['相机重建', 'Splat 训练', 'Splat 训练', '结果发布']);
    expect(container.querySelector('.one-step, .legacy-source-log')).toBeNull();
    const lines = () => [...container.querySelectorAll('.live-log .log-line p')].map(line => line.textContent);
    const mapping = await openStep('reconstructing', 'old');
    expect(mapping.querySelector('.execution-error')).toBeNull();
    expect(lines()).toEqual(['Mapping started', 'Registered 89 images']);
    const failed = await openStep('trainingSplats', 'old');
    expect(failed.querySelector('.step-actor')?.textContent).toBe('Agent 触发');
    expect(failed.querySelector('time')?.dateTime).toBe(old[2].timestamp);
    expect(failed.querySelector('.execution-error')?.textContent).toBe('旧训练设备失去响应');
    expect(failed.querySelector('.generation-hardware')).toBeNull();
    expect(lines()).toEqual(['Original training', 'GPU device lost']);
    expect(mocks.readSharedTaskLogs).toHaveBeenCalledWith(task.task_id, 'old', undefined);
    const resumed = await openStep('trainingSplats', 'run-1');
    expect(resumed.querySelector('.step-actor')?.textContent).toBe('手动触发');
    expect(resumed.querySelector('time')?.dateTime).toBe(current[0].timestamp);
    expect(resumed.querySelector('.execution-error')).toBeNull();
    expect(lines()).toEqual(['Brush finished']);
    expect(mocks.readSharedTaskLogs).toHaveBeenCalledWith(task.task_id, task.run_id, undefined);
    expect(container.querySelector(timeline)?.textContent).not.toMatch(/CLI|MCP|续跑|执行记录|编号|来源|第\s*\d+\s*次执行/);
    await openStep('exporting', 'run-1');
    expect(lines()).toEqual(['Writing final.ply']);
    await act(async () => stepToggle(steps[3]).click());
    expect(container.querySelector('.one-step')).toBeNull();
    expect(container.querySelector('.log-toolbar > span')?.textContent).toBe('任务日志');
    expect(lines()).toEqual(['Brush finished', 'Writing final.ply']);
  });

  describe("desktop control, history and queue", () => {
    let snapshot: desktopApi.DesktopSnapshot;
    let invalidate: () => void;
    let close: () => void;
    const release = vi.fn();
    const operation: desktopApi.DesktopOperation = {
      operationId: "step", kind: "extract", source: "cli", status: "running", startedAt: project.createdAt,
      endedAt: null, taskId: null, runId: null, projectId: null, summary: "scenery.mov", error: null, progress: 31.5,
    };
    const button = (selector: string) => container.querySelector<HTMLButtonElement>(selector)!;
    const click = async (selector: string) => { await act(async () => button(selector).click()); await flush(); };
    const change = async (patch: Partial<desktopApi.DesktopSnapshot>) => {
      snapshot = { ...snapshot, ...patch };
      await act(async () => invalidate());
      await flush();
    };
    const mount = async (key = "controlled") => {
      await act(async () => root.render(<LanguageProvider><App key={key} /></LanguageProvider>));
      await flush();
    };
    const manual = ".control-pair button:first-child", agent = ".control-pair button:last-child";
    it("lets a user browse summaries while verifying, then keeps the same selection without enabling early actions", async () => {
      await act(async () => { useAppStore.setState({projects: []}); });
      let finish!: (value: unknown) => void;
      mocks.getProjectOverview.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
      const cached = { ...project, name: '最近浏览', finalPly: null };
      mocks.getStartupProjects.mockResolvedValue([cached, { ...cached, id: 'other', name: '另一个' }]);
      snapshot = { ...snapshot, ready: false };
      await mount();
      await click('[data-preview-project=other]');
      expect(container.querySelector('.control-pane h1')?.textContent).toBe('另一个');
      await click('[data-preview-project="' + project.id + '"]');
      expect(container.querySelector('.control-pane h1')?.textContent).toBe('最近浏览');
      expect(container.querySelector('.control-pane .summary-detail')?.textContent).toContain(project.sourceName);
      expect(container.querySelector('.control-pane button, .history-preview .record-rename, .history-preview .preview-link')).toBeNull();
      expect(mocks.getProjectTaskDetail).not.toHaveBeenCalled();
      expect(useAppStore.getState().projects).toHaveLength(0);
      await act(async () => finish({ projectsRoot: 'E:/Projects', projects: [project] }));
      await flush();
      expect(container.querySelector('.history-preview')).toBeNull();
      expect(container.querySelector('.project-row.selected')?.getAttribute('data-project-id')).toBe(project.id);
      expect(container.querySelector('.control-pane h1')?.textContent).toBe(project.name);
      await change({ready: true});
      expect(container.querySelector('.project-row.selected')?.getAttribute('data-project-id')).toBe(project.id);
    });

    it('reuses the page prefetched in parallel with appearance without waiting to paint a draft', async () => {
      await act(async () => { useAppStore.setState({ projects: [] }); });
      let finish!: (value: unknown) => void;
      mocks.getProjectOverview.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
      const initialProjects = Promise.resolve([project]);
      await act(async () => root.render(<LanguageProvider><App key="prefetched" initialProjects={initialProjects} /></LanguageProvider>));
      await flush();
      expect(mocks.getStartupProjects).not.toHaveBeenCalled();
      expect(container.querySelector('.quality-list')).not.toBeNull();
      expect(container.querySelector('[data-preview-project]')?.textContent).toContain(project.name);
      await act(async () => finish({ projectsRoot: 'E:/Projects', projects: [] }));
      await flush();
      expect(container.querySelector('[data-preview-project]')).toBeNull();
    });

    it("does not resurrect a stale summary after the authoritative overview, including an empty library", async () => {
      let finish!: (value: unknown) => void;
      mocks.getStartupProjects.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
      mocks.getProjectOverview.mockResolvedValue({ projectsRoot: 'E:/Projects', projects: [] });
      await mount();
      await act(async () => finish([project]));
      await flush();
      expect(container.querySelector('[data-preview-project], [data-project-id]')).toBeNull();
    });

    it("keeps an offline project read-only until it is verified by a fresh scan", async () => {
      mocks.getProjectOverview.mockResolvedValueOnce({ projectsRoot: 'E:/Projects', projects: [], pendingProjects: [project] });
      await mount();
      await click('[data-preview-project]');
      expect(container.querySelector('.summary-detail')?.textContent).toContain('上次记录');
      expect(mocks.getProjectTaskDetail).not.toHaveBeenCalled();
      expect(container.querySelector('.control-pane button')).toBeNull();
      await click('.projects-pane .pane-header .refresh-action');
      expect(container.querySelector('[data-preview-project]')).toBeNull();
      expect(container.querySelector('.project-row.selected')?.getAttribute('data-project-id')).toBe(project.id);
      expect(mocks.getProjectTaskDetail).toHaveBeenCalledWith(project.id);
    });
    const unconfigured: agentApi.AgentIntegrations = {
      onboarded: false, clients: agentApi.agentClients.map(client => ({ client, state: "available" })),
    };
    beforeEach(() => {
      snapshot = { revision: 8, agent: false, connected: false, offline: false, settling: false,
        active: null, activeRunId: null, operations: [] };
      release.mockReset();
      mocks.cancelSharedTask.mockReset().mockResolvedValue(undefined);
      vi.spyOn(desktopApi, "desktopControlAvailable").mockReturnValue(true);
      vi.spyOn(desktopApi, "getDesktopSnapshot").mockImplementation(async () => snapshot);
      vi.spyOn(desktopApi, "onDesktopControl").mockImplementation(async handler => { invalidate = handler; return release; });
      vi.spyOn(desktopApi, "onDesktopCloseRequested").mockImplementation(async handler => { close = handler; return release; });
      vi.spyOn(desktopApi, "setDesktopControl").mockResolvedValue(undefined);
      vi.spyOn(desktopApi, "cancelDesktopOperation").mockResolvedValue(undefined);
      vi.spyOn(desktopApi, "stopAndExitDesktop").mockResolvedValue(undefined);
      vi.spyOn(agentApi, "getAgentIntegrations").mockResolvedValue({ ...unconfigured, onboarded: true });
      vi.spyOn(agentApi, "manageAgentIntegration").mockResolvedValue(unconfigured);
      vi.spyOn(agentApi, "dismissAgentOnboarding").mockResolvedValue(undefined);
    });
    afterEach(() => {
      const subscriptions = [desktopApi.desktopControlAvailable, desktopApi.getDesktopSnapshot,
        desktopApi.onDesktopControl, desktopApi.onDesktopCloseRequested, desktopApi.setDesktopControl,
        desktopApi.cancelDesktopOperation, desktopApi.stopAndExitDesktop,
        agentApi.getAgentIntegrations, agentApi.manageAgentIntegration, agentApi.dismissAgentOnboarding];
      for (const method of subscriptions) vi.mocked(method).mockRestore();
    });

    describe('optional generation engines', () => {
      const stepProject: ProjectSummary = {
        ...project, taskKind: 'steps', status: 'interrupted', finalPly: null, completedAt: null,
        name: 'Walk', sourceName: 'walk.mov', quality: null,
      };
      const frameStep: desktopApi.DesktopOperation = {
        ...operation, projectId: project.id, source: 'gui', operationId: 'frames', kind: 'extract',
        summary: 'ffmpeg', engine: 'ffmpeg', frameCount: 20,
      };
      const sfmStep: desktopApi.DesktopOperation = {
        ...frameStep, operationId: 'cameras', kind: 'sfm', summary: 'flashsfm', engine: 'flashsfm',
        engineParameters: { maxFeatures: 8192, maxMatches: 4096, optPp: false }, startedAt: '2026-08-22T14:10:00Z',
      };
      const trainStep: desktopApi.DesktopOperation = {
        ...frameStep, operationId: 'train', kind: 'training', summary: 'brush', engine: 'brush',
        startedAt: '2026-08-22T14:15:00Z',
      };
      const completed = (step: desktopApi.DesktopOperation): desktopApi.DesktopOperation =>
        ({ ...step, status: 'completed', endedAt: '2026-08-22T14:20:00Z', progress: 100 });
      const entry = (id: string) => ({
        id, name: id, installed: true, installedVersion: '1', version: '1', dependencies: [], invalid: false,
        partial: 0, requiredBytes: 1, installedBytes: 1, downloadBytes: 1, online: false, available: true, usable: true,
        description: { zh: '组件说明', en: 'Component summary' }, parameters: {},
        compatibility: { state: 'supported', compatibleGpus: ['test-gpu'], reason: '', requirements: {} },
      });
      let items: ReturnType<typeof entry>[];
      const start = vi.fn();
      const select = async (selector: string, value: string) => {
        const node = container.querySelector<HTMLSelectElement>(selector)!;
        await act(async () => {
          node.value = value;
          node.dispatchEvent(new Event('change', { bubbles: true }));
        });
        await flush();
      };
      const setText = async (selector: string, value: string) => {
        const node = container.querySelector<HTMLInputElement | HTMLTextAreaElement>(selector)!;
        await act(async () => {
          Object.getOwnPropertyDescriptor(Object.getPrototypeOf(node), 'value')!.set!.call(node, value);
          node.dispatchEvent(new Event('input', { bubbles: true }));
        });
        await flush();
      };
      const addVideo = async (path = 'E:/Capture/walk.mov') => {
        mocks.selectVideo.mockResolvedValueOnce(path);
        mocks.probeAndPlan.mockResolvedValue({
          inputType: 'video', video: { duration: 6, width: 1920, height: 1080, fps: 30, hasAlpha: false },
          imageSequence: null, plan: { estimatedFrames: 48, samplingFps: 8 },
        });
        await click('.material-input-menu button:first-child');
      };
      const showProject = (sourcePath = 'E:/Capture/walk.mov') => {
        mocks.getProjectOverview.mockResolvedValue({ projectsRoot: 'E:/Projects', projects: [stepProject] });
        mocks.getProjectTaskDetail.mockResolvedValue({ project: stepProject, sourcePath, inputType: null, logs: [] });
      };
      const sfm = '[data-engine-stage="sfm"]', trainer = '[data-engine-stage="train"]';
      beforeEach(() => {
        items = ['flashsfm', 'vggt-mu', 'instantgs'].map(entry);
        start.mockReset().mockImplementation(async () => {
          showProject();
          snapshot = { ...snapshot, active: 'frames', operations: [frameStep] };
          return { projectId: project.id, operationId: 'frames' };
        });
        vi.spyOn(tauri, 'invoke').mockImplementation(async (command, args) => {
          if (command === 'component_catalog') return { items, root: 'D:/components', freeBytes: 1e8 };
          if (command === 'start_engine_project') return start(args);
          if (command === 'inspect_engine_materials') {
            if ((args as { input: string }).input === 'E:/Capture/photos') return { frameCount: 20, rgb8: true, rgb: true };
            throw { details: { reason: 'camera' } };
          }
          throw new Error('Unexpected desktop command ' + command);
        });
        vi.spyOn(desktopApi, 'projectStepResults').mockResolvedValue({ projectId: project.id, activeModel: null, results: [] });
      });
      afterEach(() => {
        vi.mocked(tauri.invoke).mockRestore();
        vi.mocked(desktopApi.projectStepResults).mockRestore();
      });

      it('keeps default generation lazy and synchronizes independent recipes, reset, language and draft selection', async () => {
        await mount();
        expect(tauri.invoke).not.toHaveBeenCalledWith('component_catalog', expect.anything());
        expect(container.querySelectorAll('.quality-option')).toHaveLength(4);
        await click('.quality-list > .quality-option:last-child');
        expect(tauri.invoke).toHaveBeenCalledWith('component_catalog', { refresh: false });
        await select(sfm, 'flashsfm');
        expect(container.querySelector('.quality-option.selected')?.textContent).toContain('自定义');
        expect(container.querySelector('[data-engine="brush"]')?.textContent).toContain('训练质量');
        await click('[data-engine="brush"] input[value="high"]');
        expect(container.querySelector('.planner-switch')).toBeNull();
        await click('[data-engine="flashsfm"] .engine-fine-toggle');
        expect(container.querySelector('[data-option="--opt-pp"]')).toBeNull();
        await setText('[data-option="--max-features"]', '12000');
        const flashText = '[data-option="--max-features"]';
        expect(container.querySelector<HTMLInputElement>(flashText)?.value).toBe('12000');
        await select(sfm, 'vggt-mu');
        await click('[data-engine="vggt-mu"] .engine-fine-toggle');
        await setText('[data-option="--image-size"]', '320');
        expect(container.querySelector<HTMLInputElement>('[data-option="--image-size"]')?.value).toBe('320');
        await select(trainer, 'instantgs');
        expect(container.querySelector('[data-engine="brush"]')).toBeNull();
        await select(sfm, 'colmap');
        expect(container.querySelector('[data-engine="colmap"] input:checked')?.getAttribute('value')).toBe('balanced');
        await click('[data-engine="colmap"] input[value="fast"]');
        await click('[data-engine="instantgs"] .engine-fine-toggle');
        expect(container.querySelector('[data-option="--skip-lpips"]')).toBeNull();
        expect(container.querySelector('[data-option="--white-background"]')).toBeNull();
        await setText('[data-option="--iterations"]', '2000');
        await select(sfm, 'flashsfm');
        await click('[data-engine="flashsfm"] .engine-fine-toggle');
        expect(container.querySelector<HTMLInputElement>(flashText)?.value).toBe('12000');
        await click('[data-engine="flashsfm"] .engine-reset');
        expect(container.querySelector<HTMLInputElement>(flashText)?.value).toBe('8192');
        expect(container.querySelector<HTMLInputElement>('[data-option="--iterations"]')?.value).toBe('2000');
        await click('.language-action');
        expect(container.querySelector('.quality-option.selected')?.textContent).toContain('Custom');
        expect(container.querySelector('[data-engine="flashsfm"]')?.textContent).toContain('Feature limit');
        await click('.new-task-group .group-add-action');
        expect(container.querySelector('[data-engine-stage]')).toBeNull();
        await click('.draft-row');
        expect(container.querySelector<HTMLSelectElement>(trainer)?.value).toBe('instantgs');
        await select(sfm, 'vggt-mu');
        await click('[data-engine="vggt-mu"] .engine-fine-toggle');
        expect(container.querySelector<HTMLInputElement>('[data-option="--image-size"]')?.value).toBe('320');
        await select(trainer, 'brush');
        expect(container.querySelector('[data-engine="brush"] input:checked')?.getAttribute('value')).toBe('high');
        await click('.quality-list > .quality-option:nth-child(2)');
        expect(container.querySelector('[data-engine-stage]')).toBeNull();
        expect(container.querySelectorAll('.quality-option')).toHaveLength(4);
        expect(container.querySelector('.planner-switch')).not.toBeNull();
      });

      it('blocks unsupported hardware, missing packages, invalid text and incompatible media without losing the draft', async () => {
        items[1].compatibility.state = 'unsupported';
        items[2].installed = false;
        await mount();
        await addVideo();
        await click('.quality-list > .quality-option:last-child');
        expect(container.querySelector<HTMLOptionElement>(sfm + ' option[value="vggt-mu"]')?.disabled).toBe(true);
        await select(trainer, 'instantgs');
        expect(button('.primary-action').disabled).toBe(true);
        await click('.engine-recipe .engine-status .engine-link');
        expect(container.querySelector('.parts-list [aria-pressed=true]')?.textContent).toContain('模型训练');
        await click('.settings-heading > button');
        await select(trainer, 'brush');
        await select(sfm, 'flashsfm');
        expect(button('.primary-action').disabled).toBe(false);
        await click('[data-engine="flashsfm"] .engine-fine-toggle');
        await setText('[data-option="--max-matches"]', '21');
        expect(button('.primary-action').disabled).toBe(true);
        await click('[data-engine="flashsfm"] .engine-reset');
        expect(button('.primary-action').disabled).toBe(false);
        await addVideo('E:/another.mov');
        expect(button('.primary-action').disabled).toBe(true);
        await act(async () => { await new Promise(resolve => setTimeout(resolve, 180)); });
        expect(container.querySelector('.engine-warning')?.textContent).toContain('相机参数');
        await click('.queue-toggle');
        expect(button('.queue-toggle').getAttribute('aria-checked')).toBe('false');
        expect(container.querySelector('.queue-input-notice')?.textContent).toContain('自定义档位');
        expect(start).not.toHaveBeenCalled();
        await click('.quality-list > .quality-option:nth-child(2)');
        expect(container.querySelectorAll('.material-item')).toHaveLength(2);
        expect(button('.primary-action').disabled).toBe(false);
      });

      it('runs video as one desktop chain, then starts the next draft only after training completes', async () => {
        await mount();
        await addVideo();
        await click('.quality-list > .quality-option:last-child');
        await select(sfm, 'flashsfm');
        await click('[data-engine="flashsfm"] .engine-fine-toggle');
        await setText('[data-option="--max-features"]', '9216');
        const inspections = mocks.inspectMaterialInputs.mock.calls.length;
        await click('[data-engine="brush"] input[value="high"]');
        await click('[data-engine="brush"] .engine-fine-toggle');
        await setText('[data-option="--steps"]', '24200');
        await setText('[data-option="--max-resolution"]', '2048');
        expect(mocks.inspectMaterialInputs.mock.calls.length).toBe(inspections);
        await click('.new-task-group .group-add-action');
        await addVideo('E:/Capture/next.mov');
        await click('.draft-row');
        await click('.queue-toggle');
        mocks.startInputsPipeline.mockImplementationOnce(() => new Promise(() => {}));
        expect(button('.primary-action').disabled).toBe(false);
        await act(async () => { button('.primary-action').click(); button('.primary-action').click(); });
        await flush();
        expect(start).toHaveBeenCalledExactlyOnceWith({ controlRevision: 8, request: {
          name: 'walk.mov', input: 'E:/Capture/walk.mov', sfm: 'flashsfm', trainer: 'brush',
          sfmArgs: '--max-features 9216 --max-matches 4096', gpu: 'test-gpu',
          brushTuning: { steps: 24200, maxResolution: 2048 },
          projectsRoot: 'E:\\Projects', quality: 'high', frameSamplingFps: 8,
        } });
        expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
        expect(container.querySelectorAll('.draft-row')).toHaveLength(1);
        expect(loadTaskWorkspace().drafts.map(d => d.inputPath)).toEqual(['E:/Capture/next.mov']);
        expect(container.querySelector('.project-row.selected')?.getAttribute('data-project-id')).toBe(project.id);
        expect(container.querySelector('.cancel-action')).not.toBeNull();
        await change({ active: null, operations: [completed(frameStep)] });
        expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
        await change({ active: 'cameras', operations: [{ ...sfmStep, status: 'preparing', projectId: null }, completed(frameStep)] });
        expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
        await change({ active: 'cameras', operations: [sfmStep, completed(frameStep)] });
        expect(stepRows().map(step => step.dataset.stage)).toEqual(['extract', 'sfm']);
        await change({ active: 'train', operations: [trainStep, completed(sfmStep), completed(frameStep)] });
        expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
        await change({ active: null, operations: [completed(trainStep), completed(sfmStep), completed(frameStep)] });
        expect(mocks.startInputsPipeline).toHaveBeenCalledOnce();
        expect(mocks.startInputsPipeline.mock.calls[0][0].items[0].source.path).toBe('E:/Capture/next.mov');
        expect(mocks.startInputsPipeline.mock.calls[0].at(-1)).toBe(8);
      });

      it('stops the exact active stage and cancels automatic continuation', async () => {
        await mount();
        await addVideo();
        await click('.quality-list > .quality-option:last-child');
        await select(trainer, 'instantgs');
        await click('.queue-toggle');
        await click('.primary-action');
        await change({ active: 'cameras', operations: [sfmStep, completed(frameStep)] });
        await click('.cancel-action');
        expect(desktopApi.cancelDesktopOperation).toHaveBeenCalledExactlyOnceWith('cameras', 8);
        expect(button('.queue-toggle').getAttribute('aria-checked')).toBe('false');
        await change({ active: null, operations: [{ ...sfmStep, status: 'cancelled' }, completed(frameStep)] });
        expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
        expect(stepRows().at(-1)?.dataset.status).toBe('cancelled');
      });

      it('keeps saved arguments and releases the gate after the host rejects admission', async () => {
        start.mockRejectedValueOnce({ code: 'UNSUPPORTED_INPUT', message: '当前素材无法用于可选引擎' });
        await mount();
        await addVideo();
        await click('.quality-list > .quality-option:last-child');
        await select(trainer, 'instantgs');
        await click('[data-engine="instantgs"] .engine-fine-toggle');
        await setText('[data-option="--iterations"]', '1700');
        await click('.queue-toggle');
        await click('.primary-action');
        expect(button('.queue-toggle').getAttribute('aria-checked')).toBe('false');
        expect(container.querySelector('.detail-error')?.textContent).toContain('当前素材无法用于可选引擎');
        expect(loadTaskWorkspace().drafts[0]).toMatchObject({ running: false, engineSettings: {
          trainer: 'instantgs', args: { instantgs: '--iterations 1700 --skip-lpips' },
        } });
        await click('.primary-action');
        expect(start).toHaveBeenCalledTimes(2);
        expect(start.mock.calls[1][0]).toEqual(start.mock.calls[0][0]);
        expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
      });

      it('starts a saved custom queue entry after an ordinary GUI pipeline has finished', async () => {
        await mount();
        await addVideo('E:/Capture/first.mov');
        const first = loadTaskWorkspace().drafts[0];
        await click('.new-task-group .group-add-action');
        await addVideo('E:/Capture/second.mov');
        await click('.quality-list > .quality-option:last-child');
        await select(sfm, 'flashsfm');
        await select(trainer, 'instantgs');
        await click('[data-engine="instantgs"] .engine-fine-toggle');
        await setText('[data-option="--iterations"]', '1800');
        await click('.draft-row');
        await click('.queue-toggle');
        mocks.startInputsPipeline.mockResolvedValueOnce({
          projectId: 'ordinary', projectPath: project.projectPath, finalPly: project.finalPly, fileSize: 10, splatCount: 10,
          inputImages: 48, registeredImages: 48, registeredRatio: 1, points3d: 10, durationMs: 1, completedAt: project.completedAt,
          warning: null, logsDirectory: 'E:/logs',
        });
        mocks.getProjectOverview.mockResolvedValue({ projectsRoot: 'E:/Projects', projects: [{ ...project, id: 'ordinary', workspaceTaskId: first.id }] });
        await click('.primary-action');
        expect(mocks.startInputsPipeline).toHaveBeenCalledOnce();
        expect(mocks.startInputsPipeline.mock.calls[0][3]).toBe(first.id);
        expect(start).toHaveBeenCalledExactlyOnceWith({ controlRevision: 8, request: expect.objectContaining({
          input: 'E:/Capture/second.mov', projectsRoot: 'E:/Projects', sfm: 'flashsfm', trainer: 'instantgs', trainerArgs: '--iterations 1800 --skip-lpips',
        }) });
      });

      const showArtifact = async (stage: 'sfm' | 'map' | 'extract', path: string, count: number | null = 20,
        status: desktopApi.StepResult['status'] = 'candidate', otherAdopted = false) => {
        const step = completed(stage === 'extract' ? frameStep : sfmStep);
        snapshot = { ...snapshot, operations: [{ ...step, artifactId: 'registered', frameCount: count }] };
        showProject(path);
        const result: desktopApi.StepResult = {
          id: 'registered', operationId: step.operationId, status, stage, revision: 2, bytes: 2048, files: 40, output: 'D:/delivery',
        };
        vi.mocked(desktopApi.projectStepResults).mockResolvedValue({
          projectId: project.id, activeModel: null, results: otherAdopted
            ? [result, { ...result, status: 'adopted', id: 'chosen', operationId: 'another' }] : [result],
        });
        start.mockImplementation(() => new Promise(() => {}));
        await mount();
        await click('[data-project-id="' + project.id + '"]');
        expect(container.querySelector(timeline)?.textContent).not.toContain('--max-features');
        await openStep(step.kind);
      };

      it('describes the manual training recipe in plain language and separates its verified delivery', async () => {
        snapshot = { ...snapshot, operations: [{
          ...completed(trainStep), manualGeneration: true, published: true, engine: 'instantgs',
          engineParameters: { iterations: 1750, whiteBackground: true, skipLpips: true },
          publicationStartedAt: '2026-08-22T14:19:00Z', artifactId: 'model-id', fileSize: 2048, splatCount: 678,
          output: 'D:/private/training-123',
        }] };
        showProject('E:/Original/photos');
        await mount();
        await click('[data-project-id="' + project.id + '"]');
        await openStep('training');
        const body = () => container.querySelector('.one-step')!.textContent;
        expect(body()).toContain('InstantGS');
        expect(body()).toContain('训练次数1,750');
        expect(body()).toContain('白色背景');
        expect(body()).not.toMatch(/--iterations|lpips|model-id|training-123/i);
        await openStep('exporting');
        expect(body()).toContain('PLY');
        expect(body()).toContain('678');
        expect(body()).not.toMatch(/InstantGS|训练次数|model-id|training-123/);
      });

      it.each(['sfm', 'map'] as const)('trains from a registered %s after the previous engine has been removed', async stage => {
        items[0].installed = false;
        await showArtifact(stage, 'E:/Original/photos');
        expect(container.querySelector('.one-step .step-engine')?.textContent).toContain('FlashSfM');
        expect(container.querySelector('.one-step .step-engine')?.textContent).toContain('--max-features');
        expect(container.querySelector('.one-step .step-engine')?.textContent).toContain('--opt-pp');
        await click('.execution-row > .step-retrain');
        expect(container.querySelector(sfm)).toBeNull();
        expect(container.querySelector('[data-engine="flashsfm"]')).toBeNull();
        expect(button('.retrain-dialog footer .primary-action').disabled).toBe(false);
        await click('[data-engine="brush"] input[value="high"]');
        await click('.retrain-dialog footer .primary-action');
        expect(start).toHaveBeenCalledExactlyOnceWith({ controlRevision: 8, request: {
          projectId: project.id, fromArtifact: 'registered', expectedArtifactId: null, name: 'Walk', input: 'E:/Original/photos',
          sfm: 'flashsfm', trainer: 'brush', quality: 'high', gpu: 'test-gpu',
        } });
        expect(mocks.resumePipeline).not.toHaveBeenCalled();
      });

      it.each([20, 121])('reuses registered extracted stills and asks only for the applicable confirmation (%i photos)', async count => {
        await showArtifact('extract', 'E:/Original/photos', count);
        await click('.queue-toggle');
        await click('.execution-row > .step-retrain');
        expect(button('.retrain-dialog footer .primary-action').disabled).toBe(true);
        await select(trainer, 'instantgs');
        expect(button('.retrain-dialog footer .primary-action').disabled).toBe(true);
        if (count < 30) await click('.engine-photo-warning input');
        else await click('.engine-photo-order input[value="sequential"]');
        expect(button('.retrain-dialog footer .primary-action').disabled).toBe(false);
        await click('.retrain-dialog footer .primary-action');
        expect(start).toHaveBeenCalledExactlyOnceWith({ controlRevision: 8, request: {
          projectId: project.id, fromArtifact: 'registered', expectedArtifactId: null, name: 'Walk', input: 'E:/Original/photos',
          sfm: 'colmap', trainer: 'instantgs', trainerArgs: '--iterations 1000 --skip-lpips',
          quality: 'balanced', gpu: 'test-gpu', ...(count < 30 ? { acceptSmallImageWarning: true } : { matching: 'sequential' }),
        } });
        expect(button('.queue-toggle').getAttribute('aria-checked')).toBe('false');
      });

      it.each(['superseded', 'candidate'] as const)('does not offer an unselected %s artifact', async status => {
        await showArtifact('extract', 'D:/photos', 20, status, status === 'candidate');
        expect(container.querySelector('.execution-row > .step-retrain')).toBeNull();
        expect(start).not.toHaveBeenCalled();
      });

      it.each(['D:/original/photos', 'D:/original/clip.MOV'])('handles missing frame counts on legacy extract records for %s', async path => {
        await showArtifact('extract', path, null, 'adopted');
        await click('.execution-row > .step-retrain');
        await select(trainer, 'instantgs');
        const photos = path.endsWith('photos');
        expect(button('.retrain-dialog footer .primary-action').disabled).toBe(photos);
        if (photos) {
          await click('.engine-photo-warning input');
          expect(button('.retrain-dialog footer .primary-action').disabled).toBe(true);
          await click('.engine-photo-order input[value="exhaustive"]');
        } else {
          expect(container.querySelector('.engine-photo-warning')).toBeNull();
          expect(container.querySelector('.engine-photo-order')).toBeNull();
        }
        await click('.retrain-dialog footer .primary-action');
        expect(start).toHaveBeenCalledExactlyOnceWith({ controlRevision: 8, request: {
          name: 'Walk', projectId: project.id, fromArtifact: 'registered', expectedArtifactId: null, input: path,
          sfm: 'colmap', trainer: 'instantgs', trainerArgs: '--iterations 1000 --skip-lpips',
          quality: 'balanced', gpu: 'test-gpu', ...(photos ? { matching: 'exhaustive', acceptSmallImageWarning: true } : {}),
        } });
      });

      it('requires explicit small-photo consent and refuses submission after desktop handover', async () => {
        await mount();
        mocks.selectImageSequence.mockResolvedValueOnce('E:/Capture/photos');
        mocks.inspectMaterialInputs.mockImplementation(async inputs => maskInspection(inputs, { imageCount: 20 }));
        await click('.material-input-menu button:last-child');
        await click('.quality-list > .quality-option:last-child');
        await select(sfm, 'vggt-mu');
        expect(button('.primary-action').disabled).toBe(true);
        await act(async () => { await new Promise(resolve => setTimeout(resolve, 180)); });
        expect(button('.primary-action').disabled).toBe(false);
        await click('.primary-action');
        expect(container.querySelector('.preflight-dialog')?.textContent).toContain('20');
        expect(start).not.toHaveBeenCalled();
        await click('.preflight-accept input');
        await change({ revision: 9, agent: true });
        await click('.preflight-dialog .primary-action');
        expect(start).not.toHaveBeenCalled();
        await change({ revision: 10, agent: false });
        await click('.primary-action');
        await click('.preflight-accept input');
        await click('.preflight-dialog .primary-action');
        expect(start).toHaveBeenCalledExactlyOnceWith({ controlRevision: 10, request: {
          name: 'photos', input: 'E:/Capture/photos', sfm: 'vggt-mu', trainer: 'brush',
          sfmArgs: '--image-size 256', gpu: 'test-gpu', projectsRoot: 'E:\\Projects',
          quality: 'balanced', acceptSmallImageWarning: true,
        } });
      });
    });

    it("opens setup on first use, keeps manual control after cancel and setup, and requires a new handover", async () => {
      const configured: agentApi.AgentIntegrations = {
        onboarded: false, clients: unconfigured.clients.map(item => item.client === "codex" ? { ...item, state: "configured" } : item),
      };
      const read = vi.mocked(agentApi.getAgentIntegrations).mockResolvedValue(unconfigured);
      vi.mocked(agentApi.manageAgentIntegration).mockResolvedValueOnce(configured);
      await mount();
      button(agent).focus();
      await click(agent);
      expect(read).toHaveBeenCalledOnce();
      expect(document.activeElement?.id).toBe("settings-tab-mcp");
      expect(button("#settings-tab-mcp").textContent).toBe("Agent 接入");
      expect(container.querySelectorAll("#settings-panel-mcp [data-agent-client]")).toHaveLength(5);
      expect(container.querySelector(".settings-heading .agent-mode")?.textContent).toContain("人工接管");
      await act(async () => window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })));
      expect(container.querySelector(".settings-dialog")).toBeNull();
      expect(document.activeElement).toBe(button(agent));
      expect(agentApi.dismissAgentOnboarding).not.toHaveBeenCalled();
      expect(agentApi.manageAgentIntegration).not.toHaveBeenCalled();
      expect(desktopApi.setDesktopControl).not.toHaveBeenCalled();
      await click(agent);
      await click('[data-agent-client="codex"] [data-agent-action="connect"]');
      expect(agentApi.manageAgentIntegration).toHaveBeenCalledExactlyOnceWith("codex", "connect");
      expect(container.querySelector('[data-agent-action="dismiss"]')).toBeNull();
      expect(container.querySelector('[data-agent-connection]')).toBeNull();
      await click(".settings-heading > button");
      expect(button(manual).getAttribute("aria-pressed")).toBe("true");
      expect(desktopApi.setDesktopControl).not.toHaveBeenCalled();
      read.mockResolvedValue(configured);
      await click(agent);
      expect(desktopApi.setDesktopControl).toHaveBeenCalledExactlyOnceWith(snapshot, true, false);
    });

    it("remembers an explicit alternative setup without handing over on dismissal or on read failure", async () => {
      vi.mocked(agentApi.getAgentIntegrations).mockRejectedValueOnce(new Error("private diagnostic"))
        .mockResolvedValueOnce(unconfigured);
      await mount();
      await click(agent);
      expect(container.querySelector("#settings-panel-mcp")?.textContent).not.toContain("private diagnostic");
      expect(desktopApi.setDesktopControl).not.toHaveBeenCalled();
      await click('[data-agent-action="retry"]');
      await click('[data-agent-action="dismiss"]');
      expect(agentApi.dismissAgentOnboarding).toHaveBeenCalledOnce();
      expect(container.querySelector(".settings-dialog")).toBeNull();
      expect(desktopApi.setDesktopControl).not.toHaveBeenCalled();
      await click(agent);
      expect(desktopApi.setDesktopControl).toHaveBeenCalledExactlyOnceWith(snapshot, true, false);
    });

    it.each(["manual", "revision", "settings"])("ignores a delayed setup read after a new %s choice", async reason => {
      let finish!: (data: agentApi.AgentIntegrations) => void;
      const read = vi.mocked(agentApi.getAgentIntegrations).mockImplementationOnce(() => new Promise(done => { finish = done; }));
      await mount();
      await act(async () => { button(agent).click(); button(agent).click(); });
      expect(read).toHaveBeenCalledOnce();
      expect(button(agent).getAttribute("aria-disabled")).toBe("true");
      if (reason === "manual") await click(manual);
      else if (reason === "revision") await change({ revision: 9 });
      else {
        await click(".topbar-actions .settings-action:not(.language-action)");
        await click(".settings-heading button");
      }
      await act(async () => finish({ ...unconfigured, onboarded: true }));
      expect(desktopApi.setDesktopControl).not.toHaveBeenCalled();
      expect(button(agent).getAttribute("aria-disabled")).toBe("false");
      await click(agent);
      expect(desktopApi.setDesktopControl).toHaveBeenCalledExactlyOnceWith(snapshot, true, false);
    });

    it("binds no project, waits for the authoritative mode and ignores repeated clicks and old revisions", async () => {
      mocks.getProjectOverview.mockResolvedValue({ projectsRoot: "", projects: [] });
      await mount();
      expect(button(manual).getAttribute("aria-pressed")).toBe("true");
      await act(async () => {
        button(manual).focus();
        button(manual).dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
      });
      expect(document.activeElement).toBe(button(agent));
      let resolve!: () => void;
      vi.mocked(desktopApi.setDesktopControl).mockImplementationOnce(() => new Promise(done => { resolve = done; }));
      await act(async () => { button(agent).click(); button(agent).click(); });
      expect(desktopApi.setDesktopControl).toHaveBeenCalledExactlyOnceWith(snapshot, true, false);
      expect(button(manual).getAttribute("aria-pressed")).toBe("true");
      expect(button(".queue-toggle").disabled).toBe(true);
      snapshot = { ...snapshot, revision: 9, agent: true };
      await act(async () => resolve());
      expect(button(agent).getAttribute("aria-pressed")).toBe("true");
      expect(container.textContent).toContain("等待 Agent 连接");
      expect(container.querySelector('.topbar [data-agent-connection="waiting"]')?.textContent).toBe("等待 Agent 连接");
      await change({ connected: true });
      expect(container.textContent).toContain("Agent 已连接");
      expect(container.querySelector('.topbar [data-agent-connection="connected"]')?.textContent).toBe("Agent 已连接");
      await change({ offline: true, connected: false });
      expect(container.textContent).toContain("Agent 已离线");
      expect(container.querySelector('.topbar [data-agent-connection="offline"]')?.textContent).toBe("Agent 已断开");
      await change({ revision: 8, agent: false });
      expect(button(agent).getAttribute("aria-pressed")).toBe("true");
      await click(".language-action");
      expect(button(manual).getAttribute('aria-label')).toBe('Manual control');
      expect(button(agent).getAttribute('aria-label')).toBe('Agent control');
      expect(button(manual).textContent).toBe('');
      expect(button(agent).textContent).toBe('');
      expect(container.querySelector('.desktop-control + .language-action')).not.toBeNull();
      expect(container.textContent).toContain("Agent offline");
      expect(container.querySelector('.topbar [data-agent-connection="offline"]')?.textContent).toBe("Agent disconnected");
      await mount("other");
      expect(release).toHaveBeenCalledTimes(2);
    });

    it("coalesces invalidations during a read, locks out failed reads, and recovers with an authoritative refresh", async () => {
      let finish!: (value: desktopApi.DesktopSnapshot) => void;
      const read = vi.mocked(desktopApi.getDesktopSnapshot);
      read.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
      await mount();
      await act(async () => { invalidate(); invalidate(); invalidate(); });
      expect(read).toHaveBeenCalledOnce();
      expect(button(agent).getAttribute("aria-disabled")).toBe("true");
      const old = snapshot;
      snapshot = { ...snapshot, revision: 9, agent: true };
      await act(async () => finish(old));
      expect(read).toHaveBeenCalledTimes(2);
      expect(button(agent).getAttribute("aria-pressed")).toBe("true");
      read.mockRejectedValueOnce(new Error("no response"));
      await change({});
      await click(manual);
      expect(desktopApi.setDesktopControl).not.toHaveBeenCalled();
      expect(container.querySelector(".desktop-issue")?.textContent).toContain("无法同步");
      await click(".refresh-action");
      expect(button(manual).getAttribute("aria-disabled")).toBe("false");
      await click(manual);
      expect(desktopApi.setDesktopControl).toHaveBeenCalledExactlyOnceWith(snapshot, false, false);
      expect(button(agent).getAttribute("aria-pressed")).toBe("true");
    });

    it("keeps each training call's operator, progress and parameters when an agent changes the preset", async () => {
      const task = sharedTask({
        source: 'cli', agent_created: true, custom_training: true,
        runs: [
          { run_id: 'original', kind: 'initial', source: 'gui', agent_created: false, status: 'interrupted',
            started_at: project.createdAt, ended_at: '2026-08-22T14:04:00Z', step_history: [
              { stage: 'trainingSplats', sequence: 1, timestamp: project.createdAt, stage_progress: 40,
                parameters: { training_steps: 12000, max_resolution: 1024 } },
            ] },
          { run_id: 'run-1', kind: 'continue', source: 'cli', agent_created: true, status: 'completed',
            started_at: '2026-08-22T14:05:00Z', ended_at: project.completedAt, step_history: [
              { stage: 'trainingSplats', sequence: 1, timestamp: '2026-08-22T14:05:00Z',
                parameters: { training_steps: 18000, max_resolution: 2048 } },
              { stage: 'exporting', sequence: 9, timestamp: '2026-08-22T14:07:05Z' },
            ] },
        ],
      });
      mocks.getSharedTasks.mockResolvedValue([task]);
      mocks.getProjectOverview.mockResolvedValue({ projectsRoot: 'E:/Projects', projects: [project] });
      await mount();
      await click('.project-row[data-task-id="shared-1"]');
      const [first, second] = stepRows().filter(row => row.dataset.stage === 'trainingSplats');
      expect(stepToggle(first).querySelector('.by-agent')).toBeNull();
      expect(stepToggle(first).querySelector('.stage-percentage')?.textContent).toBe('40.0%');
      expect(stepToggle(second).querySelector('.by-agent')?.textContent).toBe('Agent');
      expect(stepToggle(second).querySelector('.step-duration')?.textContent).toMatch(/2.*5/);
      for (const selector of ['.project-detail-stats', '.project-row.selected .project-stats']) {
        expect(container.querySelector(selector)?.textContent).toContain('自定义');
      }
      expect(container.querySelector(timeline)?.textContent).not.toMatch(/CLI|续跑|original|run-1|12,000|18,000/);
      for (const [row, expected, other] of [[first, '12000', '18000'], [second, '18000', '12000']] as const) {
        await act(async () => stepToggle(row).click());
        const values = expandedStep(row).querySelector('.step-params')?.textContent?.replaceAll(',', '');
        expect(values).toContain(expected);
        expect(values).not.toContain(other);
      }
    });

    it("folds only the matching receipt into the current run without changing its stop target", async () => {
      const running = sharedTask({
        source: "cli", status: "running", stage: "trainingSplats", estimated_progress: 65, progress: 27.5,
        runs: [{ run_id: "run-1", kind: "initial", source: "cli", started_at: project.createdAt, step_history: [
          { stage: "reconstructing", sequence: 1, timestamp: project.createdAt },
          { stage: "trainingSplats", sequence: 4, timestamp: "2026-08-22T14:15:00Z" },
        ] }],
      });
      const receipt = { ...operation, projectId: running.project_id, taskId: running.task_id, runId: running.run_id, kind: "generate", agentCreated: true };
      await mount();
      await publishTask(running);
      await change({ active: running.task_id, activeRunId: running.run_id, operations: [
        receipt, { ...receipt, runId: "different", operationId: "another", status: "failed", agentCreated: false,
          startedAt: "2026-08-22T13:00:00Z", endedAt: "2026-08-22T13:01:00Z" },
      ] });
      expect(container.querySelector(".history-view")).toBeNull();
      expect(stepRows()).toHaveLength(0);
      expect(container.querySelector('.topbar .desktop-activity')).toBeNull();
      expect(container.querySelector('.project-row .project-activity')?.textContent).toContain('Splat 训练');
      await click('.project-row[data-task-id="shared-1"]');
      const rows = stepRows();
      expect(rows.map(({ dataset: data }) => [data.operationId, data.taskId, data.runId, data.stage, data.status])).toEqual([
        ["another", running.task_id, "different", "generate", "failed"],
        [undefined, running.task_id, running.run_id, "reconstructing", "completed"],
        [undefined, running.task_id, running.run_id, "trainingSplats", "running"],
      ]);
      const [unrelated, previous, active] = rows;
      expect(unrelated.querySelector(".by-agent")).toBeNull();
      expect(previous.querySelector(".by-agent")?.textContent).toBe("Agent");
      await act(async () => stepToggle(active).click());
      const detail = expandedStep(active);
      expect(detail.querySelector(".execution-status")?.textContent).toBe("运行中");
      expect(detail.querySelector(".step-head")?.textContent).toContain("Agent 触发");
      expect(detail.querySelector("time")?.dateTime).toBe("2026-08-22T14:15:00Z");
      expect(stepToggle(active).querySelector(".by-agent")?.textContent).toBe("Agent");
      expect(stepToggle(active).querySelector('.execution-title')?.textContent).toBe("Splat 训练");
      expect(container.querySelector(".current-phase .stage-percentage")).toBeNull();
      expect(stepToggle(active).querySelector('.stage-percentage')?.textContent).toBe('27.5%');
      expect(container.querySelector(".live-heading .mono")?.textContent).toBe("65.0%");
      expect(container.querySelector(".execution-ids, .execution-ids-button")).toBeNull();
      expect(container.querySelector(timeline)?.textContent).not.toMatch(/CLI|MCP|来源|编号|执行记录|第\s*\d+\s*次执行|续跑|shared-1|run-1|another/);
      await click(".cancel-action");
      expect(mocks.cancelSharedTask).toHaveBeenCalledExactlyOnceWith(running.task_id, running.run_id, 8);
      expect(desktopApi.cancelDesktopOperation).not.toHaveBeenCalled();
    });

    it("stops only the authoritative task and run while an agent controls another project", async () => {
      const running = sharedTask({ source: "cli", status: "running", stage: "trainingSplats" });
      await mount();
      await publishTask(running);
      await change({ agent: true, revision: 12, active: running.task_id, activeRunId: running.run_id });
      expect(button(".control-pane .primary-action").disabled).toBe(true);
      await click('.project-row[data-task-id="shared-1"]');
      await act(async () => { button(".cancel-action").click(); button(".cancel-action").click(); });
      expect(mocks.cancelSharedTask).toHaveBeenCalledExactlyOnceWith(running.task_id, running.run_id, 12);
      expect(desktopApi.cancelDesktopOperation).not.toHaveBeenCalled();
      expect(mocks.cancelPipeline).not.toHaveBeenCalled();
      expect(desktopApi.setDesktopControl).not.toHaveBeenCalled();
    });

    it.each([true, false])("requires an explicit takeover decision bound to the current run (stop=%s)", async stop => {
      snapshot = { ...snapshot, agent: true, active: "job", activeRunId: "r1" };
      await mount();
      await click(manual);
      expect(document.activeElement?.textContent).toBe("完成当前步骤后接管");
      await act(async () => { document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
      expect(document.activeElement).toBe(button(manual));
      await click(manual);
      await change({ activeRunId: "r2" });
      expect(container.querySelector(".takeover-choices")).toBeNull();
      expect(desktopApi.setDesktopControl).not.toHaveBeenCalled();
      await click(manual);
      await click(stop ? ".takeover-stop" : ".takeover-choices button:first-of-type");
      expect(desktopApi.setDesktopControl).toHaveBeenCalledExactlyOnceWith(snapshot, false, stop);
      await change({ revision: 9, agent: false, settling: true });
      expect(button(".queue-toggle").disabled).toBe(true);
      expect(button(agent).getAttribute("aria-disabled")).toBe("true");
    });

    it("does not silently retarget a native exit, even when already settling", async () => {
      snapshot = { ...snapshot, settling: true, active: "step", operations: [operation] };
      await mount();
      await act(async () => close());
      expect(document.activeElement?.textContent).toBe("留在应用");
      await click(".desktop-exit button:first-child");
      expect(desktopApi.stopAndExitDesktop).not.toHaveBeenCalled();
      await act(async () => close());
      await change({ active: "task", activeRunId: "run", operations: [] });
      expect(container.querySelector(".desktop-exit .takeover-stop")).toBeNull();
      await click(".desktop-exit button:last-child");
      expect(desktopApi.stopAndExitDesktop).not.toHaveBeenCalled();
      await click(".desktop-exit .takeover-stop");
      expect(desktopApi.stopAndExitDesktop).toHaveBeenCalledExactlyOnceWith(snapshot);
      expect(button(".desktop-exit button:last-child").disabled).toBe(true);
    });

    it("keeps a completed result while Agent works and locates its exact project only on request", async () => {
      const existing = sharedTask({ source: "mcp", runs: [
        { run_id: "old", kind: "initial", source: "cli", status: "failed", started_at: project.createdAt,
          stages: ["matching", "reconstructing"] },
        { run_id: "run-1", kind: "continue", source: "gui", status: "completed", started_at: "2026-08-22T14:30:00Z",
          stages: ["trainingSplats", "exporting"] },
      ] });
      const other = { ...project, id: 'other', name: '另一个项目', projectPath: 'E:/other' };
      mocks.getSharedTasks.mockResolvedValue([existing]);
      mocks.getProjectOverview.mockResolvedValue({ projectsRoot: "E:/Projects", projects: [project, other] });
      mocks.getProjectTaskDetail.mockResolvedValueOnce({
        project: other, sourcePath: 'E:/other.mov', inputType: 'video', projectsRoot: 'E:/Projects', plannerEnabled: true,
        stage: 'completed', progress: 100, logs: [{ source: 'brush', message: 'other project output' }],
      });
      await mount();
      await click('.project-row[data-project-id="other"]');
      const active = { ...operation, projectId: project.id, agentCreated: true, kind: 'training', startedAt: '2026-08-22T15:10:00Z' };
      const unbound = { ...operation, operationId: 'legacy' };
      await change({ active: "step", agent: true, operations: [active, unbound] });
      expect(container.querySelector('.project-row.selected')?.getAttribute('data-project-id')).toBe('other');
      expect(stepRows().map(row => row.dataset.stage)).toEqual([
        'probingVideo', 'extractingFrames', 'extractingFeatures', 'matching', 'reconstructing', 'trainingSplats', 'exporting',
      ]);
      expect(container.querySelector(`${timeline} > li:is([data-task-id], [data-operation-id])`)).toBeNull();
      expect(container.querySelector('.live-log .legacy-source-log')?.textContent).toContain('other project output');
      expect(container.querySelectorAll('.completed-task-group .project-row')).toHaveLength(2);
      expect(container.querySelector('.completed-task-group .project-activity')?.textContent).toContain('Agent');
      expect(container.querySelector('.topbar .desktop-activity')).toBeNull();
      expect(container.querySelector('.completed-task-group .project-activity')?.textContent).toContain('31.5%');
      await change({ operations: [{ ...active, progress: 18 }, unbound] });
      expect(container.querySelector('.completed-task-group .project-activity')?.textContent).toContain('31.5%');
      await click('.project-row[data-task-id="shared-1"]');
      expect(container.querySelector('.project-row.selected')?.getAttribute('data-project-id')).toBe(project.id);
      const rows = stepRows();
      expect(rows.map(({ dataset: data }) => [data.runId ?? data.operationId, data.stage, data.status])).toEqual([
        ['old', 'matching', 'completed'], ['old', 'reconstructing', 'failed'],
        ['run-1', 'trainingSplats', 'completed'], ['run-1', 'exporting', 'completed'],
        ['step', 'training', 'running'],
      ]);
      const standalone = rows[4];
      expect(standalone.dataset.operationId).toBe('step');
      expect(standalone.querySelector('.stage-percentage')?.textContent).toBe('31.5%');
      await act(async () => stepToggle(standalone).click());
      expect(expandedStep(standalone).querySelector('.step-head')?.textContent).toContain('Agent 触发');
      expect(container.querySelector('.shared-task-detail > .project-detail-stats')).not.toBeNull();
      expect(container.querySelector('.log-toolbar > span')?.textContent).toBe('步骤日志 · Splat 训练');
      expect([...container.querySelectorAll('.live-log .log-line p')].map(line => line.textContent)).toEqual(['Splat 训练 · 运行中']);
      expect(container.querySelector('.live-log')?.textContent).not.toContain('other project output');
      expect(container.querySelector('.live-log .log-line > span')?.textContent).toBe('Agent');
      expect(button('.project-row.selected .preview-link').disabled).toBe(false);
      await click('.cancel-action');
      expect(desktopApi.cancelDesktopOperation).toHaveBeenCalledExactlyOnceWith("step", 8);
      expect(mocks.cancelSharedTask).not.toHaveBeenCalled();
      await change({ active: null, operations: [{ ...active, status: 'cancelled', endedAt: '2026-08-22T15:10:15Z' }, unbound] });
      expect(container.querySelectorAll('.completed-task-group .project-row')).toHaveLength(2);
      expect(container.querySelector('.project-activity')).toBeNull();
      const cancelled = expandedStep(standalone);
      expect(standalone.dataset.status).toBe('cancelled');
      expect(cancelled.textContent).toContain('当前模型未更改');
      expect([...container.querySelectorAll('.live-log .log-line p')].map(line => line.textContent)).toEqual([
        'Splat 训练 · 运行中', 'Splat 训练 · 已取消',
      ]);
      await act(async () => stepToggle(standalone).click());
      expect(standalone.querySelector('.one-step')).toBeNull();
      expect(standalone.querySelector('.by-agent')?.textContent).toBe('Agent');
      expect(container.querySelectorAll(`${timeline} .by-agent`)).toHaveLength(1);
      expect(button('.project-row.selected .preview-link').disabled).toBe(false);
    });

    it("locates a standalone candidate under the waiting project's own collapsed group", async () => {
      const paused = { ...project, status: "interrupted", finalPly: null, completedAt: null } as const;
      const existing = sharedTask({ source: "cli", status: "waiting", stage: "reconstructing" });
      mocks.getSharedTasks.mockResolvedValue([existing]);
      mocks.getProjectOverview.mockResolvedValue({ projectsRoot: "E:/Projects", projects: [paused] });
      await mount();
      const toggle = '[aria-controls="unfinished-task-group-content"]';
      if (button(toggle).getAttribute("aria-expanded") === "true") await click(toggle);
      await change({ active: "step", agent: true, operations: [
        { ...operation, projectId: project.id, agentCreated: true, kind: "candidate" },
      ] });
      expect(button(toggle).getAttribute("aria-expanded")).toBe("false");
      await click(toggle);
      await click('#unfinished-task-group-content .project-row[data-task-id="shared-1"]');
      expect(button(toggle).getAttribute("aria-expanded")).toBe("true");
      expect(container.querySelector('#unfinished-task-group-content .project-row.selected')?.getAttribute('data-project-id')).toBe(project.id);
      const candidates = stepRows().filter(row => row.dataset.operationId === 'step');
      expect(candidates).toHaveLength(1);
      expect(candidates[0].dataset.stage).toBe('candidate');
      await act(async () => stepToggle(candidates[0]).click());
      expect(expandedStep(candidates[0]).querySelector('.step-head')?.textContent).toContain('Agent 触发');
    });

    const prepareQueue = async () => {
      const gpuSelection = { localDeviceId: "test-gpu", deviceKind: "discreteGpu", selectionConfidence: "uniqueModel" } as const;
      const first = { ...createGenerationDraft(1), gpuSelection, inputPath: "E:/first.mov" };
      const next = { ...createGenerationDraft(2), gpuSelection, inputPath: "E:/second.mov" };
      mocks.inspectMaterialInputs.mockImplementation(inputs => Promise.resolve(maskInspection(inputs)));
      saveTaskWorkspace([first, next], { kind: "draft", id: first.id }, 3);
      await mount();
      await click(".queue-toggle");
      expect(button(".queue-toggle").getAttribute("aria-checked")).toBe("true");
      return { first, next };
    };
    it.each(["cli", "mcp"] as const)("never lets an external %s run replace a draft or trigger the desktop queue", async source => {
      const { first, next } = await prepareQueue();
      const external = sharedTask({ source, status: "running", stage: "reconstructing", agent_created: null });
      const focus = button(".language-action");
      focus.focus();
      await change({ active: external.task_id, activeRunId: external.run_id });
      await publishTask(external);
      mocks.getAppRuntimeStatus.mockResolvedValue({ pipelineRunning: true, pipelineWorkspaceTaskId: null });
      await act(async () => { window.dispatchEvent(new Event("focus")); });
      await flush();
      expect(document.activeElement).toBe(focus);
      expect(loadTaskWorkspace().drafts.map(draft => draft.id)).toEqual([first.id, next.id]);
      expect(loadTaskWorkspace().drafts.some(draft => draft.running)).toBe(false);
      await publishTask({ ...external, revision: 2, status: "waiting", substage: "reconstruction" });
      await publishTask({ ...external, revision: 3, status: "cancelled" });
      await publishTask({ ...external, revision: 4, status: "completed" });
      await change({ active: null, activeRunId: null });
      expect(JSON.parse(localStorage.getItem(TASK_WORKSPACE_STORAGE_KEY)!).selected).toEqual({ kind: "draft", id: first.id });
      expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
      expect(mocks.startPipeline).not.toHaveBeenCalled();
      expect(mocks.resumePipeline).not.toHaveBeenCalled();
    });
    it("keeps Agent review out of the draft queue and removes both continue actions until the service releases review", async () => {
      const { first, next } = await prepareQueue();
      const review = { goal: "保留建筑主体", output: "spz", maxRetries: 2, timeoutMinutes: 15, closed: false,
        pending: "masks", history: [] };
      const item = sharedTask({ source: "cli", agent_created: true, status: "waiting", stage: "extractingFrames", review });
      await publishTask(item);
      await click('[data-task-id="shared-1"] .project-select');
      const actions = () => container.querySelectorAll('[data-task-id="shared-1"] .resume-link, .shared-task-detail .primary-action');
      expect(container.querySelector('.agent-review[data-review-stage="masks"]')?.textContent).toContain(review.goal);
      expect(actions()).toHaveLength(0);
      await publishTask({ ...item, revision: 2, review: { ...review, closed: true, pending: null } });
      expect(container.querySelector('.agent-review[data-review-state="closed"]')).not.toBeNull();
      expect(actions()).toHaveLength(0);
      await publishTask({ ...item, revision: 3, run_id: "run-2", review: null });
      expect(container.querySelector(".agent-review")).toBeNull();
      expect(actions()).toHaveLength(2);
      expect(loadTaskWorkspace().drafts.map(draft => draft.id)).toEqual([first.id, next.id]);
      expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
      expect(mocks.startPipeline).not.toHaveBeenCalled();
      expect(mocks.resumePipeline).not.toHaveBeenCalled();
    });
    it.each(["normal", "handover", "TASK_WAITING", "CONTROL_CHANGED"] as const)(
      "rechecks the revision and only advances a GUI queue on ordinary success (%s)", async scenario => {
        const { first, next } = await prepareQueue();
        let complete!: () => void;
        const result = { projectId: project.id, projectPath: project.projectPath, finalPly: project.finalPly, fileSize: 10,
          splatCount: 10, inputImages: 48, registeredImages: 48, registeredRatio: 1, points3d: 10, durationMs: 1,
          completedAt: project.completedAt, warning: null, logsDirectory: "E:/logs" };
        mocks.startInputsPipeline.mockImplementationOnce(() => new Promise((resolve, reject) => {
          complete = () => scenario === "normal" || scenario === "handover" ? resolve(result) : reject({ code: scenario });
        })).mockRejectedValueOnce({ code: "TASK_BUSY" });
        await act(async () => { const start = button(".control-pane .primary-action"); start.click(); start.click(); });
        await flush();
        expect(mocks.startInputsPipeline).toHaveBeenCalledOnce();
        expect(mocks.startInputsPipeline.mock.calls[0][8]).toBe(8);
        if (scenario === "handover") {
          await change({ agent: true, revision: 9 });
          await change({ agent: false, revision: 10 });
        }
        if (scenario === "normal" || scenario === "handover") {
          mocks.getProjectOverview.mockResolvedValue({ projectsRoot: "E:/Projects", projects: [{ ...project, workspaceTaskId: first.id }] });
        }
        await act(async () => complete());
        await flush();
        expect(mocks.startInputsPipeline.mock.calls.map(call => call[3])).toEqual(scenario === "normal" ? [first.id, next.id] : [first.id]);
        expect(button(".queue-toggle").getAttribute("aria-checked")).toBe("false");
        expect(useAppStore.getState().phase).not.toBe("failed");
        expect(container.querySelector(".failure-dialog")).toBeNull();
      });
  });

  describe("local record names", () => {
    const completed = "#completed-task-group-content .project-row";
    const row = () => container.querySelector<HTMLElement>(completed)!;
    const editor = () => container.querySelector<HTMLInputElement>(".record-name-editor input");
    const heading = () => container.querySelector(".control-pane h1")?.textContent;
    const title = () => row().querySelector(".project-title-line strong")?.textContent;
    const click = async (selector: string) => {
      await act(async () => container.querySelector<HTMLElement>(selector)!.click());
    };
    const key = async (target: EventTarget, key: string, options: KeyboardEventInit = {}) => {
      const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...options });
      await act(async () => { target.dispatchEvent(event); });
      return event.defaultPrevented;
    };
    const typeName = async (value: string) => {
      const input = editor()!;
      await act(async () => {
        input.value = value;
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
    };
    const rename = async (value: string, selector = completed) => {
      await click(selector + " .record-rename");
      await typeName(value);
      await key(editor()!, "Enter");
    };
    const storageKey = (id: string) => "ooo-splat-project-alias-v1:" + id;

    it("edits without selecting or starting a row, keeps IME Enter and Escape local and never saves on blur", async () => {
      const originalHeading = heading();
      await click(".record-rename");
      const input = editor()!;
      expect(input.getAttribute("aria-label")).toBe("记录名称");
      expect(document.activeElement).toBe(input);
      expect([input.selectionStart, input.selectionEnd]).toEqual([0, project.name.length]);
      expect(heading()).toBe(originalHeading);
      expect(input.closest('[role="button"], button')).toBeNull();
      await typeName("名字");
      await act(async () => { input.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true })); });
      await key(input, "Enter");
      await key(input, "Escape");
      await act(async () => { input.dispatchEvent(new CompositionEvent("compositionend", { bubbles: true })); });
      await key(input, "Enter", { isComposing: true });
      await key(input, "Enter", { keyCode: 229 });
      expect(editor()).toBe(input);
      await act(async () => input.blur());
      expect(editor()).toBeNull();
      expect(document.activeElement).not.toBe(row().querySelector(".project-select"));
      expect(localStorage.getItem(storageKey(project.id))).toBeNull();
      await click(".record-rename");
      expect(editor()?.value).toBe(project.name);
      await typeName("放弃");
      await key(editor()!, "Escape");
      expect(editor()).toBeNull();
      expect(title()).toBe(project.name);
      expect(heading()).toBe(originalHeading);
      expect(document.activeElement).toBe(row().querySelector(".project-select"));
      expect(mocks.prepareGaussianPreview).not.toHaveBeenCalled();
      expect(mocks.resumePipeline).not.toHaveBeenCalled();
      expect(mocks.startPipeline).not.toHaveBeenCalled();
    });

    it("discards drafts on leaving the editor without rewriting the alias or stealing focus", async () => {
      const other = { ...project, id: "other", name: "另一条记录", status: "failed" as const };
      await act(async () => useAppStore.getState().setProjects([project, other]));
      await click(completed);
      await rename("已保存");
      const id = storageKey(project.id);
      const write = vi.spyOn(Storage.prototype, "setItem");
      const remove = vi.spyOn(Storage.prototype, "removeItem");
      try {
        await click(completed + " .record-rename");
        await typeName("未保存");
        const save = row().querySelector<HTMLButtonElement>(".record-name-save")!;
        const cancel = row().querySelector<HTMLButtonElement>('[aria-label="取消"]')!;
        await act(async () => save.focus());
        await act(async () => cancel.focus());
        expect(editor()?.value).toBe("未保存");
        const outside = container.querySelector<HTMLButtonElement>(".language-action")!;
        await act(async () => outside.focus());
        expect(document.activeElement).toBe(outside);
        expect(editor()).toBeNull();
        expect(title()).toBe("已保存");
        expect(heading()).toBe("已保存");

        await click(completed + " .record-rename");
        expect(editor()?.value).toBe("已保存");
        await typeName(project.name);
        await click('.record-name-editor [aria-label="取消"]');
        expect(title()).toBe("已保存");
        await click(completed + " .record-rename");
        await typeName("切换时放弃");
        const next = container.querySelector<HTMLButtonElement>(".unfinished .project-select")!;
        await act(async () => next.focus());
        expect(editor()).toBeNull();
        expect(document.activeElement).toBe(next);
        await click(".unfinished .project-select");
        expect(title()).toBe("已保存");
        expect(localStorage.getItem(id)).toBe(JSON.stringify("已保存"));
        expect(write).not.toHaveBeenCalledWith(id, expect.anything());
        expect(remove).not.toHaveBeenCalledWith(id);
      } finally {
        write.mockRestore();
        remove.mockRestore();
      }
    });

    it("keeps the editor mounted until a mouse save even when the button does not take focus", async () => {
      await click(".record-rename");
      await typeName("点击保存");
      const save = row().querySelector<HTMLButtonElement>(".record-name-save")!;
      await act(async () => {
        // Simulate WebKit's default blur on a button press without a related focus target.
        const down = new MouseEvent("mousedown", { bubbles: true, cancelable: true });
        if (save.querySelector("svg")!.dispatchEvent(down)) editor()!.blur();
      });
      expect(document.activeElement).toBe(editor());
      expect(localStorage.getItem(storageKey(project.id))).toBeNull();
      await act(async () => save.click());
      expect(editor()).toBeNull();
      expect(title()).toBe("点击保存");
      expect(localStorage.getItem(storageKey(project.id))).toBe(JSON.stringify("点击保存"));
    });

    it("respects focus, modal and group boundaries for F2 on a focused or selected row", async () => {
      await click(completed);
      const select = row().querySelector<HTMLButtonElement>(".project-select")!;
      expect(select.getAttribute("aria-pressed")).toBe("true");
      expect(await key(select, "F2")).toBe(true);
      expect(editor()?.value).toBe(project.name);
      await key(editor()!, "Escape");
      const control = container.querySelector<HTMLButtonElement>(".language-action")!;
      await act(async () => control.focus());
      expect(await key(control, "F2")).toBe(false);
      await act(async () => control.blur());
      expect(await key(document.body, "F2", { ctrlKey: true })).toBe(false);
      const toggle = ".completed-task-group .group-toggle";
      await click(toggle);
      expect(await key(document.body, "F2")).toBe(false);
      await click(toggle);
      await click(".settings-action:not(.language-action)");
      expect(await key(document.body, "F2")).toBe(false);
      await click(".settings-heading button");
      expect(editor()).toBeNull();
      await act(async () => (document.activeElement as HTMLElement)?.blur());
      expect(await key(document.body, "F2")).toBe(true);
      expect(document.activeElement).toBe(editor());
      expect(await key(editor()!, "F2")).toBe(false);
      await typeName("本地别名");
      await click('.record-name-editor [aria-label="取消"]');
      expect(heading()).toBe(project.name);
    });

    it("counts Unicode characters after trimming and keeps failed input and the previous name until retry", async () => {
      await click(completed);
      await rename("  场景 A/1 ?*  ");
      expect(heading()).toBe("场景 A/1 ?*");
      expect(title()).toBe(heading());
      const previous = localStorage.getItem(storageKey(project.id));
      await click(".record-rename");
      await typeName("　   ");
      await click(".record-name-save");
      expect(row().querySelector('[role="alert"]')?.textContent).toBe("请输入名称");
      const limit = "🪐".repeat(64);
      await typeName(limit + "x");
      await key(editor()!, "Enter");
      expect(row().querySelector('[role="alert"]')?.textContent).toBe("名称不能超过 64 个字符");
      await typeName(" " + limit + " ");
      const write = vi.spyOn(Storage.prototype, "setItem").mockImplementationOnce(() => { throw new DOMException("QuotaExceededError"); });
      try { await click(".record-name-save"); } finally { write.mockRestore(); }
      expect(row().querySelector('[role="alert"]')?.textContent).toBe("保存失败，请重试");
      expect(editor()?.value).toBe(" " + limit + " ");
      expect(heading()).toBe("场景 A/1 ?*");
      expect(localStorage.getItem(storageKey(project.id))).toBe(previous);
      await click(".record-name-save");
      expect(title()).toBe(limit);
      expect(heading()).toBe(limit);
      expect(useAppStore.getState().projects[0].name).toBe("示例项目");
    });

    it("restores a long imported name only on confirm, and preserves edits on a failed removal", async () => {
      const original = "原始项目".repeat(20);
      await act(async () => useAppStore.getState().setProjects([{ ...project, name: original, taskKind: "import" }]));
      await rename("Imported");
      await click(".language-action");
      await click('[aria-label="Rename"]');
      expect(editor()?.getAttribute("aria-label")).toBe("Record name");
      expect([...row().querySelectorAll(".record-name-editor button")].map(button => button.getAttribute("aria-label")))
        .toEqual(["Save", "Cancel"]);
      await typeName(original);
      await key(editor()!, "Escape");
      expect(title()).toBe("Imported");
      await click(".record-rename");
      expect(editor()?.value).toBe("Imported");
      await typeName(original);
      const remove = vi.spyOn(Storage.prototype, "removeItem").mockImplementationOnce(() => { throw new Error("disabled"); });
      try { await key(editor()!, "Enter"); } finally { remove.mockRestore(); }
      expect(row().querySelector('[role="alert"]')?.textContent).toBe("Couldn’t save. Try again.");
      expect(editor()?.value).toBe(original);
      await click('.record-name-editor [aria-label="Save"]');
      expect(title()).toBe(original);
      expect(localStorage.getItem(storageKey(project.id))).toBeNull();
    });

    it("preserves matching aliases by project ID on refresh and restart and clears only a successful deletion", async () => {
      const second = { ...project, id: "second", name: "旧项目", status: "failed" as const };
      const overview = { projectsRoot: "E:\\Projects", projects: [project, second] };
      mocks.getProjectOverview.mockResolvedValue(overview);
      await click(".refresh-action");
      await rename("同名");
      await rename("同名", ".unfinished .project-row");
      await click(".refresh-action");
      await flush();
      await act(async () => root.unmount());
      root = createRoot(container);
      await act(async () => root.render(<LanguageProvider><App /></LanguageProvider>));
      await flush();
      expect(title()).toBe("同名");
      expect(container.querySelector(".unfinished strong")?.textContent).toBe("同名");
      const { confirmAndDeleteProject } = await import("../lib/backend");
      const confirm = vi.mocked(confirmAndDeleteProject);
      confirm.mockResolvedValueOnce(false).mockResolvedValueOnce(true);
      await click(completed + " .danger-link");
      expect(confirm).toHaveBeenLastCalledWith(project, undefined, "同名", undefined);
      expect(localStorage.getItem(storageKey(project.id))).not.toBeNull();
      mocks.getProjectOverview.mockResolvedValue({ ...overview, projects: [second] });
      await click(completed + " .danger-link");
      expect(localStorage.getItem(storageKey(project.id))).toBeNull();
      expect(localStorage.getItem(storageKey(second.id))).not.toBeNull();
      expect(container.querySelector(".unfinished strong")?.textContent).toBe("同名");
    });

    it("keeps the alias out of reshoot drafts, source data and preview requests", async () => {
      await rename("第一版");
      await click(".reshoot-link");
      await flush();
      expect(heading()).toBe("第一版 · 补拍");
      expect(savedDraft().sourceProjectName).toBe(project.name);
      await rename("第二版");
      expect(heading()).toBe("第二版 · 补拍");
      expect(container.querySelector(".draft-row.selected strong")?.textContent).toBe(heading());
      expect(localStorage.getItem(TASK_WORKSPACE_STORAGE_KEY)).not.toMatch(/第一版|第二版/);
      expect(mocks.inspectReshootSource).toHaveBeenCalledWith(project.id);
      await click(".preview-link");
      await flush();
      expect(mocks.prepareGaussianPreview).toHaveBeenCalledExactlyOnceWith(project.id);
      expect(container.querySelector(".preview-project-name")?.textContent).toBe("第二版");
      expect(useGaussianTransformStore.getState().descriptor?.modelPath).toBe(project.finalPly);
      expect(await key(document.body, "F2")).toBe(false);
    });

    it("keeps the project name in shared row and detail through restore, continuation and completion", async () => {
      await publishTask(sharedTask({ task_kind: "reshoot", status: "interrupted" }));
      await click(".unfinished .project-row");
      expect(heading()).toBe(project.name);
      await rename("补拍 #1", ".unfinished .project-row");
      expect(heading()).toBe("补拍 #1");
      await click(".record-rename");
      await typeName(project.name);
      await click(".record-name-save");
      expect(heading()).toBe(project.name);
      await rename("补拍 #2", ".unfinished .project-row");
      await publishTask(sharedTask({ task_kind: "reshoot", status: "starting", revision: 2 }));
      expect(container.querySelector(".record-rename")).toBeNull();
      expect(container.querySelector('.project-row[data-task-id="shared-1"] strong')?.textContent).toBe("补拍 #2");
      expect(heading()).toBe("补拍 #2");
      await publishTask(sharedTask({ task_kind: "reshoot", revision: 3 }));
      expect(title()).toBe("补拍 #2");
      expect(heading()).toBe("补拍 #2");
    });
  });

  it('opens the first new task immediately, qualifies hardware in parallel with history, and avoids the duplicate startup scan', async () => {
    const task = sharedTask({status:'interrupted', stage:'exporting',
      gpu_selection:{localDeviceId:'test-gpu',deviceKind:'discreteGpu',selectionConfidence:'uniqueModel'},
      generation_policy:{version:8,autoRetryEnabled:true,frameSamplingRatio:null,geometryAssistanceEnabled:true},
    });
    const interrupted = { ...project, workspaceTaskId: task.task_id, status: 'interrupted' as const, finalPly: null, completedAt: null };
    const standby = createGenerationDraft(1);
    const second = createGenerationDraft(2);
    await act(async () => root.unmount());
    saveTaskWorkspace([standby, second], {kind:'task', id:task.task_id}, 3);
    let resolveSnapshot!: (tasks: import('../types/tasks').SharedTask[]) => void;
    let resolveOverview!: (overview: import('../types/pipeline').ProjectOverview) => void;
    mocks.getSharedTasks.mockImplementation(() => new Promise(resolve => { resolveSnapshot = resolve; }));
    mocks.getProjectOverview.mockClear().mockImplementation(() => new Promise(resolve => { resolveOverview = resolve; }));
    mocks.getProjectTaskDetail.mockClear().mockResolvedValue({
      project: interrupted, inputType: task.input_type, sourcePath: task.input_path, projectsRoot: task.projects_root,
      stage: task.stage, progress: 95, gpuSelection: task.gpu_selection, generationPolicy: task.generation_policy, logs: [],
    });
    mocks.checkGeometryCapabilities.mockClear();
    root = createRoot(container);
    await act(async () => root.render(<LanguageProvider><App/></LanguageProvider>));
    await flush();
    expect(JSON.parse(localStorage.getItem('ooo-splat-task-workspace-v1')!).selected).toEqual({kind:'draft', id:standby.id});
    expect(container.querySelector('.control-pane h1')?.textContent).toBe('创建新任务');
    expect(container.querySelector('.geometry-assistance-switch')?.getAttribute('aria-checked')).toBe('false');
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
    expect(mocks.getProjectTaskDetail).not.toHaveBeenCalled();
    expect((container.querySelector('.primary-action') as HTMLButtonElement).disabled).toBe(true);
    await act(async () => {
      resolveSnapshot([task]);
      resolveOverview({projectsRoot:'E:/Projects',plannerEnabled:true,projects:[interrupted]});
    });
    await flush();
    expect(JSON.parse(localStorage.getItem('ooo-splat-task-workspace-v1')!).selected).toEqual({kind:'draft', id:standby.id});
    expect(mocks.getProjectOverview).toHaveBeenCalledTimes(1);
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
    await act(async () => container.querySelector<HTMLElement>(`.project-row[data-task-id="${task.task_id}"]`)!.click());
    await flush();
    const config = container.querySelector('.shared-task-detail > .project-configuration-detail')!;
    expect(config.querySelector('.geometry-assistance-switch')?.getAttribute('aria-checked')).toBe('true');
    expect(stepRows().at(-1)?.dataset.stage).toBe('exporting');
    expect(stepRows().at(-1)?.dataset.status).toBe('interrupted');
    const training = await openStep('trainingSplats', task.run_id!);
    expect(training.querySelector('.execution-status')?.textContent).toBe('已完成');
    expect(training.textContent).toContain('深度与法线辅助已开启');
    expect(config.querySelector('.generation-hardware-states')?.textContent).toContain('运行时确认');
    expect(config.querySelector('.generation-hardware-states')?.textContent).not.toContain('使用 Test GPU');
    expect(config.querySelector('.generation-gpu-selector.readonly')).not.toBeNull();
    expect(training.querySelector('.generation-gpu-trigger, .planner-switch, .quality-settings')).toBeNull();
    await act(async () => container.querySelector<HTMLButtonElement>(`.project-row[data-draft-id="${standby.id}"]`)!.click());
    await flush();
    expect(container.querySelector('.generation-hardware-states')?.textContent).toContain('运行时确认');
    expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
  });

  it.each([false, true])('selects the first visible new row only if the user has not already chosen a task (manual=%s)', async manual => {
    const first = createGenerationDraft(1), second = createGenerationDraft(2);
    const older = sharedTask({task_id:'older-new',run_id:null,status:'created',stage:null,project_id:null,project_path:null,created_at:'2026-10-01T00:00:00Z'});
    const newest = {...older,task_id:'first-new',created_at:'2026-11-01T00:00:00Z'};
    await act(async()=>root.unmount());
    saveTaskWorkspace([first,second],{kind:'project',id:project.id},3);
    let resolveSnapshot!: (tasks: import('../types/tasks').SharedTask[])=>void;
    mocks.getSharedTasks.mockImplementation(()=>new Promise(resolve=>{resolveSnapshot=resolve;}));
    root=createRoot(container);
    await act(async()=>root.render(<LanguageProvider><App/></LanguageProvider>));
    await flush();
    if(manual) await act(async()=>container.querySelector<HTMLElement>(`.project-row[data-draft-id="${second.id}"]`)!.click());
    await act(async()=>resolveSnapshot([older,newest]));
    await flush();
    expect(container.querySelector('#new-task-group-content .project-row:first-child')?.getAttribute('data-task-id')).toBe(newest.task_id);
    expect(JSON.parse(localStorage.getItem('ooo-splat-task-workspace-v1')!).selected).toEqual(manual?{kind:'draft',id:second.id}:{kind:'task',id:newest.task_id});
  });

  it('changes the unified material GPS hint from the actual run summary, not from unrelated log text', async () => {
    mocks.selectMaterialPaths.mockResolvedValueOnce(['E:/gps-photos']);
    mocks.detectMaterialGps.mockResolvedValue(true);
    mocks.probeAndPlan.mockResolvedValueOnce({ inputType: 'images', video: null,
      imageSequence: { imageCount: 40, width: 800, height: 600 }, plan: { estimatedFrames: 40 } });
    await act(async () => container.querySelector<HTMLButtonElement>('.material-input-menu button:nth-child(2)')!.click());
    await flush();
    expect(container.querySelector('.gps-source-hint')?.textContent).toBe('GPS');
    expect(container.querySelector('.gps-source-hint')?.getAttribute('title')).toContain('将使用有效位置信息辅助生成');
    mocks.startInputsPipeline.mockImplementationOnce(() => new Promise(() => {}));
    await act(async () => container.querySelector<HTMLButtonElement>('.primary-action')!.click());
    await flush();
    const sourceId = mocks.startInputsPipeline.mock.calls.at(-1)![0].items[0].id;
    const workspaceTaskId = mocks.startInputsPipeline.mock.calls.at(-1)![3];
    await publishTask(sharedTask({ task_id: 'different-task', run_id: 'other-run', project_id: null, project_path: null,
      input_path: 'E:/gps-photos', input_type: 'images', source: 'gui', status: 'running', stage: 'reconstructing',
      gps_assistance: { status: 'fallback', detectedSourceIds: [sourceId] } }));
    expect(container.querySelector('.gps-source-hint')?.getAttribute('title')).toContain('将使用有效位置信息辅助生成');
    expect(container.querySelector('.gps-source-hint')?.getAttribute('title')).not.toContain('GPS 辅助未启用');
    await publishTask(sharedTask({ task_id: workspaceTaskId, run_id: 'gps-run', project_id: null, project_path: null,
      input_path: 'E:/gps-photos', input_type: 'images', source: 'gui', status: 'running', stage: 'reconstructing',
      gps_assistance: { status: 'fallback', detectedSourceIds: [sourceId] } }));
    expect(container.querySelector('.gps-source-hint')?.textContent).toBe('GPS');
    expect(container.querySelector('.gps-source-hint')?.getAttribute('title')).toContain('GPS 辅助未启用');
    await act(async () => useAppStore.getState().receiveEvent({ sequence: 999, kind: 'log', engine: 'system',
      taskId: 'unrelated', runId: 'old-run', message: '[GPS] detected' } as import('../types/pipeline').PipelineEvent));
    expect(container.querySelector('.gps-source-hint')?.getAttribute('title')).toContain('GPS 辅助未启用');
  });

  it('keeps a selected project on the original task when its creation checkpoint reaches the catalog first', async () => {
    const stopped = sharedTask({ status: 'cancelled', stage: 'cancelled', source: 'gui',
      project_id: null, project_path: null, reserved_project_id: project.id });
    const discovered = { ...project, status: 'interrupted' as const, workspaceTaskId: stopped.task_id,
      finalPly: null, completedAt: null };
    mocks.getProjectOverview.mockResolvedValue({ projectsRoot: "E:/Projects", projects: [discovered] });
    await act(async () => useAppStore.getState().setProjects([discovered]));
    await act(async () => container.querySelector<HTMLElement>('.unfinished .project-row')!.click());
    await flush();
    await publishTask(stopped);
    expect(container.querySelectorAll('.unfinished .project-row')).toHaveLength(1);
    expect(container.querySelector('.unfinished .selected')?.getAttribute('data-task-id')).toBe(stopped.task_id);
    const action = container.querySelector<HTMLButtonElement>('.shared-task-detail .primary-action')!;
    expect(action.textContent).toBe('继续生成');
    expect(action.disabled).toBe(false);
    expect(container.querySelector('.unfinished .record-rename')).toBeNull();
    await publishTask({ ...stopped, revision: 2, project_id: project.id, project_path: project.projectPath,
      reserved_project_id: undefined });
    expect(container.querySelectorAll('.unfinished .project-row')).toHaveLength(1);
    expect(container.querySelector('.unfinished .selected')?.getAttribute('data-task-id')).toBe(stopped.task_id);
  });

  it.each(['other-owner', 'other-project', 'completed'] as const)('does not hide a separate catalog row for a reservation: %s', async reason => {
    const task = sharedTask({ status: 'cancelled', stage: 'cancelled', project_id: null, project_path: null,
      reserved_project_id: reason === 'other-project' ? 'different' : project.id });
    const discovered = { ...project, workspaceTaskId: reason === 'other-owner' ? 'other' : task.task_id,
      ...(reason === 'completed' ? {} : { status: 'interrupted' as const, finalPly: null, completedAt: null }) };
    mocks.getProjectOverview.mockResolvedValue({ projectsRoot: "E:/Projects", projects: [discovered] });
    await act(async () => useAppStore.getState().setProjects([discovered]));
    await publishTask(task);
    expect(container.querySelector('.project-row[data-task-id="shared-1"]')).not.toBeNull();
    expect(container.querySelector(`.project-row[data-project-id="${project.id}"]`)).not.toBeNull();
  });

  it.each(['failed', 'cancelled', 'interrupted'] as const)('continues a %s shared project with its displayed run identity and no new questions', async status => {
    await publishTask(sharedTask({ status, run_id: 'stopped-run', stage: 'trainingSplats', result: null }));
    const row = container.querySelector<HTMLElement>('[data-task-id="shared-1"]')!;
    const button = row.querySelector<HTMLButtonElement>('.resume-link')!;
    expect(button.textContent).toBe('继续生成');
    expect(row.querySelector('.status-copy')?.textContent).toBe(
      { failed: '失败', cancelled: '已取消', interrupted: '已中断' }[status],
    );
    await act(async () => button.click());
    await flush();
    expect(mocks.resumePipeline).toHaveBeenCalledWith(project.id, 'stopped-run', expect.any(Object));
    expect(mocks.startPipeline).not.toHaveBeenCalled();
    expect(mocks.startReshootPipeline).not.toHaveBeenCalled();
    expect(container.querySelector('.preflight-dialog')).toBeNull();
  });

  it.each(['TASK_BUSY', 'STALE_RUN_ID'])('does not fail a newer active run when an old card continuation returns %s', async code => {
    await act(async () => container.querySelector<HTMLButtonElement>('.queue-toggle')!.click());
    await flush();
    expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('true');
    await publishTask(sharedTask({ status: 'failed', run_id: 'old-run', stage: 'trainingSplats' }));
    let rejectAdmission!: (reason: unknown) => void;
    mocks.resumePipeline.mockImplementationOnce(() => new Promise((_resolve, reject) => { rejectAdmission = reject; }));
    await act(async () => container.querySelector<HTMLButtonElement>('[data-task-id="shared-1"] .resume-link')!.click());
    await flush();
    expect(mocks.resumePipeline).toHaveBeenCalledWith(project.id, 'old-run', expect.any(Object));
    await publishTask(sharedTask({ status: 'running', run_id: 'new-run', stage: 'trainingSplats', revision: 2 }));
    await act(async () => rejectAdmission({ code, message: 'The task execution has changed' }));
    await flush();
    expect(useAppStore.getState().phase).toBe('running');
    expect(useAppStore.getState().liveTask?.run_id).toBe('new-run');
    expect(container.querySelector('.failure-guidance-dialog')).toBeNull();
    expect(container.querySelector('[data-task-id="shared-1"] .status-copy')?.textContent).toBe('运行中');
    expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('false');
    expect(mocks.resumePipeline).toHaveBeenCalledOnce();
    expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
    expect(mocks.startPipeline).not.toHaveBeenCalled();
  });

  it.each(['TASK_BUSY', 'STALE_RUN_ID'])('retires only an optimistic start after %s and a successful no-active snapshot', async code => {
    await publishTask(sharedTask({ status: 'failed', run_id: 'old-run', stage: 'trainingSplats' }));
    mocks.resumePipeline.mockRejectedValueOnce({ code, message: 'The task execution has changed' });
    await act(async () => container.querySelector<HTMLButtonElement>('[data-task-id="shared-1"] .resume-link')!.click());
    await flush();
    expect(useAppStore.getState()).toMatchObject({ phase: 'idle', liveTask: null, result: null });
    expect(container.querySelector('.failure-guidance-dialog')).toBeNull();
    expect(container.querySelector('.preflight-dialog')).toBeNull();
    expect(mocks.resumePipeline).toHaveBeenCalledOnce();
    expect(mocks.startInputsPipeline).not.toHaveBeenCalled();
  });

  it('keeps a new active event that arrives during the stale-continuation refresh', async () => {
    await publishTask(sharedTask({ status: 'failed', run_id: 'old-run', stage: 'trainingSplats' }));
    let rejectAdmission!: (reason: unknown) => void;
    mocks.resumePipeline.mockImplementationOnce(() => new Promise((_resolve, reject) => { rejectAdmission = reject; }));
    await act(async () => container.querySelector<HTMLButtonElement>('[data-task-id="shared-1"] .resume-link')!.click());
    await flush();
    let finishRefresh!: (tasks: unknown[]) => void;
    mocks.getSharedTasks.mockImplementationOnce(() => new Promise(resolve => { finishRefresh = resolve; }));
    await act(async () => rejectAdmission({ code: 'STALE_RUN_ID', message: 'The task execution has changed' }));
    await flush();
    expect(finishRefresh).toBeTypeOf('function');
    await publishTask(sharedTask({ status: 'running', run_id: 'new-run', revision: 3, stage: 'trainingSplats' }));
    await act(async () => finishRefresh([sharedTask({ status: 'failed', run_id: 'old-run', stage: 'trainingSplats' })]));
    await flush();
    expect(useAppStore.getState().phase).toBe('running');
    expect(useAppStore.getState().liveTask?.run_id).toBe('new-run');
    expect(container.querySelector('.failure-guidance-dialog')).toBeNull();
    expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('false');
  });

  it('does not infer success, failure or an idle state when refreshing a stale continuation fails', async () => {
    await publishTask(sharedTask({ status: 'failed', run_id: 'old-run', stage: 'trainingSplats' }));
    mocks.getSharedTasks.mockRejectedValueOnce(new Error('task registry temporarily unavailable'));
    mocks.resumePipeline.mockRejectedValueOnce({ code: 'STALE_RUN_ID', message: 'The task execution has changed' });
    await act(async () => container.querySelector<HTMLButtonElement>('[data-task-id="shared-1"] .resume-link')!.click());
    await flush();
    expect(useAppStore.getState()).toMatchObject({ phase: 'running', liveTask: null, result: null });
    expect(container.querySelector('.failure-guidance-dialog')).toBeNull();
    expect(mocks.resumePipeline).toHaveBeenCalledOnce();
    expect(container.querySelector('.queue-toggle')?.getAttribute('aria-checked')).toBe('false');
  });

  it("merges a shared task and its old project into one original project row with direct actions", async () => {
    await publishTask(sharedTask({ agent_created: true }));
    const rows = container.querySelectorAll(".project-row:not(.draft-row)");
    expect(rows).toHaveLength(1);
    const row = rows[0];
    expect(row.querySelector(".project-stats")?.textContent).toContain("PLY");
    expect(row.querySelector(".project-path")?.getAttribute("title")).toBe(project.projectPath);
    expect(row.querySelector(".project-path")?.textContent).toBe(project.projectPath);
    expect(row.querySelector(".task-origin")?.textContent).toBe("Agent");
    expect(row.textContent).not.toMatch(/CLI|MCP|由 AI Agent 创建/);
    expect(row.querySelector(".preview-link")).not.toBeNull();
    expect(row.querySelector(".reshoot-link")).not.toBeNull();
    expect(container.textContent).not.toContain("项目操作");
    expect(container.querySelector(".shared-task-detail")).toBeNull();
    await act(async () => row.querySelector<HTMLButtonElement>(".preview-link")!.click());
    expect(mocks.prepareGaussianPreview).toHaveBeenCalledWith(project.id);
  });

  it("updates completion and project metadata without switching the selected task or starting GUI drafts", async () => {
    await publishTask(sharedTask({ status: "running", stage: "trainingSplats", estimated_progress: 65 }));
    const row = container.querySelector<HTMLElement>('[data-task-id="shared-1"]')!;
    await act(async () => row.click());
    expect(container.querySelector(".shared-task-detail .stage-timeline .active")).not.toBeNull();
    expect(container.querySelector(".pane-header .run-state.active")).not.toBeNull();
    const reads = mocks.getProjectOverview.mock.calls.length;
    await publishTask(sharedTask({ revision: 2 }));
    expect(mocks.getProjectOverview.mock.calls.length).toBeGreaterThan(reads);
    expect(container.querySelector(".shared-task-detail .project-detail-stats")).not.toBeNull();
    expect(container.querySelectorAll(".shared-task-detail .stage-timeline .done")).toHaveLength(7);
    expect(container.querySelector(".shared-task-detail .cancel-action")).toBeNull();
    expect(container.querySelector('#completed-task-group-content [data-task-id="shared-1"].selected')).not.toBeNull();
    expect(mocks.startPipeline).not.toHaveBeenCalled();
  });

  it("keeps the interrupted training step over a stale running project and completed detail after reopening", async () => {
    const stale = { ...project, status: "running" as const, finalPly: null, completedAt: null };
    mocks.getProjectOverview.mockResolvedValue({ projectsRoot: "E:\\Projects", projects: [stale] });
    await act(async () => useAppStore.getState().setProjects([stale]));
    // This older registry has no journal or step history. Only the task knows
    // where it stopped, and the checkpoint still describes a previous result.
    mocks.getProjectTaskDetail.mockResolvedValueOnce({
      project, inputType: "video", sourcePath: "E:/input.mp4", projectsRoot: "E:/Projects",
      plannerEnabled: true, stage: "completed", progress: 100, logs: [],
    });
    await publishTask(sharedTask({ status: "interrupted", stage: "trainingSplats", estimated_progress: 65 }));
    await act(async () => container.querySelector<HTMLElement>('.unfinished .project-row[data-task-id="shared-1"]')!.click());
    await flush();
    expect(mocks.getProjectTaskDetail).toHaveBeenCalledWith(project.id);
    expect(container.querySelector(".pane-header .run-state")?.textContent).toBe("已中断");
    expect(container.querySelector('.unfinished [data-task-id="shared-1"] .status-copy')?.textContent).toBe("已中断");
    const steps = stepRows();
    expect(steps.map(step => step.dataset.stage)).toEqual([
      "probingVideo", "extractingFrames", "extractingFeatures", "matching", "reconstructing", "trainingSplats",
    ]);
    expect(steps.map(step => step.dataset.status)).toEqual([
      "completed", "completed", "completed", "completed", "completed", "interrupted",
    ]);
    expect(container.querySelector(".current-phase b")?.textContent).toBe("Splat 训练");
    expect(container.querySelector(`${timeline} > li.pending[data-stage="exporting"] > button:disabled`)).not.toBeNull();
    const training = await openStep("trainingSplats", "run-1");
    expect(training.querySelector(".execution-status")?.textContent).toBe("已中断");
    expect(container.querySelector(".shared-task-detail .cancel-action")).toBeNull();
  });

  it('keeps the original new-task layout and disabled grip after submission without enabling sorting or deletion', async () => {
    await publishTask(sharedTask({ status: 'running', stage: 'trainingSplats', estimated_progress: 65 }));
    const row = container.querySelector<HTMLElement>('[data-task-id="shared-1"]')!;
    expect(row.classList.contains('draft-row')).toBe(true);
    expect(row.classList.contains('drag-disabled')).toBe(true);
    expect(row.querySelector('.draft-drag-indicator svg')).not.toBeNull();
    expect(row.querySelector('.project-title-line strong')?.textContent).toBe('orbit.mov');
    expect(row.querySelector('.project-path')?.getAttribute('title')).toBe('E:\\Media\\orbit.mov');
    expect(row.querySelector('.project-path')?.textContent).toBe('E:\\Media\\orbit.mov');
    expect(row.querySelector('.project-activity')?.textContent).toContain('Splat 训练');
    expect(row.querySelector('.task-origin')).toBeNull();
    expect(row.querySelector('.row-percent')?.textContent).toBe('65.0%');
    expect(row.querySelector('.project-stats')).toBeNull();
    expect(row.querySelector<HTMLButtonElement>('.danger-link')?.disabled).toBe(true);
    expect(row.hasAttribute('data-draft-id')).toBe(false);
    await act(async () => { row.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', altKey: true, bubbles: true })); });
    expect(container.querySelector('.project-row[data-task-id="shared-1"]')).toBe(row);
    await act(async () => row.click());
    expect(container.querySelector('.shared-task-detail .locked-setting')).toBeNull();
    expect(container.querySelector('.shared-task-detail .planner-switch:disabled')).not.toBeNull();
    const training = await openStep('trainingSplats', 'run-1');
    expect(training.querySelector('.step-actor')).toBeNull();
    expect(container.querySelector('.shared-task-detail .by-agent')).toBeNull();
    expect(training.textContent).toContain('平衡');
    expect(training.querySelector('.quality-settings, .planner-switch, .generation-gpu-trigger')).toBeNull();
  });

  it('reorders GUI drafts while ignoring a submitted new-task row in pointer hit testing', async () => {
    await act(async () => container.querySelector<HTMLButtonElement>('.group-add-action')!.click());
    await publishTask(sharedTask({ status: 'created', run_id: null, project_id: null, project_path: null, stage: null }));
    const submitted = container.querySelector<HTMLElement>('[data-task-id="shared-1"]')!;
    const drafts = [...container.querySelectorAll<HTMLElement>('.new-task-group [data-draft-id]')];
    expect(drafts).toHaveLength(2);
    const ids = drafts.map(row => row.dataset.draftId);
    submitted.getBoundingClientRect = () => ({ top: 0, height: 100 } as DOMRect);
    drafts.forEach((row, index) => { row.getBoundingClientRect = () => ({ top: 200 + index * 100, height: 100 } as DOMRect); });
    const held = drafts[0]; let captured = false;
    held.setPointerCapture = () => { captured = true; }; held.hasPointerCapture = () => captured; held.releasePointerCapture = () => { captured = false; };
    const pointer = (type: string, y: number) => {
      const event = new MouseEvent(type, { bubbles: true, button: 0, clientX: 100, clientY: y });
      Object.defineProperty(event, 'pointerId', { value: 9 }); return event;
    };
    await act(async () => {
      held.dispatchEvent(pointer('pointerdown', 220));
      held.dispatchEvent(pointer('pointermove', 450));
      held.dispatchEvent(pointer('pointerup', 450));
    });
    expect([...container.querySelectorAll<HTMLElement>('.new-task-group [data-draft-id]')].map(row => row.dataset.draftId)).toEqual([ids[1], ids[0]]);
    expect(submitted.classList.contains('drag-disabled')).toBe(true);
    expect(mocks.startPipeline).not.toHaveBeenCalled();
  });

  it('retains the source-project name and reshoot label after a GUI reshoot is submitted', async () => {
    await publishTask(sharedTask({ status: 'running', stage: 'trainingSplats', source: 'gui', task_kind: 'reshoot', source_project_id: project.id, project_id: null, project_path: null }));
    expect(container.querySelector('[data-task-id="shared-1"] .project-title-line strong')?.textContent).toBe(`${project.name} · 补拍`);
    expect(container.querySelector('[data-task-id="shared-1"] .draft-drag-indicator')).not.toBeNull();
  });

});
