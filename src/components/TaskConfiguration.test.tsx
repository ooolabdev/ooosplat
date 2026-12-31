// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it } from 'vitest';
import { LanguageProvider } from '../i18n';
import { TaskConfiguration } from './TaskConfiguration';
import type { SavedInputs } from '../types/inputs';
import type { DeviceGeometryCapability, VideoInfo } from '../types/pipeline';

let host: HTMLDivElement, root: Root;
beforeEach(() => {
  (globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
  localStorage.setItem('ooo-splat-language', 'zh-CN');
  host = document.createElement('div'); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); localStorage.clear(); });

const video: VideoInfo = { width: 1920, height: 1080, fps: 30, duration: 42, totalFrames: 1260,
  codec: 'prores', pixelFormat: 'rgba', hasAlpha: true, rotation: 0 };
const props = { sourcePath: 'E:/input.mov', projectsRoot: 'E:/Projects', inputType: 'video' as const,
  quality: 'balanced' as const, plannerEnabled: true, completed: false, acceleration: null,
  video, estimatedFrames: 251, estimate: { estimatedMs: 120000, lowerBoundMs: 90000, upperBoundMs: 150000,
    confidence: 'low' as const, sampleCount: 0, basis: '' } };

it.each([
  { agentInvolved: false, retrained: false, customTraining: false, quality: 'fast', expected: '快速', hardware: false },
  { agentInvolved: true, retrained: false, customTraining: false, quality: 'balanced', expected: '平衡', hardware: true },
  { agentInvolved: false, retrained: true, customTraining: false, quality: 'high', expected: '精细', hardware: true },
  { agentInvolved: false, retrained: false, customTraining: true, quality: 'balanced', expected: '自定义', hardware: true },
  { agentInvolved: false, retrained: true, customTraining: true, quality: 'fast', expected: '自定义', hardware: true },
] as const)('shows four frozen tiers with $expected selected and hardware=$hardware', async ({ expected, hardware, ...overrides }) => {
  const engineSummary = overrides.customTraining ? 'FlashSfM → Brush' : undefined;
  await act(async () => root.render(<LanguageProvider>
    <TaskConfiguration {...props} {...overrides} engineSummary={engineSummary} completed />
  </LanguageProvider>));
  const sections = [...host.querySelectorAll('.project-configuration-detail > .form-section')];
  expect(sections.map(section => section.querySelector('.field-label')?.textContent))
    .toEqual([expect.any(String), expect.any(String), '生成档位', ...(hardware ? ['硬件'] : [])]);
  expect(sections[0].querySelector('.source-input-card')).not.toBeNull();
  expect(sections[1].querySelector('.path-picker')?.textContent).toContain('E:/Projects');
  const list = sections[2].querySelector('[role="radiogroup"][aria-readonly=true]')!;
  expect([...list.querySelectorAll('[role="radio"]:disabled')].map(item => item.textContent)).toEqual(['快速', '平衡', '精细', '自定义']);
  expect([...list.querySelectorAll('[aria-checked=true]')].map(item => item.textContent)).toEqual([expected]);
  expect(host.querySelector('.project-tier-method')?.textContent).toBe(engineSummary);
  expect(host.querySelectorAll('.generation-hardware-section')).toHaveLength(hardware ? 1 : 0);
});

it('keeps each recorded rate and saved parameters available on a custom retraining', async () => {
  const inputs: SavedInputs = {
    request: { mode: 'materials', items: ['one', 'two'].map(id => ({
      id, source: { kind: 'video', path: `E:/${id}.mov` }, projection: 'perspective', imageMatchingStrategy: 'sequential',
    })) },
    sources: ['one', 'two'].map((id, index) => ({
      id, identity: id, projection: 'perspective', names: [`${id}.mov`], video, adopted: 1,
      frames: { retentionRatio: .2 + index * .1, samplingFps: 6 + index * 3, estimatedFrames: 252 + index * 126 },
    })), importedReconstruction: false, unused: [],
  };
  await act(async () => root.render(<LanguageProvider>
    <TaskConfiguration {...props} inputs={inputs} retrained customTraining
      generationPolicy={{ version: 9, autoRetryEnabled: false, frameSamplingRatio: null, geometryAssistanceEnabled: true }} />
  </LanguageProvider>));
  const toggle = host.querySelector<HTMLButtonElement>('.more-settings-button')!;
  expect(toggle.getAttribute('aria-expanded')).toBe('false');
  await act(async () => toggle.click());
  expect(toggle.getAttribute('aria-expanded')).toBe('true');
  expect([...host.querySelectorAll('.project-tier-source')].map(item => item.textContent)).toEqual(['one.mov', 'two.mov']);
  expect([...host.querySelectorAll('.frame-sampling-control.disabled output')].map(item => item.textContent)).toEqual(['6 FPS', '9 FPS']);
  expect([...host.querySelectorAll('[role=switch]:disabled')].map(item => item.getAttribute('aria-checked'))).toEqual(['false', 'true']);
  await act(async () => toggle.click());
  expect(host.querySelector('.frame-sampling-control')).toBeNull();
  expect(host.querySelector('[role=radio][aria-checked=true]')?.textContent).toBe('自定义');
});

it('keeps the original sampling ratio available on older single-video Agent tasks', async () => {
  await act(async () => root.render(<LanguageProvider>
    <TaskConfiguration {...props} agentInvolved customTraining
      generationPolicy={{ version: 1, autoRetryEnabled: false, frameSamplingRatio: .125 }} />
  </LanguageProvider>));
  await act(async () => host.querySelector<HTMLButtonElement>('.more-settings-button')!.click());
  expect(host.querySelector('.frame-sampling-control output')?.textContent).toBe('12.5%');
  expect(host.querySelector('.frame-sampling-control input:disabled')?.getAttribute('aria-valuetext')).toBe('12.5%');
});

it('localizes the locked group and uses a saved FPS target without selecting a different preset', async () => {
  localStorage.setItem('ooo-splat-language', 'en');
  await act(async () => root.render(<LanguageProvider>
    <TaskConfiguration {...props} agentInvolved quality="high"
      generationPolicy={{ version: 6, autoRetryEnabled: true, frameSamplingRatio: null, frameSamplingFps: 6 }} />
  </LanguageProvider>));
  const group = host.querySelector('[role=radiogroup][aria-label="Generation quality"]')!;
  expect([...group.querySelectorAll('[role=radio]:disabled')].map(item => item.textContent))
    .toEqual(['Fast', 'Balanced', 'Detailed', 'Custom']);
  await act(async () => host.querySelector<HTMLButtonElement>('.more-settings-button')!.click());
  expect(host.querySelector('.frame-sampling-control output')?.textContent).toBe('20.0%');
  expect(group.querySelector('[aria-checked=true]')?.textContent).toBe('Detailed');
});

it.each([true,false])('marks the frame-rate label as readonly in completed and unfinished details (%s)', async completed => {
  const inputs: SavedInputs = { request:{mode:'materials',items:[{ id:'clip', source:{kind:'video',path:'E:/input.mov'}, projection:'perspective',imageMatchingStrategy:'sequential' }]},
    sources:[{id:'clip',identity:'clip-v1',projection:'perspective',names:['input.mov'],video,adopted:1,frames:{retentionRatio:.2,samplingFps:6,estimatedFrames:252}}],importedReconstruction:false,unused:[] };
  const policy = { version:9 as const,autoRetryEnabled:true,frameSamplingRatio:null };
  await act(async()=>root.render(<LanguageProvider><TaskConfiguration {...props} completed={completed} inputs={inputs} generationPolicy={policy}/></LanguageProvider>));
  await act(async()=>host.querySelector<HTMLButtonElement>('.more-settings-button')!.click());
  expect(host.querySelector('.frame-sampling-control.disabled .frame-sampling-head strong')?.textContent).toBe('调整帧率');
  expect(host.querySelector('.frame-sampling-control.disabled output')?.textContent).toBe('6 FPS');
  expect([...host.querySelectorAll<HTMLButtonElement>('.frame-sampling-control button')].every(button=>button.disabled)).toBe(true);
});

it('shows the independent saved assistance choice in read-only details without inventing old choices', async () => {
  const policy = { version: 8 as const, autoRetryEnabled: true, frameSamplingRatio: null };
  await act(async () => root.render(<LanguageProvider><TaskConfiguration {...props} generationPolicy={policy}/></LanguageProvider>));
  expect(host.querySelector('.geometry-assistance-switch')).toBeNull();
  for (const enabled of [true, false]) {
    await act(async () => root.render(<LanguageProvider><TaskConfiguration {...props} completed generationPolicy={{ ...policy, geometryAssistanceEnabled: enabled }}/></LanguageProvider>));
    const control = host.querySelector<HTMLButtonElement>('.geometry-assistance-switch')!;
    expect(control.disabled).toBe(true);
    expect(control.getAttribute('aria-checked')).toBe(String(enabled));
    expect(control.textContent).toContain('深度与法线辅助');
    expect(control.textContent).toContain('Beta');
    expect(control.previousElementSibling?.classList.contains('planner-switch')).toBe(true);
  }
  await act(async () => root.render(<LanguageProvider><TaskConfiguration {...props} completed generationPolicy={{ ...policy, geometryAssistanceEnabled: true }} geometryAssistanceEffective={false}/></LanguageProvider>));
  expect(host.querySelector('.geometry-assistance-switch')?.getAttribute('aria-checked')).toBe('false');
});

it.each([{ completed: true, active: false }, { completed: false, active: false }, { completed: false, active: true }])(
  'keeps old single-source Alpha in its gray input detail without standalone metrics (%j)', async state => {
    await act(async () => root.render(<LanguageProvider><TaskConfiguration {...props} agentInvolved {...state}/></LanguageProvider>));
    expect(host.querySelector('.source-metrics')).toBeNull();
    expect(host.querySelectorAll('.source-input-card .material-inspector .alpha-source-status.readonly')).toHaveLength(1);
    expect(host.querySelector('.alpha-source-status')?.textContent).toBe('透明通道');
    expect(host.querySelector('.media-source-type-line > .source-attribute-tags .alpha-source-status')?.getAttribute('title')).toBe('检测到 Alpha 通道');
    expect(host.querySelector('.media-source-status')?.textContent).toContain('1920 × 1080 · 30 FPS');
    expect([...host.querySelectorAll<HTMLButtonElement>('.material-mask-trigger')].map(select => [select.value, select.disabled]))
      .toEqual([['source-alpha', true], ['none', true]]);
    expect(document.body.querySelector('.material-mask-menu')).toBeNull();
    expect(host.textContent).not.toMatch(/预计帧数|预计时长|COLMAP Mask|素材时长/);
    // Completed historical tasks without actual acceleration evidence must
    // not display a status inferred from today's hardware.
    expect(Boolean(host.querySelector('.acceleration-status'))).toBe(!state.completed);
  });

it('shows the saved per-source header, not an unrelated aggregate or inferred mask result', async () => {
  const inputs: SavedInputs = { request: { mode: 'materials', items: [
    { id: 'opaque', identity: 'v1', source: { kind: 'video', path: 'E:/opaque.mp4' }, projection: 'perspective', imageMatchingStrategy: 'sequential' },
    { id: 'alpha', identity: 'v2', source: { kind: 'imageFolder', path: 'E:/alpha-images' }, projection: 'perspective', imageMatchingStrategy: 'exhaustive' },
  ] }, sources: [
    { id: 'opaque', identity: 'v1', projection: 'perspective', names: ['a.jpg'], video: { ...video, hasAlpha: false }, adopted: 1 },
    { id: 'alpha', identity: 'v2', projection: 'perspective', names: ['b.png'], video: null,
      imageSequence: { imageCount: 2, width: 800, height: 600, hasAlpha: true, requiresLargeSequenceConfirmation: false }, adopted: 1 },
  ], importedReconstruction: false, unused: [] };
  await act(async () => root.render(<LanguageProvider><TaskConfiguration {...props} inputs={inputs} completed/></LanguageProvider>));
  expect(host.querySelector('.alpha-source-status')).toBeNull();
  expect([...host.querySelectorAll('.material-row-meta')].map(meta => meta.textContent)).toEqual(['普通视频', '普通图片']);
  expect(host.querySelector('.material-row-meta small,.material-dimensions,.material-history-hint')).toBeNull();
  expect(host.querySelector('.material-inspector')?.textContent).toContain('1920 × 1080 · 30 FPS');
  expect([...host.querySelectorAll<HTMLButtonElement>('.material-mask-trigger')].map(select => select.value)).toEqual(['none', 'none']);
  await act(async () => host.querySelectorAll<HTMLButtonElement>('.material-row-main')[1].click());
  expect(host.querySelector('.material-inspector .alpha-source-status.readonly')?.textContent).toBe('透明通道');
  expect(host.querySelector('.alpha-source-status small')).toBeNull();
  expect(host.querySelector('.material-inspector .media-source-copy p')?.textContent).toBe('2 张图片 · 800 × 600');
  expect(host.querySelector('.material-inspector')?.textContent).not.toContain('本任务按普通图片处理');
  expect([...host.querySelectorAll<HTMLButtonElement>('.material-mask-trigger')].map(select => select.value)).toEqual(['source-alpha', 'none']);
});

it('does not guess missing historical Alpha or COLMAP Alpha from aggregate metadata', async () => {
  await act(async () => root.render(<LanguageProvider><TaskConfiguration {...props} video={{ ...video, hasAlpha: undefined as unknown as boolean }}/></LanguageProvider>));
  expect(host.querySelector('.alpha-source-status')).toBeNull();
  expect([...host.querySelectorAll<HTMLButtonElement>('.material-mask-trigger')].map(select => select.value)).toEqual(['unknown', 'unknown']);
  const inputs: SavedInputs = { request: { mode: 'colmap', input: { model: 'E:/model', images: 'E:/images', identity: 'colmap' } },
    sources: [], importedReconstruction: true, unused: [] };
  await act(async () => root.render(<LanguageProvider><TaskConfiguration {...props} inputs={inputs}/></LanguageProvider>));
  expect(host.querySelector('.alpha-source-status')).toBeNull();
  expect(host.textContent).toContain('使用导入结果');
  expect([...host.querySelectorAll<HTMLButtonElement>('.material-mask-trigger')].map(select => select.value)).toEqual(['unknown', 'unknown']);
});

it.each([false, true])('shows the actual frozen roles in historical materials and COLMAP without permitting edits (completed=%s)', async completed => {
  const masks = {
    background: { kind: 'external' as const, source: { kind: 'imageFolder' as const, path: 'E:/masks/background' }, identity: 'bg-v1' },
    foreground: { kind: 'external' as const, source: { kind: 'images' as const, paths: ['E:/masks/foreground.png'] }, identity: 'fg-v1' },
  };
  const inputs: SavedInputs = { request: { mode: 'materials', items: [
    { id: 'both', source: { kind: 'imageFolder', path: 'E:/images' }, identity: 'v1',
      projection: 'perspective', imageMatchingStrategy: 'sequential', masks },
    { id: 'cleared', source: { kind: 'video', path: 'E:/video.mov' }, identity: 'v2',
      projection: 'perspective', imageMatchingStrategy: 'exhaustive', masks: { background: null, foreground: null } },
  ] }, sources: [{ id: 'cleared', identity: 'v2', projection: 'perspective', names: ['video.mov'], video, adopted: 1 }],
    importedReconstruction: false, unused: [] };
  const values = () => [...host.querySelectorAll<HTMLButtonElement>('.material-mask-trigger')].map(select => {
    expect(select.disabled).toBe(true);
    expect(document.body.querySelector('.material-mask-menu')).toBeNull();
    return select.querySelector('.material-mask-value')?.textContent;
  });
  await act(async () => root.render(<LanguageProvider><TaskConfiguration {...props} inputs={inputs} completed={completed}/></LanguageProvider>));
  expect(values()).toEqual(['background', 'foreground.png']);
  expect(host.querySelector('.material-row .material-mask-selectors')).toBeNull();
  await act(async () => host.querySelectorAll<HTMLButtonElement>('.material-row-main')[1].click());
  expect(values()).toEqual(['无', '无']); // a known Alpha channel does not override an explicit empty binding
  const imported: SavedInputs = { request: { mode: 'colmap', input: { model: 'E:/model', images: 'E:/images', identity: 'colmap-v1', masks } },
    sources: [], importedReconstruction: true, unused: [] };
  await act(async () => root.render(<LanguageProvider><TaskConfiguration {...props} inputs={imported} completed={completed}/></LanguageProvider>));
  expect(values()).toEqual(['background', 'foreground.png']);
  expect(host.querySelector('.material-remove,.material-add-actions')).toBeNull();
});

it('shows the saved device in one hardware section and hides capability states on completed tasks', async () => {
  const resolved = { selection: { localDeviceId: 'saved', deviceKind: 'discreteGpu' as const, selectionConfidence: 'pciIdentity' as const }, deviceName: 'Saved GPU', colmapBackend: 'gpu' as const, brushTotalMemoryMb: 8192 };
  const observation = { geometryMode: 'normals_only' as const, inference: { backend: 'webgpu' as const } };
  const render = async (completed: boolean) => act(async () => root.render(<LanguageProvider><TaskConfiguration {...props} agentInvolved completed={completed} resolvedHardware={resolved} geometryObservation={observation}/></LanguageProvider>));
  await render(true);
  expect(host.querySelectorAll('.generation-hardware-section')).toHaveLength(1);
  expect(host.querySelectorAll('.quality-list .quality-option:disabled')).toHaveLength(4);
  expect(host.querySelector('.planner-switch')).toBeNull();
  expect(host.querySelector('.generation-gpu-icon')).not.toBeNull();
  expect(host.querySelector('.generation-gpu-value')?.textContent).toBe('Saved GPU');
  expect(host.querySelector('.generation-hardware-states')).toBeNull();
  expect(host.querySelector('.generation-hardware-section [role="combobox"]')).toBeNull();
  await render(false);
  expect(host.querySelectorAll('.generation-hardware-states .acceleration-status')).toHaveLength(2);
  expect(host.querySelector('.generation-hardware-states')?.textContent).toContain('COLMAP GPU 加速已开启');
  expect(host.querySelector('.generation-hardware-states')?.textContent).toContain('当前素材仅使用法线辅助');
  expect(host.querySelector('.generation-hardware-states')?.textContent).toContain('使用 Saved GPU');
  await act(async () => root.render(<LanguageProvider><TaskConfiguration {...props} completed={false} resolvedHardware={resolved} hardwareSelector={<button data-replacement>replacement</button>}/></LanguageProvider>));
  expect(host.querySelectorAll('.generation-hardware-section')).toHaveLength(1);
  expect(host.querySelector('[data-replacement]')).not.toBeNull();
  expect(host.querySelector('.generation-gpu-selector.readonly')).toBeNull();
  expect(host.querySelector('.generation-hardware-states')?.textContent).not.toContain('Saved GPU');
});

it('uses the cached capability for an unfinished task or its new continuation device, without rewriting recorded execution facts', async () => {
  const selection = { localDeviceId: 'saved', deviceKind: 'discreteGpu' as const, selectionConfidence: 'pciIdentity' as const };
  const resolved = { selection, deviceName: 'Saved GPU', colmapBackend: 'gpu' as const };
  const current: DeviceGeometryCapability = {
    selection, deviceName: 'Saved GPU', checking: false,
    views: { full: { state: 'timeout', reason: 'timeout' }, normalsOnly: { state: 'cpu', reason: null } },
  };
  const policy = { version: 8 as const, autoRetryEnabled: true, frameSamplingRatio: null, geometryAssistanceEnabled: true };
  const states = () => host.querySelector('.generation-hardware-states')?.textContent;
  const render = async (overrides: Partial<Parameters<typeof TaskConfiguration>[0]> = {}) => act(async () => root.render(
    <LanguageProvider><TaskConfiguration {...props} resolvedHardware={resolved} generationPolicy={policy} geometryCapability={current} {...overrides}/></LanguageProvider>));
  // Alpha only needs the inference part of the receipt; the full check's timeout is irrelevant.
  await render();
  expect(states()).toContain('深度与法线辅助可用');
  expect(states()).toContain('辅助计算将使用 CPU');
  expect(states()).toContain('当前素材仅使用法线辅助');
  expect(host.querySelector('.geometry-assistance-switch')?.getAttribute('aria-checked')).toBe('true');
  await render({ video: { ...video, hasAlpha: false } });
  expect(states()).toContain('深度与法线辅助检测超时');
  expect(states()).toContain('辅助检测未完成，请重新检测');
  expect(states()).not.toContain('当前素材仅使用法线辅助');
  // Actual historical execution is authoritative, even if a current check disagrees.
  await render({ geometryObservation: { geometryMode: 'normals_only', inference: { backend: 'webgpu' } } });
  expect(states()).toContain('使用 Saved GPU');
  expect(states()).not.toContain('辅助计算将使用 CPU');
  const other = { ...current, selection: { ...selection, localDeviceId: 'other' }, deviceName: 'Other GPU' };
  await render({ geometryCapability: other });
  expect(states()).not.toContain('辅助计算将使用 CPU');
  expect(host.querySelector('.generation-gpu-value')?.textContent).toBe('Saved GPU');
  await render({ geometryCapability: other, hardwareSelector: <button>Other GPU</button> });
  expect(states()).toContain('辅助计算将使用 CPU');
  await render({ geometryCapability: { ...current, views: null, checking: true } });
  expect(states()).toContain('正在检测辅助能力');
  await render({ completed: true });
  expect(states()).toBeUndefined();
  await render({ generationPolicy: null, geometryAssistanceEffective: false });
  expect(host.querySelector('.geometry-assistance-switch')?.getAttribute('aria-checked')).toBe('false');
});
