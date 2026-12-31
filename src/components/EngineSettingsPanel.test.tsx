// @vitest-environment jsdom
import { act, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { defaultEngineArgs, defaultEngines, engineNames, type EngineSettings, type OptionalEngine } from '../app/engineSettings';
import { LanguageProvider, translate } from '../i18n';
import { refreshComponentCatalog, type ComponentItem } from '../lib/optionalComponents';
import { EngineSettingsPanel, GenerationBlockNotice } from './EngineSettingsPanel';

vi.mock('../lib/optionalComponents', async original => ({
  ...await original<typeof import('../lib/optionalComponents')>(), refreshComponentCatalog: vi.fn(),
}));

function component(id: OptionalEngine): ComponentItem {
  return {
    id, name: engineNames[id], description: { zh: '', en: '' }, version: '1', installedVersion: '1',
    installed: true, usable: true, invalid: false, partial: 0, downloadBytes: 0, installedBytes: 0, requiredBytes: 0,
    available: true, online: true, dependencies: [], parameters: {},
    compatibility: { state: 'supported', reason: null, compatibleGpus: ['gpu'], requirements: {} },
  };
}

let host: HTMLDivElement, root: Root;
let props: ComponentProps<typeof EngineSettingsPanel>;
let flash: ComponentItem, vggt: ComponentItem, instant: ComponentItem;

function render() {
  root.render(<LanguageProvider><EngineSettingsPanel {...props} /></LanguageProvider>);
}
function update(settings: EngineSettings) {
  props = { ...props, settings };
  render();
}

beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  localStorage.setItem('ooo-splat-language', 'zh-CN');
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  flash = component('flashsfm');
  vggt = component('vggt-mu');
  instant = component('instantgs');
  props = {
    settings: defaultEngines, onChange: update, quality: 'high', disabled: false, onManage: vi.fn(),
    device: { localDeviceId: 'gpu', colmapCompatible: true, colmapGpuIndex: 0 },
    components: { catalog: { root: '', freeBytes: null, items: [flash, vggt, instant] } },
  };
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  localStorage.clear();
  vi.clearAllMocks();
});

const click = (selector: string) => act(async () => host.querySelector<HTMLElement>(selector)!.click());
it('offers the first missing component or a preset, without installing or starting', async () => {
  Object.assign(flash, { installed: false, usable: false, online: false });
  Object.assign(instant, { installed: false, usable: false });
  const preset = vi.fn();
  const refresh = vi.fn();
  await act(async () => root.render(<LanguageProvider><GenerationBlockNotice {...props}
    settings={{ ...defaultEngines, custom: true, sfm: 'flashsfm', trainer: 'instantgs' }}
    onPreset={preset} onRefresh={refresh} /></LanguageProvider>));
  expect(host.textContent).toContain('FlashSfM');
  expect(host.textContent).not.toContain('InstantGS');
  expect(host.textContent).toContain('获取组件');
  await click('button:first-of-type');
  expect(props.onManage).toHaveBeenCalledWith('sfm', 'flashsfm');
  await click('button:last-of-type');
  expect(preset).toHaveBeenCalledOnce();
  expect(refresh).not.toHaveBeenCalled();
});
const field = (flag: string) => host.querySelector<HTMLInputElement>('[data-option="--' + flag + '"]')!;
const level = (id: string) => host.querySelector<HTMLInputElement>('[data-engine="' + id + '"] input[type=radio]:checked')?.value;
const setNumber = (flag: string, value: string) => act(async () => {
  const input = field(flag);
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input, value);
  input.dispatchEvent(new Event('input', { bubbles: true }));
});
const select = (stage: 'sfm' | 'train', id: string) => act(async () => {
  const input = host.querySelector<HTMLSelectElement>('[data-engine-stage="' + stage + '"]')!;
  input.value = id;
  input.dispatchEvent(new Event('change', { bubbles: true }));
});

it('distinguishes a native-size Brush run from an explicit image limit at high quality', async () => {
  await act(render);
  expect(host.querySelector('[data-engine="brush"] .engine-summary-line')?.textContent).toContain('原图尺寸');
  await click('[data-engine="brush"] .engine-fine-toggle');
  expect(field('max-resolution').placeholder).toBe('原图');
  expect(field('max-resolution').value).toBe('');
  await setNumber('max-resolution', '3840');
  expect(props.settings.args.brush).toBe('--max-resolution 3840');
  await click('[data-engine="brush"] .engine-reset');
  expect(field('max-resolution').value).toBe('');
  expect(props.settings.args.brush).toBe('');
});

it('keeps both built-in qualities independent when changing methods', async () => {
  await act(render);
  expect(host.querySelectorAll('[role=radiogroup]')).toHaveLength(2);
  expect(host.querySelectorAll('input[type=radio]')).toHaveLength(6);
  expect(host.querySelectorAll('.engine-fine-toggle')).toHaveLength(2);
  expect(host.querySelector('.engine-toggle, textarea')).toBeNull();
  expect([level('colmap'), level('brush')]).toEqual(['high', 'high']);
  await click('[data-engine=colmap] input[value=fast]');
  await click('[data-engine=brush] input[value=balanced]');
  await select('sfm', 'flashsfm');
  await select('train', 'instantgs');
  await select('sfm', 'colmap');
  await select('train', 'brush');
  expect(props.settings).toEqual({ ...defaultEngines, custom: true, quality: { colmap: 'fast', brush: 'balanced' } });
  expect([level('colmap'), level('brush')]).toEqual(['fast', 'balanced']);
});

it('links matching limits, keeps the active level on manual edits and resets one method at a time', async () => {
  await act(render);
  await select('sfm', 'flashsfm');
  expect(host.querySelector('input[type=number]')).toBeNull();
  await click('.engine-fine-toggle');
  expect(field('opt-pp')).toBeNull();
  await click('[data-engine=flashsfm] input[value=high]');
  expect([field('max-features').value, field('max-matches').value]).toEqual(['16384', '8192']);
  await setNumber('max-features', '1024');
  expect(field('max-matches').max).toBe('1024');
  expect(field('max-matches').getAttribute('aria-invalid')).toBe('true');
  expect(host.querySelector('[role=alert]')?.textContent).toContain('1,024');
  await setNumber('max-matches', '512');
  expect(host.querySelector('[role=alert]')).toBeNull();
  expect(level('flashsfm')).toBe('high');
  expect(host.textContent).toContain('已微调');
  await click('[data-engine=flashsfm] input[value=balanced]');
  expect(field('max-features').value).toBe('8192');
  await click('[data-engine=flashsfm] input[value=high]');
  expect(field('max-matches').value).toBe('512');
  await select('sfm', 'vggt-mu');
  expect(host.querySelector('.engine-fine-toggle')?.getAttribute('aria-expanded')).toBe('false');
  await click('.engine-fine-toggle');
  await setNumber('image-size', '320');
  await click('.engine-fine-toggle');
  expect(host.textContent).toContain('320 px');
  await select('sfm', 'flashsfm');
  await click('.engine-fine-toggle');
  expect(field('max-features').value).toBe('1024');
  await click('.engine-reset');
  expect(props.settings.args).toEqual({ flashsfm: '--max-features 16384 --max-matches 8192', 'vggt-mu': '--image-size 320' });
  expect(field('opt-pp')).toBeNull();
  expect(level('flashsfm')).toBe('high');
});

it('shows only training when reusing cameras and preserves the hidden reconstruction settings', async () => {
  localStorage.setItem('ooo-splat-language', 'en');
  vggt.compatibility.state = 'unsupported';
  props.trainingOnly = true;
  props.settings = { ...defaultEngines, sfm: 'vggt-mu', args: { 'vggt-mu': '--image-size=384' } };
  await act(render);
  expect(host.querySelector('[data-engine-stage=sfm], [role=status]')).toBeNull();
  expect(host.textContent).not.toContain('VGGT');
  await select('train', 'instantgs');
  expect(host.textContent).toContain('1,000 steps');
  await click('.engine-fine-toggle');
  expect(host.textContent).not.toContain('Train with a white background');
  expect(host.querySelectorAll('input[type=checkbox]')).toHaveLength(0);
  expect(host.querySelectorAll('input[type=number]')).toHaveLength(1);
  expect(host.querySelector('textarea, code, [title^="--"]')).toBeNull();
  expect(host.textContent).not.toMatch(/--|LPIPS/);
  await setNumber('iterations', '');
  expect(host.querySelector('[role=alert]')?.textContent).toContain('751');
  await setNumber('iterations', '751');
  expect(host.querySelector('[role=alert]')).toBeNull();
  await click('input[value=high]');
  expect(props.settings).toMatchObject({
    custom: true, sfm: 'vggt-mu', trainer: 'instantgs',
    args: { 'vggt-mu': '--image-size=384', instantgs: '--iterations 3000 --skip-lpips' },
  });
});

it.each([
  '--unknown old-value', '--iterations 1000 --iterations=1000', '--max-features 8192',
])('repairs invalid saved arguments without exposing the old text (%s)', async text => {
  const other = '--image-size=384';
  props.settings = { ...defaultEngines, trainer: 'instantgs', args: { instantgs: text, 'vggt-mu': other } };
  await act(render);
  expect(host.textContent).not.toMatch(/--|old-value/);
  expect(host.querySelector('[role=alert]')?.textContent).toContain('保存的设置无效');
  await click('.engine-reset');
  expect(props.settings.args).toEqual({ instantgs: defaultEngineArgs.instantgs, 'vggt-mu': other });
  expect(host.querySelector('[role=alert]')).toBeNull();
});

it('groups disabled methods with the same cause and omits camera warnings when training only', async () => {
  for (const part of [flash, vggt, instant]) {
    part.compatibility.state = 'unsupported';
    part.compatibility.reason = 'COMPONENT_NVIDIA_REQUIRED';
  }
  await act(render);
  const status = () => host.querySelector('[role=status]')?.textContent;
  expect(status()).toContain('FlashSfM、VGGT-μ、InstantGS');
  expect(status()?.split(translate('zh-CN', 'parts.nvidia'))).toHaveLength(2);
  expect(host.querySelectorAll('.engine-status button')).toHaveLength(1);
  props.trainingOnly = true;
  await act(render);
  expect(status()).toContain('InstantGS');
  expect(status()).not.toMatch(/VGGT|FlashSfM/);
});

it('explains hardware restrictions for disabled methods and offers installation by stage', async () => {
  vggt.compatibility.state = 'unsupported';
  vggt.compatibility.reason = 'COMPONENT_RAM_INSUFFICIENT';
  instant.installed = false;
  flash.invalid = true;
  await act(render);
  expect(host.querySelector<HTMLOptionElement>('option[value=vggt-mu]')?.disabled).toBe(true);
  expect(host.textContent).toContain(translate('zh-CN', 'parts.ramLow'));
  await click('.engine-status .engine-link');
  expect(refreshComponentCatalog).toHaveBeenCalledWith(true);
  await select('sfm', 'flashsfm');
  await select('train', 'instantgs');
  expect(host.querySelector('[data-engine=flashsfm] .engine-status')?.textContent).toContain('需要修复');
  expect(host.querySelector('[data-engine=instantgs] .engine-status')?.textContent).toContain('未添加');
  await click('[data-engine=flashsfm] .engine-status button');
  await click('[data-engine=instantgs] .engine-status button');
  expect(vi.mocked(props.onManage).mock.calls).toEqual([['sfm', 'flashsfm'], ['train', 'instantgs']]);
});

it('supports rechecking the device, repairing input matching and locking every control', async () => {
  props.settings = { ...defaultEngines, sfm: 'flashsfm' };
  flash.compatibility.compatibleGpus = [];
  props.issue = 'matching';
  props.onResetMatching = vi.fn();
  await act(render);
  expect(host.textContent).not.toContain(translate('zh-CN', 'parts.gpuUnavailable'));
  await click('.engine-panel > .engine-warning button');
  expect(props.onResetMatching).toHaveBeenCalledOnce();
  props.issue = null;
  await act(render);
  expect(host.textContent).toContain(translate('zh-CN', 'parts.gpuUnavailable'));
  await click('.engine-recipe .engine-status button:last-child');
  expect(refreshComponentCatalog).toHaveBeenCalledWith(true);
  expect(props.onManage).not.toHaveBeenCalled();
  await click('.engine-fine-toggle');
  props.disabled = true;
  await act(render);
  expect(host.querySelector('button:enabled, select:enabled, input:enabled')).toBeNull();
});

it('keeps load, error and limited hardware notices separate', async () => {
  const loaded = props.components;
  props.components = { loading: true };
  await act(render);
  expect(host.querySelector('[role=status]')?.textContent).toBe(translate('zh-CN', 'parts.loading'));
  props.components = { error: 'parts.catalogError' };
  await act(render);
  expect(host.textContent).toContain(translate('zh-CN', 'parts.catalogError'));
  await click('.engine-status button');
  expect(refreshComponentCatalog).toHaveBeenCalledWith(true);
  props.components = loaded;
  flash.compatibility.state = 'limited';
  flash.compatibility.reason = 'COMPONENT_VRAM_UNVALIDATED';
  await act(render);
  await select('sfm', 'flashsfm');
  expect(host.querySelector('[role=status]')?.textContent).toBe(translate('zh-CN', 'parts.vramUnsupported'));
});
