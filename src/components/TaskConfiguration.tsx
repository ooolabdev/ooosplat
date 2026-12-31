import { FolderOpen, Lock } from 'lucide-react';
import { useI18n } from '../i18n';
import { taskBasename } from '../app/taskPresentation';
import { displayPath } from '../lib/displayPath';
import { MediaSourceStatus } from './MediaSourceStatus';
import { FrameSamplingControl } from './FrameSamplingControl';
import { MaterialInputs, materialMetadataSummary } from './MaterialInputs';
import { MaterialMaskSelectors } from './MaterialMaskSelectors';
import { FrameFpsControl } from './FrameFpsControl';
import { GeometryAssistanceSwitch } from './GeometryAssistanceSwitch';
import { HistoricalHardwarePanel } from './GenerationHardwarePanel';
import { ProjectTier } from './ProjectTier';
import { useState, type ReactNode } from 'react';
import type { ColmapAccelerationStatus, DeviceGeometryCapability, FramePlan, GeometryRunObservation, GpuSelection, ImageSequenceInfo, InputType, Quality, ResolvedHardwareSummary, RuntimeEstimate, VideoInfo } from '../types/pipeline';

export interface TaskConfigurationProps {
  agentInvolved?: boolean;
  customTraining?: boolean;
  engineSummary?: string;
  retrained?: boolean;
  inputs?: import('../types/inputs').SavedInputs | null;
  gpsAssistance?: import('../types/inputs').GpsAssistanceSummary | null;
  generationPolicy?: import('../types/pipeline').GenerationPolicy | null;
  geometryAssistanceEffective?: boolean | null;
  automaticallyRetried?: boolean;
  sourcePath: string;
  projectsRoot: string;
  inputType: InputType;
  quality: Quality;
  plannerEnabled: boolean;
  completed: boolean;
  active?: boolean;
  acceleration: ColmapAccelerationStatus | null;
  resolvedHardware?: ResolvedHardwareSummary | null;
  savedSelection?: GpuSelection | null;
  geometryObservation?: GeometryRunObservation | null;
  geometryCapability?: DeviceGeometryCapability | null;
  onGeometryRefresh?: () => void;
  hardwareSelector?: ReactNode;
  selectionAcceleration?: ColmapAccelerationStatus | null;
  video?: VideoInfo | null;
  imageSequence?: ImageSequenceInfo | null;
  estimatedFrames?: number | null;
  estimate?: RuntimeEstimate | null;
  inheritedFrom?: 'resume' | 'reshoot' | null;
  videoProjection?: import('../types/pipeline').VideoProjection | null;
  inputProjection?: import('../types/pipeline').VideoProjection | null;
  reshootRecipe?: import('../types/pipeline').ReshootRecipeSummary | null;
}

export function savedNormalsOnly(inputs: TaskConfigurationProps['inputs'], observation: TaskConfigurationProps['geometryObservation'], video: TaskConfigurationProps['video'], imageSequence: TaskConfigurationProps['imageSequence']) {
  if (observation?.geometryMode === 'normals_only') return true;
  if (observation?.geometryMode === 'full') return false;
  if (inputs?.request.mode === 'materials') {
    const items = inputs.request.items;
    const alpha = (source: NonNullable<TaskConfigurationProps['inputs']>['sources'][number]) =>
      Boolean(source.video?.hasAlpha || source.imageSequence?.hasAlpha);
    return items.some(item => item.masks
      ? Boolean(item.masks.background || (!inputs.maskAwareGeometry && item.masks.foreground))
      : inputs.sources.some(source => source.id === item.id && alpha(source)))
      || inputs.sources.some(source => !items.some(item => item.id === source.id) && alpha(source));
  }
  if (inputs?.request.mode === 'colmap' && inputs.request.input.masks) {
    return Boolean(inputs.request.input.masks.background || (!inputs.maskAwareGeometry && inputs.request.input.masks.foreground));
  }
  return Boolean(video?.hasAlpha || imageSequence?.hasAlpha);
}

function savedFramePlan(frames: import('../types/inputs').SavedInputs['sources'][number]['frames']): FramePlan | null {
  if (!frames
    || !Number.isFinite(frames.samplingFps)
    || frames.samplingFps <= 0
    || !Number.isFinite(frames.retentionRatio)
    || frames.retentionRatio <= 0) return null;
  return {
    samplingFps: frames.samplingFps,
    retentionRatio: frames.retentionRatio,
    estimatedFrames: frames.initialExtractedFrames && frames.initialExtractedFrames > 0
      ? frames.initialExtractedFrames
      : frames.estimatedFrames,
    minimumFrameOverrideApplied: frames.minimumFrameOverrideApplied,
  };
}

export function TaskConfiguration({
  agentInvolved, customTraining, engineSummary, retrained, inputs, gpsAssistance = inputs?.gpsAssistance,
  generationPolicy, geometryAssistanceEffective, automaticallyRetried, sourcePath, projectsRoot, inputType,
  quality, plannerEnabled, completed, active = false, acceleration, resolvedHardware, savedSelection,
  geometryObservation, geometryCapability, onGeometryRefresh, hardwareSelector, selectionAcceleration,
  video, imageSequence, inheritedFrom, videoProjection, inputProjection, reshootRecipe,
}: TaskConfigurationProps) {
  const { locale, t } = useI18n();
  const [settingsOpen, setSettingsOpen] = useState(false);
  const geometryEnabled = geometryAssistanceEffective ?? generationPolicy?.geometryAssistanceEnabled;
  const onlyNormals = savedNormalsOnly(inputs, geometryObservation, video, imageSequence);
  const compact = Boolean(agentInvolved || retrained || customTraining);
  const showDevice = compact || hardwareSelector || (!completed && !active && (resolvedHardware || savedSelection));
  const visibleSourcePath = displayPath(sourcePath);
  const visibleProjectsRoot = displayPath(projectsRoot);
  const savedAnalyses = Object.fromEntries((inputs?.sources ?? []).map(source => [source.id, {
    id: source.id, identity: source.identity, video: source.video, name: source.names?.[0],
    imageSequence: source.imageSequence ?? null, dimensions: source.dimensions,
    plan: savedFramePlan(source.frames),
    gpsDetected: gpsAssistance?.detectedSourceIds.includes(source.id),
    gpsFallback: gpsAssistance == null ? undefined : ['fallback', 'unavailable'].includes(gpsAssistance.status),
    projectionDetection: { sourceIdentity: source.identity, confirmedErp: source.projection === 'equirectangular',
      supportedErp: source.projection === 'equirectangular', requiresChoice: false, reason: '', previewJpeg: [] },
  }]));
  // A historical frame plan is authoritative. A preset cannot reconstruct a missing plan.
  const savedVideoMaterials = inputs?.request.mode === 'materials' ? inputs.request.items.flatMap(item => {
    const source = savedAnalyses[item.id];
    if (!source?.video) return [];
    const name = source.name || (item.source.kind === 'video' ? taskBasename(item.source.path) : t('inputs.video'));
    return [{ id: item.id, name, video: source.video, plan: source.plan, removalFps: item.frameRemovalFps ?? null }];
  }) : [];
  const legacyVideo = !inputs && inputType === 'video' && generationPolicy && video && Number.isFinite(video.fps) && video.fps > 0
    ? video : null;
  const savedFps = generationPolicy?.frameSamplingFps;
  const legacyRatio = legacyVideo && savedFps != null && Number.isFinite(savedFps) && savedFps > 0
    ? Math.min(1, savedFps / legacyVideo.fps) : generationPolicy?.frameSamplingRatio ?? null;
  const showPlanner = !customTraining || !!generationPolicy;
  const hasSampling = savedVideoMaterials.length > 0 || !!legacyVideo;
  return <div className="project-configuration-detail">
    {!active && !completed && reshootRecipe && <div className="form-section"><label className="field-label">{t('reshoot.planTitle')}</label>
      <p>{t(`reshoot.condition.${reshootRecipe.options.condition}`)}</p>
      {(reshootRecipe.initial.reconstruction !== reshootRecipe.actual.reconstruction || reshootRecipe.initial.training !== reshootRecipe.actual.training) && <p>{t(reshootRecipe.initial.reconstruction === 'full' ? 'reshoot.planFull' : reshootRecipe.initial.training === 'warm' ? 'reshoot.planWarm' : 'reshoot.planCold')} →</p>}
      <p>{t(reshootRecipe.actual.reconstruction === 'full' ? 'reshoot.planFull' : reshootRecipe.actual.training === 'warm' ? 'reshoot.planWarm' : 'reshoot.planCold')}</p>
      <label><input type="checkbox" checked={reshootRecipe.options.allowFallback} disabled /> {t('reshoot.allowFallback')}</label>
    </div>}
    <div className="form-section"><label className="field-label">{t('input.label')}</label>
      {inputs ? <MaterialInputs inputs={inputs.request} analyses={savedAnalyses} checking={false} disabled readOnly maskControls={{}} />
        : <div className="source-input-card readonly"><div className="path-picker media-path readonly" title={visibleSourcePath}><span><strong>{taskBasename(visibleSourcePath)}</strong><small>{visibleSourcePath}</small></span></div>
          <div className="material-inspector"><div className="material-inspector-mask-row">
            <MediaSourceStatus historical inputType={inputType} projection={inputProjection ?? videoProjection} alphaDetected={inputType === 'images' ? imageSequence?.hasAlpha : video?.hasAlpha} metadataSummary={materialMetadataSummary({ video: video ?? null, imageSequence: imageSequence ?? null }, value => t('inputs.count', { count: value }))} />
            <MaterialMaskSelectors readOnly sourceHasAlpha={inputType === 'images' ? imageSequence?.hasAlpha : video?.hasAlpha} />
          </div></div>
        </div>}
    </div>
    <div className="form-section"><label className="field-label">{t('project.root')}</label>
      <div className="path-picker compact readonly" title={visibleProjectsRoot}><FolderOpen size={18} /><span><strong>{taskBasename(visibleProjectsRoot)}</strong><small>{visibleProjectsRoot}</small></span></div>
    </div>
    <div className="form-section project-tier-section">
      <div className="field-label-row">
        <h2 className="field-label">{locale === 'zh-CN' ? '生成档位' : 'Generation preset'}</h2>
        <span className="quality-header-actions">
          {engineSummary && <span className="project-tier-method">{engineSummary}</span>}
          {hasSampling && <button className="more-settings-button" type="button" aria-expanded={settingsOpen}
            onClick={() => setSettingsOpen(open => !open)}>{t(settingsOpen ? 'sampling.less' : 'sampling.more')}</button>}
          {!active && !completed && inheritedFrom && <span className="locked-setting">
            <Lock size={12} aria-hidden="true" />{t(inheritedFrom === 'reshoot' ? 'reshoot.inheritedReadonly' : 'project.inheritedReadonly')}
          </span>}
        </span>
      </div>
      <div className="quality-settings locked-quality-settings">
        {settingsOpen && savedVideoMaterials.map(material => <div key={material.id}>
          {savedVideoMaterials.length > 1 && <p className="project-tier-source">{material.name}</p>}
          <FrameFpsControl materials={[material]} quality={quality} disabled onChange={() => {}} />
        </div>)}
        {settingsOpen && legacyVideo && <FrameSamplingControl video={legacyVideo} quality={quality}
          value={legacyRatio} disabled onChange={() => {}} />}
        <ProjectTier quality={quality} customTraining={customTraining} />
        {(!compact || (hasSampling && settingsOpen)) && <>
          {showPlanner && <button className="planner-switch" type="button" role="switch" aria-checked={generationPolicy?.autoRetryEnabled ?? plannerEnabled} disabled>
            <span><strong>{t(generationPolicy ? 'retry.label' : 'planner.label')}</strong><small>{t(generationPolicy ? 'retry.hint' : 'planner.hint')}</small></span>
            <i aria-hidden="true"><span /></i>
          </button>}
          {typeof geometryEnabled === 'boolean' && <GeometryAssistanceSwitch enabled={geometryEnabled} disabled />}
        </>}
        {completed && automaticallyRetried && <p className="field-note">{t('retry.used')}</p>}
      </div>
    </div>
    {showDevice && <HistoricalHardwarePanel completed={completed} resolved={resolvedHardware} savedSelection={savedSelection} status={acceleration}
      observation={geometryObservation} selector={hardwareSelector} selectionAcceleration={selectionAcceleration}
      geometryCapability={geometryCapability} normalsOnly={onlyNormals} onGeometryRefresh={onGeometryRefresh} active={active} />}
  </div>;
}
