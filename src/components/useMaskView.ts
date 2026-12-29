import { invoke } from '@tauri-apps/api/core';
import { useEffect, useRef, useState } from 'react';
import { LensProjection } from '../lib/maskProjection';
import type { PreviewSource } from './MaskEditor';

interface View {
  frame: number;
  lenses: boolean;
  photo: ImageBitmap;
  projection?: LensProjection;
}
export function stopPreview(id: string) {
  void invoke('cancel_mask_preview', { id }).catch(() => {});
}

/** One small LRU per open editor. The bitmap arrives first; its optional
 * direction map is requested separately and never blocks painting the view. */
export function useMaskView(material: PreviewSource, frame: number, expanded = false) {
  const [session] = useState(() => crypto.randomUUID());
  const [reload, retry] = useState(0);
  const [view, setView] = useState<View>();
  const [error, setError] = useState<unknown>();
  const cache = useRef(new Map<number, View>());
  const { source, identity } = material;
  const lenses = !expanded && source.kind === 'video' && /\.insv$/i.test(source.path);
  const key = lenses ? -frame - 1 : frame;

  useEffect(() => {
    const recent = cache.current;
    return () => {
      for (const item of recent.values()) item.photo.close();
      recent.clear();
      void invoke('release_mask_view', { session }).catch(() => {});
    };
  }, [session]);
  useEffect(() => {
    const recent = cache.current;
    let live = true;
    let id: string | undefined;
    setError(undefined);
    async function load() {
      let current = recent.get(key);
      if (!current) {
        id = crypto.randomUUID();
        const bytes = await invoke<ArrayBuffer>('mask_preview', { preview: {
          source, identity, frame, session, id, lenses, foreground: false, recipe: null, gpu: null,
        }, ...(material.controlRevision == null ? {} : { controlRevision: material.controlRevision }) });
        id = undefined;
        if (!live) return;
        const photo = await createImageBitmap(new Blob([bytes], { type: 'image/png' }));
        if (!live) { photo.close(); return; }
        current = { frame, photo, lenses };
      }
      recent.delete(key);
      recent.set(key, current);
      if (recent.size > 3) {
        const oldest = recent.keys().next().value!;
        recent.get(oldest)?.photo.close();
        recent.delete(oldest);
      }
      setView(current);
      if (lenses && !current.projection) {
        id = crypto.randomUUID();
        const map = await invoke<ArrayBuffer>('mask_lens_map', { source, identity, frame, session, id });
        id = undefined;
        if (!live) return;
        const ready = { ...current, projection: new LensProjection(map) };
        recent.set(key, ready);
        setView(ready);
      }
    }
    void load().catch(err => { if (live) setError(err); });
    return () => {
      live = false;
      if (id) stopPreview(id);
    };
  }, [session, identity, frame, reload, lenses]);

  const current = view?.frame === frame && view.lenses === lenses ? view : undefined;
  return { session, photo: current?.photo, projection: current?.projection,
    ready: !!current && (!lenses || !!current.projection),
    loaded: !!view, error, retry: () => retry(n => n + 1) };
}
