import { expect, test, type NativeApp } from '../fixtures/native';
import { randomUUID } from 'node:crypto';
import { lstat, mkdir, readFile, readdir, realpath, rename, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { projectIdPattern } from './desktop-projects';

// Only move synthetic files within this fixture's fresh private directory.
// Never take paths from project metadata or from an application setting.
async function isolatedPaths(app: NativeApp) {
  const root = await realpath(app.root);
  const token = await readFile(path.join(root, '.owner'), 'utf8');
  expect(projectIdPattern.test(token) && path.basename(root).endsWith('-' + token)).toBe(true);
  const at = (leaf: string) => path.join(root, leaf);
  const data = at('app-data');
  const projects = path.join(data, 'projects');
  expect(await realpath(data)).toBe(data);
  expect(await realpath(projects)).toBe(projects);
  const stash = at('held-' + randomUUID());
  await mkdir(stash);
  expect(await realpath(stash)).toBe(stash);
  const hold = async (file: string) => {
    expect([data, projects]).toContain(path.dirname(file));
    expect((await lstat(file)).isSymbolicLink()).toBe(false);
    expect(await realpath(file)).toBe(file);
    const copy = path.join(stash, randomUUID());
    await rename(file, copy);
    return async () => {
      expect(await realpath(copy)).toBe(copy);
      await expect(lstat(file)).rejects.toMatchObject({ code: 'ENOENT' });
      await rename(copy, file);
    };
  };
  return { data, projects, hold };
}

async function verifiedRows(app: NativeApp, ids: string[]) {
  const rows = app.page.locator('.project-group-content .project-row[data-project-id]');
  await expect(rows).toHaveCount(ids.length, { timeout: 30_000 });
  const observed = await rows.evaluateAll(nodes => nodes.map(n => n.getAttribute('data-project-id')));
  expect(new Set(observed).size).toBe(ids.length);
  expect(observed.findIndex((id, i) => id !== ids[ids.length - 1 - i])).toBe(-1);
}

async function timing(app: NativeApp) {
  const t = await app.page.waitForFunction(() => {
    const history = performance.getEntriesByName('ooosplat:first-history')[0]?.startTime;
    const ready = performance.getEntriesByName('ooosplat:history-ready')[0]?.startTime;
    return history == null || ready == null ? null : { history, ready, origin: performance.timeOrigin };
  });
  const marks = await t.jsonValue();
  await t.dispose();
  if (!marks) throw new Error('Missing marks');
  const base = marks.origin - app.launchRequestedAt;
  expect(base).toBeGreaterThanOrEqual(-16);
  return {
    firstMs: Math.round(base + marks.history),
    readyMs: Math.round(base + marks.ready),
  };
}

if (process.env.OOOSPLAT_E2E_RECOVERY === '1') {
  test('P0-18 | missing and corrupt indexes, offline and reconnected records', async ({ app }, info) => {
    test.setTimeout(360_000);
    const ids: string[] = [];
    const count = 1000;
    while (ids.length < count) {
      const response = await app.runCli(['--json', 'project', 'create', '--name', '恢复样例' + ids.length], 'ooosplat-e2e');
      expect(response.code).toBe(0);
      const { projectId } = JSON.parse(response.stdout);
      expect(projectId).toMatch(projectIdPattern);
      ids.push(projectId);
    }
    await verifiedRows(app, ids);
    await app.stop();
    const { data, projects, hold } = await isolatedPaths(app);
    const index = path.join(data, 'project-index.json');
    const cache = path.join(data, 'project-index.preview.json');
    const timings: Record<string, { firstMs: number; readyMs: number }> = {};
    for (const state of ['missing', 'corrupt']) {
      await hold(index);
      await hold(cache);
      if (state === 'corrupt') {
        await writeFile(index, '{', { flag: 'wx' });
        await writeFile(cache, '{', { flag: 'wx' });
      }
      await app.start();
      await verifiedRows(app, ids);
      timings[state] = await timing(app);
      expect(await app.page.pageErrors()).toHaveLength(0);
      const listed = await app.runCli(['--json', 'project', 'list'], 'ooosplat-e2e');
      expect(listed.code).toBe(0);
      expect(JSON.parse(listed.stdout).projects.map((row: {id: string}) => row.id)).toEqual([...ids].reverse());
      expect(JSON.parse(await readFile(index, 'utf8')).projects).toHaveLength(count);
      expect(JSON.parse(await readFile(cache, 'utf8')).projects).toHaveLength(count);
      await app.stop();
    }
    const backup = (await readdir(data)).filter(name => /^project-index\.damaged-[\da-f-]+\.json$/i.test(name));
    expect(backup).toHaveLength(1);
    expect(await readFile(path.join(data, backup[0]), 'utf8')).toBe('{');

    const offlineId = ids[9];
    const restore = await hold(path.join(projects, 'steps-' + offlineId));
    try {
      await app.start();
      await verifiedRows(app, ids.filter(id => id !== offlineId));
      const offline = app.page.locator('[data-preview-project="' + offlineId + '"]');
      await expect(offline).toBeVisible();
      await offline.click();
      await expect(app.page.locator('.summary-detail')).toContainText('上次记录');
      await expect(app.page.locator('.control-pane button')).toHaveCount(0);
      expect(JSON.parse(await readFile(index, 'utf8')).projects).toHaveLength(count);
    } finally {
      await restore();
    }
    await app.page.locator('.projects-pane .refresh-action').click();
    await verifiedRows(app, ids);
    await expect(app.page.locator('[data-preview-project]')).toHaveCount(0);
    await expect(app.page.locator('.project-row.selected')).toHaveAttribute('data-project-id', offlineId);
    await expect(app.page.locator('.control-pane h1')).toHaveText('恢复样例9');
    expect(await app.page.pageErrors()).toHaveLength(0);
    expect((await app.snapshot()).tasks).toHaveLength(0);
    await info.attach('index-recovery.json', {
      contentType: 'application/json',
      body: JSON.stringify({ count, timings, restored: true, backup: true }),
    });
  });
}
