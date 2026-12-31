import { useI18n } from '../i18n';
import type { ProjectSummary } from '../types/pipeline';
import { displayPath } from '../lib/displayPath';

/** Intentionally not a ProjectRow: no callbacks for editing, launching,
 * opening paths or resuming are available before ownership is verified. */
export function BrowsableProjects({ projects, selected, name, onSelect, pending }: {
  projects: ProjectSummary[];
  selected?: string;
  name: (project: ProjectSummary) => string;
  onSelect: (project: ProjectSummary) => void;
  pending: boolean;
}) {
  const { t, formatDate } = useI18n();
  if (!projects.length) return null;
  return <section className="project-group history-preview">
    <div className="group-heading"><span>{t(pending ? 'history.offline' : 'history.recent')}</span>
      <small role="status">{t(pending ? 'history.offlineHint' : 'history.checking')}</small></div>
    {projects.map(project => <button type="button" key={project.id} data-preview-project={project.id}
      className={'project-row' + (project.id === selected ? ' selected' : '')}
      aria-pressed={project.id === selected} onClick={() => onSelect(project)}>
      <span className="project-title-line"><strong>{name(project)}</strong>
        <time>{formatDate(project.completedAt ?? project.createdAt)}</time>
      </span>
      <span className="project-path">{displayPath(project.projectPath)}</span>
    </button>)}
  </section>;
}

export function BrowsableDetail({ project, pending }: { project: ProjectSummary; pending: boolean }) {
  const { t, formatDate } = useI18n();
  return <section className="project-detail-page summary-detail">
    <p role="status">{t(pending ? 'history.offlineDetail' : 'history.checking')}</p>
    <dl>
      {project.sourceName && <><dt>{t('input.label')}</dt><dd>{project.sourceName}</dd></>}
      <dt>{t('history.directory')}</dt><dd>{displayPath(project.projectPath)}</dd>
      <dt>{t('history.created')}</dt><dd>{formatDate(project.createdAt)}</dd>
    </dl>
  </section>;
}
