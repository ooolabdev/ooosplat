import { useI18n } from '../i18n';
import type { Quality } from '../types/pipeline';
import './ProjectTier.css';

export type ProjectTierValue = Quality | 'custom';
const tiers: readonly ProjectTierValue[] = ['fast', 'balanced', 'high', 'custom'];

/** Keep the recorded preset for sampling even when training was customized. */
export function ProjectTier({ quality, customTraining }: { quality: Quality; customTraining?: boolean }) {
  const { t } = useI18n();
  const selected = customTraining ? 'custom' : quality;
  return <div className="quality-list project-tier-list" role="radiogroup" aria-label={t('quality.label')}
    aria-readonly="true" data-tier={selected}>
    {tiers.map(value => <button key={value} type="button" role="radio" disabled aria-checked={selected === value}
      className={selected === value ? 'quality-option selected' : 'quality-option'}>
      <span className="radio-mark" aria-hidden="true"><span /></span>
      <strong>{t(`quality.${value}`)}</strong>
    </button>)}
  </div>;
}

export function ProjectTierLine({ quality }: { quality: ProjectTierValue }) {
  const { t } = useI18n();
  return <span className="project-tier-line">{t('project.quality')} <b>{t(`quality.${quality}`)}</b></span>;
}
