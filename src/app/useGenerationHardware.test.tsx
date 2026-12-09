// @vitest-environment jsdom
import { act, useEffect } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { GeometryCapabilityViews, GpuDeviceOption } from "../types/pipeline";
import { deviceSelection } from "../components/GenerationHardwarePanel";
import { createGenerationDraft } from "./taskWorkspace";
import { useGenerationHardware } from "./useGenerationHardware";

const mocks = vi.hoisted(() => ({
  checkEngines: vi.fn(), getGpuSettings: vi.fn(), checkGeometryCapabilities: vi.fn(), cancelGeometryCapability: vi.fn(),
}));
vi.mock("../lib/backend", () => mocks);
const device = (id: string, index: number): GpuDeviceOption => ({
  localDeviceId:id,name:id,vendor:"NVIDIA",deviceKind:"discreteGpu",adapterIndex:index,
  totalMemoryMb:8192,driver:"test",colmapCompatible:true,colmapGpuIndex:index,recommended:index===0,
  selectionConfidence:"uniqueModel",duplicateModel:false,
});
const devices = [device("gpu0",0),device("gpu1",1)];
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
  mocks.getGpuSettings.mockReset().mockResolvedValue({settings:{defaultGpu:null,askOnMultipleGpus:true},inventory:{devices,recommendedDeviceId:"gpu0"}});
  mocks.checkGeometryCapabilities.mockReset().mockResolvedValue(ready);
  mocks.cancelGeometryCapability.mockReset().mockResolvedValue(undefined);
  container=document.createElement("div");document.body.append(container);root=createRoot(container);
});
afterEach(async()=>{await act(async()=>root.unmount());container.remove();});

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
});

it("uses the continuation device during startup and does not publish an interrupted result", async () => {
  let current!: ReturnType<typeof useGenerationHardware>;
  let finish!: (value: GeometryCapabilityViews)=>void;
  mocks.checkGeometryCapabilities.mockImplementationOnce(()=>new Promise(resolve=>{finish=resolve}));
  function Harness({idle}:{idle:boolean}) {
    current=useStartupHardware(null,idle,false,[deviceSelection(devices[1])]);
    return <output>{current.checkingDevice?.views?.full.state}</output>;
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
