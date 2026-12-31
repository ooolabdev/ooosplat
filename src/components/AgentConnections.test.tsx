// @vitest-environment jsdom

import { act, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { LanguageProvider } from '../i18n';
import { agentClients, agentNames, type AgentClient, type AgentIntegrations, type AgentState } from '../lib/agentConnections';
import { AgentConnections } from './AgentConnections';

const host = vi.hoisted(() => ({ invoke: vi.fn(), readMcp: vi.fn(), saveMcp: vi.fn(), copy: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('../lib/backend', () => ({
  getMcpSettings: host.readMcp, setMcpSettings: host.saveMcp, selectMcpInputRoot: vi.fn(),
}));

const diagnostic = 'Skill CLI C:\\Users\\PRIVATE\\config.json /private/logs';
const integrations = (states: Partial<Record<AgentClient, AgentState>> = {}): AgentIntegrations => ({
  onboarded: false,
  clients: [...agentClients].reverse().map(client => ({ client, state: states[client] ?? 'available', reason: diagnostic })),
});
let root: Root;
let container: HTMLDivElement;
const row = (client: AgentClient) => container.querySelector<HTMLElement>('[data-agent-client="' + client + '"]')!;
const action = (name: string, client?: AgentClient) =>
  (client ? row(client) : container).querySelector<HTMLButtonElement>('[data-agent-action="' + name + '"]')!;
const click = (name: string, client?: AgentClient) => act(async () => action(name, client).click());
const render = (props: ComponentProps<typeof AgentConnections> = {}) =>
  act(async () => root.render(<LanguageProvider><AgentConnections {...props} /></LanguageProvider>));
function pendingCommand() {
  let finish!: (result: AgentIntegrations) => void;
  let fail!: (error: unknown) => void;
  host.invoke.mockImplementationOnce(() => new Promise<AgentIntegrations>((resolve, reject) => {
    finish = resolve;
    fail = reject;
  }));
  return {
    succeed: (result: AgentIntegrations) => act(async () => finish(result)),
    reject: () => act(async () => fail({ code: 'INTEGRATION_REPAIR', message: diagnostic })),
  };
}
const expectPlainLanguage = () => {
  expect(container.textContent?.replace(/MCP (?:设置|settings)/g, '')).not.toMatch(/Skill|\bCLI\b|MCP|端口|目录|路径|PRIVATE|\/private|127\.0\.0\.1|config\.json/i);
};

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.resetAllMocks();
  window.localStorage.setItem('ooo-splat-language', 'zh-CN');
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  window.localStorage.clear();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe('Agent setup', () => {
  it('keeps the four clients in product order and reads the original service settings only on expansion', async () => {
    host.invoke.mockResolvedValueOnce(integrations({ codex: 'configured' }));
    host.readMcp.mockResolvedValue({
      settings: { enabled: true, port: 40123, inputRoots: ['E:\\Media'] },
      listening: true, address: 'http://127.0.0.1:40123/mcp', defaultInputRoot: 'E:\\Projects\\Inputs', error: null,
    });
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: host.copy } });
    await render();
    expect(host.invoke.mock.calls).toEqual([['agent_integrations']]);
    expect([...container.querySelectorAll('.agent-row strong')].map(item => item.textContent))
      .toEqual(['Codex', 'Claude Code', 'WorkBuddy', 'DeepSeek Harness', '其他 Agent']);
    expect(container.querySelector('.agent-intro')?.textContent).toBe('接入后，在顶栏选择「Agent 接管」，再到客户端新建会话。');
    expect(container.querySelectorAll('.agent-row img')).toHaveLength(4);
    for (const client of agentClients) expect(row(client).querySelectorAll('button')).toHaveLength(2);
    expect(row('codex').textContent).toContain('已接入');
    expect(action('more', 'codex').getAttribute('aria-expanded')).toBe('false');
    expect(action('advanced').getAttribute('aria-expanded')).toBe('false');
    expect(action('advanced').textContent).toBe('MCP 设置');
    expect(container.querySelector('[data-agent-action="dismiss"]')).toBeNull();
    expect(action('toggle', 'codex').getAttribute('aria-checked')).toBe('true');
    expectPlainLanguage();
    expect(host.readMcp).not.toHaveBeenCalled();
    await click('advanced');
    expect(host.readMcp).toHaveBeenCalledOnce();
    expect(container.querySelector<HTMLInputElement>('#mcp-port')?.value).toBe('40123');
    expect(container.querySelector('.mcp-settings [role="switch"]')?.getAttribute('aria-checked')).toBe('true');
    expect(container.querySelector('.mcp-root-list')?.textContent).toContain('E:\\Media');
    await act(async () => container.querySelector<HTMLButtonElement>('.mcp-copy-actions button')!.click());
    expect(JSON.parse(host.copy.mock.calls[0][0])).toEqual({ mcpServers: { ooosplat: { url: 'http://127.0.0.1:40123/mcp' } } });
    await act(async () => {
      const port = container.querySelector<HTMLInputElement>('#mcp-port')!;
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(port, '40234');
      port.dispatchEvent(new Event('input', { bubbles: true }));
      container.querySelector<HTMLButtonElement>('.mcp-root-list button')!.click();
    });
    await click('advanced');
    expectPlainLanguage();
    await click('advanced');
    expect(container.querySelector<HTMLInputElement>('#mcp-port')?.value).toBe('40234');
    expect(container.querySelector('.mcp-root-list')).toBeNull();
    expect(host.readMcp).toHaveBeenCalledOnce();
    expect(host.saveMcp).not.toHaveBeenCalled();
    expect(host.invoke).toHaveBeenCalledOnce();
  });

  it('does not write fallback service settings when reading the saved configuration fails', async () => {
    host.readMcp.mockRejectedValueOnce(new Error(diagnostic)).mockResolvedValueOnce({
      settings: { enabled: false, port: 46789, inputRoots: [] }, listening: false, address: null,
    });
    await render({ initial: integrations() });
    await click('advanced');
    const toggle = () => container.querySelector<HTMLButtonElement>('[role="switch"]')!;
    expect(toggle().disabled).toBe(true);
    expect(container.querySelector<HTMLInputElement>('#mcp-port')?.disabled).toBe(true);
    await act(async () => toggle().click());
    expect(host.saveMcp).not.toHaveBeenCalled();
    await act(async () => container.querySelector<HTMLButtonElement>('.mcp-settings [role="alert"] button')!.click());
    expect(toggle().disabled).toBe(false);
    expect(container.querySelector<HTMLInputElement>('#mcp-port')?.value).toBe('46789');
    expect(host.saveMcp).not.toHaveBeenCalled();
  });

  it.each(agentClients)('sets up only %s once, waits for confirmation, and never changes control', async client => {
    let finish!: (value: AgentIntegrations) => void;
    host.invoke.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
    const other = client === 'codex' ? 'dsh' : 'codex';
    await render({ initial: integrations({ [other]: 'configured' }) });
    expect(action('connect', client).textContent).toBe('一键接入');
    await act(async () => { action('connect', client).click(); action('connect', client).click(); });
    expect(row(client).getAttribute('aria-busy')).toBe('true');
    expect(row(client).textContent).not.toContain('已接入');
    expect(action('more', other).disabled).toBe(true);
    await act(async () => finish(integrations({ [client]: 'configured', [other]: 'configured' })));
    expect(host.invoke.mock.calls).toEqual([['manage_agent_integration', { client, action: 'connect' }]]);
    expect(row(client).dataset.agentState).toBe('configured');
    expect(container.querySelector('[role="status"]')?.textContent).toBe(agentNames[client] + ' 已接入，仍由你控制 OOOSplat。');
    expect(row(client).querySelectorAll('button')).toHaveLength(2);
    expect(action('more', client)).toBeTruthy();
    expect(row(other).dataset.agentState).toBe('configured');
    expect(container.textContent).not.toContain('Agent 已连接');
    expectPlainLanguage();
    expect(host.readMcp).not.toHaveBeenCalled();
    expect(host.saveMcp).not.toHaveBeenCalled();
  });

  it('keeps repair and removal in the keyboard-accessible menu and preserves other clients', async () => {
    const both = integrations({ claude: 'configured', workbuddy: 'configured' });
    host.invoke.mockResolvedValueOnce(both).mockResolvedValueOnce(integrations({ workbuddy: 'configured' }));
    await render({ initial: both });
    await click('more', 'claude');
    expect(document.activeElement).toBe(action('verify', 'claude'));
    const key = (value: string) => act(async () => {
      document.activeElement?.dispatchEvent(new KeyboardEvent('keydown', { key: value, bubbles: true, cancelable: true }));
    });
    await key('ArrowDown');
    expect(document.activeElement).toBe(action('repair', 'claude'));
    await key('ArrowDown');
    expect(document.activeElement).toBe(action('remove', 'claude'));
    await key('Escape');
    expect(document.activeElement).toBe(action('more', 'claude'));
    expect(container.querySelector('[role="menu"]')).toBeNull();
    await click('more', 'claude');
    await click('repair', 'claude');
    expect(container.querySelector('.agent-feedback')?.textContent).toContain('已修复');
    await click('more', 'claude');
    await click('remove', 'claude');
    expect(host.invoke).toHaveBeenCalledTimes(1);
    await click('confirmRemove');
    expect(host.invoke.mock.calls).toEqual([
      ['manage_agent_integration', { client: 'claude', action: 'repair' }],
      ['manage_agent_integration', { client: 'claude', action: 'remove' }],
    ]);
    expect(row('claude').dataset.agentState).toBe('available');
    expect(row('workbuddy').dataset.agentState).toBe('configured');
    expect(container.querySelector('.agent-feedback')?.textContent).toContain('已保留');
    expectPlainLanguage();
  });

  it('requires taking back control before removal', async () => {
    await render({ initial: integrations({ dsh: 'configured' }), removalLocked: true });
    await click('more', 'dsh');
    expect(action('remove', 'dsh').disabled).toBe(true);
    expect(row('dsh').textContent).toContain('人工接管');
    await click('remove', 'dsh');
    expect(host.invoke).not.toHaveBeenCalled();
  });

  it.each(['verify', 'repair'])('restores the original More button after %s succeeds or fails', async name => {
    const data = integrations({ dsh: 'configured', claude: 'configured' });
    await render({ initial: data });
    const more = action('more', 'dsh');
    const announcement = container.querySelector('.agent-connections > [role="status"]');
    expect(announcement?.getAttribute('aria-atomic')).toBe('true');
    for (const success of [true, false]) {
      const command = pendingCommand();
      more.focus();
      await click('more', 'dsh');
      action(name, 'dsh').focus();
      await click(name, 'dsh');
      expect(more.disabled).toBe(true);
      expect(document.activeElement).toBe(row('dsh'));
      if (success) await command.succeed(data);
      else await command.reject();
      expect(more.disabled).toBe(false);
      expect(document.activeElement).toBe(more);
      expect(container.querySelector('.agent-feedback')?.getAttribute('role')).toBe(success ? 'status' : 'alert');
      if (success) expect(container.querySelector('.agent-feedback')).toBe(announcement);
      expectPlainLanguage();
    }
  });

  it.each(['repair', 'missing'] as const)('uses the same row’s enabled action when verification changes state to %s', async state => {
    const command = pendingCommand();
    await render({ initial: integrations({ workbuddy: 'configured' }) });
    await click('more', 'workbuddy');
    await click('verify', 'workbuddy');
    await command.succeed(integrations({ workbuddy: state }));
    expect(container.querySelector('.agent-feedback[role="alert"]')).toBeTruthy();
    expect(action('more', 'workbuddy')).toBeNull();
    expect(document.activeElement).toBe(action(state === 'repair' ? 'repair' : 'manual', 'workbuddy'));
  });

  it('restores focus after confirming removal and after a direct repair replaces its button', async () => {
    await render({ initial: integrations({ workbuddy: 'configured' }) });
    const remove = pendingCommand();
    await click('more', 'workbuddy');
    await click('remove', 'workbuddy');
    await click('confirmRemove');
    await remove.succeed(integrations({ workbuddy: 'repair' }));
    expect(document.activeElement).toBe(action('repair', 'workbuddy'));
    const repair = pendingCommand();
    await click('repair', 'workbuddy');
    await repair.succeed(integrations({ workbuddy: 'configured' }));
    expect(document.activeElement).toBe(action('more', 'workbuddy'));
  });

  it.each(['manual', 'connected'] as const)('keeps keyboard focus on the switch after disabling in %s mode', async mode => {
    const data = integrations({ codex: 'configured' });
    const command = pendingCommand();
    await render({ initial: data, mode });
    const toggle = action('toggle', 'codex');
    toggle.focus();
    await click('toggle', 'codex');
    if (mode === 'connected') await click('confirmStop');
    const off = structuredClone(data);
    off.clients.find(item => item.client === 'codex')!.disabled = true;
    await command.succeed(off);
    expect(toggle.getAttribute('aria-checked')).toBe('false');
    expect(document.activeElement).toBe(toggle);
    const enable = pendingCommand();
    await click('toggle', 'codex');
    await enable.succeed(data);
    expect(toggle.getAttribute('aria-checked')).toBe('true');
    expect(document.activeElement).toBe(toggle);
  });

  it.each([true, false])('does not steal focus after the user leaves the row (success=%s)', async success => {
    const command = pendingCommand();
    const data = integrations({ dsh: 'configured' });
    await render({ initial: data });
    await click('more', 'dsh');
    await click('verify', 'dsh');
    const other = action('advanced');
    other.focus();
    if (success) await command.succeed(data);
    else {
      other.blur();
      await command.reject();
    }
    expect(document.activeElement).toBe(success ? other : document.body);
  });

  it('restores focus when resizing closes the menu but leaves a deliberate focus change alone', async () => {
    await render({ initial: integrations({ dsh: 'configured' }) });
    await click('more', 'dsh');
    await act(async () => { window.dispatchEvent(new Event('resize')); });
    expect(container.querySelector('[role="menu"]')).toBeNull();
    expect(document.activeElement).toBe(action('more', 'dsh'));
    await click('more', 'dsh');
    await act(async () => action('advanced').focus());
    expect(container.querySelector('[role="menu"]')).toBeNull();
    expect(document.activeElement).toBe(action('advanced'));
  });

  it('only checks availability until the user explicitly connects the newly detected app', async () => {
    await render({ initial: integrations({ codex: 'missing', claude: 'unsupported', dsh: 'conflict' }) });
    for (const client of ['codex', 'claude', 'dsh'] as const) {
      expect(action('connect', client).disabled).toBe(true);
      expect(action('manual', client).disabled).toBe(false);
    }
    host.invoke.mockResolvedValueOnce(integrations({ codex: 'available' }));
    await click('scan');
    expect(action('connect', 'codex').textContent).toBe('一键接入');
    expect(row('codex').querySelector('[role="alert"]')).toBeNull();
    expect(host.invoke.mock.calls).toEqual([['agent_integrations']]);
  });

  it('localizes status and guide text and does not assume a successful repair from a resolved command', async () => {
    window.localStorage.setItem('ooo-splat-language', 'en');
    const data = integrations({ codex: 'missing', claude: 'unsupported', workbuddy: 'conflict', dsh: 'repair' });
    host.invoke.mockResolvedValueOnce(data);
    await render({ initial: data });
    expect(row('codex').textContent).toContain('not detected');
    expect(row('claude').textContent).toContain('Update the app');
    expect(row('workbuddy').textContent).toContain('conflict');
    expect(action('repair', 'dsh').textContent).toBe('Repair setup');
    await click('repair', 'dsh');
    expect(container.querySelector('.agent-feedback[role="alert"]')?.textContent).toContain('could not be verified');
    expect(row('dsh').querySelector('[role="status"]')).toBeNull();
    expect(action('manual', 'claude').textContent).toBe('Manual setup');
    expectPlainLanguage();
  });

  it.each([
    ['CLIENT_NOT_FOUND', '安装'], ['CLIENT_UNSUPPORTED', '更新'], ['INTEGRATION_CONFLICT', '冲突'],
    ['INTEGRATION_REPAIR', '修复接入'], ['INTEGRATION_FAILED', '允许'], ['CLI_UNAVAILABLE', '重启 OOOSplat'],
    ['CONTROL_CHANGED', '人工接管'], [diagnostic, '无法确认'],
  ])('uses plain inline advice for %s and drops diagnostics', async (code, advice) => {
    host.invoke.mockRejectedValueOnce({ code, message: diagnostic });
    await render({ initial: integrations() });
    await click('connect', 'workbuddy');
    expect(container.querySelector('.agent-feedback[role="alert"]')?.textContent).toContain(advice);
    expect(row('workbuddy').textContent).not.toContain('已接入');
    expect(action('connect', 'workbuddy').disabled).toBe(false);
    expectPlainLanguage();
  });

  it('fails closed on invalid or duplicated states and allows an explicit retry', async () => {
    const data = integrations();
    host.invoke.mockResolvedValueOnce({ ...data, clients: [{ client: 'codex', state: diagnostic }] })
      .mockResolvedValueOnce({ ...data, clients: [data.clients[0], data.clients[0]] })
      .mockResolvedValueOnce(data);
    await render();
    expect(action('connect', 'codex').disabled).toBe(true);
    await click('retry');
    expect(action('connect', 'codex').disabled).toBe(true);
    await click('retry');
    expect(action('connect', 'codex').disabled).toBe(false);
    expect(host.invoke.mock.calls).toEqual([['agent_integrations'], ['agent_integrations'], ['agent_integrations']]);
    expectPlainLanguage();
  });

  it('only remembers an explicit skip, handles a failed save and never invokes control commands', async () => {
    const close = vi.fn();
    host.invoke.mockRejectedValueOnce({ message: diagnostic }).mockResolvedValueOnce(undefined);
    await render({ initial: integrations(), onDismissOnboarding: close });
    expect(host.invoke).not.toHaveBeenCalled();
    await click('dismiss');
    expect(close).not.toHaveBeenCalled();
    expect(container.querySelector('[role="alert"]')?.textContent).toContain('无法保存选择');
    expectPlainLanguage();
    await click('dismiss');
    expect(close).toHaveBeenCalledOnce();
    expect(host.invoke.mock.calls).toEqual([['dismiss_agent_onboarding'], ['dismiss_agent_onboarding']]);
  });
  it('requires verification after copying and forgets manual setup without removing client files', async () => {
    const manual = integrations({ dsh: 'configured' });
    manual.clients.find(c => c.client === 'dsh')!.manual = true;
    host.invoke.mockResolvedValueOnce('D:/本机 说明/SETUP.md')
      .mockRejectedValueOnce({ code: 'INTEGRATION_CONFLICT', message: diagnostic })
      .mockResolvedValueOnce(manual).mockResolvedValueOnce(integrations({ dsh: 'conflict' }));
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: host.copy } });
    await render({ initial: integrations({ dsh: 'missing' }) });
    await click('manual', 'dsh');
    const field = container.querySelector<HTMLTextAreaElement>('dialog textarea')!;
    expect(field.hasAttribute('readonly')).toBe(true);
    const full = field.value;
    expect(full).toContain('请按「D:/本机 说明/SETUP.md」中的说明操作');
    expect(action('path')).toBeNull();
    await click('copy');
    expect(host.copy).toHaveBeenCalledExactlyOnceWith(full);
    expect(field.value).toBe(full);
    expect(full).toContain('不要改动与 Codex 共享的内容');
    expect(full).toContain('不要接管或启动任务');
    expect(host.invoke.mock.calls).toEqual([['agent_connection_guide', { client: 'dsh' }]]);
    expect(row('dsh').dataset.agentState).toBe('missing');
    await click('check');
    expect(action('check').textContent).toBe('重新验证');
    expect(container.textContent).not.toContain('PRIVATE');
    await click('check');
    await click('done');
    expect(row('dsh').textContent).toContain('已手动接入');
    await click('more', 'dsh');
    expect(action('repair', 'dsh')).toBeNull();
    expect(action('guide', 'dsh')).not.toBeNull();
    await click('remove', 'dsh');
    expect(container.querySelector('dialog')?.textContent).toContain('手动添加的设置会保留');
    await click('confirmRemove');
    expect(row('dsh').dataset.agentState).toBe('conflict');
  });

  it('shows the guide inline in English and leaves full and partial selections to native copy', async () => {
    window.localStorage.setItem('ooo-splat-language', 'en');
    const guide = 'D:\\Agent Setup\\说明\\SETUP.md';
    host.invoke.mockResolvedValueOnce(guide);
    await render({ initial: integrations() });
    await click('manual', 'codex');
    const field = container.querySelector<HTMLTextAreaElement>('dialog textarea')!;
    expect(action('expand')).toBeNull();
    expect(field.value).toContain(`Follow the instructions in “${guide}”.`);
    expect(field.value.split(guide)).toHaveLength(2);
    for (const end of [field.value.length, 5]) {
      field.setSelectionRange(0, end);
      expect(field.dispatchEvent(new Event('copy', { bubbles: true, cancelable: true }))).toBe(true);
    }
  });

  it.each(['zh-CN', 'en'])('expands only overflowing %s prompts, preserves copy and scrolls the visible text', async locale => {
    window.localStorage.setItem('ooo-splat-language', locale);
    let resize!: () => void;
    let paint!: FrameRequestCallback;
    vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => { paint = callback; return 1; });
    vi.stubGlobal('ResizeObserver', class {
      constructor(callback: () => void) { resize = callback; }
      observe() {}
      disconnect() {}
    });
    let prepare!: (guide: string) => void;
    host.invoke.mockImplementationOnce(() => new Promise<string>(resolve => { prepare = resolve; }));
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: host.copy } });
    await render({ initial: integrations() });
    await click('manual', 'dsh');
    const dialog = container.querySelector('dialog')!;
    const field = dialog.querySelector('textarea')!;
    expect(action('expand')).toBeNull();
    let full = 236;
    let width = 360;
    Object.defineProperties(field, {
      // The expanded dialog acquires a scrollbar, costing one more line.
      scrollHeight: { get: () => Math.max(full + (field.clientHeight > 236 && full > 236 ? 22 : 0), field.clientHeight) },
      clientHeight: { get: () => parseInt(field.style.height, 10) },
      offsetWidth: { get: () => width },
    });
    Object.defineProperties(dialog, {
      scrollHeight: { get: () => 480 + field.clientHeight }, clientHeight: { value: 540 },
    });
    await act(async () => prepare('D:/Agent Setup/SETUP.md'));
    expect(action('expand')).toBeNull();
    const value = field.value;
    const key = (key: string, ctrlKey = false, shiftKey = false) => field.dispatchEvent(
      new KeyboardEvent('keydown', { key, ctrlKey, shiftKey, bubbles: true, cancelable: true }));
    await act(async () => { width = 300; full = 625; resize(); });
    expect(action('expand')).toBeNull();
    await act(async () => paint(16));
    const expand = action('expand');
    expect(expand.textContent).toBe(locale === 'en' ? 'Show full prompt' : '展开全文');
    expect(expand.getAttribute('aria-controls')).toBe(field.id);
    expect(expand.getAttribute('aria-expanded')).toBe('false');
    field.focus();
    expect(key('PageDown')).toBe(false);
    expect(field.scrollTop).toBeGreaterThan(0);
    expect(field.scrollTop).toBeLessThan(field.scrollHeight - field.clientHeight);
    key('PageUp');
    expect(field.scrollTop).toBe(0);
    key('End', true);
    expect(field.scrollTop + field.clientHeight).toBe(field.scrollHeight);
    expect(field.selectionEnd).toBe(value.length);
    expect(key('Home', true, true)).toBe(true);
    expect(key('c', true)).toBe(true);
    key('Home', true);
    expect(field.scrollTop).toBe(0);
    expect(field.selectionStart).toBe(0);
    expect(document.activeElement).toBe(field);
    expand.focus();
    await click('expand');
    expect(expand.getAttribute('aria-expanded')).toBe('true');
    expect(document.activeElement).toBe(field);
    expect(field.clientHeight).toBeGreaterThanOrEqual(full + 22);
    expect(field.value).toBe(value);
    key('End', true);
    expect(dialog.scrollTop + dialog.clientHeight).toBe(dialog.scrollHeight);
    // The dialog gains a scrollbar after expansion: the reader is already
    // at the end when a delayed layout notification wraps two more lines.
    await act(async () => { width -= 12; full += 44; resize(); });
    await act(async () => paint(24));
    expect(dialog.scrollTop + dialog.clientHeight).toBe(dialog.scrollHeight);
    key('Home', true);
    expect(dialog.scrollTop).toBe(0);
    await click('copy');
    expect(host.copy).toHaveBeenCalledExactlyOnceWith(value);
    expect(field.value).toBe(value);
    expect(expand.getAttribute('aria-expanded')).toBe('true');
    await click('expand');
    expect(field.clientHeight).toBe(236);
    expect(expand.getAttribute('aria-expanded')).toBe('false');
    await act(async () => { width = 380; full = 180; resize(); });
    await act(async () => paint(32));
    expect(action('expand')).toBeNull();
    expect(action('copy').disabled).toBe(false);
  });

  it('keeps manual verification inside the dialog and returns to More when setup replaces the original action', async () => {
    host.invoke.mockResolvedValueOnce('D:/Agent Setup/SETUP.md');
    const command = pendingCommand();
    await render({ initial: integrations() });
    action('manual', 'claude').focus();
    await click('manual', 'claude');
    action('check').focus();
    await click('check');
    expect(action('check').getAttribute('aria-disabled')).toBe('true');
    await click('check');
    expect(host.invoke).toHaveBeenCalledTimes(2);
    const manual = integrations({ claude: 'configured' });
    manual.clients.find(item => item.client === 'claude')!.manual = true;
    await command.succeed(manual);
    expect(document.activeElement).toBe(action('done'));
    await click('done');
    expect(document.activeElement).toBe(action('more', 'claude'));
  });

  it('selects the prompt on clipboard failure and finishing generic setup never grants control', async () => {
    host.invoke.mockResolvedValueOnce('D:/other/SETUP.md');
    host.copy.mockRejectedValue(new Error(diagnostic));
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: host.copy } });
    await render({ initial: integrations() });
    await act(async () => container.querySelector<HTMLButtonElement>('[data-agent-client="other"] button')!.click());
    const field = container.querySelector('textarea')!;
    const visible = field.value;
    expect(visible).toContain('D:/other/SETUP.md');
    await click('copy');
    expect(host.copy).toHaveBeenCalledExactlyOnceWith(visible);
    expect(field.value).toBe(visible);
    expect(field.selectionEnd - field.selectionStart).toBe(field.value.length);
    expect(container.querySelector('.agent-copy')?.textContent).toContain('请手动复制');
    await click('done');
    expect(host.invoke.mock.calls).toEqual([['agent_connection_guide', { client: null }]]);
  });

  it('confirms stopping only new connections while connected and keeps a disabled switch off after verification', async () => {
    const on = integrations({ codex: 'configured', dsh: 'configured' });
    const off = structuredClone(on);
    off.clients.find(c => c.client === 'codex')!.disabled = true;
    host.invoke.mockResolvedValueOnce(off).mockResolvedValueOnce(off).mockResolvedValueOnce(on);
    await render({ initial: on, removalLocked: true, mode: 'connected' });
    await click('toggle', 'codex');
    expect(container.querySelector('dialog')?.textContent).toContain('已有会话和任务会继续运行');
    await click('cancel');
    expect(host.invoke).not.toHaveBeenCalled();
    await click('toggle', 'codex');
    await click('confirmStop');
    expect(row('codex').textContent).toContain('已停用新连接');
    expect(action('toggle', 'dsh').getAttribute('aria-checked')).toBe('true');
    await click('more', 'codex');
    await click('verify', 'codex');
    expect(action('toggle', 'codex').getAttribute('aria-checked')).toBe('false');
    await click('toggle', 'codex');
    expect(action('toggle', 'codex').getAttribute('aria-checked')).toBe('true');
    expect(host.invoke.mock.calls).toEqual(['disable', 'verify', 'enable']
      .map(action => ['manage_agent_integration', { action, client: 'codex' }]));
  });
});
