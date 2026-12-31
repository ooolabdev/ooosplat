import { useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent } from 'react';
import { Bot, Check, Copy, LoaderCircle, X } from 'lucide-react';
import codex from '../../assets/agents/codex.svg';
import claude from '../../assets/agents/claude-code';
import workbuddy from '../../assets/agents/workbuddy.svg';
import dsh from '../../assets/agents/deepseek-harness.svg';
import { useI18n } from '../i18n';
import { agentNames, getAgentGuide, type AgentClient } from '../lib/agentConnections';

const logos = { codex, claude, workbuddy, dsh };
type Target = AgentClient | 'other';
export type DialogRequest =
  | { kind: 'manual'; client: Target }
  | { kind: 'remove' | 'stop'; client: AgentClient; manual?: boolean };

export function AgentBrand({ client }: { client: Target }) {
  return <span className={`agent-icon brand-${client}`} aria-hidden="true">
    {client === 'other' ? <Bot size={20} /> : <img src={logos[client]} alt="" />}
  </span>;
}

function prompt(client: Target, zh: boolean, guide: string) {
  const intro = zh ? {
    codex: '请让 Codex 的新会话能使用本机的 OOOSplat。',
    claude: '请为 Claude Code 的新会话接入本机的 OOOSplat。',
    workbuddy: '请为 WorkBuddy 的新会话接入本机的 OOOSplat。',
    dsh: '请把本机的 OOOSplat 接入 DeepSeek Harness。只修改它自己的设置，不要改动与 Codex 共享的内容。',
    other: '请把这台电脑上的 OOOSplat 接入当前客户端。如果你无法在本机操作，请先告诉我。',
  }[client] : client === 'other'
    ? 'Connect this client to OOOSplat on this computer. If you cannot work locally, tell me first.'
    : `Set up OOOSplat on this computer for new ${agentNames[client]} conversations.` +
      (client === 'dsh' ? ' Change only its own settings. Leave shared Codex settings alone.' : '');
  return zh
    ? `${intro}\n\n请按「${guide}」中的说明操作，保留已有设置。找不到文件、遇到冲突或需要授权时，请先问我。\n\n完成后，请只告诉我 OOOSplat 的版本和当前接管模式，不要接管或启动任务。`
    : `${intro}\n\nFollow the instructions in “${guide}”. Keep existing settings. Ask me first if the file is missing, a conflict arises or permission is required.\n\nReport only the OOOSplat version and current control mode. Do not take control or start tasks.`;
}

async function copyText(field: HTMLTextAreaElement) {
  try {
    await navigator.clipboard.writeText(field.value);
    return true;
  } catch {
    if (!field.isConnected) return false;
    field.focus();
    field.select();
    try { return document.execCommand('copy'); } catch { return false; }
  }
}

const collapsedHeight = 236;

function scrollPrompt(event: KeyboardEvent<HTMLTextAreaElement>, expanded: boolean) {
  const { key, currentTarget: field } = event;
  if (event.altKey || event.shiftKey || event.nativeEvent.isComposing) return;
  const jump = (event.ctrlKey || event.metaKey) && (key === 'Home' || key === 'End');
  if (!jump && key !== 'PageDown' && key !== 'PageUp') return;

  // Read-only textareas in WebView2 may move the caret without scrolling.
  // Once expanded, the dialog is the only remaining scroll container.
  const scroller = !expanded && field.scrollHeight > field.clientHeight
    ? field : field.closest('dialog') ?? field;
  const max = scroller.scrollHeight - scroller.clientHeight;
  if (!jump && max <= 0) return;
  event.preventDefault();
  if (jump) {
    const position = key === 'End' ? field.value.length : 0;
    field.setSelectionRange(position, position);
    scroller.scrollTop = key === 'End' ? max : 0;
  } else {
    const page = Math.max(1, scroller.clientHeight - 24);
    scroller.scrollTop = Math.min(max, Math.max(0, scroller.scrollTop + (key === 'PageDown' ? page : -page)));
  }
}

function Prompt({ client, onCheck, onClose, busy }: {
  client: Target; onCheck: (client: AgentClient) => Promise<string | null>; onClose: () => void; busy: boolean;
}) {
  const zh = useI18n().locale === 'zh-CN';
  const [guide, setGuide] = useState<string | null>();
  const [retry, setRetry] = useState(0);
  const [copy, setCopy] = useState<'idle' | 'ok' | 'select'>('idle');
  const [checked, setChecked] = useState<string | null>();
  const [overflow, setOverflow] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const fieldId = useId();
  const field = useRef<HTMLTextAreaElement>(null);
  const other = client === 'other';
  useEffect(() => {
    let active = true;
    void getAgentGuide(client).then(path => { if (active) setGuide(path); })
      .catch(() => { if (active) setGuide(null); });
    return () => { active = false; };
  }, [client, retry]);
  useEffect(() => {
    if (copy !== 'ok') return;
    const timer = setTimeout(() => setCopy('idle'), 3200);
    return () => clearTimeout(timer);
  }, [copy]);
  useLayoutEffect(() => {
    const el = field.current;
    if (!el) return;
    let width: number | undefined;
    const measure = () => {
      if (el.offsetWidth === width) return;
      width = el.offsetWidth;
      const top = el.scrollTop;
      const dialog = el.closest('dialog');
      const dialogTop = dialog?.scrollTop ?? 0;
      const atEnd = dialog && dialogTop > 0 && dialog.scrollHeight - dialog.clientHeight - dialogTop <= 1;
      el.style.overflowY = 'hidden';
      el.style.height = '0px';
      const full = el.scrollHeight;
      el.style.height = (expanded ? full + 1 : Math.min(collapsedHeight, full + 1)) + 'px';
      // Growing the dialog can add an outer scrollbar and wrap another line.
      const clipped = el.scrollHeight > el.clientHeight;
      if (expanded && clipped) el.style.height = (el.scrollHeight + 1) + 'px';
      el.style.overflowY = 'auto';
      el.scrollTop = top;
      // Measuring at zero height can temporarily clamp the outer scrollTop.
      // Keep a reader who just pressed End at the bottom after re-wrapping.
      if (dialog) dialog.scrollTop = atEnd ? dialog.scrollHeight - dialog.clientHeight : dialogTop;
      setOverflow(full > collapsedHeight || clipped);
      if (full <= collapsedHeight && !clipped) setExpanded(false);
    };
    measure();
    // A scrollbar can change the text width as the modal opens. Resize after
    // the observer delivery, not inside it: WebView2 otherwise reports a loop.
    let frame: number | undefined;
    const observer = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(() => {
      if (width === el.offsetWidth || frame !== undefined) return;
      frame = requestAnimationFrame(() => {
        frame = undefined;
        measure();
      });
    });
    observer?.observe(el);
    return () => {
      observer?.disconnect();
      if (frame !== undefined) cancelAnimationFrame(frame);
    };
  }, [guide, client, zh, expanded]);
  useLayoutEffect(() => {
    if (copy === 'select') { field.current?.focus(); field.current?.select(); }
  }, [copy]);
  const done = other || checked === null;
  return <>
    <p>{other ? (zh ? '在支持本机操作的客户端中新建会话，粘贴并发送下面的提示词。'
      : 'Open a new conversation in a client that can work locally and send this prompt.')
      : zh ? `在 ${agentNames[client]} 的新会话中发送这段提示词。`
        : `Send this prompt in a new ${agentNames[client]} conversation.`}</p>
    {guide === null ? <div className="agent-prompt" role="alert">
      <p>{zh ? '无法生成接入提示词。请检查接入目录和写入权限后重试。' : 'Could not prepare the prompt. Check the setup folder and write permissions, then try again.'}</p>
      <button className="agent-btn" onClick={() => { setGuide(undefined); setRetry(n => n + 1); }}>{zh ? '重试' : 'Retry'}</button>
    </div> : <div className="agent-prompt">
      <textarea id={fieldId} ref={field} readOnly spellCheck={false} aria-label={zh ? '接入提示词' : 'Setup prompt'} onKeyDown={event => scrollPrompt(event, expanded)}
        value={guide ? prompt(client, zh, guide) : zh ? '正在生成接入提示词…' : 'Preparing the setup prompt…'} />
      <div className="agent-copy">
        {guide && overflow && <button type="button" className="agent-plain" data-agent-action="expand"
          aria-controls={fieldId} aria-expanded={expanded} onClick={() => {
            if (!expanded) field.current?.focus({ preventScroll: true });
            setExpanded(!expanded);
          }}>
          {expanded ? (zh ? '收起全文' : 'Collapse prompt') : (zh ? '展开全文' : 'Show full prompt')}
        </button>}
        <span role="status">{copy === 'ok' ? (zh ? '请粘贴到新会话中。' : 'Paste into a new conversation.')
          : copy === 'select' ? (zh ? '已选中文本，请手动复制。' : 'Text selected. Copy it manually.') : null}</span>
        <button disabled={!guide} className={copy === 'ok' ? 'agent-btn copied' : 'agent-btn primary'} data-agent-action="copy"
          onClick={async () => { if (field.current && guide) setCopy(await copyText(field.current) ? 'ok' : 'select'); }}>
          {copy === 'ok' ? <><Check size={15} />{zh ? '已复制' : 'Copied'}</>
            : <><Copy size={14} />{copy === 'select' ? (zh ? '重新复制' : 'Copy again') : (zh ? '复制提示词' : 'Copy prompt')}</>}
        </button>
      </div>
    </div>}
    <div className="agent-check">
      <div aria-live="polite">
        <h4 className={checked === null ? 'good' : checked ? 'warn' : ''}>
          {other ? (zh ? '如何验证' : 'How to verify') : checked === null ? (zh ? '已验证本机设置' : 'Local setup verified')
            : checked ? (zh ? '暂时无法确认' : 'Could not verify') : (zh ? '检查本机设置' : 'Check local setup')}
        </h4>
        <p>{checked || (done ? (zh ? '请在另一个新会话中核对 OOOSplat 的版本和接管模式。'
          : 'Check the OOOSplat version and control mode in another new conversation.')
          : (zh ? '收到回复后再验证，无需切换接管模式。' : 'Verify after the reply. No change of control is needed.'))}</p>
      </div>
      <button className={done ? 'agent-btn primary' : 'agent-btn'} disabled={!done && !guide} aria-disabled={busy || undefined}
        data-agent-action={done ? 'done' : 'check'} onClick={async () => {
          if (busy) return;
          if (done) onClose();
          else setChecked(await onCheck(client));
        }}>
        {done ? (zh ? '完成' : 'Done') : busy ? <><LoaderCircle size={14} className="agent-spin" />{zh ? '验证中' : 'Verifying'}</>
          : checked ? (zh ? '重新验证' : 'Retry') : (zh ? '验证接入' : 'Verify setup')}
      </button>
    </div>
  </>;
}

export function AgentConnectionDialog({ request, busy, onClose, onCheck, onConfirm }: {
  request: DialogRequest; busy: boolean; onClose: () => void;
  onCheck: (client: AgentClient) => Promise<string | null>;
  onConfirm: (client: AgentClient, action: 'remove' | 'disable') => void;
}) {
  const zh = useI18n().locale === 'zh-CN';
  const dialog = useRef<HTMLDialogElement>(null);
  const title = useId();
  const { client, kind } = request;
  const name = client === 'other' ? (zh ? '其他 Agent' : 'other agents') : agentNames[client];
  const stop = kind === 'stop';
  useLayoutEffect(() => {
    const node = dialog.current!;
    const previous = document.activeElement;
    const row = previous?.closest('[data-agent-client]');
    if (node.showModal) node.showModal();
    else node.open = true;
    node.querySelector<HTMLButtonElement>('.agent-dialog-foot button')?.focus();
    return () => {
      node.close?.();
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus({ preventScroll: true });
      else row?.querySelector<HTMLButtonElement>('[data-agent-action="more"]:enabled')?.focus({ preventScroll: true });
    };
  }, []);
  return <dialog ref={dialog} className={`agent-dialog ${kind}`} aria-labelledby={title}
    onCancel={e => { e.preventDefault(); if (!busy) onClose(); }}
    onKeyDown={e => {
      e.stopPropagation();
      if (e.key === 'Escape') { e.preventDefault(); if (!busy) onClose(); }
    }}>
    <header>
      <AgentBrand client={client} />
      <h3 id={title}>{kind === 'manual' ? zh ? (client === 'other' ? '手动接入其他 Agent' : '手动接入 ' + name)
        : 'Set up ' + name + ' manually' : stop ? (zh ? `停用 ${name}？` : `Disable ${name}?`)
          : (zh ? `移除 ${name} 的接入？` : `Remove ${name} setup?`)}</h3>
      <button className="agent-plain" disabled={busy} data-agent-action="cancel" aria-label={zh ? '关闭对话框' : 'Close dialog'} onClick={onClose}><X size={16} /></button>
    </header>
    {request.kind === 'manual' ? <Prompt client={client} busy={busy} onClose={onClose} onCheck={onCheck} /> : <>
      {stop ? <>
        <p>{zh ? '一个会话正在使用 OOOSplat，来源客户端未知。' : 'One session is using OOOSplat. Its client is unknown.'}</p>
        <p>{zh ? `停用后，只会阻止 ${name} 发起新连接。已有会话和任务会继续运行。`
          : `Only new connections from ${name} will be blocked. Existing sessions and tasks will continue.`}</p>
      </> : <>
        <p>{request.manual ? (zh ? '只移除 OOOSplat 中的接入记录。你在客户端手动添加的设置会保留。'
          : 'Only the OOOSplat record will be removed. Your manual settings will be kept.')
          : (zh ? `只移除 OOOSplat 为 ${name} 添加的接入设置。项目、任务、已有结果和其他客户端的设置都会保留。`
            : `Only settings installed by OOOSplat for ${name} will be removed. Projects, tasks, results and other clients are unaffected.`)}</p>
        <p className="agent-note">{zh ? '如果只是暂时不用，可以关闭列表里的开关。' : 'To pause instead, use the switch in the list.'}</p>
      </>}
      <div className="agent-dialog-foot">
        <button className="agent-btn" onClick={onClose}>{zh ? '取消' : 'Cancel'}</button>
        <button className={stop ? 'agent-btn primary' : 'agent-btn danger'} data-agent-action={stop ? 'confirmStop' : 'confirmRemove'}
          onClick={() => onConfirm(request.client, stop ? 'disable' : 'remove')}>
          {stop ? (zh ? '停用新连接' : 'Disable new connections') : (zh ? '移除接入' : 'Remove setup')}
        </button>
      </div>
    </>}
  </dialog>;
}
