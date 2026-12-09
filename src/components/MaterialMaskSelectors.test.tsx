// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { LanguageProvider, localizePipelineMessage } from '../i18n';
import { assignMaterialMask, effectiveMaterialMasks, maskSourceKey, MaterialMaskSelectors } from './MaterialMaskSelectors';
import { maskSelectionIssue, maskSelectionReady } from '../lib/materialMasks';
import type { MaskSource, MaterialMasks } from '../types/inputs';
import { viewportDropdownPlacement } from './useViewportDropdown';

const external = (name: string): MaskSource => ({
    kind: 'external', source: { kind: 'imageFolder', path: 'E:/masks/' + name },
});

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

    const controls = () => [...host.querySelectorAll<HTMLButtonElement>('.material-mask-trigger')];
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

    it('offers only current bindings with plain-text add actions and preserves the controlled value if adding is cancelled', async () => {
        const added = vi.fn();
        const selected = vi.fn();
        const render = (saved?: MaterialMasks) => act(async () => root.render(<LanguageProvider><MaterialMaskSelectors
            sourceHasAlpha saved={saved} onAdd={added} onChange={selected} /></LanguageProvider>));
        await render();
        const [background, foreground] = controls();
        expect(background.value).toBe('source-alpha');
        expect(foreground.value).toBe('none');
        await open(background);
        expect(menu()?.parentElement).toBe(document.body);
        expect(options().map(option => option.textContent)).toEqual([
            '无', '本素材透明通道', '添加文件', '添加文件夹',
        ]);
        expect(menu()?.textContent).not.toContain('新增');
        expect(options().filter(option => option.dataset.maskKey?.startsWith('add-')).every(option => !option.querySelector('svg'))).toBe(true);
        expect(options().find(option => option.getAttribute('aria-selected') === 'true')?.dataset.maskKey).toBe('source-alpha');
        expect(options().find(option => option.getAttribute('aria-selected') === 'true')?.querySelector('.material-mask-check svg')).not.toBeNull();
        await act(async () => background.click());
        await change(foreground, 'add-folder');
        expect(added).toHaveBeenCalledWith('foreground', true);
        expect(selected).not.toHaveBeenCalled();
        expect(foreground.value).toBe('none');
        await change(foreground, 'source-alpha');
        expect(selected).toHaveBeenCalledWith({ background: null, foreground: { kind: 'sourceAlpha' } });
        await render({ background: external('bg'), foreground: external('fg') });
        await open(background);
        expect(options().map(option => option.textContent)).toEqual(['无', '本素材透明通道', 'bg', 'fg', '添加文件', '添加文件夹']);
        await act(async () => background.click());
        await change(foreground, maskSourceKey(external('bg')));
        const moved = { background: null, foreground: external('bg') };
        expect(selected).toHaveBeenLastCalledWith(moved);
        await render(moved);
        await open(background);
        expect(options().map(option => option.textContent)).toEqual(['无', '本素材透明通道', 'bg', '添加文件', '添加文件夹']);
        await act(async () => background.click());
        await render({ background: null, foreground: null });
        await open(foreground);
        expect(options().map(option => option.textContent)).toEqual(['无', '本素材透明通道', '添加文件', '添加文件夹']);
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
        await act(async () => root.render(<LanguageProvider><MaterialMaskSelectors sourceHasAlpha={false} /></LanguageProvider>));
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
        const background = controls()[0];
        await key(background, 'ArrowDown');
        expect(menu()).not.toBeNull();
        await key(background, 'Home');
        expect(document.getElementById(background.getAttribute('aria-activedescendant')!)?.dataset.maskKey).toBe('none');
        await key(background, 'Enter');
        expect(onChange).toHaveBeenCalledWith({ background: null, foreground: null });
        expect(menu()).toBeNull();
        await key(background, ' ');
        await key(background, 'End');
        await key(background, 'Enter');
        expect(onAdd).toHaveBeenCalledWith('background', true);
        expect(background.value).toBe('source-alpha');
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
        expect(background.getAttribute('aria-expanded')).toBe('false');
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
