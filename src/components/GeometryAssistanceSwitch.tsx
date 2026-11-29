import { useId } from 'react';
import { useI18n } from '../i18n';

/** A saved generation choice, independent of quality and automatic retries. */
export function GeometryAssistanceSwitch({ enabled, disabled = false, onChange }: {
  enabled: boolean;
  disabled?: boolean;
  onChange?: (enabled: boolean) => void;
}) {
  const { t } = useI18n();
  const hintId = useId();
  return <button className="planner-switch geometry-assistance-switch" type="button" role="switch"
    aria-label={t('geometry.label')} aria-describedby={hintId} aria-checked={enabled} disabled={disabled}
    onClick={() => onChange?.(!enabled)}>
    <span><strong>{t('geometry.label')} <span className="geometry-beta">Beta</span></strong><small id={hintId}>{t('geometry.hint')}</small></span>
    <i aria-hidden="true"><span /></i>
  </button>;
}
