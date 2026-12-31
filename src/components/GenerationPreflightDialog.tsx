import { useEffect, useRef, useState } from 'react';
import { X } from 'lucide-react';
import { useI18n } from '../i18n';
import { answerIsValid, type PreflightAnswers, type PreflightQuestion } from '../app/generationPreflight';

export interface PreflightSession { questions: PreflightQuestion[]; finalLabel: string; resolve: (answers: PreflightAnswers | null) => void }

const RESHOOT_CONDITION_ORDER = ['appearance', 'geometry', 'unsure', 'good'] as const;
export type VggtAdvice = { state: 'input' | 'device' | 'checking' | 'missing' | 'ready'; reason?: string };

export function GenerationPreflightDialog({ session, onFinish, onSelectVggt, onManageVggt, eligibility }: {
  session: PreflightSession;
  onFinish: (answers: PreflightAnswers | null) => void;
  onSelectVggt?: (question: PreflightQuestion) => void;
  onManageVggt?: () => void;
  eligibility?: (question: PreflightQuestion) => VggtAdvice;
}) {
  const { t, locale } = useI18n();
  const [index, setIndex] = useState(0);
  const [answers, setAnswers] = useState<PreflightAnswers>({});
  const root = useRef<HTMLElement>(null);
  const finished = useRef(false);
  const question = session.questions[index];
  const draft = question.draft;
  const vggt = draft.engineSettings?.custom !== false && draft.engineSettings?.sfm === 'vggt-mu';
  const advice = question.kind === 'smallImages' && !vggt ? eligibility?.(question) : undefined;
  const offer = advice?.state;
  const zh = locale === 'zh-CN';
  const finish = (result: PreflightAnswers | null) => { if (!finished.current) { finished.current = true; onFinish(result); } };
  useEffect(() => {
    const previous = document.activeElement as HTMLElement | null;
    root.current?.focus();
    return () => { if (previous?.isConnected) previous.focus(); };
  }, []);
  const last = index === session.questions.length - 1;
  const condition = question.kind === 'reshootCondition';
  const camera = question.kind === 'reshootCamera';
  const titleKey = condition ? 'reshoot.conditionTitle' : camera ? 'reshoot.cameraTitle' : 'dialog.smallSequenceTitle';
  const currentValid = answerIsValid(question, answers[question.id]);
  const complete = session.questions.every(item => answerIsValid(item, answers[item.id]));
  return <div className="preflight-backdrop" onKeyDown={event => {
    if (event.key === 'Escape') { event.preventDefault(); event.stopPropagation(); finish(null); }
    if (event.key === 'Tab') {
      const elements = Array.from(root.current?.querySelectorAll<HTMLElement>('button:not(:disabled),input:not(:disabled),summary,[tabindex="0"]') ?? []);
      const first = elements[0], final = elements.at(-1);
      if (event.shiftKey && (document.activeElement === first || document.activeElement === root.current)) { event.preventDefault(); final?.focus(); }
      else if (!event.shiftKey && document.activeElement === final) { event.preventDefault(); first?.focus(); }
    }
  }}>
    <section ref={root} tabIndex={-1} className="preflight-dialog" role="dialog" aria-modal="true" aria-labelledby="preflight-title" aria-describedby="preflight-description">
      <header><div><small>{t('preflight.step', { current: index + 1, total: session.questions.length })}</small><h2 id="preflight-title">{t(titleKey)}</h2></div><button type="button" aria-label={t('common.close')} onClick={() => finish(null)}><X size={18} /></button></header>
      <div className="preflight-body" key={question.id}>
          {(question.kind !== 'smallImages' || question.draft.inputs?.mode !== 'materials' || question.draft.inputs.items.length === 1) && <strong className="preflight-source">{question.draft.inputPath?.split(/[\\/]/).at(-1)}</strong>}
          <p id="preflight-description">{condition ? t('reshoot.conditionTitle') : camera ? t('reshoot.cameraDescription') : t('dialog.smallSequence', { count: question.imageCount ?? question.draft.imageSequence?.imageCount ?? 0 })}</p>
          {camera && <div className="preflight-choices" role="radiogroup" aria-labelledby="preflight-title">{(['same','different','unsure'] as const).map(value => <label key={value} className="preflight-accept"><input type="radio" name={question.id} value={value} checked={answers[question.id] === value} onChange={() => setAnswers(current => ({...current,[question.id]:value}))} />{t(`reshoot.camera.${value}`)}</label>)}</div>}
          {condition && <div className="preflight-choices" role="radiogroup" aria-labelledby="preflight-title">{RESHOOT_CONDITION_ORDER.map(value => {
            const duration = value === 'appearance' ? 'fastest' : value === 'good' ? 'slowest' : null;
            return <label key={value} className="preflight-accept preflight-condition"><input type="radio" name={question.id} value={value} checked={answers[question.id] === value} onChange={() => setAnswers(current => ({...current,[question.id]:value}))} /><span className="preflight-condition-copy"><span className="preflight-condition-title"><strong>{t(`reshoot.condition.${value}`)}</strong>{duration && <em>{t(`reshoot.condition.${duration}`)}</em>}</span><small>{t(`reshoot.condition.${value}Hint`)}</small></span></label>;
          })}</div>}
          {question.kind === 'smallImages' && (vggt || offer) && <div className="preflight-vggt" data-offer={offer}>
            {vggt ? <>
              <strong>{zh ? '已选择 VGGT-μ' : 'VGGT-μ selected'}</strong>
              <p>{zh ? '适用于 2–32 张照片。请确保相邻照片能看到相同的物体。' : 'For 2–32 photos. Make sure neighboring views show the same subject.'}</p>
            </> : offer === 'checking' ? <strong role="status">
              {zh ? '正在检查 VGGT-μ 兼容性…' : 'Checking VGGT-μ compatibility…'}
            </strong> : offer === 'input' || offer === 'device' ? <>
              <strong>{zh ? '当前配置不适用 VGGT-μ' : 'VGGT-μ is unavailable with this setup'}</strong>
              <p>{advice?.reason} {zh ? '可保留当前方案，或补拍更多角度。' : 'Keep your current method or add more views.'}</p>
            </> : offer === 'missing' ? <>
              <strong>{zh ? 'VGGT-μ 适合少量照片的相机重建' : 'VGGT-μ can reconstruct cameras from a small photo set'}</strong>
              <p>{advice?.reason} {zh ? '在「设置 → 组件管理 → 相机重建」查看所需文件，下载后选择「导入离线包」。' : 'See the required files in Settings → Components → Camera reconstruction. Download them, then select Import offline.'}</p>
              {onManageVggt && <button type="button" className="manage-vggt" onClick={() => {
                finish(null);
                onManageVggt();
              }}>{zh ? '获取 VGGT-μ' : 'Get VGGT-μ'}</button>}
            </> : <>
              <strong>{zh ? '照片较少时，建议尝试 VGGT-μ' : 'For a small photo set, try VGGT-μ'}</strong>
              <p>{zh ? '适用于 2–32 张尺寸和相机参数一致的普通 RGB 照片。'
                : 'Use 2–32 RGB photos with matching dimensions and camera settings.'}</p>
              <ol>
                <li>{zh ? '在「生成质量」选择「自定义」。' : 'Under Generation quality, select Custom.'}</li>
                <li>{zh ? '将「相机重建」改为 VGGT-μ，重建质量选「平衡」。'
                  : 'Set Camera reconstruction to VGGT-μ and Reconstruction quality to Balanced.'}</li>
                <li>{zh ? '保留「模型训练」的选择，点击「开始生成」。'
                  : 'Keep your model trainer and click Start generation.'}</li>
              </ol>
              {offer === 'ready' && onSelectVggt && <button type="button" className="use-vggt" onClick={() => {
                finish(null);
                onSelectVggt(question);
              }}>{zh ? '切换至 VGGT-μ' : 'Switch to VGGT-μ'}</button>}
            </>}
          </div>}
          {question.kind === 'smallImages' && <details className="preflight-advice">
            <summary>{zh ? '怎样补拍更容易成功？' : 'How can I improve my photo coverage?'}</summary>
            <ul>
              <li>{t('captureAdvice.overlap')}</li>
              <li>{t('captureAdvice.coverage')}</li>
              {draft.inputs?.mode === 'materials' && draft.inputs.items.length > 1 && <li>{t('captureAdvice.multiInput')}</li>}
              <li>{t('captureAdvice.consistency')}</li>
              <li>{t('captureAdvice.aiWarning')}</li>
            </ul>
          </details>}
          {question.kind === 'smallImages' ? <label className="preflight-accept"><input type="checkbox" checked={answers[question.id] === 'accepted'} onChange={event => setAnswers(current => ({ ...current, [question.id]: event.target.checked ? 'accepted' : '' }))} />{t('preflight.acceptWarning')}</label> : null}
      </div>
      <footer><button type="button" className="secondary-action" onClick={() => finish(null)}>{t('common.cancel')}</button><div>{index > 0 && <button type="button" className="secondary-action" onClick={() => setIndex(value => value - 1)}>{t('preflight.previous')}</button>}<button type="button" className="primary-action" disabled={!currentValid || (last && !complete)} onClick={() => last ? finish(answers) : setIndex(value => value + 1)}>{last ? session.finalLabel : t('preflight.next')}</button></div></footer>
    </section>
  </div>;
}
