import { test, expect, expectStartupCapabilityChecks, type NativeApp, type Snapshot } from '../fixtures/native';
import { flags } from '../expected/recipes';
import { readFile, realpath, rename } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import path from 'node:path';

const photos = { name: 'photos', kind: 'images' as const, width: 256, height: 256, count: 30 };
const sha = (bytes: Buffer) => createHash('sha256').update(bytes).digest('hex');
const base = { inputs: [photos], geometry: true, geometryWebgpu: true, geometryCompute: true };
const operation = (s: Snapshot, name: string) => s.calls.filter(c => c.engine === 'geometry' && c.operation === name);
const training = (s: Snapshot) => s.calls.filter(c => c.engine === 'brush' && c.operation === 'train');
async function generate(app: NativeApp) {
  await app.chooseInputs(); await app.setGeometryAssistance(true); await app.quality('fast'); await app.generate();
}
async function requests(s: Snapshot, name: string) {
  return Promise.all(operation(s, name).map(async c => JSON.parse(await readFile(c.args[c.args.indexOf('--geometry-request') + 1], 'utf8'))));
}
function verifyCompleted(app: NativeApp, s: Snapshot) {
  const p = app.project(s);
  expect(p.metadata.output.splatCount).toBe(32);
  expect(p.state.brushTraining.oomRetryUsed).toBe(false);
  expect(training(s)).toHaveLength(1);
  expect(p.state.brushTraining.geometry.raw.output.splatCount).toBe(64);
}

test.describe('independent GPU compute worker', () => {
  test.use({scenario: {...base, name:'geometry-compute-success'}});
  test('executes both phases sequentially on the selected device', async ({app}) => {
    // This fixture waits for the independent auxiliary checks at startup.
    const startup = await app.snapshot();
    expect(startup.calls.filter(c=>c.engine==='inference'&&c.operation==='check-predict')).toHaveLength(1);
    expect(operation(startup, 'check-pair')).toHaveLength(1);
    await app.page.locator('.engine-summary').hover();
    const modelHealth=app.page.locator('.engine-diagnostics-panel [aria-label="MoGe-2"]');
    await expect(modelHealth).toBeVisible();
    await expect(modelHealth).not.toContainText('深度与法线辅助');
    await expect(app.page.locator('.generation-hardware')).toContainText('深度与法线辅助可用');
    await app.page.keyboard.press('Escape');
    await generate(app); const s=await app.waitTerminal();
    verifyCompleted(app,s);
    const free=operation(s,'free_space'), votes=operation(s,'votes');
    expect(free).toHaveLength(1); expect(votes).toHaveLength(1);
    expect(s.calls.find(c=>c.operation==='predict')!.sequence).toBeLessThan(free[0].sequence);
    const admission = operation(s, 'check-pair');
    expect(admission).toHaveLength(1);
    expect(s.calls.filter(c=>c.engine==='inference'&&c.operation==='check-predict')).toHaveLength(1);
    expect(admission[0].capabilityRequest.map((r:any)=>r.operation.kind)).toEqual(['freeSpace','votes']);
    expect(free[0].sequence).toBeLessThan(training(s)[0].sequence);
    expect(training(s)[0].sequence).toBeLessThan(votes[0].sequence);
    const req=(await requests(s,'free_space'))[0];
    expect(req.device).toMatchObject({name:'E2E GPU 0',backend:'Vulkan'});
    expect(req.budgetBytes).toBe(256*1024*1024);
    const p=app.project(s);
    expect(p.state.baPolicyVersion).toBe(5);
    const mappers = s.calls.filter(c => c.engine === 'colmap' && c.operation === 'mapper');
    const facts = app.task(s).runs.at(-1).run_observations;
    expect(facts).toMatchObject({
      geometryMode: 'full', inference: {backend:'webgpu',executions:1},
      freeSpace:{backend:'webgpu',executions:1}, brushStarts:1, oomRetryStarts:0,
      sfm:{mapperStarts:mappers.length,lastMapper:{globalFramesRatio:1.30,globalPointsRatio:1.30}},
    });
    expect(JSON.stringify(facts)).not.toMatch(/threshold|votes|removed|pciBusId|sha256|E2E GPU/i);
    expect(mappers.length).toBeGreaterThan(0);
    for (const call of mappers) {
      expect(flags(call.args)).toMatchObject({
        '--Mapper.ba_global_frames_ratio': '1.30',
        '--Mapper.ba_global_points_ratio': '1.30',
      });
    }
    expect(req.policy).toBe('bounded64V2');
    expect((await requests(s,'votes'))[0].policy).toBe(req.policy);
    expect(p.state.generationPolicy.geometryViewPolicy).toBe(req.policy);
    expect(p.state.brushTraining.geometry.prepared).toMatchObject({
      viewPolicy: req.policy, candidateIdentity: expect.stringMatching(/^[0-9a-f]{64}$/),
    });
    const receiptDir = path.dirname(path.join(p.path, p.state.brushTraining.geometry.raw.relativePath));
    const savedVotes = JSON.parse(await readFile(path.join(receiptDir, 'vote-receipt.json'), 'utf8'));
    expect(savedVotes).toMatchObject({
      version: 2, candidate_identity: expect.stringMatching(/^[0-9a-f]{64}$/),
    });
    expect(JSON.stringify(p.state)).not.toContain('pciBusId');
    const log=await readFile(path.join(p.path,'logs/geometry.log'),'utf8');
    expect(log).toContain('free_space backend=webgpu');
    expect(log).toContain('votes backend=webgpu');
  });
});

test.describe('manual one-vote preview', () => {
  test.use({ scenario: { ...base, name: 'geometry-one-vote-preview', inputs: [{ ...photos, count: 70 }] } });
  test('replays saved votes without depths, preserves manual edits and exports without retraining', async ({ app }) => {
    await generate(app);
    const snapshot = await app.waitTerminal();
    const project = app.project(snapshot), id = app.task(snapshot).project_id;
    const transaction = JSON.parse(await readFile(path.join(project.path, 'work/publish-transaction.json'), 'utf8'));
    const g = transaction.identity.geometry;
    expect(g).toMatchObject({ version: 2, defaultThreshold: 2 });
    const votes = await readFile(path.join(project.path, g.votesPath));
    expect(votes.length).toBe(g.rawCount * 9);
    expect(createHash('sha256').update(votes).digest('hex')).toBe(g.votesSha256);
    const expected = new Uint8Array(Math.ceil(g.rawCount / 8));
    let removed = 0, manualIndex = -1;
    for (let i = 0; i < g.rawCount; i++) {
      if (votes.readUInt32LE(i * 9) > 0 && votes.readUInt32LE(i * 9 + 4) === 0) {
        expected[i >> 3] |= 1 << (i & 7);
        removed++;
      } else manualIndex = i;
    }
    expect(removed).toBeGreaterThan(0);
    expect(manualIndex).toBeGreaterThanOrEqual(0);
    const [request] = await requests(snapshot, 'votes');
    expect(request.views.length).toBeGreaterThan(64);
    // Make an accidental omitted-view/depth replay fail even on a machine with no worker.
    // Both rename targets belong to this unique Playwright scenario, never a user project.
    const depths = await realpath(path.resolve(project.path, request.datasetRelative, 'depths'));
    const relative = path.relative(await realpath(app.root), depths);
    expect(relative && !relative.startsWith('..') && !path.isAbsolute(relative)).toBe(true);
    const offline = depths + '.offline-preview-test';
    await rename(depths, offline);
    try {
      const before = await readFile(path.join(project.path, 'project.json'));
      const trial = await app.page.evaluate(async ({projectId, selection}) => {
        const invoke = (window as any).__TAURI_INTERNALS__.invoke;
        const p = await invoke('prepare_gaussian_preview', { projectId });
        // A model preview owns the optional-probe exclusion until release,
        // even if a delayed UI request explicitly asks for a fresh check.
        const capabilityDuringPreview = await invoke('check_geometry_capability', { selection, normalsOnly:false, refresh:true });
        const mask = async (threshold: number) => Array.from(new Uint8Array(await invoke('read_gaussian_culling_mask',
          { projectId, token: p.culling.token, threshold })));
        const initial = await mask(2), strongest = await mask(1);
        const restored = await mask(2), off = await mask(p.culling.maximumThreshold);
        await invoke('release_gaussian_preview', { projectId });
        return { initial, strongest, restored, off, capabilityDuringPreview };
      }, {projectId:id, selection:project.state.resolvedHardware.selection});
      expect(trial.capabilityDuringPreview).toEqual({state:'unavailable',reason:'start',inference:null,compute:null});
      expect(trial.strongest).toEqual(Array.from(expected));
      expect(trial.restored).toEqual(trial.initial);
      expect(trial.off).toEqual(Array(expected.length).fill(0));
      expect(await readFile(path.join(project.path, 'project.json'))).toEqual(before);

      const result = await app.page.evaluate(async ({ projectId, index, bytes }) => {
        const invoke = (window as any).__TAURI_INTERNALS__.invoke;
        const p = await invoke('prepare_gaussian_preview', { projectId });
        const edit = await invoke('begin_gaussian_edit_save', { projectId,
          editState: { crop: null, baseRevision: p.editing.revision, cullingThreshold: 1 } });
        const manual = new Uint8Array(bytes);
        manual[index >> 3] |= 1 << (index & 7);
        await invoke('commit_gaussian_edit_save', manual, { headers: { 'x-ooosplat-edit-id': edit.editId } });
        await invoke('release_gaussian_preview', { projectId });
        const reopened = await invoke('prepare_gaussian_preview', { projectId });
        const reapplied = new Uint8Array(await invoke('read_gaussian_culling_mask', { projectId,
          token: reopened.culling.token, threshold: reopened.editing.cullingThreshold }));
        const exported = await invoke('export_transformed_gaussian', { projectId, transform: reopened.transform,
          editRevision: reopened.editing.revision });
        await invoke('release_gaussian_preview', { projectId });
        return { editing: reopened.editing, mask: Array.from(reapplied), count: exported.splatCount };
      }, { projectId: id, index: manualIndex, bytes: expected.length });
      expect(result.editing).toMatchObject({ cullingThreshold: 1, deletedCount: 1 });
      expect(result.mask).toEqual(Array.from(expected));
      expect(result.count).toBe(g.rawCount - removed - 1);
      expect(createHash('sha256').update(await readFile(path.join(project.path, 'final.ply'))).digest('hex')).toBe(g.filteredSha256);
      expect((await app.snapshot()).calls).toEqual(snapshot.calls);
    } finally {
      await rename(offline, depths);
    }
  });
});

test.describe('geometry compute during warm reshoot',()=>{
  test.use({scenario:{...base,name:'geometry-compute-reshoot',inputs:[photos,{...photos,name:'additional'}]}});
  test('keeps the original model and computes geometry for the adopted derived dataset',async({app})=>{
    await generate(app); const original=await app.waitTerminal();
    const project=app.project(original);
    const files=['project.json','state.json','final.ply'];
    const before=await Promise.all(files.map(n=>readFile(path.join(project.path,n))));
    await app.reshoot(); await app.chooseInputs([1]); await app.setGeometryAssistance(true); await app.generate(); await app.answerReshoot('good','same');
    const s=await app.waitCompleted(2);
    expect(training(s)).toHaveLength(2);
    expect(training(s).at(-1)!.datasetInitFiles).toEqual(['init.ply']);
    expect(operation(s,'free_space')).toHaveLength(2);
    expect(operation(s,'votes')).toHaveLength(2);
    expect(await Promise.all(files.map(n=>readFile(path.join(project.path,n))))).toEqual(before);
  });
});

test.describe('geometry compute publication recovery',()=>{
  test.use({scenario:{...base,name:'geometry-compute-publish',faults:[
    {operation:'publication:prepared',occurrence:1,outcome:'io',gate:'gpu-publish'}
  ]}});
  test('does not re-run a sealed geometry result or training when publication is recovered',async({app})=>{
    await generate(app);
    await expect.poll(async()=> (await app.snapshot()).pending).toContain('gpu-publish');
    const before=await app.snapshot();
    expect(operation(before,'votes')).toHaveLength(1);
    await app.release('gpu-publish'); await app.waitTerminal('failed');
    await app.stop(); await app.start();
    const restarted=await app.snapshot();
    expectStartupCapabilityChecks(before,restarted,['brush:help','inference:check-predict','geometry:check-pair']);
    let s=restarted;
    if(app.task(s).status!=='completed'){await app.continueTask();s=await app.waitTerminal();}
    verifyCompleted(app,s);
    expect(s.calls.filter(c=>c.engine!=='publication')).toEqual(restarted.calls.filter(c=>c.engine!=='publication'));
  });
});

test.describe('geometry runtime allocation failure', () => {
  test.use({scenario:{...base,name:'geometry-compute-oom',faults:[{
    operation:'geometry:free_space', occurrence:1, outcome:'geometry_oom',
  }]}});
  test('disables optional geometry once without retrying compute or consuming training retries', async ({app})=>{
    await app.chooseInputs(); await app.setGeometryAssistance(true); await app.quality('fast');
    const retry=app.page.locator('.planner-switch:not(.geometry-assistance-switch)');
    if (await retry.getAttribute('aria-checked')==='true') await retry.click();
    await expect(retry).toHaveAttribute('aria-checked','false');
    await app.generate(); const s=await app.waitTerminal();
    expect(training(s)).toHaveLength(1);
    const p=app.project(s);
    const free=operation(s,'free_space');
    expect(free).toHaveLength(1);
    const requestPath=free[0].args[free[0].args.indexOf('--geometry-request')+1];
    const archiveId=p.state.brushTraining.geometry.rgbFallback.isolation.archiveId;
    const archived=path.join(p.path,'work/geometry-archive',archiveId,'geometry-compute',path.basename(path.dirname(requestPath)),path.basename(requestPath));
    expect(JSON.parse(await readFile(archived,'utf8')).budgetBytes).toBe(256*1024*1024);
    await expect(readFile(requestPath)).rejects.toMatchObject({code:'ENOENT'});
    expect(p.state.generationPolicy.autoRetryEnabled).toBe(false);
    expect(p.state.brushTraining.oomRetryUsed).toBe(false);
    expect(p.state.brushTraining.geometry.rgbFallback.failure.kind).toBe('geometry_compute_failed');
    expect(flags(training(s)[0].args)['--geometry-supervision']).toBe('off');
    expect(operation(s,'votes')).toHaveLength(0);
    expect(p.metadata.output.splatCount).toBe(64);
    expect(app.task(s).result.warning).toContain('深度与法线辅助未能正常运行');
  });
});

test.describe('geometry compatibility fallback', () => {
  test.use({scenario:{...base,name:'geometry-compute-incompatible',faults:[
    {operation:'geometry:votes',occurrence:1,outcome:'geometry_incompatible'}
  ]}});
  test('publishes the trusted raw result without restarting training or CPU votes',async({app})=>{
    await generate(app); const s=await app.waitTerminal();
    expect(training(s)).toHaveLength(1);
    expect(operation(s,'votes')).toHaveLength(1);
    const p=app.project(s);
    expect(p.metadata.output.splatCount).toBe(64);
    expect(p.state.brushTraining.geometry.effective.postCull).toBe(true);
    expect(p.state.brushTraining.geometry.raw.output.splatCount).toBe(64);
    const tx=JSON.parse(await readFile(path.join(p.path,'work/publish-transaction.json'),'utf8'));
    expect(tx.identity.geometry).toBeUndefined();
    expect(tx.identity.geometrySkipReceipt).toMatch(/^[a-f0-9]{64}$/);
    expect(sha(await readFile(path.join(p.path,'final.ply')))).toBe(p.state.brushTraining.geometry.raw.sha256);
    expect(app.task(s).result.warning).toContain('浮点剔除未能完成，本次已保留原训练结果。');
    const culling=await app.page.evaluate(async projectId=>{
      const invoke=(window as any).__TAURI_INTERNALS__.invoke;
      const preview=await invoke('prepare_gaussian_preview',{projectId});
      await invoke('release_gaussian_preview',{projectId});
      return preview.culling ?? null;
    },app.task(s).project_id);
    expect(culling).toBeNull();
    expect((await app.snapshot()).calls).toEqual(s.calls);
  });
});

test.describe('geometry failure and continuation', () => {
  test.use({scenario:{...base,name:'geometry-compute-crash',faults:[
    {operation:'geometry:votes',occurrence:1,outcome:'crash'},
    {operation:'publication:committed',occurrence:1,outcome:'io'}
  ]}});
  test('records the vote crash and restores the raw publication warning after restart',async({app})=>{
    await generate(app); const failed=await app.waitTerminal('failed');
    expect(training(failed)).toHaveLength(1);
    expect(operation(failed,'votes')).toHaveLength(1);
    const before=app.project(failed).state.brushTraining.geometry.raw;
    await app.stop(); await app.start();
    let s=await app.snapshot();
    if(app.task(s).status!=='completed'){await app.continueTask();s=await app.waitTerminal();}
    expect(training(s)).toHaveLength(1);
    expect(app.project(s).metadata.output.splatCount).toBe(64);
    expect(operation(s,'free_space')).toHaveLength(1);
    expect(operation(s,'votes')).toHaveLength(1);
    expect(app.project(s).state.brushTraining.geometry.raw.sha256).toBe(before.sha256);
    expect(app.task(s).result.warning).toContain('浮点剔除未能完成，本次已保留原训练结果。');
  });
});

test.describe('geometry cancellation before training', () => {
  test.use({scenario:{...base,name:'geometry-compute-cancel',faults:[
    {operation:'geometry:free_space',occurrence:1,outcome:'success',gate:'free-compute'}
  ]}});
  test('keeps valid MoGe results and executes only missing geometry after continue',async({app})=>{
    await generate(app);
    await expect.poll(async()=> (await app.snapshot()).pending).toContain('free-compute');
    await app.cancelTask(); const cancelled=await app.waitTerminal('cancelled');
    expect(training(cancelled)).toHaveLength(0);
    await app.continueTask(); const s=await app.waitTerminal();
    verifyCompleted(app,s);
    expect(s.calls.filter(c=>c.operation==='predict')).toHaveLength(1);
    expect(operation(s,'free_space')).toHaveLength(2);
    const runs = app.task(s).runs;
    expect(runs.at(-2).run_observations.inference.executions).toBe(1);
    expect(runs.at(-1).run_observations.inference).toMatchObject({
      executions: 0, reused: 1, backend: null, elapsedMs: null,
    });
    expect(runs.at(-1).run_observations.freeSpace).toMatchObject({ executions: 1, backend: 'webgpu' });
  });
});

test.describe('alpha restriction',()=>{
  test.use({scenario:{...base,name:'geometry-compute-alpha',startupWhileChecking:true,
    inputs:[{...photos,alpha:true,transparent:true}],
    barriers:[{id:'alpha-resource-check',operation:'geometryModelHealth',boundary:'entered'}]}});
  test('does not start either free-space worker for normal-only assistance',async({app})=>{
    const checking=await app.waitHit('alpha-resource-check');
    await app.chooseInputs([0],false);
    const panel=app.page.locator('.generation-hardware');
    await expect(panel).toContainText('正在检查辅助资源');
    await expect(panel).toContainText('当前素材仅使用法线辅助');
    await app.releaseHit(checking);
    await app.setGeometryAssistance(true); await app.quality('fast'); await app.generate(false);
    const s=await app.waitTerminal();
    expect(s.calls.filter(c=>c.engine==='inference'&&c.operation==='check-predict')).toHaveLength(1);
    expect(operation(s,'check-pair')).toHaveLength(0);
    expect(s.calls.filter(c=>c.engine==='geometry'&&!c.operation.startsWith('check-'))).toHaveLength(0);
    expect(s.calls.filter(c=>c.operation==='predict')).toHaveLength(1);
    expect(training(s)).toHaveLength(1);
    expect(app.project(s).state.brushTraining.geometry.effective)
      .toMatchObject({orientation:true,freeSpace:false,depthDistortion:false,postCull:false});
  });
});
