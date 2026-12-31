import { useEffect, useId, useLayoutEffect, useRef, useState } from 'react';
import { Check, ChevronRight, CircleAlert, CircleCheck, Ellipsis, Info, LoaderCircle, MessageSquareText, RefreshCw, Unplug, Wrench } from 'lucide-react';
import { useI18n } from '../i18n';
import {
  agentClients, agentNames, dismissAgentOnboarding, getAgentIntegrations, manageAgentIntegration,
  needsAgentSetup, type AgentAction, type AgentClient, type AgentIntegrations, type AgentMode, type AgentState,
} from '../lib/agentConnections';
import { AgentBrand, AgentConnectionDialog, type DialogRequest } from './AgentConnectionDialog';
import { McpSettingsPanel } from './McpSettingsPanel';
import './AgentConnections.css';

const states: Record<AgentState, [string, string]> = {
  available: ['已检测到客户端', 'App detected'],
  configured: ['已接入', 'Set up'],
  repair: ['需要修复', 'Needs repair'],
  conflict: ['已有同名设置', 'Name conflict'],
  missing: ['未检测到客户端', 'App not detected'],
  unsupported: ['请先更新客户端', 'Update the app first'],
};

// Neither host messages nor diagnostic reasons are safe to show in the regular settings view.
function issue(code: unknown, zh: boolean) {
  switch (code) {
    case 'CLIENT_NOT_FOUND': return zh ? '未找到客户端。安装并打开一次后重试。' : 'Install the app and open it once, then try again.';
    case 'CLIENT_UNSUPPORTED': return zh ? '当前版本不支持接入。请更新客户端后重试。' : 'Update the app to a supported version and try again.';
    case 'INTEGRATION_CONFLICT': return zh ? '现有设置有冲突。请先在该客户端中检查同名设置，保留需要的改动后重试。'
      : 'Review the conflicting settings in the app. Keep any changes you need and try again.';
    case 'INTEGRATION_REPAIR': return zh ? '接入需要修复。请重新打开本页并选择「修复接入」。'
      : 'Reopen this page and choose “Repair setup”.';
    case 'CLI_UNAVAILABLE': return zh ? '暂时无法接入。请重启 OOOSplat 后重试。' : 'Restart OOOSplat and try again.';
    case 'CONTROL_CHANGED': return zh ? '请先在顶栏切回「人工接管」，再重试。' : 'Switch to Manual control in the top bar and try again.';
    default: return zh ? '无法确认接入状态。请检查是否允许 OOOSplat 更改设置，然后重试。'
      : 'Setup could not be verified. Allow OOOSplat to change settings and try again.';
  }
}


function usePopover() {
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const id = useId();
  const close = () => {
    setOpen(false);
    trigger.current?.focus({ preventScroll: true });
  };
  useEffect(() => {
    if (!open) return;
    const outside = (event: Event) => {
      if (!root.current?.contains(event.target as Node)) setOpen(false);
    };
    const hide = () => {
      if (root.current?.contains(document.activeElement)) close();
      else setOpen(false);
    };
    document.addEventListener('pointerdown', outside);
    document.addEventListener('focusin', outside);
    document.addEventListener('scroll', hide, true);
    window.addEventListener('resize', hide);
    return () => {
      document.removeEventListener('pointerdown', outside);
      document.removeEventListener('focusin', outside);
      document.removeEventListener('scroll', hide, true);
      window.removeEventListener('resize', hide);
    };
  }, [open]);
  return { open, setOpen, close, root, trigger, id };
}

export function AgentConnectionStatus({ mode }: { mode: AgentMode }) {
  const zh = useI18n().locale === 'zh-CN';
  const { root, trigger, open, setOpen, id, close } = usePopover();
  const status = {
    manual: zh ? '无会话连接' : 'No session',
    waiting: zh ? '等待连接' : 'Waiting',
    connected: zh ? '1 个会话已连接' : '1 session connected',
    offline: zh ? '已断开' : 'Disconnected',
    unknown: zh ? '连接状态未知' : 'Status unavailable',
  }[mode];
  return <div className="agent-mode" ref={root} onKeyDown={e => {
    if (open && e.key === 'Escape') { e.preventDefault(); close(); }
  }}>
    <button className="agent-plain" ref={trigger} aria-expanded={open} aria-controls={open ? id : undefined}
      onClick={() => setOpen(!open)}>
      <span aria-live="polite">{mode !== 'unknown' && <>
        {mode === 'manual' ? (zh ? '人工接管' : 'Manual control') : (zh ? 'Agent 接管' : 'Agent control')} · </>}{status}</span>
      <Info size={14} />
    </button>
    {open && <div id={id} className="agent-pop agent-hint" role="note">
      <strong>{zh ? '接入与接管' : 'Setup and control'}</strong>
      <p>{zh ? '「已接入」表示本机设置已完成。开关控制这个客户端能否发起新连接。'
        : 'Setup configures the app on this computer. The switch allows new connections from this integration.'}</p>
      <p>{zh ? '只有在顶栏选择「Agent 接管」后，Agent 才能操作 OOOSplat。一次只能连接一个会话。'
        : 'Select Agent control in the top bar to grant control. Only one session can connect at a time.'}</p>
    </div>}
  </div>;
}

type MoreAction = 'verify' | 'remove' | 'repair' | 'guide';
function AgentMenu({ client, manual, disabled, locked, onAction }: {
  client: AgentClient; manual: boolean; disabled: boolean; locked: boolean;
  onAction: (action: MoreAction) => void;
}) {
  const zh = useI18n().locale === 'zh-CN';
  const { root, trigger, open, setOpen, id, close } = usePopover();
  const label = zh ? agentNames[client] + ' 的更多操作' : 'More actions for ' + agentNames[client];
  useLayoutEffect(() => {
    const pop = root.current?.querySelector<HTMLElement>('[role=menu]');
    if (!open || !pop || !trigger.current) return;
    const box = trigger.current.getBoundingClientRect();
    const pane = root.current?.closest('.settings-content')?.getBoundingClientRect();
    pop.classList.toggle('above', box.bottom + pop.getBoundingClientRect().height + 10 > (pane?.bottom ?? innerHeight));
    pop.querySelector('button')?.focus({ preventScroll: true });
  }, [open]);
  const choose = (action: MoreAction) => { close(); onAction(action); };
  return <div className="agent-menu" ref={root} onKeyDown={e => {
    if (open && e.key === 'Escape') { e.preventDefault(); close(); }
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
    e.preventDefault();
    if (!open) { setOpen(true); return; }
    const items = [...e.currentTarget.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:enabled')];
    const current = items.indexOf(document.activeElement as HTMLButtonElement);
    items[(current + items.length + (e.key === 'ArrowDown' ? 1 : -1)) % items.length]?.focus({ preventScroll: true });
  }}>
    <button className="agent-plain agent-more" data-agent-action="more" ref={trigger}
      aria-label={label} aria-haspopup="menu" aria-expanded={open} aria-controls={open ? id : undefined}
      disabled={disabled} onClick={() => setOpen(!open)}><Ellipsis size={18} /></button>
    {open && <div className="agent-pop agent-options" id={id} role="menu" aria-label={label}>
      <button role="menuitem" data-agent-action="verify" onClick={() => choose('verify')}>
        <CircleCheck size={15} />{zh ? '验证接入' : 'Verify setup'}</button>
      {manual ? <button role="menuitem" data-agent-action="guide" onClick={() => choose('guide')}>
        <MessageSquareText size={15} />{zh ? '查看提示词' : 'View prompt'}</button>
        : <button role="menuitem" data-agent-action="repair" disabled={locked} onClick={() => choose('repair')}>
          <Wrench size={15} />{zh ? '修复接入' : 'Repair setup'}</button>}
      <hr />
      <button role="menuitem" data-agent-action="remove" disabled={locked} onClick={() => choose('remove')}>
        <Unplug size={15} />{zh ? '移除接入' : 'Remove setup'}</button>
      {locked && <p>{zh ? '请先切回「人工接管」。' : 'Switch to Manual first.'}</p>}
    </div>}
  </div>;
}

const intros: Record<AgentMode, [string, string]> = {
  manual: ['接入后，在顶栏选择「Agent 接管」，再到客户端新建会话。',
    'After setup, select Agent in the top bar and start a new conversation in the client.'],
  connected: ['当前有一个会话正在使用 OOOSplat，暂时无法确认来自哪个客户端。',
    'A session is using OOOSplat. Its client is unknown.'],
  waiting: ['已在顶栏选择「Agent 接管」。请到已启用的客户端新建会话。',
    'Agent control is on. Start a new conversation in an enabled client.'],
  offline: ['会话已断开。请到已启用的客户端重新连接。', 'Session disconnected. Reconnect in an enabled client.'],
  unknown: ['暂时无法确认接管状态。', 'Control status is temporarily unavailable.'],
};

const messages: Record<AgentAction, [string, string]> = {
  connect: ['正在接入…', 'Connecting…'], repair: ['正在修复…', 'Repairing…'],
  manual: ['正在验证…', 'Verifying…'], verify: ['正在验证…', 'Verifying…'],
  enable: ['正在启用…', 'Enabling…'], disable: ['正在停用…', 'Disabling…'],
  remove: ['正在移除…', 'Removing…'],
};

interface Props {
  initial?: AgentIntegrations | null;
  removalLocked?: boolean;
  mode?: AgentMode;
  search?: { query: string };
  onDismissOnboarding?: () => void;
}

export function AgentConnections({ initial, removalLocked = false, mode = 'manual', search, onDismissOnboarding }: Props) {
  const { locale, t } = useI18n();
  const zh = locale === 'zh-CN';
  const lang = zh ? 0 : 1;
  const [data, setData] = useState(initial);
  const [busy, setBusy] = useState<{ client: AgentClient; action: AgentAction } | 'scan' | 'dismiss' | null>(null);
  const [feedback, setFeedback] = useState<{ text: string; error?: boolean }>();
  const [failed, setFailed] = useState<Partial<Record<AgentClient, boolean>>>({});
  const [dialog, setDialog] = useState<DialogRequest>();
  const [advanced, setAdvanced] = useState(false);
  const pending = useRef(false);
  const root = useRef<HTMLDivElement>(null);
  const actionFocus = useRef<{ row: HTMLElement; toggle: boolean } | null>(null);
  const footer = useRef<HTMLDivElement>(null);
  const id = useId();

  useEffect(() => {
    if (data !== undefined) return;
    let disposed = false;
    void getAgentIntegrations().then(result => { if (!disposed) setData(result); })
      .catch(() => { if (!disposed) setData(null); });
    return () => { disposed = true; };
  }, [data]);

  useEffect(() => {
    if (!feedback) return;
    const timer = setTimeout(() => setFeedback(undefined), feedback.error ? 5500 : 3200);
    return () => clearTimeout(timer);
  }, [feedback]);

  useEffect(() => {
    if (!search) return;
    if (search.query === 'mcp') {
      setAdvanced(true);
      footer.current?.scrollIntoView?.({ block: 'start' });
    } else {
      const match = agentClients.find(c => c === search.query || agentNames[c].toLowerCase().includes(search.query));
      root.current?.querySelector<HTMLButtonElement>(`[data-agent-client="${match}"] button:enabled`)?.focus();
    }
  }, [search]);

  useLayoutEffect(() => {
    if (advanced) footer.current?.scrollIntoView?.({ block: 'start' });
  }, [advanced]);

  useLayoutEffect(() => {
    // Disabling a focused button sends focus to the body in WebView2. The row
    // survives both the pending state and a change of available actions.
    if (busy && typeof busy === 'object' && busy.action !== 'manual') {
      const row = root.current?.querySelector<HTMLElement>(`[data-agent-client="${busy.client}"]`);
      if (row && (document.activeElement === document.body || row.contains(document.activeElement))) {
        row.focus({ preventScroll: true });
        actionFocus.current = { row, toggle: busy.action === 'disable' || busy.action === 'enable' };
      }
    } else if (!busy && actionFocus.current) {
      const { row, toggle } = actionFocus.current;
      actionFocus.current = null;
      if (document.activeElement !== row) return;
      const preferred = row.querySelector<HTMLButtonElement>(`[data-agent-action="${toggle ? 'toggle' : 'more'}"]:enabled`);
      const fallback = row.querySelector<HTMLButtonElement>('.agent-quick:enabled') ?? row.querySelector<HTMLButtonElement>('button:enabled');
      (preferred ?? fallback)?.focus({ preventScroll: true });
    }
  }, [busy]);

  const scan = async () => {
    if (pending.current) return;
    pending.current = true;
    setBusy('scan');
    setFeedback(undefined);
    try {
      const next = await getAgentIntegrations();
      setData(next);
      setFailed({});
      const missing = next.clients.find(item => item.state === 'missing');
      setFeedback({ text: missing ? (zh ? `仍未检测到 ${agentNames[missing.client]}，可选择「手动接入」。`
        : `${agentNames[missing.client]} not detected. Try manual setup.`) : (zh ? '检测完成。' : 'Scan complete.') });
    } catch { setData(null); }
    finally { pending.current = false; setBusy(null); }
  };

  const manage = async (client: AgentClient, action: AgentAction): Promise<string | null> => {
    if (pending.current) return issue(null, zh);
    const previous = data?.clients.find(item => item.client === client);
    const name = agentNames[client];
    pending.current = true;
    setBusy({ client, action });
    setFeedback(undefined);
    try {
      if ((removalLocked || mode !== 'manual') && !['enable', 'disable', 'verify'].includes(action)) {
        throw { code: 'CONTROL_CHANGED' };
      }
      const next = await manageAgentIntegration(client, action);
      setData(next);
      const item = next.clients.find(row => row.client === client);
      if (!item || (action === 'remove' ? item.state === 'configured' || item.manual : item.state !== 'configured')
        || (action === 'manual' && !item.manual)
        || (action === 'disable' && !item.disabled) || (action === 'enable' && item.disabled)) {
        throw new Error('Unexpected setup status');
      }
      setFailed(last => ({ ...last, [client]: false }));
      const off = item.disabled ? (zh ? '当前仍处于停用状态。' : ' Still disabled.') : '';
      if (action !== 'manual') {
        const success = {
          connect: zh ? `${name} 已接入，仍由你控制 OOOSplat。` : `${name} is set up. You still control OOOSplat.`,
          verify: (zh ? `${name} 本机设置完整。` : `${name} local setup verified.`) + off,
          repair: (zh ? `${name} 已修复。` : `${name} setup repaired.`) + off,
          remove: previous?.manual ? (zh ? '已移除接入记录，客户端里的手动设置已保留。' : 'Record removed. Manual settings kept.')
            : zh ? `已移除 ${name} 的接入。项目和任务均已保留。` : `${name} setup removed. Projects and tasks kept.`,
          enable: zh ? `${name} 已启用，可在新会话中使用。` : `${name} enabled for new conversations.`,
          disable: mode === 'connected' ? (zh ? `${name} 已停用，当前会话不受影响。` : `${name} disabled. Current session unaffected.`)
            : (zh ? `${name} 已停用，接入设置已保留。` : `${name} disabled. Settings kept.`),
        };
        setFeedback({ text: success[action] });
      }
      return null;
    } catch (error) {
      const code = (error as { code?: unknown } | null)?.code;
      const message = issue(code, zh);
      if (action !== 'manual') setFeedback({ text: message, error: true });
      if (action === 'connect' && code !== 'CONTROL_CHANGED') setFailed(last => ({ ...last, [client]: true }));
      return message;
    } finally {
      pending.current = false;
      setBusy(null);
    }
  };

  const dismiss = async () => {
    if (pending.current || !onDismissOnboarding) return;
    pending.current = true;
    setBusy('dismiss');
    try {
      await dismissAgentOnboarding();
      if (root.current) onDismissOnboarding();
    } catch {
      setFeedback({ text: zh ? '无法保存选择。请重试，或关闭设置以保留人工接管。' : 'Could not save your choice. Try again or close settings to stay in Manual.', error: true });
    } finally { pending.current = false; setBusy(null); }
  };

  const show = (request: DialogRequest) => { setFeedback(undefined); setDialog(request); };
  const incomplete = data !== undefined && (!data || data.clients.length < agentClients.length);
  return <div className="agent-connections" ref={root}>
    <div className="settings-section-heading">
      <div className="agent-intro-line">
        <h3>{zh ? '选择要接入的 Agent' : 'Choose an agent'}</h3>
        <button className="agent-plain" data-agent-action="scan" disabled={!!busy || data === undefined} onClick={scan}>
          <RefreshCw size={13} className={busy === 'scan' ? 'agent-spin' : ''} />
          {busy === 'scan' ? (zh ? '检测中…' : 'Scanning…') : (zh ? '重新检测' : 'Check again')}
        </button>
      </div>
      <p className="agent-intro">{intros[mode][lang]}</p>
    </div>
    {incomplete && <div className="agent-read-error" role="alert">
      {zh ? '无法读取接入状态，请重试。' : 'Could not read setup status. Try again.'}
      <button className="agent-btn" data-agent-action="retry" disabled={!!busy} onClick={scan}>{t('common.retry')}</button>
    </div>}
    <ul className="agent-list" aria-busy={data === undefined}>
      {agentClients.map(client => {
        const item = data?.clients.find(value => value.client === client);
        const state = item?.state;
        const name = agentNames[client];
        const working = busy && typeof busy === 'object' && busy.client === client ? busy.action : null;
        const on = !item?.disabled;
        const ready = state === 'configured';
        const retry = state === 'available' && failed[client];
        const repair = state === 'repair' && !item?.manual;
        const primary = repair ? (zh ? '修复接入' : 'Repair setup') : retry ? (zh ? '重试接入' : 'Try again') : (zh ? '一键接入' : 'Set up');
        const status = working ? messages[working][lang]
          : !state ? data === undefined ? (zh ? '正在检查…' : 'Checking…') : (zh ? '未知' : 'Unknown')
          : ready && !on ? mode === 'connected' ? (zh ? '已停用新连接' : 'New connections off') : (zh ? '已停用' : 'Disabled')
          : ready && item?.manual ? (zh ? '已手动接入' : 'Manually set up')
          : retry ? (zh ? '接入失败' : 'Setup failed') : states[state][lang];
        const color = ready && on ? 'good' : retry ? 'error'
          : state && ['unsupported', 'conflict', 'repair'].includes(state) ? 'warn' : '';
        return <li key={client} className="agent-row" tabIndex={-1} data-agent-client={client} data-agent-state={state} aria-busy={!!working}>
          <AgentBrand client={client} />
          <div className="agent-who" id={id + client}>
            <strong>{name}</strong>
            <div className={'agent-state ' + (working ? '' : color)} aria-live="polite" title={status}>
              {working ? <LoaderCircle size={13} className="agent-spin" /> : color === 'good' ? <Check size={13} /> : color && <CircleAlert size={13} />}
              <span>{status}</span>
            </div>
          </div>
          <div className={ready ? 'agent-actions configured' : 'agent-actions'}>
            {ready ? <button role="switch" data-agent-action="toggle" className={'settings-switch' + (on ? ' enabled' : '')}
              aria-label={zh ? '启用 ' + name : 'Enable ' + name} aria-checked={on} disabled={!!busy || mode === 'unknown'}
              title={(on ? zh ? '停用 ' : 'Disable ' : zh ? '启用 ' : 'Enable ') + name}
              onClick={() => on && mode === 'connected' ? show({ client, kind: 'stop' }) : void manage(client, on ? 'disable' : 'enable')}>
              <span />
            </button> : <>
              <button className="agent-plain" data-agent-action="manual" disabled={!!busy}
                aria-label={(zh ? '手动接入 ' : 'Manual setup for ') + name}
                onClick={() => show({ client, kind: 'manual' })}>{zh ? '手动接入' : 'Manual setup'}</button>
              {!item?.manual && <button className="agent-btn primary agent-quick" disabled={!!busy || !(state === 'available' || repair)}
                data-agent-action={repair ? 'repair' : 'connect'} aria-label={primary + ' ' + name} aria-describedby={id + client}
                onClick={() => void manage(client, repair ? 'repair' : 'connect')}>
                {repair ? <Wrench size={14} /> : retry && <RefreshCw size={14} />}
                {primary}
              </button>}
            </>}
            {(ready || item?.manual) && <AgentMenu client={client} manual={!!item?.manual} disabled={!!busy}
              locked={removalLocked || mode !== 'manual'} onAction={action => {
                if (action === 'remove') show({ client, kind: 'remove', manual: item?.manual });
                else if (action === 'guide') show({ client, kind: 'manual' });
                else void manage(client, action);
              }} />}
          </div>
        </li>;
      })}
      <li className="agent-row" data-agent-client="other">
        <AgentBrand client="other" />
        <div className="agent-who">
          <strong>{zh ? '其他 Agent' : 'Other agents'}</strong>
          <div className="agent-state"><span>{zh ? '需支持本机操作' : 'Requires local access'}</span></div>
        </div>
        <button className="agent-plain" data-agent-action="manual" disabled={!!busy}
          aria-label={zh ? '手动接入其他 Agent' : 'Manual setup for other agents'}
          onClick={() => show({ client: 'other', kind: 'manual' })}>
          {zh ? '手动接入' : 'Manual setup'}<ChevronRight size={14} />
        </button>
      </li>
    </ul>
    <div className="agent-footer" ref={footer}>
      <button className="agent-plain" data-agent-action="advanced" aria-expanded={advanced}
        aria-controls={id + '-advanced'} onClick={() => setAdvanced(!advanced)}>
        <ChevronRight size={15} />{zh ? 'MCP 设置' : 'MCP settings'}
      </button>
      {onDismissOnboarding && data !== undefined && (!data || needsAgentSetup(data)) &&
        <button className="agent-plain" disabled={!!busy} data-agent-action="dismiss" onClick={dismiss}>
          {zh ? '我已通过其他方式接入' : 'I already set up another way to connect'}
        </button>}
    </div>
    <div id={id + '-advanced'} className="agent-advanced" hidden={!advanced}><McpSettingsPanel expanded={advanced} /></div>
    <div role="status" aria-atomic="true" className={feedback && !feedback.error ? 'agent-feedback' : undefined}>
      {feedback && !feedback.error && <><CircleCheck size={15} aria-hidden="true" />{feedback.text}</>}
    </div>
    {feedback?.error && <div className="agent-feedback" role="alert">
      <CircleAlert size={15} aria-hidden="true" />{feedback.text}
    </div>}
    {dialog && <AgentConnectionDialog request={dialog} busy={!!busy} onClose={() => setDialog(undefined)}
      onCheck={client => manage(client, 'manual')} onConfirm={(client, action) => {
        setDialog(undefined);
        void manage(client, action);
      }} />}
  </div>;
}
