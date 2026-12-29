import { invoke } from '@tauri-apps/api/core';

export const agentClients = ['codex', 'claude', 'workbuddy', 'dsh'] as const;
export type AgentClient = typeof agentClients[number];
export const agentNames: Record<AgentClient, string> = {
  codex: 'Codex', claude: 'Claude Code', workbuddy: 'WorkBuddy', dsh: 'DeepSeek Harness',
};
const states = ['available', 'configured', 'repair', 'conflict', 'missing', 'unsupported'] as const;
export type AgentState = typeof states[number];
export type AgentAction = 'connect' | 'repair' | 'remove' | 'manual' | 'enable' | 'disable' | 'verify';
export type AgentMode = 'manual' | 'connected' | 'waiting' | 'offline' | 'unknown';
export interface AgentSummary {
  client: AgentClient;
  state: AgentState;
  reason?: string | null;
  manual?: boolean;
  disabled?: boolean;
}
export interface AgentIntegrations {
  clients: AgentSummary[];
  onboarded: boolean;
}

export function needsAgentSetup(data: AgentIntegrations) {
  return !data.onboarded && !data.clients.some(item => item.state === 'configured');
}

// A malformed reply cannot confirm setup or authorize bypassing the first-run guide.
function checked(data: AgentIntegrations): AgentIntegrations {
  if (typeof data?.onboarded !== 'boolean' || !Array.isArray(data.clients)
    || data.clients.some(item => !item || !agentClients.includes(item.client) || !states.includes(item.state)
      || (item.manual !== undefined && typeof item.manual !== 'boolean')
      || (item.disabled !== undefined && typeof item.disabled !== 'boolean'))
    || new Set(data.clients.map(item => item.client)).size !== data.clients.length) {
    throw new Error('Invalid agent integrations');
  }
  return data;
}

export async function getAgentIntegrations() {
  return checked(await invoke<AgentIntegrations>('agent_integrations'));
}

export async function manageAgentIntegration(client: AgentClient, action: AgentAction) {
  return checked(await invoke<AgentIntegrations>('manage_agent_integration', { client, action }));
}

export function dismissAgentOnboarding() {
  return invoke<void>('dismiss_agent_onboarding');
}

export async function getAgentGuide(client: AgentClient | 'other') {
  const path = await invoke<string>('agent_connection_guide', { client: client === 'other' ? null : client });
  if (typeof path !== 'string' || !path || /[\u0000-\u001f]/.test(path)) throw new Error('Invalid local guide');
  return path;
}
