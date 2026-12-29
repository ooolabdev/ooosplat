// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it } from 'vitest';
import { LanguageProvider } from '../i18n';
import { useProgressMessage } from './useProgressMessage';
import { TaskProgress } from '../components/TaskProgress';
import type { PipelineEvent } from '../types/pipeline';
it('keeps face counts separate from Brush iterations and hides preparation ETA', async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  localStorage.setItem('ooo-splat-language', 'zh-CN');
  const container = document.createElement('div'), root = createRoot(container);
  const face = { stage: 'trainingSplats', substage: 'panoramaTrainingPreparation', engine: 'system', current: 72, total: 228, unit: 'panoramaFaces' } as PipelineEvent;
  const training = { ...face, substage: 'training', engine: 'brush', current: 1200, total: 8000, unit: 'iterations' } as PipelineEvent;
  function View({ events }: { events: PipelineEvent[] }) { const last = events.at(-1)!; const message = useProgressMessage('running', 'trainingSplats', events, null); return <TaskProgress status="running" stage="trainingSplats" substage={last.substage} progress={60} message={message} remainingSeconds={50} logs={[]} />; }
  await act(async () => root.render(<LanguageProvider><View events={[face]} /></LanguageProvider>));
  expect(container.textContent).toContain('全景帧 12/38，六面图片 72/228');
  expect(container.querySelector('.training-remaining')).toBeNull();
  expect(container.textContent).toContain('准备训练图片');
  await act(async () => root.render(<LanguageProvider><View events={[face, training]} /></LanguageProvider>));
  expect(container.textContent).toContain('正在生成高斯泼溅（1,200/8,000）。此步骤可能耗时较长，请耐心等待');
  expect(container.textContent).not.toContain('72/228');
  await act(async () => root.unmount());
});

it.each([
  ['reconstructing', null, 40, 173, 'registeredImages', '正在还原拍摄场景。此步骤可能耗时较长，请耐心等待'],
  ['reconstructing', 'panoramaReconstruction', 40, 173, 'registeredImages', '当前模型已注册 40/173 张原始画面。此步骤可能耗时较长，请耐心等待'],
  ['reconstructing', 'panoramaImagesReconstruction', 40, 94, 'registeredImages', '当前模型已注册 40/94 张原始图片。此步骤可能耗时较长，请耐心等待'],
  ['extractingFrames', 'panoramaImagesPreparation', 12, 94, 'images', '正在准备全景图片 12/94'],
  ['extractingFrames', 'panoramaImagesPreparation', 48, 48, 'maskedFramePairs', 'AI 消除：全景帧 48/48'],
  ['extractingFrames', 'panoramaImagesPreparation', 1, 48, 'files', '正在准备全景图片 1/48'],
  ['trainingSplats', 'panoramaTrainingPreparation', 72, 228, 'panoramaImageFaces', '正在准备训练图片：全景图片 12/38，六面图片 72/228'],
  ['trainingSplats', null, 1200, 8000, 'steps', '正在生成高斯泼溅（1,200/8,000）。此步骤可能耗时较长，请耐心等待'],
  ['trainingSplats', 'training', 1200, 8000, 'iterations', '正在生成高斯泼溅（1,200/8,000）。此步骤可能耗时较长，请耐心等待'],
  ['trainingSplats', 'panoramaTrainingValidation', null, null, null, '正在校验训练图片和相机数据…'],
  ['trainingSplats', 'trainingPreparation', 12, 251, 'images', '正在准备训练图片 12/251'],
  ['trainingSplats', 'trainingValidation', null, null, null, '正在校验训练图片和相机数据'],
  ['trainingSplats', 'trainingCheckpoint', null, null, null, '正在保存生成检查点'],
  ['extractingFrames', 'videoTimestamps', null, null, null, '正在读取视频帧时间信息…'],
] as const)('uses the requested %s/%s caption without changing counter semantics', async (stage, substage, current, total, unit, expected) => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  localStorage.setItem('ooo-splat-language', 'zh-CN');
  const container = document.createElement('div'), root = createRoot(container);
  const event = { kind: 'progress', stage, substage, current, total, unit } as PipelineEvent;
  function Caption() { return <p>{useProgressMessage('running', stage, [event], null)}</p>; }
  try {
    await act(async () => root.render(<LanguageProvider><Caption /></LanguageProvider>));
    expect(container.textContent).toBe(expected);
    expect(container.textContent).not.toContain('非完成进度');
  } finally { await act(async () => root.unmount()); localStorage.clear(); }
});

it.each(['zh-CN', 'en'] as const)('does not present repeated Mapper submodel initializations as whole-stage image progress (%s)', async locale => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  localStorage.setItem('ooo-splat-language', locale);
  const container = document.createElement('div'), root = createRoot(container);
  // Sanitized replay from a real 90-photo Mapper process: every new initial
  // pair resets its local registration count, not the stage's observed estimate.
  const observations = [[0, 0], [2, 2], [3, 3], [0, 3], [2, 3], [4, 4], [0, 4], [6, 6], [0, 6]];
  const events: PipelineEvent[] = [];
  function View({ event }: { event: PipelineEvent }) {
    const message = useProgressMessage('running', 'reconstructing', events, null, event);
    return <TaskProgress status="running" stage="reconstructing" progress={event.progress} stageProgress={event.stageProgress}
      progressUnit={event.unit} message={message} showRuntimePanel={false} logs={[]} />;
  }
  try {
    for (const [index, [current, stageProgress]] of observations.entries()) {
      const event = { sequence: index + 1, kind: 'progress', stage: 'reconstructing', engine: 'colmap',
        operation: { id: 8, attempt: 1 }, current, total: 90, unit: 'registeredImages', stageProgress,
        progress: 45 + stageProgress * .13, indeterminate: false,
        message: current === 0 ? 'Registering initial image pair' : `已注册 ${current} 张图像`,
      } as PipelineEvent;
      events.push(event);
      const saved = structuredClone(event);
      await act(async () => root.render(<LanguageProvider><View event={event} /></LanguageProvider>));
      expect(container.querySelector('.current-message')?.textContent).toBe(locale === 'en'
        ? 'Rebuilding the captured scene. This step may take a while. Please wait.'
        : '正在还原拍摄场景。此步骤可能耗时较长，请耐心等待');
      expect(container.querySelector('.execution-row.active .stage-percentage')?.textContent).toBe(`${stageProgress.toFixed(1)}%`);
      expect(event).toEqual(saved);
      expect(events.at(-1)?.current).toBe(current);
    }
  } finally { await act(async () => root.unmount()); localStorage.clear(); }
});

it.each(['zh-CN', 'en'] as const)('suppresses only ordinary Bridge Mapper counters under validation, preserving real validation and panorama counters (%s)', async locale => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  localStorage.setItem('ooo-splat-language', locale);
  const container = document.createElement('div'), root = createRoot(container);
  function Caption({ current, unit, substage }: { current: number; unit: string; substage?: string }) {
    const event = { kind: 'progress', stage: 'validatingReconstruction', current, total: 90, unit, substage } as PipelineEvent;
    return <p>{useProgressMessage('running', 'validatingReconstruction', [event], null, event)}</p>;
  }
  try {
    for (const current of [0, 2, 6, 0, 2, 3, 0]) {
      await act(async () => root.render(<LanguageProvider><Caption current={current} unit="registeredImages" /></LanguageProvider>));
      expect(container.textContent).toBe(locale === 'en'
        ? 'Checking the reconstruction. This step may take a while. Please wait.'
        : '正在检查重建结果。此步骤可能耗时较长，请耐心等待');
    }
    await act(async () => root.render(<LanguageProvider><Caption current={8} unit="images" /></LanguageProvider>));
    expect(container.textContent).toBe(locale === 'en' ? 'Checking the reconstruction (8/90)' : '正在检查重建结果（8/90）');
    await act(async () => root.render(<LanguageProvider><Caption current={3} unit="registeredImages" substage="panoramaReconstruction" /></LanguageProvider>));
    expect(container.textContent).toBe(locale === 'en' ? 'Checking the reconstruction (3/90)' : '正在检查重建结果（3/90）');
  } finally { await act(async () => root.unmount()); localStorage.clear(); }
});

it('keeps ordinary preparation in the Splat node and never borrows stale Brush iterations', async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  localStorage.setItem('ooo-splat-language', 'en');
  const container = document.createElement('div'), root = createRoot(container);
  const oldTraining = { phase: 'training', processId: 999, training: { iteration: 8000, total: 8000 } } as import('../types/pipeline').RuntimeSnapshot;
  function Caption({ substage }: { substage: string }) {
    const message = useProgressMessage('running', 'trainingSplats', [], oldTraining, { substage, current: 12, total: 251, unit: 'images' });
    return <TaskProgress status="running" stage="trainingSplats" substage={substage} progress={60} message={message} runtime={oldTraining} remainingSeconds={50} logs={[]} />;
  }
  try {
    await act(async () => root.render(<LanguageProvider><Caption substage="trainingPreparation" /></LanguageProvider>));
    expect(container.querySelector('.current-message')?.textContent).toBe('Preparing training images 12/251');
    expect(container.querySelector('.stage-timeline li.active b')?.textContent).toBe('Splat training');
    expect(container.querySelector('.training-remaining')).toBeNull();
    expect(container.querySelector('.runtime-step-heading')).toBeNull();
    expect(container.querySelector('.runtime-panel')?.textContent).not.toMatch(/8,000|999/);
    const panel = container.querySelector('.runtime-panel');
    for (const substage of ['trainingValidation', 'trainingCheckpoint']) {
      await act(async () => root.render(<LanguageProvider><Caption substage={substage} /></LanguageProvider>));
      expect(container.querySelector('.runtime-panel')).toBe(panel);
      expect(container.querySelector('.runtime-step-heading')).toBeNull();
      expect(container.querySelector('.training-remaining')).toBeNull();
    }
  } finally { await act(async () => root.unmount()); localStorage.clear(); }
});

it('does not reuse face counts or cleared counters when displaying the common training caption', async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  localStorage.setItem('ooo-splat-language', 'en');
  const container = document.createElement('div'), root = createRoot(container);
  const event = { kind: 'progress', stage: 'trainingSplats', substage: 'panoramaTrainingPreparation', current: 72, total: 228, unit: 'panoramaFaces' } as PipelineEvent;
  function Caption() { return <p>{useProgressMessage('running', 'trainingSplats', [event], null, { current: null, total: null, substage: 'training', unit: 'steps' })}</p>; }
  try {
    await act(async () => root.render(<LanguageProvider><Caption /></LanguageProvider>));
    expect(container.textContent).toContain('Generating Gaussian splats');
    expect(container.textContent).toContain('Please wait');
    expect(container.textContent).not.toMatch(/72|228/);
  } finally { await act(async () => root.unmount()); localStorage.clear(); }
});
