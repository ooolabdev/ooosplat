import type { PointerEventHandler } from 'react';
import { Bot, GripVertical, Trash2 } from 'lucide-react';
import type { ExecutionRecord } from '../app/executionHistory';
import { taskStageLabels } from '../app/taskPresentation';
import { useI18n } from '../i18n';
import { displayPath } from '../lib/displayPath';
import { CompactError } from './CompactError';
import type { FailureContext } from '../lib/pipelineError';
import { taskIsActive, type SharedTask } from '../types/tasks';
import { ProjectState } from './ProjectState';
import { ProjectTierLine, type ProjectTierValue } from './ProjectTier';

interface Props {
  draftId?: string; taskId?: string;
  quality?: ProjectTierValue;
  title: string; path: string | null; status: string; statusLabel: string;
  selected: boolean; canReorder: boolean; error?: string | null; task?: SharedTask; activity?: ExecutionRecord;
  errorContext?: FailureContext;
  insertion?: 'before' | 'after' | null; dragging?: boolean;
  onSelect: () => void; onDelete?: () => void;
  onPointerDown?: PointerEventHandler<HTMLElement>; onPointerMove?: PointerEventHandler<HTMLElement>; onPointerEnd?: PointerEventHandler<HTMLElement>;
  onKeyboardMove?: (offset: -1 | 1) => void;
}

/** Credit the current execution only. A transport or an earlier run isn't evidence of an Agent action. */
export function RowAgent({ task, activity }: { task?: SharedTask; activity?: ExecutionRecord }) {
  const run = task?.runs?.find(item => item.run_id === task.run_id);
  const initial = !task?.runs?.length || run?.kind === 'initial';
  const matching = !task || (!!task.run_id && activity?.taskId === task.task_id && activity.runId === task.run_id);
  const marked = run?.agent_created ?? (initial ? task?.agent_created : undefined) ?? (matching && activity?.agentCreated);
  return marked === true ? <span className="task-origin"><Bot size={13} aria-hidden="true" />Agent</span> : null;
}

/** Keep the original draft layout when a task is submitted; only drafts can reorder. */
export function NewTaskRow({ draftId, taskId, title, path, status, statusLabel, quality, selected, canReorder, error, errorContext, task, activity, insertion, dragging, onSelect, onDelete, onPointerDown, onPointerMove, onPointerEnd, onKeyboardMove }: Props) {
  const { t } = useI18n();
  const active = !!task && taskIsActive(task);
  const percent = active ? task.display_progress ?? task.estimated_progress : null;
  const value = percent != null && Number.isFinite(percent) ? Math.min(99.9, Math.max(0, percent)) : null;
  const stage = active && task.stage && Object.hasOwn(taskStageLabels, task.stage) && taskStageLabels[task.stage];
  const showActivity = active && (stage || value != null);
  const tier = task?.custom_training ? 'custom' : task?.quality ?? quality;
  const visiblePath = path ? displayPath(path) : null;
  const agent = <RowAgent task={task} activity={activity} />;
  return <article data-project-id={task?.project_id ?? undefined} data-draft-id={draftId} data-task-id={taskId} className={`project-row draft-row${selected ? ' selected' : ''}${canReorder ? '' : ' drag-disabled'}${dragging ? ' dragging' : ''}${insertion ? ` drop-${insertion}` : ''}`} tabIndex={0} role="button" aria-pressed={selected} aria-keyshortcuts={canReorder ? 'Alt+ArrowUp Alt+ArrowDown' : undefined} onClick={onSelect}
    onPointerDown={canReorder ? onPointerDown : undefined} onPointerMove={canReorder ? onPointerMove : undefined} onPointerUp={canReorder ? onPointerEnd : undefined} onPointerCancel={canReorder ? onPointerEnd : undefined}
    onKeyDown={event => {
      if (event.target !== event.currentTarget) return;
      if (event.altKey && canReorder && onKeyboardMove && (event.key === 'ArrowUp' || event.key === 'ArrowDown')) { event.preventDefault(); onKeyboardMove(event.key === 'ArrowUp' ? -1 : 1); }
      else if (event.key === 'Enter' || event.key === ' ') { event.preventDefault(); onSelect(); }
    }}>
    <span className="draft-drag-indicator" aria-hidden="true"><GripVertical size={15} /></span>
    <div className="project-title-line">
      <strong>{title}</strong>
      {!showActivity && agent}
      <ProjectState className="status-copy" status={task?.status ?? status} label={statusLabel} progress={value} />
    </div>
    <p className="project-path" title={visiblePath ?? undefined}>{visiblePath ?? t('workspace.awaitingInput')}</p>
    {showActivity && <div className="project-activity" role="status">
      {agent}
      {stage && <span>{t(stage)}</span>}
      {value != null && <span className="row-percent">{value.toFixed(1)}%</span>}
      {tier && <ProjectTierLine quality={tier} />}
    </div>}
    {error && <p className="project-failure"><CompactError message={error} context={errorContext} /></p>}
    <div className="project-actions">
      <button className="danger-link" type="button" disabled={!canReorder || !onDelete} onClick={event => { event.stopPropagation(); onDelete?.(); }}><Trash2 size={14} />{t('project.delete')}</button>
      {!showActivity && tier && <ProjectTierLine quality={tier} />}
    </div>
  </article>;
}
