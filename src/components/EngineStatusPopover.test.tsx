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
const row = (name: string) => panel()!.querySelector<HTMLElement>(`section[aria-label="${name}"]`)!;
const toggle = (name: string) => row(name).querySelector<HTMLButtonElement>('button')!;
const clickRow = async (name: string) => { await act(async () => toggle(name).click()); };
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
  it('starts compact, expands only the requested row and forgets it on dismissal', async () => {
    await render();
    await act(async () => trigger().focus());
    expect(panel()!.querySelectorAll('button[aria-expanded="false"]')).toHaveLength(4);
    expect(panel()?.textContent).not.toMatch(/文件存在|可启动|路径|\.exe/);
    await act(async () => toggle('COLMAP').focus());
    await clickRow('COLMAP');
    expect(document.activeElement).toBe(toggle('COLMAP'));
    expect(toggle('COLMAP').getAttribute('aria-controls')).toBe(row('COLMAP').querySelector('.engine-item-diagnostics')?.id);
    expect(row('COLMAP').textContent).toContain('colmap.exe');
    expect(panel()!.querySelectorAll('.engine-item-diagnostics')).toHaveLength(1);
    await clickRow('COLMAP');
    expect(row('COLMAP').querySelector('dd')).toBeNull();
    await clickRow('COLMAP');
    await act(async () => document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })));
    expect(document.activeElement).toBe(trigger());
    await hover(); await advance(150);
    expect(toggle('COLMAP').getAttribute('aria-expanded')).toBe('false');
  });

  it.each([
    [false, 'missing', '文件缺失', '重新安装'],
    [true, 'COLMAP detection timed out', '检测超时', '刷新'],
    [true, 'COLMAP 版本/commit 不匹配', '版本不兼容', '重新安装'],
    [true, 'unknown error', '启动失败', '刷新'],
  ] as const)('shows advice for %s / %s without leaking raw details', async (exists, detail, reason, remedy) => {
    await render([{ ...engine('colmap', false), exists, detail }]);
    await act(async () => trigger().focus());
    expect(toggle('COLMAP').textContent).toContain(reason);
    expect(row('COLMAP').textContent).toContain(remedy);
    expect(row('COLMAP').textContent).not.toContain(detail);
    await render([engine('colmap')]);
    expect(row('COLMAP').textContent).toBe('COLMAP就绪');
    expect(toggle('COLMAP').hasAttribute('aria-describedby')).toBe(false);
  });

  it('keeps static MoGe resource health but does not repeat the hardware capability card in the popover', async () => {
    await render(allEngines(), 'zh-CN', { state: 'ready', path: 'E:/models/moge2.onnx', detail: '' });
    expect(trigger().textContent).toBe('引擎就绪');
    expect(trigger().getAttribute('data-engines-ready')).toBe('true');
    await hover(); await advance(150);
    expect(panel()?.querySelector('[aria-label="COLMAP"]')).not.toBeNull();
    const model = panel()?.querySelector('[aria-label="MoGe-2"]');
    expect(model?.textContent).toBe('MoGe-2正常');
    expect(model?.textContent).not.toContain('深度与法线辅助');
    expect(model?.querySelector('.acceleration-status')).toBeNull();
  });

  it('shares identical advice without losing per-engine reasons or attributing it to a healthy row', async () => {
    const input = [engine('ffmpeg', false), { ...engine('ffprobe', false), exists: false }, engine('brush')];
    await render(input);
    await act(async () => trigger().focus());
    const advice = panel()!.querySelectorAll('.engine-item-hint');
    expect(advice).toHaveLength(1);
    expect(advice[0].textContent).toContain('重新安装');
    expect(toggle('FFmpeg').textContent).toContain('缺少运行库');
    expect(toggle('FFprobe').textContent).toContain('文件缺失');
    for (const name of ['FFmpeg', 'FFprobe']) expect(toggle(name).getAttribute('aria-describedby')).toBe(advice[0].id);
    expect(toggle('Brush').hasAttribute('aria-describedby')).toBe(false);
    await clickRow('FFprobe');
    await render([...input, { ...engine('colmap', false), detail: 'COLMAP detection timed out' }]);
    expect(row('FFprobe').textContent).toContain('重新安装');
    expect(row('FFprobe').textContent).toContain('ffprobe.exe');
    expect(row('COLMAP').textContent).toContain('刷新');
  });
  it.each([['zh-CN', '检测中', '未完成'], ['en', 'Checking', 'Unfinished']])(
    'keeps keyboard focus while optional health is pending or interrupted (%s)', async (locale, checking, incomplete) => {
      const engines = allEngines();
      await render(engines, locale, { state: 'checking' });
      await act(async () => trigger().focus());
      const status = () => row('MoGe-2').querySelector('.engine-item-heading span');
      expect(trigger().getAttribute('data-engines-ready')).toBe('true');
      expect(status()?.textContent).toBe(checking);
      await act(async () => panel()!.focus());
      await render(engines, locale, { state: 'incomplete' });
      expect(document.activeElement).toBe(panel());
      expect(status()?.textContent).toBe(incomplete);
      expect(row('MoGe-2').querySelector('.engine-item-hint')?.textContent).toMatch(/重新检测|Check again/);
      expect(row('MoGe-2').querySelector('button')).toBeNull();
      expect(panel()?.querySelector('[aria-label="MoGe-2"] dd')).toBeNull();
      await act(async () => document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })));
      expect(document.activeElement).toBe(trigger());
      expect(panel()).toBeNull();
    });
  it.each([
    ['zh-CN', '引擎就绪', '正常', '1 个引擎异常', '资源校验失败', '未配置'],
    ['en', 'Engines ready', 'Ready', '1 engine issue', 'Verification failed', 'Not configured'],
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
    expect(model()?.querySelector('.engine-available')?.textContent).toBe(modelReady);
    expect(model()?.querySelector('dd')).toBeNull();
    await clickRow('MoGe-2');
    expect(model()?.querySelector('dd')?.textContent).toBe('E:\\models\\moge2.onnx');
    await clickRow('MoGe-2');
    await withModel('invalid');
    expect(trigger().textContent).toBe(issues);
    expect(model()?.querySelector('.engine-issue')?.textContent).toBe(invalid);
    expect(model()?.textContent).toMatch(/关闭深度与法线辅助|turn off depth and normal assistance/);
    expect(model()?.querySelector('pre')).toBeNull();
    await clickRow('MoGe-2');
    expect(model()?.querySelector('pre')?.textContent).toContain('hash mismatch');
    await withModel('notConfigured');
    expect(trigger().textContent).toBe(ready);
    expect(model()?.textContent).toContain(unconfigured);
    expect(model()?.querySelector('dd')).toBeNull();
    expect(model()?.querySelector('.engine-issue')).toBeNull();
  });
  it.each([
    ['zh-CN', '1 个引擎异常', '2 个引擎异常'],
    ['en', '1 engine issue', '2 engine issues'],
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
    expect(panel()!.textContent).not.toMatch(/中文 项目|ffprobe.exe|diagnostic output/);
    await clickRow('FFmpeg');
    await clickRow('FFprobe');
    const paths = panel()!.querySelectorAll('.engine-item-path dd');
    expect(paths[0].textContent).toBe(local.slice(4));
    expect(paths[1].textContent).toBe(String.raw`\\server\share\ffprobe.exe`);
    expect(panel()!.querySelectorAll('.engine-item-detail')[1].textContent).toBe(input[1].detail);
    expect(panel()!.querySelectorAll('.engine-item-flags')[1].textContent).toBe('文件存在否可启动否');
    await render(allEngines(), 'en'); await act(async () => trigger().focus());
    await clickRow('FFmpeg');
    expect(panel()?.textContent).toContain('Engine can start');
    expect(panel()?.textContent).toContain('File existsYesCan startYes');
  });

  it('updates data while open and translates failures without discarding technical evidence', async () => {
    await render(allEngines(), 'en'); await act(async () => trigger().focus());
    await render([engine('ffprobe', false)], 'en');
    expect(trigger().textContent).toBe('1 engine issue');
    expect(row('FFprobe').textContent).toContain('Missing dependency');
    expect(row('FFprobe').textContent).toContain('Reinstall OOOSplat');
    await clickRow('FFprobe');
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
    await act(async () => trigger().focus()); expect(panel()!.style.width).toBe('320px');
    expect(observe).toHaveBeenCalledWith(trigger());
    measure.mockReturnValue({ right: 360, bottom: 55 } as DOMRect);
    const width = vi.spyOn(window, 'innerWidth', 'get').mockReturnValue(310);
    await act(async () => window.dispatchEvent(new Event('resize')));
    expect(panel()!.style.width).toBe('286px');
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
        expect(width).toBeLessThanOrEqual(320); expect(height).toBeLessThanOrEqual(520);
        expect(left).toBeGreaterThanOrEqual(12 - 1e-8);
        expect(left + width * scale).toBeLessThanOrEqual(viewport.width - 12 + 1e-8);
        expect(anchor.bottom + (8 + height) * scale).toBeLessThanOrEqual(viewport.height - 12 + 1e-8);
      }
    }
  });
});
