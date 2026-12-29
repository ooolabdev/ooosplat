import type { Locator } from '@playwright/test';
import { randomUUID } from 'node:crypto';
import { constants, copyFile, lstat, mkdir, readFile, readdir, stat, unlink, writeFile } from 'node:fs/promises';
import path from 'node:path';
import type { AgentClient, AgentIntegrations, AgentState } from '../../../src/lib/agentConnections';
import type { DesktopSnapshot } from '../../../src/lib/desktopControl';
import { e2eExecutable, expect, test, type NativeApp } from '../fixtures/native';

// All client files live in the fixture's isolated profile. Use the real WebView,
// installer, desktop IPC and test CLI binaries. No third-party client is run.
test.use({ startClosed: true, scenario: {
  name: 'agent-integrations', inputs: [{ name: 'photos', kind: 'images', count: 1 }],
  allowedOperations: ['colmap:help', 'brush:help'],
} });

const clients = ['codex', 'claude', 'workbuddy', 'dsh'] as const;
const home = (app: NativeApp) => path.join(app.root, 'agent-home');
const skillDir = (app: NativeApp, client: AgentClient) =>
  path.join(home(app), client === 'codex' ? '.agents' : '.' + client, 'skills', 'ooosplat');
const skillFile = (app: NativeApp, client: AgentClient) => path.join(skillDir(app, client), 'SKILL.md');
const commandFile = (app: NativeApp, client: AgentClient) =>
  path.join(skillDir(app, client), 'references', 'command.json');

async function prepareHome(app: NativeApp, installed: readonly AgentClient[]) {
  // The opt-in directory must exist before native startup, including when
  // testing a machine with no clients. Other E2E scenarios omit it entirely.
  await mkdir(home(app));
  for (const client of installed) await mkdir(path.join(home(app), '.' + client));
}

const desktop = (app: NativeApp): Promise<DesktopSnapshot> =>
  app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('desktop_snapshot'));
const integrations = (app: NativeApp): Promise<AgentIntegrations> =>
  app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('agent_integrations'));

const pair = (app: NativeApp) => app.page.locator('.control-pair');
const agent = (app: NativeApp) => pair(app).getByRole('button', { name: 'Agent 接管', exact: true });
const manual = (app: NativeApp) => pair(app).getByRole('button', { name: '人工接管', exact: true });
const panel = (app: NativeApp) => app.page.locator('#settings-panel-mcp');
const row = (app: NativeApp, client: AgentClient | 'other') => panel(app).locator('[data-agent-client="' + client + '"]');
const action = (scope: Locator, name: string) => scope.locator('[data-agent-action="' + name + '"]');
const toggle = (app: NativeApp, client: AgentClient) =>
  row(app, client).getByRole('switch').and(action(row(app, client), 'toggle'));
const feedback = (app: NativeApp) => app.page.locator('.agent-feedback[role="alert"]');
const agentDialog = (app: NativeApp) => app.page.locator('dialog[open]');

async function start(app: NativeApp) {
  await app.start();
  await expect(agent(app)).toBeEnabled();
  await expect(manual(app)).toHaveAttribute('aria-pressed', 'true');
  return (await desktop(app)).revision;
}

async function expectManual(app: NativeApp, revision: number) {
  await expect(pair(app)).toHaveAttribute('aria-busy', 'false');
  await expect(manual(app)).toHaveAttribute('aria-pressed', 'true');
  await expect(agent(app)).toHaveAttribute('aria-pressed', 'false');
  await expect(app.page.locator('.topbar-actions [data-agent-connection]')).toHaveCount(0);
  expect(await desktop(app)).toMatchObject({
    agent: false, revision, connected: false, offline: false, active: null, activeRunId: null,
    settling: false, operations: [],
  });
  const mcp = await app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('get_mcp_settings'));
  expect(mcp).toMatchObject({ settings: { enabled: false, inputRoots: [] }, listening: false, address: null });
  const snapshot = await app.snapshot();
  expect(snapshot.tasks).toEqual([]);
  expect(snapshot.projects).toEqual([]);
  expect(snapshot.calls.filter(call => call.operation !== 'help')).toEqual([]);
}

async function openPanel(app: NativeApp, from: 'takeover' | 'settings') {
  const tab = app.page.getByRole('tab', { name: 'Agent 接入', exact: true });
  if (from === 'takeover') {
    await agent(app).click();
  } else {
    await app.page.getByRole('button', { name: '设置', exact: true }).click();
    await tab.click();
  }
  await expect(tab).toHaveAttribute('aria-selected', 'true');
  await expect(panel(app)).toBeVisible();
}

async function closePanel(app: NativeApp) {
  await app.page.getByRole('button', { name: '关闭设置', exact: true }).click();
  await expect(panel(app)).toHaveCount(0);
}

async function expectSetupActions(target: Locator, state: AgentState) {
  const primary = action(target, state === 'repair' ? 'repair' : 'connect');
  const guide = action(target, 'manual');
  await expect(primary).toBeVisible();
  await expect(primary).toBeEnabled({ enabled: state === 'available' || state === 'repair' });
  await expect(guide).toBeVisible();
  await expect(guide).toBeEnabled();
  const [left, right] = [(await primary.boundingBox())!, (await guide.boundingBox())!].sort((a, b) => a.x - b.x);
  expect(left.x + left.width).toBeLessThanOrEqual(right.x);
  expect(Math.abs(left.y + left.height / 2 - right.y - right.height / 2)).toBeLessThanOrEqual(1);
}

async function expectClients(app: NativeApp, states: Partial<Record<AgentClient, AgentState>>) {
  const data = await integrations(app);
  expect(data.clients).toHaveLength(clients.length);
  for (const client of clients) {
    const state = states[client] ?? 'missing';
    expect(data.clients).toContainEqual(expect.objectContaining({ client, state }));
    const target = row(app, client);
    await expect(target).toHaveAttribute('data-agent-state', state);
    if (state === 'configured') {
      await expect(toggle(app, client)).toBeVisible();
      await expect(action(target, 'more')).toBeVisible();
    } else {
      await expectSetupActions(target, state);
    }
  }
  const other = row(app, 'other');
  await expect(other.locator('[data-agent-action]')).toHaveCount(1);
  await expect(action(other, 'manual')).toBeVisible();
  await expect(action(other, 'manual')).toBeEnabled();
  return data;
}

async function installedFiles(app: NativeApp, client: AgentClient) {
  const skill = await readFile(skillFile(app, client), 'utf8');
  const command = await readFile(commandFile(app, client), 'utf8');
  expect(skill).toMatch(/^name: ooosplat\r?$/m);
  expect(skill).toContain('references/command.json');
  const { executable, client: boundClient } = JSON.parse(command);
  expect(boundClient).toBe(client);
  const sibling = path.join(path.dirname(app.process!.spawnfile), 'ooosplat-e2e.exe');
  expect(path.isAbsolute(executable)).toBe(true);
  expect(path.toNamespacedPath(executable).toLowerCase()).toBe(path.toNamespacedPath(sibling).toLowerCase());
  expect((await stat(sibling)).isFile()).toBe(true);
  return { skill, command };
}

async function install(app: NativeApp, client: AgentClient) {
  const target = row(app, client);
  await expect(target).toHaveAttribute('data-agent-state', 'available');
  await action(target, 'connect').click();
  await expect(target).toHaveAttribute('data-agent-state', 'configured');
  await expect(toggle(app, client)).toHaveAttribute('aria-checked', 'true');
  await expect(action(target, 'more')).toBeVisible();
  return installedFiles(app, client);
}

async function openMenu(app: NativeApp, client: AgentClient, isManual = false) {
  const target = row(app, client);
  await expect(action(target, 'more')).toBeVisible();
  // Measure relative positions so scrolling the button into view is harmless.
  const layout = () => target.evaluate(element => {
    const box = element.getBoundingClientRect();
    return { height: box.height, next: element.nextElementSibling!.getBoundingClientRect().top - box.top };
  });
  const before = await layout();
  await action(target, 'more').click();
  const menu = app.page.getByRole('menu');
  await expect(menu).toBeVisible();
  for (const name of ['verify', isManual ? 'guide' : 'repair', 'remove']) {
    await expect(action(menu, name)).toBeVisible();
  }
  await expect(action(menu, isManual ? 'repair' : 'guide')).toHaveCount(0);
  expect(await layout()).toEqual(before);
  return menu;
}

async function confirmRemoval(app: NativeApp, client: AgentClient, isManual = false) {
  const menu = await openMenu(app, client, isManual);
  await action(menu, 'remove').click();
  const confirm = action(agentDialog(app), 'confirmRemove');
  await expect(confirm).toBeVisible();
  expect((await integrations(app)).clients).toContainEqual(expect.objectContaining({ client, state: 'configured' }));
  await confirm.click();
  await expect(confirm).toBeHidden();
  await expect(action(row(app, client), 'manual')).toBeVisible();
}

async function remove(app: NativeApp, client: AgentClient) {
  await confirmRemoval(app, client);
  await expect(row(app, client)).toHaveAttribute('data-agent-state', 'available');
  await expect(stat(skillFile(app, client))).rejects.toMatchObject({ code: 'ENOENT' });
  await expect(stat(commandFile(app, client))).rejects.toMatchObject({ code: 'ENOENT' });
}

test('P0-10 first takeover opens read-only setup and both ways of cancelling leave manual control intact', async ({ app }) => {
  await prepareHome(app, clients);
  const revision = await start(app);
  const available = { codex: 'available', claude: 'available', workbuddy: 'available', dsh: 'available' } as const;
  for (const cancel of ['escape', 'close']) {
    await openPanel(app, 'takeover');
    expect((await expectClients(app, available)).onboarded).toBe(false);
    await expectManual(app, revision);
    if (cancel === 'escape') {
      await app.page.keyboard.press('Escape');
      await expect(panel(app)).toHaveCount(0);
    } else {
      await closePanel(app);
    }
    await expectManual(app, revision);
    expect((await integrations(app)).onboarded).toBe(false);
    expect((await readdir(home(app), { recursive: true })).sort()).toEqual(clients.map(client => '.' + client).sort());
  }
});

async function handOver(app: NativeApp, manualRevision: number) {
  await agent(app).click();
  await expect(agent(app)).toHaveAttribute('aria-pressed', 'true');
  await expect(manual(app)).toHaveAttribute('aria-pressed', 'false');
  await expect(panel(app)).toHaveCount(0);
  await expect(app.page.locator('[data-agent-connection="waiting"]')).toBeVisible();
  const revision = manualRevision + 1;
  expect(await desktop(app)).toMatchObject({ revision, agent: true, connected: false, offline: false });
  return revision;
}

async function expectCodexSetupDenied(app: NativeApp, code: string) {
  const denied = await app.page.evaluate(() => (window as any).__TAURI_INTERNALS__
    .invoke('manage_agent_integration', { client: 'codex', action: 'connect' })
    .catch((error: { code: string }) => error.code));
  expect(denied).toBe(code);
}

// Only read regular files beneath this fixture's private data directory. Check
// the path before touching the filesystem and reject links at every level.
async function privateFile(app: NativeApp, file: string) {
  expect(path.isAbsolute(file)).toBe(true);
  const root = path.join(app.root, 'app-data');
  const relative = path.relative(path.toNamespacedPath(root), path.toNamespacedPath(file));
  expect(path.isAbsolute(relative)).toBe(false);
  const parts = relative.split(path.sep);
  expect(parts).not.toContain('..');
  let current = app.root;
  for (const part of ['app-data', ...parts]) {
    current = path.join(current, part);
    expect((await lstat(current)).isSymbolicLink()).toBe(false);
  }
  const info = await lstat(current);
  expect(info.isFile()).toBe(true);
  expect(info.nlink).toBe(1);
  return current;
}

async function openGuide(app: NativeApp, client: AgentClient | 'other') {
  await action(row(app, client), 'manual').click();
  const dialog = agentDialog(app);
  const prompt = dialog.locator('textarea[readonly]');
  await expect(prompt).toBeVisible();
  await expect(prompt).toHaveValue(/SETUP\.md/);
  await expect(action(dialog, 'path')).toHaveCount(0);
  const file: string = await app.page.evaluate(client => (window as any).__TAURI_INTERNALS__
    .invoke('agent_connection_guide', { client }), client === 'other' ? null : client);
  expect(path.basename(file)).toBe('SETUP.md');
  const setup = await privateFile(app, file);
  expect(await prompt.inputValue()).toContain(file);
  const manifest = /```json\s+([\s\S]+?)```/.exec(await readFile(setup, 'utf8'));
  expect(manifest).not.toBeNull();
  const binding = JSON.parse(manifest![1]);
  if (client === 'other') {
    expect(binding).toMatchObject({ client: null, target: null });
  } else {
    expect(binding.client).toBe(client);
    expect(path.isAbsolute(binding.target)).toBe(true);
    expect(path.toNamespacedPath(binding.target).toLowerCase())
      .toBe(path.toNamespacedPath(skillDir(app, client)).toLowerCase());
  }
  // Leave the system clipboard untouched.
  await expect(action(dialog, 'copy')).toBeVisible();
  await expect(action(dialog, 'copy')).toBeEnabled();
  await expect(action(dialog, client === 'other' ? 'done' : 'check')).toBeEnabled();
  return { dialog, setup };
}

async function expectCheckFailed(dialog: Locator) {
  const check = action(dialog, 'check');
  const result = dialog.locator('.agent-check [aria-live] h4');
  const before = await result.innerText();
  await check.click();
  await expect(result).not.toHaveText(before);
  await expect(check).toBeEnabled();
  await expect(action(dialog, 'done')).toHaveCount(0);
}

test('P0-10 missing clients, guide and advanced MCP settings do not bypass explicit onboarding', async ({ app }) => {
  await prepareHome(app, []);
  const revision = await start(app);
  await openPanel(app, 'takeover');
  expect((await expectClients(app, {})).onboarded).toBe(false);
  await expectCodexSetupDenied(app, 'CLIENT_NOT_FOUND');

  const { dialog } = await openGuide(app, 'other');
  await action(dialog, 'done').click();
  await expect(dialog).toBeHidden();
  await expect(panel(app)).toBeVisible();
  expect((await integrations(app)).onboarded).toBe(false);

  const advanced = action(panel(app), 'advanced');
  const mcp = app.page.getByRole('switch', { name: /MCP/i });
  await expect(advanced).toHaveAccessibleName(/MCP/i);
  await expect(mcp).toHaveCount(0);
  await advanced.click();
  await expect(mcp).toBeVisible();
  await expect(mcp).toBeEnabled();
  await expect(mcp).toHaveAttribute('aria-checked', 'false');
  await advanced.click();
  await expect(mcp).toHaveCount(0);
  await expectManual(app, revision);
  expect((await integrations(app)).onboarded).toBe(false);
  expect(await readdir(home(app))).toEqual([]);

  await action(panel(app), 'dismiss').click();
  await expect(panel(app)).toHaveCount(0);
  await expectManual(app, revision);
  expect((await integrations(app)).onboarded).toBe(true);
  await app.stop();
  const restarted = await start(app);
  expect((await integrations(app)).onboarded).toBe(true);
  const granted = await handOver(app, restarted);
  await manual(app).click();
  await expectManual(app, granted + 1);
  expect(await readdir(home(app))).toEqual([]);
});

test('P0-10 a foreign skill with the same name survives a failed setup and a separate client install', async ({ app }) => {
  await prepareHome(app, ['codex']);
  const original = '---\nname: ooosplat\ndescription: User-owned instructions\n---\n用户自建内容\n';
  await mkdir(skillDir(app, 'codex'), { recursive: true });
  await writeFile(skillFile(app, 'codex'), original, { flag: 'wx' });
  const revision = await start(app);
  await openPanel(app, 'settings');
  await expect(panel(app).locator('[data-agent-action="dismiss"]')).toHaveCount(0);
  expect((await expectClients(app, { codex: 'conflict' })).onboarded).toBe(false);
  const codex = row(app, 'codex');
  await expectCodexSetupDenied(app, 'INTEGRATION_CONFLICT');
  await expect(codex.locator('[data-agent-action="remove"], [data-agent-action="repair"]')).toHaveCount(0);
  const { dialog } = await openGuide(app, 'codex');
  await expectCheckFailed(dialog);
  await action(dialog, 'cancel').click();
  expect((await integrations(app)).onboarded).toBe(false);
  await mkdir(path.join(home(app), '.claude'));
  await action(panel(app), 'scan').click();
  await install(app, 'claude');
  await expectClients(app, { codex: 'conflict', claude: 'configured' });
  expect(await readdir(skillDir(app, 'codex'))).toEqual(['SKILL.md']);
  expect(await readFile(skillFile(app, 'codex'), 'utf8')).toBe(original);
  await closePanel(app);
  await expectManual(app, revision);
});

test('P0-10 a verified manual setup persists and removal forgets only its record', async ({ app }) => {
  const client = 'claude';
  await prepareHome(app, [client]);
  const revision = await start(app);
  await openPanel(app, 'takeover');
  const { dialog, setup } = await openGuide(app, client);
  expect(await readdir(path.join(home(app), '.claude'))).toEqual([]);
  expect((await integrations(app)).onboarded).toBe(false);

  // Simulate the client's documented copy, never executing guide content or
  // taking a destination from it. An incomplete copy must not be accepted.
  const source = path.join(path.dirname(setup), 'ooosplat');
  const target = skillDir(app, client);
  await mkdir(path.join(target, 'references'), { recursive: true });
  const originals = new Map<string, Buffer>();
  const copy = async (name: string) => {
    const file = await privateFile(app, path.join(source, name));
    const destination = path.join(target, name);
    originals.set(destination, await readFile(file));
    await copyFile(file, destination, constants.COPYFILE_EXCL);
  };
  await copy('SKILL.md');
  await copy('references/command.json');
  await copy('references/workflows.md');
  await expectCheckFailed(dialog);
  expect((await integrations(app)).onboarded).toBe(false);
  await expect(stat(path.join(target, 'references/review.md'))).rejects.toMatchObject({ code: 'ENOENT' });
  await copy('references/review.md');
  await action(dialog, 'check').click();
  await expect(action(dialog, 'done')).toBeEnabled();
  await expect(row(app, client)).toHaveAttribute('data-agent-state', 'configured');
  const verified = { client, state: 'configured', manual: true };
  expect((await integrations(app)).clients).toContainEqual(expect.objectContaining(verified));
  await action(dialog, 'done').click();
  await expect(toggle(app, client)).toHaveAttribute('aria-checked', 'true');
  await installedFiles(app, client);
  await closePanel(app);
  await expectManual(app, revision);
  const granted = await handOver(app, revision);
  await connectAndDisconnect(app, granted, client);
  await manual(app).click();
  await expectManual(app, granted + 1);
  await app.stop();

  const restarted = await start(app);
  await openPanel(app, 'settings');
  const data = await expectClients(app, { claude: 'configured' });
  expect(data.clients).toContainEqual(expect.objectContaining(verified));
  await action(await openMenu(app, client, true), 'guide').click();
  await expect(agentDialog(app).locator('textarea[readonly]')).toHaveValue(/SETUP\.md/);
  await action(agentDialog(app), 'cancel').click();
  await confirmRemoval(app, client, true);
  const removed = await integrations(app);
  const record = removed.clients.find(item => item.client === client);
  expect(record).toMatchObject({ manual: false });
  expect(record?.state).not.toBe('configured');
  expect(removed.onboarded).toBe(false);
  for (const [file, bytes] of originals) expect(await readFile(file)).toEqual(bytes);
  await closePanel(app);
  await expectManual(app, restarted);
});

type Reply = Awaited<ReturnType<NativeApp['runCli']>>;
const cli = (app: NativeApp, args: string[], legacy = false) =>
  app.runCli(['--json', 'control', ...args], legacy ? 'splatstudio-e2e' : 'ooosplat-e2e');
const connect = (app: NativeApp, revision: number, { client, legacy }: { client?: AgentClient; legacy?: boolean } = {}) =>
  cli(app, ['connect', '--control-revision', String(revision), ...(client ? ['--client', client] : [])], legacy);

function success(reply: Reply) {
  expect(reply.code, reply.stderr).toBe(0);
  return JSON.parse(reply.stdout);
}

function rejected(reply: Reply, code: string) {
  expect(reply.code).toBe(1);
  expect(reply.stdout.trim()).toBe('');
  expect(JSON.parse(reply.stderr).code).toBe(code);
}

async function expectEnabled(app: NativeApp, client: AgentClient, enabled: boolean) {
  await expect(toggle(app, client)).toHaveAttribute('aria-checked', String(enabled));
  expect((await integrations(app)).clients).toContainEqual(expect.objectContaining({
    client, state: 'configured', disabled: !enabled,
  }));
}

async function connectAndDisconnect(app: NativeApp, revision: number, client?: AgentClient) {
  const lease = success(await connect(app, revision, { client }));
  expect(lease).toMatchObject({ revision, session: expect.stringMatching(/\S/) });
  const auth = ['--agent-session', lease.session, '--control-revision', String(revision)];
  expect(success(await cli(app, ['disconnect', ...auth]))).toMatchObject({ connected: false, revision });
}

test('P0-10 each disabled integration rejects new connections across restart until switched back on', async ({ app }) => {
  await prepareHome(app, clients);
  const revision = await start(app);
  await openPanel(app, 'settings');
  for (const client of clients) {
    await install(app, client);
    await toggle(app, client).click();
    await expectEnabled(app, client, false);
  }
  await closePanel(app);
  await expectManual(app, revision);
  await app.stop();

  const restarted = await start(app);
  await openPanel(app, 'settings');
  for (const client of clients) {
    await expectEnabled(app, client, false);
    await installedFiles(app, client);
  }
  await action(await openMenu(app, 'codex'), 'verify').click();
  await expect(panel(app).locator('.agent-feedback[role="status"]')).toBeVisible();
  await expectEnabled(app, 'codex', false);
  await closePanel(app);
  const granted = await handOver(app, restarted);
  for (const client of clients) {
    rejected(await connect(app, granted, { client }), 'INTEGRATION_DISABLED');
  }
  expect(await desktop(app)).toMatchObject({ revision: granted, agent: true, connected: false, offline: false });
  await connectAndDisconnect(app, granted);
  await manual(app).click();
  await expectManual(app, granted + 1);

  await openPanel(app, 'settings');
  for (const client of clients) {
    await toggle(app, client).click();
    await expectEnabled(app, client, true);
  }
  await closePanel(app);
  const enabled = await handOver(app, granted + 1);
  for (const client of clients) await connectAndDisconnect(app, enabled, client);
  await manual(app).click();
  await expectManual(app, enabled + 1);
});

test.describe('P0-10 disabling a client during an Agent task', () => {
  test.use({ scenario: {
    name: 'agent-disable-running', inputs: [{ name: 'photos', kind: 'images', count: 30 }],
    faults: [{ operation: 'brush:train', occurrence: 1, outcome: 'success', gate: 'training' }],
  } });

  test('confirmation blocks only future connections and preserves the running task and lease', async ({ app }) => {
    await prepareHome(app, ['codex', 'claude']);
    const revision = await start(app);
    await openPanel(app, 'settings');
    await install(app, 'codex');
    await install(app, 'claude');
    await closePanel(app);
    const granted = await handOver(app, revision);
    const { session } = success(await connect(app, granted, { client: 'codex' }));
    const auth = ['--agent-session', session, '--control-revision', String(granted)];
    await expect(app.page.locator('[data-agent-connection="connected"]')).toBeVisible();
    const input = (await app.snapshot()).inputs[0];
    const { taskId, runId } = success(await app.runCli([
      '--json', '--request-id', randomUUID(), '--no-wait', ...auth, 'generate', input, '--quality', 'fast',
      '--geometry-assistance', 'false', '--gpu', 'e2e-gpu-0', '--projects-root', path.join(app.root, 'projects'),
    ], 'ooosplat-e2e'));
    app.taskId = taskId;
    await expect.poll(async () => (await app.snapshot()).pending, { timeout: 60_000 }).toContain('training');
    const active = { agent: true, revision: granted, connected: true, active: taskId, activeRunId: runId, settling: false };
    expect(await desktop(app)).toMatchObject(active);

    await openPanel(app, 'settings');
    await toggle(app, 'codex').click();
    const confirm = action(agentDialog(app), 'confirmStop');
    await expect(confirm).toBeVisible();
    await action(agentDialog(app), 'cancel').click();
    await expect(confirm).toBeHidden();
    await expectEnabled(app, 'codex', true);
    await toggle(app, 'codex').click();
    await confirm.click();
    await expect(confirm).toBeHidden();
    await expectEnabled(app, 'codex', false);
    await expectEnabled(app, 'claude', true);
    await closePanel(app);
    expect(await desktop(app)).toMatchObject(active);
    expect(success(await cli(app, ['heartbeat', ...auth]))).toMatchObject({ connected: true, revision: granted });
    await app.release('training');
    const done = await app.waitTerminal('completed');
    expect(done.tasks).toMatchObject([{ task_id: taskId, run_id: runId, status: 'completed' }]);
    expect(done.calls.filter(call => call.operation === 'train')).toHaveLength(1);
    expect(success(await cli(app, ['disconnect', ...auth]))).toMatchObject({ connected: false });
    rejected(await connect(app, granted, { client: 'codex' }), 'INTEGRATION_DISABLED');
    await connectAndDisconnect(app, granted, 'claude');
  });
});

test('P0-05 both CLI aliases describe incomplete commands offline without touching the desktop', async ({ app }) => {
  const before = (await readdir(app.root)).sort();
  for (const binary of ['ooosplat-e2e', 'splatstudio-e2e'] as const) {
    for (const args of [['mask'], ['task', 'status'], ['review', 'inspect'], ['sfm', 'map'], ['artifact']]) {
      const schema = success(await app.runCli([...args, '--schema'], binary));
      expect(schema).toMatchObject({ path: args, type: 'object', additionalProperties: false });
      expect(schema.properties).not.toHaveProperty('schema');
    }
    const generate = success(await app.runCli(['--json', 'generate', '--schema'], binary));
    expect(generate.properties['review-retries']).toMatchObject({ minimum: 0, maximum: 5, default: 2 });
    expect(generate.properties['review-timeout-minutes'].default).toBe(30);
    const bad = await app.runCli(['review', 'unknown-confidential-path', '--schema'], binary);
    expect(bad.code).toBe(2);
    expect(JSON.parse(bad.stderr).code).toBe('INVALID_ARGUMENT');
    expect(bad.stderr + bad.stdout).not.toContain('unknown-confidential-path');
    rejected(await app.runCli(['capabilities', '--json'], binary), 'CLIENT_NOT_RUNNING');
  }
  expect((await readdir(app.root)).sort()).toEqual(before);
});

test('P0-10 four one-click installs share the sibling CLI, then only the user can grant and revoke its session', async ({ app }) => {
  await prepareHome(app, clients);
  const revision = await start(app);
  await openPanel(app, 'takeover');
  const capabilities = success(await app.runCli(['capabilities', '--json'], 'ooosplat-e2e'));
  expect(capabilities).toMatchObject({
    version: expect.stringMatching(/\S/), requiresDesktop: true,
    commands: expect.arrayContaining(['control', 'generate', 'task']),
  });
  await expectManual(app, revision);
  for (const client of clients) {
    const { command } = await install(app, client);
    expect(JSON.parse(command).appVersion).toBe(capabilities.version);
    await expectManual(app, revision);
  }
  const configured = { codex: 'configured', claude: 'configured', workbuddy: 'configured', dsh: 'configured' } as const;
  await expectClients(app, configured);
  await expect(panel(app).locator('[data-agent-action="dismiss"]')).toHaveCount(0);
  await closePanel(app);
  // Never execute a path from the installed JSON. The fixture pins both
  // builds and scopes every real CLI call to the owning desktop's token.
  expect(success(await cli(app, ['status']))).toMatchObject({ agent: false, connected: false, revision });
  rejected(await connect(app, revision, { legacy: true }), 'CONTROL_NOT_GRANTED');
  await expectManual(app, revision);

  const granted = await handOver(app, revision);
  const legacy = success(await connect(app, granted, { legacy: true }));
  expect(legacy.revision).toBe(granted);
  expect(typeof legacy.session === 'string' && legacy.session.length > 0).toBe(true);
  const auth = ['--agent-session', legacy.session, '--control-revision', String(granted)];
  await expect(app.page.locator('[data-agent-connection="connected"]')).toBeVisible();
  rejected(await connect(app, granted), 'AGENT_CONNECTED');
  expect(success(await cli(app, ['heartbeat', ...auth]))).toMatchObject({ connected: true, revision: granted });
  expect(success(await cli(app, ['disconnect', ...auth], true))).toMatchObject({ connected: false, offline: true });
  await expect(app.page.locator('[data-agent-connection="offline"]')).toBeVisible();
  rejected(await cli(app, ['heartbeat', ...auth]), 'CONTROL_NOT_GRANTED');

  const attempts = await Promise.all([connect(app, granted), connect(app, granted, { legacy: true })]);
  expect(attempts.map(reply => reply.code).sort()).toEqual([0, 1]);
  rejected(attempts.find(reply => reply.code === 1)!, 'AGENT_CONNECTED');
  const next = success(attempts.find(reply => reply.code === 0)!);
  expect(next.revision).toBe(granted);
  expect(typeof next.session === 'string' && next.session.length > 0).toBe(true);
  expect(next.session === legacy.session).toBe(false);
  await expect(app.page.locator('[data-agent-connection="connected"]')).toBeVisible();
  await openPanel(app, 'settings');
  const menu = await openMenu(app, 'codex');
  await expect(action(menu, 'remove')).toBeDisabled();
  // A stale settings view must also be refused by the host.
  const denied = await app.page.evaluate(() => (window as any).__TAURI_INTERNALS__
    .invoke('manage_agent_integration', { client: 'codex', action: 'remove' })
    .catch((error: { code: string }) => error.code));
  expect(denied).toBe('CONTROL_CHANGED');
  await app.page.keyboard.press('Escape');
  await expect(menu).toBeHidden();
  await closePanel(app);
  expect(await desktop(app)).toMatchObject({ agent: true, connected: true, revision: granted });
  await manual(app).click();
  await expectManual(app, granted + 1);
  rejected(await cli(app, ['heartbeat', '--agent-session', next.session, '--control-revision', String(granted)], true),
    'CONTROL_CHANGED');
  await openPanel(app, 'settings');
  await expectClients(app, configured);
  for (const client of clients) await installedFiles(app, client);
  await expectManual(app, granted + 1);
});

test('P0-10 repair restores missing files, keeps user edits and removes only the selected integration', async ({ app }) => {
  await prepareHome(app, ['codex', 'claude', 'workbuddy']);
  const revision = await start(app);
  await openPanel(app, 'settings');
  const original = await install(app, 'codex');
  const claude = await install(app, 'claude');
  await install(app, 'workbuddy');
  const other = path.join(path.dirname(skillDir(app, 'workbuddy')), 'my-other-skill');
  await mkdir(other);
  await writeFile(path.join(other, 'SKILL.md'), 'Private notes', { flag: 'wx' });

  // The page still shows the old configured state. A repair must re-check
  // ownership on disk, even when invoked through that stale menu.
  const edited = claude.skill + '\nUser customizations / 本地补充\n';
  await writeFile(skillFile(app, 'claude'), edited);
  await action(await openMenu(app, 'claude'), 'repair').click();
  await expect(feedback(app)).toBeVisible();
  expect(await readFile(skillFile(app, 'claude'), 'utf8')).toBe(edited);
  await closePanel(app);

  // Verify must report the missing binding without silently repairing it.
  await openPanel(app, 'settings');
  await expect(row(app, 'codex')).toHaveAttribute('data-agent-state', 'configured');
  await unlink(commandFile(app, 'codex'));
  await action(await openMenu(app, 'codex'), 'verify').click();
  await expect(feedback(app)).toBeVisible();
  await expect(stat(commandFile(app, 'codex'))).rejects.toMatchObject({ code: 'ENOENT' });
  await closePanel(app);

  await openPanel(app, 'settings');
  await expectClients(app, { codex: 'repair', claude: 'conflict', workbuddy: 'configured' });
  await expect(stat(commandFile(app, 'codex'))).rejects.toMatchObject({ code: 'ENOENT' });
  const broken = row(app, 'codex');
  await action(broken, 'repair').click();
  await expect(broken).toHaveAttribute('data-agent-state', 'configured');
  expect(await installedFiles(app, 'codex')).toEqual(original);
  await remove(app, 'workbuddy');
  await expectManual(app, revision);
  await closePanel(app);
  await app.stop();

  const restarted = await start(app);
  await openPanel(app, 'settings');
  await expectClients(app, { codex: 'configured', claude: 'conflict', workbuddy: 'available' });
  expect(await installedFiles(app, 'codex')).toEqual(original);
  expect(await readFile(skillFile(app, 'claude'), 'utf8')).toBe(edited);
  expect(await readFile(commandFile(app, 'claude'), 'utf8')).toBe(claude.command);
  expect(await readFile(path.join(other, 'SKILL.md'), 'utf8')).toBe('Private notes');
  expect(await readdir(path.dirname(other))).toEqual(['my-other-skill']);
  // Installation alone cannot leave behind the explicit dismissal marker.
  await remove(app, 'codex');
  await closePanel(app);
  await openPanel(app, 'takeover');
  expect((await expectClients(app, { codex: 'available', claude: 'conflict', workbuddy: 'available' })).onboarded).toBe(false);
  await closePanel(app);
  await expectManual(app, restarted);
});

test('P0-10 a missing sibling fails closed and a relocated install refreshes only unmodified bindings on restart', async ({ app }) => {
  await prepareHome(app, ['codex', 'dsh']);
  // Exercise the upgrade path by relocating this build, without manufacturing
  // a receipt or pretending to run an older release or a third-party agent.
  const previous = path.join(home(app), '旧安装 目录');
  const debug = path.join(previous, 'debug');
  const gui = path.join(debug, 'ooo-splat-e2e.exe');
  const sibling = path.join(debug, 'ooosplat-e2e.exe');
  await mkdir(debug, { recursive: true });
  await copyFile(e2eExecutable('ooo-splat-e2e'), gui, constants.COPYFILE_EXCL);
  // NativeApp resolves the executable at launch. Scope this override to that
  // launch in the Playwright worker, including restoration on startup failure.
  const target = process.env.CARGO_TARGET_DIR;
  let revision: number;
  try {
    process.env.CARGO_TARGET_DIR = previous;
    revision = await start(app);
  } finally {
    if (target === undefined) delete process.env.CARGO_TARGET_DIR;
    else process.env.CARGO_TARGET_DIR = target;
  }
  expect(app.process!.spawnfile).toBe(gui);
  await openPanel(app, 'takeover');
  const dsh = row(app, 'dsh');
  await expect(dsh).toHaveAttribute('data-agent-state', 'available');
  const setup = action(dsh, 'connect');
  const unaffected = action(row(app, 'codex'), 'connect');
  const before = await setup.innerText();
  const codexBefore = await unaffected.innerText();
  await setup.click();
  await expect(feedback(app)).toBeVisible();
  expect((await expectClients(app, { codex: 'available', dsh: 'available' })).onboarded).toBe(false);
  await expect(setup).not.toHaveText(before);
  await expect(unaffected).toHaveText(codexBefore);
  expect(await readdir(path.join(home(app), '.dsh'))).toEqual([]);
  await expectManual(app, revision);

  await copyFile(e2eExecutable('ooosplat-e2e'), sibling, constants.COPYFILE_EXCL);
  const customized = await install(app, 'codex');
  const clean = await install(app, 'dsh');
  await expectManual(app, revision);
  await closePanel(app);
  await app.stop();
  await unlink(sibling);
  await unlink(gui);
  const edited = customized.skill + '\nPreserve these local instructions through updates.\n';
  await writeFile(skillFile(app, 'codex'), edited);

  const restarted = await start(app);
  expect(app.process!.spawnfile).toBe(e2eExecutable('ooo-splat-e2e'));
  await expect.poll(async () => (await integrations(app)).clients.find(item => item.client === 'dsh')?.state)
    .toBe('configured');
  await openPanel(app, 'settings');
  await expectClients(app, { codex: 'conflict', dsh: 'configured' });
  const updated = await installedFiles(app, 'dsh');
  expect(updated.command).not.toBe(clean.command);
  expect(updated.skill).toBe(clean.skill);
  expect(await readFile(skillFile(app, 'codex'), 'utf8')).toBe(edited);
  expect(await readFile(commandFile(app, 'codex'), 'utf8')).toBe(customized.command);
  await closePanel(app);
  await expectManual(app, restarted);
});
