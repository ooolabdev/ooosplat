import { test, expect, expectStartupCapabilityChecks, type NativeApp } from '../fixtures/native';
import { flags } from '../expected/recipes';

const photos = { name:'photos', kind:'images' as const, count:30, width:128, height:96 };
const base = { inputs:[photos], geometry:true, geometryWebgpu:true, geometryCompute:true };
const status = (app: NativeApp) => app.page.locator('.generation-hardware');
const selector = (app: NativeApp) => app.gpuSelector();
const toggle = (app: NativeApp) => app.page.getByRole('switch', { name:'深度与法线辅助', exact:true });

test.describe('device capability cache',()=>{
  test.use({scenario:{...base,name:'capability-multigpu',multipleGpus:true}});
  test('binds both statuses to the selected card, caches each proof and keeps draft choices independent',async({app},info)=>{
    await app.chooseInputs();
    await expect(selector(app)).toHaveAttribute('data-device-id','e2e-gpu-0');
    await expect(status(app)).toContainText('使用 E2E GPU 0');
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
    await expect(status(app)).toContainText('深度与法线使用 CPU，生成速度较慢');
    await app.setGeometryAssistance(true);
    await expect(status(app).locator('.acceleration-status').first()).toContainText('E2E GPU 1');
    const before = await app.snapshot();
    expect(before.calls.filter(c=>c.operation==='check-predict').map(c=>c.capabilityRequest.device.kind)).toEqual(['webgpu','cpu']);
    expect(before.calls.filter(c=>c.operation==='check-pair')).toHaveLength(2);
    await app.page.locator('.new-task-group .group-add-action').click();
    await expect(selector(app)).toHaveAttribute('data-device-id','e2e-gpu-0');
    await expect(toggle(app)).toHaveAttribute('aria-checked','false');
    await expect(status(app)).toContainText('使用 E2E GPU 0');
    await app.page.locator(`.project-row[data-draft-id="${first}"]`).click();
    await expect(selector(app)).toHaveAttribute('data-device-id','e2e-gpu-1');
    await expect(toggle(app)).toHaveAttribute('aria-checked','true');
    await expect(status(app)).toContainText('深度与法线使用 CPU，生成速度较慢');
    expect((await app.snapshot()).calls.filter(c=>c.operation.startsWith('check-')))
      .toEqual(before.calls.filter(c=>c.operation.startsWith('check-')));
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
      await expect(panel).toContainText('仅可使用 CPU，计算速度较慢');
      await expect(app.page.locator('.generation-hardware-heading')).toHaveText('硬件');
      const color=await checkLayout(560,false);
      await checkLayout(320,true);
      if(theme==='light')lightColor=color;else expect(color).not.toBe(lightColor);
      await app.page.locator('.language-action').click();
      await expect(app.page.getByRole('combobox',{name:'GPU to use',exact:true})).toBeVisible();
      await expect(app.page.locator('.generation-hardware-heading')).toHaveText('Hardware');
      await expect(panel).toContainText('CPU only; computation is slower');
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
    await expect(status(app)).toContainText('浮点抑制使用 CPU，生成可能更慢');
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
  test('disables the switch, offers ordinary generation and does not run auxiliary work again',async({app})=>{
    await app.chooseInputs();
    await expect(toggle(app)).toBeDisabled();
    await expect(toggle(app)).toHaveAttribute('aria-checked','false');
    await expect(status(app)).toContainText('深度与法线辅助不可用');
    await app.generate();const done=await app.waitTerminal();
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
  test('ends a stalled worker within the shared deadline and leaves normal generation usable',async({app})=>{
    await expect.poll(async()=> (await app.snapshot()).pending).toContain('stalled-gpu-preflight');
    await app.chooseInputs([0],false);
    await expect.poll(async()=> (await app.snapshot()).pending).toContain('stalled-cpu-preflight');
    const fallback = await app.snapshot();
    expect(fallback.calls.filter(c=>c.operation==='check-predict').map(c=>[c.capabilityRequest.device.kind,c.outcome]))
      .toEqual([['webgpu','cancelled'],['cpu','running']]);
    expect(fallback.pending).not.toContain('stalled-gpu-preflight');
    await expect(status(app)).toContainText('深度与法线辅助检测超时');
    await expect(toggle(app)).toBeDisabled();
    await expect(toggle(app)).toHaveAttribute('aria-checked','false');
    const before=await app.snapshot();
    expect(before.pending).not.toContain('stalled-gpu-preflight');
    expect(before.pending).not.toContain('stalled-cpu-preflight');
    expect(before.calls.filter(c=>c.operation==='check-predict').map(c=>[c.capabilityRequest.device.kind,c.outcome]))
      .toEqual([['webgpu','cancelled'],['cpu','cancelled']]);
    await expect(app.page.getByRole('button',{name:'开始生成',exact:true})).toBeEnabled();
    await app.generate(false); const done=await app.waitTerminal();
    expect(done.calls.filter(c=>c.operation==='predict')).toHaveLength(0);
    expect(done.calls.filter(c=>c.operation==='train'&&c.scope?.taskId===app.taskId)).toHaveLength(1);
    expect(done.pending).not.toContain('stalled-gpu-preflight');
    expect(done.pending).not.toContain('stalled-cpu-preflight');
    expect(app.project(done).state.generationPolicy.geometryAssistanceEnabled).toBe(false);
  });
});

test.describe('ordinary generation while checking',()=>{
  test.use({scenario:{...base,name:'capability-cancel-on-start',startupWhileChecking:true,faults:[
    {operation:'inference:check-predict',occurrence:1,outcome:'success',gate:'stalled-preflight'},
  ]}});
  test('cancels the optional probe, releases it and starts the requested ordinary task',async({app})=>{
    await app.chooseInputs([0],false);
    await expect.poll(async()=> (await app.snapshot()).pending).toContain('stalled-preflight');
    const engines = app.page.locator('.engine-summary');
    await expect(engines).toHaveAttribute('data-engines-ready', 'true');
    await expect(engines).toHaveAccessibleName('引擎就绪');
    await expect(toggle(app)).toBeDisabled();
    await expect(app.page.getByRole('button',{name:'开始生成',exact:true})).toBeEnabled();
    await app.generate(false);const done=await app.waitTerminal();
    expect(done.pending).not.toContain('stalled-preflight');
    expect(done.calls.find(c=>c.operation==='check-predict')?.outcome).toBe('cancelled');
    expect(done.calls.filter(c=>c.operation==='predict')).toHaveLength(0);
    expect(app.project(done).state.generationPolicy.geometryAssistanceEnabled).toBe(false);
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
    await expect(app.page.locator('#new-task-group-content .project-row').first()).toHaveAttribute('aria-pressed','true');
    await expect(app.page.locator('#new-task-group-content .project-row').first()).not.toHaveAttribute('data-task-id',app.taskId);
    const restarted=await app.snapshot();
    expectStartupCapabilityChecks(cancelled,restarted,['brush:help','inference:check-predict','geometry:check-pair']);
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
    await expect(app.page.locator('.shared-task-detail .generation-hardware-states')).toHaveCount(0);
  });
});
