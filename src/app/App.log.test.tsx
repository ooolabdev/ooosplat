// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { LanguageProvider } from "../i18n";
import { useAppStore } from "../stores/appStore";
import type { PipelineEvent } from "../types/pipeline";

const mocks = vi.hoisted(() => ({
  initializeTelemetry: vi.fn(),
  getProjectOverview: vi.fn(),
  getSharedTasks: vi.fn(async () => []),
  onTaskUpdate: vi.fn(async () => () => undefined),
  getAppRuntimeStatus: vi.fn(),
}));

vi.mock("../lib/backend", () => ({
  getGpuSettings: vi.fn().mockResolvedValue({ settings: { defaultGpu: null, askOnMultipleGpus: true }, inventory: { devices: [], recommendedDeviceId: null } }),
  checkGeometryModel: vi.fn().mockResolvedValue({ state: "notConfigured", path: null, detail: "" }),
  checkGeometryCapabilities: vi.fn().mockResolvedValue({
    full: { state: "unavailable", reason: "resources" },
    normalsOnly: { state: "unavailable", reason: "resources" },
  }),
  cancelGeometryCapability: vi.fn().mockResolvedValue(undefined),
  cancelPipeline: vi.fn(),
  checkEngines: vi.fn().mockResolvedValue([]),
  checkColmapAcceleration: vi.fn().mockResolvedValue(null),
  confirmAndDeleteProject: vi.fn().mockResolvedValue(false),
  confirmLargeImageSequence: vi.fn().mockResolvedValue(true),
  confirmSmallImageSequence: vi.fn().mockResolvedValue(true),
  estimateProjectRuntime: vi.fn(),
  exportPly: vi.fn(),
  getSharedTasks: mocks.getSharedTasks,
  readSharedTaskLogs: vi.fn().mockResolvedValue({
    entries: [], next_cursor: null, has_more: false, cursor_reset: false, reset_reason: null,
  }),
  onTaskUpdate: mocks.onTaskUpdate,
  getAppRuntimeStatus: mocks.getAppRuntimeStatus,
  getProjectOverview: mocks.getProjectOverview,
  initializeTelemetry: mocks.initializeTelemetry,
  classifyDroppedInput: vi.fn(),
  onInputDragDrop: vi.fn().mockResolvedValue(() => undefined),
  onPipelineEvent: vi.fn().mockResolvedValue(() => undefined),
  prepareGaussianPreview: vi.fn(),
  probeAndPlan: vi.fn(),
  releaseGaussianPreview: vi.fn(),
  resumePipeline: vi.fn(),
  revealProject: vi.fn(),
  revealProjectLogs: vi.fn(),
  revealFile: vi.fn(),
  selectImageSequence: vi.fn().mockResolvedValue(null),
  selectProjectsRoot: vi.fn(),
  selectVideo: vi.fn().mockResolvedValue(null),
  setProjectsRoot: vi.fn(),
  setTelemetryConsent: vi.fn(),
  startPipeline: vi.fn(),
}));

vi.mock("../components/GaussianViewer", () => ({
  GaussianViewer: () => <section className="preview-workspace" />,
}));

import { App } from "./App";

const event = (sequence: number): PipelineEvent => ({
  sequence,
  timestamp: "2026-08-22T14:00:00Z",
  kind: "progress",
  level: "info",
  stage: "trainingSplats",
  engine: "brush",
  progress: 50,
  stageProgress: 50,
  indeterminate: false,
  message: `step ${sequence}`,
  current: sequence,
  total: 30_000,
  unit: "步",
  elapsedMs: sequence * 10,
  acceleration: null,
});

const flush = async () => {
  await act(async () => {
    await Promise.resolve();
    await new Promise((resolve) => window.setTimeout(resolve, 0));
  });
};

const pushEvents = async (from: number, to: number) => {
  await act(async () => {
    for (let sequence = from; sequence <= to; sequence += 1) {
      useAppStore.getState().receiveEvent(event(sequence));
    }
  });
  await flush();
};

describe("App live log", () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(async () => {
    (globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
    window.localStorage.setItem("ooo-splat-language", "zh-CN");
    useAppStore.setState({
      inputPath: null, inputType: "video", projectsRoot: "E:\\Projects", plannerEnabled: true, projects: [], quality: "balanced", colmapAcceleration: null, taskColmapAcceleration: null,
      video: null, imageSequence: null, plan: null, estimate: null, engines: [], phase: "running", progress: 0, progressMessage: "",
      latestEvent: null, latestRuntime: null, lastEventSequence: 0, events: [], liveTask: null, result: null, error: null, errorAt: null,
    });
    mocks.getSharedTasks.mockReset().mockResolvedValue([]);
    mocks.onTaskUpdate.mockClear();
    mocks.getProjectOverview.mockReset().mockResolvedValue({ projectsRoot: "E:\\Projects", projects: [] });
    mocks.getAppRuntimeStatus.mockReset().mockResolvedValue({ pipelineRunning: true, pipelineRunElapsedMs: 5_000, pipelineElapsedOffsetMs: 10_000, previewProjectId: null, taskAcceleration: null });
    mocks.initializeTelemetry.mockReset().mockResolvedValue({
      analyticsEnabled: true, consentDecided: true, deliveryStatus: "configured",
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

  const mockLogViewport = () => {
    const log = container.querySelector<HTMLElement>(".live-log")!;
    let scrollTop = 0;
    let scrollHeight = 1_000;
    Object.defineProperties(log, {
      clientHeight: { configurable: true, get: () => 220 },
      scrollHeight: { configurable: true, get: () => scrollHeight },
      scrollTop: {
        configurable: true,
        get: () => scrollTop,
        set: (value: number) => { scrollTop = value; },
      },
    });
    return {
      log,
      getScrollTop: () => scrollTop,
      setScrollTop: (value: number) => { scrollTop = value; },
      setScrollHeight: (value: number) => { scrollHeight = value; },
    };
  };

  it("shows only the current stage and total elapsed metrics", () => {
    const labels = Array.from(container.querySelectorAll(".process-metrics > span > small:first-child"), (node) => node.textContent);
    expect(labels).toEqual(["当前阶段", "总耗时"]);
  });

  it("continues total elapsed time after reconnecting to an active run", async () => {
    const elapsed = () => container.querySelectorAll(".process-metrics b")[1]?.textContent;
    const before = elapsed();
    await act(async () => new Promise((resolve) => window.setTimeout(resolve, 1_100)));
    expect(elapsed()).not.toBe(before);
  });

  it("shows the current stage percentage separately from overall progress", async () => {
    await act(async () => useAppStore.getState().receiveEvent({
      ...event(1),
      stage: "reconstructing",
      progress: 63.8,
      stageProgress: 47.8,
      indeterminate: false,
      current: null,
      total: null,
    }));
    expect(container.querySelector(".live-heading .mono")?.textContent).toBe("63.8%");
    expect(container.querySelector(".current-phase b")?.textContent).toBe("相机重建");
    expect(container.querySelector(".execution-row.active .stage-percentage")?.textContent).toBe("47.8%");
    expect(container.querySelector(".stage-timeline li.active .execution-title")?.textContent).toBe("相机重建");
    expect(container.querySelector(".current-phase .stage-percentage")).toBeNull();
  });

  it("does not substitute overall progress when the current stage percentage is unavailable", async () => {
    await act(async () => useAppStore.getState().receiveEvent({
      ...event(1),
      kind: 'stage',
      stage: "reconstructing",
      progress: 47.3,
      stageProgress: null,
      indeterminate: true,
      current: null,
      total: null,
    }));
    expect(container.querySelector(".execution-row.active .stage-percentage")).toBeNull();
  });

  it("shows the live training estimate below the process message without enabling the runtime panel", async () => {
    await act(async () => {
      useAppStore.getState().receiveEvent(event(1));
      useAppStore.getState().receiveEvent({
        ...event(2),
        kind: "runtime",
        runtime: {
          processId: 42,
          phase: "training",
          updatedAt: new Date().toISOString(),
          lastOutputAgeMs: 0,
          training: { iteration: 500, total: 8_000, startIter: 0, lod: 0, stepsPerSecond: 10, remainingSeconds: 90, splatCount: null, psnr: null, ssim: null },
          device: null,
          backend: null,
          config: {},
          resources: null,
        },
      });
    });
    expect(container.querySelector(".training-remaining")?.textContent).toContain("预计训练剩余时长");
    expect(container.querySelector(".training-remaining strong")).toBeNull();
    expect(container.querySelector(".training-remaining small")).toBeNull();
    expect(container.querySelector(".training-remaining")?.textContent).not.toContain("不含后续导出耗时");
    expect(container.querySelector(".runtime-panel")).toBeNull();
  });

  it("integrates automatic optimization into the quality card with matching typography copy", () => {
    const settings = container.querySelector(".quality-settings")!;
    const qualityList = settings.querySelector(".quality-list");
    const plannerSwitch = settings.querySelector<HTMLButtonElement>(".planner-switch");

    expect(qualityList).not.toBeNull();
    expect(plannerSwitch?.getAttribute("aria-checked")).toBe("true");
    expect(plannerSwitch?.disabled).toBe(true);
    expect(plannerSwitch?.textContent).toContain("自动重试");
    expect(plannerSwitch?.textContent).toContain("允许自动依据当前设备性能，降低画质或改用更耗时的方案。");
    expect(plannerSwitch?.textContent).not.toContain("若任务失败");
  });

  it("keeps the outer task pane fixed while following fewer than 500 log lines", async () => {
    const viewport = mockLogViewport();
    const controlPane = container.querySelector<HTMLElement>(".control-pane")!;
    controlPane.scrollTop = 137;

    await pushEvents(1, 20);

    expect(viewport.getScrollTop()).toBe(1_000);
    expect(controlPane.scrollTop).toBe(137);
  });

  it("keeps following new log lines after the 500-event cap is reached", async () => {
    const viewport = mockLogViewport();
    await pushEvents(1, 500);
    expect(useAppStore.getState().events).toHaveLength(500);
    expect(viewport.getScrollTop()).toBe(1_000);

    // The store now drops one event for every event it appends, so the log length is
    // pinned at 500 while a fine-detail run keeps emitting thousands more lines.
    viewport.setScrollHeight(1_400);
    await pushEvents(501, 520);

    expect(useAppStore.getState().events).toHaveLength(500);
    expect(useAppStore.getState().events.at(-1)?.message).toBe("step 520");
    expect(viewport.getScrollTop()).toBe(1_400);
  });

  it("pauses auto-follow while the user reads older logs and resumes at the bottom", async () => {
    const viewport = mockLogViewport();
    await pushEvents(1, 10);

    viewport.setScrollTop(120);
    await act(async () => { viewport.log.dispatchEvent(new Event("scroll", { bubbles: true })); });
    viewport.setScrollHeight(1_200);
    await pushEvents(11, 11);
    expect(viewport.getScrollTop()).toBe(120);

    viewport.setScrollTop(980);
    await act(async () => { viewport.log.dispatchEvent(new Event("scroll", { bubbles: true })); });
    viewport.setScrollHeight(1_500);
    await pushEvents(12, 12);
    expect(viewport.getScrollTop()).toBe(1_500);
  });

  it("shows plain-language processing captions without calling Mapper submodel counts completed work", async () => {
    const cases = [
      ["extractingFeatures", "正在分析画面（8/20）"],
      ["matching", "正在匹配图像：当前批次 9/20（非阶段完成进度）"],
      ["reconstructing", "正在还原拍摄场景。此步骤可能耗时较长，请耐心等待"],
      ["trainingSplats", "正在生成高斯泼溅（11/20）。此步骤可能耗时较长，请耐心等待"],
    ] as const;

    for (const [index, [stage, expected]] of cases.entries()) {
      await act(async () => {
        useAppStore.getState().receiveEvent({
          ...event(index + 1),
          stage,
          message: `technical detail for ${stage}`,
          unit: stage === "matching" ? "matchingBatches" : "steps",
          current: index + 8,
          total: 20,
        });
      });
      await flush();
      expect(container.querySelector(".current-message")?.textContent).toBe(expected);
    }
  });

  it('keeps all 90 ordinary photo groups on one global image count without labelling each group as a retry', async () => {
    let sequence = 0;
    for (let current = 0; current < 90; current++) {
      const operation = { id: current + 1, attempt: 1, sourceId: 'ordinary-images' };
      await act(async () => useAppStore.getState().receiveEvent({
        ...event(++sequence), kind: 'stage', stage: 'extractingFeatures', engine: 'colmap', operation,
        current, total: 90, unit: 'images', stageProgress: current / 90 * 100,
      }));
      expect(container.querySelector('.current-message')?.textContent).toBe(`正在分析画面（${current}/90）`);
      await act(async () => useAppStore.getState().receiveEvent({
        ...event(++sequence), stage: 'extractingFeatures', engine: 'colmap', operation,
        current: current + 1, total: 90, unit: 'images', stageProgress: (current + 1) / 90 * 100,
      }));
      expect(container.querySelector('.current-message')?.textContent).toBe(`正在分析画面（${current + 1}/90）`);
      expect(container.textContent).not.toContain('本阶段第');
    }
  });

  it.each([
    ['ordinary video', ['video'], [90]],
    ['ERP video', ['erp-video'], [122]],
    ['ERP image set', ['erp-images'], [40]],
    ['multiple videos', ['video-a', 'video-b'], [30, 60]],
    ['video and photos', ['video', 'images'], [30, 60]],
    ['reshoot new sources', ['new-video', 'new-images'], [30, 60]],
  ] as const)('accepts source-scoped global feature counters for %s', async (_label, sources, counts) => {
    const total = counts.reduce((sum, value) => sum + value, 0);
    let completed = 0, sequence = 0;
    for (const [index, sourceId] of sources.entries()) {
      const operation = { id: index + 1, attempt: 1, sourceId };
      await act(async () => useAppStore.getState().receiveEvent({
        ...event(++sequence), kind: 'stage', stage: 'extractingFeatures', engine: 'colmap', operation,
        current: completed, total, unit: 'images', stageProgress: completed / total * 100,
      }));
      expect(container.querySelector('.current-message')?.textContent).toBe(`正在分析画面（${completed}/${total}）`);
      completed += counts[index];
      await act(async () => useAppStore.getState().receiveEvent({
        ...event(++sequence), stage: 'extractingFeatures', engine: 'colmap', operation,
        current: completed, total, unit: 'images', stageProgress: completed / total * 100,
      }));
      expect(container.querySelector('.current-message')?.textContent).toBe(`正在分析画面（${completed}/${total}）`);
      expect(container.textContent).not.toContain('本阶段第');
    }
  });

  it('ignores late counters from a previous feature source and starts Bridge with an independent total', async () => {
    const first = { id: 1, attempt: 1, sourceId: 'video-a' };
    const second = { id: 2, attempt: 1, sourceId: 'video-b' };
    const send = async (sequence: number, operation: typeof first, current: number, total: number, kind: PipelineEvent['kind'] = 'progress') => act(async () => useAppStore.getState().receiveEvent({
      ...event(sequence), kind, stage: 'extractingFeatures', engine: 'colmap', operation,
      current, total, unit: 'images', stageProgress: current / total * 100,
    }));
    await send(1, first, 0, 90, 'stage');
    await send(2, first, 30, 90);
    await send(3, second, 30, 90, 'stage');
    await send(4, second, 31, 90);
    await send(5, first, 1, 90);
    expect(container.querySelector('.current-message')?.textContent).toBe('正在分析画面（31/90）');
    await send(6, second, 90, 90);
    await act(async () => useAppStore.getState().receiveEvent({ ...event(7), kind: 'stage', stage: 'reconstructing', operation: { id: 3, attempt: 1 }, current: null, total: null }));
    const bridge = { id: 4, attempt: 1, sourceId: 'video-b:bridge' };
    await send(8, bridge, 0, 18, 'stage');
    expect(container.querySelector('.current-message')?.textContent).toBe('正在分析画面（0/18）');
    await send(9, bridge, 1, 18);
    expect(container.querySelector('.current-message')?.textContent).toBe('正在分析画面（1/18）');
    expect(container.textContent).not.toContain('本阶段第');
    await send(10, { ...bridge, id: 5, attempt: 2 }, 0, 18, 'stage');
    const timeline = container.querySelector('ol.stage-timeline.project-executions')!;
    const steps = [...timeline.querySelectorAll<HTMLLIElement>(':scope > li.execution-row')];
    expect(steps.map(row => [row.dataset.stage, row.dataset.status])).toEqual([
      ['extractingFeatures', 'completed'], ['reconstructing', 'completed'],
      ['extractingFeatures', 'completed'], ['extractingFeatures', 'running'],
    ]);
    expect(timeline.textContent).not.toMatch(/第\s*\d+\s*次执行|续跑|编号/);
    const bridgeSteps = steps.slice(2).map(row => row.querySelector<HTMLButtonElement>(':scope > button.step-toggle')!);
    expect(bridgeSteps.map(button => button.querySelector('b')?.textContent)).toEqual(['特征提取', '特征提取']);
    const lines = () => [...container.querySelectorAll('.live-log .log-line p')].map(line => line.textContent);
    await act(async () => bridgeSteps[0].click());
    expect(container.querySelector('.log-toolbar > span')?.textContent).toBe('步骤日志 · 特征提取');
    expect(lines()).toEqual(['step 8', 'step 9']);
    await act(async () => bridgeSteps[1].click());
    expect(bridgeSteps.map(button => button.getAttribute('aria-expanded'))).toEqual(['false', 'true']);
    expect(timeline.querySelectorAll(':scope > li > .one-step')).toHaveLength(1);
    expect(lines()).toEqual(['step 10']);
    await act(async () => bridgeSteps[1].click());
    expect(timeline.querySelector('.one-step')).toBeNull();
    expect(container.querySelector('.log-toolbar > span')?.textContent).toBe('任务日志');
    expect(lines()).toEqual(['step 1', 'step 2', 'step 3', 'step 4', 'step 6', 'step 7', 'step 8', 'step 9', 'step 10']);
  });

  it('keeps a measured feature percentage through empty updates and non-progress logs without borrowing a prior PID', async () => {
    const operation = { id: 1, attempt: 1, sourceId: 'photos' };
    const known = { ...event(1), kind: 'stage' as const, stage: 'extractingFeatures', engine: 'colmap' as const,
      operation, current: 18, total: 90, unit: 'images', stageProgress: 20, progress: 25,
    };
    await act(async () => useAppStore.getState().receiveEvent(known));
    await act(async () => useAppStore.getState().receiveEvent({ ...known, sequence: 2, kind: 'progress',
      progress: 99, stageProgress: null, indeterminate: true, current: null, total: null, unit: null }));
    expect(container.querySelector('.execution-row.active .stage-percentage')?.textContent).toBe('20.0%');
    expect(container.querySelector('.current-message')?.textContent).toBe('正在分析画面（18/90）');
    expect(container.querySelector('.live-heading .mono')?.textContent).toBe('25.0%');
    for (const [index, kind] of (['log', 'heartbeat'] as const).entries()) {
      await act(async () => useAppStore.getState().receiveEvent({ ...known, sequence: index + 3, kind,
        stage: 'completed', progress: 100, current: null, total: null, stageProgress: null }));
      expect(container.querySelector('.execution-row.active .stage-percentage')?.textContent).toBe('20.0%');
      expect(container.querySelector('.current-message')?.textContent).toBe('正在分析画面（18/90）');
      expect(container.querySelector('.live-heading .mono')?.textContent).toBe('25.0%');
    }
    await act(async () => useAppStore.getState().receiveEvent({ ...known, sequence: 5,
      operation: { id: 1, attempt: 1, sourceId: 'wrong-reused-id' }, current: 0, stageProgress: 0 }));
    expect(container.querySelector('.execution-row.active .stage-percentage')?.textContent).toBe('20.0%');
    expect(container.querySelector('.current-message')?.textContent).toBe('正在分析画面（18/90）');
    await act(async () => useAppStore.getState().receiveEvent({ ...known, sequence: 6,
      operation: { id: 2, attempt: 1, sourceId: 'next-video' } }));
    expect(container.querySelector('.execution-row.active .stage-percentage')?.textContent).toBe('20.0%');
    expect(container.querySelector('.current-message')?.textContent).toBe('正在分析画面（18/90）');
  });

  it('displays observed reconstruction estimates without treating image counts as a completion fraction', async () => {
    const operation = { id: 1, attempt: 1, sourceId: 'ordinary-video' };
    await act(async () => useAppStore.getState().receiveEvent({ ...event(1), kind: 'stage', stage: 'reconstructing',
      engine: 'colmap', operation, current: null, total: null, unit: null, stageProgress: null, indeterminate: true, progress: 45 }));
    const update = async (sequence: number, current: number, stageProgress: number | null, progress: number) => act(async () =>
      useAppStore.getState().receiveEvent({ ...event(sequence), stage: 'reconstructing', engine: 'colmap', operation,
        current, total: 100, unit: 'registeredImages', stageProgress, indeterminate: stageProgress == null, progress }));
    await update(2, 40, 36, 48.6);
    const slot = () => container.querySelector('.execution-row.active .stage-percentage');
    expect(slot()?.textContent).toBe('36.0%');
    expect(slot()?.getAttribute('aria-label')).toBe('估算 36.0%');
    expect(container.querySelector('.live-heading .mono')?.textContent).toBe('48.6%');
    // Another visual submodel's current count can be smaller. Keep the actual
    // count in events, not a whole-stage caption, and trust only its estimate.
    await update(3, 10, 36, 48.6);
    expect(container.querySelector('.current-message')?.textContent).toBe('正在还原拍摄场景。此步骤可能耗时较长，请耐心等待');
    expect(useAppStore.getState().events.at(-1)?.current).toBe(10);
    expect(slot()?.textContent).toBe('36.0%');
    await update(4, 100, 90, 54);
    expect(slot()?.textContent).toBe('90.0%');
    expect(container.querySelector('.live-heading .mono')?.textContent).toBe('54.0%');
    await act(async () => useAppStore.getState().receiveEvent({ ...event(5), kind: 'stage', stage: 'reconstructing',
      operation: { id: 2, attempt: 2 }, current: 100, total: 100, unit: 'registeredImages', stageProgress: null,
      indeterminate: true, progress: 54 }));
    expect(slot()).toBeNull();
    expect(container.querySelector('.current-phase .stage-percentage')).toBeNull();
  });

  it.each(['zh-CN', 'en'] as const)('localizes Brush progress and legacy stage events without changing raw logs or the current caption (%s)', async locale => {
    const legacyStart = 'Brush 训练开始（使用可用图形后端）· 15000 iterations · 最大分辨率 1920 · 预计约 100:05:09';
    const step = 'Brush 训练 · 1200/15000 步';
    // A matching translation pattern must still remain raw when its event is
    // engine output, rather than an application-generated progress event.
    const raw = 'Brush 训练 · 7/15000 步';
    await act(async () => {
      useAppStore.getState().receiveEvent({ ...event(1), kind: 'stage', message: legacyStart,
        current: 0, total: 15_000, unit: 'iterations', progress: 0, stageProgress: null, indeterminate: true });
      useAppStore.getState().receiveEvent({ ...event(2), message: step, current: 1200, total: 15_000, unit: 'steps' });
      useAppStore.getState().receiveEvent({ ...event(3), kind: 'log', message: raw,
        current: null, total: 15_000, unit: null, progress: 50, stageProgress: null, indeterminate: true });
    });
    await flush();
    if (locale === 'en') {
      await act(async () => container.querySelector<HTMLButtonElement>('.language-action')!.click());
      await flush();
    }
    const lines = [...container.querySelectorAll('.live-log .log-line p')].map(line => line.textContent);
    expect(lines).toEqual(locale === 'zh-CN' ? [legacyStart, step, raw] : [
      'Brush training started (using an available graphics backend) · 15000 iterations · max resolution 1920 · estimated about 100:05:09',
      'Brush training · 1200/15000 steps', raw,
    ]);
    expect(container.querySelector('.current-message')?.textContent).toBe(locale === 'zh-CN'
      ? '正在生成高斯泼溅（1,200/15,000）。此步骤可能耗时较长，请耐心等待'
      : 'Generating Gaussian splats (1,200/15,000). This step may take a while. Please wait.');
  });

  it('uses preset captions in preparation, validation, publishing, and unknown stages', async () => {
    const stages = ['created', 'probingVideo', 'planningFrames', 'extractingFrames', 'validatingReconstruction', 'exporting', 'unknownEngineStage'];
    for (const [index, stage] of stages.entries()) {
      await act(async () => useAppStore.getState().receiveEvent({ ...event(index + 1), stage, kind: 'log',
        message: 'RAW_ENGINE_DETAIL: internal path and diagnostic output', current: null, total: null }));
      await flush();
      expect(container.querySelector('.current-message')?.textContent).not.toContain('RAW_ENGINE_DETAIL');
      expect(container.querySelector('.live-log')?.textContent).toContain('RAW_ENGINE_DETAIL');
    }
  });

  it("keeps the latest count when a later technical log has no count", async () => {
    await act(async () => {
      useAppStore.getState().receiveEvent({
        ...event(1), stage: "matching", message: "Matching pair batch", current: 12, total: 40, unit: "matchingBatches",
      });
      useAppStore.getState().receiveEvent({
        ...event(2), stage: "matching", kind: "log", message: "Technical matcher detail", current: null, total: null,
      });
    });
    await flush();

    expect(container.querySelector(".current-message")?.textContent).toBe("正在匹配图像：当前批次 12/40（非阶段完成进度）");
    expect(container.querySelector(".live-log")?.textContent).toContain("Technical matcher detail");
  });

  it("omits the count until progress data is available", async () => {
    await act(async () => {
      useAppStore.getState().receiveEvent({
        ...event(1), stage: "extractingFeatures", message: "COLMAP startup", current: null, total: null,
      });
    });
    await flush();

    expect(container.querySelector(".current-message")?.textContent).toBe("正在分析画面…");
    expect(container.querySelector(".live-log")?.textContent).toContain("COLMAP startup");
  });

  it("does not invent a Splat training step from stage progress", async () => {
    await act(async () => {
      useAppStore.getState().receiveEvent({ ...event(0), kind: "stage", current: null, total: null });
      useAppStore.getState().receiveEvent({
        ...event(1), stage: "trainingSplats", kind: "heartbeat", message: "Brush estimate", current: null, total: 30_000, stageProgress: 50,
      });
    });
    await flush();

    expect(container.querySelector(".current-message")?.textContent).toBe("正在生成高斯泼溅…。此步骤可能耗时较长，请耐心等待");

    await act(async () => { container.querySelector<HTMLButtonElement>(".language-action")!.click(); });
    expect(container.querySelector(".current-message")?.textContent).toBe("Generating Gaussian splats…. This step may take a while. Please wait.");
  });

  it("shows the actual Brush step reported by the runtime snapshot", async () => {
    await act(async () => {
      useAppStore.getState().receiveEvent({
        ...event(1),
        kind: "runtime",
        current: null,
        runtime: {
          processId: 42,
          phase: "training",
          updatedAt: new Date().toISOString(),
          lastOutputAgeMs: 0,
          training: { iteration: 12_345, total: 30_000, startIter: 0, lod: 0, stepsPerSecond: 100, remainingSeconds: 176.55, splatCount: null, psnr: null, ssim: null },
          device: "RTX",
          backend: "Vulkan",
          config: {},
          resources: null,
        },
      });
      useAppStore.getState().receiveEvent({ ...event(2), current: 12_345 });
    });
    await flush();
    expect(container.querySelector(".current-message")?.textContent).toBe("正在生成高斯泼溅（12,345/30,000）。此步骤可能耗时较长，请耐心等待");
    expect(container.querySelector(".runtime-panel")).toBeNull();
    await act(async () => container.querySelector<HTMLButtonElement>(".settings-action:not(.language-action)")?.click());
    await act(async () => container.querySelector<HTMLButtonElement>(".settings-switch")?.click());
    expect(container.querySelector(".runtime-panel")?.textContent).toContain("12,345 / 30,000");
  });

  it("keeps terminal messages instead of presenting them as active work", async () => {
    await act(async () => {
      useAppStore.getState().receiveEvent({
        ...event(1), stage: "matching", message: "Technical matcher detail", current: 4, total: 20,
      });
      useAppStore.getState().receiveEvent({
        ...event(2), stage: "cancelled", message: "任务已取消", current: null, total: null,
      });
    });
    await flush();

    expect(container.querySelector(".current-message")?.textContent).toBe("已取消");
  });

  it("keeps the real percentage and marks the failing stage", async () => {
    await act(async () => {
      useAppStore.getState().receiveEvent(event(1));
      useAppStore.getState().receiveEvent({
        ...event(2), stage: "failed", progress: 100, stageProgress: null, level: "error",
      });
      useAppStore.getState().setPhase("failed");
    });
    await flush();

    expect(container.querySelector(".live-heading .mono")?.textContent).toBe("50.0%");
    const timeline = container.querySelector("ol.stage-timeline.project-executions")!;
    expect(timeline.querySelectorAll(":scope > li.done")).toHaveLength(5);
    expect(timeline.querySelectorAll(":scope > li.failed")).toHaveLength(1);
    expect(timeline.querySelector(':scope > li.failed[data-status="failed"]')?.getAttribute('data-stage')).toBe('trainingSplats');
    expect(timeline.querySelector(':scope > li.pending[data-stage="exporting"] > button:disabled')).not.toBeNull();
    expect(timeline.querySelector(':scope > li.execution-row[data-stage="exporting"]')).toBeNull();
  });
  it("shows Agent tasks without switching selection and synchronizes failure independently of a generation promise", async () => {
    const { onTaskUpdate } = await import("../lib/backend");
    const callback = vi.mocked(onTaskUpdate).mock.calls.at(-1)![0];
    const task = {
      task_id: "agent-task", run_id: null, project_id: null, project_path: null,
      input_path: "E:\\Agent\\orbit.mp4", quality: "balanced", source: "mcp", agent_created: true, task_kind: "generation",
      planner_enabled: false, projects_root: "E:\\Projects", status: "created", stage: null,
      revision: 1, sequence: 0, created_at: "2026-10-06T00:00:00Z", updated_at: "2026-10-06T00:00:00Z",
      elapsed_ms: 0, progress: null, estimated_progress: null, current: null, total: null, eta_seconds: null,
      error: null, result: null, recent_events: [],
    } as import("../types/tasks").SharedTask;
    await act(async () => callback({ task, events: [], dropped_event_count: 0 }));
    const row = container.querySelector<HTMLElement>('.new-task-group .project-row[data-task-id="agent-task"]')!;
    expect(row.querySelector('.task-origin')?.textContent).toBe("Agent");
    expect(row.getAttribute('aria-pressed')).toBe('false');
    expect(container.querySelector(".shared-task-detail")).toBeNull();
    await act(async () => row.click());
    expect(container.querySelector(".shared-task-detail")?.textContent).toContain("orbit.mp4");
    await act(async () => callback({ task: { ...task, run_id: "agent-run", revision: 2, status: "running" }, events: [], dropped_event_count: 0 }));
    await act(async () => callback({ task: { ...task, run_id: "agent-run", revision: 3, status: "failed", stage: "failed", error: { code: "pipeline_failed", message: "模型校验失败", failed_stage: "trainingSplats", engine: "brush", exit_code: 2, failure_id: null, classification: "brush_gpu", classification_is_heuristic: true } }, events: [], dropped_event_count: 0 }));
    expect(container.querySelector(".shared-task-detail")?.textContent).toContain("失败");
    expect(container.querySelector(".shared-task-detail")?.textContent).toContain("模型校验失败");
    const failed = container.querySelector<HTMLElement>('.shared-task-detail li.failed[data-task-id="agent-task"][data-run-id="agent-run"][data-stage="trainingSplats"]')!;
    const toggle = failed.querySelector<HTMLButtonElement>(':scope > button.step-toggle')!;
    expect(toggle.getAttribute('aria-expanded')).toBe('false');
    expect(toggle.querySelector('.by-agent')?.textContent).toBe('Agent');
    await act(async () => toggle.click());
    expect(toggle.getAttribute('aria-expanded')).toBe('true');
    expect(toggle.querySelector('.by-agent')).not.toBeNull();
    expect(failed.querySelector('.one-step .step-head')?.textContent).toContain('Agent 触发');
    expect(failed.querySelector('.one-step .execution-error')?.textContent).toBe('模型校验失败');
    expect(failed.textContent).not.toMatch(/MCP|CLI|执行记录|来源|编号/);
    await act(async () => toggle.click());
    expect(failed.querySelector('.one-step')).toBeNull();
    expect(toggle.querySelector('.by-agent')?.textContent).toBe('Agent');
    expect(container.querySelector('.unfinished [data-task-id="agent-task"]')?.textContent).toContain("失败");
    expect(useAppStore.getState().phase).toBe("failed");
  });

  it("does not write drafts to localStorage while a submitted task keeps updating", async () => {
    const { onTaskUpdate } = await import('../lib/backend');
    const callback = vi.mocked(onTaskUpdate).mock.calls.at(-1)![0];
    const task = {
      task_id: "busy-agent", run_id: "busy-run", project_id: null, project_path: null,
      input_path: "E:\\Agent\\orbit.mov", quality: "high", source: "mcp", task_kind: "generation",
      planner_enabled: true, projects_root: "E:\\Projects", status: "running", stage: "reconstructing",
      revision: 1, sequence: 1, created_at: new Date().toISOString(), updated_at: new Date().toISOString(),
      elapsed_ms: 0, progress: null, estimated_progress: 50, current: null, total: null, eta_seconds: null,
      error: null, result: null, recent_events: [],
    } as import('../types/tasks').SharedTask;
    await act(async () => callback({ task, events: [], dropped_event_count: 0 }));
    await flush();
    const writes = vi.spyOn(Storage.prototype, "setItem");
    try {
      for (let revision = 2; revision <= 20; revision++) {
        await act(async () => callback({ task: { ...task, revision, elapsed_ms: revision * 250 }, events: [], dropped_event_count: 0 }));
      }
      expect(writes.mock.calls.filter(([key]) => key === "ooo-splat-task-workspace-v1")).toHaveLength(0);
      await act(async () => container.querySelector<HTMLButtonElement>('.group-add-action')!.click());
      expect(writes.mock.calls.some(([key]) => key === "ooo-splat-task-workspace-v1")).toBe(true);
    } finally { writes.mockRestore(); }
  });

});
