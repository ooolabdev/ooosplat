import { test, expect, e2eExecutable, type NativeApp } from '../fixtures/native';
import { McpClient } from '../fixtures/mcp';
import { ordinary, flags } from '../expected/recipes';
import { spawn } from 'node:child_process';
import net from 'node:net';
import path from 'node:path';
import { readFile } from 'node:fs/promises';

async function mcpBalanced(app: NativeApp, requestV7 = false, assistance: boolean | 'default' = false) {
  const server = net.createServer(); await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
  const port = (server.address() as net.AddressInfo).port; await new Promise<void>(resolve => server.close(() => resolve()));
  await app.page.evaluate(({port,root}) => (window as any).__TAURI_INTERNALS__.invoke('set_mcp_settings', { settings: { enabled: true, port, inputRoots: [root] } }), {port,root:path.join(app.root,'fixtures')});
  const client = new McpClient(`http://127.0.0.1:${port}/mcp`); await client.initialize();
  const input = (await app.snapshot()).inputs[0];
  const generation_policy = requestV7 ? { version: 7, autoRetryEnabled: true, geometryAssistanceEnabled: assistance !== false, frameSamplingRatio: null, frameSamplingFps: null } : assistance === 'default' ? undefined : { geometryAssistanceEnabled: assistance };
  const inspection = await client.call('inspect_generation_input', { input_path: input, quality: 'balanced', generation_policy });
  const task = await client.call('create_generation_task', {
    input_path: input, quality: 'balanced', client_request_id: 'balanced-e2e', generation_policy,
    preflight_id: inspection.preflight_id, input_source_identity: inspection.input_source_identity,
    gpu_selection: { localDeviceId: 'e2e-gpu-0', deviceKind: 'discreteGpu', selectionConfidence: 'ordered' }, answers: {},
  });
  await client.call('start_task', { task_id: task.task_id });
  const s = await app.waitTerminal('completed', task.task_id);
  return { snapshot: s, taskId: task.task_id };
}

test('MCP preflight, creation and start use the same final balanced recipe', async ({ app }) => {
  const { snapshot: s } = await mcpBalanced(app);
  const train = s.calls.find(c => c.operation === 'train')!;
  expect(Number(flags(train.args)['--max-splats'])).toBe(ordinary.balanced.photoCap);
  expect(Number(flags(train.args)['--total-train-iters'])).toBe(ordinary.balanced.steps);
  expect(flags(train.args)['--sh-storage']).toBe('quant16-m8');
  expect(Object.fromEntries(train.environment).BRUSH_TILE_SORT_BUDGET_MIB).toBe('32');
});

async function cliFast(app: NativeApp, assistance: boolean | 'default' = false) {
  const input = (await app.snapshot()).inputs[0];
  await app.stop();
  const token = await readFile(path.join(app.root, '.owner'), 'utf8');
  const result = await new Promise<{code:number|null;output:string}>((resolve,reject) => {
    const assistanceArgs = assistance === 'default' ? [] : ['--geometry-assistance', String(assistance)];
    const child=spawn(e2eExecutable('splatstudio-e2e'), ['generate', input, '--quality','fast',...assistanceArgs,'--gpu','e2e-gpu-0','--projects-root',path.join(app.root,'cli-projects')], {
      cwd:path.resolve('.'), windowsHide:true,env:{...process.env,OOOSPLAT_E2E_ROOT:app.root,OOOSPLAT_E2E_TOKEN:token,TEMP:path.join(app.root,'temp'),TMP:path.join(app.root,'temp')},stdio:['ignore','pipe','pipe'],
    });
    let output='';child.stdout.on('data',data=>output+=data);child.stderr.on('data',data=>output+=data);
    child.once('error',reject);child.once('exit',code=>resolve({code,output}));
  });
  expect(result.code,result.output).toBe(0);
  await app.start();
  return app.snapshot();
}

test('CLI generation uses the same final fast recipe without acquiring a real GPU', async ({ app }) => {
  const s = await cliFast(app);
  const train=s.calls.find(c=>c.operation==='train')!;
  expect(Number(flags(train.args)['--total-train-iters'])).toBe(ordinary.fast.steps);
  expect(Number(flags(train.args)['--max-splats'])).toBe(ordinary.fast.photoCap);
  expect(flags(train.args)['--sh-storage']).toBe('quant16-m8');
  expect(Object.fromEntries(train.environment).BRUSH_TILE_SORT_BUDGET_MIB).toBe('32');
});

test.describe('independent geometry compute shared entrypoints',()=>{
  test.use({scenario:{name:'entrypoint-geometry-compute',geometry:true,geometryWebgpu:true,geometryCompute:true,inputs:[
    {name:'photos',kind:'images',count:30,width:256,height:256}
  ]}});
  function assertCompute(s:Awaited<ReturnType<NativeApp['snapshot']>>) {
    const free=s.calls.filter(c=>c.engine==='geometry'&&c.operation==='free_space');
    const votes=s.calls.filter(c=>c.engine==='geometry'&&c.operation==='votes');
    const brush=s.calls.filter(c=>c.engine==='brush'&&c.operation==='train');
    expect(free).toHaveLength(1);expect(votes).toHaveLength(1);expect(brush).toHaveLength(1);
    expect(free[0].sequence).toBeLessThan(brush[0].sequence);
    expect(brush[0].sequence).toBeLessThan(votes[0].sequence);
  }
  test('MCP executes the same geometry worker boundaries',async({app})=>{
    const {snapshot}=await mcpBalanced(app,false,true);
    assertCompute(snapshot);
  });
  test('CLI executes the same geometry worker boundaries',async({app})=>{
    assertCompute(await cliFast(app,true));
  });
});

test.describe('default-disabled and explicitly enabled assistance through shared entrypoints', () => {
  test.use({ scenario: { name: 'entrypoint-alpha-assistance', geometry: true, inputs: [
    { name: 'photos', kind: 'images', count: 30, width: 256, height: 256, alpha: true, transparent: false },
  ] } });
  const assertNormals = (snapshot: Awaited<ReturnType<NativeApp['snapshot']>>) => {
    const train = flags(snapshot.calls.find(c => c.operation === 'train')!.args);
    expect(train).toMatchObject({ '--geometry-supervision': 'on', '--geometry-orientation': 'true', '--geometry-free-space': 'false', '--geometry-depth-distortion': 'false' });
    expect(snapshot.calls.filter(c => c.operation === 'predict')).toHaveLength(1);
  };
  const assertOff = (snapshot: Awaited<ReturnType<NativeApp['snapshot']>>) => {
    const train = flags(snapshot.calls.find(c => c.operation === 'train')!.args);
    expect(train['--geometry-supervision']).toBe('off');
    expect(snapshot.calls.filter(c => c.operation === 'predict')).toHaveLength(0);
  };
  test('MCP omitted choice uses ordinary training even for source alpha', async ({ app }) => {
    const { snapshot, taskId } = await mcpBalanced(app, false, 'default');
    assertOff(snapshot);
    expect(app.project(snapshot, taskId).state.generationPolicy.geometryAssistanceEnabled).toBe(false);
  });
  test('CLI omitted choice uses ordinary training even for source alpha', async ({ app }) => {
    assertOff(await cliFast(app, 'default'));
  });
  test('MCP explicitly enabled assistance uses normal-only mode for source alpha', async ({ app }) => {
    const { snapshot, taskId } = await mcpBalanced(app, false, true);
    assertNormals(snapshot);
    expect(app.project(snapshot, taskId).state.generationPolicy.geometryAssistanceEnabled).toBe(true);
    expect(app.project(snapshot, taskId).state.brushTraining.geometry.alphaChannelRestricted).toBe(true);
  });
  test('CLI explicitly enabled assistance uses the same normal-only recipe', async ({ app }) => {
    const snapshot = await cliFast(app, true);
    assertNormals(snapshot);
  });
});

test.describe('large video entrypoint resolution', () => {
  test.use({ scenario: { name: 'entrypoint-resolution', inputs: [
    { name: 'clip.mp4', kind: 'video', width: 2048, height: 1280, fps: 2, duration: 1.5 },
  ] } });

  test('MCP resolves the same balanced raster and saved pixel budget as the desktop', async ({ app }) => {
    const { snapshot, taskId } = await mcpBalanced(app, true);
    const train = flags(snapshot.calls.find(c => c.operation === 'train')!.args);
    const pixelArea = 1920 * 1200;
    expect(train['--max-resolution']).toBe('1920');
    expect(Number(train['--total-train-iters'])).toBe(ordinary.balanced.steps);
    expect(Number(train['--max-splats'])).toBe(Math.round(.3 * Math.sqrt(2462476 * .063362106 * pixelArea)));
    const state = app.project(snapshot, taskId).state;
    // New admissions use v9, including explicit old client intent. Historical
    // tasks retain their saved non-point generation policy.
    expect(state.generationPolicy.version).toBe(9);
    expect(state.brushTraining.resolved.preset.maxResolution).toBe(1920);
    expect(state.brushTraining.fineSplatBudget.effectivePixels).toBe(3 * pixelArea);
  });

  test('CLI resolves the same fast raster and pixel budget as the desktop', async ({ app }) => {
    const snapshot = await cliFast(app);
    const train = flags(snapshot.calls.find(c => c.operation === 'train')!.args);
    expect(train['--max-resolution']).toBe('1600');
    expect(Number(train['--total-train-iters'])).toBe(ordinary.fast.steps);
    expect(Number(train['--max-splats'])).toBe(Math.round(.2 * Math.sqrt(2462476 * .063362106 * 1600 * 1000)));
  });
});
