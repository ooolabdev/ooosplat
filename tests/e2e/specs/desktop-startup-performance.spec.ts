import type { Page } from '@playwright/test';
import { expect, test, type NativeApp } from '../fixtures/native';
import { openProjectHistory, projectIdPattern } from './desktop-projects';

type Project = { id: string; name: string };
type Click = {
  trusted: boolean; crossed: boolean; dispatchDelayMs: number; firstMatchMs: number; secondFrameMs: number;
};
const ms = (value: number) => Math.round(value * 10) / 10;

function distribution(values: number[]) {
  const n = values.length;
  if (!n) return null;
  values.sort((a, b) => a - b);
  return {
    n, minMs: values[0], maxMs: values[n - 1],
    medianMs: ms((values[Math.floor((n - 1) / 2)] + values[Math.floor(n / 2)]) / 2),
    p95Ms: values[Math.ceil(0.95 * n) - 1],
  };
}

// Creation is serial. Every empty project belongs to the same group, newest first.
function verifyIds(ids: string[], created: Project[]) {
  expect(ids.length).toBe(created.length);
  expect(new Set(ids).size, 'Every project ID occurs exactly once').toBe(created.length);
  expect(ids.findIndex((id, i) => id !== created[created.length - i - 1].id),
    'First missing, unexpected or out-of-order project').toBe(-1);
}

async function verifyRows(app: NativeApp, created: Project[]) {
  const rows = app.page.locator('.projects-pane .project-row[data-project-id]');
  await expect(rows).toHaveCount(created.length);
  verifyIds(await rows.evaluateAll(nodes => nodes.map(node => node.dataset.projectId!)), created);
}

async function restart(app: NativeApp, created: Project[], round: number) {
  const cycle = performance.now();
  await app.stop();
  const start = performance.now();
  await app.start();
  const ready = performance.now();
  await verifyRows(app, created);
  const checked = performance.now();

  // app.start() already waits for CDP, language, engines and history. Read the
  // document's buffered marks, never the Node time at which we noticed them.
  const timing = await app.page.waitForFunction(count => {
    const first = performance.getEntriesByName('ooosplat:first-history', 'mark')[0]?.startTime ?? null;
    const ready = performance.getEntriesByName('ooosplat:history-ready', 'mark')[0]?.startTime;
    // An empty library may only mark the authoritative empty state.
    if (ready === undefined || (count > 0 && first === null)) return null;
    const interactive = performance.getEntriesByName('ooosplat:interactive', 'mark')[0]?.startTime;
    const gpu = performance.getEntriesByName('ooosplat:gpu-available', 'mark')[0]?.startTime;
    const probed = performance.getEntriesByName('ooosplat:gpu-probe-finished', 'mark')[0]?.startTime;
    if (interactive == null || probed == null || gpu == null) return null;
    return { first, ready, origin: performance.timeOrigin, interactive, gpu, probed };
  }, created.length, { timeout: 10_000 });
  const marks = await timing.jsonValue();
  await timing.dispose();
  if (!marks) throw new Error('Missing history timing marks');
  const launchToNavigation = marks.origin - app.launchRequestedAt;
  expect(launchToNavigation, 'Wrong WebView time origin or clock changed').toBeGreaterThanOrEqual(-16);
  expect(await app.page.pageErrors()).toHaveLength(0);
  return {
    round, verifiedUniqueIds: created.length,
    launchToFirstHistoryMs: marks.first === null ? null : ms(launchToNavigation + marks.first),
    launchToInteractiveMs: ms(launchToNavigation + marks.interactive),
    launchToGpuMs: ms(launchToNavigation + marks.gpu),
    launchToProbeFinishedMs: ms(launchToNavigation + marks.probed),
    launchToHistoryReadyMs: ms(launchToNavigation + marks.ready),
    navigationToFirstHistoryMs: marks.first === null ? null : ms(marks.first),
    navigationToHistoryReadyMs: ms(marks.ready),
    fixtureStartMs: ms(ready - start), fixtureStopStartMs: ms(ready - cycle),
    fixtureStartToVerifiedRowsMs: ms(checked - start),
  };
}

// H-001: arm before Playwright locates and scrolls. Only an actual target-row
// click starts the page clock. A mismatch resets the consecutive frame pair.
async function armClick(page: Page, target: Project) {
  return page.evaluateHandle(({ id, name }) => {
    const previous = document.querySelector<HTMLElement>('.projects-pane .project-row.selected');
    const previousId = previous?.dataset.projectId;
    const previousName = previous?.querySelector('.project-select')?.textContent?.trim();
    if (!previousId || !previousName || previousId === id) throw new Error('Expected a switch from a different project');
    const done = new Promise<Click | null>(resolve => {
      let frame = 0;
      const timeout = window.setTimeout(() => finish(null), 15_000);
      function finish(result: Click | null) {
        document.removeEventListener('click', onClick, true);
        clearTimeout(timeout);
        cancelAnimationFrame(frame);
        resolve(result);
      }
      function onClick(event: MouseEvent) {
        const start = performance.now();
        if (!(event.target instanceof Element)
          || event.target.closest<HTMLElement>('.project-row')?.dataset.projectId !== id) return;
        document.removeEventListener('click', onClick, true);
        let first: number | undefined;
        let crossed = false;
        const check = () => {
          const selected = document.querySelectorAll<HTMLElement>(
            '.projects-pane .project-row.selected, .projects-pane .project-row[aria-pressed="true"]');
          const row = selected[0];
          const rowId = row?.dataset.projectId;
          const label = row?.querySelector('.project-select')?.textContent?.trim();
          const title = document.querySelector('.control-pane .pane-header h1')?.textContent?.trim();
          const empty = document.querySelector<HTMLElement>('.control-pane .project-detail-page .project-executions .execution-empty');
          const visible = empty && empty.getClientRects().length > 0 && getComputedStyle(empty).visibility === 'visible';
          // The previous pair can still be visible while the switch is pending.
          // A visible history under another row's title must never pass by settling later.
          const expected = rowId === id ? name : rowId === previousId && first === undefined ? previousName : null;
          const matches = selected.length === 1 && row.matches('.selected[aria-pressed="true"]')
            && label === expected && title === expected;
          if (selected.length > 1 || (visible && !matches)) crossed = true;
          if (visible && matches && rowId === id) {
            const now = performance.now();
            if (first !== undefined) {
              const roundMs = (value: number) => Math.round(value * 10) / 10;
              finish({ trusted: event.isTrusted, crossed, dispatchDelayMs: roundMs(start - event.timeStamp),
                firstMatchMs: roundMs(first - start), secondFrameMs: roundMs(now - start) });
              return;
            }
            first = now;
          } else first = undefined;
          frame = requestAnimationFrame(check);
        };
        frame = requestAnimationFrame(check);
      }
      document.addEventListener('click', onClick, { capture: true, passive: true });
    });
    return { done };
  }, target);
}

async function selectEmpty(app: NativeApp, project: Project) {
  const start = performance.now();
  const history = await openProjectHistory(app, project.id);
  await expect(history.locator('.execution-empty')).toBeVisible();
  await expect(app.page.locator('.projects-pane .project-row.selected')).toContainText(project.name);
  // Keep the H-001 automation interval comparable. Extra safeguards run separately.
  const helperMs = ms(performance.now() - start);
  await expect(history.locator('.execution-row, li.pending')).toHaveCount(0);
  await expect(app.page.locator('.control-pane .pane-header h1')).toHaveText(project.name);
  return helperMs;
}

type Cohort = {
  count: number;
  added: number;
  creationMs: number;
  starts: Awaited<ReturnType<typeof restart>>[];
  clicks: (Click & { round: number; position: string; helperMs: number })[];
};

async function measureSwitches(app: NativeApp, projects: Project[], cohort: Cohort) {
  // Warm a fourth record so even the first measured input changes the selection.
  await selectEmpty(app, projects[2]);
  const targets = { newest: projects.at(-1)!, oldest: projects[0], middle: projects[projects.length / 2 - 1] };
  for (let round = 1; round <= 3; round++) {
    for (const [position, project] of Object.entries(targets)) {
      const probe = await armClick(app.page, project);
      try {
        const helperMs = await selectEmpty(app, project);
        const result = await probe.evaluate(handle => handle.done);
        if (!result) throw new Error('Timed out waiting for a target click and two consecutive matching frames');
        cohort.clicks.push({ round, position, helperMs, ...result });
        expect(result.trusted).toBe(true);
        expect(result.crossed, 'Selected project and visible detail must agree on every frame').toBe(false);
        expect(result.secondFrameMs).toBeGreaterThanOrEqual(result.firstMatchMs);
      } finally {
        await probe.dispose();
      }
    }
  }
  expect(cohort.clicks).toHaveLength(9);
}

function summarize({ count, added, creationMs, starts, clicks }: Cohort) {
  const valid = clicks.filter(click => click.trusted && !click.crossed);
  return {
    count, added, creationMs, starts, clicks,
    warmRestarts: {
      launchToFirstHistory: distribution(starts.flatMap(s => s.launchToFirstHistoryMs ?? [])),
      launchToGpu: distribution(starts.map(s => s.launchToGpuMs)),
      launchToProbeFinished: distribution(starts.map(s => s.launchToProbeFinishedMs)),
      launchToInteractive: distribution(starts.flatMap(s => s.launchToInteractiveMs ?? [])),
      launchToHistoryReady: distribution(starts.map(s => s.launchToHistoryReadyMs)),
      navigationToFirstHistory: distribution(starts.flatMap(s => s.navigationToFirstHistoryMs ?? [])),
      navigationToHistoryReady: distribution(starts.map(s => s.navigationToHistoryReadyMs)),
      fixtureStart: distribution(starts.map(s => s.fixtureStartMs)),
      fixtureStopStart: distribution(starts.map(s => s.fixtureStopStartMs)),
      fixtureStartToVerifiedRows: distribution(starts.map(s => s.fixtureStartToVerifiedRowsMs)),
    },
    switches: {
      helper: distribution(valid.map(c => c.helperMs)),
      clickToFirstMatch: distribution(valid.map(c => c.firstMatchMs)),
      clickToSecondFrame: distribution(valid.map(c => c.secondFrameMs)),
    },
  };
}

// Keep the ordinary suite's case manifest and zero-skip checks unchanged.
if (process.env.OOOSPLAT_E2E_PERFORMANCE === '1') {
  test.use({ scenario: { name: 'desktop-startup-performance',
    inputs: [{ name: 'unused', kind: 'images', count: 1, width: 16, height: 16 }] } });

  test('P0-18 | warm history recovery and trusted project switches at 0, 100 and 1000 empty projects', async ({ app }, info) => {
    const rounds = Number(process.env.OOOSPLAT_E2E_PERFORMANCE_ROUNDS ?? 20);
    if (!Number.isSafeInteger(rounds) || rounds < 1) throw new Error('OOOSPLAT_E2E_PERFORMANCE_ROUNDS must be a positive integer');
    test.setTimeout(900_000 + 3 * rounds * 30_000);
    const projects: Project[] = [];
    const cohorts: Cohort[] = [];
    try {
      // The fixture's initial launch primes this private case. Only restarts are timed.
      for (const count of [0, 100, 1000]) {
        const cohort: Cohort = { count, added: 0, creationMs: 0, starts: [], clicks: [] };
        cohorts.push(cohort);
        const before = performance.now();
        while (projects.length < count) {
          const name = '窗景 轻量记录 ' + (5001 + projects.length);
          const reply = await app.runCli(['--json', 'project', 'create', '--name', name], 'ooosplat-e2e');
          expect(reply.code, 'Create empty project ' + (projects.length + 1)).toBe(0);
          const { projectId } = JSON.parse(reply.stdout);
          expect(projectId).toMatch(projectIdPattern);
          projects.push({ id: projectId, name });
          cohort.added++;
          cohort.creationMs = ms(performance.now() - before);
        }
        await verifyRows(app, projects);
        expect(await app.page.pageErrors()).toHaveLength(0);
        for (let round = 1; round <= rounds; round++) {
          cohort.starts.push(await test.step(`${count} projects, warm restart ${round}`, () => restart(app, projects, round)));
        }
        if (count) await test.step(`${count} projects, nine switches`, () => measureSwitches(app, projects, cohort));
        const list = await app.runCli(['--json', 'project', 'list'], 'ooosplat-e2e');
        expect(list.code).toBe(0);
        verifyIds(JSON.parse(list.stdout).projects.map((project: Project) => project.id), projects);
        expect(await app.page.pageErrors()).toHaveLength(0);
      }
      const state = await app.snapshot();
      expect(state.tasks).toHaveLength(0);
      expect(state.calls.some(call => call.operation === 'train')).toBe(false);
    } finally {
      await info.attach('desktop-startup-performance.json', {
        contentType: 'application/json',
        body: JSON.stringify({
          rounds, percentile: 'nearest rank',
          scope: 'Warm restarts. Launch request to WebView marks uses host time plus the navigation clock. No OS cold cache flush.',
          cohorts: cohorts.map(summarize),
        }, null, 2),
      });
    }
  });
}
