// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { LanguageProvider } from '../i18n';
import type { MapperConnectionHint as Hint } from '../types/tasks';
import { MapperConnectionHint } from './MapperConnectionHint';

const mock = vi.hoisted(() => ({ get: vi.fn() }));
vi.mock('../lib/backend', () => ({ getMapperConnectionHint: mock.get }));

const hint: Hint = {
  taskId: 'task', runId: 'run', kind: 'gap',
  views: [
    { name: 'a.png', source: '1 · photos', timestampMs: null, thumbnail: [255, 216, 255, 217] },
    { name: 'clip.mp4', source: null, timestampMs: 62004, thumbnail: [255, 216, 255, 217] },
  ],
};
beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  localStorage.setItem('ooo-splat-language', 'zh-CN');
  mock.get.mockReset();
});
afterEach(() => localStorage.clear());

it('shows one proven pair with local thumbnails, original labels and the approved next step', async () => {
  mock.get.mockResolvedValue(hint);
  const container = document.createElement('div'), root = createRoot(container);
  try {
    await act(async () => root.render(<LanguageProvider><MapperConnectionHint taskId="task" runId="run" /></LanguageProvider>));
    expect(mock.get).toHaveBeenCalledWith('task', 'run');
    expect(container.textContent).toContain('未成功连接的画面');
    expect(container.textContent).toContain('建议在两处拍摄位置之间补拍连续、相互重叠的画面。');
    expect(container.textContent).toContain('clip.mp4 · 1:02.004');
    expect([...container.querySelectorAll('img')].map(img => img.alt)).toEqual(['a.png', 'clip.mp4 · 1:02.004']);
    expect(container.querySelector('img')?.src).toMatch(/^data:image\/jpeg;base64,/);
    expect(container.querySelectorAll('figure')).toHaveLength(2);
  } finally { await act(async () => root.unmount()); }
});

it('uses the initialization advice in English and safely omits absent evidence', async () => {
  localStorage.setItem('ooo-splat-language', 'en');
  mock.get.mockResolvedValueOnce({ ...hint, kind: 'initialization' }).mockResolvedValueOnce(null).mockRejectedValueOnce(new Error('unavailable'));
  const container = document.createElement('div'), root = createRoot(container);
  const render = (runId: string) => act(async () => root.render(<LanguageProvider><MapperConnectionHint taskId="task" runId={runId} /></LanguageProvider>));
  try {
    await render('run');
    expect(container.textContent).toContain('Views that could not be connected');
    expect(container.textContent).toContain('Try capturing a few more clear, overlapping views from slightly different camera positions.');
    await render('run2'); expect(container.textContent).toBe('');
    await render('run3'); expect(container.textContent).toBe('');
  } finally { await act(async () => root.unmount()); }
});

it('ignores a late response from the prior run', async () => {
  let resolveOld!: (result: Hint) => void;
  mock.get.mockImplementationOnce(() => new Promise<Hint>(resolve => { resolveOld = resolve; }));
  mock.get.mockResolvedValueOnce({ ...hint, runId: 'new', kind: 'initialization' });
  const container = document.createElement('div'), root = createRoot(container);
  const render = (runId: string) => act(async () => root.render(<LanguageProvider><MapperConnectionHint taskId="task" runId={runId} /></LanguageProvider>));
  try {
    await render('run'); await render('new');
    await act(async () => resolveOld(hint));
    expect(container.textContent).toContain('尝试使用这两张画面建立场景未成功。');
    expect(container.textContent).not.toContain('这两张画面所在的部分未能建立有效连接。');
  } finally { await act(async () => root.unmount()); }
});
