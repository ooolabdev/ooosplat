// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { LanguageProvider, localizePipelineMessage } from '../i18n';
import { assignMaterialMask, effectiveMaterialMasks, maskSourceKey, MaterialMaskSelectors } from './MaterialMaskSelectors';
import { assignAiMask, maskSelectionIssue, maskSelectionReady } from '../lib/materialMasks';
import type { MaskRecipe, MaskSource, MaterialMasks } from '../types/inputs';
import { viewportDropdownPlacement } from './useViewportDropdown';

const external = (name: string): MaskSource => ({
    kind: 'external', source: { kind: 'imageFolder', path: 'E:/masks/' + name },
});

// Exercise the selection and save boundary without starting a native preview.
vi.mock('./MaskEditor', () => ({
    MaskEditor: ({ role, onSave }: { role: string; onSave: (recipe: MaskRecipe) => void }) =>
        <button data-test-editor={role} onClick={() => onSave({
            version: 1, target: 'person', positive: [], negative: [], bounds: null, strokes: [],
        })} />,
}));

describe('per-material mask role controls', () => {
    let host: HTMLDivElement;
    let root: Root;
    beforeEach(() => {
        (globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
        localStorage.setItem('ooo-splat-language', 'zh-CN');
        host = document.createElement('div');
        document.body.append(host);
        root = createRoot(host);
    });
    afterEach(async () => {
        await act(async () => root.unmount());
        host.remove();
        localStorage.clear();
    });

    const openCustom = () => act(async () => host.querySelector<HTMLButtonElement>('.mask-custom-entry')!.click());
    const complete = () => act(async () => document.querySelector<HTMLButtonElement>('.custom-mask-editor .mask-accept')!.click());
    const controls = () => [...document.querySelectorAll<HTMLButtonElement>('.material-mask-trigger')];
    const menu = () => document.body.querySelector<HTMLElement>('.material-mask-menu');
    const options = () => [...menu()!.querySelectorAll<HTMLElement>('[role=option]')];
    const open = async (field: HTMLButtonElement) => {
        await act(async () => field.click());
        expect(field.getAttribute('aria-expanded')).toBe('true');
        expect(menu()).not.toBeNull();
    };
    const change = async (field: HTMLButtonElement, value: string) => {
        await open(field);
        const option = options().find(option => option.dataset.maskKey === value);
        expect(option).toBeDefined();
        await act(async () => option!.click());
        expect(menu()).toBeNull();
    };
    const key = async (field: HTMLButtonElement, key: string) => act(async () => {
        field.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
    });

    it('retains legacy alpha default and moves a source to the other role without discarding a distinct source', () => {
        const both: MaterialMasks = { background: { kind: 'sourceAlpha' }, foreground: external('foreground') };
        expect(effectiveMaterialMasks(undefined, true)).toEqual({ background: { kind: 'sourceAlpha' }, foreground: null });
        expect(effectiveMaterialMasks(undefined, false)).toEqual({ background: null, foreground: null });
        expect(effectiveMaterialMasks(undefined, undefined)).toBeUndefined();
        expect(effectiveMaterialMasks(undefined, null)).toBeUndefined();
        expect(assignMaterialMask(both, 'foreground', { kind: 'sourceAlpha' })).toEqual({
            background: null, foreground: { kind: 'sourceAlpha' },
        });
        expect(assignMaterialMask(both, 'background', external('background'))).toEqual({
            background: external('background'), foreground: external('foreground'),
        });
    });

    it('moves inverted presets to the free role and reverses frame targets without reversing brush strokes', () => {
        const target = { target: 'person', positive: [], negative: [], bounds: null };
        const recipe: MaskRecipe = {
            ...target, version: 1, inverted: true,
            overrides: [{ ...target, frame: 3, inverted: true }, { ...target, frame: 9 }],
            strokes: [{ frame: 3, keep: true, radius: 150, points: [[3000, 4000]] }],
        };
        const empty = { foreground: null, background: null };
        const moved = { ...recipe, inverted: false, overrides: [
            { ...target, frame: 3, inverted: false }, { ...target, frame: 9, inverted: true },
        ] };
        expect(assignAiMask(empty, 'background', recipe)).toEqual({
            background: null, foreground: { kind: 'ai', recipe: moved },
        });
        const subject = { ...recipe, automatic: true, target: null };
        expect(assignAiMask(empty, 'foreground', subject)).toEqual({
            background: { kind: 'ai', recipe: { ...moved, automatic: true, target: null } }, foreground: null,
        });
        expect(recipe.overrides?.map(view => view.inverted)).toEqual([true, undefined]);
        expect(recipe.strokes[0].keep).toBe(true);
    });

    it('preserves a custom layer when moving the inverted preset and leaves manual targets in place', () => {
        const recipe: MaskRecipe = {
            version: 1, target: 'person', inverted: true, positive: [], negative: [], bounds: null, strokes: [],
        };
        const foreground = external('reserved');
        expect(assignAiMask({ foreground, background: null }, 'background', recipe)).toEqual({
            foreground: {kind:'combined', custom:foreground, recipe:{...recipe,inverted:false}}, background:null,
        });
        const manual: MaskRecipe = { ...recipe, target: null, positive: [[2000, 3000]] };
        expect(assignAiMask({ foreground: null, background: null }, 'foreground', manual)).toEqual({
            foreground: { kind: 'ai', recipe: manual }, background: null,
        });
    });

    it('saves AI and a custom source in either order and removes each independently', () => {
        const recipe: MaskRecipe = {version:1, target:'sky', positive:[],negative:[],bounds:null,strokes:[]};
        const empty = {background:null, foreground:null};
        const source = { ...external('clouds'), identity:'original' } as MaskSource;
        const first=assignAiMask(empty,'foreground',recipe);
        const second=assignMaterialMask(empty,'foreground',source);
        const both=assignAiMask(second,'foreground',recipe);
        expect(both).toEqual(assignMaterialMask(first,'foreground',source));
        expect(both.foreground).toEqual({kind:'combined',custom:source,recipe});
        expect(assignMaterialMask(both,'foreground',null)).toEqual(first);
        expect(assignAiMask(both,'foreground',null)).toEqual(second);
        expect(assignMaterialMask(both,'background',source)).toEqual({...first,background:source});
        expect(maskSelectionReady(both,both)).toBe(true);
        const replaced=assignMaterialMask(both,'foreground',{kind:'external',
            source:{kind:'imageFolder',path:'E:/masks/clouds'},identity:'replacement'});
        expect(maskSelectionIssue(both,replaced)).toBe('inputs.maskChanged');
        expect(maskSelectionReady(both,first)).toBe(false);
    });

    it('offers only current bindings with plain-text add actions and preserves the controlled value if adding is cancelled', async () => {
        const added = vi.fn();
        const selected = vi.fn();
        const render = (saved?: MaterialMasks) => act(async () => root.render(<LanguageProvider><MaterialMaskSelectors
            sourceHasAlpha saved={saved} onAdd={added} onChange={selected} /></LanguageProvider>));
        await render();
        await openCustom();
        const [background, foreground] = controls();
        expect(background.value).toBe('source-alpha');
        expect(foreground.value).toBe('none');
        await open(background);
        expect(menu()?.parentElement).toBe(document.querySelector('.custom-mask-editor'));
        expect(options().map(option => option.textContent)).toEqual([
            '无', '本素材透明通道', '添加文件', '添加文件夹',
        ]);
        expect(menu()?.textContent).not.toContain('新增');
        expect(options().filter(option => option.dataset.maskKey?.startsWith('add-')).every(option => !option.querySelector('svg'))).toBe(true);
        expect(options().find(option => option.getAttribute('aria-selected') === 'true')?.dataset.maskKey).toBe('source-alpha');
        expect(options().find(option => option.getAttribute('aria-selected') === 'true')?.querySelector('.material-mask-check svg')).not.toBeNull();
        await act(async () => background.click());
        await change(foreground, 'add-folder');
        expect(added).toHaveBeenCalledWith('foreground', true, undefined);
        expect(selected).not.toHaveBeenCalled();
        expect(foreground.value).toBe('none');
        await change(foreground, 'source-alpha');
        expect(selected).not.toHaveBeenCalled();
        await complete();
        expect(selected).toHaveBeenCalledWith({ background: null, foreground: { kind: 'sourceAlpha' } });
        await render({ background: external('bg'), foreground: external('fg') });
        await openCustom();
        await open(controls()[0]);
        expect(options().map(option => option.textContent)).toEqual(['无', '本素材透明通道', 'bg', 'fg', '添加文件', '添加文件夹']);
        await act(async () => controls()[0].click());
        await change(controls()[1], maskSourceKey(external('bg')));
        await complete();
        const moved = { background: null, foreground: external('bg') };
        expect(selected).toHaveBeenLastCalledWith(moved);
        await render(moved);
        await openCustom();
        await open(controls()[0]);
        expect(options().map(option => option.textContent)).toEqual(['无', '本素材透明通道', 'bg', '添加文件', '添加文件夹']);
        await act(async () => controls()[0].click());
        await complete();
        await render({ background: null, foreground: null });
        await openCustom();
        await open(controls()[1]);
        expect(options().map(option => option.textContent)).toEqual(['无', '本素材透明通道', '添加文件', '添加文件夹']);
    });

    it('opens AI actions for inspected inputs and keeps saved AI masks read-only in history', async () => {
        const material = { source: { kind: 'video' as const, path: 'clip.mp4' }, identity: 'clip', count: 2, panorama:true };
        const onChange = vi.fn();
        const render = (saved?: MaterialMasks, readOnly = false) => act(async () => root.render(
            <LanguageProvider><MaterialMaskSelectors material={material} sourceHasAlpha saved={saved}
                readOnly={readOnly} onChange={onChange} /></LanguageProvider>));
        await render();
        expect(controls()).toHaveLength(0);
        expect(host.querySelector('.mask-ai-entry')?.textContent).toBe('AI 消除');
        await act(async () => host.querySelector<HTMLButtonElement>('.mask-ai-entry')!.click());
        expect(onChange).not.toHaveBeenCalled();
        await act(async () => host.querySelector<HTMLButtonElement>('[data-test-editor="foreground"]')!.click());
        const saved: MaterialMasks = { background: { kind: 'sourceAlpha' }, foreground: {
            kind: 'ai', recipe: { version: 1, target: 'person', positive: [], negative: [], bounds: null, strokes: [] },
        } };
        expect(onChange).toHaveBeenCalledWith(saved);
        await render(saved);
        expect(host.querySelectorAll('.mask-ai-entry [aria-label]')).toHaveLength(1);
        await render(saved, true);
        expect(controls()[1].querySelector('.material-mask-value')?.textContent).toBe('AI 消除');
        expect(controls()[1].disabled).toBe(true);
        expect(host.querySelector('.mask-ai-entry')).toBeNull();
        await act(async () => controls()[1].click());
        expect(menu()).toBeNull();
        expect(host.querySelector('[data-test-editor]')).toBeNull();
        expect(onChange).toHaveBeenCalledOnce();
    });

    it('rejects a previous inspection when a prompt or frame correction changes', () => {
        const recipe: MaskRecipe = { version: 1, target: null, positive: [[5000, 5000]], negative: [], bounds: null,
            strokes: [{ frame: 1, keep: true, radius: 100, points: [[2500, 7500]] }] };
        const masks = (r: MaskRecipe): MaterialMasks => ({ background: { kind: 'ai', recipe: r }, foreground: null });
        const frozen = masks(recipe);
        expect(maskSelectionReady(masks(structuredClone(recipe)), frozen)).toBe(true);
        const changes: Partial<MaskRecipe>[] = [
            { positive: [[5000, 5001]] }, { negative: [[0, 100]] }, { bounds: [0, 0, 9000, 9000] },
            { target: 'person', positive: [] },
            { strokes: [{ ...recipe.strokes[0], frame: 0 }] }, { strokes: [{ ...recipe.strokes[0], keep: false }] },
            { strokes: [{ ...recipe.strokes[0], radius: 101 }] }, { strokes: [{ ...recipe.strokes[0], points: [[1, 1]] }] },
        ];
        for (const change of changes) {
            const edited = masks({ ...recipe, ...change });
            expect(maskSelectionIssue(edited, frozen)).toBe('inputs.maskPairing');
            expect(maskSelectionReady(edited, frozen)).toBe(false);
        }
        const person: MaskRecipe = { ...recipe, target: 'person', positive: [] };
        expect(maskSelectionReady(masks(person), masks({ ...person, panorama: false, shadows: false }))).toBe(true);
        expect(maskSelectionReady(masks(person), masks({ ...person, panorama: true }))).toBe(false);
        expect(maskSelectionReady(masks(person), masks({ ...person, shadows: true }))).toBe(false);
    });

    it('keeps historical values read-only and attaches both explanations to focusable labels', async () => {
        const onAdd = vi.fn();
        await act(async () => root.render(<LanguageProvider><MaterialMaskSelectors
            saved={{ background: external('bg'), foreground: external('fg') }}
            readOnly onAdd={onAdd} /></LanguageProvider>));
        expect(controls().every(control => control.disabled)).toBe(true);
        await act(async () => controls()[0].click());
        expect(menu()).toBeNull();
        expect(controls().map(control => control.querySelector('.material-mask-value')?.textContent)).toEqual(['bg', 'fg']);
        const labels = [...host.querySelectorAll('label')];
        expect(labels.every(label => label.tabIndex === 0 && label.classList.contains('capture-help'))).toBe(true);
        expect(labels[0].querySelector('[role=tooltip]')?.textContent).toBe('将遮罩区域按透明背景处理。 黑色为遮罩区域，白色为保留区域。');
        expect(labels[1].querySelector('[role=tooltip]')?.textContent).toBe('训练时忽略遮罩区域，不要求这些区域变透明。 黑色为遮罩区域，白色为保留区域。');
        expect(host.querySelector('.material-mask-selectors')?.textContent).not.toContain('反转遮罩');
    });

    it('keeps unknown history unknown and does not offer a nonexistent source alpha', async () => {
        await act(async () => root.render(<LanguageProvider><MaterialMaskSelectors readOnly /></LanguageProvider>));
        expect(controls().map(control => control.value)).toEqual(['unknown', 'unknown']);
        await act(async () => root.render(<LanguageProvider><MaterialMaskSelectors sourceHasAlpha={false} onChange={vi.fn()} /></LanguageProvider>));
        await openCustom();
        expect(controls().map(control => control.value)).toEqual(['none', 'none']);
        await open(controls()[0]);
        expect(options().map(option => option.dataset.maskKey)).not.toContain('source-alpha');
    });

    it('supports keyboard selection and closes when focus, visibility or editability changes', async () => {
        const onAdd = vi.fn();
        const onChange = vi.fn();
        const render = (disabled = false) => act(async () => root.render(<LanguageProvider><MaterialMaskSelectors
            sourceHasAlpha disabled={disabled} onAdd={onAdd} onChange={onChange} /></LanguageProvider>));
        await render();
        await openCustom();
        const background = controls()[0];
        await key(background, 'ArrowDown');
        expect(menu()).not.toBeNull();
        await key(background, 'Home');
        expect(document.getElementById(background.getAttribute('aria-activedescendant')!)?.dataset.maskKey).toBe('none');
        await key(background, 'Enter');
        expect(onChange).not.toHaveBeenCalled();
        expect(background.value).toBe('none');
        expect(menu()).toBeNull();
        await key(background, ' ');
        await key(background, 'End');
        await key(background, 'Enter');
        expect(onAdd).toHaveBeenCalledWith('background', true, undefined);
        expect(background.value).toBe('none');
        await open(background);
        await key(background, 'Escape');
        expect(menu()).toBeNull();
        await open(background);
        await act(async () => document.body.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true })));
        expect(menu()).toBeNull();
        await open(background);
        await act(async () => window.dispatchEvent(new Event('blur')));
        expect(menu()).toBeNull();
        await open(background);
        await render(true);
        expect(menu()).toBeNull();
        expect(document.querySelector('.custom-mask-editor')).toBeNull();
        expect(onChange).not.toHaveBeenCalled();
        await render();
        expect(menu()).toBeNull();
    });

    it('fits the shared popup into the viewport at enlarged UI scale', () => {
        const style = viewportDropdownPlacement({ left: 1000, top: 700, bottom: 742, width: 100 }, { width: 1100, height: 768 }, 1.4, 172);
        expect(style.width).toBeCloseTo(172);
        expect(Number(style.left) + Number(style.width) * 1.4).toBeCloseTo(1092);
        expect(style.transformOrigin).toBe('bottom left');
        expect(style.bottom).toBeGreaterThan(0);
    });

    it('uses the confirmed English validation wording', () => {
        expect(localizePipelineMessage('en', '外部进程执行失败：遮罩与素材无法一一对应，请检查文件名和分辨率。'))
            .toBe('Masks do not match the input images. Check filenames and dimensions.');
    });

    it('requires the exact explicit role and frozen identity before a draft becomes runnable', () => {
        const source = { kind: 'external' as const, source: { kind: 'video' as const, path: 'E:/masks/video.mp4' } };
        const request = { background: null, foreground: source };
        const frozen = { background: null, foreground: { ...source, identity: 'stamp' } };
        expect(maskSelectionIssue(request, frozen)).toBeNull();
        expect(maskSelectionReady(request, frozen)).toBe(false);
        expect(maskSelectionReady(frozen, frozen)).toBe(true);
        expect(maskSelectionIssue(frozen, { ...frozen, foreground: { ...source, identity: 'changed' } })).toBe('inputs.maskChanged');
        expect(maskSelectionIssue(frozen, { background: frozen.foreground, foreground: null })).toBe('inputs.maskPairing');
        expect(maskSelectionReady({ background: null, foreground: null }, undefined)).toBe(false);
        expect(maskSelectionReady(undefined, undefined)).toBe(true);
    });
});
