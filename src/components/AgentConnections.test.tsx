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
    expect(field.value).toContain(`Follow the instructions in “${guide}”.`);
    expect(field.value.split(guide)).toHaveLength(2);
    for (const end of [field.value.length, 5]) {
      field.setSelectionRange(0, end);
      expect(field.dispatchEvent(new Event('copy', { bubbles: true, cancelable: true }))).toBe(true);
    }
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
