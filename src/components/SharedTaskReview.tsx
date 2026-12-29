import { Clock3 } from 'lucide-react';
import { useI18n, type TranslationKey } from '../i18n';
import type { TaskReview } from '../types/tasks';
import './SharedTaskReview.css';

const formats = new Map<string, TranslationKey>([
  ['ply', 'export.format.ply'], ['compressed-ply', 'export.format.compressedPly'],
  ['sog', 'export.format.sog'], ['spz', 'export.format.spz'],
]);
const decisions = new Map<string, [string, string]>([
  ['approve', ['已通过', 'Approved']], ['correct', ['要求修正', 'Correction requested']],
  ['retry', ['要求重试', 'Retry requested']], ['reject', ['未通过', 'Rejected']],
  ['timeout', ['已超时', 'Timed out']], ['exhausted', ['修正次数已用完', 'Retry limit reached']],
]);

/** The task service owns review decisions and timeouts, including across runs. */
export function SharedTaskReview({ review }: { review: TaskReview }) {
  const { locale, t, formatDate } = useI18n();
  const zh = locale === 'zh-CN';
  const stage = (value: string) => {
    switch (value) {
      case 'masks': return zh ? '遮罩' : 'Masks';
      case 'reconstruction': return t('stage.reconstruction');
      case 'delivery': return zh ? '交付结果' : 'Delivery';
      default: return t('common.unavailable');
    }
  };
  const pending = review.closed ? null : review.pending;
  const state = review.closed ? 'closed' : pending ? 'pending' : 'active';
  const latest = review.history.at(-1);
  const used = review.history.filter(item => item.stage === pending && (item.decision === 'correct' || item.decision === 'retry')).length;
  const left = Math.max(0, review.maxRetries - used);
  const deadline = pending && review.deadline && Number.isFinite(Date.parse(review.deadline)) ? review.deadline : null;
  const title = zh ? 'Agent 审核' : 'Agent review';
  return <section className="agent-review" aria-label={title} data-review-state={state} data-review-stage={pending ?? undefined}>
    <header>
      <h3>{title}</h3>
      <span role="status">
        {pending && <Clock3 size={13} aria-hidden="true" />}
        {review.closed ? (zh ? '审核已结束' : 'Review closed')
          : pending ? (zh ? `待审核 · ${stage(pending)}` : `Awaiting review · ${stage(pending)}`)
          : (zh ? '当前无待审环节' : 'No review pending')}</span>
    </header>
    {review.goal && <p className="review-goal">{review.goal}</p>}
    <div className="review-terms">
      <span>{t(formats.get(review.output) ?? 'common.unavailable')}</span>
      {!review.closed && <span>
        {pending
          ? (zh ? `还可修正 ${left} 次` : `${left} ${left === 1 ? 'retry' : 'retries'} left`)
          : (zh ? `每个环节最多修正 ${review.maxRetries} 次` : `Up to ${review.maxRetries} ${review.maxRetries === 1 ? 'retry' : 'retries'} per stage`)}
        {' · '}
        {deadline ? <>{zh ? '截止 ' : 'Due '}<time dateTime={deadline}>{formatDate(deadline)}</time></>
          : (zh ? `审核时限 ${review.timeoutMinutes} 分钟` : `${review.timeoutMinutes} min review limit`)}
      </span>}
    </div>
    {latest && <dl>
      <dt>{zh ? '最近审核' : 'Last review'}</dt>
      <dd data-review-decision={latest.decision}>
        {stage(latest.stage)}{' · '}{decisions.get(latest.decision)?.[zh ? 0 : 1] ?? t('common.unavailable')}
        {latest.reason && <span className="review-reason"> · {latest.reason}</span>}
      </dd>
    </dl>}
  </section>;
}
