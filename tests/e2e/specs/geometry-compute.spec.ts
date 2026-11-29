import { test, expect, type NativeApp, type Snapshot } from '../fixtures/native';
import { flags } from '../expected/recipes';
import { readFile, realpath, rename } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import path from 'node:path';

const photos = { name: 'photos', kind: 'images' as const, width: 256, height: 256, count: 30 };
const base = { inputs: [photos], geometry: true, geometryWebgpu: true, geometryCompute: true };
const operation = (s: Snapshot, name: string) => s.calls.filter(c => c.engine === 'geometry' && c.operation === name);
const training = (s: Snapshot) => s.calls.filter(c => c.engine === 'brush' && c.operation === 'train');
async function generate(app: NativeApp) {
  await app.chooseInputs(); await app.quality('fast'); await app.generate();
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
    await generate(app); const s=await app.waitTerminal();
    verifyCompleted(app,s);
    const free=operation(s,'free_space'), votes=operation(s,'votes');
    expect(free).toHaveLength(1); expect(votes).toHaveLength(1);
    expect(s.calls.find(c=>c.engine==='inference')!.sequence).toBeLessThan(free[0].sequence);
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
      const trial = await app.page.evaluate(async projectId => {
        const invoke = (window as any).__TAURI_INTERNALS__.invoke;
        const p = await invoke('prepare_gaussian_preview', { projectId });
        const mask = async (threshold: number) => Array.from(new Uint8Array(await invoke('read_gaussian_culling_mask',
          { projectId, token: p.culling.token, threshold })));
        const initial = await mask(2), strongest = await mask(1);
        const restored = await mask(2), off = await mask(p.culling.maximumThreshold);
        await invoke('release_gaussian_preview', { projectId });
        return { initial, strongest, restored, off };
      }, id);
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
    await app.reshoot(); await app.chooseInputs([1]); await app.generate(); await app.answerReshoot('good','same');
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
    let s=await app.snapshot();
    if(app.task(s).status!=='completed'){await app.continueTask();s=await app.waitTerminal();}
    verifyCompleted(app,s);
    expect(s.calls.filter(c=>c.engine!=='publication')).toEqual(before.calls.filter(c=>c.engine!=='publication'));
  });
});

test.describe('geometry allocation retries', () => {
  test.use({scenario:{...base,name:'geometry-compute-oom',faults:[1,2,3,4].map(occurrence=>({
    operation:'geometry:free_space', occurrence, outcome:'geometry_oom' as const,
  }))}});
  test('halves only the buffer budget, then completes the whole phase on CPU', async ({app})=>{
    await app.chooseInputs(); await app.quality('fast');
    const retry=app.page.locator('.planner-switch:not(.geometry-assistance-switch)');
    if (await retry.getAttribute('aria-checked')==='true') await retry.click();
    await expect(retry).toHaveAttribute('aria-checked','false');
    await app.generate(); const s=await app.waitTerminal();
    verifyCompleted(app,s);
    const reqs=await requests(s,'free_space');
    expect(reqs.map(r=>r.budgetBytes)).toEqual([256,128,64,32].map(M=>M*1024*1024));
    expect(app.task(s).runs.at(-1).run_observations).toMatchObject({
      freeSpace:{backend:'cpu',fallback:'allocation_oom',executions:5}, oomRetryStarts:0,
    });
    expect(new Set(reqs.map(r=>r.jobId)).size).toBe(4);
    for (const req of reqs) {
      expect(req.views).toEqual(reqs[0].views);
      expect(req.operation).toEqual(reqs[0].operation);
    }
    const p=app.project(s);
    expect(p.state.generationPolicy.autoRetryEnabled).toBe(false);
    expect(await readFile(path.join(p.path,'logs/geometry.log'),'utf8')).toContain('free_space backend=cpu reason=AllocationOom');
    expect(operation(s,'votes')).toHaveLength(1);
  });
});

test.describe('geometry compatibility fallback', () => {
  test.use({scenario:{...base,name:'geometry-compute-incompatible',faults:[
    {operation:'geometry:votes',occurrence:1,outcome:'geometry_incompatible'}
  ]}});
  test('falls back without restarting training',async({app})=>{
    await generate(app); const s=await app.waitTerminal();
    verifyCompleted(app,s);
    expect(operation(s,'votes')).toHaveLength(1);
    expect(await readFile(path.join(app.project(s).path,'logs/geometry.log'),'utf8')).toContain('votes backend=cpu reason=AdapterUnavailable');
  });
});

test.describe('geometry failure and continuation', () => {
  test.use({scenario:{...base,name:'geometry-compute-crash',faults:[
    {operation:'geometry:votes',occurrence:1,outcome:'crash'}
  ]}});
  test('does not disguise crashes as compatibility, and resumes the frozen raw model',async({app})=>{
    await generate(app); const failed=await app.waitTerminal('failed');
    expect(training(failed)).toHaveLength(1);
    expect(operation(failed,'votes')).toHaveLength(1);
    const before=app.project(failed).state.brushTraining.geometry.raw;
    await app.stop(); await app.start(); await app.continueTask();
    const s=await app.waitTerminal(); verifyCompleted(app,s);
    expect(operation(s,'free_space')).toHaveLength(1);
    expect(operation(s,'votes')).toHaveLength(2);
    expect(app.project(s).state.brushTraining.geometry.raw.sha256).toBe(before.sha256);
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
    expect(s.calls.filter(c=>c.engine==='inference')).toHaveLength(1);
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
  test.use({scenario:{...base,name:'geometry-compute-alpha',inputs:[{...photos,alpha:true,transparent:true}]}});
  test('does not start either free-space worker for normal-only assistance',async({app})=>{
    await generate(app); const s=await app.waitTerminal();
    expect(s.calls.filter(c=>c.engine==='geometry')).toHaveLength(0);
    expect(s.calls.filter(c=>c.engine==='inference')).toHaveLength(1);
    expect(training(s)).toHaveLength(1);
  });
});
