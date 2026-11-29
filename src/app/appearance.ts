import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useLayoutEffect, useRef, useState } from "react";

export const THEME_MODES = ["light", "dark", "system"] as const;
export type ThemeMode = typeof THEME_MODES[number];
type Scheme = Exclude<ThemeMode, "system">;

export interface Appearance {
  mode: ThemeMode;
  effective?: Scheme;
}

export const DEFAULT_APPEARANCE: Appearance = { mode: "light" };
const STORAGE_KEY = "ooo-splat-appearance";
const inDesktop = () => "__TAURI_INTERNALS__" in window;
const systemPreference = () => window.matchMedia?.("(prefers-color-scheme: dark)");

export async function loadAppearance(): Promise<Appearance> {
  if (inDesktop()) {
    try {
      return await invoke<Appearance>("get_appearance");
    } catch (error) {
      console.warn("Could not load the desktop appearance", error);
      return DEFAULT_APPEARANCE;
    }
  }
  try {
    const stored = window.localStorage.getItem(STORAGE_KEY);
    const mode = THEME_MODES.find(candidate => candidate === stored);
    return mode ? { mode } : DEFAULT_APPEARANCE;
  } catch {
    return DEFAULT_APPEARANCE;
  }
}

export function applyAppearance({ mode, effective }: Appearance) {
  const scheme = effective ?? (mode === "system" ? (systemPreference()?.matches ? "dark" : "light") : mode);
  document.documentElement.dataset.theme = scheme;
  return scheme;
}

export interface AppearanceControl {
  mode: ThemeMode;
  saving: boolean;
  failed: boolean;
  changeMode: (mode: ThemeMode) => Promise<void>;
}

export function useAppearance(initial: Appearance): AppearanceControl {
  const [appearance, setAppearance] = useState(initial);
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState(false);
  const pending = useRef(false);
  const nativeSystem = inDesktop() && initial.effective !== undefined;
  const { mode } = appearance;

  useLayoutEffect(() => { applyAppearance(appearance); }, [appearance]);

  useLayoutEffect(() => {
    if (!nativeSystem) return;
    let mounted = true;
    const show = async () => {
      let pageScheme = applyAppearance(initial);
      while (mounted) {
        const resolved = await invoke<Scheme | null>("appearance_page_ready", { pageScheme });
        if (!resolved || !mounted) return;
        pageScheme = applyAppearance({ mode: initial.mode, effective: resolved });
        setAppearance(current => current.mode === initial.mode ? { ...current, effective: resolved } : current);
      }
    };
    void show().catch(error => console.warn("Could not confirm the initial appearance", error));
    return () => { mounted = false; };
  }, [initial, nativeSystem]);

  useEffect(() => {
    if (mode !== "system") return;
    const update = (effective: Scheme) => setAppearance(current =>
      current.mode === "system" && current.effective !== effective ? { ...current, effective } : current,
    );
    if (!nativeSystem) {
      const media = systemPreference();
      if (!media) return;
      const changed = () => update(media.matches ? "dark" : "light");
      media.addEventListener("change", changed);
      changed();
      return () => media.removeEventListener("change", changed);
    }

    let active = true;
    let revision = 0;
    const subscription = listen<Scheme>("appearance-system-changed", ({ payload }) => {
      revision++;
      if (active) update(payload);
    }, { target: "main" });
    void subscription.then(async () => {
      // Catch a system change that arrived between loading the preference and listening.
      const observed = revision;
      const latest = await invoke<Appearance>("get_appearance");
      if (active && observed === revision && latest.mode === "system" && latest.effective) update(latest.effective);
    }).catch(error => console.warn("Could not watch the system appearance", error));
    return () => {
      active = false;
      void subscription.then(unlisten => unlisten()).catch(() => undefined);
    };
  }, [mode, nativeSystem]);

  const changeMode = async (next: ThemeMode) => {
    if (pending.current || next === mode) return;
    pending.current = true;
    setSaving(true);
    setFailed(false);
    try {
      if (inDesktop()) {
        setAppearance(await invoke<Appearance>("set_appearance", { mode: next }));
      } else {
        window.localStorage.setItem(STORAGE_KEY, next);
        setAppearance({ mode: next });
      }
    } catch {
      setFailed(true);
    } finally {
      pending.current = false;
      setSaving(false);
    }
  };

  return { mode, saving, failed, changeMode };
}
