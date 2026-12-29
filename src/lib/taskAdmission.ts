const admissionConflicts = new Set([
  'TASK_BUSY', 'STALE_RUN_ID', 'CONTROL_CHANGED', 'CONTROL_NOT_GRANTED', 'ACTIVE_CHANGED',
  'CLIENT_EXITING', 'CLIENT_NOT_READY',
]);

/** Admission conflicts do not say that the currently executing task failed. */
export function isTaskAdmissionConflict(error: unknown): boolean {
  return typeof error === 'object' && error !== null && 'code' in error
    && typeof error.code === 'string' && admissionConflicts.has(error.code);
}

/** A validated stop point releases the slot without producing the final model. */
export function isTaskWaiting(error: unknown): boolean {
  return typeof error === 'object' && error !== null && 'code' in error && error.code === 'TASK_WAITING';
}
