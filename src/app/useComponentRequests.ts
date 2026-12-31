import { useEffect, type Dispatch, type SetStateAction } from "react";
import { listen } from "@tauri-apps/api/event";
import type { SettingsStart } from "../components/SettingsDialog";

// A CLI request is navigation only. In particular, don't replace an open
// settings dialog (it may contain unsaved changes), or initiate a download.
export function useComponentRequests(open: Dispatch<SetStateAction<SettingsStart | null>>) {
  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    let disposed = false;
    let off: (() => void) | undefined;
    void listen<{ component?: string; id?: string }>("component-request", ({ payload }) => {
      const component = payload?.component;
      if (disposed || (component !== "sfm" && component !== "train" && component !== "shared")) return;
      const id = payload.id;
      const initialEngine = id === "flashsfm" || id === "vggt-mu" || id === "instantgs" || id === "gpu-runtime" ? id : undefined;
      open(previous => previous ?? { initialSection: "components", initialComponent: component, initialEngine });
    }).then(dispose => {
      if (disposed) dispose();
      else off = dispose;
    }).catch(() => { /* Settings remain accessible from the title bar. */ });
    return () => { disposed = true; off?.(); };
  }, [open]);
}
