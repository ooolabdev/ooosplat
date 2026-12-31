import { useState } from 'react';
import { Play } from 'lucide-react';
import { useI18n } from '../i18n';
import { useOptionalComponents } from '../lib/optionalComponents';
import { defaultEngines, requiredComponents, type EngineSettings } from '../app/engineSettings';
import { buildEngineRequest, continuationInputIssue, engineCountIssue, enginesReady, requiredCoreReady, type EngineOrigin, type EngineRequest } from '../app/engineProject';
import type { EngineStatus, GpuSelection, HardwareSettingsView, ImageMatchingStrategy, ProjectTaskDetail } from '../types/pipeline';
import { EngineSettingsPanel, engineInputMessage, type ManageEngines } from './EngineSettingsPanel';
import { defaultDevice, deviceSelection, GenerationGpuSelector, selectedDevice } from './GenerationHardwarePanel';

interface Props {
  origin: EngineOrigin;
  count?: number | null;
  detail: ProjectTaskDetail;
  hardware: HardwareSettingsView | null;
  engines: EngineStatus[];
  disabled: boolean;
  onManage: ManageEngines;
  onRefresh: () => void;
  onStart: (request: EngineRequest) => void;
}

/** The entry is mounted under a registered receipt. Selection is local to that
 * artifact, never inherited from the draft currently at the top of the queue. */
export function EngineContinuation({ origin, count, detail, hardware, engines, disabled, onManage, onStart, onRefresh }: Props) {
  const { locale, t } = useI18n();
  const zh = locale === 'zh-CN';
  const trainingOnly = !!origin.reconstructedBy;
  const [open, setOpen] = useState(false);
  const [settings, setSettings] = useState<EngineSettings>({
    ...defaultEngines, custom: true, sfm: origin.reconstructedBy ?? 'colmap',
    trainer: origin.reconstructedBy === 'colmap' ? 'instantgs' : 'brush',
  });
  const quality = detail.project.quality ?? 'balanced';
  const [selection, setSelection] = useState<GpuSelection>();
  const [matching, setMatching] = useState<ImageMatchingStrategy | ''>('');
  const [accepted, setAccepted] = useState(false);
  const components = useOptionalComponents(open);
  const needsComponents = requiredComponents(settings, trainingOnly).length > 0;
  const gpu = selection ?? detail.resolvedHardware?.selection ?? detail.gpuSelection;
  const device = gpu ? selectedDevice(hardware, gpu) : defaultDevice(hardware);
  const issue = continuationInputIssue(detail) ?? (trainingOnly ? null : engineCountIssue(settings.sfm, count));
  const coreReady = requiredCoreReady(settings, engines, false, trainingOnly);
  // Standalone projects have no pipeline snapshot and therefore no inputType.
  const photos = !trainingOnly && (detail.inputType === 'images'
    || (!detail.inputType && !/\.(mp4|mov)$/i.test(detail.sourcePath)));
  const warning = photos && (count == null || (count >= 2 && count < 30));
  const order = photos && settings.sfm === 'colmap' && (count == null || count > 100);
  const canRun = !disabled && !issue && coreReady && device
    && (!warning || accepted) && (!order || matching)
    && (!needsComponents || (!components.loading && !components.active))
    && enginesReady(settings, components.catalog, device, trainingOnly);
  const label = trainingOnly ? (zh ? '从此重建结果继续训练' : 'Train from this reconstruction')
    : (zh ? '从这些帧继续重建' : 'Reconstruct from these frames');
  return <div className="engine-continue">
    <div className="version-actions">
      <button type="button" aria-expanded={open} disabled={disabled} onClick={() => setOpen(!open)}>
        <Play size={12} aria-hidden="true" />{label}
      </button>
    </div>
    {open && <>
      <div className="quality-settings">
        <EngineSettingsPanel settings={settings} quality={quality} onChange={setSettings} components={components}
          trainingOnly={trainingOnly} disabled={disabled} device={device} onManage={onManage} />
      </div>
      {issue && <p className="engine-issue" role="status">{engineInputMessage(locale, issue)}</p>}
      {!coreReady && <p className="engine-issue" role="status">{t('parts.packageMissing')}</p>}
      {warning && <div className="engine-photo-warning">
        <p>{count != null ? t('dialog.smallSequence', { count }) : (zh
          ? '无法确认原照片数量。少于 30 张照片时，重建可能失败。'
          : 'The photo count is unknown. Reconstruction may fail with fewer than 30 photos.')}</p>
        <label className="engine-switch"><input type="checkbox" checked={accepted} disabled={disabled}
          onChange={event => setAccepted(event.target.checked)} />{t('preflight.acceptWarning')}</label>
      </div>}
      {order && <fieldset className="engine-photo-order" disabled={disabled}>
        <legend>{t('step.matching')}</legend>
        {(['sequential', 'exhaustive'] as const).map(value => <label key={value} className="engine-switch">
          <input type="radio" value={value} checked={matching === value} onChange={() => setMatching(value)} />
          {t(`candidate.${value}`)}
        </label>)}
      </fieldset>}
      <GenerationGpuSelector hardware={hardware} disabled={disabled} onSelect={setSelection}
        selection={gpu ?? (device && deviceSelection(device))} onRefresh={onRefresh} />
      <div className="version-actions engine-actions">
        <button type="button" className="step-primary" disabled={!canRun}
          onClick={() => {
            if (!canRun || !device) return;
            const request = buildEngineRequest(settings, detail.sourcePath, detail.project.name, quality, device.localDeviceId, origin);
            if (order && matching) request.matching = matching;
            if (warning && accepted) request.acceptSmallImageWarning = true;
            onStart(request);
          }}>{t('project.continue')}</button>
        <button type="button" disabled={disabled} onClick={() => setOpen(false)}>{t('common.cancel')}</button>
      </div>
    </>}
  </div>;
}
