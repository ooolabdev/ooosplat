import { memo, useId, useLayoutEffect, useRef, useState } from 'react';
import { Check, Eye, Film, LoaderCircle, MapPin, Pencil, Play, Trash2, X } from 'lucide-react';
import { localizePipelineMessage, useI18n, type TranslationKey } from '../i18n';
import { isRenameShortcut, nameError } from '../app/projectAliases';
import { taskAwaitingAgent, taskBasename, taskFormatBytes, taskProjectSummary, taskStatusLabel } from '../app/taskPresentation';
import { useTaskElapsed } from '../app/useTaskElapsed';
import { displayPath } from '../lib/displayPath';
import { taskFailureContext } from '../lib/pipelineError';
import type { ProjectSummary } from '../types/pipeline';
import { taskCanContinue, taskIsActive, type SharedTask } from '../types/tasks';
import { CompactError } from './CompactError';
import { GenerationNotices } from './InputAdoptionWarning';
import type { ExecutionRecord } from '../app/executionHistory';
import { useExecutionLabels } from './DesktopControl';
import { RowAgent } from './NewTaskRow';
import { ProjectState } from './ProjectState';
import { ProjectTierLine } from './ProjectTier';
import { elapsedBetween } from './TaskHistory';

interface Props {
  project: ProjectSummary | null;
  customTraining?: boolean;
  task?: SharedTask;
  activity?: ExecutionRecord;
  alias?: string | null;
  rename?: {
    editing: boolean;
    setEditing: (editing: boolean) => void;
    save: (alias: string | null) => boolean;
  };
  selected: boolean;
  busy: boolean;
  readOnly?: boolean;
  previewing: boolean;
  previewDisabled: boolean;
  deleting: boolean;
  revealing: boolean;
  onSelect: (project: ProjectSummary) => void;
  onSelectTask?: () => void;
  onPreview: (project: ProjectSummary) => void;
  onReshoot: (project: ProjectSummary) => void;
  onResume: (project: ProjectSummary, expectedRunId?: string) => void;
  onReveal: (project: ProjectSummary) => void;
  onDelete: (project: ProjectSummary) => void;
}

type RowActions = Pick<Props, 'onSelect' | 'onPreview' | 'onReshoot' | 'onResume' | 'onReveal' | 'onDelete'> & {
  selectTask: (taskId: string) => void;
  edit: (projectId: string, taskId: string | undefined, editing: boolean) => void;
  save: (projectId: string, name: string | null) => boolean;
};

/** One dispatcher for the whole library. Only event handlers consult the ref;
 * a retained row must still use the latest control revision and selection. */
export function useRowActions(actions: RowActions) {
  const current = useRef(actions);
  useLayoutEffect(() => { current.current = actions; });
  return current;
}

type LibraryProps = Omit<Props, keyof RowActions | 'onSelectTask' | 'rename'> & {
  actions: ReturnType<typeof useRowActions>;
  editing: boolean;
  canRename: boolean;
};

export const LibraryRow = memo(function LibraryRow({actions, editing, canRename, project, task, ...props}: LibraryProps) {
  const summary = task ? taskProjectSummary(task, project) : project;
  return <ProjectRow {...props} task={task} project={summary}
    rename={summary && canRename && summary.status !== 'running' ? {
      editing,
      setEditing: value => actions.current.edit(summary.id, task?.task_id, value),
      save: name => actions.current.save(summary.id, name),
    } : undefined}
    onSelect={item => actions.current.onSelect(item)}
    onSelectTask={task ? () => actions.current.selectTask(task.task_id) : undefined}
    onPreview={item => actions.current.onPreview(item)}
    onReshoot={item => actions.current.onReshoot(item)}
    onResume={(item, run) => actions.current.onResume(item, run)}
    onReveal={item => actions.current.onReveal(item)}
    onDelete={item => actions.current.onDelete(item)} />;
});

function RecordNameEditor({ name, original, save, close }: {
  name: string;
  original: string;
  save: (alias: string | null) => boolean;
  close: (focusTitle: boolean) => void;
}) {
  const { t } = useI18n();
  const input = useRef<HTMLInputElement>(null);
  const composing = useRef(false);
  const errorId = useId();
  const [error, setError] = useState<TranslationKey | null>(null);
  const selectText = () => {
    input.current?.focus({ preventScroll: true });
    input.current?.select();
  };
  useLayoutEffect(selectText, []);

  const confirm = () => {
    if (composing.current || !input.current) return;
    const value = input.current.value.trim();
    // Removing an alias must also work for legacy names longer than 64 characters.
    const restore = value === original.trim() && value !== '';
    const issue = restore ? null : nameError(value);
    if (!issue && save(restore ? null : value)) {
      close(true);
      return;
    }
    setError(issue ?? 'project.nameSaveFailed');
    input.current.focus();
  };

  return <div className="record-name-editor" onClick={event => event.stopPropagation()}
    onMouseDown={event => {
      // WebKit can blur the input without focusing the clicked button before its click fires.
      if (event.button === 0 && event.target !== input.current) event.preventDefault();
    }}
    onBlur={event => {
      if (!event.currentTarget.contains(event.relatedTarget)) close(false);
    }}
    onKeyDown={event => {
      event.stopPropagation();
      if (composing.current || event.nativeEvent.isComposing || event.keyCode === 229) return;
      if (event.key === 'Escape') { event.preventDefault(); close(true); }
      if (event.key === 'Enter' && event.target === input.current) { event.preventDefault(); confirm(); }
    }}>
    <input ref={input} type="text" defaultValue={name} aria-label={t('project.recordName')}
      aria-invalid={Boolean(error)} aria-describedby={error ? errorId : undefined}
      onCompositionStart={() => { composing.current = true; }} onCompositionEnd={() => { composing.current = false; }}
      onInput={() => setError(null)} />
    <button type="button" className="record-name-save" aria-label={t('project.saveName')} title={t('project.saveName')} onClick={confirm}><Check size={15} /></button>
    <button type="button" aria-label={t('common.cancel')} title={t('common.cancel')} onClick={() => close(true)}><X size={15} /></button>
    {error && <span id={errorId} role="alert">{t(error)}</span>}
  </div>;
}

/** The original project row, also used for submitted tasks before project creation. */
export function ProjectRow({
  project, task, customTraining, activity: latest, alias, rename, selected, busy, readOnly, previewing,
  previewDisabled, deleting, revealing, onSelect, onSelectTask, onPreview, onReshoot, onResume, onReveal, onDelete,
}: Props) {
  const { locale, t, formatDate, formatDuration, formatNumber } = useI18n();
  const labels = useExecutionLabels();
  const steps = project?.taskKind === 'steps';
  const adopted = !!project?.adoptedArtifactId;
  const imported = project?.taskKind === 'import';
  const status = adopted && !project?.finalPly && project?.status === 'completed' ? 'interrupted'
    : project && (adopted || steps) ? project.status : task?.status ?? project?.status ?? 'created';
  const published = status === 'completed' && !!project?.finalPly;
  const stepOnly = steps && !adopted && !published;
  const activity = latest?.projectId === (project?.id ?? task?.project_id) ? latest : undefined;
  const working = activity?.operationId && ['preparing', 'running', 'cancelling'].includes(activity.status ?? '') ? activity : null;
  const manualRun = working?.manualGeneration && working.projectId ? working : null;
  const active = task ? taskIsActive(task) : status === 'running';
  const locked = readOnly || active || !!working || deleting;
  const taskElapsed = useTaskElapsed(task);
  // Only the original generation owns the preset, elapsed time and warnings.
  const original = !steps && !adopted && !imported;
  const quality = !imported && (customTraining || (original && task?.custom_training)) ? 'custom'
    : original ? task?.quality ?? project?.quality : null;
  const duration = stepOnly && activity ? elapsedBetween(activity)
    : original ? (task?.run_id ? taskElapsed : project?.durationMs) : null;
  const date = stepOnly ? activity?.endedAt ?? activity?.startedAt ?? project?.createdAt
    : project?.completedAt ?? project?.createdAt ?? task?.created_at;
  const missingValue = imported ? '/' : '—';
  const extraction = stepOnly && activity?.kind === 'extract';
  const kind = activity && labels.parts(activity).kind;
  const stepName = kind && kind !== activity?.kind ? kind : t(working ? 'control.current' : 'history.unknown');
  const format = activity?.imageFormat ?? activity?.format;
  const failure = published && adopted ? null : stepOnly ? activity?.error ?? project?.failureMessage
    : original && task ? task.error?.message : project?.failureMessage;
  const stepStatus = activity?.status === 'completed' && activity.kind === 'training'
    ? 'waiting' : activity?.status ?? 'standby';
  const progress = manualRun || stepOnly ? working?.progress : task?.display_progress ?? task?.estimated_progress ?? working?.progress;
  const matchesResult = stepOnly || (original && !!task) ||
    (adopted && activity?.status === 'completed' && activity.artifactId === project?.adoptedArtifactId);
  // Continuation validates the project in the shared service without an extra detail read.
  const canResume = project && original && status !== 'completed' && taskCanContinue(task ?? { status: project.status });
  const select = () => { if (onSelectTask) onSelectTask(); else if (project) onSelect(project); };
  const visiblePath = displayPath(project?.projectPath ?? task?.project_path ?? task?.input_path ?? '');
  const title = alias ?? project?.name ?? taskBasename(task?.input_path ?? '');
  const editor = project && !locked && !previewing ? rename : undefined;
  const titleButton = useRef<HTMLButtonElement>(null);
  const restoreFocus = useRef(false);
  useLayoutEffect(() => {
    if (restoreFocus.current) {
      restoreFocus.current = false;
      titleButton.current?.focus({ preventScroll: true });
    }
  }, [editor?.editing]);
  // Keep the row's selection marker for desktop automation. The actual toggle is
  // a sibling of other actions so screen readers can reach the editor and buttons.
  return <article className={selected ? 'project-row selected' : 'project-row'} data-project-id={project?.id} data-task-id={task?.task_id} tabIndex={-1} aria-pressed={selected} onClick={() => {
    if (!editor?.editing) { titleButton.current?.focus({ preventScroll: true }); select(); }
  }} onKeyDown={event => {
    if (editor?.editing || event.currentTarget.closest('[hidden]')) return;
    if (event.target !== event.currentTarget && event.target !== titleButton.current) return;
    if (editor && isRenameShortcut(event.nativeEvent)) {
      event.preventDefault();
      editor.setEditing(true);
    } else if (event.target === event.currentTarget && (event.key === 'Enter' || event.key === ' ')) {
      event.preventDefault();
      select();
    }
  }}>
    <div className="project-row-main">
      <div className="project-title-line">
        {editor?.editing && project
          ? <RecordNameEditor key={project.id} name={title} original={project.name} save={editor.save} close={focusTitle => {
            restoreFocus.current = focusTitle;
            editor.setEditing(false);
          }} />
          : <>
            <button ref={titleButton} className="project-select" type="button" aria-pressed={selected}
              aria-keyshortcuts={editor ? 'F2' : undefined} title={title}><strong>{title}</strong></button>
            {editor && <button type="button" className="record-rename" aria-label={t('project.rename')} title={t('project.rename')}
              onClick={event => { event.stopPropagation(); editor.setEditing(true); }}><Pencil size={14} /></button>}
          </>}
        {!working && <RowAgent task={original ? task : undefined} activity={matchesResult ? activity : undefined} />}
        <ProjectState className="status-copy" status={manualRun?.status ?? (stepOnly ? stepStatus : status)} progress={progress}
          label={manualRun ? labels.status(manualRun.status)
            : stepOnly ? labels.stepStatus(activity) : taskStatusLabel(locale, status, taskAwaitingAgent(task))} />
      </div>
      <p className="project-path" title={visiblePath}>{visiblePath}</p>
      {working && <div className="project-activity" role="status">
        {!manualRun && <LoaderCircle className="spin" size={13} />}
        <RowAgent activity={working} />
        <span>{stepName}</span>
        {Number.isFinite(working.progress) && <strong>{labels.progress(working)}</strong>}
      </div>}
      {failure && <p className="project-failure"><CompactError message={failure} context={original ? taskFailureContext(task?.error) : undefined} /></p>}
      {original && <GenerationNotices project={project} warning={task?.result?.warning} />}
    </div>
    <dl className="project-stats">
      {extraction ? <div><dt>{t('step.frameCount')}</dt><dd>{activity.frameCount == null ? '—' : t('common.images', { count: formatNumber(activity.frameCount) })}</dd></div>
        : stepOnly ? <div><dt>{t('project.step')}</dt><dd>{activity ? stepName : '—'}</dd></div>
        : <div><dt>PLY</dt><dd>{!published || project?.fileSize == null ? missingValue : taskFormatBytes(project.fileSize, locale)}</dd></div>}
      <div><dt>{t('project.date')}</dt><dd>{date && Number.isFinite(Date.parse(date)) ? formatDate(date) : '—'}</dd></div>
      <div><dt>{t('project.elapsed')}</dt><dd>{duration == null ? missingValue : formatDuration(duration)}</dd></div>
      {stepOnly ? <div><dt>{t('project.format')}</dt><dd>{format?.toUpperCase() || '—'}</dd></div>
        : <div><dt>{t('project.quality')}</dt><dd>{quality ? t(`quality.${quality}`) : missingValue}</dd></div>}
    </dl>
    {project && <div className="project-actions" inert={editor?.editing}>
      {published && <button className="preview-link" type="button" disabled={previewDisabled} onClick={event => { event.stopPropagation(); select(); onPreview(project); }}>{previewing ? <LoaderCircle className="spin" size={14} /> : <Eye size={14} />}{t(previewing ? 'project.opening' : 'project.preview')}</button>}
      {published && !steps && !adopted && <button className="reshoot-link" type="button" title={project.reshootEligible===false ? project.reshootReason ? localizePipelineMessage(locale, project.reshootReason) : t('reshoot.ineligible') : undefined} disabled={readOnly || previewDisabled || project.reshootEligible === false} onClick={event => { event.stopPropagation(); select(); onReshoot(project); }}><Film size={14} />{t('project.reshoot')}</button>}
      {canResume && <button className="resume-link" type="button" disabled={busy || locked} onClick={event => { event.stopPropagation(); select(); onResume(project, task?.run_id ?? undefined); }}><Play size={14} fill="currentColor" />{t('project.continue')}</button>}
      <button type="button" disabled={revealing} onClick={event => { event.stopPropagation(); select(); onReveal(project); }}>{revealing ? <LoaderCircle className="spin" size={14} /> : <MapPin size={14} />}{t('project.reveal')}</button>
      <button className="danger-link" type="button" disabled={busy || locked} onClick={event => { event.stopPropagation(); onDelete(project); }}>{deleting ? <LoaderCircle className="spin" size={14} /> : <Trash2 size={14} />}{t('project.delete')}</button>
      {stepOnly && quality && <ProjectTierLine quality={quality} />}
    </div>}
  </article>;
}
