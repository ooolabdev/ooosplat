import { useId, useLayoutEffect, useRef, useState } from 'react';
import { Check, CircleAlert, Eye, Film, LoaderCircle, MapPin, Pencil, Play, Trash2, X } from 'lucide-react';
import { localizePipelineMessage, useI18n, type TranslationKey } from '../i18n';
import { isRenameShortcut, nameError } from '../app/projectAliases';
import { taskBasename, taskFormatBytes, taskStatusLabel } from '../app/taskPresentation';
import { useTaskElapsed } from '../app/useTaskElapsed';
import { displayPath } from '../lib/displayPath';
import { taskFailureContext } from '../lib/pipelineError';
import type { ProjectSummary } from '../types/pipeline';
import { taskCanContinue, taskIsActive, type SharedTask } from '../types/tasks';
import { CompactError } from './CompactError';
import { InputAdoptionWarning } from './InputAdoptionWarning';

interface Props {
  project: ProjectSummary | null;
  task?: SharedTask;
  alias?: string | null;
  rename?: {
    editing: boolean;
    setEditing: (editing: boolean) => void;
    save: (alias: string | null) => boolean;
  };
  selected: boolean;
  busy: boolean;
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
export function ProjectRow({ project, task, alias, rename, selected, busy, previewing, previewDisabled, deleting, revealing, onSelect, onSelectTask, onPreview, onReshoot, onResume, onReveal, onDelete }: Props) {
  const { locale, t, formatDate, formatDuration } = useI18n();
  const status = task?.status ?? project?.status ?? 'created';
  const active = task ? taskIsActive(task) : status === 'running';
  const taskElapsed = useTaskElapsed(task);
  // A detail read is presentation only; continuation validates the project in the shared service.
  const canResume = project && taskCanContinue(task ?? { status: project.status });
  const select = () => { if (onSelectTask) onSelectTask(); else if (project) onSelect(project); };
  const path = task?.project_path ?? project?.projectPath ?? task?.input_path ?? '';
  const visiblePath = displayPath(path);
  const failure = task ? task.error?.message : project?.failureMessage;
  const duration = task?.run_id ? taskElapsed : project?.durationMs ?? null;
  const imported = project?.taskKind === 'import';
  const missingValue = imported ? '/' : '—';
  const title = alias ?? project?.name ?? taskBasename(task?.input_path ?? '');
  const editor = project && !active && !deleting && !previewing ? rename : undefined;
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
  return <article className={selected ? 'project-row selected' : 'project-row'} data-task-id={task?.task_id} tabIndex={-1} aria-pressed={selected} onClick={() => {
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
        <span className={`project-status ${active ? 'running' : status}`} />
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
        <span className="status-copy">{taskStatusLabel(locale, status)}</span>
      </div>
      <p className="project-path" title={visiblePath}>{visiblePath}</p>
      {task?.source === 'mcp' && <p className="task-origin">{locale === 'zh-CN' ? '由 AI Agent 创建' : 'Created by AI Agent'}</p>}
      {failure && <p className="project-failure"><CompactError message={failure} context={taskFailureContext(task?.error)} /></p>}
      {project?.taskKind !== "import" && project?.registeredRatio != null && project.registeredRatio < 0.8 && <p className="project-quality-warning" role="status"><CircleAlert size={13} />{t('result.lowRegistration', { value: (project.registeredRatio * 100).toFixed(1) })}</p>}
      <InputAdoptionWarning warning={task?.result?.warning} />
    </div>
    <dl className="project-stats">
      <div><dt>PLY</dt><dd>{project?.fileSize == null ? missingValue : taskFormatBytes(project.fileSize, locale)}</dd></div>
      <div><dt>{t('project.date')}</dt><dd>{formatDate(project?.completedAt ?? project?.createdAt ?? task?.created_at ?? '')}</dd></div>
      <div><dt>{t('project.elapsed')}</dt><dd>{duration == null || imported ? missingValue : formatDuration(duration)}</dd></div>
      <div><dt>{t('project.quality')}</dt><dd>{imported || (!task?.quality && !project?.quality) ? missingValue : t(`quality.${task?.quality ?? project?.quality ?? 'balanced'}`)}</dd></div>
    </dl>
    {project && <div className="project-actions" inert={editor?.editing}>
      {status === 'completed' && <button className="preview-link" type="button" disabled={previewDisabled || !project.finalPly} onClick={event => { event.stopPropagation(); select(); onPreview(project); }}>{previewing ? <LoaderCircle className="spin" size={14} /> : <Eye size={14} />}{t(previewing ? 'project.opening' : 'project.preview')}</button>}
      {status === 'completed' && <button className="reshoot-link" type="button" title={project.reshootEligible===false ? project.reshootReason ? localizePipelineMessage(locale, project.reshootReason) : t('reshoot.ineligible') : undefined} disabled={previewDisabled || !project.finalPly || (project.reshootEligible===false)} onClick={event => { event.stopPropagation(); select(); onReshoot(project); }}><Film size={14} />{t('project.reshoot')}</button>}
      {canResume && <button className="resume-link" type="button" disabled={busy} onClick={event => { event.stopPropagation(); select(); onResume(project, task?.run_id ?? undefined); }}><Play size={14} fill="currentColor" />{t('project.continue')}</button>}
      <button type="button" disabled={revealing} onClick={event => { event.stopPropagation(); select(); onReveal(project); }}>{revealing ? <LoaderCircle className="spin" size={14} /> : <MapPin size={14} />}{t('project.reveal')}</button>
      <button className="danger-link" type="button" disabled={busy || active || deleting} onClick={event => { event.stopPropagation(); onDelete(project); }}>{deleting ? <LoaderCircle className="spin" size={14} /> : <Trash2 size={14} />}{t('project.delete')}</button>
    </div>}
  </article>;
}
