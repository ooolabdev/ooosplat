import { test as base, expect, type Browser, type Page } from '@playwright/test';
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdir, writeFile, readFile, rm } from 'node:fs/promises';
import { randomUUID } from 'node:crypto';
import net from 'node:net';
import path from 'node:path';
import { stageBundledResources } from './bundled-resources';

export interface Media {
  name: string; kind: 'images' | 'video'; count?: number; width?: number; height?: number;
  portrait?: boolean; alpha?: boolean; transparent?: boolean; erp?: boolean; fps?: number;
  duration?: number; timestamps?: number[]; reportedFrameCount?: number; missingFrames?: number[]; jpeg?: boolean; mismatchedDimensions?: boolean;
  probeTimestampOverrides?: Record<number, { kind: 'unavailable' | 'missing' } | { kind: 'seconds'; seconds: number }>;
}
export interface GpuFixture {
  id: string; name: string; vendorId: number; deviceId: number; pciBusId?: string; luid?: number;
  kind?: 'discreteGpu' | 'integratedGpu'; brushIndex?: number; cudaIndex?: number;
  dawnIndex?: number; dawnPciBusId?: string; preferredDawnIndex?: number; recommended?: boolean;
  probeFailure?: 'dxc' | 'queue_oom' | 'fail_fast' | 'crash';
}
export interface Scenario {
  /** Explicitly simulate only the mask worker's selection, before inversion and corrections. */
  maskFixture?: boolean;
  name: string; inputs: Media[]; allowedOperations?: string[]; multipleGpus?: boolean; cpuColmap?: boolean; sharedJsonReaders?: boolean;
  gpuMemoryMib?: (number | null)[];
  legacyBrush?: boolean;
  gpuAdapters?: GpuFixture[];
  gpuAdaptersAfterRestart?: GpuFixture[];
  geometry?: boolean; geometryWebgpu?: boolean; geometryBundled?: boolean; geometryCompute?: boolean;
  bundledBrushQuant16M8?: boolean;
  sogSh3Fixture?: boolean;
  reviewFixture?: boolean;
  assistanceUnavailable?: boolean;
  startupWhileChecking?: boolean;
  faults?: { operation: string; occurrence: number; outcome: 'success' | 'geometry' | 'mapper_bad_pair' | 'mapper_rejected_success'
    | 'mapper_empty_then_valid' | 'mapper_empty_only' | 'mapper_dangling_empty' | 'mapper_broken_nonempty'
    | 'truncated_matrix' | 'damaged_prior_group'
    | 'disconnected_matches' | 'oom' | 'oom_unknown' | 'oom_legacy' | 'export' | 'crash' | 'io' | 'zero' | 'webgpu_incompatible' | 'geometry_incompatible' | 'geometry_oom' | 'dxc' | 'queue_oom' | 'fail_fast' | 'native_failed' | 'io_then_incompatible'; gate?: string; cpuPreflightMs?: number; gpuProbeMs?: number; trainingIteration?: number; registered?: number; task?: number; source?: string; registeredBySource?: Record<string, number> }[];
  barriers?: BarrierRule[];
  lateEvent?: { id: string; task: number; operation: string };
}
export interface BarrierRule { id: string; operation: string; boundary: 'partial' | 'written' | 'checkpoint' | 'entered'; task?: number; source?: string; occurrence?: number }
export interface Scope { taskId: string | null; runId: string | null; taskOrdinal: number; runOrdinal: number; sourceId: string | null; sourceName: string | null; operationId: number | null }
export interface Hit { id: string; ruleId: string; scope: Scope; operation: string; boundary: string; occurrence: number; evidence: any; disposition: string }
export interface TaskRef { taskId: string; runId: string }
export interface GpuProof {
  event: 'adapterQualified' | 'backendVerified' | 'dawnAdapterObserved' | 'geometryAdapterObserved'
    | 'brushAdapterObserved' | 'colmapAdapterObserved';
  adapter: string; adapterPciBusId: string | null; index?: number; count?: number;
  provider?: string; bindingEvidence?: string; gpuComputeNodes?: number; backend?: string;
}
export interface Call {
  sequence: number; engine: string; operation: string; args: string[]; environment: [string, string][];
  outcome: string; datasetInitFiles: string[]; workingDirectory?: string | null;
  datasetInitSha256?: [string, string][];
  runId?: string; pipelineOperation?: { id: number; attempt: number; sourceId?: string };
  scope?: Scope;
  inputLists?: Record<string,string[]>;
  capabilityRequest?: any;
  gpuProof?: GpuProof[];
  startedAtMs?: number;
  finishedAtMs?: number;
  exitCode?: number;
  webgpuIncompatible?: { event: 'webgpuIncompatible'; reason: string };
}
export interface Snapshot {
  inputs: string[]; calls: Call[]; pending: string[];
  brushChangeIdentityAvailable: boolean | null;
  tasks: { task_id: string; run_id: string; status: string; error: unknown; project_id: string; automatically_retried: boolean; [key: string]: any }[];
  projects: { taskId: string; path: string; state: Record<string, any>; metadata: Record<string, any> }[];
  lifecycle: { hits: Hit[]; consumed: string[]; counts: Record<string, number> };
}
// A second lookup may reuse a successful --help only with reliable change
// evidence. An I/O error or missing observation cannot select either branch.
export function brushRecheck(snapshot: Snapshot) {
  expect(typeof snapshot.brushChangeIdentityAvailable).toBe('boolean');
  return snapshot.brushChangeIdentityAvailable ? [] : ['brush:help'];
}

export function expectBrushHelp(call: Call) {
  expect(call).toMatchObject({ engine: 'brush', operation: 'help', outcome: 'success',
    args: ['--help'], environment: [], workingDirectory: null, logPath: null,
    datasetInitFiles: [], datasetInitSha256: [], inputLists: {}, pipelineOperation: null });
  expect(call.inputLists).toEqual({});
}

export function expectCapabilitySequence(snapshot: Snapshot, outcomes: ('success' | 'cancelled' | 'failed')[]) {
  const recheck = brushRecheck(snapshot);
  const expected = outcomes.flatMap((outcome, i) => [
    ...(i === 0 ? ['brush:help'] : recheck), 'inference:check-predict',
    ...(outcome === 'success' ? ['geometry:check-pair'] : []),
  ]);
  expect(snapshot.calls.map(c => `${c.engine}:${c.operation}`)).toEqual(expected);
  expect(snapshot.calls.filter(c => c.operation === 'check-predict').map(c => c.outcome)).toEqual(outcomes);
  for (const call of snapshot.calls) {
    expect(call.scope).toMatchObject({ taskId: null, runId: null });
    if (call.engine === 'brush') expectBrushHelp(call);
    if (call.engine === 'geometry') expect(call.outcome).toBe('success');
  }
}

/** A new process qualifies the device even when it restores a historical task.
 * Permit only the exact synthetic startup operations, never a task restart. */
export function expectStartupCapabilityChecks(before: Snapshot, restarted: Snapshot, expected: string[]) {
  const old = before.calls.filter(c => c.engine !== 'publication');
  const current = restarted.calls.filter(c => c.engine !== 'publication');
  // The harness marks an invocation still running at the previous snapshot
  // as interrupted on process restart. Preserve every other invocation fact.
  expect(current.slice(0, old.length)).toEqual(old.map((call, index) =>
    call.outcome === 'running' && ['cancelled', 'interrupted'].includes(current[index]?.outcome)
      ? { ...call, outcome: current[index].outcome } : call));
  const added = current.slice(old.length);
  expect(added.map(c => `${c.engine}:${c.operation}`)).toEqual(expected);
  expect(added.every(c => c.scope?.taskId == null && c.scope?.runId == null && c.outcome === 'success')).toBe(true);
}
const operations = [
  'colmap:help',
  'ffprobe:probe', 'ffprobe:timestamps', 'ffmpeg:preview', 'ffmpeg:extract',
  'colmap:feature_extractor', 'colmap:sequential_matcher', 'colmap:exhaustive_matcher',
  'colmap:matches_importer', 'colmap:vocab_tree_matcher', 'colmap:vocab_tree_retriever', 'colmap:mapper', 'colmap:pose_prior_mapper', 'brush:train', 'brush:help',
];
const workspace = path.resolve('.');
// Launch the binaries built by this invocation, including when Cargo uses a
// shared target directory. A stale executable can otherwise pass recipe tests.
type CliBinary = 'splatstudio-e2e' | 'ooosplat-e2e';
export const e2eExecutable = (name: 'ooo-splat-e2e' | CliBinary) =>
  path.resolve(workspace, process.env.CARGO_TARGET_DIR || 'src-tauri/target', 'debug', `${name}.exe`);
async function freePort() {
  const server = net.createServer();
  await new Promise<void>((resolve, reject) => { server.once('error', reject); server.listen(0, '127.0.0.1', resolve); });
  const port = (server.address() as net.AddressInfo).port;
  await new Promise<void>(resolve => server.close(() => resolve()));
  return port;
}
export class NativeApp {
  taskId = '';
  readonly ancestors = new Map<string,Record<string,string>>();
  process: ChildProcess | null = null;
  browser: Browser | null = null;
  page!: Page;
  private output = '';
  private readonly configuredAssistance = new Set<string>();
  constructor(public root: string, private token: string, private playwright: typeof import('@playwright/test').chromium,
    private geometryAvailable = false, private keepMissingVideos = false) {}
  async runCli(args: string[], binary: CliBinary = 'splatstudio-e2e') {
    if (await readFile(path.join(this.root, '.owner'), 'utf8') !== this.token) {
      throw new Error('CLI test-root ownership mismatch');
    }
    // Only use the built test clients. Never resolve a command via PATH or
    // supply the desktop's CDP port. The session is bound by ROOT + TOKEN.
    const temp = path.join(this.root, 'temp');
    const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !/^OOOSPLAT_/i.test(key)));
    const child = spawn(e2eExecutable(binary), args, {
      cwd: this.root, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'],
      env: { ...env, OOOSPLAT_E2E_ROOT: this.root, OOOSPLAT_E2E_TOKEN: this.token,
        TEMP: temp, TMP: temp, TMPDIR: temp },
    });
    let stdout = '', stderr = '';
    child.stdout.setEncoding('utf8').on('data', chunk => { stdout += chunk; });
    child.stderr.setEncoding('utf8').on('data', chunk => { stderr += chunk; });
    const code = await new Promise<number | null>((resolve, reject) => {
      child.once('error', reject);
      child.once('close', resolve);
    });
    return { code, stdout, stderr, output: stdout + stderr };
  }
  async start(waitForAssistance = true) {
    const port = await freePort();
    this.process = spawn(e2eExecutable('ooo-splat-e2e'), [], {
      cwd: workspace, windowsHide: true, env: {
        ...process.env, OOOSPLAT_E2E_ROOT: this.root, OOOSPLAT_E2E_TOKEN: this.token,
        OOOSPLAT_E2E_CDP_PORT: String(port),
        OOOSPLAT_E2E_KEEP_MISSING_VIDEOS: this.keepMissingVideos ? '1' : '0',
        TEMP: path.join(this.root, 'temp'), TMP: path.join(this.root, 'temp'),
        WEBVIEW2_USER_DATA_FOLDER: path.join(this.root, 'webview'),
        WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port} --remote-debugging-address=127.0.0.1 --disable-background-networking`,
      }, stdio: ['ignore', 'pipe', 'pipe'],
    });
    await writeFile(path.join(this.root, 'connection.json'), JSON.stringify({ port, pid: this.process.pid }));
    this.process.stdout?.on('data', chunk => { this.output = (this.output + chunk).slice(-131072); });
    this.process.stderr?.on('data', chunk => { this.output = (this.output + chunk).slice(-131072); });
    this.process.on('error', error => { this.output += error.stack; });
    await expect.poll(async () => {
      if (this.process?.exitCode != null) throw new Error(`E2E application exited ${this.process.exitCode}: ${this.output}`);
      try { return (await fetch(`http://127.0.0.1:${port}/json/version`, { signal: AbortSignal.timeout(1000) })).ok; } catch { return false; }
    }, { timeout: 60_000, message: 'Test WebView2 must expose its local CDP endpoint' }).toBe(true);
    // Keep the default context settings owned by the real WebView2 window.
    this.browser = await this.playwright.connectOverCDP(`http://127.0.0.1:${port}`, { noDefaults: true });
    await expect.poll(() => this.browser!.contexts()[0]?.pages().length ?? 0).toBeGreaterThan(0);
    this.page = this.browser.contexts()[0].pages()[0];
    await this.page.waitForURL('http://127.0.0.1:1429/**');
    await this.page.waitForLoadState('domcontentloaded');
    await expect(this.page.locator('.quality-option')).toHaveCount(3);
    const initialLocale = await this.page.evaluate(() => {
      try {
        const saved = localStorage.getItem('ooo-splat-language');
        if (saved === 'zh-CN' || saved === 'en') return saved;
      } catch { /* Use the system language when storage is unavailable. */ }
      return navigator.language.toLowerCase().startsWith('zh') ? 'zh-CN' : 'en';
    });
    const html = this.page.locator('html');
    // The static page starts in zh-CN. Wait for the language provider before deciding whether to switch.
    await expect(html).toHaveAttribute('lang', initialLocale);
    if (initialLocale === 'en') await this.page.locator('.language-action').click();
    await expect(html).toHaveAttribute('lang', 'zh-CN');
    await expect(this.page.locator('.engine-summary[data-engines-ready="true"]')).toBeVisible();
    await expect(this.page.locator('.workspace[data-history-ready="true"]')).toBeVisible();
    // Core-engine readiness no longer waits for the optional calculation.
    // Scenarios which verify actual assisted generation explicitly wait for
    // its independent hardware card, except the intentional stalled probe.
    if (waitForAssistance && this.geometryAvailable) {
      await expect(this.page.locator('.generation-hardware').first()).toContainText(/深度与法线辅助(?:可用|不可用|检测超时)/, {timeout:30_000});
    }
    await this.installDialogBridge();
  }
  async installDialogBridge() {
    await this.page.waitForFunction(() => typeof (window as any).__TAURI_INTERNALS__?.invoke === 'function');
    await this.page.evaluate(() => {
      (window as any).__e2eDialogResults ??= [];

    });
  }
  async snapshot(): Promise<Snapshot> {
    return this.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('e2e_snapshot'));
  }
  async release(gate: string) {
    const task=this.task(await this.snapshot());
    await this.page.evaluate(args => (window as any).__TAURI_INTERNALS__.invoke('e2e_release', args), {gate,taskId:task.task_id,runId:task.run_id});
  }
  async setGeometryAssistance(enabled: boolean) {
    const draft = this.page.locator('.project-row[data-draft-id][aria-pressed="true"]');
    const id = await draft.getAttribute('data-draft-id');
    const control = this.page.getByRole('switch', { name: '深度与法线辅助', exact: true });
    await expect.poll(async () => await control.isEnabled()
      || /深度与法线辅助(?:不可用|检测超时)/.test(await this.page.locator('.generation-hardware').first().innerText()),
      { timeout: 15_000 }).toBe(true);
    if (enabled) await expect(control).toBeEnabled({timeout: 15_000});
    if (await control.getAttribute('aria-checked') !== String(enabled)) {
      await expect(control).toBeEnabled();
      await control.click();
    }
    await expect(control).toHaveAttribute('aria-checked', String(enabled));
    if (id) this.configuredAssistance.add(id);
  }
  private async configureAssistance() {
    const draft = this.page.locator('.project-row[data-draft-id][aria-pressed="true"]');
    const id = await draft.getAttribute('data-draft-id');
    if (id && !this.configuredAssistance.has(id)) {
      // Feature-specific scenarios explicitly opt in through the real UI.
      // Default-value tests bypass this helper to observe an untouched draft.
      await this.setGeometryAssistance(this.geometryAvailable);
    }
  }
  async chooseInputs(indices = [0], configureAssistance = true) {
    const state = await this.snapshot();
    // Native folder pickers cannot return video files. Exercise the actual
    // matching button, adding mixed folders/files in their declared order.
    const batches: { folders: boolean; paths: string[] }[] = [];
    for (const n of indices) {
      const input = state.inputs[n];
      const folders = !/\.(mp4|mov|jpg|jpeg|png)$/i.test(input);
      if (batches.at(-1)?.folders === folders) batches.at(-1)!.paths.push(input);
      else batches.push({ folders, paths: [input] });
    }
    let count = await this.page.locator('.material-item').count();
    for (const batch of batches) {
      await this.page.evaluate(paths => (window as any).__e2eDialogResults.push(paths), batch.paths);
      await this.page.getByRole('button', { name: batch.folders ? '添加文件夹' : '添加文件', exact: true }).click();
      count += batch.paths.length;
      await expect(this.page.locator('.material-item')).toHaveCount(count);
      await expect(this.page.locator('.material-row.checking')).toHaveCount(0);
    }
    if (configureAssistance) await this.configureAssistance();
  }
  async quality(value: 'fast' | 'balanced' | 'high') {
    await this.page.getByRole('radio',{name:new RegExp(`^${{fast:'快速',balanced:'均衡',high:'精细'}[value]}`)}).click();
  }
  gpuSelector() {
    return this.page.getByRole('combobox', { name: '使用显卡', exact: true });
  }
  async selectGpu(deviceId: string) {
    const trigger = this.gpuSelector();
    await expect(trigger).toBeEnabled();
    await trigger.click();
    const menu = this.page.getByRole('listbox', { name: '使用显卡', exact: true });
    await expect(menu).toBeVisible();
    await menu.getByRole('option').and(menu.locator(`[data-device-id="${deviceId}"]`)).click();
    await expect(trigger).toHaveAttribute('data-device-id', deviceId);
    await expect(menu).toHaveCount(0);
  }
  async generate(configureAssistance = true) {
    if (configureAssistance) await this.configureAssistance();
    const draft = this.page.locator('.project-row[data-draft-id][aria-pressed="true"]');
    await expect(draft).toHaveCount(1); this.taskId = (await draft.getAttribute('data-draft-id'))!;
    await this.page.getByRole('button', { name: '开始生成', exact: true }).click();
  }
  async answerReshoot(condition: 'good' | 'appearance' | 'geometry' | 'unsure', camera: 'same' | 'different' | 'unsure' = 'unsure') {
    let dialog = this.page.locator('.preflight-dialog');
    await expect(dialog).toBeVisible();
    await expect(dialog.locator('input[type=radio]:checked')).toHaveCount(0);
    await dialog.locator(`input[value="${condition}"]`).check();
    await dialog.locator('button.primary-action').click();
    await expect(dialog.locator('input[value="same"]')).toBeVisible();
    await expect(dialog.locator('input[type=radio]:checked')).toHaveCount(0);
    await dialog.locator(`input[value="${camera}"]`).check();
    await dialog.locator('button.primary-action').click();
  }
  async waitCompleted(count: number) {
    await expect.poll(async () => (await this.snapshot()).tasks.filter(t => t.status === 'completed').length, { timeout: 60_000 }).toBe(count);
    return this.snapshot();
  }
  async waitTerminal(status = 'completed', taskId?: string) {
    await expect.poll(async () => {
      const snapshot = await this.snapshot();
      return snapshot.tasks.find(t => t.task_id === (taskId ?? this.taskId))?.status;
    }, { timeout: 60_000 }).toMatch(/^(completed|failed|cancelled)$/);
    const snapshot = await this.snapshot();
    expect(this.task(snapshot, taskId ?? this.taskId), 'Actual terminal task, including its durable error').toMatchObject({status});
    return snapshot;
  }
  task(snapshot: Snapshot, id = this.taskId) { const task = snapshot.tasks.find(t => t.task_id === id); if (!task) throw new Error(`Missing task ${id}`); return task; }
  project(snapshot: Snapshot, id = this.taskId) { const project = snapshot.projects.find(p => p.taskId === id); if (!project) throw new Error(`Missing project for ${id}`); return project; }
  async reference(previousTaskId?: string): Promise<TaskRef> {
    await expect.poll(async () => { const s = await this.snapshot(); return !!this.taskId && this.taskId !== previousTaskId && !!s.tasks.find(t => t.task_id === this.taskId)?.run_id; }).toBe(true);
    const task = this.task(await this.snapshot()); return { taskId: task.task_id, runId: task.run_id };
  }
  async selectTask(id = this.taskId) {
    const row = this.page.locator(`.project-row[data-task-id="${id}"], .project-row[data-draft-id="${id}"]`);
    await expect(row).toHaveCount(1); await row.click(); await expect(row).toHaveAttribute('aria-pressed', 'true');
  }
  async reshoot(id = this.taskId) {
    const {criticalHashes,json}=await import('./lifecycle');
    const parent=this.project(await this.snapshot(),id);
    await expect.poll(async()=>(await json(path.join(parent.path,'work/publish-transaction.json'))).phase).toBe('reconciled');
    const hashes=await criticalHashes(parent.path);
    if(this.ancestors.has(parent.path))expect(hashes).toEqual(this.ancestors.get(parent.path));else this.ancestors.set(parent.path,hashes);
    await this.selectTask(id);await this.page.locator(`.project-row[data-task-id="${id}"], .project-row[data-draft-id="${id}"]`).getByRole('button', { name: '补拍', exact: true }).click();
  }
  async continueTask(id = this.taskId):Promise<TaskRef> {
    const previous=this.task(await this.snapshot(),id);
    await this.selectTask(id);await this.page.getByRole('region', { name: '任务详情', exact: true }).getByRole('button', { name: '继续生成', exact: true }).click();
    await expect.poll(async()=>{const current=this.task(await this.snapshot(),id);return current.run_id!==previous.run_id||current.status==='completed';}, {message:'Continuation must be admitted before waiting for its terminal result'}).toBe(true);
    const current=this.task(await this.snapshot(),id);return {taskId:id,runId:current.run_id};
  }
  async cancelTask(id = this.taskId) { await this.selectTask(id); await this.page.getByRole('button', { name: '取消任务并终止所有进程', exact: true }).click(); }
  async waitHit(ruleId: string): Promise<Hit> {
    await expect.poll(async () => (await this.snapshot()).lifecycle.hits.some(h => h.ruleId === ruleId && h.disposition === 'pending')).toBe(true);
    const snapshot=await this.snapshot(),hit=snapshot.lifecycle.hits.find(h => h.ruleId === ruleId && h.disposition === 'pending')!;
    await writeFile(path.join(this.root,`boundary-${hit.id.replace(/[^a-zA-Z0-9-]/g,'_')}.json`),JSON.stringify(snapshot,null,2));
    return hit;
  }
  async releaseHit(hit: Hit) { await this.page.evaluate(h => (window as any).__TAURI_INTERNALS__.invoke('e2e_release_hit', {hitId:h.id,taskId:h.scope.taskId,runId:h.scope.runId}),hit); }
  async crash() {
    const child = this.process;
    if (!child || child.exitCode != null) throw new Error('No owned live application to crash');
    await writeFile(path.join(this.root, `app-output-${child.pid}.log`), this.output);
    const exited = new Promise<void>(resolve => child.once('exit', () => resolve()));
    child.kill('SIGKILL'); await exited; this.process = null;
    await this.browser?.close().catch(() => {}); this.browser = null;
  }
  async stop() {
    await writeFile(path.join(this.root, 'app-output.log'), this.output);
    if (this.browser) { await this.browser.close().catch(() => {}); this.browser = null; }
    const child = this.process;
    if (child && child.exitCode == null) {
      const exited = new Promise<void>(resolve => child.once('exit', () => resolve()));
      child.kill();
      await Promise.race([exited, new Promise<never>((_, reject) => {
        const timer = setTimeout(() => reject(new Error(`E2E-owned app ${child.pid} did not stop`)), 5000); timer.unref();
      })]);
    }
    this.process = null;
  }
}
export const test = base.extend<{ app: NativeApp; scenario: Scenario; keepMissingVideos: boolean; startClosed: boolean }>({
  scenario: [{ name: 'ordinary', inputs: [{ name: 'photos', kind: 'images' }] }, { option: true }],
  keepMissingVideos: [false, { option: true }],
  startClosed: [false, { option: true }],
  app: async ({ playwright, scenario, keepMissingVideos, startClosed }, use, info) => {
    test.skip(process.platform !== 'win32', 'Native E2E requires Windows WebView2');
    const token = randomUUID();
    const root = path.join(workspace, '.cache/e2e/runs', `${info.workerIndex}-${token}`);
    await mkdir(path.join(root, 'temp'), { recursive: true });
    await writeFile(path.join(root, '.owner'), token);
    const bundledRoot = process.env.OOOSPLAT_E2E_BUNDLED_ENGINES_ROOT;
    if (scenario.geometryBundled && bundledRoot) {
      const identity = await stageBundledResources(root, bundledRoot, process.env.OOOSPLAT_E2E_BUNDLED_MANIFEST_SHA256);
      await info.attach('bundled-resource-selection', { body: JSON.stringify({ root, ...identity }), contentType: 'application/json' });
    }
    const { assistanceUnavailable, startupWhileChecking, ...nativeScenario } = scenario;
    await writeFile(path.join(root, 'scenario.json'), JSON.stringify({ ...nativeScenario, allowedOperations: scenario.allowedOperations ?? (scenario.geometry ? [...operations, 'brush:help', 'inference:predict', 'inference:check-predict', ...(scenario.geometryBundled ? ['inference:probe', 'inference:check-probe'] : []), 'colmap:image_undistorter', ...(scenario.geometryCompute ? ['geometry:free_space', 'geometry:votes', 'geometry:check-pair'] : [])] : operations) }, null, 2));
    const app = new NativeApp(root, token, playwright.chromium, Boolean(scenario.geometry && !assistanceUnavailable), keepMissingVideos);
    try {
      if (!startClosed) await app.start(!startupWhileChecking);
      await use(app);
    } finally {
      if (app.browser) {
        await info.attach('actual-execution', { body: JSON.stringify(await app.snapshot().catch(() => null), null, 2), contentType: 'application/json' });
        if (info.status !== info.expectedStatus) await app.page.screenshot({ path: info.outputPath('failure.png') }).catch(() => {});
      }
      await app.stop();
      if(app.ancestors.size){
        const {criticalHashes}=await import('./lifecycle');
        const evidence=[];
        for(const [directory,before] of app.ancestors){
          try{const after=await criticalHashes(directory);evidence.push({directory,before,after,unchanged:JSON.stringify(before)===JSON.stringify(after)});}
          catch(error){evidence.push({directory,before,error:String(error),unchanged:false});}
        }
        await writeFile(path.join(root,'ancestor-checks.json'),JSON.stringify(evidence,null,2));
        await info.attach('ancestor-checks',{body:JSON.stringify(evidence,null,2),contentType:'application/json'});
        expect(evidence.filter(item=>!item.unchanged),'Every protected ancestor must remain unchanged, including after a failed child').toEqual([]);
      }
      if (info.status === info.expectedStatus && await readFile(path.join(root, '.owner'), 'utf8') === token) {
        // This exact owned, per-test WebView cache is disposable. Failed cases
        // and their source fixtures remain intact for diagnosis.
        await rm(path.join(root, 'webview'), { recursive: true, force: true, maxRetries: 3 }).catch(() => {});
      }
    }
  },
  context: async ({ app }, use) => { await use(app.browser!.contexts()[0]); },
  page: async ({ app }, use) => { await use(app.page); },
});
export { expect };
