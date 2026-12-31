import { expect,it,vi } from 'vitest';
import type { LensProjection } from '../lib/maskProjection';
import { RedOverlay, alignValidity, layerValidity, type MaskPixels } from './maskPainting';

function render(pixels:MaskPixels, locked:MaskPixels|undefined, lens?:LensProjection) {
  const data = new Uint8ClampedArray(16);
  const canvas = {width:4,height:1,getContext:()=>({
    createImageData:()=>({width:4,height:1,data}),putImageData:vi.fn(),
  })} as unknown as HTMLCanvasElement;
  const overlay=new RedOverlay(canvas,pixels,false,lens,[],locked);
  return {overlay, alpha:()=>[data[3],data[7],data[11],data[15]]};
}
const plane=(...values:number[]):MaskPixels=>({
  width:values.length,height:1,selected:Uint8Array.from(values),empty:false,
});

it('marks exclusion only and can never paint over a separately excluded pixel',()=>{
  const image=plane(255,0,0,255);
  const lock=plane(0,255);
  const {overlay,alpha}=render(image,lock);
  expect(alpha()).toEqual([143,143,143,0]);
  overlay.stroke({keep:true,radius:100,points:[[0,0],[10000,0]]});
  overlay.show();
  expect(alpha()).toEqual([143,143,0,0]);
  expect([...image.selected]).toEqual([255,0,0,255]);
  expect([...lock.selected]).toEqual([0,255]);
  expect([...alignValidity(plane(40,180),4,1)]).toEqual([40,40,180,180]);
});
it('shows each lens independently and never paints outside the physical lens',()=>{
  const image=plane(255,255);
  image.eyes=[Uint8Array.of(0,255),Uint8Array.of(255,0)];
  const lens={raster:()=>Int32Array.of(0,-1,0,1)} as unknown as LensProjection;
  const {alpha}=render(image,undefined,lens);
  expect(alpha()).toEqual([143,0,0,143]);
});
it('only applies the opposite layer’s corrections from this frame, preserving both raw predictions', () => {
  const raw = plane(255, 64, 0, 255);
  const valid = layerValidity(raw, true, [
    { frame: 31, keep:true, radius:100, points:[[0,0]] },
    { frame: 32, keep:false, radius:100, points:[[6667,0]] },
  ], 31);
  expect([...valid.selected]).toEqual([255, 191, 255, 0]);
  const active = plane(255, 255, 255, 255);
  const { alpha, overlay } = render(active, valid);
  expect(alpha()).toEqual([0, 36, 0, 143]);
  overlay.stroke({keep:true,radius:100,points:[[10000,0]]});
  overlay.show();
  expect(alpha()).toEqual([0, 36, 0, 143]);
  expect([...active.selected]).toEqual([255, 255, 255, 255]);
  expect([...raw.selected]).toEqual([255, 64, 0, 255]);
});
it('projects each locked eye independently even when the editable plane is flat', () => {
  const raw = plane(255, 255);
  raw.eyes = [Uint8Array.of(0,255), Uint8Array.of(255,0)];
  const lens = {raster:()=>Int32Array.of(0,1,0,1)} as unknown as LensProjection;
  const lock = layerValidity(raw, true, [], 0);
  expect(render(plane(255,255),lock,lens).alpha()).toEqual([0,143,143,0]);
  expect([...raw.eyes[0]]).toEqual([0,255]);
  expect([...raw.eyes[1]]).toEqual([255,0]);
});
