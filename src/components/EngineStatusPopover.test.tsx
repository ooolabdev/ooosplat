// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { LanguageProvider } from "../i18n";
import type { EngineKind, EngineStatus, GeometryModelHealth, GeometryModelStatus } from "../types/pipeline";
import { EngineStatusPopover, enginePanelLayout } from "./EngineStatusPopover";

const engine = (kind: EngineKind, canStart = true): EngineStatus => ({
  kind, path: `E:\\engines\\${kind}.exe`, exists: true, canStart,
  version: null, cpuOnly: null, acceleration: null,
  detail: canStart ? "引擎可启动" : "帮助命令退出码：-1073741515\nMissing runtime dependency",
});
const allEngines = (ready = true) => (['ffmpeg', 'ffprobe', 'colmap', 'brush'] as const).map(kind => engine(kind, ready));
let container: HTMLDivElement;
let root: Root;
const trigger = () => container.querySelector<HTMLButtonElement>('.engine-summary')!;
const panel = () => container.querySelector<HTMLElement>('.engine-diagnostics-panel');
const advance = async (ms: number) => { await act(async () => vi.advanceTimersByTime(ms)); };
const hover = async (element: HTMLElement = trigger()) => {
  await act(async () => element.dispatchEvent(new MouseEvent('mouseover', { bubbles: true })));
};
const leave = async (element: HTMLElement = trigger()) => {
  await act(async () => element.dispatchEvent(new MouseEvent('mouseout', { bubbles: true })));
};
const render = async (engines = allEngines(), locale = 'zh-CN', model?: GeometryModelStatus) => {
  localStorage.setItem('ooo-splat-language', locale);
  await act(async () => root.render(<LanguageProvider key={locale}><EngineStatusPopover engines={engines} model={model} /><button id="outside">outside</button></LanguageProvider>));
};

beforeEach(() => {
  (globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  vi.useFakeTimers();
  container = document.createElement('div'); document.body.append(container); root = createRoot(container);
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove(); localStorage.clear(); vi.restoreAllMocks(); vi.unstubAllGlobals(); vi.useRealTimers();
});

describe('engine status hover panel', () => {
  it('keeps static MoGe resource health but does not repeat the hardware capability card in the popover', async () => {
    await render(allEngines(), 'zh-CN', { state: 'ready', path: 'E:/models/moge2.onnx', detail: '' });
    expect(trigger().textContent).toBe('引擎就绪');
    expect(trigger().getAttribute('data-engines-ready')).toBe('true');
    await hover(); await advance(150);
    expect(panel()?.querySelector('[aria-label="COLMAP"]')).not.toBeNull();
    const model = panel()?.querySelector('[aria-label="MoGe-2"]');
    expect(model?.textContent).toContain('模型状态正常');
    expect(model?.textContent).not.toContain('深度与法线辅助');
    expect(model?.querySelector('.acceleration-status')).toBeNull();
  });
  it.each([['zh-CN', '正在检查辅助资源', '辅助检测未完成，请重新检测'], ['en', 'Checking', 'Unfinished']])(
    'keeps keyboard focus while optional health is pending or interrupted (%s)', async (locale, checking, incomplete) => {
      const engines = allEngines();
      await render(engines, locale, { state: 'checking' });
      await act(async () => trigger().focus());
      const status = () => panel()?.querySelector('[aria-label="MoGe-2"] b');
      expect(trigger().getAttribute('data-engines-ready')).toBe('true');
      expect(status()?.textContent).toBe(checking);
      await act(async () => panel()!.focus());
      await render(engines, locale, { state: 'incomplete' });
      expect(document.activeElement).toBe(panel());
      expect(status()?.textContent).toBe(incomplete);
      expect(panel()?.querySelector('[aria-label="MoGe-2"] dd')).toBeNull();
      await act(async () => document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
      expect(document.activeElement).toBe(trigger());
      expect(panel()).toBeNull();
    });
  it.each([
    ['zh-CN', '引擎就绪', '模型状态正常', '1 个引擎异常', '模型状态异常', '模型状态未配置'],
    ['en', 'Engines ready', 'Model statusReady', '1 engine issues', 'Model statusUnavailable', 'Model statusNot configured'],
  ])('shows optional MoGe-2 resource health without changing core-engine readiness (%s)', async (locale, ready, modelReady, issues, invalid, unconfigured) => {
    const engines = allEngines();
    const withModel = (state: GeometryModelHealth['state']) => render(engines, locale, {
      state, path: state === 'notConfigured' ? null : '\\\\?\\E:\\models\\moge2.onnx',
      detail: state === 'ready' ? '模型资源校验通过；实际推理将在任务中验证' : state === 'invalid' ? 'MoGe-2 模型资源校验失败：hash mismatch' : '未配置 MoGe-2 模型',
    });
    await withModel('ready');
    expect(trigger().textContent).toBe(ready);
    expect(trigger().textContent).not.toContain('MoGe');
    await hover(); await advance(150);
    const model = () => panel()?.querySelector<HTMLElement>('[aria-label="MoGe-2"]');
    expect(model()?.textContent).toContain(modelReady);
    expect(model()?.querySelector('dd')?.textContent).toBe('E:\\models\\moge2.onnx');
    expect(model()?.querySelector('b')?.classList.contains('engine-available')).toBe(true);
    await withModel('invalid');
    expect(trigger().textContent).toBe(issues);
    expect(model()?.textContent).toContain(invalid);
    expect(model()?.querySelector('pre')?.textContent).toContain('hash mismatch');
    expect(model()?.querySelector('b')?.classList.contains('engine-issue')).toBe(true);
    await withModel('notConfigured');
    expect(trigger().textContent).toBe(ready);
    expect(model()?.textContent).toContain(unconfigured);
    expect(model()?.querySelector('dd')).toBeNull();
    expect(model()?.querySelector('b')?.classList.contains('engine-issue')).toBe(false);
  });
  it.each([
    ['zh-CN', '1 个引擎异常', '2 个引擎异常'],
    ['en', '1 engine issues', '2 engine issues'],
  ])('counts optional warnings separately from core readiness (%s)', async (locale, one, two) => {
    for (const model of [{ state: 'incomplete' }, { state: 'invalid', path: null, detail: 'hash mismatch' }] as const) {
      const engines = allEngines();
      await render(engines, locale, model);
      await act(async () => trigger().focus());
      const expectWarning = (summary: string, ready: boolean) => {
        expect(trigger().getAttribute('data-engines-ready')).toBe(String(ready));
        expect(trigger().getAttribute('aria-label')).toBe(summary);
        expect(trigger().querySelector('.visually-hidden')?.textContent).toBe(summary);
        expect(trigger().querySelector('.lucide-triangle-alert.engine-warning')).not.toBeNull();
        expect(panel()?.querySelector('.engine-status-label')?.textContent).toBe(summary);
      };
      expectWarning(one, true);
      await render([...engines.slice(0, 3), engine('brush', false)], locale, model);
      expectWarning(two, false);
    }
  });
  it.each([
    ['zh-CN', '引擎就绪', '4 个引擎异常', '正在检查引擎'],
    ['en', 'Engines ready', '4 engine issues', 'Checking engines'],
  ])('pairs one status icon with the localized concise summary (%s)', async (locale, ready, issues, checking) => {
    const expectStatus = (text: string, icon: string, canStart: boolean) => {
      expect(trigger().textContent).toBe(text);
      expect(trigger().querySelector('.visually-hidden')?.textContent).toBe(text);
      expect(trigger().getAttribute('aria-label')).toBe(text);
      expect(trigger().getAttribute('data-engines-ready')).toBe(String(canStart));
      expect(trigger().querySelectorAll('svg')).toHaveLength(1);
      expect(trigger().querySelector(icon)?.getAttribute('aria-hidden')).toBe('true');
      expect(trigger().querySelector(icon)?.getAttribute('width')).toBe('16');
    };
    await render(allEngines(), locale);
    expectStatus(ready, '.lucide-circle-check', true);
    await render(allEngines(false), locale);
    expectStatus(issues, '.lucide-triangle-alert.engine-warning', false);
    await render([], locale);
    expectStatus(checking, '.lucide-loader-circle.spin', false);
    expect(trigger().textContent).not.toMatch(/ffmpeg|ffprobe|colmap|brush/i);
    await act(async () => trigger().focus()); expect(panel()?.textContent).toBe(checking);
    await render(allEngines(), locale);
    expect(panel()?.querySelector('.engine-status-label')?.textContent).toBe(ready);
  });

  it('waits 150ms to open and cancels a brief hover', async () => {
    await render(); await hover(); await advance(149); expect(panel()).toBeNull();
    await leave(); await advance(300); expect(panel()).toBeNull();
    await hover(); await advance(150); expect(panel()).not.toBeNull();
    expect(trigger().getAttribute('aria-controls')).toBe(panel()?.id);
    expect(panel()?.getAttribute('aria-labelledby')).toBe(trigger().id);
  });

  it('allows entry into the scrollable panel and closes 200ms after leaving', async () => {
    await render(); await hover(); await advance(150);
    await leave(); await advance(199); expect(panel()).not.toBeNull();
    await hover(panel()!); await advance(500); expect(panel()).not.toBeNull();
    await act(async () => panel()!.dispatchEvent(new Event('scroll', { bubbles: true })));
    expect(panel()).not.toBeNull();
    await leave(panel()!); await advance(199); expect(panel()).not.toBeNull();
    await advance(1); expect(panel()).toBeNull();
  });

  it('opens on focus, allows focus in the panel and closes on focus leaving the component', async () => {
    await render(); await act(async () => trigger().focus()); expect(panel()).not.toBeNull();
    await act(async () => panel()!.focus()); expect(panel()).not.toBeNull();
    await act(async () => container.querySelector<HTMLButtonElement>('#outside')!.focus());
    expect(panel()).toBeNull(); expect(trigger().getAttribute('aria-expanded')).toBe('false');
  });

  it('dismisses with Escape without reopening or losing keyboard focus', async () => {
    await render(); await hover(); await advance(150);
    await act(async () => panel()!.focus());
    await act(async () => document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
    await advance(500);
    expect(panel()).toBeNull(); expect(document.activeElement).toBe(trigger());
    await leave(); await hover(); await advance(150); expect(panel()).not.toBeNull();
  });

  it('cancels a pending opening on Escape and closes on outside pointer-down', async () => {
    await render(); await hover();
    await act(async () => document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
    await advance(300); expect(panel()).toBeNull();
    await leave(); await hover(); await advance(150);
    await act(async () => panel()!.dispatchEvent(new Event('pointerdown', { bubbles: true })));
    expect(panel()).not.toBeNull();
    await act(async () => container.querySelector('#outside')!.dispatchEvent(new Event('pointerdown', { bubbles: true })));
    await advance(300); expect(panel()).toBeNull();
  });

  it('allows a fresh hover after Escape removes the panel without a parent mouse-leave event', async () => {
    await render(); await hover(); await advance(150); await hover(panel()!);
    await act(async () => document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
    await advance(300); expect(panel()).toBeNull();
    // Unmounting a hovered absolute child need not dispatch mouseleave to its parent.
    await hover(); await advance(150); expect(panel()).not.toBeNull();
  });

  it('preserves full normalized local/UNC paths, error output and the existing readiness rule', async () => {
    const local = String.raw`\\?\E:\Projects\中文 项目` + `\\${'long-path'.repeat(30)}\\ffmpeg.exe`;
    const unc = String.raw`\\?\UNC\server\share\ffprobe.exe`;
    const input = allEngines(); input[0].path = local; input[1].path = unc;
    input[1].exists = false; input[1].canStart = false; input[1].detail = 'first line\n' + 'diagnostic output\n'.repeat(500);
    // canStart is the existing app-wide readiness contract, not a new GPU check.
    input[2].exists = false;
    await render(input); expect(trigger().textContent).toBe('1 个引擎异常');
    await act(async () => trigger().focus());
    expect(Array.from(panel()!.querySelectorAll('section strong')).map(node => node.textContent)).toEqual(['FFmpeg', 'FFprobe', 'COLMAP', 'Brush']);
    const paths = panel()!.querySelectorAll('.engine-item-path dd');
    expect(paths[0].textContent).toBe(local.slice(4));
    expect(paths[1].textContent).toBe(String.raw`\\server\share\ffprobe.exe`);
    expect(panel()!.querySelectorAll('.engine-item-detail')[1].textContent).toBe(input[1].detail);
    expect(panel()!.querySelectorAll('.engine-item-flags')[1].textContent).toBe('文件存在否可启动否');
    await render(allEngines(), 'en'); await act(async () => trigger().focus());
    expect(panel()?.textContent).toContain('Engine can start');
    expect(panel()?.textContent).toContain('File existsYesCan startYes');
  });

  it('updates data while open and translates failures without discarding technical evidence', async () => {
    await render(allEngines(), 'en'); await act(async () => trigger().focus());
    await render([engine('ffprobe', false)], 'en');
    expect(trigger().textContent).toBe('1 engine issues');
    expect(panel()?.textContent).toContain('Engine check exit code: -1073741515\nMissing runtime dependency');
  });

  it('cleans up pending timers and document listeners when unmounted', async () => {
    await render(); const remove = vi.spyOn(document, 'removeEventListener');
    const scheduled = vi.spyOn(globalThis, 'setTimeout');
    const cleared = vi.spyOn(globalThis, 'clearTimeout');
    await hover();
    const pending = scheduled.mock.results[scheduled.mock.calls.findIndex(call => call[1] === 150)].value;
    await act(async () => root.render(null));
    expect(cleared).toHaveBeenCalledWith(pending); await advance(500); expect(panel()).toBeNull();
    expect(remove.mock.calls.map(call => call[0])).toEqual(expect.arrayContaining(['pointerdown', 'keydown', 'visibilitychange']));
  });

  it('clamps the live panel when resized and observes the scaled interface only while open', async () => {
    const disconnect = vi.fn(); const observe = vi.fn();
    vi.stubGlobal('ResizeObserver', class { observe = observe; disconnect = disconnect; });
    await render(); const measure = vi.spyOn(trigger(), 'getBoundingClientRect').mockReturnValue({ right: 1000, bottom: 55 } as DOMRect);
    await act(async () => trigger().focus()); expect(panel()!.style.width).toBe('480px');
    expect(observe).toHaveBeenCalledWith(trigger());
    measure.mockReturnValue({ right: 360, bottom: 55 } as DOMRect);
    const width = vi.spyOn(window, 'innerWidth', 'get').mockReturnValue(375);
    await act(async () => window.dispatchEvent(new Event('resize')));
    expect(panel()!.style.width).toBe('351px');
    await act(async () => document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })));
    expect(disconnect).toHaveBeenCalled(); width.mockRestore(); vi.unstubAllGlobals();
  });
});

describe('scaled engine panel geometry', () => {
  it.each([0.8, 1, 1.4])('keeps the panel on screen at scale %s', scale => {
    for (const viewport of [{ width: 1100, height: 680 }, { width: 375, height: 300 }]) {
      for (const anchor of [{ right: viewport.width - 28 * scale, bottom: 48 * scale }, { right: 90, bottom: 55 }]) {
        const layout = enginePanelLayout(anchor, viewport, scale);
        const width = Number(layout.width), height = Number(layout.maxHeight), right = Number(layout.right);
        const left = anchor.right - (right + width) * scale;
        expect(width).toBeLessThanOrEqual(480); expect(height).toBeLessThanOrEqual(520);
        expect(left).toBeGreaterThanOrEqual(12 - 1e-8);
        expect(left + width * scale).toBeLessThanOrEqual(viewport.width - 12 + 1e-8);
        expect(anchor.bottom + (8 + height) * scale).toBeLessThanOrEqual(viewport.height - 12 + 1e-8);
      }
    }
  });
});
