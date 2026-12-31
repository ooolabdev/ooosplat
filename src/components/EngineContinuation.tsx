import { useI18n } from '../i18n';
import type { ImageMatchingStrategy } from '../types/pipeline';

/** Extra consent belongs in the same dialog as the stage parameters. */
export function PhotoConfirmation({ count, warning, order, accepted, setAccepted, matching, setMatching }: {
  count?: number | null; warning: boolean; order: boolean; accepted: boolean;
  setAccepted: (next: boolean) => void; matching: ImageMatchingStrategy | '';
  setMatching: (next: ImageMatchingStrategy) => void;
}) {
  const { t, locale } = useI18n();
  const zh = locale === 'zh-CN';
  return <>
      {warning && <div className="engine-photo-warning">
        <p>{count != null ? t('dialog.smallSequence', { count }) : (zh
          ? '无法确认原照片数量。少于 30 张照片时，重建可能失败。'
          : 'The photo count is unknown. Reconstruction may fail with fewer than 30 photos.')}</p>
        <label className="engine-switch"><input type="checkbox" checked={accepted}
          onChange={event => setAccepted(event.target.checked)} />{t('preflight.acceptWarning')}</label>
      </div>}
      {order && <fieldset className="engine-photo-order">
        <legend>{t('step.matching')}</legend>
        {(['sequential', 'exhaustive'] as const).map(value => <label key={value} className="engine-switch">
          <input type="radio" value={value} checked={matching === value} onChange={() => setMatching(value)} />
          {t(`candidate.${value}`)}
        </label>)}
      </fieldset>}
  </>;
}
