import { useRef, useState } from 'react';
import { X } from 'lucide-react';
import type { TrainingSource } from '../app/trainingHistory';
import { argumentIssue, defaultEngines, engineFields, engineLevels, setArgument, type EngineSettings } from '../app/engineSettings';
import { buildEngineRequest, enginesReady, requiredCoreReady, trainingOptions, type GenerationRequest } from '../app/engineProject';
import { useI18n } from '../i18n';
import { useOptionalComponents } from '../lib/optionalComponents';
import type { EngineStatus, GpuSelection, HardwareSettingsView, Quality } from '../types/pipeline';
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
  const [settings, change] = useState<EngineSettings>(() => {
    const trainer = source.instantgs ? target.trainer : 'brush';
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
    return {
      ...defaultEngines, custom: true, sfm: source.origin?.reconstructedBy ?? 'colmap', trainer,
      args: previous && !argumentIssue(trainer, previous) ? { [trainer]: previous } : {},
    };
  });
  const [selection, select] = useState<GpuSelection | null | undefined>(target.gpu);
  const device = selection ? selectedDevice(hardware, selection) : defaultDevice(hardware);
  const components = useOptionalComponents(source.instantgs);
  const coreReady = requiredCoreReady(settings, engines, false, true);
  const ready = coreReady && device && enginesReady(settings, components.catalog, device, true)
    && (settings.trainer === 'brush' || (source.instantgs && !components.loading && !components.active));
  function submit() {
    if (!ready || !device || submitted.current) return;
    submitted.current = true;
    const gpu = device.localDeviceId;
    if (source.origin) {
      const request = buildEngineRequest(settings, target.input, target.name, quality, gpu, source.origin);
      onStart({ ...request, expectedArtifactId: source.expectedArtifactId ?? undefined });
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
      <h2 id="retrain-heading">{zh ? '再次训练' : 'Train again'}</h2>
      <button type="button" aria-label={t('common.close')} onClick={onClose}><X size={17} /></button>
    </header>
    <div className="retrain-body">
      <div className="retrain-project">
        <strong title={target.name}>{target.name}</strong>
        <span>{zh ? '档位' : 'Quality'}　{t('quality.custom')}</span>
      </div>
      <p>{zh
        ? `复用已有的相机重建结果${target.registeredImages ? `（${target.registeredImages} 个拍摄位置）` : ''}，无需重新抽帧或重建。`
        : `Reuse the existing reconstruction${target.registeredImages ? ` (${target.registeredImages} camera positions)` : ''}. Frame extraction and reconstruction will not run again.`}</p>
      <div className="quality-settings">
        <EngineSettingsPanel settings={settings} quality={quality} onChange={change} components={components}
          trainingOnly brushOnly={!source.instantgs} disabled={false} device={device}
          onManage={(category, target) => { onClose(); onManage(category, target); }} />
      </div>
      {!coreReady && <p className="engine-issue" role="status">{t('parts.packageMissing')}</p>}
      <GenerationGpuSelector hardware={hardware} disabled={false} onSelect={select}
        selection={selection ?? (device && deviceSelection(device))} onRefresh={onRefresh} />
      <p>{zh ? '训练成功后自动使用新模型，原模型仍可在原训练节点预览。'
        : 'The new model becomes current after successful training. Preview the previous model from its training step.'}</p>
    </div>
    <footer>
      <button type="button" className="secondary-action" onClick={onClose}>{t('common.cancel')}</button>
      <button type="button" className="primary-action" disabled={!ready} onClick={submit}>{zh ? '开始训练' : 'Start training'}</button>
    </footer>
  </dialog>;
}
