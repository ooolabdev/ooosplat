import { createRoot } from "react-dom/client";
import { App } from "./app/App";
import { applyAppearance, loadAppearance } from "./app/appearance";
import { LanguageProvider } from "./i18n";
import { getStartupProjects } from "./lib/backend";
import "./styles.css";

// Start the read-only page alongside appearance loading; never hold the first
// render for either project metadata or the authoritative recovery path.
const initialProjects = "__TAURI_INTERNALS__" in window ? getStartupProjects().catch(() => []) : undefined;

if ("__TAURI_INTERNALS__" in window) {
  void import("./lib/mcpExportExecutor").then(async ({ startMcpExportExecutor }) => {
    const dispose = await startMcpExportExecutor();
    import.meta.hot?.dispose(() => { void dispose(); });
  }).catch(error => console.warn("MCP export executor unavailable", error));
}

void loadAppearance().then(initialAppearance => {
  applyAppearance(initialAppearance);
  createRoot(document.getElementById("root")!).render(<LanguageProvider>
    <App initialAppearance={initialAppearance} initialProjects={initialProjects} />
  </LanguageProvider>);
});
