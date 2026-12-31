// @vitest-environment jsdom
import { act, useEffect } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { GeometryCapabilityViews, GeometryModelHealth, GpuDeviceOption, HardwareSettingsView } from "../types/pipeline";
import type { SharedTask } from "../types/tasks";
import { deviceSelection, GeometryCapabilityState } from "../components/GenerationHardwarePanel";
import { savedNormalsOnly } from "../components/TaskConfiguration";
import { LanguageProvider } from "../i18n";
import { createGenerationDraft, type TaskDraft } from "./taskWorkspace";
import { normalsOnly, useGenerationHardware } from "./useGenerationHardware";
import { savedTaskInputs, useTaskProjectDetail } from "./useTaskProjectDetail";

const mocks = vi.hoisted(() => ({
  checkEngines: vi.fn(), getGpuSettings: vi.fn(), checkGeometryCapabilities: vi.fn(), cancelGeometryCapability: vi.fn(),
  checkGeometryModel: vi.fn(), checkGeometryCapability: vi.fn(), getProjectTaskDetail: vi.fn(),
}));
vi.mock("../lib/backend", () => mocks);
const device = (id: string, index: number): GpuDeviceOption => ({
  localDeviceId:id,name:id,vendor:"NVIDIA",deviceKind:"discreteGpu",adapterIndex:index,
  totalMemoryMb:8192,driver:"test",colmapCompatible:true,colmapGpuIndex:index,recommended:index===0,
  selectionConfidence:"uniqueModel",duplicateModel:false,
});
const devices = [device("gpu0",0),device("gpu1",1)];
const healthy: GeometryModelHealth = { state: "ready", path: "E:/models/moge2.onnx", detail: "", provider: "gpu", gpuCompute: true };
const ready: GeometryCapabilityViews = {
  full: {state:"gpu",reason:null}, normalsOnly: {state:"gpu",reason:null},
};
function useStartupHardware(...args: Parameters<typeof useGenerationHardware>) {
  const hardware = useGenerationHardware(...args);
  useEffect(() => { void hardware.initialize(); }, [hardware.initialize]);
  return hardware;
}
let container: HTMLDivElement, root: Root;
beforeEach(() => {
  (globalThis as typeof globalThis & {IS_REACT_ACT_ENVIRONMENT:boolean}).IS_REACT_ACT_ENVIRONMENT=true;
  mocks.checkEngines.mockReset().mockResolvedValue([]);
  mocks.checkGeometryModel.mockReset().mockResolvedValue(healthy);
  mocks.checkGeometryCapability.mockReset().mockResolvedValue(ready.normalsOnly);
  mocks.getGpuSettings.mockReset().mockResolvedValue({settings:{defaultGpu:null,askOnMultipleGpus:true},inventory:{devices,recommendedDeviceId:"gpu0"},geometryTargets:{gpu0:"gpu",gpu1:"inferenceOnly"}});
  mocks.checkGeometryCapabilities.mockReset().mockResolvedValue(ready);
  mocks.getProjectTaskDetail.mockReset();
  mocks.cancelGeometryCapability.mockReset().mockResolvedValue(undefined);
  container=document.createElement("div");document.body.append(container);root=createRoot(container);
});
afterEach(async()=>{await act(async()=>root.unmount());container.remove();});

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}

function hardwareHarness() {
  let current!: ReturnType<typeof useGenerationHardware>;
  function Harness({ draft, idle }: { draft: TaskDraft; idle: boolean }) {
    current = useStartupHardware(draft, idle, false);
    return null;
  }
  return {
    get current() { return current; },
    show: (draft: TaskDraft, idle = true) => act(async () => root.render(<Harness draft={draft} idle={idle} />)),
  };
}

it("returns core status while model health is pending and ignores a superseded startup reply", async () => {
  const startup = deferred<GeometryModelHealth>();
  const refresh = deferred<GeometryModelHealth>();
  mocks.checkGeometryModel.mockReturnValueOnce(startup.promise).mockReturnValueOnce(refresh.promise);
  const draft = createGenerationDraft(1);
  let hardware!: ReturnType<typeof useGenerationHardware>;
  function Harness() {
    hardware = useGenerationHardware(draft, true, false);
    return null;
  }
  await act(async () => root.render(<Harness />));
  await act(async () => { expect(await hardware.initialize()).toEqual([]); });
  expect(hardware.model.state).toBe("checking");
  expect(hardware.selectedCapability).toMatchObject({ modelState: "checking", checking: true, views: null });
  expect(hardware.selectionFor(draft)).toEqual(deviceSelection(devices[0]));
  expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
  await act(async () => { hardware.refresh(); hardware.refresh(); });
  expect(mocks.checkGeometryModel.mock.calls).toEqual([[false], [true]]);
  expect(mocks.getGpuSettings.mock.calls).toEqual([[false], [true]]);
  await act(async () => refresh.resolve({ state: "invalid", path: healthy.path, detail: "mismatch" }));
  await act(async () => startup.resolve(healthy));
  expect(hardware.model.state).toBe("invalid");
  expect(hardware.capability).toBeNull();
  expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
  await act(async () => hardware.refresh());
  expect(hardware.model).toEqual(healthy);
  expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
});

it.each(["notConfigured", "invalid", "incomplete"] as const)("does not run optional calculations or poll when resources are %s", async state => {
  if (state === "incomplete") mocks.checkGeometryModel.mockRejectedValueOnce(new Error("ipc"));
  else mocks.checkGeometryModel.mockResolvedValueOnce({ state, path: null, detail: "" });
  const harness = hardwareHarness();
  const draft = createGenerationDraft(1);
  await harness.show(draft);
  await harness.show(draft, false);
  await harness.show({ ...draft, imageSequence: { hasAlpha: true, width: 100, height: 50, imageCount: 30, requiresLargeSequenceConfirmation: false } });
  expect(harness.current.model.state).toBe(state);
  expect(harness.current.selectedCapability).toMatchObject({ modelState: state, checking: false, views: null });
  expect(mocks.checkGeometryModel).toHaveBeenCalledExactlyOnceWith(false);
  expect(mocks.checkGeometryCapability).not.toHaveBeenCalled();
  expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
  await act(async () => harness.current.refresh());
  expect(mocks.checkGeometryCapability).not.toHaveBeenCalled();
});

it("holds a refreshed card until both resource health and inventory arrive and rejects the old capability", async () => {
  const inventory = deferred<HardwareSettingsView>();
  const model = deferred<GeometryModelHealth>();
  const harness = hardwareHarness();
  const draft = createGenerationDraft(1);
  await harness.show(draft);
  mocks.getGpuSettings.mockReturnValueOnce(inventory.promise);
  mocks.checkGeometryModel.mockReturnValueOnce(model.promise);
  await act(async () => harness.current.refresh());
  await act(async () => model.resolve(healthy));
  expect(harness.current.readyFor(draft, deviceSelection(devices[0]))).toBe(false);
  const second = { ...draft, gpuSelection: deviceSelection(devices[1]) };
  await harness.show(second);
  await act(async () => inventory.resolve(harness.current.hardware!));
  expect(harness.current.readyFor(second, second.gpuSelection)).toBe(true);
  expect(harness.current.readyFor(draft, deviceSelection(devices[0]))).toBe(true);
});

it("invalidates stale receipts on failed model verification and recovers only by rechecking", async () => {
  const harness = hardwareHarness();
  const first = { ...createGenerationDraft(1), gpuSelection: deviceSelection(devices[0]) };
  const second = { ...first, gpuSelection: deviceSelection(devices[1]) };
  await harness.show(first);
  await harness.show(second);
  const model = deferred<GeometryModelHealth>();
  mocks.checkGeometryModel.mockReturnValueOnce(model.promise);
  await act(async () => harness.current.refresh());
  expect(harness.current.readyFor(first, first.gpuSelection)).toBe(false);
  expect(harness.current.readyFor(second, second.gpuSelection)).toBe(false);
  await act(async () => model.resolve({ ...healthy, state: "invalid" }));
  await harness.show(first);
  expect(harness.current.capability).toBeNull();
  expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
  await act(async () => harness.current.refresh());
  expect(harness.current.readyFor(second, second.gpuSelection)).toBe(true);
  expect(harness.current.readyFor(first, first.gpuSelection)).toBe(true);
});

it("checks full geometry for ignored foreground and only inference for a transparent background", async () => {
  const gpu = deviceSelection(devices[0]);
  const source = { id: "media", source: { kind: "video", path: "a.mov" }, projection: "perspective", imageMatchingStrategy: "sequential" } as const;
  const masked: TaskDraft = { ...createGenerationDraft(1), gpuSelection: gpu, inputs: { mode: "materials",
    items: [{ ...source, masks: { background: { kind: "sourceAlpha" }, foreground: null } }] } };
  const foreground: TaskDraft = { ...masked, inputs: { mode: "materials",
    items: [{ ...source, masks: { foreground: { kind: "sourceAlpha" }, background: null } }] } };
  const cleared: TaskDraft = { ...masked, inputs: { mode: "materials", items: [{ ...source, masks: { foreground: null, background: null } }] } };
  const harness = hardwareHarness();

  for (const item of [masked, foreground, cleared, masked]) {
    await harness.show({ ...item, gpuSelection: deviceSelection(devices[1]) });
    expect(harness.current.onlyNormals).toBe(item === masked);
    expect(harness.current.capability?.state).toBe(item === masked ? "expectedGpu" : "runtime");
  }
  expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
  expect(mocks.checkGeometryCapability).not.toHaveBeenCalled();
});

it("applies the same foreground and background distinction to imported COLMAP views", () => {
  const draft = createGenerationDraft(1);
  const alpha = { kind: "sourceAlpha" } as const;
  for (const background of [null, alpha]) {
    const input = { model: "sparse", images: "images", masks: { foreground: alpha, background } };
    expect(normalsOnly({ ...draft, inputs: { mode: "colmap", input } })).toBe(!!background);
  }
});

it("discards both late model reads and late device checks on unmount", async () => {
  const draft = createGenerationDraft(1);
  const model = deferred<GeometryModelHealth>();
  mocks.checkGeometryModel.mockReturnValueOnce(model.promise);
  const harness = hardwareHarness();
  await harness.show(draft);
  await act(async () => root.render(null));
  await act(async () => model.resolve(healthy));
  expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
  expect(mocks.cancelGeometryCapability).not.toHaveBeenCalled();
});

it("returns a runtime hint within the display budget and ignores late data", async () => {
  vi.useFakeTimers();
  try {
    const slow = deferred<GeometryModelHealth>();
    mocks.checkGeometryModel.mockReturnValueOnce(slow.promise);
    const draft = createGenerationDraft(1);
    const harness = hardwareHarness();
    await harness.show(draft);
    expect(harness.current.capability).toBeNull();
    await act(async () => { vi.advanceTimersByTime(280); });
    expect(harness.current.capability?.state).toBe("runtime");
    expect(harness.current.readyFor(draft, deviceSelection(devices[0]))).toBe(true);
    await act(async () => harness.current.selectedCapability?.check?.retry?.());
    await act(async () => slow.resolve({ ...healthy, state: "invalid" }));
    expect(harness.current.capability?.state).toBe("expectedGpu");
    expect(mocks.getGpuSettings).toHaveBeenCalledOnce();
  } finally {
    vi.useRealTimers();
  }
});

it("never launches inference on startup, assistance toggles, settings, or card changes", async () => {
  const draft = createGenerationDraft(1);
  const harness = hardwareHarness();
  await harness.show(draft);
  expect(harness.current.capability?.state).toBe("expectedGpu");
  await harness.show({ ...draft, geometryAssistanceEnabled: true });
  await harness.show({ ...draft, gpuSelection: deviceSelection(devices[1]) });
  expect(harness.current.capability?.state).toBe("runtime");
  await harness.show(draft, false);
  await harness.show(draft);
  expect(harness.current.capability?.state).toBe("expectedGpu");
  expect(mocks.checkGeometryModel).toHaveBeenCalledOnce();
  expect(mocks.getGpuSettings).toHaveBeenCalledOnce();
  expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
  expect(mocks.checkGeometryCapability).not.toHaveBeenCalled();
  expect(mocks.cancelGeometryCapability).not.toHaveBeenCalled();
});

it.each([
  ["cpu", false, "expectedCpu", "expectedCpu"],
  ["runtime", false, "runtime", "runtime"],
  ["gpu", false, "runtime", "expectedGpu"],
  ["gpu", true, "expectedGpu", "expectedGpu"],
] as const)("keeps %s pack and compute=%s independent of COLMAP acceleration", async (provider, gpuCompute, full, normals) => {
  mocks.checkGeometryModel.mockResolvedValueOnce({ ...healthy, provider, gpuCompute });
  const harness = hardwareHarness();
  await harness.show(createGenerationDraft(1));
  expect(harness.current.selectedCapability?.views).toMatchObject({
    full: { state: full }, normalsOnly: { state: normals },
  });
  expect(harness.current.capability?.inference).toBeUndefined();
  expect(harness.current.capability?.compute).toBeUndefined();
});

it("preserves real admission failures only for their device and mode until a local retry", async () => {
  const draft = createGenerationDraft(1);
  const gpu = deviceSelection(devices[0]);
  const harness = hardwareHarness();
  await harness.show(draft);
  await act(async () => harness.current.admissionFailed(draft, gpu));
  expect(harness.current.capability?.state).toBe("unavailable");
  expect(harness.current.selectedCapability?.views?.normalsOnly?.state).toBe("expectedGpu");
  const stale = harness.current.selectedCapability?.check?.retry;
  await harness.show({ ...draft, imageSequence: {
    hasAlpha: true, width: 100, height: 50, imageCount: 30, requiresLargeSequenceConfirmation: false,
  } });
  await act(async () => stale?.());
  expect(harness.current.capability?.state).toBe("expectedGpu");
  expect(harness.current.readyFor(draft, gpu)).toBe(false);
  await harness.show(draft, false);
  await act(async () => stale?.());
  expect(harness.current.readyFor(draft, gpu)).toBe(false);
  await harness.show({ ...draft, gpuSelection: deviceSelection(devices[1]) });
  await act(async () => stale?.());
  expect(mocks.checkGeometryModel).toHaveBeenCalledOnce();
  expect(harness.current.capability?.state).toBe("runtime");
  await harness.show(draft);
  expect(harness.current.readyFor(draft, gpu)).toBe(false);
  await act(async () => harness.current.selectedCapability?.check?.retry?.());
  expect(harness.current.readyFor(draft, gpu)).toBe(true);
  expect(mocks.checkGeometryModel.mock.calls).toEqual([[false], [true]]);
  expect(mocks.getGpuSettings).toHaveBeenCalledOnce();
});

it("treats an ambiguous binding and an older inventory as runtime-only, not CPU or proven GPU", async () => {
  const draft = createGenerationDraft(1);
  const harness = hardwareHarness();
  await harness.show(draft);
  const view = harness.current.hardware!;
  await act(async () => harness.current.adoptHardware({ ...view, geometryTargets: undefined }));
  expect(harness.current.capability?.state).toBe("runtime");
  await act(async () => harness.current.adoptHardware({ ...view, inventory: {
    ...view.inventory, devices: [{ ...devices[0], selectionConfidence: "ordered" }],
  } }));
  expect(harness.current.capability?.state).toBe("runtime");
});

it("adopts a saved default immediately for new drafts without overwriting a chosen device", async () => {
  const draft=createGenerationDraft(1);
  let current!: ReturnType<typeof useGenerationHardware>;
  function Harness() {
    current=useStartupHardware(draft,false,true);
    return <output>{current.selection?.localDeviceId}</output>;
  }
  await act(async()=>root.render(<Harness/>));
  await act(async()=>current.adoptHardware({settings:{defaultGpu:deviceSelection(devices[1]),askOnMultipleGpus:true},inventory:{devices,recommendedDeviceId:"gpu0"}}));
  expect(current.selectionFor(createGenerationDraft(2))).toEqual(deviceSelection(devices[1]));
  expect(current.selectionFor({...draft,gpuSelection:deviceSelection(devices[0])})).toEqual(deviceSelection(devices[0]));
});

it("labels each mixed route and permits a CPU recheck",async()=>{
  window.localStorage.setItem("ooo-splat-language","zh-CN");
  const refresh=vi.fn();
  for(const [inference,compute,label] of [
    ["cpu","webgpu","推理将使用 CPU"],
    ["webgpu","cpu","几何计算将使用 CPU"],
  ] as const) {
    await act(async()=>root.render(<LanguageProvider><GeometryCapabilityState deviceName="gpu0"
      capability={{state:"mixed",reason:null,inference,compute}} onRefresh={refresh}/></LanguageProvider>));
    expect(container.textContent).toContain(label);
    await act(async()=>container.querySelector("button")!.click());
  }
  expect(refresh).toHaveBeenCalledTimes(2);
  window.localStorage.removeItem("ooo-splat-language");
});

it("allows retry after inventory failure and never substitutes a missing default or historical GPU",async()=>{
  mocks.getGpuSettings.mockRejectedValueOnce(new Error("busy")).mockResolvedValueOnce({
    settings:{defaultGpu:deviceSelection(devices[1]),askOnMultipleGpus:false},
    inventory:{devices:[devices[0]],recommendedDeviceId:"gpu0"},
  });
  let current!: ReturnType<typeof useGenerationHardware>;
  const draft=createGenerationDraft(1);
  function Harness({history=false}:{history?:boolean}){
    current=useStartupHardware(history?null:draft,true,false,history?[deviceSelection(devices[1])]:[]);
    return <output>{current.hardware ? "loaded" : "loading"}</output>;
  }
  await act(async()=>root.render(<Harness/>));
  expect(container.textContent).toBe("loaded");
  expect(current.selectionFor(draft)).toBeUndefined();
  await act(async()=>current.refresh());
  expect(current.selectionFor(draft)).toBeUndefined();
  expect(current.capability?.reason).toBe("unconfirmed");
  await act(async()=>root.render(<Harness history/>));
  expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
  await act(async()=>current.refresh());
  expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
});

it("uses the saved alpha checkpoint to estimate inference on the continuation GPU", async () => {
  const selection = deviceSelection(devices[1]);
  const saved: SharedTask = {
    task_id: "saved-task", run_id: "saved-run", project_id: "saved-project", project_path: "E:/qa/saved-project",
    input_path: "E:/qa/alpha", input_type: "images", quality: "balanced", source: "gui", task_kind: "generation",
    planner_enabled: true, projects_root: "E:/qa", status: "failed", stage: null, revision: 1, sequence: 1,
    created_at: "2026-12-01T00:00:00Z", updated_at: "2026-12-01T00:00:01Z", elapsed_ms: 1000,
    progress: null, estimated_progress: null, current: null, total: null, eta_seconds: null,
    error: null, result: null, recent_events: [], gpu_selection: selection,
  };
  const inventory = deferred<HardwareSettingsView>();
  mocks.getGpuSettings.mockReturnValueOnce(inventory.promise);
  mocks.getProjectTaskDetail.mockResolvedValue({
    project: { id: saved.project_id }, video: null,
    imageSequence: { imageCount: 30, width: 128, height: 96, hasAlpha: true, requiresLargeSequenceConfirmation: false },
  });
  let current!: ReturnType<typeof useGenerationHardware>;
  function History({ task }: { task: SharedTask }) {
    const detail = useTaskProjectDetail(task);
    const observation = task.runs?.find(run => run.run_id === task.run_id)?.run_observations;
    const onlyNormals = savedNormalsOnly(savedTaskInputs(task, detail), observation, detail?.video, detail?.imageSequence);
    current = useStartupHardware(null, true, false, [task.gpu_selection], onlyNormals);
    return null;
  }

  await act(async () => root.render(<History task={saved} />));
  expect(current.onlyNormals).toBe(true);
  expect(mocks.checkGeometryCapability).not.toHaveBeenCalled();
  await act(async () => inventory.resolve({
    settings: { defaultGpu: null, askOnMultipleGpus: true }, inventory: { devices, recommendedDeviceId: "gpu0" }, geometryTargets: { gpu1: "inferenceOnly" },
  }));
  expect(mocks.checkGeometryCapability).not.toHaveBeenCalled();
  expect(current.capabilityFor(selection)?.views).toMatchObject({ full: { state: "runtime" }, normalsOnly: { state: "expectedGpu" } });

  await act(async () => root.render(<History task={{ ...saved, revision: 2, elapsed_ms: 2000 }} />));
  expect(mocks.getProjectTaskDetail).toHaveBeenCalledWith("saved-project");
  expect(mocks.getProjectTaskDetail).toHaveBeenCalledTimes(1);
  expect(mocks.checkGeometryCapability).not.toHaveBeenCalled();
  expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
  expect(current.capabilityFor(selection)?.views).toMatchObject({ full: { state: "runtime" }, normalsOnly: { state: "expectedGpu" } });
});
