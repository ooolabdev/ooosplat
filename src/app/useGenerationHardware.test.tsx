// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { GeometryCapabilityStatus, GpuDeviceOption } from "../types/pipeline";
import { deviceSelection } from "../components/GenerationHardwarePanel";
import { createGenerationDraft } from "./taskWorkspace";
import { useGenerationHardware } from "./useGenerationHardware";

const mocks = vi.hoisted(() => ({
  getGpuSettings: vi.fn(), checkGeometryCapability: vi.fn(), cancelGeometryCapability: vi.fn(),
}));
vi.mock("../lib/backend", () => mocks);
const device = (id: string, index: number): GpuDeviceOption => ({
  localDeviceId:id,name:id,vendor:"NVIDIA",deviceKind:"discreteGpu",adapterIndex:index,
  totalMemoryMb:8192,driver:"test",colmapCompatible:true,colmapGpuIndex:index,recommended:index===0,
  selectionConfidence:"uniqueModel",duplicateModel:false,
});
const devices = [device("gpu0",0),device("gpu1",1)];
let container: HTMLDivElement, root: Root;
beforeEach(() => {
  (globalThis as typeof globalThis & {IS_REACT_ACT_ENVIRONMENT:boolean}).IS_REACT_ACT_ENVIRONMENT=true;
  mocks.getGpuSettings.mockReset().mockResolvedValue({settings:{defaultGpu:null,askOnMultipleGpus:true},inventory:{devices,recommendedDeviceId:"gpu0"}});
  mocks.checkGeometryCapability.mockReset();
  mocks.cancelGeometryCapability.mockReset().mockResolvedValue(undefined);
  container=document.createElement("div");document.body.append(container);root=createRoot(container);
});
afterEach(async()=>{await act(async()=>root.unmount());container.remove();});

it("does not let a late result from an old adapter enable the selected adapter",async()=>{
  let oldResult!: (value:GeometryCapabilityStatus)=>void;
  let selectedResult!: (value:GeometryCapabilityStatus)=>void;
  mocks.checkGeometryCapability.mockImplementation((selection:{localDeviceId:string})=>new Promise<GeometryCapabilityStatus>(resolve=>{
    if(selection.localDeviceId==="gpu0")oldResult=resolve;else selectedResult=resolve;
  }));
  const draft=createGenerationDraft(1);
  function Harness({index,active=true}:{index:number;active?:boolean}){
    const h=useGenerationHardware({...draft,gpuSelection:deviceSelection(devices[index])},active,false);
    return <output>{h.selection?.localDeviceId}:{h.capability?.state??"checking"}</output>;
  }
  await act(async()=>root.render(<Harness index={0}/>));
  expect(container.textContent).toBe("gpu0:checking");
  await act(async()=>root.render(<Harness index={1}/>));
  await act(async()=>selectedResult({state:"unavailable",reason:"device"}));
  expect(container.textContent).toBe("gpu1:unavailable");
  await act(async()=>oldResult({state:"gpu",reason:null}));
  expect(container.textContent).toBe("gpu1:unavailable");
  await act(async()=>root.render(<Harness index={1} active={false}/>));
  expect(mocks.cancelGeometryCapability).toHaveBeenCalled();
});

it("adopts a saved default immediately for new drafts without overwriting a chosen device", async () => {
  mocks.checkGeometryCapability.mockResolvedValue({state:"gpu",reason:null});
  const draft=createGenerationDraft(1);
  let current!: ReturnType<typeof useGenerationHardware>;
  function Harness() {
    current=useGenerationHardware(draft,false,true);
    return <output>{current.selection?.localDeviceId}</output>;
  }
  await act(async()=>root.render(<Harness/>));
  await act(async()=>current.adoptHardware({settings:{defaultGpu:deviceSelection(devices[1]),askOnMultipleGpus:true},inventory:{devices,recommendedDeviceId:"gpu0"}}));
  expect(current.selectionFor(createGenerationDraft(2))).toEqual(deviceSelection(devices[1]));
  expect(current.selectionFor({...draft,gpuSelection:deviceSelection(devices[0])})).toEqual(deviceSelection(devices[0]));
});
