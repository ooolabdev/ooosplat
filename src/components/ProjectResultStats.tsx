import { Box } from 'lucide-react';
import { useI18n } from '../i18n';
import { displayPath } from '../lib/displayPath';
import { taskFormatBytes } from '../app/taskPresentation';
import type { ProjectSummary, ProjectTaskDetail } from '../types/pipeline';
import { ProjectTierLine } from './ProjectTier';

export function ProjectResultStats({ project, detail, inputImages, registeredImages, customTraining }: {
  project: ProjectSummary; detail?: ProjectTaskDetail | null; inputImages?: number | null;
  registeredImages?: number | null; customTraining?: boolean;
}) {
  const { locale, t, formatNumber, formatDuration } = useI18n();
  // The adopted snapshot does not inherit the original job's cameras,
  // preset, training time or points. Keep that context in its own run.
  if (project.adoptedArtifactId || project.taskKind === 'steps') {
    if (!project.finalPly) return null;
    return <div className="project-model-summary" title={displayPath(project.finalPly)}>
      <Box size={18} aria-hidden="true" /><strong>{t('history.currentModel')}</strong>
      <span>PLY · {taskFormatBytes(project.fileSize, locale)}</span>
      {project.splatCount != null && <span>{t('result.splats')} {formatNumber(project.splatCount)}</span>}
      {customTraining && project.taskKind !== 'import' && <ProjectTierLine quality="custom" />}
    </div>;
  }
  if (project.taskKind === 'import') return <dl className="project-detail-stats">
    <div><dt>{t('result.splats')}</dt><dd>{project.splatCount == null ? '/' : formatNumber(project.splatCount)}</dd></div>
    <div><dt>{t('result.fileSize')}</dt><dd>{project.fileSize == null ? '/' : taskFormatBytes(project.fileSize, locale)}</dd></div>
    <div><dt>{t('import.model')}</dt><dd>{project.modelFormat?.toUpperCase() ?? '/'}</dd></div>
    <div><dt>{t('project.date')}</dt><dd>{project.completedAt ? new Intl.DateTimeFormat(locale).format(new Date(project.completedAt)) : '/'}</dd></div>
  </dl>;
  const registered = registeredImages ?? detail?.registeredImages;
  const input = inputImages ?? detail?.inputImages;
  return <dl className="project-detail-stats model-metrics">
    <div><dt>{t('result.splats')}</dt><dd>{project.splatCount == null ? '—' : formatNumber(project.splatCount)}</dd></div>
    <div><dt>{t('result.fileSize')}</dt><dd>{taskFormatBytes(project.fileSize, locale)}</dd></div>
    <div><dt>{t('result.registered')}</dt><dd>{registered == null ? '—' : `${formatNumber(registered)} / ${input == null ? '—' : formatNumber(input)}`}</dd></div>
    <div><dt>{t('result.points')}</dt><dd>{project.points3d == null ? '—' : formatNumber(project.points3d)}</dd></div>
    <div><dt>{t('project.elapsed')}</dt><dd>{project.durationMs == null ? '—' : formatDuration(project.durationMs)}</dd></div>
    <div><dt>{t('project.quality')}</dt><dd>{customTraining ? t('quality.custom') : project.quality ? t(`quality.${project.quality}`) : '—'}</dd></div>
  </dl>;
}
