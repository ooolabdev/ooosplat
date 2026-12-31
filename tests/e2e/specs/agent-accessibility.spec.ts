import type { Locator } from '@playwright/test';
import { randomUUID } from 'node:crypto';
import { mkdir, rename } from 'node:fs/promises';
import path from 'node:path';
import { expect, test, type NativeApp } from '../fixtures/native';
import { openTaskHistory } from './desktop-projects';

test.use({ startClosed: true, scenario: {
  name: 'agent-accessibility', inputs: [{ name: 'photos', kind: 'images', count: 1 }],
  allowedOperations: ['colmap:help', 'brush:help'],
} });

const panel = (app: NativeApp) => app.page.locator('#settings-panel-mcp');
const row = (app: NativeApp, client: string) => panel(app).locator(`[data-agent-client="${client}"]`);
const action = (scope: Locator, name: string) => scope.locator(`[data-agent-action="${name}"]`);
const menu = (app: NativeApp) => panel(app).getByRole('menu');

async function compact(app: NativeApp, locale: 'zh-CN' | 'en') {
  const { page } = app;
  await page.setViewportSize({ width: 1100, height: 680 });
  const zoom = page.locator('.zoom-trigger');
  if (await zoom.innerText() !== '140%') {
    await zoom.click();
    for (let i = 0; i < 4; i++) await page.locator('.zoom-controls > button').last().click();
    await zoom.click();
  }
  await expect(zoom).toHaveText('140%');
  if (locale === 'en') await page.locator('.language-action').click();
  await expect(page.locator('html')).toHaveAttribute('lang', locale);
}

async function openSettings(app: NativeApp) {
  await app.page.getByRole('button', { name: /^(设置|Settings)$/ }).click();
  await app.page.locator('#settings-tab-mcp').click();
  await expect(panel(app)).toBeVisible();
}

async function tabTo(app: NativeApp, target: Locator) {
  await app.page.locator('#settings-tab-mcp').click();
  for (let i = 0; i < 30 && !(await target.and(app.page.locator(':focus')).count()); i++) {
    await app.page.keyboard.press('Tab');
  }
  await expect(target).toBeFocused();
}

async function openMenu(app: NativeApp, more: Locator) {
  await expect(more).toBeFocused();
  await app.page.keyboard.press('Enter');
  await expect(action(menu(app), 'verify')).toBeFocused();
}

for (const [locale, client] of [['en', 'dsh'], ['zh-CN', 'workbuddy']] as const) {
  test(`${locale} keyboard setup actions retain the ${client} row unless the user moves away`, async ({ app }) => {
    const profile = path.join(app.root, 'agent-home', '.' + client);
    await mkdir(profile, { recursive: true });
    await app.start();
    await compact(app, locale);
    const { page } = app;
    const press = (key: string) => page.keyboard.press(key);
    const target = row(app, client);
    const more = action(target, 'more');
    const toggle = action(target, 'toggle');
    const feedback = panel(app).locator('.agent-feedback');
    const manual = page.locator('.control-pair').getByRole('button', { name: /^(人工接管|Manual control)$/ });
    await page.locator('.control-pair').getByRole('button', { name: /^(Agent 接管|Agent control)$/ }).click();
    await expect(target).toHaveAttribute('data-agent-state', 'available');
    await action(target, 'connect').click();
    await expect(target).toHaveAttribute('data-agent-state', 'configured');
    await press('Escape');
    await expect(panel(app)).toBeHidden();
    await openSettings(app);
    await expect(target).toHaveAttribute('data-agent-state', 'configured');
    await tabTo(app, more);
    await openMenu(app, more);
    await press('Escape');
    await expect(menu(app)).toHaveCount(0);
    await expect(more).toBeFocused();
    await openMenu(app, more);
    await press('Enter');
    await expect(feedback).toHaveAttribute('role', 'status');
    await expect(feedback).toContainText(/本机设置完整|local setup verified/);
    await expect(more).toBeEnabled();
    await expect(more).toBeFocused();
    await press('Shift+Tab');
    await expect(toggle).toBeFocused();
    await press('Space');
    await expect(toggle).toHaveAttribute('aria-checked', 'false');
    await expect(toggle).toBeFocused();
    await press('Space');
    await expect(toggle).toHaveAttribute('aria-checked', 'true');
    await expect(toggle).toBeFocused();
    await press('Tab');
    await openMenu(app, more);

    // Move focus as soon as the real command disables the row, before its IPC
    // reply. Observing the transition avoids sleeps or intercepting the reply.
    await target.evaluate(element => {
      const observer = new MutationObserver(() => {
        if (element.getAttribute('aria-busy') !== 'true') return;
        observer.disconnect();
        element.closest('.agent-connections')!.querySelector<HTMLButtonElement>('[data-agent-action="advanced"]')!.focus();
      });
      observer.observe(element, { attributes: true, attributeFilter: ['aria-busy'] });
    });
    await press('Enter');
    await expect(feedback).toContainText(/本机设置完整|local setup verified/);
    await expect(more).toBeEnabled();
    await expect(action(panel(app), 'advanced')).toBeFocused();

    // Only the installed binding in this test's private profile is moved.
    await rename(path.join(profile, 'skills', 'ooosplat', 'references', 'command.json'), path.join(app.root, 'saved-command.json'));
    await tabTo(app, more);
    await openMenu(app, more);
    await press('Enter');
    await expect(feedback).toHaveAttribute('role', 'alert');
    await expect(feedback).toContainText(/修复接入|Repair setup/);
    await expect(more).toBeFocused();
    await openMenu(app, more);
    await press('ArrowDown');
    await expect(action(menu(app), 'repair')).toBeFocused();
    await press('Enter');
    await expect(feedback).toContainText(/已修复|setup repaired/);
    await expect(more).toBeFocused();

    await openMenu(app, more);
    await press('ArrowUp');
    await expect(action(menu(app), 'remove')).toBeFocused();
    await press('Enter');
    await expect(page.locator('dialog[open] .agent-dialog-foot button').first()).toBeFocused();
    await press('Tab');
    await expect(action(page.locator('dialog[open]'), 'confirmRemove')).toBeFocused();
    await press('Enter');
    await expect(target).toHaveAttribute('data-agent-state', 'available');
    await expect(more).toHaveCount(0);
    await expect(action(target, 'connect')).toBeFocused();
    await press('Escape');
    await expect(panel(app)).toBeHidden();
    await expect(manual).toHaveAttribute('aria-pressed', 'true');
    expect((await app.snapshot()).tasks).toHaveLength(0);
  });

  test(`${locale} generic setup prompt can be read and expanded in a compact window`, async ({ app }) => {
    await mkdir(path.join(app.root, 'agent-home'));
    await app.start();
    await compact(app, locale);
    await openSettings(app);
    const { page } = app;
    const trigger = action(row(app, 'other'), 'manual');
    await tabTo(app, trigger);
    await page.keyboard.press('Enter');
    const dialog = page.locator('dialog[open]');
    const field = dialog.locator('textarea[readonly]');
    const expand = action(dialog, 'expand');
    const copy = action(dialog, 'copy');
    await expect(copy).toBeEnabled();
    const overflow = () => field.evaluate(el => el.scrollHeight - el.clientHeight);
    const top = () => field.evaluate(el => el.scrollTop);
    const extra = await overflow();
    if (locale === 'en') expect(extra).toBeGreaterThan(0);
    await expect(expand).toHaveCount(extra > 0 ? 1 : 0);
    expect(await field.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
    await field.press('Control+End');
    await expect.poll(top).toBeGreaterThanOrEqual(extra - 1);
    await expect(field).toBeFocused();
    await field.press('Control+Home');
    await expect.poll(top).toBe(0);
    if (extra > 0) {
      await field.press('PageDown');
      await expect.poll(top).toBeGreaterThan(0);
      await field.press('PageUp');
      await expect.poll(top).toBe(0);
      await page.keyboard.press('Tab');
      await expect(expand).toBeFocused();
      await page.keyboard.press('Enter');
      await expect(expand).toHaveAttribute('aria-expanded', 'true');
      await expect(field).toBeFocused();
      await expect.poll(overflow).toBeLessThanOrEqual(1);
      await page.keyboard.press('Control+End');
      await expect.poll(() => dialog.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeLessThanOrEqual(1);
      // Check that the real button stays usable without writing to the system clipboard.
      await copy.click({ trial: true });
      await expand.press('Enter');
      await expect(expand).toHaveAttribute('aria-expanded', 'false');
      await expect.poll(overflow).toBeGreaterThan(0);
    }
    await expect(copy).toBeEnabled();
    expect(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
    await page.keyboard.press('Escape');
    await expect(dialog).toHaveCount(0);
    await expect(trigger).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(panel(app)).toBeHidden();
  });
}

test.describe('read-only review timing', () => {
  test.use({ startClosed: false, scenario: {
    name: 'agent-review-accessibility', reviewFixture: true,
    inputs: [{ name: 'photos', kind: 'images', count: 30, width: 96, height: 64, alpha: false, jpeg: false }],
  } });

  test('a compact bilingual review keeps its service deadline across a restart', async ({ app }) => {
    const cli = async (...args: string[]) => {
      const reply = await app.runCli(['--json', ...args], 'ooosplat-e2e');
      expect(reply.code, reply.stderr).toBe(0);
      return JSON.parse(reply.stdout);
    };
    const agent = app.page.getByRole('button', { name: 'Agent 接管', exact: true });
    await agent.click();
    await expect(agent).toHaveAttribute('aria-pressed', 'true');
    const revision = String((await cli('control', 'status')).revision);
    const { session } = await cli('control', 'connect', '--control-revision', revision);
    const auth = ['--agent-session', session, '--control-revision', revision];
    const { taskId } = await cli(...auth, '--request-id', randomUUID(), 'generate', (await app.snapshot()).inputs[0],
      '--quality', 'fast', '--gpu', 'e2e-gpu-0', '--geometry-assistance', 'false',
      '--projects-root', path.join(app.root, 'projects'), '--review-goal', 'Check the three views.',
      '--review-timeout-minutes', '3');
    const { review } = await cli(...auth, 'task', 'wait', taskId);
    expect(review).toMatchObject({ pending: 'delivery', closed: false, deadline: expect.any(String) });
    await openTaskHistory(app, taskId);
    await compact(app, 'zh-CN');
    const summary = () => app.page.locator('.agent-review[data-review-stage="delivery"]');
    const timer = () => summary().getByRole('timer');
    await expect(summary().locator('time')).toHaveAttribute('datetime', review.deadline);
    await expect(timer()).toHaveClass(/review-urgent/);
    await expect(timer()).toHaveCSS('color', /rgb\(166, 69, 8\)|rgb\(255, 180, 116\)/);
    await expect(timer()).toContainText('剩余');
    await expect(summary()).toContainText('项目保留，成品不发布');
    await expect(summary()).toContainText('重新取证');
    await expect(summary().locator('button, input, select, a')).toHaveCount(0);
    const before = await timer().innerText();
    await expect(timer()).not.toHaveText(before, { timeout: 4000 });
    await app.stop();
    await app.start();
    await openTaskHistory(app, taskId);
    await compact(app, 'en');
    await expect(summary().locator('time')).toHaveAttribute('datetime', review.deadline);
    await expect(timer()).toContainText('left');
    await expect(summary()).toContainText('before the original deadline');
    await expect(summary()).toContainText('review inspect');
    await expect(summary()).toContainText('inspect_agent_review');
    await expect(summary().locator('button, input, select, a')).toHaveCount(0);
    expect(await summary().evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
    expect((await cli('task', 'status', taskId)).review).toEqual(review);
  });
});
