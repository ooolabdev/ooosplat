import { CircleAlert, CircleCheck, Clock3 } from 'lucide-react';
import './ProjectState.css';

interface ProjectStateProps {
  status: string;
  label: string;
  progress?: number | null;
  className?: string;
}

function stateTone(status: string) {
  switch (status) {
    case 'completed':
      return 'good';
    case 'starting':
    case 'preparing':
    case 'analyzing':
    case 'running':
    case 'saving':
    case 'cancelling':
      return 'active';
    case 'waiting':
    case 'queued':
    case 'cancelled':
    case 'interrupted':
    case 'paused':
      return 'waiting';
    case 'failed':
    case 'error':
      return 'error';
    default:
      return 'idle';
  }
}

function ProgressRing({ progress }: Pick<ProjectStateProps, 'progress'>) {
  const amount = progress != null && Number.isFinite(progress) ? Math.max(4, Math.min(progress, 100)) : 4;
  return <svg className="progress-ring" viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="2.5">
    <circle className="ring-rest" cx="10" cy="10" r="7.4" />
    <circle className="ring-value" cx="10" cy="10" r="7.4" pathLength="100"
      strokeDasharray={`${amount} 100`} strokeLinecap="round" />
  </svg>;
}

/** The caller owns the precise, localized status (e.g. a pending review). */
export function ProjectState({ status, label, progress, className = 'run-state' }: ProjectStateProps) {
  const tone = stateTone(status);
  return <span className={`project-state ${className}${tone === 'active' ? ' active' : ''}`}
    data-status={status} role="status" aria-label={label}>
    <span className={`project-status ${status} state-glyph ${tone}`} aria-hidden="true">
      {tone === 'active' ? <ProgressRing progress={progress} />
        : tone === 'good' ? <CircleCheck />
        : tone === 'waiting' ? <Clock3 />
        : tone === 'error' ? <CircleAlert />
        : <i />}
    </span>
    {label}
  </span>;
}
