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
const healthy: GeometryModelHealth = { state: "ready", path: "E:/models/moge2.onnx", detail: "" };
const ready: GeometryCapabilityViews = {
  full: {state:"gpu",reason:null}, normalsOnly: {state:"gpu",reason:null},
};
const unavailable: GeometryCapabilityViews = {
  full: {state:"unavailable",reason:"device"}, normalsOnly: {state:"unavailable",reason:"device"},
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
  mocks.getGpuSettings.mockReset().mockResolvedValue({settings:{defaultGpu:null,askOnMultipleGpus:true},inventory:{devices,recommendedDeviceId:"gpu0"}});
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
  expect(hardware.selectedCapability).toMatchObject({ modelState: "checking", checking: false, views: null });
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
  expect(mocks.checkGeometryCapabilities).toHaveBeenCalledExactlyOnceWith(deviceSelection(devices[0]), true);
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
  expect(mocks.checkGeometryCapability).toHaveBeenCalledExactlyOnceWith(deviceSelection(devices[0]), true, true);
});

it("holds a refreshed card until both resource health and inventory arrive and rejects the old capability", async () => {
  const old = deferred<GeometryCapabilityViews>();
  const inventory = deferred<HardwareSettingsView>();
  const model = deferred<GeometryModelHealth>();
  mocks.checkGeometryCapabilities.mockReturnValueOnce(old.promise);
  const harness = hardwareHarness();
  const draft = createGenerationDraft(1);
  await harness.show(draft);
  mocks.getGpuSettings.mockReturnValueOnce(inventory.promise);
  mocks.checkGeometryModel.mockReturnValueOnce(model.promise);
  await act(async () => harness.current.refresh());
  expect(mocks.cancelGeometryCapability).toHaveBeenCalledOnce();
  await act(async () => old.resolve(ready));
  await act(async () => model.resolve(healthy));
  expect(harness.current.readyFor(draft, deviceSelection(devices[0]))).toBe(false);
  expect(mocks.checkGeometryCapabilities).toHaveBeenCalledOnce();
  const second = { ...draft, gpuSelection: deviceSelection(devices[1]) };
  await harness.show(second);
  expect(mocks.checkGeometryCapabilities).toHaveBeenCalledOnce();
  await act(async () => inventory.resolve(harness.current.hardware!));
  expect(mocks.checkGeometryCapabilities.mock.calls).toEqual([[deviceSelection(devices[0]), false], [second.gpuSelection, false]]);
  expect(harness.current.readyFor(second, second.gpuSelection)).toBe(true);
  expect(harness.current.readyFor(draft, deviceSelection(devices[0]))).toBe(false);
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
  expect(mocks.checkGeometryCapabilities).toHaveBeenCalledTimes(2);
  await act(async () => harness.current.refresh());
  expect(harness.current.readyFor(second, second.gpuSelection)).toBe(false);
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
  const normals = deferred<GeometryCapabilityViews["normalsOnly"]>();
  mocks.checkGeometryCapability.mockReturnValueOnce(normals.promise);
  await harness.show(masked);
  await harness.show({ ...masked, id: "another-draft" });
  expect(mocks.checkGeometryCapability).toHaveBeenCalledExactlyOnceWith(gpu, true, false);
  expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
  await act(async () => normals.resolve(ready.normalsOnly));
  expect(harness.current.selectedCapability?.views).toEqual({ normalsOnly: ready.normalsOnly });
  expect(harness.current.readyFor(masked, gpu)).toBe(true);
  expect(harness.current.readyFor(cleared, gpu)).toBe(false);
  expect(harness.current.readyFor(foreground, gpu)).toBe(false);
  const full = deferred<GeometryCapabilityViews>();
  mocks.checkGeometryCapabilities.mockReturnValueOnce(full.promise);
  await harness.show(foreground);
  expect(mocks.checkGeometryCapabilities).toHaveBeenCalledExactlyOnceWith(gpu, false);
  expect(harness.current.capability).toBeNull();
  expect(harness.current.selectedCapability?.checking).toBe(true);
  await act(async () => full.resolve(ready));
  expect(harness.current.readyFor(foreground, gpu)).toBe(true);
  await harness.show(cleared);
  expect(harness.current.readyFor(cleared, gpu)).toBe(true);
  expect(mocks.checkGeometryCapabilities).toHaveBeenCalledOnce();
  await harness.show(masked);
  expect(mocks.checkGeometryCapability).toHaveBeenCalledOnce();
  expect(harness.current.capability).toEqual(ready.normalsOnly);
});

it("applies the same foreground and background distinction to imported COLMAP views", () => {
  const draft = createGenerationDraft(1);
  const alpha = { kind: "sourceAlpha" } as const;
  for (const background of [null, alpha]) {
    const input = { model: "sparse", images: "images", masks: { foreground: alpha, background } };
    expect(normalsOnly({ ...draft, inputs: { mode: "colmap", input } })).toBe(!!background);
  }
});

it("interrupts a full check on switching to alpha and never caches a cancelled normals check", async () => {
  const draft = createGenerationDraft(1);
  const alpha = { ...draft, imageSequence: { hasAlpha: true, width: 100, height: 80, imageCount: 30, requiresLargeSequenceConfirmation: false } };
  const full = deferred<GeometryCapabilityViews>();
  const normals = deferred<GeometryCapabilityViews["normalsOnly"]>();
  mocks.checkGeometryCapabilities.mockReturnValueOnce(full.promise);
  mocks.checkGeometryCapability.mockReturnValueOnce(normals.promise);
  const harness = hardwareHarness();
  await harness.show(draft);
  await harness.show(alpha);
  expect(mocks.cancelGeometryCapability).toHaveBeenCalledOnce();
  await act(async () => full.resolve(ready));
  expect(harness.current.selectedCapability?.views).toBeNull();
  expect(mocks.checkGeometryCapability).toHaveBeenCalledOnce();
  await harness.show(alpha, false);
  expect(mocks.cancelGeometryCapability).toHaveBeenCalledTimes(2);
  await act(async () => normals.resolve(unavailable.normalsOnly));
  expect(harness.current.selectedCapability?.views).toBeNull();
  await harness.show(alpha);
  expect(mocks.checkGeometryCapability).toHaveBeenCalledTimes(2);
  expect(harness.current.readyFor(draft, deviceSelection(devices[0]))).toBe(false);
  expect(harness.current.readyFor(alpha, deviceSelection(devices[0]))).toBe(true);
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
  const late = deferred<GeometryCapabilityViews>();
  mocks.checkGeometryCapabilities.mockReturnValueOnce(late.promise);
  await harness.show(draft);
  await act(async () => root.render(null));
  await act(async () => late.resolve(ready));
  expect(mocks.cancelGeometryCapability).toHaveBeenCalledOnce();
  expect(harness.current.readyFor(draft, deviceSelection(devices[0]))).toBe(false);
});

it("holds transport failures until retry, shares an active refresh and keeps inference evidence separate", async () => {
  const gpu = deviceSelection(devices[0]);
  const draft = createGenerationDraft(1);
  const alpha = { ...draft, imageSequence: { hasAlpha: true, width: 100, height: 80, imageCount: 30, requiresLargeSequenceConfirmation: false } };
  const harness = hardwareHarness();
  const retry = deferred<GeometryCapabilityViews>();
  mocks.checkGeometryCapabilities.mockRejectedValueOnce(new Error("ipc")).mockReturnValueOnce(retry.promise);
  await harness.show(alpha);
  await harness.show(draft);
  await harness.show(draft, false);
  await harness.show(draft);
  expect(harness.current.capability).toEqual({ state: "unavailable", reason: null });
  expect(harness.current.readyFor(alpha, gpu)).toBe(true);
  expect(harness.current.readyFor(draft, gpu)).toBe(false);
  expect(mocks.checkGeometryCapabilities).toHaveBeenCalledOnce();
  await act(async () => harness.current.refresh());
  await act(async () => harness.current.refresh());
  expect(mocks.checkGeometryModel.mock.calls).toEqual([[false], [true]]);
  expect(mocks.checkGeometryCapabilities.mock.calls).toEqual([[gpu, false], [gpu, true]]);
  expect(mocks.cancelGeometryCapability).not.toHaveBeenCalled();
  await act(async () => retry.resolve(ready));
  expect(harness.current.readyFor(draft, gpu)).toBe(true);
});

it("does not let a late result from an old adapter enable the selected adapter",async()=>{
  let oldResult!: (value:GeometryCapabilityViews)=>void;
  let selectedResult!: (value:GeometryCapabilityViews)=>void;
  mocks.checkGeometryCapabilities.mockImplementation((selection:{localDeviceId:string})=>new Promise<GeometryCapabilityViews>(resolve=>{
    if(selection.localDeviceId==="gpu0")oldResult=resolve;else selectedResult=resolve;
  }));
  const draft=createGenerationDraft(1);
  function Harness({index,active=true}:{index:number;active?:boolean}){
    const h=useStartupHardware({...draft,gpuSelection:deviceSelection(devices[index])},active,false);
    return <output>{h.selection?.localDeviceId}:{h.capability?.state??"checking"}</output>;
  }
  await act(async()=>root.render(<Harness index={0}/>));
  expect(container.textContent).toBe("gpu0:checking");
  await act(async()=>root.render(<Harness index={1}/>));
  expect(mocks.cancelGeometryCapability).toHaveBeenCalledTimes(1);
  expect(container.textContent).toBe("gpu1:checking");
  // The old native request is cancelled/reaped before another is launched.
  await act(async()=>oldResult(ready));
  expect(container.textContent).toBe("gpu1:checking");
  await act(async()=>selectedResult(unavailable));
  expect(container.textContent).toBe("gpu1:unavailable");
  await act(async()=>root.render(<Harness index={1} active={false}/>));
  expect(mocks.checkGeometryCapabilities).toHaveBeenCalledTimes(2);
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

it("qualifies once at application startup without a draft and reuses both source modes", async () => {
  const draft = createGenerationDraft(1);
  const alphaDraft = {...draft, imageSequence:{imageCount:30,width:100,height:80,hasAlpha:true,requiresLargeSequenceConfirmation:false}};
  const paired: GeometryCapabilityViews = {
    full:{state:"timeout",reason:"timeout"},
    normalsOnly:{state:"cpu",reason:null},
  };
  mocks.checkGeometryCapabilities.mockResolvedValue(paired);
  let current!: ReturnType<typeof useGenerationHardware>;
  function Harness({selected, idle=true}:{selected: Parameters<typeof useGenerationHardware>[0]; idle?:boolean}) {
    current=useStartupHardware(selected,idle,false);
    return <output>{current.capability?.state}</output>;
  }
  await act(async()=>root.render(<Harness selected={null}/>));
  expect(mocks.checkEngines).toHaveBeenCalledTimes(1);
  expect(mocks.getGpuSettings).toHaveBeenCalledTimes(1);
  expect(mocks.checkGeometryCapabilities).toHaveBeenCalledTimes(1);
  expect(mocks.checkGeometryCapabilities).toHaveBeenCalledWith(deviceSelection(devices[0]),false);
  expect(current.checkingDevice?.views).toEqual(paired);
  await act(async()=>root.render(<Harness selected={draft}/>));
  expect(container.textContent).toBe("timeout");
  expect(current.readyFor(draft,deviceSelection(devices[0]))).toBe(false);
  await act(async()=>root.render(<Harness selected={alphaDraft}/>));
  expect(container.textContent).toBe("cpu");
  expect(current.readyFor(alphaDraft,deviceSelection(devices[0]))).toBe(true);
  // Preview/operation exclusion and switching sources do not evict a receipt.
  await act(async()=>root.render(<Harness selected={alphaDraft} idle={false}/>));
  await act(async()=>root.render(<Harness selected={draft}/>));
  expect(container.textContent).toBe("timeout");
  expect(mocks.checkGeometryCapabilities).toHaveBeenCalledTimes(1);
});

it("defers optional qualification during an existing run, caches a second adapter, and refreshes explicitly", async () => {
  const draft = createGenerationDraft(1);
  let current!: ReturnType<typeof useGenerationHardware>;
  function Harness({idle,index}:{idle:boolean;index:number}) {
    current=useStartupHardware({...draft,gpuSelection:deviceSelection(devices[index])},idle,false);
    return <output>{current.capability?.state}</output>;
  }
  await act(async()=>root.render(<Harness idle={false} index={0}/>));
  expect(mocks.checkEngines).toHaveBeenCalledTimes(1);
  expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
  await act(async()=>root.render(<Harness idle index={0}/>));
  expect(mocks.checkGeometryCapabilities).toHaveBeenCalledTimes(1);
  await act(async()=>root.render(<Harness idle index={1}/>));
  expect(mocks.checkGeometryCapabilities).toHaveBeenCalledTimes(2);
  await act(async()=>root.render(<Harness idle index={0}/>));
  expect(mocks.checkGeometryCapabilities).toHaveBeenCalledTimes(2);
  expect(container.textContent).toBe("gpu");
  await act(async()=>current.refresh());
  expect(mocks.getGpuSettings).toHaveBeenLastCalledWith(true);
  expect(mocks.checkGeometryCapabilities).toHaveBeenLastCalledWith(deviceSelection(devices[0]),true);
  expect(mocks.checkGeometryCapabilities).toHaveBeenCalledTimes(3);
  await act(async()=>root.render(<Harness idle index={1}/>));
  expect(mocks.checkGeometryCapabilities).toHaveBeenCalledTimes(3);
  expect(container.textContent).toBe("gpu");
});

it.each(["unavailable", "timeout"] as const)("keeps the %s result across busy and idle until explicit recheck", async state => {
  const now = vi.spyOn(Date, "now").mockReturnValue(1_000);
  try {
    const timeout = { state: "timeout", reason: "timeout" } as const;
    const failure = state === "timeout" ? { full: timeout, normalsOnly: timeout } : unavailable;
    mocks.checkGeometryCapabilities.mockResolvedValueOnce(failure).mockResolvedValueOnce(failure);
    const draft = createGenerationDraft(1);
    let current!: ReturnType<typeof useGenerationHardware>;
    function Harness({ idle }: { idle: boolean }) {
      current = useStartupHardware(draft, idle, false);
      return <output>{current.capability?.state}</output>;
    }
    const show = (idle: boolean) => act(async () => root.render(<Harness idle={idle} />));
    await show(true);
    await show(false);
    now.mockReturnValue(32_000);
    await show(true);
    expect(container.textContent).toBe(state);
    expect(mocks.checkGeometryCapabilities).toHaveBeenCalledTimes(1);
    // The user may retry immediately, even inside the new failure's cooldown.
    await act(async () => current.refresh());
    expect(container.textContent).toBe(state);
    await act(async () => current.refresh());
    expect(mocks.checkGeometryCapabilities).toHaveBeenCalledTimes(3);
    expect(mocks.checkGeometryCapabilities).toHaveBeenLastCalledWith(deviceSelection(devices[0]), true);
    expect(container.textContent).toBe("gpu");
  } finally { now.mockRestore(); }
});

it.each([["unavailable", 1_000], ["timeout", 30_000]] as const)("retries %s on switching back after the cooldown without polling or flushing the other card", async (state, delay) => {
  const now=vi.spyOn(Date,"now").mockReturnValue(1_000);
  try {
    const timeout={state:"timeout",reason:"timeout"} as const;
    mocks.checkGeometryCapabilities.mockResolvedValueOnce(state === "timeout" ? {full:timeout,normalsOnly:timeout} : unavailable);
    const draft=createGenerationDraft(1);
    function Harness({index}:{index:number}) {
      const h=useStartupHardware({...draft,gpuSelection:deviceSelection(devices[index])},true,false);
      return <output>{h.capability?.state}</output>;
    }
    const show=async(index:number)=>act(async()=>root.render(<Harness index={index}/>));
    await show(0); await show(1); await show(0);
    expect(container.textContent).toBe(state);
    now.mockReturnValue(1_001 + delay);
    expect(mocks.checkGeometryCapabilities).toHaveBeenCalledTimes(2);
    await show(1); await show(0);
    expect(container.textContent).toBe("gpu");
    expect(mocks.checkGeometryCapabilities).toHaveBeenCalledTimes(3);
    expect(mocks.checkGeometryCapabilities).toHaveBeenLastCalledWith(deviceSelection(devices[0]),false);
  } finally { now.mockRestore(); }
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
  expect(mocks.checkGeometryCapabilities).toHaveBeenCalledWith(deviceSelection(devices[1]),true);
});

it("uses the continuation device during startup and does not publish an interrupted result", async () => {
  let current!: ReturnType<typeof useGenerationHardware>;
  let finish!: (value: GeometryCapabilityViews)=>void;
  mocks.checkGeometryCapabilities.mockImplementationOnce(()=>new Promise(resolve=>{finish=resolve}));
  function Harness({idle}:{idle:boolean}) {
    current=useStartupHardware(null,idle,false,[deviceSelection(devices[1])]);
    return <output>{current.checkingDevice?.views?.full?.state}</output>;
  }
  await act(async()=>root.render(<Harness idle/>));
  expect(mocks.checkGeometryCapabilities).toHaveBeenCalledWith(deviceSelection(devices[1]),false);
  await act(async()=>root.render(<Harness idle={false}/>));
  await act(async()=>finish(unavailable));
  expect(current.capabilityFor(deviceSelection(devices[1]))?.views).toBeNull();
  await act(async()=>root.render(<Harness idle/>));
  expect(mocks.checkGeometryCapabilities).toHaveBeenCalledTimes(2);
  expect(container.textContent).toBe("gpu");
});

it("uses the saved alpha checkpoint to qualify only inference on the continuation GPU", async () => {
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
    settings: { defaultGpu: null, askOnMultipleGpus: true }, inventory: { devices, recommendedDeviceId: "gpu0" },
  }));
  expect(mocks.checkGeometryCapability).toHaveBeenCalledWith(selection, true, false);
  expect(current.capabilityFor(selection)?.views).toEqual({ normalsOnly: ready.normalsOnly });

  await act(async () => root.render(<History task={{ ...saved, revision: 2, elapsed_ms: 2000 }} />));
  expect(mocks.getProjectTaskDetail).toHaveBeenCalledWith("saved-project");
  expect(mocks.getProjectTaskDetail).toHaveBeenCalledTimes(1);
  expect(mocks.checkGeometryCapability).toHaveBeenCalledTimes(1);
  expect(mocks.checkGeometryCapabilities).not.toHaveBeenCalled();
  expect(current.capabilityFor(selection)?.views).toEqual({ normalsOnly: ready.normalsOnly });
});
