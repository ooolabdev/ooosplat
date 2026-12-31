import { test, expect, type NativeApp } from '../fixtures/native';
import { readFile, readdir, writeFile } from 'node:fs/promises';
import { criticalHashes } from '../fixtures/lifecycle';
import { connectNativeMcp } from '../fixtures/mcp';
import path from 'node:path';

type MaskRoleLabel = '背景遮罩' | '前景遮罩';
const maskEditor = (app: NativeApp) => app.page.locator('dialog.custom-mask-editor');

async function openMaskEditor(app: NativeApp) {
  const editor = maskEditor(app);
  await expect(editor).toHaveCount(0);
  await app.page.locator('.material-inspector .material-mask-selectors .mask-custom-entry').click();
  await expect(editor).toBeVisible();
  await expect(editor.locator('.material-mask-trigger')).toHaveCount(2);
  return editor;
}

async function closeMaskEditor(app: NativeApp, action: 'accept' | 'cancel') {
  const editor = maskEditor(app);
  await editor.locator('.mask-' + action).click();
  await expect(editor).toHaveCount(0);
  // Revalidating a mask can retain the last media analysis in the row.
  await expect(app.page.locator('.draft-row.selected .project-status.preparing')).toHaveCount(0);
  await expect(app.page.locator('.material-row.checking')).toHaveCount(0);
}

async function pickMask(app: NativeApp, role: MaskRoleLabel, index: number, folder: boolean) {
  const source = (await app.snapshot()).inputs[index];
  await app.page.evaluate(paths => (window as any).__e2eDialogResults.push(paths), [source]);
  const editor = maskEditor(app);
  const control = editor.getByRole('combobox', { name: role, exact: true });
  await control.click();
  await editor.locator(`.material-mask-menu [data-mask-key="${folder ? 'add-folder' : 'add-files'}"]`).click();
  await expect(control.locator('.material-mask-value')).toHaveText(path.basename(source));
  await expect(control).toHaveAttribute('value', /^\["(imageFolder|video|images)",/);
  await expect(editor.locator('.mask-accept')).toBeEnabled();
}

async function selectMask(app: NativeApp, role: MaskRoleLabel, index: number, folder: boolean) {
  await openMaskEditor(app);
  await pickMask(app, role, index, folder);
  await closeMaskEditor(app, 'accept');
}

async function moveAlphaToForeground(app: NativeApp) {
  const editor = await openMaskEditor(app);
  const background = editor.getByRole('combobox', { name: '背景遮罩', exact: true });
  const foreground = editor.getByRole('combobox', { name: '前景遮罩', exact: true });
  await expect(background).toHaveAttribute('value', 'source-alpha');
  await foreground.click();
  await editor.locator('.material-mask-menu [data-mask-key="source-alpha"]').click();
  await expect(background).toHaveAttribute('value', 'none');
  await expect(foreground).toHaveAttribute('value', 'source-alpha');
}

async function pixel(app: NativeApp, file: string, x: number, y: number) {
  const data = (await readFile(file)).toString('base64');
  return app.page.evaluate(async ({data,x,y}) => {
    const img = new Image(); img.src = `data:image/png;base64,${data}`; await img.decode();
    const canvas = document.createElement('canvas'); canvas.width = img.width; canvas.height = img.height;
    const ctx = canvas.getContext('2d')!; ctx.drawImage(img,0,0);
    return [...ctx.getImageData(x,y,1,1).data];
  }, {data,x,y});
}

test.describe('material mask selector layout', () => {
  test.use({scenario: {name:'material-mask-layout', inputs:[
    ...Array.from({length:6}, (_, i) => ({kind:'images' as const, name:`photos-${i}`, count:3, width:256, height:256, alpha:i===0, transparent:i===0})),
    {kind:'images', name:'wrong-mask', count:3, width:320, height:256},
    {kind:'images', name:'valid-mask', count:3, width:256, height:256},
  ]}});
  test('switching out of custom generation preserves an explicit foreground mask', async ({app}) => {
    await app.chooseInputs([0]);
    await app.quality('fast');
    await moveAlphaToForeground(app);
    await closeMaskEditor(app, 'accept');
    await app.quality('custom');
    const reason = app.page.locator('.engine-panel > .engine-warning');
    await expect(reason).toContainText('自定义档不支持前景和背景遮罩');
    await reason.getByRole('button', { name:'切换至平衡并保留遮罩' }).click();
    await expect(app.page.locator('.quality-list [aria-checked="true"] strong')).toHaveText('平衡');
    await expect(app.page.locator('.engine-panel')).toHaveCount(0);
    const editor = await openMaskEditor(app);
    await expect(editor.getByRole('combobox', { name:'前景遮罩', exact:true })).toHaveAttribute('value','source-alpha');
    await expect(editor.getByRole('combobox', { name:'背景遮罩', exact:true })).toHaveAttribute('value','none');
    await closeMaskEditor(app, 'cancel');
    expect((await app.snapshot()).tasks).toEqual([]);
  });
  test('AI editor keeps the two preset groups separate and discards both drafts on cancel', async ({app}) => {
    await app.chooseInputs([0, 1], false);
    await app.page.locator('.material-row-main').first().click();
    const open = app.page.locator('.material-inspector .mask-ai-entry');
    const dialog = app.page.locator('dialog.ai-mask-editor[open]');
    const presets = dialog.locator('[data-mask-preset]');
    const background = dialog.locator('[data-mask-role="background"]');
    const foreground = dialog.locator('[data-mask-role="foreground"]');
    await open.click();
    await expect(foreground).toHaveAttribute('aria-pressed', 'true');
    await expect(presets).toHaveText(['去除人物及影子', '去除天空', '指定物体…']);
    await presets.last().click();
    await dialog.locator('.mask-query').fill('bicycle');
    await background.click();
    await expect(presets).toHaveText(['保留主体']);
    await presets.first().click();
    await expect(background).toContainText('已设置');
    await expect(foreground).toContainText('已设置');
    await dialog.locator('.mask-clear').click();
    await expect(background).toContainText('未设置');
    await foreground.click();
    await expect(dialog.locator('.mask-query')).toHaveValue('bicycle');
    await dialog.locator('.mask-cancel').click();
    await expect(dialog).toHaveCount(0);
    await open.click();
    await expect(foreground).toContainText('未设置');
    await expect(background).toContainText('未设置');
    await app.page.keyboard.press('Escape');
    await expect(dialog).toHaveCount(0);
    await expect(open.locator('[aria-label]')).toHaveCount(0);
  });
  test('material list grows and gray mask dropdowns fit both themes and enlarged UI', async ({app}, info) => {
    await app.chooseInputs([0,1,2,3,4,5], false);
    await app.page.locator('.material-row-main').first().click();
    const list = app.page.locator('.material-list');
    const inspector = app.page.locator('.material-inspector');
    const editor = maskEditor(app);
    const trigger = editor.getByRole('combobox', {name:'背景遮罩',exact:true});
    const menu = editor.getByRole('listbox', {name:'背景遮罩',exact:true});
    await expect(list.locator('.material-item')).toHaveCount(6);
    await expect(list).toHaveCSS('overflow-y', 'visible');
    await expect(list).toHaveCSS('max-height', 'none');
    await expect(inspector.locator('.media-source-type-line > .source-attribute-tags .alpha-source-status')).toBeVisible();
    await expect(inspector.locator('.material-mask-selectors .mask-ai-entry')).toBeVisible();
    await expect(inspector.locator('.material-mask-selectors .mask-custom-entry')).toBeVisible();
    await expect(inspector.locator('.material-mask-trigger')).toHaveCount(0);
    const checkGray = async () => {
      const detail = inspector.locator('.media-source-metadata');
      const style = await detail.evaluate(element => ({color:getComputedStyle(element).color, size:getComputedStyle(element).fontSize}));
      await openMaskEditor(app);
      await app.page.mouse.move(0, 0);
      await expect(editor.locator('.mask-path input')).toHaveCount(2);
      await expect(trigger).toHaveAttribute('value', 'source-alpha');
      await expect(trigger).toHaveCSS('border-top-width', '0px');
      await expect(editor.locator('.material-mask-label').first()).toHaveCSS('font-size', style.size);
      await expect(trigger).toHaveCSS('color', style.color);
      await expect(trigger).toHaveCSS('background-color', 'rgba(0, 0, 0, 0)');
      await trigger.click();
      await expect(menu).toBeVisible();
      await expect(menu.getByRole('option')).toHaveText(['无','本素材透明通道','添加文件','添加文件夹']);
      await expect(menu.locator('[data-mask-key="add-files"] svg, [data-mask-key="add-folder"] svg')).toHaveCount(0);
      for (const option of await menu.getByRole('option').all()) await expect(option).toHaveCSS('color', style.color);
      expect(await menu.evaluate(element => {
        const rect=element.getBoundingClientRect();
        const dialog=element.closest('dialog.custom-mask-editor');
        return dialog?.parentElement===document.body && dialog.matches(':modal') &&
          rect.left>=0 && rect.top>=0 && rect.right<=innerWidth+1 && rect.bottom<=innerHeight+1;
      })).toBe(true);
    };
    await checkGray();
    await info.attach('light-mask-dropdown', {body:await app.page.screenshot(),contentType:'image/png'});
    await trigger.press('Escape');
    await expect(menu).toHaveCount(0);
    await expect(editor).toBeVisible();
    await closeMaskEditor(app, 'cancel');
    await app.page.getByRole('button',{name:'设置',exact:true}).click();
    await app.page.getByRole('combobox',{name:'外观',exact:true}).selectOption('dark');
    await expect(app.page.locator('html')).toHaveAttribute('data-theme','dark');
    await app.page.getByRole('button',{name:'关闭设置',exact:true}).click();
    await app.page.locator('.zoom-trigger').click();
    for(let n=0;n<4;n++) await app.page.locator('.zoom-controls > button').last().click();
    await expect(app.page.locator('.zoom-trigger')).toHaveText('140%');
    await app.page.locator('.zoom-trigger').click();
    await checkGray();
    await info.attach('dark-mask-dropdown-140', {body:await app.page.screenshot(),contentType:'image/png'});
    await trigger.press('Escape');
    await expect(menu).toHaveCount(0);
    await pickMask(app,'背景遮罩',7,true);
    await closeMaskEditor(app, 'cancel');
    await openMaskEditor(app);
    await expect(trigger).toHaveAttribute('value', 'source-alpha');
    await pickMask(app,'背景遮罩',7,true);
    await closeMaskEditor(app, 'accept');
    await openMaskEditor(app);
    await expect(trigger.locator('.material-mask-value')).toHaveText('valid-mask');
    await trigger.click();
    await expect(menu.getByRole('option', {name:'valid-mask',exact:true})).toBeVisible();
    await menu.getByRole('option', {name:'无',exact:true}).click();
    await expect(trigger).toHaveAttribute('value','none');
    await closeMaskEditor(app, 'accept');
    await openMaskEditor(app);
    await expect(trigger).toHaveAttribute('value','none');
    await trigger.click();
    await expect(menu).toBeVisible();
    await expect(menu.getByRole('option', {name:'valid-mask',exact:true})).toHaveCount(0);
    await trigger.press('Escape');
    await pickMask(app,'背景遮罩',7,true);
    await closeMaskEditor(app, 'accept');
    await openMaskEditor(app);
    await expect(trigger.locator('.material-mask-value')).toHaveText('valid-mask');
    await pickMask(app,'背景遮罩',6,true);
    await expect(inspector.locator('.media-retry')).toHaveCount(0);
    await closeMaskEditor(app, 'accept');
    await expect(inspector.locator('.source-analysis-error')).toContainText('遮罩与素材无法一一对应');
    const retry = inspector.locator('.media-retry');
    await expect(retry).toBeVisible();
    await expect(retry).toHaveText('');
    await expect(retry).toHaveAttribute('aria-label','重新检测');
    expect(await retry.evaluate(element => {
      const row=element.parentElement!;
      const selectors=row.querySelector('.material-mask-selectors')!;
      return row.lastElementChild===element && element.getBoundingClientRect().left>=selectors.getBoundingClientRect().right-1;
    })).toBe(true);
  });
});

test.describe('geometry by material mask role', () => {
  test.use({scenario: {name:'dual-material-masks', geometry:true, inputs:[
    {kind:'images',name:'photos',count:30,width:256,height:256,alpha:true,transparent:true},
    {kind:'images',name:'background-mask',count:30,width:256,height:256},
  ]}});
  test('ignoring foreground alone keeps full geometry and the training mask', async ({ app }) => {
    await app.chooseInputs([0]);
    await app.quality('fast');
    await moveAlphaToForeground(app);
    await closeMaskEditor(app, 'accept');
    await app.setGeometryAssistance(true);
    await app.generate();
    const done = await app.waitTerminal();
    const { state } = app.project(done);
    const source = state.inputs.sources[0];
    const receipt = source.maskPreparation.views[source.names[0]];
    expect(receipt.backgroundTransparent).toBe(false);
    expect(receipt.foregroundSha256).toBeTruthy();
    expect(state.brushTraining.geometry).toMatchObject({
      alphaChannelRestricted: false,
      effective: { orientation: true, freeSpace: true, depthDistortion: true, postCull: true },
    });
    const files = Object.keys(state.brushTraining.geometry.prepared.files);
    expect(files.some(name => name.endsWith('depth-calibration.json'))).toBe(true);
    const args = done.calls.find(c => c.operation === 'train')!.args;
    expect(args).toContain('--foreground-masks');
    expect(args).toContain('--geometry-free-space');
    expect(args[args.indexOf('--geometry-free-space') + 1]).toBe('true');
  });
  test('foreground ignores independently of soft background alpha and is scoped to normal assistance', async ({app}) => {
    await app.chooseInputs([0]); await app.quality('fast');
    await moveAlphaToForeground(app);
    await pickMask(app,'背景遮罩',1,true);
    await closeMaskEditor(app, 'accept');
    await app.setGeometryAssistance(true);
    await app.generate(); const done=await app.waitTerminal();
    const {state,path:project}=app.project(done);
    const source=state.inputs.sources[0], name=source.names[0];
    expect(state.inputs.request.items[0].masks.foreground).toEqual({kind:'sourceAlpha'});
    expect(state.inputs.request.items[0].masks.background.identity).toBeTruthy();
    expect(source.maskPreparation.views[name]).toMatchObject({backgroundAlpha:true,backgroundTransparent:true});
    expect(source.maskPreparation.views[name].foregroundSha256).toBeTruthy();
    const train=done.calls.filter(c=>c.operation==='train'); expect(train).toHaveLength(1);
    expect(train[0].args).toContain('--foreground-masks'); expect(train[0].args).not.toContain('--alpha-mode');
    expect(state.brushTraining.geometry.alphaChannelRestricted).toBe(true);
    expect(state.brushTraining.geometry.effective).toMatchObject({orientation:true,freeSpace:false,depthDistortion:false,postCull:false});
    const dataset=path.join(project,'work/brush/geometry/dataset');
    const alpha=await pixel(app,path.join(dataset,'images',name),40,100);
    expect(alpha[3]).toBeGreaterThan(0); expect(alpha[3]).toBeLessThan(255);
    expect((await pixel(app,path.join(dataset,'foreground_masks',`${name}.png`),40,100))[0]).toBe(0);
    expect((await pixel(app,path.join(dataset,'foreground_masks',`${name}.png`),180,100))[0]).toBe(255);
    const signature=JSON.parse(await readFile(path.join(dataset,'inputs-dataset.json'),'utf8'))[1];
    expect(signature.mask_training.foreground[name]).toBeTruthy();
    const requestName=(await readdir(path.join(project,'work/geometry-inference'))).find(n=>n.startsWith('request-'))!;
    const request=JSON.parse(await readFile(path.join(project,'work/geometry-inference',requestName),'utf8'));
    expect(request.inputRoot).not.toBe(path.join(dataset,'images'));
    expect(await pixel(app,path.join(request.inputRoot,name),40,100)).toEqual([0,0,0,0]);
  });
});

test.describe('reshoot preserves inherited strict foreground',()=>{
  test.use({scenario:{name:'reshoot-dual-mask-inheritance',inputs:[
    {kind:'images',name:'base',count:30,width:40,height:32},
    {kind:'images',name:'base-mask',count:30,width:40,height:32,alpha:true,transparent:true},
    {kind:'images',name:'new-background',count:30,width:40,height:32,alpha:true,transparent:true},
  ]}});
  test('inherits the previous foreground, keeps new alpha as background, and never alters the ancestor',async({app})=>{
    await app.chooseInputs([0]); await selectMask(app,'前景遮罩',1,true); await app.quality('fast'); await app.generate();
    const base=await app.waitTerminal(); const parent=app.task(base); const old=app.project(base);
    const before=await criticalHashes(old.path);
    const oldName=old.state.inputs.sources[0].names[0];
    await app.reshoot(parent.task_id); await app.chooseInputs([2]); await app.generate(); await app.answerReshoot('appearance','unsure');
    const child=await app.reference(parent.task_id);
    const done=await app.waitTerminal('completed',child.taskId); const project=app.project(done,child.taskId);
    const dataset=path.join(project.path,'work/brush/dataset');
    const inherited=project.state.inputs.sources.find((s:any)=>s.id==='__source');
    expect(inherited.maskPreparation.views[oldName].foregroundSha256).toBe(old.state.inputs.sources[0].maskPreparation.views[oldName].foregroundSha256);
    expect(await readFile(path.join(dataset,'foreground_masks',`${oldName}.png`))).toEqual(await readFile(path.join(old.path,'work/foreground_masks',`${oldName}.png`)));
    const newName=project.state.inputs.sources.find((s:any)=>s.id!=='__source').names[0];
    await expect(readFile(path.join(dataset,'foreground_masks',`${newName}.png`))).rejects.toMatchObject({code:'ENOENT'});
    expect((await readFile(path.join(dataset,'images',newName)))[25]).toBe(6);
    expect(done.calls.filter(c=>c.operation==='train').at(-1)!.args).toContain('--foreground-masks');
    expect(await criticalHashes(old.path)).toEqual(before);
  });
});

test.describe('foreground-only continuation', () => {
  test.use({scenario:{name:'foreground-resume',inputs:[
    {kind:'images',name:'photos',count:30,width:40,height:32},
    {kind:'images',name:'foreground-mask',count:30,width:40,height:32,alpha:true,transparent:true},
  ],faults:[{operation:'brush:train',occurrence:1,outcome:'success',gate:'before-finish'}]}});
  test('retains mask identity and actual dataset on continue without changing RGB into alpha',async({app})=>{
    await app.chooseInputs([0]); await selectMask(app,'前景遮罩',1,true); await app.quality('fast'); await app.generate();
    await expect.poll(async()=>(await app.snapshot()).pending).toContain('before-finish');
    await app.cancelTask(); const cancelled=await app.waitTerminal('cancelled');
    const project=app.project(cancelled); const source=project.state.inputs.sources[0];
    const dataset=path.join(project.path,'work/brush/dataset'); const first=source.names[0];
    const signature=await readFile(path.join(dataset,'inputs-dataset.json'),'utf8');
    expect((await readFile(path.join(dataset,'images',first)))[25]).toBe(2); // RGB, not RGBA
    expect(cancelled.calls.filter(c=>c.operation==='train')[0].args).toContain('--foreground-masks');
    await app.continueTask(); const done=await app.waitTerminal();
    expect(done.calls.filter(c=>c.operation==='train')).toHaveLength(2);
    expect(done.calls.filter(c=>c.operation==='feature_extractor')).toHaveLength(cancelled.calls.filter(c=>c.operation==='feature_extractor').length);
    expect(app.project(done).state.inputs.sources[0].maskPreparation).toEqual(source.maskPreparation);
    expect(await readFile(path.join(dataset,'inputs-dataset.json'),'utf8')).toBe(signature);
  });
});

for (const shifted of [false,true]) {
  test.describe(`actual video timestamp alignment: ${shifted?'wrong':'matching'}`,()=>{
    const times=Array.from({length:30},(_,i)=>i/30);
    test.use({scenario:{name:`video-mask-${shifted}`,inputs:[
      {kind:'video',name:'source.mp4',fps:30,duration:1,width:40,height:32,timestamps:times},
      {kind:'video',name:'foreground.mov',fps:30,duration:1,width:40,height:32,alpha:true,transparent:true,timestamps:times.map((t,i)=>shifted&&i===11?t+0.005:t)},
    ]}});
    test('requires exact source-frame mapping, never the nominal frame-count tolerance',async({app})=>{
      await app.chooseInputs([0]); await selectMask(app,'前景遮罩',1,false); await app.quality('fast'); await app.generate();
      const done=await app.waitTerminal(shifted?'failed':'completed');
      if(shifted){
        expect(done.calls.filter(c=>c.operation==='feature_extractor'||c.operation==='train')).toHaveLength(0);
        expect((app.task(done).error as {message?:string}|null)?.message).toContain('遮罩视频与原视频不同步');
      }else{
        expect(done.calls.filter(c=>c.operation==='extract')).toHaveLength(2);
        expect(done.calls.find(c=>c.operation==='train')!.args).toContain('--foreground-masks');
        const source=app.project(done).state.inputs.sources[0];
        expect(source.panoramaRecords.every((r:any)=>source.maskPreparation.views[r.preparedName]&&r.pts!=null)).toBe(true);
      }
    });
  });
}

test.describe('incomplete external video mask timestamps', () => {
  test.use({ scenario: { name: 'video-mask-incomplete-probe-timestamps', inputs: [
    { name: 'source.mp4', kind: 'video', fps: 30, duration: 1, width: 40, height: 32 },
    { name: 'foreground.mov', kind: 'video', fps: 30, duration: 1, width: 40, height: 32, alpha: true, transparent: true,
      probeTimestampOverrides: { 11: { kind: 'unavailable' } } },
  ] } });

  test('rejects an external video mask with unavailable frame timing', async ({ app }) => {
    await app.chooseInputs([0]);
    await selectMask(app, '前景遮罩', 1, false);
    await app.quality('fast');
    await app.generate();
    const snapshot = await app.waitTerminal('failed');
    const probes = snapshot.calls.filter(call => call.engine === 'ffprobe' && call.operation === 'timestamps');
    expect(probes.map(call => `${path.basename(call.args.at(-1)!)}:${call.outcome}`).sort()).toEqual([
      'foreground.mov:success', 'source.mp4:success',
    ]);
    expect(app.task(snapshot).error).toMatchObject({ failed_stage: 'extractingFrames' });
    const extractions = snapshot.calls.filter(call => call.engine === 'ffmpeg' && call.operation === 'extract');
    expect(extractions.map(call => path.basename(call.args[call.args.indexOf('-i') + 1]))).not.toContain('foreground.mov');
    expect(snapshot.calls.filter(call => ['feature_extractor', 'mapper', 'train'].includes(call.operation))).toHaveLength(0);
  });
});

test.describe('frozen video mask Bridge',()=>{
  const times=Array.from({length:150},(_,i)=>i/30);
  test.use({scenario:{name:'foreground-mask-bridge',inputs:[
    {kind:'video',name:'clip.mp4',fps:30,duration:5,width:40,height:32,timestamps:times},
    {kind:'video',name:'mask.mov',fps:30,duration:5,width:40,height:32,alpha:true,transparent:true,timestamps:times},
  ],faults:[{operation:'colmap:mapper',occurrence:1,outcome:'success',registered:18}]}});
  test('adopts exactly the same extra source indices and foreground identities',async({app})=>{
    await app.chooseInputs([0]); await selectMask(app,'前景遮罩',1,false); await app.quality('fast'); await app.generate();
    const done=await app.waitTerminal(); const project=app.project(done);
    const source=project.state.inputs.sources[0];
    expect(source.bridgeFrames.length).toBeGreaterThan(0);
    expect(source.names.length).toBe(source.frames.initialExtractedFrames+source.bridgeFrames.length);
    expect(Object.keys(source.maskPreparation.views).sort()).toEqual([...source.names].sort());
    expect(source.panoramaRecords.every((r:any)=>r.pts!=null&&Math.abs(r.timestampSeconds-times[r.sourceIndex])<0.0000011)).toBe(true);
    expect(done.calls.filter(c=>c.operation==='extract')).toHaveLength(4);
    expect(done.calls.filter(c=>c.operation==='mapper')).toHaveLength(2);
    expect(done.calls.find(c=>c.operation==='train')!.args).toContain('--foreground-masks');
  });
});

test.describe('MCP and CLI mask recipe parity',()=>{
  test.use({scenario:{name:'mask-shared-entrypoints',inputs:[
    {kind:'images',name:'photos',count:30,width:40,height:32},
    {kind:'images',name:'mask',count:30,width:40,height:32,alpha:true,transparent:true},
  ]}});
  test('both transports reach the actual strict dataset with the same effective pixel budget',async({app})=>{
    const [source,mask]=(await app.snapshot()).inputs;
    const inputs={mode:'materials',items:[{id:'photos',source:{kind:'imageFolder',path:source},projection:'perspective',masks:{background:null,foreground:{kind:'external',source:{kind:'imageFolder',path:mask}}}}]};
    const client=await connectNativeMcp(app);
    const preview=await client.call('inspect_generation_input',{inputs,quality:'fast',generation_policy:{geometryAssistanceEnabled:true}});
    expect(preview.geometry_assistance).toMatchObject({planned_mode:'full',alpha_restricted:false});
    const generation_policy={geometryAssistanceEnabled:false};
    const preflight=await client.call('inspect_generation_input',{inputs,quality:'fast',generation_policy});
    const created=await client.call('create_generation_task',{inputs,quality:'fast',generation_policy,client_request_id:'mask-entrypoint',preflight_id:preflight.preflight_id,input_source_identity:preflight.input_source_identity,gpu_selection:{localDeviceId:'e2e-gpu-0',deviceKind:'discreteGpu',selectionConfidence:'ordered'},answers:{}});
    await client.call('start_task',{task_id:created.task_id});
    const mcp=await app.waitTerminal('completed',created.task_id);
    const mcpState=app.project(mcp,created.task_id).state;
    expect(mcpState.inputs.request.items[0].masks.foreground.identity).toBeTruthy();
    expect(mcpState.brushTraining.fineSplatBudget.effectivePixels).toBe(30*30*32);
    const manifest=path.join(app.root,'mask-inputs.json');
    await writeFile(manifest,JSON.stringify(inputs),{flag:'wx'});
    const projects=path.join(app.root,'cli-projects');
    const stale = path.join(app.root, 'stale-inputs.json');
    await writeFile(stale, JSON.stringify({ ...inputs, items: inputs.items.map(item => ({
      ...item, identity: 'previous-import-identity',
    })) }), { flag: 'wx' });
    const refused = await app.runCli(['--json', '--dry-run', 'generate', '--input-manifest', stale,
      '--quality', 'fast', '--geometry-assistance', 'false', '--gpu', 'e2e-gpu-0', '--projects-root', projects]);
    expect(refused.code, refused.stderr).toBe(1);
    expect(JSON.parse(refused.stderr).code).toBe('INPUT_CHANGED');
    await expect(readdir(projects)).rejects.toMatchObject({ code: 'ENOENT' });
    const result=await app.runCli([
      'generate','--input-manifest',manifest,'--quality','fast','--geometry-assistance','false',
      '--gpu','e2e-gpu-0','--projects-root',projects,
    ]);
    expect(result.code,result.output).toBe(0);
    const entries=await readdir(projects,{withFileTypes:true});
    expect(entries.map(entry=>entry.name)).not.toContain('.cli-task-records');
    const directories=entries.filter(entry=>entry.isDirectory()&&!entry.name.startsWith('.'));
    expect(directories).toHaveLength(1);
    const dir=directories[0].name;
    const cli=JSON.parse(await readFile(path.join(projects,dir,'state.json'),'utf8'));
    expect(cli.inputs.request.items[0].masks.foreground.identity).toBe(mcpState.inputs.request.items[0].masks.foreground.identity);
    expect(cli.brushTraining.fineSplatBudget.effectivePixels).toBe(mcpState.brushTraining.fineSplatBudget.effectivePixels);
    expect(cli.brushTraining.resolved.preset).toEqual(mcpState.brushTraining.resolved.preset);
    const after=await app.snapshot();
    expect(after.tasks).toHaveLength(2);
    const cliTask=after.tasks.find(task=>task.task_id!==created.task_id)!;
    expect(cliTask.status).toBe('completed');
    expect(app.project(after,cliTask.task_id).path).toBe(path.join(projects,dir));
    expect(JSON.parse(result.stdout)).toEqual(cliTask.result);
    const trains=after.calls.filter(call=>call.operation==='train');
    expect(trains).toHaveLength(2);
    expect(trains.every(call=>call.args.includes('--foreground-masks')&&!call.args.includes('--alpha-mode'))).toBe(true);
  });
});
