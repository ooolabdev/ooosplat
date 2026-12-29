import { readFileSync } from "node:fs";
import { expect, it } from "vitest";

it('mutes the entire saved material card like the readonly project and quality fields without changing editable cards', () => {
  const css = readFileSync(new URL('./styles.css', import.meta.url), 'utf8');
  const rules = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)];
  const declarations = (selector: string) => rules.filter(([, selectors]) => selectors.split(',').some(value => value.trim() === selector))
    .map(([, , value]) => value).join(' ');
  expect(declarations(':root')).toContain('--inset-surface: #f2f4f7');
  expect(declarations(':root')).toContain('--text-readonly: #7f8999');
  expect(css).toContain('--media-label: #7183a0');
  expect(css).toContain('--line-faint: #dfe4ed');
  expect(declarations('.material-inputs.read-only')).toContain('border-color: var(--line)');
  for (const selector of ['.material-inputs.read-only', '.material-inputs.read-only .material-input-summary',
    '.material-inputs.read-only .material-row', '.material-inputs.read-only .material-inspector']) {
    expect(declarations(selector)).toContain('background: var(--inset-surface)');
  }
  for (const selector of ['.material-input-summary strong', '.material-input-summary small', '.material-row-copy > strong',
    '.material-row-copy > small', '.material-row-main > svg', '.material-row-meta strong', '.material-row-type',
    '.material-members', '.colmap-path strong', '.colmap-path small', '.material-imported strong',
    '.material-imported small', '.colmap-inspector > .field-note']) {
    expect(declarations(`.material-inputs.read-only ${selector}`)).toContain('color: var(--text-readonly)');
  }
  expect(declarations('.material-input-summary strong')).toContain('color: var(--ink)');
  expect(declarations('.material-row-copy > strong')).toContain('color: var(--ink)');
  expect(declarations('.material-row-main > svg')).toContain('color: var(--blue)');
  expect(declarations('.path-picker.readonly')).toContain('border-color: var(--line)');
  expect(declarations('.path-picker:enabled:hover')).toContain('border-color: var(--blue)');
  expect(declarations('.path-picker:hover:not(:disabled)')).toBe('');
  expect(declarations('button:focus-visible')).toContain('outline: 2px solid');
});

it('removes the persistent frames from add-input buttons and the sampling source selector but keeps keyboard focus', () => {
  const css = readFileSync(new URL('./styles.css', import.meta.url), 'utf8');
  for (const selector of ['\\.material-add-actions button', '\\.material-empty button', '\\.frame-sampling-head select']) {
    const rule = css.match(new RegExp(`${selector}\\s*\\{[^}]+\\}`))?.[0];
    expect(rule).toContain('border: 1px solid transparent');
    expect(rule).toContain('background: transparent');
  }
  for (const selector of ['\\.material-add-actions button:hover:not\\(:disabled\\)', '\\.frame-sampling-head select:hover:not\\(:disabled\\)']) {
    expect(css.match(new RegExp(`${selector}\\s*\\{[^}]+\\}`))?.[0]).not.toMatch(/border|background/);
  }
  expect(css.match(/\.frame-sampling-head select:focus-visible\s*\{[^}]+\}/)?.[0]).toContain('outline: 2px solid');
  expect(css.match(/\.frame-sampling-head select\s*\{[^}]+\}/)?.[0]).toContain('width: 100%');
  expect(css.match(/\.frame-sampling-head output\s*\{[^}]+\}/)?.[0]).toContain('white-space: nowrap');
  expect(css.match(/button:focus-visible\s*\{[^}]+\}/)?.[0]).toContain('outline: 2px solid');
  expect(css.match(/\.colmap-discovery > \.secondary-action\s*\{[^}]+\}/)?.[0]).toContain('border: 1px solid var(--line-dark)');
});

it('sizes the sampling source picker from the current label while bounding it to the right column', () => {
  const css = readFileSync(new URL('./styles.css', import.meta.url), 'utf8');
  const picker = css.match(/\.frame-sampling-material-picker\s*\{[^}]+\}/)?.[0];
  const measure = css.match(/\.frame-sampling-material-measure\s*\{[^}]+\}/)?.[0];
  const select = css.match(/\.frame-sampling-head select\s*\{[^}]+\}/)?.[0];
  expect(picker).toContain('width: max-content');
  expect(picker).toContain('max-width: min(100%,210px)');
  expect(measure).toContain('visibility: hidden');
  expect(select).toContain('position: absolute');
  expect(select).toContain('font: inherit');
  expect(select).toContain('appearance: none');
  expect(css.match(/\.frame-sampling-material-arrow\s*\{[^}]+\}/)?.[0]).toContain('pointer-events: none');
  for (const rule of [measure, select]) expect(rule).toContain('padding: 2px 20px 2px 8px');
});

it('lets every metadata tag share the same gray backdrop as editable and readonly material details', () => {
  const css = readFileSync(new URL('./styles.css', import.meta.url), 'utf8');
  const tag = css.match(/\.source-attribute-tag\s*\{[^}]+\}/)?.[0];
  expect(tag).toContain('background: transparent');
  expect(tag).not.toContain('background: var(--paper)');
  expect(css.match(/\.material-inspector\s*\{[^}]+\}/)?.[0]).toContain('background: var(--inset-surface)');
  expect(css.match(/\.material-inputs\.read-only \.material-inspector\s*\{[^}]+\}/)?.[0]).toContain('background: var(--inset-surface)');
});

it('keeps frame sampling on the same background as the quality and retry controls', () => {
  const css = readFileSync(new URL('./styles.css', import.meta.url), 'utf8');
  expect(css.match(/\.frame-sampling-control\s*\{[^}]+\}/)?.[0]).toContain('background: inherit');
  expect(css.match(/\.frame-sampling-control\.disabled\s*\{[^}]+\}/)?.[0]).toBeUndefined();
  expect(css).toMatch(/\.frame-sampling-control\.disabled \.frame-sampling-head strong,\s*\.frame-sampling-control\.disabled \.frame-sampling-head label,[^}]+color: var\(--text-readonly\)/);
  expect(css).toContain('.frame-sampling-control.disabled > .field-label-row label');
  expect(css.match(/\.locked-quality-settings\s*\{[^}]+\}/)?.[0]).toContain('background: var(--inset-surface)');
  for (const selector of ['quality-option', 'planner-switch']) {
    expect(css.match(new RegExp(`\\.locked-quality-settings \\.${selector}\\s*\\{[^}]+\\}`))?.[0]).toContain('background: var(--inset-surface)');
  }
});

it('keeps Alpha in material details, gray when readonly, without obsolete standalone metrics styling', () => {
  const css = readFileSync(new URL('./styles.css', import.meta.url), 'utf8');
  expect(css).not.toContain('.source-metrics');
  expect(css.match(/\.alpha-source-status\.readonly\s*\{[^}]+\}/)?.[0]).toContain('color: var(--text-readonly)');
  expect(css.match(/\.source-attribute-tag\s*\{[^}]+\}/)?.[0]).not.toContain('border-bottom');
  expect(css.match(/\.alpha-source-status\s*\{[^}]+\}/)?.[0]).toBeUndefined();
  expect(css).toContain('.process-metrics small');
  expect(css).toContain('.process-metrics b');
});

it('keeps the media type and compact metadata tags together with wrapping at narrow widths', () => {
  const css = readFileSync(new URL('./styles.css', import.meta.url), 'utf8');
  const shared = css.match(/\.source-status-hint\s*\{[^}]+\}/)?.[0];
  expect(shared).toContain('display: flex');
  expect(shared).toContain('align-items: center');
  expect(shared).toContain('gap: 8px');
  expect(shared).toContain('color: var(--text-secondary, #536078)');
  expect(css.match(/\.source-status-hint strong\s*\{[^}]+\}/)?.[0]).toContain('font-weight: 600');
  expect(shared).not.toMatch(/border|background/);
  const tags = css.match(/\.source-attribute-tags\s*\{[^}]+\}/)?.[0];
  expect(tags).toContain('display: flex');
  expect(tags).toContain('flex-wrap: wrap');
  expect(tags).not.toMatch(/margin-left: auto|overflow-x: auto/);
  expect(css.match(/\.media-source-type-line\s*\{[^}]+\}/)?.[0]).toContain('flex-wrap: wrap');
  const tag = css.match(/\.source-attribute-tag\s*\{[^}]+\}/)?.[0];
  expect(tag).toContain('display: inline-flex');
  expect(tag).toContain('white-space: nowrap');
  expect(tag).toContain('color: var(--media-label)');
  expect(tag).toContain('border: 1px solid var(--line-faint)');
  expect(css.match(/\.gps-source-hint\s*\{[^}]+\}/)?.[0]).toBeUndefined();
  expect(css.match(/\.material-row\.ready::after,[^}]+\}/)?.[0]).toContain('top: calc(50% - 3px)');
});

it("centers sampling independently of its captions and keeps preview speed outside the scrollable statistics", () => {
  const css = readFileSync(new URL("./styles.css", import.meta.url), "utf8");
  expect(css.match(/\.frame-sampling-head\s*\{[^}]+\}/)?.[0]).toContain("grid-template-columns: minmax(0,1fr) auto minmax(0,1fr)");
  expect(css.match(/\.frame-sampling-foot\s*\{[^}]+\}/)?.[0]).toContain("grid-template-columns: minmax(0,1fr) auto minmax(0,1fr)");
  expect(css.match(/\.preview-status-items\s*\{[^}]+\}/)?.[0]).toContain("overflow-x: auto");
  expect(css.match(/\.preview-roam-speed\s*\{[^}]+\}/)?.[0]).toContain("flex: 0 0 auto");
  expect(css.match(/\.preview-roam-speed input\s*\{[^}]+\}/)?.[0]).toContain("height: 18px");
  for (const pseudo of ['webkit-slider-runnable-track', 'moz-range-track']) {
    expect(css.match(new RegExp(`\\.preview-roam-speed input::-${pseudo}\\s*\\{[^}]+\\}`))?.[0]).toContain('height: 2px');
  }
});

it("keeps topbar controls frameless and changes only color on hover, preserving keyboard focus", () => {
  const css = readFileSync(new URL("./styles.css", import.meta.url), "utf8");
  const rule = (selector: string) => css.match(new RegExp(`${selector}\\s*\\{([^}]+)\\}`))?.[1];
  expect(rule("\\.settings-action")).toContain("background: transparent");
  expect(rule("\\.settings-action")).toContain("border: 1px solid transparent");
  for (const selector of ["\\.settings-action:hover", "\\.update-notice-action", "\\.update-notice-action:hover"]) {
    const declarations = rule(selector);
    expect(declarations).toContain("color:");
    expect(declarations).not.toMatch(/background|border|box-shadow/);
  }
  expect(rule("button:focus-visible")).toContain("outline: 2px solid");
  expect(css.match(/\.topbar-actions\s*\{[^}]*\}/g)).toEqual([expect.stringContaining("gap: 4px")]);
  for (const selector of ["\\.engine-summary", "\\.settings-action"]) {
    expect(rule(selector)).toContain("width: 32px");
    expect(rule(selector)).toContain("height: 32px");
  }
  expect(rule("\\.engine-summary")).toContain("color: var(--green)");
  expect(rule("\\.engine-summary \\.engine-warning")).toContain("color: var(--amber)");
  expect(rule("\\.engine-summary \\.spin")).toContain("color: var(--faint)");
  expect(css).toContain(".settings-action:not([title]):hover::after, .settings-action:focus-visible:not(:hover)::after");
  expect(css).toContain("content: attr(aria-label)");
});

it("uses a frameless hardware selector with a viewport popup and the integrated caption controls", () => {
  const css = readFileSync(new URL("./styles.css", import.meta.url), "utf8");
  const selector = css.match(/^\.generation-gpu-trigger\s*\{[^}]+\}/m)?.[0];
  expect(selector).toContain("background: transparent");
  expect(selector).toContain("border: 0");
  expect(css.match(/^\.generation-gpu-menu, \.material-mask-menu\s*\{[^}]+\}/m)?.[0]).toContain("position: fixed");
  expect(css.match(/^\.generation-gpu-selector\s*\{[^}]+\}/m)?.[0]).toContain("grid-template-columns: 22px minmax(0, 1fr)");
  expect(css.match(/^\.generation-gpu-value\s*\{[^}]+\}/m)?.[0]).toContain("padding: 0");
  expect(css.match(/^\.generation-gpu-icon\s*\{[^}]+\}/m)?.[0]).toContain("grid-row: 1 / span 2");
  expect(css).not.toContain(".brand-mark");
  const caption = css.match(/^\.window-control\s*\{[^}]+\}/m)?.[0];
  expect(caption).toContain("background: transparent");
  expect(caption).toContain("border: 0");
  expect(css).toContain("calc(96px / var(--ui-scale, 1))");
  expect(css).toContain("--titlebar-height: 40px;");
  const topbar = css.match(/^\.topbar\s*\{[^}]+\}/m)?.[0];
  expect(topbar).toContain("height: var(--titlebar-height);");
  expect(css).toContain("--task-detail-gutter: clamp(28px, 3.3vw, 52px);");
  expect(topbar).toContain("padding: 0 16px 0 var(--task-detail-gutter);");
  expect(css.match(/^\.control-pane\s*\{[^}]+\}/m)?.[0]).toContain("padding: 30px var(--task-detail-gutter) 44px;");
  expect(css).toContain("--task-detail-gutter: 27px;");
  expect(topbar).toContain("background: var(--control-surface);");
  expect(css.match(/^\.interface-frame\s*\{[^}]+\}/m)?.[0]).toContain("grid-template-rows: auto minmax(0, 1fr)");
  expect(css.match(/^\.topbar\.native-titlebar-mac\s*\{[^}]+\}/m)?.[0]).toContain("min-height: calc(40px / var(--ui-scale, 1))");
});

it('lets the material list grow and uses subdued frameless mask choices and an icon-only retry', () => {
  const css = readFileSync(new URL('./styles.css', import.meta.url), 'utf8');
  const rule = (name: string) => css.match(new RegExp(`^\\.${name}\\s*\\{[^}]+\\}`, 'm'))?.[0];
  for (const selector of ['material-list', 'material-members']) {
    expect(rule(selector)).toBeDefined();
    expect(rule(selector)).not.toMatch(/overflow\s*:\s*auto|max-height/);
  }
  expect(rule('material-mask-label')).toContain('font-size: 11px');
  const trigger = rule('material-mask-trigger');
  expect(trigger).toContain('color: var(--muted)');
  expect(trigger).toContain('background: transparent');
  expect(trigger).toContain('border: 0');
  expect(rule('material-mask-option')).toContain('color: var(--muted)');
  expect(css).toContain('.material-mask-trigger:hover:not(:disabled)');
  expect(css).toContain('.material-inspector-mask-row > .media-retry { justify-self: end; }');
  expect(rule('media-retry')).toContain('border: 0');
});

it('keeps history status labels on one line and makes shimmer contrast theme-specific', () => {
  const css = readFileSync(new URL('./styles.css', import.meta.url), 'utf8');
  expect(css).toContain('.control-pane > .pane-header > h1 { flex: 1 1 auto; min-width: 0; overflow-wrap: anywhere; }');
  expect(css).toContain('.control-pane > .pane-header > .run-state { flex: 0 0 auto; min-width: max-content; white-space: nowrap; }');
  expect(css).toContain('--progress-message-highlight: #000;');
  expect(css).toContain(':root[data-theme="dark"] .current-message-shimmer { --progress-message-highlight: #fff; }');
  expect(css).toContain('animation: progress-message-shimmer 2.6s linear infinite');
  expect(css).toContain('prefers-reduced-motion: reduce');
});

it('hides just the requested separators without collapsing section spacing or generic error borders', () => {
  const css = readFileSync(new URL('./styles.css', import.meta.url), 'utf8');
  expect(css).toContain('.form-section { padding: 20px 0; border-top: 1px solid var(--line); }');
  expect(css).toContain('.control-pane > .pane-header + .form-section { border-top-color: transparent; }');
  expect(css.match(/^\.project-detail-stats\s*\{[^}]+\}/m)?.[0]).toContain('border-bottom: 1px solid transparent');
  expect(css).toContain('.project-detail-stats + .project-configuration-detail { margin-top: 20px; }');
  expect(css.match(/^\.project-detail-stats > div\s*\{[^}]+\}/m)?.[0]).toContain('border-right: 1px solid var(--line)');
  expect(css.match(/^\.inline-error\s*\{[^}]+\}/m)?.[0]).toContain('border-top: 1px solid var(--border-danger');
  expect(css).toMatch(/\.task-failure-detail > \.detail-error, \.unfinished-task-detail > \.detail-error:first-child,\s*\.project-detail-page > \.detail-error:first-child \{[^}]*border-top-color: transparent; border-bottom-color: transparent;/);
});

it("rounds only standalone preview action buttons and gives update text an intrinsic-width column", () => {
  const css = readFileSync(new URL("./styles.css", import.meta.url), "utf8");
  expect(css).toContain('.preview-header-actions > button, .preview-export-menu > button:not(.export-menu-dismiss) { border-radius: 5px; }');
  expect(css.match(/\.preview-header-actions\s*\{[^}]+\}/)?.[0]).toContain("gap: 6px");
  expect(css.match(/\.update-settings-row\s*\{[^}]+\}/)?.[0]).toContain("minmax(0, 1fr) max-content");
  expect(css.match(/\.update-check-button\s*\{[^}]+\}/)?.[0]).toContain("white-space: nowrap");
});

it("keeps subdued new-task details distinct from readonly captions without changing media-row controls", () => {
  const css = readFileSync(new URL("./styles.css", import.meta.url), "utf8");
  const readonlyRule = css.match(/\.source-input-card\.readonly \.media-source-type-line > strong,[^}]+\}/)?.[0];
  expect(readonlyRule).toContain(".source-input-card.readonly .media-source-copy > p");
  expect(readonlyRule).toContain(".source-input-card.readonly .media-source-type-icon");
  expect(readonlyRule).toContain("color: var(--text-readonly)");
  expect(css.match(/\.media-source-type-icon\s*\{[^}]+\}/)?.[0]).toContain("color: var(--media-label)");
  expect(css.match(/\.material-row-main > svg\s*\{[^}]+\}/)?.[0]).toContain("color: var(--blue)");
  expect(css.match(/\.source-status-hint\s*\{[^}]+\}/)?.[0]).toContain("align-items: center");
  expect(css.match(/\.path-picker\.media-path\s*\{[^}]+\}/)?.[0]).toContain("grid-template-columns: minmax(0, 1fr)");
});
