import { useRef, useState } from 'react';
import { X } from 'lucide-react';
import { PhotoConfirmation } from './EngineContinuation';
import type { TrainingSource } from '../app/trainingHistory';
import { argumentIssue, defaultEngines, engineFields, engineLevels, setArgument, type EngineSettings } from '../app/engineSettings';
import { buildEngineRequest, componentBlock, engineCountIssue, enginesReady, requiredCoreReady, trainingOptions, type GenerationRequest } from '../app/engineProject';
import { useI18n } from '../i18n';
import { useOptionalComponents } from '../lib/optionalComponents';
import type { EngineStatus, GpuSelection, HardwareSettingsView, Quality, ImageMatchingStrategy } from '../types/pipeline';
import { useConfirmationDialog } from './DesktopControl';
import { EngineSettingsPanel, type ManageEngines } from './EngineSettingsPanel';
import { defaultDevice, deviceSelection, GenerationGpuSelector, selectedDevice } from './GenerationHardwarePanel';

export interface Retraining {
  source: TrainingSource;
  projectId: string;
  name: string;
  input: string;
  revision: number;
  trainer: EngineSettings['trainer'];
  quality: Quality;
  registeredImages?: number | null;
  trainingSteps?: number | null;
  parameters?: Record<string, number | boolean> | null;
  gpu?: GpuSelection | null;
  photos?: boolean;
  frameCount?: number | null;
  previousSfm?: import('../app/executionHistory').ExecutionRecord | null;
}

interface Props {
  target: Retraining;
  hardware: HardwareSettingsView | null;
  engines: EngineStatus[];
  onManage: ManageEngines;
  onRefresh: () => void;
  onClose: () => void;
  onStart: (request: GenerationRequest) => void;
}

export function RetrainDialog({ target, hardware, engines, onManage, onRefresh, onClose, onStart }: Props) {
  const { t, locale } = useI18n();
  const zh = locale === 'zh-CN';
  const dialog = useConfirmationDialog();
  const submitted = useRef(false);
  const { source, quality } = target;
  const reconstruct = source.continuation === 'extract';
  const title = reconstruct ? (zh ? '继续重建' : 'Continue reconstruction')
    : source.continuation ? (zh ? '继续训练' : 'Continue training') : (zh ? '再次训练' : 'Train again');
  const [edited, change] = useState<EngineSettings>();
  const [accepted, setAccepted] = useState(false);
  const [matching, setMatching] = useState<ImageMatchingStrategy | ''>(target.previousSfm?.matching ?? '');
  const [selection, select] = useState<GpuSelection | null | undefined>(target.gpu);
  const device = selection ? selectedDevice(hardware, selection) : defaultDevice(hardware);
  const components = useOptionalComponents(source.instantgs);
  const available = (id: string) => !componentBlock(components.catalog?.items.find(item => item.id === id), device);
  const settings = edited ?? inheritedSettings(target, available);
  const count = target.frameCount;
  const warning = !!(reconstruct && target.photos && (count == null || (count >= 2 && count < 30)));
  const order = !!(reconstruct && target.photos && settings.sfm === 'colmap' && (count == null || count > 100));
  const issue = reconstruct ? engineCountIssue(settings.sfm, count) : null;
  const coreReady = requiredCoreReady(settings, engines, false, !reconstruct);
  const optional = settings.trainer !== 'brush' || (reconstruct && settings.sfm !== 'colmap');
  const ready = coreReady && device && enginesReady(settings, components.catalog, device, !reconstruct)
    && (!optional || (!components.loading && !components.active)) && !issue
    && (!warning || accepted) && (!order || !!matching);
  function submit() {
    if (!ready || !device || submitted.current) return;
    submitted.current = true;
    const gpu = device.localDeviceId;
    if (source.origin) {
      const request = buildEngineRequest(settings, target.input, target.name, quality, gpu, source.origin);
      if (order && matching) request.matching = matching;
      if (warning && accepted) request.acceptSmallImageWarning = true;
      onStart({ ...request, expectedArtifactId: source.expectedArtifactId });
    } else {
      onStart({ original: true, projectId: target.projectId, expectedArtifactId: source.expectedArtifactId,
        trainer: settings.trainer, gpu, quality: settings.quality?.brush ?? quality,
        ...trainingOptions(settings),
      });
    }
  }
  return <dialog ref={dialog} className="retrain-dialog" aria-labelledby="retrain-heading"
    onCancel={event => { event.preventDefault(); onClose(); }}>
    <header>
      <h2 id="retrain-heading">{title}</h2>
      <button type="button" aria-label={t('common.close')} onClick={onClose}><X size={17} /></button>
    </header>
    <div className="retrain-body">
      <div className="retrain-project">
        <strong title={target.name}>{target.name}</strong>
        <span>{zh ? '档位' : 'Quality'}　{t('quality.custom')}</span>
      </div>
      {reconstruct ? <p>{zh
        ? `复用已整理的${count ? ' ' + count + ' 张' : ''}画面，无需重新抽帧。`
        : `Reuse the extracted views${count ? ' (' + count + ')' : ''} without extracting them again.`}</p> :
      <p>{zh
        ? `复用已有的相机重建结果${target.registeredImages ? `（${target.registeredImages} 个拍摄位置）` : ''}，无需重新抽帧或重建。`
        : `Reuse the existing reconstruction${target.registeredImages ? ` (${target.registeredImages} camera positions)` : ''}. Frame extraction and reconstruction will not run again.`}</p>}
      <div className="quality-settings">
        <EngineSettingsPanel settings={settings} quality={quality} onChange={change} components={components}
          trainingOnly={!reconstruct} brushOnly={!source.instantgs} disabled={false} device={device}
          issue={issue} frameCount={count}
          onManage={(category, target) => { onClose(); onManage(category, target); }} />
      </div>
      {!coreReady && <p className="engine-issue" role="status">{t('parts.packageMissing')}</p>}
      <PhotoConfirmation count={count} warning={warning} order={order} accepted={accepted}
        setAccepted={setAccepted} matching={matching} setMatching={setMatching} />
      <GenerationGpuSelector hardware={hardware} disabled={false} onSelect={select}
        selection={selection ?? (device && deviceSelection(device))} onRefresh={onRefresh} />
      <p>{zh ? '训练成功后自动使用新模型，原模型仍可在原训练节点预览。'
        : 'The new model becomes current after successful training. Preview the previous model from its training step.'}</p>
    </div>
    <footer>
      <button type="button" className="secondary-action" onClick={onClose}>{t('common.cancel')}</button>
      <button type="button" className="primary-action" disabled={!ready} onClick={submit}>
        {reconstruct ? (zh ? '开始重建并训练' : 'Reconstruct and train') : (zh ? '开始训练' : 'Start training')}
      </button>
    </footer>
  </dialog>;
}

/** Hydrate only validated, typed values from this branch's successful receipts. */
export function inheritedSettings(target: Retraining, available: (id: string) => boolean): EngineSettings {
  const { source, previousSfm, quality } = target;
  const recorded = previousSfm?.engine ?? previousSfm?.summary;
  const sfm = source.origin?.reconstructedBy
    ?? ((recorded === 'flashsfm' || recorded === 'vggt-mu') && available(recorded) ? recorded : 'colmap');
  const trainer = source.instantgs && target.trainer === 'instantgs' && available('instantgs') ? 'instantgs' : 'brush';
  const args: EngineSettings['args'] = {};
  const { iterations, whiteBackground, requestedMaxResolution } = target.parameters ?? {};
  let previous = '';
  if (trainer === 'instantgs' && typeof iterations === 'number') {
    previous = `--iterations ${iterations} --skip-lpips${whiteBackground === true ? ' --white-background' : ''}`;
  } else if (target.trainer === 'brush') {
    for (const field of engineFields.brush) {
      const value = field.key === 'steps' ? target.trainingSteps : requestedMaxResolution;
      if (typeof value === 'number' && value !== field.values[engineLevels.indexOf(quality)]) {
        previous = setArgument(previous, field.option, String(value));
      }
    }
  }
  if (previous && !argumentIssue(trainer, previous)) args[trainer] = previous;
  if (source.continuation === 'extract' && sfm === recorded && previousSfm?.engineParameters) {
    const { maxFeatures, maxMatches, maxImageSize, imageSize, optPp } = previousSfm.engineParameters;
    let value = '';
    for (const field of engineFields[sfm]) {
      const actual = field.key === 'features' ? maxFeatures : field.key === 'matches' ? maxMatches
        : sfm === 'colmap' ? maxImageSize : imageSize;
      if (typeof actual === 'number') value = setArgument(value, field.option, String(actual));
    }
    if (sfm === 'flashsfm' && optPp) value = setArgument(value, '--opt-pp', true);
    if (value && !argumentIssue(sfm, value)) args[sfm] = value;
  }
  return { ...defaultEngines, custom: true, sfm, trainer, args, quality: {
    colmap: previousSfm?.sfmQuality ?? 'balanced',
    brush: target.trainer === 'brush' ? quality : 'balanced',
  } };
}
