import { getCurrentWindow } from "@tauri-apps/api/window";
import { Copy, Minus, Square, X } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useI18n } from "../i18n";

export type WindowChromeKind = "desktop" | "mac" | "browser";

/** Only the actual main window has these permissions. Browser fixtures and
 * exported viewers never display controls for a window they do not own. */
export function currentWindowChrome(): WindowChromeKind {
  const host = typeof window === "undefined" ? undefined : window as Window & {
    __TAURI_INTERNALS__?: { metadata?: { currentWindow?: { label?: string } } };
  };
  if (host?.__TAURI_INTERNALS__?.metadata?.currentWindow?.label !== "main") return "browser";
  return /^Mac/i.test(host.navigator.platform) ? "mac" : "desktop";
}

export function windowChromeClass(kind: WindowChromeKind): string {
  return kind === "mac" ? " native-titlebar-mac" : kind === "desktop" ? " native-titlebar-desktop" : "";
}

function logWindowError(error: unknown) {
  console.warn("Window control failed", error);
}

function DesktopWindowControls() {
  const { t } = useI18n();
  const native = useMemo(() => getCurrentWindow(), []);
  const [maximized, setMaximized] = useState(false);
  const mounted = useRef(false);
  const query = useRef(0);
  const refresh = useCallback(async () => {
    const generation = ++query.current;
    const value = await native.isMaximized();
    if (mounted.current && query.current === generation) setMaximized(value);
  }, [native]);

  useEffect(() => {
    mounted.current = true;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    const resized = () => { if (!disposed) void refresh().catch(logWindowError); };
    void native.onResized(resized).then(stop => {
      if (disposed) stop(); else unlisten = stop;
    }).catch(logWindowError);
    resized();
    return () => {
      disposed = true;
      mounted.current = false;
      query.current++;
      unlisten?.();
    };
  }, [native, refresh]);

  const maximizeLabel = t(maximized ? "window.restore" : "window.maximize");
  return <div className="window-controls" data-tauri-drag-region="false">
    <button type="button" className="window-control" title={t("window.minimize")} aria-label={t("window.minimize")}
      onClick={() => void native.minimize().catch(logWindowError)}><Minus size={15} strokeWidth={1.6} aria-hidden="true" /></button>
    <button type="button" className="window-control" title={maximizeLabel} aria-label={maximizeLabel}
      onClick={() => void native.toggleMaximize().then(refresh).catch(logWindowError)}>
      {maximized ? <Copy size={13} strokeWidth={1.6} aria-hidden="true" /> : <Square size={13} strokeWidth={1.6} aria-hidden="true" />}
    </button>
    <button type="button" className="window-control window-control-close" title={t("common.close")} aria-label={t("common.close")}
      onClick={() => void native.close().catch(logWindowError)}><X size={16} strokeWidth={1.6} aria-hidden="true" /></button>
  </div>;
}

export function WindowControls({ chrome }: { chrome: WindowChromeKind }) {
  // macOS retains the real Cocoa traffic lights in the overlaid titlebar.
  return chrome === "desktop" ? <DesktopWindowControls /> : null;
}
