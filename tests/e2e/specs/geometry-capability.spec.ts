import { test, expect, expectNoAssistanceWork, expectStartupCapabilityChecks, type Call, type NativeApp } from '../fixtures/native';
import { flags } from '../expected/recipes';
import type { GenerationInputs, InputsInspection, MaterialInput } from '../../../src/types/inputs';
import type { GenerationPolicy } from '../../../src/types/pipeline';
import type { StartReceipt } from '../../../src/types/tasks';
import path from 'node:path';
import { expandStep, expectCollapsedSteps, expectTaskConfiguration, runSteps } from './desktop-projects';

const photos = { name:'photos', kind:'images' as const, count:30, width:128, height:96 };
const base = { inputs:[photos], geometry:true, geometryWebgpu:true, geometryCompute:true };
const status = (app: NativeApp) => app.page.locator('.generation-hardware');
const selector = (app: NativeApp) => app.gpuSelector();
const toggle = (app: NativeApp) => app.page.getByRole('switch', { name:'深度与法线辅助', exact:true });
const startGeneration = (app: NativeApp) => app.page.getByRole('button', { name:'开始生成', exact:true });
const stalledPhaseMs = (call: Call) => call.finishedAtMs! - call.startedAtMs!;


test.describe('independent model resource check', () => {
  test.use({ scenario: { ...base, name: 'capability-resource-pending', startupWhileChecking: true,
    barriers: [{ id: 'model-check', operation: 'geometryModelHealth', boundary: 'entered' }] } });
  test('completes ordinary COLMAP and Brush while auxiliary resource verification is blocked', async ({ app }, info) => {
    const hit = await app.waitHit('model-check');
    const observedBlockedAt = performance.now();
    expect(hit).toMatchObject({ occurrence: 1, scope: { taskId: null, runId: null }, evidence: { refresh: false } });
    await app.chooseInputs([0], false);
    const engine = app.page.locator('.engine-summary');
    await expect(engine).toHaveAccessibleName('引擎就绪');
    await expect(engine).toHaveAttribute('data-engines-ready', 'true');
    await expect(status(app)).toContainText('运行时确认');
    await expect(status(app).locator('[data-geometry-stage]')).toHaveCount(0);
    await expect(toggle(app)).toBeEnabled();
    await expect(toggle(app)).toHaveAttribute('aria-checked','false');
    expectNoAssistanceWork(await app.snapshot());
    await expect(startGeneration(app)).toBeEnabled();
    await app.generate(false);
    const done = await app.waitTerminal();
    expect(done.lifecycle.hits.find(item => item.id === hit.id)?.disposition).toBe('pending');
    const calls = done.calls.filter(call => call.scope?.taskId === app.taskId);
    expect(calls.some(call => call.engine === 'colmap' && call.operation === 'feature_extractor' && call.outcome === 'success')).toBe(true);
    expect(calls.filter(call => call.engine === 'brush' && call.operation === 'train').map(call => call.outcome)).toEqual(['success']);
    expect(done.calls.filter(call => call.engine === 'inference' || call.engine === 'geometry')).toHaveLength(0);
    expect(app.project(done).state.generationPolicy.geometryAssistanceEnabled).toBe(false);
    const stillBlocked = (await app.snapshot()).lifecycle.hits.find(item => item.id === hit.id);
    expect(stillBlocked?.disposition).toBe('pending');
    await info.attach('resource-check-hold', { contentType:'application/json', body:JSON.stringify({
      hitId:hit.id, taskId:app.taskId, terminal:'completed', observedBlockedMs:performance.now()-observedBlockedAt,
    }) });
    await app.releaseHit(hit);
    await expect.poll(async () => (await app.snapshot()).lifecycle.hits.find(item => item.id === hit.id)?.disposition).toBe('released');
  });
});

test.describe('device compatibility hints',()=>{
  test.use({scenario:{...base,name:'capability-multigpu',multipleGpus:true}});
  test('binds both statuses to the selected card, uses only cached inventory and keeps draft choices independent',async({app},info)=>{
    await app.chooseInputs();
    await expect(selector(app)).toHaveAttribute('data-device-id','e2e-gpu-0');
    await expect(status(app)).toContainText('预计支持 GPU 加速');
    await expect(status(app).locator('.acceleration-status').first()).toContainText('E2E GPU 0');
    await selector(app).scrollIntoViewIfNeeded();
    const panelBefore = await status(app).boundingBox();
    await selector(app).click();
    const menu = app.page.getByRole('listbox', { name:'使用显卡', exact:true });
    await expect(menu.getByRole('option')).toHaveCount(2);
    await expect(menu.getByRole('option').first()).toHaveAttribute('aria-selected','true');
    const panelAfter = await status(app).boundingBox();
    expect(panelAfter?.width).toBe(panelBefore?.width);
    expect(panelAfter?.height).toBe(panelBefore?.height);
    expect(await menu.evaluate(element => {
      const box=element.getBoundingClientRect();
      return getComputedStyle(element).position==='fixed' && box.left>=0 && box.top>=0 && box.right<=innerWidth && box.bottom<=innerHeight;
    })).toBe(true);
    await info.attach('hardware-menu', {body:await app.page.screenshot(),contentType:'image/png'});
    await selector(app).press('Escape');
    await expect(menu).toHaveCount(0);
    const first = await app.page.locator('.project-row[data-draft-id][aria-pressed=true]').getAttribute('data-draft-id');
    await app.selectGpu('e2e-gpu-1');
    await expect(status(app)).toContainText('预计支持 GPU 加速');
    await app.setGeometryAssistance(true);
    await expect(status(app).locator('.acceleration-status').first()).toContainText('E2E GPU 1');
    const before = await app.snapshot();
    expectNoAssistanceWork(before);
    await app.page.locator('.projects-pane .new-task-group .group-add-action').click();
    await expect(selector(app)).toHaveAttribute('data-device-id','e2e-gpu-0');
    await expect(toggle(app)).toHaveAttribute('aria-checked','false');
    await expect(status(app)).toContainText('预计支持 GPU 加速');
    await app.page.locator(`.project-row[data-draft-id="${first}"]`).click();
    await expect(selector(app)).toHaveAttribute('data-device-id','e2e-gpu-1');
    await expect(toggle(app)).toHaveAttribute('aria-checked','true');
    await expect(status(app)).toContainText('预计支持 GPU 加速');
    expect((await app.snapshot()).calls).toEqual(before.calls);
    await app.quality('fast'); await app.generate();
    const done=await app.waitTerminal();
    const train=done.calls.find(c=>c.operation==='train')!;
    expect(Object.fromEntries(train.environment).CUBECL_WGPU_DEFAULT_DEVICE).toBe('DiscreteGpu(1)');
    expect(app.project(done).state.brushTraining.geometry.device.kind).toBe('cpu');
    expect(app.project(done).state.brushTraining.geometry.computeBackend).toBe('webgpu');
    expect(app.project(done).state.resolvedHardware.colmapGpuIndex).toBe(1);
  });
});

test.describe('hardware panel presentation',()=>{
  test.use({scenario:{...base,name:'capability-panel',geometryWebgpu:false,geometryCompute:false}});
  test('keeps the approved CPU message and responsive two-status layout in both languages and themes',async({app})=>{
    await app.chooseInputs();
    const panel=status(app);
    const checkLayout=async(width:number,stacked:boolean)=>{
      const observed=await panel.evaluate((element,width)=>{
        const original=element.style.cssText;
        element.style.width=`${width}px`;
        try {
          const cards=[...element.querySelectorAll<HTMLElement>('.acceleration-status')];
          const [left,right]=cards.map(card=>card.getBoundingClientRect());
          const trigger=element.querySelector<HTMLElement>('.generation-gpu-trigger')!;
          const label=element.querySelector('label')!.getBoundingClientRect();
          const triggerStyle=getComputedStyle(trigger);
          return {stacked:right.top>=left.bottom-1,aligned:Math.abs(right.top-left.top)<2 && right.left>=left.right-1,
            fits:cards.every(card=>card.scrollWidth<=card.clientWidth+2),labelAbove:label.bottom<=trigger.getBoundingClientRect().top,
            border:triggerStyle.borderTopWidth,background:triggerStyle.backgroundColor,
            panelColor:getComputedStyle(element.closest('.control-pane')!).backgroundColor};
        } finally {element.style.cssText=original;}
      },width);
      expect(observed.stacked).toBe(stacked);
      if(!stacked)expect(observed.aligned).toBe(true);
      expect(observed.fits).toBe(true);
      expect(observed.labelAbove).toBe(true);
      expect(observed.border).toBe('0px');
      expect(observed.background).toBe('rgba(0, 0, 0, 0)');
      return observed.panelColor;
    };
    let lightColor='';
    for(const theme of ['light','dark'] as const){
      await app.page.locator('.settings-action:not(.language-action):not(.update-notice-action)').first().click();
      await app.page.locator('#settings-appearance').selectOption(theme);
      await expect(app.page.locator('html')).toHaveAttribute('data-theme',theme);
      await app.page.locator('.settings-heading button').click();
      await expect(panel).toContainText('CPU 可用');
      await expect(app.page.locator('.generation-hardware-heading')).toHaveText('硬件');
      const color=await checkLayout(560,false);
      await checkLayout(320,true);
      if(theme==='light')lightColor=color;else expect(color).not.toBe(lightColor);
      await app.page.locator('.language-action').click();
      await expect(app.page.getByRole('combobox',{name:'GPU to use',exact:true})).toBeVisible();
      await expect(app.page.locator('.generation-hardware-heading')).toHaveText('Hardware');
      await expect(panel).toContainText('CPU available');
      await checkLayout(560,false);await checkLayout(320,true);
      await app.page.locator('.language-action').click();
    }
  });
});

test.describe('preflight backend selection',()=>{
  test.use({scenario:{...base,name:'capability-compute-cpu',faults:[
    {operation:'geometry:check-pair',occurrence:1,outcome:'geometry_incompatible'},
  ]}});
  test('qualifies the CPU geometry reference once, then never retries GPU computation in the task',async({app})=>{
    await app.chooseInputs();
    await expect(status(app)).toContainText('预计支持 GPU 加速');
    expectNoAssistanceWork(await app.snapshot());
    await app.setGeometryAssistance(true);
    await app.generate();const done=await app.waitTerminal();
    expect(app.project(done).state.brushTraining.geometry.computeBackend).toBe('cpu');
    expect(done.calls.filter(c=>c.operation==='check-pair')).toHaveLength(1);
    expect(done.calls.filter(c=>c.engine==='geometry'&&!c.operation.startsWith('check-'))).toHaveLength(0);
    expect(flags(done.calls.find(c=>c.operation==='train')!.args)['--geometry-supervision']).toBe('on');
  });
});

test.describe('preflight unavailable',()=>{
  test.use({scenario:{...base,name:'capability-unavailable',assistanceUnavailable:true,faults:[
    {operation:'inference:check-predict',occurrence:1,outcome:'crash'},
    {operation:'inference:check-predict',occurrence:2,outcome:'crash'},
  ]}});
  test('reports a real admission failure and lets the user explicitly choose ordinary generation',async({app})=>{
    await app.chooseInputs([0],false);
    await app.setGeometryAssistance(true);
    expectNoAssistanceWork(await app.snapshot());
    await app.generate(false);
    await expect(app.page.locator('.detail-error')).toContainText('深度与法线辅助暂不可用');
    await expect(toggle(app)).toBeEnabled();
    await expect(toggle(app)).toHaveAttribute('aria-checked','true');
    await expect(status(app)).toContainText('深度与法线辅助不可用');
    const refused = await app.snapshot();
    expect(refused.tasks).toHaveLength(0);
    expect(refused.calls.filter(c => c.operation === 'check-predict').map(c => c.outcome)).toEqual(['failed','failed']);
    await app.setGeometryAssistance(false);
    await expect(toggle(app)).toBeDisabled();
    await app.generate(false);const done=await app.waitTerminal();
    expect(done.calls.filter(c=>c.operation==='check-predict')).toHaveLength(2);
    expect(done.calls.filter(c=>c.operation==='predict')).toHaveLength(0);
    expect(app.project(done).state.generationPolicy.geometryAssistanceEnabled).toBe(false);
    expect(app.task(done).result.warning??'').not.toContain('深度与法线辅助未能正常运行');
  });
});

test.describe('preflight timeout',()=>{
  test.use({scenario:{...base,name:'capability-timeout',assistanceUnavailable:true,faults:[
    {operation:'inference:check-predict',occurrence:1,outcome:'success',gate:'stalled-gpu-preflight'},
    {operation:'inference:check-predict',occurrence:2,outcome:'success',gate:'stalled-cpu-preflight'},
  ]}});
  test('never starts stalled workers in preview and preserves timeout handling on explicit assisted admission',async({app})=>{
    test.setTimeout(195_000);
    await app.chooseInputs([0],false);
    await app.setGeometryAssistance(true);
    await expect(status(app)).toContainText('预计支持 GPU 加速');
    expectNoAssistanceWork(await app.snapshot());
    await app.generate(false);
    await expect.poll(async()=> (await app.snapshot()).pending).toContain('stalled-gpu-preflight');
    await expect.poll(async()=> (await app.snapshot()).pending, {timeout:75_000}).toContain('stalled-cpu-preflight');
    const fallback = await app.snapshot();
    expect(fallback.calls.filter(c=>c.operation==='check-predict').map(c=>[c.capabilityRequest.device.kind,c.outcome]))
      .toEqual([['webgpu','cancelled'],['cpu','running']]);
    expect(fallback.pending).not.toContain('stalled-gpu-preflight');
    await expect(app.page.locator('.detail-error')).toContainText('深度与法线辅助暂不可用', {timeout:75_000});
    await expect(status(app).locator('[data-geometry-stage]')).toHaveCount(0);
    await expect(toggle(app)).toHaveAttribute('aria-checked','true');
    await expect(startGeneration(app)).toBeDisabled();
    await status(app).getByRole('button', { name: '重新检测', exact: true }).click();
    await expect(status(app)).toContainText('预计支持 GPU 加速');
    await app.setGeometryAssistance(false);
    const before=await app.snapshot();
    expect(before.pending).not.toContain('stalled-gpu-preflight');
    expect(before.pending).not.toContain('stalled-cpu-preflight');
    const checks = before.calls.filter(c=>c.operation==='check-predict');
    expect(checks.map(c=>[c.capabilityRequest.device.kind,c.outcome])).toEqual([['webgpu','cancelled'],['cpu','cancelled']]);
    for (const check of checks) {
      expect(stalledPhaseMs(check)).toBeGreaterThanOrEqual(59_000);
      expect(stalledPhaseMs(check)).toBeLessThan(75_000);
    }
    expect(checks[1].startedAtMs!).toBeGreaterThanOrEqual(checks[0].finishedAtMs!);
    expect(before.calls.filter(c=>c.operation==='check-pair')).toHaveLength(0);
    await expect(startGeneration(app)).toBeEnabled();
    await app.generate(false); const done=await app.waitTerminal();
    expect(done.calls.filter(c=>c.operation==='predict')).toHaveLength(0);
    expect(done.calls.filter(c=>c.operation==='train'&&c.scope?.taskId===app.taskId)).toHaveLength(1);
    expect(done.pending).not.toContain('stalled-gpu-preflight');
    expect(done.pending).not.toContain('stalled-cpu-preflight');
    expect(app.project(done).state.generationPolicy.geometryAssistanceEnabled).toBe(false);

    await app.page.locator('.projects-pane .new-task-group .group-add-action').click();
    await expect(toggle(app)).toBeEnabled();
    await expect(toggle(app)).toHaveAttribute('aria-checked', 'false');
    expect((await app.snapshot()).calls).toEqual(done.calls);
  });
});

test.describe('changing devices during the assistance check', () => {
  test.use({ scenario: { ...base, name: 'capability-feedback-switch', multipleGpus: true, startupWhileChecking: true,
    faults: [
      { operation: 'inference:check-predict', occurrence: 1, outcome: 'success', gate: 'old-gpu' },
      { operation: 'inference:check-predict', occurrence: 2, outcome: 'success', gate: 'new-cpu' },
      { operation: 'geometry:check-pair', occurrence: 1, outcome: 'success', gate: 'new-geometry' },
    ] } });
  test('derives hints from the active card without starting even a transient worker', async ({ app }) => {
    await app.chooseInputs([0], false);
    for (const id of ['e2e-gpu-1','e2e-gpu-0','e2e-gpu-1']) {
      await app.selectGpu(id);
      await expect(status(app)).toContainText('预计支持 GPU 加速');
      await app.setGeometryAssistance(true);
      await app.setGeometryAssistance(false);
      await expect(status(app).locator('[data-geometry-stage]')).toHaveCount(0);
      await expect(startGeneration(app)).toBeEnabled();
      const snapshot = await app.snapshot();
      expectNoAssistanceWork(snapshot);
      expect(snapshot.pending).toHaveLength(0);
    }
  });
});

test.describe('ordinary generation while checking',()=>{
  test.use({scenario:{...base,name:'capability-cancel-on-start',startupWhileChecking:true,faults:[
    {operation:'inference:check-predict',occurrence:1,outcome:'success',gate:'stalled-preflight'},
  ],barriers:[{id:'ordinary-train',operation:'brush:train',boundary:'entered',task:1}]}});
  test('does not claim the auxiliary lane before or after an ordinary task',async({app})=>{
    await app.chooseInputs([0],false);
    await expect(status(app)).toContainText('预计支持 GPU 加速');
    await expect(toggle(app)).toBeEnabled();
    await expect(toggle(app)).toHaveAttribute('aria-checked','false');
    expectNoAssistanceWork(await app.snapshot());
    await expect(startGeneration(app)).toBeEnabled();
    await app.generate(false);
    const hit=await app.waitHit('ordinary-train');
    const during=await app.snapshot();
    expect(hit.scope.taskId).toBe(app.taskId);
    expect(during.pending).not.toContain('stalled-preflight');
    expectNoAssistanceWork(during);
    await app.releaseHit(hit);
    const done=await app.waitTerminal();
    expect(done.calls.filter(c=>c.operation==='predict')).toHaveLength(0);
    expect(app.project(done).state.generationPolicy.geometryAssistanceEnabled).toBe(false);
    await app.page.locator('.projects-pane .new-task-group .group-add-action').click();
    await expect(selector(app)).toHaveAttribute('data-device-id','e2e-gpu-0');
    await expect(toggle(app)).toBeEnabled();
    expectNoAssistanceWork(await app.snapshot());
  });
});

test.describe('cancellation during explicit assistance admission', () => {
  test.use({ scenario: { ...base, name: 'capability-cancel-admission', startupWhileChecking: true,
    barriers: [{ id: 'preview-resource-check', operation: 'geometryModelHealth', boundary: 'entered' }],
    faults: [{ operation: 'inference:check-predict', occurrence: 1, outcome: 'success', gate: 'admission-model' }] } });

  test('cancels a pending assisted submission before any task starts and accepts the next submission', async ({ app }) => {
    // Only the application's background resource IPC is parked. The explicit
    // submission still performs its own real admission and device checks.
    const preview = await app.waitHit('preview-resource-check');
    await app.chooseInputs([0], false);
    const workspaceTaskId = await app.page.locator('.project-row[data-draft-id][aria-pressed="true"]').getAttribute('data-draft-id');
    const materialId = await app.page.locator('.material-item[data-material-id]').getAttribute('data-material-id');
    if (!workspaceTaskId || !materialId) throw new Error('Expected the active draft and its own material');
    const initial = await app.snapshot();
    expect(initial.inputs).toHaveLength(1);
    const material: MaterialInput = { id: materialId, source: { kind: 'imageFolder', path: initial.inputs[0] },
      projection: 'perspective', imageMatchingStrategy: 'exhaustive', confirmedSmallImages: true };
    const generationPolicy: GenerationPolicy = { version: 9, autoRetryEnabled: false, geometryAssistanceEnabled: true,
      frameSamplingRatio: null, frameSamplingFps: null };
    const inputs: GenerationInputs = { mode: 'materials', items: [material] };
    const inspection = await app.page.evaluate(args => (window as any).__TAURI_INTERNALS__.invoke(
      'inspect_material_inputs', args) as Promise<InputsInspection>, { inputs, quality: 'fast', generationPolicy });
    expect(inspection.errors).toEqual({});
    const analyzed = inspection.materials.find(item => item.id === materialId);
    expect(analyzed?.imageSequence?.imageCount).toBe(photos.count);
    expect(analyzed?.identity).toBeTruthy();
    material.identity = analyzed!.identity;

    const args = { inputs, quality: 'fast', projectsRoot: path.join(app.root, 'app-data', 'projects'),
      workspaceTaskId, generationPolicy, sourceProjectId: null, reshootOptions: null,
      gpuSelection: { localDeviceId: 'e2e-gpu-0', deviceKind: 'discreteGpu', selectionConfidence: 'uniqueModel' } };
    const submit = () => app.page.evaluate(async request => {
      try {
        return { receipt: await (window as any).__TAURI_INTERNALS__.invoke('start_gui_inputs', request) as StartReceipt };
      } catch (error) {
        return { error };
      }
    }, args);
    const first = submit();
    await expect.poll(async () => (await app.snapshot()).pending).toContain('admission-model');
    const waiting = await app.snapshot();
    expect(waiting.tasks).toHaveLength(0);
    expect(waiting.projects).toHaveLength(0);
    expect(waiting.calls.filter(c => c.operation === 'check-predict').map(c => [c.capabilityRequest.device.kind, c.outcome]))
      .toEqual([['webgpu', 'running']]);

    await app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('cancel_pipeline'));
    expect(await first).toMatchObject({ error: { code: 'cancelled' } });
    const cancelled = await app.snapshot();
    expect(cancelled.pending).not.toContain('admission-model');
    expect(cancelled.tasks).toHaveLength(0);
    expect(cancelled.projects).toHaveLength(0);
    expect(cancelled.calls.filter(c => c.operation === 'check-predict').map(c => [c.capabilityRequest.device.kind, c.outcome]))
      .toEqual([['webgpu', 'cancelled']]);
    expect(cancelled.calls.filter(c => c.operation !== 'help' && c.operation !== 'check-predict')).toHaveLength(0);

    const next = await submit();
    expect(next).toMatchObject({ receipt: { accepted: true, task_id: workspaceTaskId, run_id: expect.any(String) } });
    app.taskId = workspaceTaskId;
    const done = await app.waitTerminal('completed', workspaceTaskId);
    expect(done.tasks.map(task => [task.task_id, task.run_id, task.status]))
      .toEqual([[workspaceTaskId, next.receipt?.run_id, 'completed']]);
    expect(done.calls.filter(c => c.operation === 'check-predict').map(c => [c.capabilityRequest.device.kind, c.outcome]))
      .toEqual([['webgpu', 'cancelled'], ['webgpu', 'success']]);
    const train = done.calls.filter(c => c.operation === 'train');
    expect(train).toHaveLength(1);
    expect(train[0].scope).toMatchObject({ taskId: workspaceTaskId, runId: next.receipt?.run_id });
    expect(flags(train[0].args)['--geometry-supervision']).toBe('on');
    expect(app.project(done).state.generationPolicy.geometryAssistanceEnabled).toBe(true);
    expect(app.project(done).state.brushTraining.geometry.device.kind).toBe('webgpu');
    expect(done.lifecycle.hits.find(hit => hit.id === preview.id)?.disposition).toBe('pending');
    await app.releaseHit(preview);
  });
});

test.describe('early interruption of a qualified generation',()=>{
  test.use({scenario:{...base,name:'capability-resume',barriers:[
    {id:'before-sfm',operation:'colmap:feature_extractor',boundary:'entered',task:1},
  ]}});
  test('preserves the admitted inference and compute routes before training even after restart',async({app})=>{
    const firstSection=app.page.locator('.control-pane > .pane-header + .form-section');
    await expect(firstSection).toHaveCSS('border-top-color','rgba(0, 0, 0, 0)');
    await expect(firstSection).toHaveCSS('padding-top','20px');
    await app.chooseInputs();await app.setGeometryAssistance(true);await app.generate();await app.waitHit('before-sfm');
    const running=await app.snapshot();
    const route=app.project(running).state.brushTraining.capabilityRoute;
    expect(route).toMatchObject({device:{kind:'webgpu',index:3},compute:'webgpu',selection:{localDeviceId:'e2e-gpu-0'}});
    await app.cancelTask();const cancelled=await app.waitTerminal('cancelled');
    await app.stop();await app.start();
    await expect(app.page.locator('.projects-pane .new-task-group .project-row[data-draft-id]').first()).toHaveAttribute('aria-pressed','true');
    await expect(app.page.locator('.projects-pane .new-task-group .project-row[data-draft-id]').first()).not.toHaveAttribute('data-task-id',app.taskId);
    const restarted=await app.snapshot();
    expectStartupCapabilityChecks(cancelled,restarted);
    await app.continueTask();
    const done=await app.waitTerminal();
    const geometry=app.project(done).state.brushTraining.geometry;
    expect(geometry.device).toEqual(route.device);
    expect(geometry.computeBackend).toBe(route.compute);
    expect(done.calls.filter(c=>c.operation.startsWith('check-'))).toEqual(restarted.calls.filter(c=>c.operation.startsWith('check-')));
    expect(done.calls.filter(c=>c.operation==='predict')).toHaveLength(1);
    await app.selectTask();
    await expect(app.page.locator('.project-detail-stats')).toHaveCSS('border-bottom-color','rgba(0, 0, 0, 0)');
    await expect(app.page.locator('.project-detail-stats + .project-configuration-detail')).toHaveCSS('margin-top','20px');
    await expectCollapsedSteps(app);
    const ref = await app.reference();
    const config = await expectTaskConfiguration(app, ref.taskId, 'photos', 'balanced');
    const assistance = config.getByRole('switch', { name: '深度与法线辅助', exact: true });
    await expect(assistance).toBeDisabled();
    await expect(assistance).toHaveAttribute('aria-checked', 'true');
    await expect(app.page.locator('.shared-task-detail .generation-hardware-section')).toHaveCount(0);
    const training = await expandStep(runSteps(app, ref, 'trainingSplats'));
    await expect(training.locator('.step-notes')).toContainText('E2E GPU 0');
    await expect(training.locator('.step-notes')).toContainText('深度与法线辅助已开启');
    await expect(config.getByRole('combobox', { name: '使用显卡', exact: true })).toHaveCount(0);
    await expect(app.page.locator('.shared-task-detail .generation-hardware-states')).toHaveCount(0);
  });
});
