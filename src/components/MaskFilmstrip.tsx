import { invoke } from '@tauri-apps/api/core';
import { Pencil, TriangleAlert } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useI18n } from '../i18n';
import type { PreviewSource } from './MaskEditor';

interface StripProps {
  loaded: boolean;
  material: PreviewSource;
  position: number;
  count: number;
  marked: Set<number>;
  corrected: Set<number>;
  onMove: (index: number) => void;
}

const slots = 7;

export function MaskFilmstrip({ loaded, material, position, count, marked, corrected, onMove }: StripProps) {
  const { t } = useI18n();
  const first = Math.floor(position / slots) * slots;
  const frames = Array.from({ length: Math.min(slots, count - first) },
    (_, i) => material.frames?.[first + i] ?? first + i);
  const key = JSON.stringify([material.identity, frames]);
  const [sheet, setSheet] = useState<{ key: string; url: string }>();

  useEffect(() => {
    if (!loaded || typeof URL.createObjectURL !== 'function') return;
    const id = crypto.randomUUID();
    let closed = false, url = '', finished = false;
    // Scrubbing should not enqueue a video decode per slider tick.
    const timer = setTimeout(() => {
      void invoke<ArrayBuffer>('mask_filmstrip', { id, source: material.source, identity: material.identity, frames })
        .then(bytes => {
          if (closed) return;
          url = URL.createObjectURL(new Blob([bytes], { type: 'image/png' }));
          setSheet({ key, url });
        })
        .catch(() => { /* The numbered slots and full-size editor remain available. */ })
        .finally(() => { finished = true; });
    }, 140);
    return () => {
      closed = true;
      clearTimeout(timer);
      if (!finished) void invoke('cancel_mask_preview', { id }).catch(() => {});
      if (url) URL.revokeObjectURL(url);
    };
  }, [key, loaded]);

  return <div className="mask-strip" role="group" aria-label={t('ai.view')}>
    {frames.map((frame, i) => {
      const warning = marked.has(frame);
      const edited = corrected.has(frame);
      const name = material.frames ? '#' + frame : String(first + i + 1);
      const label = [t(material.frames ? 'ai.scope' : 'ai.view'), name,
        warning ? t('ai.review') : edited ? t('ai.edited') : ''].filter(Boolean).join(' ');
      return <button type="button" key={frame} title={label} aria-label={label}
        aria-current={first + i === position ? 'true' : undefined} onClick={() => onMove(first + i)}>
        <span className="mask-thumb" style={sheet?.key === key ? {
          backgroundImage: 'url("' + sheet.url + '")',
          backgroundSize: frames.length * 100 + '% 100%',
          backgroundPosition: (i / Math.max(1, frames.length - 1)) * 100 + '% 50%',
        } : undefined}/>
        <span className="mask-number">{name}</span>
        {(warning || edited) && <span className="mask-badge">
          {warning ? <TriangleAlert size={13}/> : <Pencil size={12}/>}
        </span>}
      </button>;
    })}
  </div>;
}
