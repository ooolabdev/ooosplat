import { Bot, Cpu, Monitor, Package, RefreshCw, Search, ShieldCheck, X } from "lucide-react";
import { ComponentsPanel, findComponent, type ComponentHealth, type ComponentKind } from "./ComponentsPanel";
import type { OptionalComponentId } from "../lib/optionalComponents";
import { useEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { useI18n } from "../i18n";
import type { TelemetryPreferences } from "../types/telemetry";
import { PrivacySettingsPanel } from "./TelemetryPreferences";

import { AgentConnectionStatus, AgentConnections } from "./AgentConnections";
import { agentNames, type AgentIntegrations, type AgentMode } from "../lib/agentConnections";
import { AppleSiliconDevice, deviceSelection, usesAppleSiliconPanel } from "./GenerationHardwarePanel";
import { getGpuSettings, setGpuSettings } from "../lib/backend";
import type { HardwareSettingsView } from "../types/pipeline";
import { THEME_MODES, type AppearanceControl } from "../app/appearance";

const sections = ["interface", "hardware", "components", "updates", "privacy", "mcp"] as const;
type SettingsSection = typeof sections[number];
const icons = { interface: Monitor, hardware: Cpu, components: Package, updates: RefreshCw, privacy: ShieldCheck, mcp: Bot };

export interface SettingsStart {
  initialSection?: SettingsSection;
  initialComponent?: ComponentKind;
  initialEngine?: OptionalComponentId;
  /** Set only when the topbar opened setup. Null indicates a failed status read. */
  agentOnboarding?: AgentIntegrations | null;
}

export function SettingsDialog({ initialSection = "interface", initialComponent, initialEngine, componentDownload, agentOnboarding, agentRemovalLocked, agentMode = "manual", engines, model, appearance, preferences, telemetryBusy, showRuntimePanel, onTelemetryChange, onRuntimePanelChange, onClose, updatePanel, onHardwareSaved }: ComponentHealth & SettingsStart & {
  agentRemovalLocked?: boolean;
  agentMode?: AgentMode;
  appearance: AppearanceControl;
  updatePanel?: ReactNode;
  preferences: TelemetryPreferences | null;
  telemetryBusy: boolean;
  showRuntimePanel: boolean;
  onTelemetryChange: (enabled: boolean) => void;
  onRuntimePanelChange: (enabled: boolean) => void;
  onClose: () => void;
  onHardwareSaved?: (hardware: HardwareSettingsView) => void;
}) {
  const { t, locale } = useI18n();
  const [section, setSection] = useState<SettingsSection>(initialSection);
  const [initialAgents, setInitialAgents] = useState(agentOnboarding);
  const [agentSearch, setAgentSearch] = useState<{ query: string }>();
  const [query, setQuery] = useState("");
  const search = useRef<HTMLInputElement>(null);
  const [component, setComponent] = useState<ComponentKind>(initialComponent ?? "sam");
  const labels = { interface: t("settings.interface"), hardware: t("settings.hardware"), components: t("parts.title"),
    updates: t("update.settingsTitle"), privacy: t("settings.privacy"), mcp: locale === "zh-CN" ? "Agent 接入" : "Agent integration" };
  const [hardware, setHardware] = useState<HardwareSettingsView | null>(null);
  const [hardwareBusy, setHardwareBusy] = useState(false);
  const [hardwareError, setHardwareError] = useState<string | null>(null);
  const applePanel = usesAppleSiliconPanel(hardware);
  const tabs = useRef<Array<HTMLButtonElement | null>>([]);
  const needle = query.trim().toLowerCase();
  const hit = needle ? findComponent(needle, t) : undefined;
  const matches = sections.filter(item => labels[item].toLowerCase().includes(needle)
    || (item === "components" && hit)
    || (item === "mcp" && ["MCP", "dsh", ...Object.values(agentNames)].some(name => name.toLowerCase().includes(needle)))
    || (item === "interface" && [t("settings.appearance"), t("settings.runtimePanel")].some(v => v.toLowerCase().includes(needle)))
    || (item === "hardware" && t("settings.defaultGpu").toLowerCase().includes(needle)));

  useEffect(() => {
    const previous = document.activeElement;
    tabs.current[sections.indexOf(initialSection)]?.focus();
    return () => {
      if (agentOnboarding !== undefined && previous instanceof HTMLElement) previous.focus({ preventScroll: true });
    };
  }, [initialSection, agentOnboarding]);

  useEffect(() => {
    const closeOnEscape = (event: globalThis.KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing) return;
      if (event.key === "/" && !event.ctrlKey && !event.metaKey && !event.altKey &&
          !(event.target instanceof HTMLInputElement || event.target instanceof HTMLTextAreaElement)) {
        event.preventDefault();
        search.current?.focus();
      }
      if (event.key === "Escape" && query) {
        setQuery("");
        return;
      }
      if (event.key === "Escape") onClose();
    };
    window.addEventListener("keydown", closeOnEscape);
    return () => window.removeEventListener("keydown", closeOnEscape);
  }, [query, onClose]);

  useEffect(() => {
    if (section !== "hardware" || hardware || hardwareBusy || hardwareError !== null) return;
    setHardwareBusy(true);
    void getGpuSettings(true).then(setHardware).catch(error => setHardwareError(String(error))).finally(() => setHardwareBusy(false));
  }, [hardware, hardwareBusy, hardwareError, section]);

  const saveHardware = async (next: HardwareSettingsView["settings"]) => {
    setHardwareBusy(true); setHardwareError(null);
    try {
      const saved = await setGpuSettings(next);
      setHardware(saved);
      onHardwareSaved?.(saved);
    }
    catch (error) { setHardwareError(String(error)); }
    finally { setHardwareBusy(false); }
  };

  const select = (item: SettingsSection) => {
    if (item === "components" && hit) setComponent(hit);
    if (item !== "mcp") setInitialAgents(undefined);
    setAgentSearch(item === "mcp" && needle ? { query: needle } : undefined);
    setQuery("");
    setSection(item);
    tabs.current[sections.indexOf(item)]?.focus();
  };
  const selectFromKeyboard = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    let next = index;
    if (event.key === "ArrowDown" || event.key === "ArrowRight") next = (index + 1) % matches.length;
    else if (event.key === "ArrowUp" || event.key === "ArrowLeft") next = (index - 1 + matches.length) % matches.length;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = matches.length - 1;
    else return;
    event.preventDefault();
    select(matches[next]);
  };

  return <div className="privacy-backdrop" role="presentation">
    <section className="settings-dialog" role="dialog" aria-modal="true" aria-label={t("settings.title")}>
      <div className="settings-layout">
        <aside className="settings-rail">
          <label className="settings-search">
            <Search size={15} aria-hidden="true" />
            <input ref={search} type="search" placeholder={t("settings.search")} aria-label={t("settings.search")}
              value={query} onChange={e => setQuery(e.currentTarget.value)} onKeyDown={e => {
                if (e.nativeEvent.isComposing) return;
                if (e.key === "Enter" && matches.length) { e.preventDefault(); select(matches[0]); }
                if (e.key === "Escape" && query) { e.preventDefault(); setQuery(""); }
              }} />
            {!query && <kbd aria-hidden="true">/</kbd>}
          </label>
          {!matches.length && <p role="status">{t("settings.notFound")}</p>}
          <nav className="settings-sidebar" aria-label={t("settings.categories")} role="tablist" aria-orientation="vertical">
          {matches.map((item, index) => { const Icon = icons[item]; return <button
            key={item}
            ref={(node) => { tabs.current[sections.indexOf(item)] = node; }}
            type="button"
            role="tab"
            id={`settings-tab-${item}`}
            aria-selected={section === item}
            aria-controls={`settings-panel-${item}`}
            tabIndex={(matches.includes(section) ? section === item : index === 0) ? 0 : -1}
            onClick={() => select(item)}
            onKeyDown={(event) => selectFromKeyboard(event, index)}
          ><Icon size={15} /><span>{labels[item]}</span></button>; })}
          </nav>
        </aside>
        <header className="settings-heading">
          <h2><span>{t("top.settings")}</span><span aria-hidden="true">/</span>{labels[section]}</h2>
          {section === "mcp" && <AgentConnectionStatus mode={agentMode} />}
          <button type="button" aria-label={t("settings.closeAria")} onClick={onClose}><X size={16} /></button>
        </header>
        <div key={section} className={section === "components" ? "settings-content settings-components" : "settings-content"}>
          {section === "components" && <ComponentsPanel engines={engines} model={model} selected={component} onSelect={setComponent}
            componentDownload={componentDownload} target={initialComponent === component ? initialEngine : undefined} />}
          {section === "interface" && <section id="settings-panel-interface" role="tabpanel" aria-labelledby="settings-tab-interface">
            <div className="settings-section-heading"><h3>{t("settings.interface")}</h3><p>{t("settings.interfaceHint")}</p></div>
            <div className="settings-row settings-appearance-row">
              <label htmlFor="settings-appearance">{t("settings.appearance")}</label>
              <select id="settings-appearance" value={appearance.mode} aria-busy={appearance.saving} onChange={event => {
                const mode = THEME_MODES.find(option => option === event.target.value);
                if (mode) void appearance.changeMode(mode);
              }}>
                {THEME_MODES.map(mode => <option key={mode} value={mode}>{t(`settings.appearance.${mode}`)}</option>)}
              </select>
            </div>
            {appearance.failed && <p role="alert" className="settings-unavailable">{t("settings.appearance.saveFailed")}</p>}
            <div className="settings-row">
              <div><strong>{t("settings.runtimePanel")}</strong><p>{t("settings.runtimePanelHint")}</p></div>
              <button type="button" role="switch" aria-checked={showRuntimePanel} aria-label={t("settings.runtimePanel")} className={showRuntimePanel ? "settings-switch enabled" : "settings-switch"} onClick={() => onRuntimePanelChange(!showRuntimePanel)}><span /></button>
            </div>
          </section>}
          {section === "updates" && <section id="settings-panel-updates" role="tabpanel" aria-labelledby="settings-tab-updates">
            {updatePanel}
          </section>}
          {section === "hardware" && <section id="settings-panel-hardware" role="tabpanel" aria-labelledby="settings-tab-hardware">
            <div className="settings-section-heading"><h3>{t("settings.hardware")}</h3>{hardware && !applePanel && <p>{t("settings.hardwareHint")}</p>}</div>
            {hardware && applePanel ? <AppleSiliconDevice hardware={hardware} settings disabled={hardwareBusy}
              onRefresh={() => { setHardwareError(null); setHardware(null); }}
              onSelect={defaultGpu => void saveHardware({ ...hardware.settings, defaultGpu })} /> : hardware ? <>
              <div className="settings-row settings-row-stacked"><div><strong>{t("settings.defaultGpu")}</strong><p>{t("settings.defaultGpuHint")}</p></div>
                <select disabled={hardwareBusy} value={hardware.settings.defaultGpu?.localDeviceId ?? ""} onChange={event => {
                  const device = hardware.inventory.devices.find(item => item.localDeviceId === event.target.value);
                  if (device) void saveHardware({ ...hardware.settings, defaultGpu: deviceSelection(device) });
                }}>
                  <option value="" disabled>{hardware.inventory.devices.find(item => item.recommended)?.name ? `${t("gpu.recommended")}: ${hardware.inventory.devices.find(item => item.recommended)!.name}` : t("common.unavailable")}</option>
                  {hardware.inventory.devices.map(device => <option key={device.localDeviceId} value={device.localDeviceId}>{device.name}{device.recommended ? ` · ${t("gpu.recommended")}` : ""}</option>)}
                </select>
              </div>
            </> : hardwareBusy ? <p className="settings-unavailable">{t("gpu.scanningDevices")}</p> : null}
            {hardwareError && <p className="settings-unavailable">{hardwareError}
              {!hardware && <button type="button" disabled={hardwareBusy} className="hardware-check-again" onClick={() => setHardwareError(null)}>{t("geometry.checkAgain")}</button>}
            </p>}
          </section>}
          {section === "mcp" && <section id="settings-panel-mcp" role="tabpanel" aria-labelledby="settings-tab-mcp">
            <AgentConnections initial={initialAgents} removalLocked={agentRemovalLocked} mode={agentMode} search={agentSearch}
              onDismissOnboarding={agentOnboarding === undefined ? undefined : onClose} />
          </section>}
          {section === "privacy" && <section id="settings-panel-privacy" role="tabpanel" aria-labelledby="settings-tab-privacy">
            <div className="settings-section-heading"><h3>{t("settings.privacy")}</h3><p>{t("settings.privacyHint")}</p></div>
            {preferences
              ? <PrivacySettingsPanel preferences={preferences} busy={telemetryBusy} onChange={onTelemetryChange} />
              : <p className="settings-unavailable">{t("settings.privacyUnavailable")}</p>}
          </section>}
        </div>
      </div>
    </section>
  </div>;
}
