import { useI18n, type TranslationKey } from '../i18n';
import { taskFormatBytes } from '../app/taskPresentation';
import { aiLayer, customLayer } from '../lib/materialMasks';
import { presetOf } from './useMaskRecipe';
import type { TimelineStep } from '../app/stepTimeline';
import type { ProjectSummary, ProjectTaskDetail } from '../types/pipeline';
import type { TaskConfigurationProps } from './TaskConfiguration';

interface Props {
  step: TimelineStep;
  config?: TaskConfigurationProps;
  project?: ProjectSummary | null;
  detail?: ProjectTaskDetail | null;
  registered?: number | null;
  inputImages?: number | null;
  maskCorrections?: number;
}

/** Values specific to an invocation come from its bounded journal or receipt.
 * A run's aggregate result cannot describe one of several attempts. */
export function StepFacts({ step, config, project, detail, registered, inputImages, maskCorrections }: Props) {
  const { t, formatNumber, locale } = useI18n();
  const { parameters, observations, record, stage } = step;
  const fields: [TranslationKey, string][] = [];
  const add = (label: TranslationKey, value?: string | number | null) => {
    if (value == null || value === '') return;
    fields.push([label, typeof value === 'number' ? formatNumber(value) : value]);
  };
  const operation = record?.operationId ? record : null;
  const original = !step.repeated && !project?.adoptedArtifactId;
  const request = config?.inputs?.request;
  const sources = config?.inputs?.sources ?? [];
  const ids = observations?.sources;
  const related = ids?.size ? sources.filter(item => ids.has(item.id) || ids.has(item.id + ':bridge')) : sources;
  const source = related.length === 1 ? related[0] : null;
  const video = source?.video ?? (!sources.length ? config?.video : null);
  const images = source?.imageSequence ?? (!sources.length ? config?.imageSequence : null);
  const projection = source?.projection ?? config?.inputProjection ?? config?.videoProjection;
  const backend = observations?.acceleration?.backend;
  const runtime = observations?.runtime;
  const hardware = runtime?.device ?? (step.repeated ? null : config?.resolvedHardware?.deviceName);

  if (operation) {
    add('candidate.trainingSteps', operation.trainingSteps);
    add('step.fps', operation.samplingFps ? `${formatNumber(operation.samplingFps)} FPS` : null);
    add('step.frameCount', operation.frameCount);
    add('step.imageFormat', operation.imageFormat?.toUpperCase());
    add('result.splats', operation.splatCount);
  } else if (stage === 'masks') {
    if (request?.mode === 'materials') {
      const targets = new Set<string>();
      let combined = false;
      for (const item of request.items) {
        const masks = item.masks;
        if (!masks) continue;
        for (const role of ['background', 'foreground'] as const) {
          const recipe = aiLayer(masks[role]);
          if (!recipe) continue;
          combined ||= !!(customLayer(masks.background) || customLayer(masks.foreground));
          const preset = presetOf(recipe);
          const remove = (role === 'foreground') !== !!recipe.inverted;
          if (preset === 'manual') targets.add(t('ai.manual'));
          else if (preset === 'subject' && !remove) targets.add(t('ai.mainSubject'));
          else if (preset === 'shadow' && remove) targets.add(t('ai.personShadows'));
          else if (preset === 'sky' && remove) targets.add(t('ai.sky'));
          else targets.add(t(remove ? 'step.removeTarget' : 'step.keepTarget', {
            target: recipe.target ?? t('step.subject'),
          }));
        }
      }
      add('ai.presets', [...targets].join(' · '));
      if (targets.size) add('ai.masks', t(combined ? 'top.yes' : 'top.no'));
    }
    if (maskCorrections) add('ai.local', t('step.corrections', { count: formatNumber(maskCorrections) }));
  } else if (stage === 'probingVideo' || step.frameRole === 'preparation') {
    if (request?.mode === 'materials' && !source && request.items.length > 1) {
      add('input.label', t('inputs.groups', { count: formatNumber(request.items.length) }));
    } else if (config) {
      const isVideo = video || (!images && config.inputType === 'video');
      add('step.sourceType', isVideo
        ? t(projection === 'equirectangular' ? 'source.fullPanorama' : projection === 'perspective' ? 'panorama.ordinaryDetected' : 'inputs.video')
        : t(projection === 'equirectangular' ? 'source.panoramaImages' : projection === 'perspective' ? 'source.images' : 'inputs.imageSet'));
    }
    const dimensions = video ?? images;
    if (dimensions?.width && dimensions.height) add('metrics.resolution', `${dimensions.width} × ${dimensions.height}`);
    if (video?.fps) add('step.sourceFps', `${formatNumber(video.fps)} FPS`);
    add('metrics.imageCount', images?.imageCount);
  } else if (stage === 'extractingFrames') {
    const supplemental = step.frameRole === 'supplemental';
    const plans = related.flatMap(item => item.frames ? [item.frames] : []);
    if (plans.length && (plans.length === 1 || !step.repeated || ids?.size)) {
      const rates = new Set(plans.map(plan => plan.samplingFps).filter(rate => rate > 0));
      if (!supplemental && rates.size) add('step.fps', [...rates].map(rate => formatNumber(rate) + ' FPS').join(' · '));
      const counts = plans.map(plan => supplemental
        ? plan.initialExtractedFrames && plan.extractedFrames ? plan.extractedFrames - plan.initialExtractedFrames : null
        : plan.initialExtractedFrames || plan.extractedFrames);
      if (counts.every(n => n != null && n > 0)) add('step.frameCount', counts.reduce<number>((a, b) => a + (b ?? 0), 0));
    }
  } else if (stage === 'extractingFeatures' || stage === 'matching') {
    if (stage === 'extractingFeatures') add('candidate.maxFeatures', parameters?.max_features);
    if (stage === 'matching') {
      const method = parameters?.matching ?? (request?.mode === 'materials' && request.items.length === 1
        && request.items[0].source.kind !== 'video' && !step.repeated ? request.items[0].imageMatchingStrategy : null);
      if (method) add('step.matching', t(`candidate.${method}`));
    }
    add('step.compute', backend?.toUpperCase());
  } else if ((stage === 'reconstructing' || stage === 'imported') && original) {
    const count = registered ?? detail?.registeredImages;
    const total = inputImages ?? detail?.inputImages;
    if (count != null && total != null) add('result.registered', `${formatNumber(count)} / ${formatNumber(total)}`);
    add('result.points', project?.points3d);
  } else if (stage === 'trainingSplats') {
    const number = (key: string) => {
      const raw = runtime?.config?.[key];
      return raw && /^\d+$/.test(raw) ? Number(raw) : undefined;
    };
    add('candidate.trainingSteps', parameters?.training_steps ?? number('train_iters') ?? observations?.trainingSteps);
    const size = parameters?.max_resolution ?? number('max_resolution');
    if (size) add('candidate.maxResolution', formatNumber(size) + ' px');
    add('candidate.maxSplats', parameters?.max_splats ?? number('max_splats'));
    add('runtime.configRefine', parameters?.refine_every ?? number('refine_every'));
    if (!fields.length && config && original && !config.agentInvolved) add('project.quality', t(`quality.${config.quality}`));
  } else if (stage === 'exporting' && original && project?.fileSize) {
    add('project.format', 'PLY');
    add('result.fileSize', taskFormatBytes(project.fileSize, locale));
  }

  const training = stage === 'trainingSplats';
  const assistance = config?.geometryAssistanceEffective ?? config?.generationPolicy?.geometryAssistanceEnabled;
  const notes = [
    training && original && observations?.splats == null && project?.splatCount != null && `${formatNumber(project.splatCount)} Splat`,
    training && (hardware || runtime?.backend) && [hardware, runtime?.backend].filter(Boolean).join(' · '),
    (training || stage === 'reconstructing') && original && assistance != null && t(assistance ? 'step.assistanceOn' : 'step.assistanceOff'),
    training && original && config?.automaticallyRetried && t('retry.used'),
  ].filter(Boolean);
  return <>
    {fields.length > 0 && <dl className={stage === 'extractingFrames' ? 'step-params step-sampling' : 'step-params'}>
      {fields.map(([label, value]) => <div key={label}><dt>{t(label)}</dt><dd>{value}</dd></div>)}
    </dl>}
    {notes.length > 0 && <p className="step-notes">{notes.join(' · ')}</p>}
  </>;
}
