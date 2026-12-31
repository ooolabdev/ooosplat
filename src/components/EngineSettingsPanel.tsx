import { ChevronDown, RotateCcw } from 'lucide-react';
import { useId, useState } from 'react';
import { useI18n, type Locale } from '../i18n';
import { componentHardwareMessage, componentMessage, componentPlan, hardwareAllows, refreshComponentCatalog, type ComponentState } from '../lib/optionalComponents';
import { componentBlock, customRecipeIssue, hardwareBlock, type EngineDevice, type engineInputIssue } from '../app/engineProject';
import {
  argumentRange, defaultEngineArgs, engineDescriptions, engineFields, engineLevels, engineNames, profileFor,
  requiredComponents, selectLevel, setArgument, sfmEngines, trainingEngines, updateProfile,
  type Engine, type EngineSettings, type Field, type OptionalEngine, type SfmEngine, type TrainingEngine,
} from '../app/engineSettings';
import type { Quality } from '../types/pipeline';
import './engineSettings.css';

export type ManageEngines = (kind: 'sfm' | 'train', target?: OptionalEngine) => void;
type InputIssue = ReturnType<typeof engineInputIssue>;

const inputMessages = {
  reshoot: ['补拍请改用预设档位。', 'Choose a preset for additional captures.'],
  geometry: ['请关闭几何辅助，或改用预设档位。', 'Turn off geometry assistance or choose a preset.'],
  colmap: ['导入 COLMAP 模型时请改用预设档位。', 'Choose a preset to import a COLMAP model.'],
  camera: ['素材尺寸或相机参数不一致，或无法确认兼容性，请使用预设档位。', 'Image sizes or camera settings differ or could not be matched. Use a preset.'],
  duplicate: ['请移除重复添加的素材。', 'Remove duplicate sources.'],
  checking: ['正在检查画面尺寸、相机参数和透明度…', 'Checking dimensions, camera settings and transparency…'],
  rgbTraining: ['InstantGS 需要 RGB 彩色图片。', 'InstantGS requires RGB photos.'],
  rgb8: ['当前重建方式需要 8 位 RGB 照片。', 'This method needs 8-bit RGB photos.'],
  path: ['请重新选择原始素材。', 'Select the original media again.'],
  insv: ['INSV 素材请改用预设档位。', 'Choose a preset for INSV files.'],
  panorama: ['全景素材请改用预设档位。', 'Choose a preset for panoramas.'],
  mask: ['自定义档不支持前景和背景遮罩。', 'Custom does not support foreground or background masks.'],
  alpha: ['自定义档不支持透明背景，请使用预设档位。', 'For transparent media, choose a preset.'],
  matching: ['当前重建方式不支持按顺序匹配照片。', 'This method cannot match photos in sequence.'],
  minCount: ['至少需要 2 张照片或视频帧。', 'At least 2 photos or video frames are required.'],
  flashCount: ['FlashSfM 至少需要 3 张照片或视频帧。', 'FlashSfM needs at least 3 photos or video frames.'],
  vggtCount: ['VGGT-μ 最多支持 32 张照片或视频帧。请减少照片或降低抽帧率。', 'VGGT-μ accepts up to 32 photos or video frames. Use fewer photos or lower the sampling rate.'],
} satisfies Record<NonNullable<InputIssue>, [string, string]>;

export function engineInputMessage(locale: Locale, issue: NonNullable<InputIssue>, count?: number | null) {
  if (count && issue === 'vggtCount') return locale === 'zh-CN'
    ? `当前共 ${count} 张画面，VGGT-μ 最多支持 32 张。` : `There are ${count} views. VGGT-μ accepts up to 32.`;
  return inputMessages[issue][locale === 'zh-CN' ? 0 : 1];
}

interface PanelProps {
  settings: EngineSettings;
  quality?: Quality;
  onChange: (settings: EngineSettings) => void;
  components: ComponentState;
  device?: EngineDevice;
  disabled: boolean;
  onManage: ManageEngines;
  trainingOnly?: boolean;
  brushOnly?: boolean;
  issue?: InputIssue;
  frameCount?: number | null;
  onPreset?: () => void;
  onResetMatching?: () => void;
}

function LevelPicker({ label, labels, level, disabled, onChange }: {
  label: string;
  labels: string[];
  level?: Quality;
  disabled: boolean;
  onChange: (level: Quality) => void;
}) {
  const name = useId();
  return <div className="engine-level-row">
    <span id={name}>{label}</span>
    <div className="engine-levels" role="radiogroup" aria-labelledby={name}>
      {engineLevels.map((value, index) => <label key={value}>
        <input type="radio" name={name} value={value} checked={level === value}
          disabled={disabled} onChange={() => onChange(value)} />
        <span>{labels[index]}</span>
      </label>)}
    </div>
  </div>;
}

const fieldCopy: Record<Field, [string, string, string, string, string, string]> = {
  features: ['特征点上限', 'Feature limit', '每张图最多提取的点数', 'Maximum points per image', '个', 'pts'],
  matches: ['参与匹配的点数', 'Points to match', '不超过特征点上限', 'No more than the feature limit', '个', 'pts'],
  image: ['分析分辨率', 'Analysis resolution', '分析时的图片长边上限', 'Longest edge used for analysis', 'px', 'px'],
  steps: ['训练次数', 'Training steps', '次数越多，耗时越长', 'More steps take longer', '次', 'steps'],
  trainingEdge: ['训练分辨率', 'Training resolution', '训练时的图片长边上限', 'Longest edge used for training', 'px', 'px'],
};

function fieldSummary(key: Field, value: string, zh: boolean) {
  return ({
    features: zh ? '特征点 ' + value : value + ' features',
    matches: zh ? '匹配 ' + value : value + ' matches',
    image: (zh ? '分析 ' : 'Analysis ') + value + ' px',
    steps: zh ? '训练 ' + value + ' 次' : value + ' steps',
    trainingEdge: (zh ? '长边 ' : 'Edge ') + value + ' px',
  })[key];
}

function EngineParameters({ id, title, training, settings, quality = 'balanced', disabled, onChange }:
  Pick<PanelProps, 'settings' | 'quality' | 'disabled' | 'onChange'> & { id: Engine; title: string; training: boolean }) {
  const { t, locale, formatNumber } = useI18n();
  const zh = locale === 'zh-CN';
  const [expanded, setExpanded] = useState(false);
  const fineId = useId();
  const { level, value, text, adjusted, issue } = profileFor(settings, id, quality);
  const open = expanded || !!issue;
  const fields = engineFields[id];
  const labels = engineLevels.map(key => t(`quality.${key}`));
  const original = zh ? '原图' : 'Original';
  const summary = fields.map(field => value(field) === 'source'
    ? (zh ? '原图尺寸' : 'Original size')
    : fieldSummary(field.key, formatNumber(Number(value(field))), zh)).join(' · ');
  const levelLabel = t(`quality.${level}`);
  const changed = zh ? '已微调' : 'Adjusted';
  const resetLabel = zh ? '恢复' + levelLabel + '档' : 'Reset to ' + levelLabel;
  return <>
    <LevelPicker label={training ? (zh ? '训练质量' : 'Training quality') : (zh ? '重建质量' : 'Reconstruction quality')}
      labels={labels} level={level} disabled={disabled}
      onChange={next => onChange(selectLevel(settings, id, quality, next))} />
    <div className="engine-tip">
      <div className="engine-summary-line">
        <span aria-live="polite">{issue ? (zh ? '请检查输入值' : 'Check these values') :
          adjusted ? open ? changed : changed + (zh ? '：' : ': ') + summary : summary}</span>
        {adjusted && open && <button type="button" className="engine-link engine-reset" disabled={disabled}
          onClick={() => onChange(updateProfile(settings, id, level))}>
          <RotateCcw size={12} aria-hidden="true" />{resetLabel}
        </button>}
      </div>
      <button type="button" className="engine-link engine-fine-toggle" disabled={disabled || !!issue}
        aria-expanded={open} aria-controls={open ? fineId : undefined}
        aria-label={zh ? title + '精确调整' : 'Fine-tune ' + title.toLowerCase()}
        onClick={() => setExpanded(!open)}>
        {zh ? '精确调整' : 'Fine-tune'}<ChevronDown size={12} aria-hidden="true" />
      </button>
    </div>
    {open && <div className="engine-fine" id={fineId}>
      {issue === 'text' && <span className="engine-issue" role="alert">
        {zh ? '保存的设置无效，请恢复当前档位。' : 'These saved settings are invalid. Reset this level.'}
      </span>}
      {fields.map(field => {
        const { option, key } = field;
        const { min, max, step } = argumentRange(field, text);
        const copy = fieldCopy[key];
        const fieldId = fineId + '-' + key;
        const invalid = issue === option;
        const base = field.values[engineLevels.indexOf(level)];
        const nativeSize = base === 'source';
        const stepHint = step > 1 ? zh ? '，且为 ' + step + ' 的倍数' : ' in multiples of ' + step : '';
        const range = formatNumber(min) + '–' + formatNumber(max);
        return <div className="engine-number" key={key}>
          <div>
            <label htmlFor={fieldId}>{copy[zh ? 0 : 1]}</label>
            <small id={fieldId + '-hint'}>{copy[zh ? 2 : 3]}</small>
          </div>
          <div className="engine-value">
            <input id={fieldId} type="number" min={min} max={max} step={step} required={!nativeSize} data-option={option}
              placeholder={nativeSize ? original : undefined}
              disabled={disabled} aria-invalid={invalid} value={value(field) === 'source' ? '' : value(field)}
              aria-describedby={fieldId + '-hint' + (invalid ? ' ' + fieldId + '-issue' : '')}
              onChange={event => {
                const raw = event.currentTarget.value;
                const stockDefault = (id === 'brush' || id === 'colmap') && raw === (nativeSize ? '' : String(base));
                onChange(updateProfile(settings, id, level, setArgument(text, option, stockDefault ? false : raw)));
              }} />
            <span>{copy[zh ? 4 : 5]}</span>
          </div>
          {invalid && <span id={fieldId + '-issue'} className="engine-issue" role="alert">
            {zh ? '请输入 ' + range + ' 之间的整数' + stepHint + '。' : 'Enter an integer in the range ' + range + stepHint + '.'}
          </span>}
        </div>;
      })}
    </div>}
  </>;
}

function CheckAgain({ disabled }: { disabled: boolean }) {
  const { t } = useI18n();
  return <button type="button" className="engine-link" disabled={disabled}
    onClick={() => void refreshComponentCatalog(true)}>{t('geometry.checkAgain')}</button>;
}

function ComponentNotice({ id, components, device, disabled, onManage, fallback }: {
  id: OptionalEngine;
  fallback: () => void;
} & Pick<PanelProps, 'components' | 'device' | 'disabled' | 'onManage'>) {
  const { t, locale } = useI18n();
  const { catalog, loading, active } = components;
  if (loading || !catalog) return null;
  const item = catalog.items.find(part => part.id === id);
  const issue = componentBlock(item, device);
  if (!issue) {
    return item?.compatibility.state === 'limited' ? <div className="engine-status" role="status">
      {t(componentMessage(item.compatibility.reason, 'parts.limited'))}
    </div> : null;
  }
  const hardware = !!item && !!hardwareBlock(item,device);
  const label = id === 'instantgs' ? 'Brush' : 'COLMAP';
  return <div className="engine-status engine-warning" role="status">
    <span>{engineNames[id]} · {hardware ? componentHardwareMessage(item, locale, device, issue) : t(issue)}</span>
    {hardware && device && <button type="button" className="engine-link" disabled={disabled} onClick={fallback}>
      {locale === 'zh-CN' ? '改用 ' : 'Use '}{label}
    </button>}
    {hardware ? <CheckAgain disabled={disabled || !!active} /> :
      <button type="button" className="engine-link" disabled={disabled} aria-label={t('parts.obtain') + ' · ' + engineNames[id]}
        onClick={() => onManage(id === 'instantgs' ? 'train' : 'sfm', id)}>{issue === 'parts.updateRequired'
          ? (locale === 'zh-CN' ? '更新组件' : 'Update component') : t('parts.obtain')}</button>}
  </div>;
}

function EngineStage({ stage, settings, quality = 'balanced', onChange, components, disabled, device, onManage, brushOnly, issue }:
  PanelProps & { stage: 'sfm' | 'train' }) {
  const { t, locale } = useI18n();
  const zh = locale === 'zh-CN';
  const selectId = useId();
  const training = stage === 'train';
  const title = training ? t('parts.train') : t('parts.sfm');
  const id = training ? settings.trainer : settings.sfm;
  const options = training ? trainingEngines : sfmEngines;
  const change = (patch: Partial<EngineSettings>) => onChange({ ...settings, ...patch, custom: true });
  return <section className="engine-recipe" data-engine={id} aria-label={title}>
    <div className="engine-method">
      <div>
        <label htmlFor={selectId}>{title}</label>
        {id === 'flashsfm' && <span className="engine-range">{zh ? '3 张起' : '3+ images'}</span>}
        {id === 'vggt-mu' && <span className="engine-range">{zh ? '2 至 32 张' : '2–32 images'}</span>}
        <small id={selectId + '-hint'}>{engineDescriptions[id][zh ? 0 : 1]}</small>
      </div>
      <select id={selectId} data-engine-stage={stage} disabled={disabled} value={id}
        aria-describedby={selectId + '-hint'} onChange={event => change(training
          ? { trainer: event.target.value as TrainingEngine } : { sfm: event.target.value as SfmEngine })}>
        {options.map(option => {
          const intro = engineDescriptions[option][zh ? 0 : 1];
          if (option === 'colmap' || option === 'brush') return <option key={option} value={option}
            data-intro={intro} title={intro}>{engineNames[option]}</option>;
          const item = components.catalog?.items.find(part => part.id === option);
          const blocked = (option === 'instantgs' && !!brushOnly) || !hardwareAllows(item);
          const note = blocked ? t(components.loading ? 'parts.loading' : 'common.unavailable')
            : !item?.installed ? t('parts.notAdded') : '';
          return <option key={option} value={option} disabled={blocked} data-intro={intro} title={intro}>
            {engineNames[option]}{note && ' · ' + note}
          </option>;
        })}
      </select>
    </div>
    {!issue && id !== 'colmap' && id !== 'brush' &&
      <ComponentNotice id={id} components={components} device={device} disabled={disabled} onManage={onManage}
        fallback={() => change(training ? { trainer: 'brush' } : { sfm: 'colmap' })} />}
    <EngineParameters key={id} id={id} title={title} training={training} settings={settings}
      quality={quality} disabled={disabled} onChange={onChange} />
  </section>;
}

/** Keep the next useful action next to Start, even when the recipe is scrolled out of view. */
export function GenerationBlockNotice({ settings, components, device, issue, onManage, onPreset, onRefresh, disabled }:
  Pick<PanelProps, 'components' | 'device' | 'issue' | 'onManage' | 'disabled'> & {
    settings?: EngineSettings; onPreset: () => void; onRefresh: () => void;
  }) {
  const { locale, t } = useI18n();
  const zh = locale === 'zh-CN';
  const { catalog, loading, active } = components;
  const notice = (reason: string, action?: string, run?: () => void, allowPreset = true) =>
    <div className="engine-status generation-block" role="status">
      <span>{reason}</span>
      {action && run && <button type="button" className="engine-link" disabled={disabled} onClick={run}>{action}</button>}
      {settings && allowPreset && <button type="button" className="engine-link" disabled={disabled} onClick={onPreset}>
        {issue === 'mask' ? (zh ? '切回平衡并保留遮罩' : 'Switch to Balanced and keep masks')
          : (zh ? '改用内置方案' : 'Use built-in preset')}
      </button>}
    </div>;
  if (issue) return notice(engineInputMessage(locale, issue));
  if (!device) return notice(t('parts.gpuRequired'), t('geometry.checkAgain'), onRefresh, false);
  if (!settings) return null;
  if (customRecipeIssue(settings)) return notice(zh ? '请修正上方标出的参数。' : 'Check the highlighted parameters above.');
  if (loading || active) return notice(t(loading ? 'parts.loading' : 'parts.busy'), undefined, undefined, false);
  if (!catalog) return notice(t('parts.catalogError'), t('geometry.checkAgain'), () => void refreshComponentCatalog());
  for (const id of requiredComponents(settings)) {
    const item = catalog.items.find(part => part.id === id);
    const block = componentBlock(item, device);
    if (!block) continue;
    if (item && hardwareBlock(item, device)) {
      return notice(engineNames[id] + ' · ' + componentHardwareMessage(item, locale, device, block),
        t('geometry.checkAgain'), () => void refreshComponentCatalog());
    }
    const plan = item && componentPlan(item, catalog);
    const action = plan?.published ? t('parts.obtain') : t('parts.title');
    return notice(engineNames[id] + ' · ' + t(block), action, () => onManage(id === 'instantgs' ? 'train' : 'sfm', id));
  }
  return null;
}

function CatalogStatus({ components, settings, trainingOnly, disabled, device }:
  Pick<PanelProps, 'components' | 'settings' | 'trainingOnly' | 'disabled' | 'device'>) {
  const { t, locale } = useI18n();
  const { catalog, loading, active, error } = components;
  if (loading || active || !catalog) {
    return <div className="engine-status" role="status">
      <span>{t(loading ? 'parts.loading' : active ? 'parts.busy' : error ?? 'parts.catalogError')}</span>
      {!loading && !active && <CheckAgain disabled={disabled} />}
    </div>;
  }
  // A single hardware limitation can disable several choices before they can be selected.
  const reasons = new Map<string, string[]>();
  for (const item of catalog.items) {
    if (!Object.hasOwn(defaultEngineArgs, item.id) || (trainingOnly && item.id !== 'instantgs')) continue;
    if (item.id === settings.sfm || item.id === settings.trainer || hardwareAllows(item)) continue;
    const reason = componentHardwareMessage(item, locale, device, componentBlock(item) ?? 'parts.unsupported');
    reasons.set(reason, [...(reasons.get(reason) ?? []), item.name]);
  }
  if (!reasons.size) return null;
  return <div className="engine-status" role="status">
    <div>{Array.from(reasons, ([reason, names]) => <div key={reason}>
      {names.join(locale === 'zh-CN' ? '、' : ', ')} · {reason}
    </div>)}</div>
    <CheckAgain disabled={disabled} />
  </div>;
}

export function EngineSettingsPanel(props: PanelProps) {
  const { disabled, trainingOnly, issue, onResetMatching, onPreset, settings, onChange, frameCount } = props;
  const { locale } = useI18n();
  const zh = locale === 'zh-CN';
  const useColmap = issue === 'vggtCount' || issue === 'flashCount' || issue === 'rgb8' || issue === 'matching';
  return <div className="engine-panel">
    {onPreset && !trainingOnly && <p className="engine-scope">{zh
      ? '支持普通图片和视频，可混合添加相机参数一致的素材。不支持透明背景、遮罩及全景素材。'
      : 'Use photos and videos with matching camera settings. Transparent backgrounds, masks and panoramas are not supported.'}</p>}
    {issue && <div className={issue === 'checking' ? 'engine-status' : 'engine-status engine-warning'} role="status">
      <span>{engineInputMessage(locale, issue, frameCount)}</span>
      {issue === 'matching' && onResetMatching && <button type="button" className="engine-link" disabled={disabled}
        onClick={onResetMatching}>{zh ? '改用默认匹配方式' : 'Use default matching'}</button>}
      {useColmap && settings.sfm !== 'colmap' && <button type="button" className="engine-link" disabled={disabled}
        onClick={() => onChange({ ...settings, custom: true, sfm: 'colmap' })}>{zh ? '改用 COLMAP' : 'Use COLMAP'}</button>}
      {issue === 'rgbTraining' && <button type="button" className="engine-link" disabled={disabled}
        onClick={() => onChange({ ...settings, custom: true, trainer: 'brush' })}>{zh ? '改用 Brush' : 'Use Brush'}</button>}
      {onPreset && !useColmap && issue !== 'rgbTraining' && !['checking','minCount','path','duplicate'].includes(issue) &&
        <button type="button" className="engine-link" disabled={disabled} onClick={onPreset}>
          {issue === 'mask' ? (zh ? '切换至平衡并保留遮罩' : 'Switch to Balanced and keep masks')
            : (zh ? '切换至平衡' : 'Switch to Balanced')}
        </button>}
    </div>}
    {!trainingOnly && <EngineStage {...props} stage="sfm" />}
    <EngineStage {...props} stage="train" />
    {!issue && <CatalogStatus {...props} />}
  </div>;
}
