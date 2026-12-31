// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { LanguageProvider } from '../i18n';
import { aiLayer } from '../lib/materialMasks';
import type { MaskSource, MaterialMasks } from '../types/inputs';
import { MaskEditor, type PreviewSource } from './MaskEditor';

const api = vi.hoisted(() => ({ invoke: vi.fn(), confirm: vi.fn(), require: vi.fn(), ready: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: api.invoke, Channel: class {} }));
vi.mock('@tauri-apps/plugin-dialog', () => ({ confirm: api.confirm }));
vi.mock('../lib/maskModels', () => ({ requireMaskModels: api.require, maskModelsReady: api.ready, useMaskModels: () => ({}) }));

const material: PreviewSource = {
    source: { kind: 'video', path: 'clip.mp4' }, identity: 'clip', count: 31,
    frames: [0, 15, 30], panorama: true,
};
const saved = (): MaskSource => ({ kind: 'ai', recipe: {
    version: 1, target: 'person', positive: [], negative: [], bounds: null,
    strokes: [{ frame: 15, keep: true, radius: 120, points: [[5000, 5000]] }],
} });
const query = <T extends HTMLElement>(selector: string) => document.querySelector<T>('.mask-editor ' + selector)!;
const click = (selector: string) => act(async () => query<HTMLButtonElement>(selector).click());
const next = () => click('.mask-navigator button:last-child');
const requests = () => api.invoke.mock.calls.filter(([cmd]) => cmd === 'mask_preview').map(([, data]) => data.preview);

describe('local mask editor', () => {
    let root: Root;
    const save = vi.fn<(selection: MaterialMasks) => void>();
    const mount = async (source: MaskSource | null = null) => act(async () => root.render(
        <LanguageProvider><MaskEditor material={material} selection={{ foreground: source, background: null }}
            onClose={vi.fn()} onSave={save} /></LanguageProvider>));
    const dialog = HTMLDialogElement.prototype;
    const methods = ['showModal', 'close'] as const;
    const originals = methods.map(name => Object.getOwnPropertyDescriptor(dialog, name));

    beforeEach(() => {
        vi.resetAllMocks();
        vi.useFakeTimers();
        api.ready.mockResolvedValue(true);
        (globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
        localStorage.setItem('ooo-splat-language', 'zh-CN');
        for (const name of methods) Object.defineProperty(dialog, name, { configurable: true, value: vi.fn() });
        const canvas: { getContext(kind: '2d'): CanvasRenderingContext2D | null } = HTMLCanvasElement.prototype;
        vi.spyOn(canvas, 'getContext').mockReturnValue({
            drawImage: vi.fn(), putImageData: vi.fn(), beginPath: vi.fn(), arc: vi.fn(), fill: vi.fn(),
            moveTo: vi.fn(), lineTo: vi.fn(), stroke: vi.fn(), clearRect: vi.fn(), strokeRect: vi.fn(),
            createImageData: (w: number,h: number) => ({ width:w, height:h, data: new Uint8ClampedArray(w*h*4) }),
            getImageData: () => ({ data: new Uint8ClampedArray(32).fill(127) }),
        } as unknown as CanvasRenderingContext2D);
        vi.stubGlobal('createImageBitmap', vi.fn(async () => ({ width: 4, height: 2, close: vi.fn() })));
        api.invoke.mockResolvedValue(new ArrayBuffer(1));
        api.require.mockResolvedValue(true);
        api.confirm.mockResolvedValue(true);
        root = createRoot(document.createElement('div'));
    });
    afterEach(async () => {
        await act(async () => root.unmount());
        methods.forEach((key, i) => {
            const descriptor = originals[i];
            if (descriptor) Object.defineProperty(dialog, key, descriptor);
            else Reflect.deleteProperty(dialog, key);
        });
        vi.useRealTimers();
        vi.restoreAllMocks();
        vi.unstubAllGlobals();
        localStorage.clear();
    });

    const settle = () => act(async () => { await vi.advanceTimersByTimeAsync(500); });
    const choose = (value: string) => click('[data-mask-preset="' + value + '"]');
    const layer = (value: string) => click('[data-mask-role="' + value + '"]');
    it('keeps presets with their layer and only processes the sampled frames after an explicit choice', async () => {
        await mount();
        await settle();
        expect(requests().map(request => request.recipe)).toEqual([null]);
        expect([...document.querySelectorAll('.mask-presets button')].map(o => o.textContent))
          .toEqual(['去除人物及影子','去除天空','指定物体…']);
        await layer('background');
        expect(query('.mask-presets').textContent).toBe('保留主体');
        expect(query('.mask-query')).toBeNull();
        await layer('foreground');
        await choose('shadow');
        expect(query('.mask-batch').textContent).toBe('一键处理 3 帧');
        expect(query('.mask-tools').textContent).toContain('仅当前帧');
        expect(query('.mask-query')).toBeNull();
        await settle();
        expect(requests().map(r=>r.frame)).toEqual([0,0]);
        expect(requests()[1].recipe).toMatchObject({target:'person',panorama:true,shadows:true});
        expect(api.invoke.mock.calls.every(([cmd])=>cmd!=='mask_batch')).toBe(true);
        api.invoke.mockImplementation(async(cmd:string, data)=>{
            if(cmd==='mask_batch'){
                expect(data.request.frames).toEqual([0,15,30]);
                data.onProgress.onmessage({frame:0,review:false});
                return [15];
            }
            return new ArrayBuffer(1);
        });
        await click('.mask-batch');
        expect(query('.mask-batch').textContent).toContain('3/3');
        expect(save).not.toHaveBeenCalled();
        await next();
        await settle();
        expect(query('output').textContent).toContain('#15');
        expect(requests().at(-1).frame).toBe(15);
        await click('.mask-accept');
        expect(save).toHaveBeenCalledOnce();
        expect(aiLayer(save.mock.calls[0][0].foreground)).toMatchObject({target:'person',shadows:true,panorama:true});
    });

    it('keeps two recipes and independent frame undo stacks, without duplicate inference on layer switches', async () => {
        await mount();
        await choose('sky');
        await settle();
        await next();
        await settle();
        await click('button[aria-label="反选"]');
        await layer('background');
        expect(query('output').textContent).toContain('#15');
        expect(query<HTMLButtonElement>('button[aria-label="撤销"]').disabled).toBe(true);
        await choose('subject');
        await settle();
        expect(requests().at(-1)).toMatchObject({ foreground:false, frame:15, recipe:{ automatic:true } });
        const calls = requests().length;
        await layer('foreground');
        await settle();
        expect(requests()).toHaveLength(calls);
        expect(query('button[aria-label="反选"]').getAttribute('aria-pressed')).toBe('true');
        await click('.mask-accept');
        expect(save).toHaveBeenCalledTimes(1);
        const result = save.mock.calls[0][0];
        expect(aiLayer(result.foreground)).toMatchObject({ target:'sky', overrides:[expect.objectContaining({ frame:15, inverted:true })] });
        expect(aiLayer(result.background)).toMatchObject({ automatic:true, inverted:false, strokes:[] });
    });

    it('does not save a hidden incomplete target, and clears just the active draft layer', async () => {
        await mount();
        await choose('custom');
        await act(async () => {
            const input = query<HTMLInputElement>('.mask-query');
            Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, '123');
            input.dispatchEvent(new Event('input',{bubbles:true}));
        });
        await settle();
        expect(query('.mask-query').getAttribute('aria-invalid')).toBe('true');
        expect(requests().map(request => request.recipe)).toEqual([null]);
        await layer('background');
        await choose('subject');
        await settle();
        await click('.mask-merge input');
        expect(query<HTMLButtonElement>('.mask-accept').disabled).toBe(true);
        await layer('foreground');
        expect(query('.mask-query')).not.toBeNull();
        await click('.mask-clear');
        expect(save).not.toHaveBeenCalled();
        expect(query('.mask-query')).toBeNull();
        await click('.mask-accept');
        expect(save).toHaveBeenCalledWith({ background:{ kind:'ai', recipe:expect.objectContaining({automatic:true}) },foreground:null });
    });

    it('pauses and resumes on the exact remaining frame numbers and ignores late progress', async()=>{
        await mount();
        await choose('shadow');
        await settle();
        const runs: number[][]=[];
        let finish!:()=>void;
        api.invoke.mockImplementation((cmd:string, data)=>{
            if(cmd!=='mask_batch')return Promise.resolve(new ArrayBuffer(1));
            runs.push(data.request.frames);
            if(runs.length>1)return Promise.resolve([]);
            data.onProgress.onmessage({frame:0,review:false});
            return new Promise(resolve=>{finish=()=>{
                data.onProgress.onmessage({frame:15,review:false});
                resolve([]);
            };});
        });
        await click('.mask-batch');
        expect(query('.mask-batch').textContent).toContain('暂停 · 1/3');
        expect(query<HTMLButtonElement>('[data-mask-preset=sky]').disabled).toBe(true);
        expect(query<HTMLButtonElement>('[data-mask-role=background]').disabled).toBe(true);
        await click('.mask-batch');
        await act(async()=>finish());
        expect(query('.mask-batch').textContent).toBe('继续 · 1/3');
        expect(api.invoke).toHaveBeenCalledWith('cancel_mask_preview',{id:expect.any(String)});
        await click('.mask-batch');
        expect(runs).toEqual([[0,15,30],[15,30]]);
        expect(query('.mask-batch').textContent).toBe('已处理 3/3');
        await choose('sky');
        expect(query('.mask-batch').textContent).toBe('一键处理 3 帧');
    });

    it('cancels an old request and cannot apply its late mask after a frame change', async () => {
        await mount();
        await choose('shadow');
        let resolve!: (bytes: ArrayBuffer) => void;
        api.invoke.mockReturnValueOnce(new Promise<ArrayBuffer>(done => { resolve = done; }));
        await settle();
        const old = requests().at(-1);
        expect(old.recipe.target).toBe('person');
        await next();
        expect(api.invoke).toHaveBeenCalledWith('cancel_mask_preview', { id: old.id });
        expect(requests().at(-1).frame).toBe(15);
        const close = vi.fn();
        vi.mocked(createImageBitmap).mockResolvedValueOnce({ width: 4, height: 2, close });
        await act(async () => resolve(new ArrayBuffer(1)));
        expect(close).toHaveBeenCalledOnce();
        expect(query<HTMLButtonElement>('.mask-accept').disabled).toBe(true);
        expect(save).not.toHaveBeenCalled();
        await next();
        await settle();
        expect(requests().at(-1).frame).toBe(30);
        expect(query<HTMLButtonElement>('.mask-accept').disabled).toBe(false);
    });

    it('never downloads on open or overwrites a choice if installation is declined',async()=>{
        api.ready.mockResolvedValue(false);
        api.require.mockResolvedValue(false);
        const original=saved();
        await mount(original);
        await settle();
        expect(api.require).not.toHaveBeenCalled();
        await click('.mask-generate');
        expect(api.require).toHaveBeenCalledWith(true);
        expect(requests().map(r=>r.recipe)).toEqual([null]);
        expect(query<HTMLButtonElement>('.mask-accept').disabled).toBe(true);
        expect(save).not.toHaveBeenCalled();
        expect(original).toEqual(saved());
    });

    it('keeps a brushed frame under its own old prompt when changing the preset',async()=>{
        const original=saved();
        await mount(original);
        await choose('custom');
        const input=query<HTMLInputElement>('.mask-query');
        await act(async()=>{
            Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value')!.set!.call(input,'shoe');
            input.dispatchEvent(new Event('input',{bubbles:true}));
        });
        await settle();
        expect(requests().at(-1).recipe).toMatchObject({target:'shoe',shadows:false,panorama:false});
        await click('.mask-accept');
        const result=aiLayer(save.mock.calls[0][0].foreground)!;
        expect(result.strokes.map(s=>s.frame)).toEqual([15]);
        expect(result.overrides).toEqual([expect.objectContaining({frame:15,target:'person',shadows:false})]);
        expect(original).toEqual(saved());
    });

    it('inverts only the current frame and its strokes; undo and redo never jump between views',async()=>{
        const original=saved();
        await mount(original);
        await next();
        await settle();
        const n=requests().length;
        await click('button[aria-label="反选"]');
        expect(requests().length).toBe(n);
        await next();
        expect(query<HTMLButtonElement>('button[aria-label="撤销"]').disabled).toBe(true);
        await click('.mask-navigator button:first-child');
        await click('button[aria-label="撤销"]');
        expect(query('button[aria-label="反选"]').getAttribute('aria-pressed')).toBe('false');
        await click('button[aria-label="重做"]');
        await click('.mask-accept');
        const result=aiLayer(save.mock.calls[0][0].foreground)!;
        expect(result.inverted).toBe(false);
        expect(result.overrides).toEqual([expect.objectContaining({frame:15,inverted:true})]);
        expect(result.strokes.map(s=>[s.frame,s.keep])).toEqual([[15,false]]);
        expect(original).toEqual(saved());
    });

    it('reuses a recently displayed frame and only loads a model on request', async () => {
        await mount();
        await next();
        await click('.mask-navigator button:first-child');
        expect(requests().map(r => r.frame)).toEqual([0, 15]);
        expect(api.require).not.toHaveBeenCalled();
    });

    it('switches between combined and AI preview without saving or asking for another prediction', async()=>{
        const old=saved();
        if (old.kind!=='ai') throw new Error('unexpected fixture');
        const combined: MaskSource={kind:'combined',custom:{kind:'sourceAlpha'},recipe:old.recipe};
        await act(async()=>root.render(<LanguageProvider>
            <MaskEditor material={material}
                selection={{foreground:combined,background:null}} onClose={vi.fn()} onSave={save}/>
        </LanguageProvider>));
        await settle();
        const custom=api.invoke.mock.calls.filter(([cmd])=>cmd==='mask_custom_preview');
        expect(custom).toHaveLength(1);
        expect(custom[0][1].preview.masks).toEqual({foreground:{kind:'sourceAlpha'},background:null});
        const toggle=query<HTMLInputElement>('.mask-merge input');
        expect(toggle.checked).toBe(true);
        await act(async()=>toggle.click());
        expect(toggle.checked).toBe(false);
        await act(async()=>toggle.click());
        expect(toggle.checked).toBe(true);
        expect(requests()).toHaveLength(2);
        expect(save).not.toHaveBeenCalled();
        await click('.mask-clear');
        expect(save).not.toHaveBeenCalled();
        await click('.mask-accept');
        expect(save).toHaveBeenCalledWith({foreground: {kind: 'sourceAlpha'}, background: null});
    });
});
