import { useMemo, useReducer } from "react";

const keyFor = (id: string) => `ooo-splat-project-alias-v1:${id}`;

export function isRenameShortcut(event: KeyboardEvent) {
  return event.key === "F2" && !event.defaultPrevented && !event.repeat && !event.isComposing
    && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey;
}

export function nameError(name: string) {
  if (!name) return "project.nameRequired";
  if (Array.from(name).length > 64) return "project.nameTooLong";
  return null;
}

function readAlias(id: string) {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(keyFor(id)) ?? "null");
    return typeof value === "string" && !nameError(value.trim()) ? value.trim() : null;
  } catch {
    return null;
  }
}

/** Keep aliases out of catalog objects, saved drafts and engine requests. */
export function useProjectAliases() {
  // The same project can appear in several places during frequent progress updates.
  const cache = useMemo(() => new Map<string, string | null>(), []);
  const [revision, refresh] = useReducer((previous: number) => previous + 1, 0);

  function get(id: string | null | undefined) {
    if (!id) return null;
    if (!cache.has(id)) cache.set(id, readAlias(id));
    return cache.get(id) ?? null;
  }

  function save(id: string, alias: string | null) {
    try {
      if (alias === null) localStorage.removeItem(keyFor(id));
      else localStorage.setItem(keyFor(id), JSON.stringify(alias));
    } catch {
      return false;
    }
    cache.set(id, alias);
    refresh();
    return true;
  }

  // A rename invalidates cached activity titles. Merely selecting a project does not.
  return useMemo(() => ({ get, save }), [cache, revision]);
}
