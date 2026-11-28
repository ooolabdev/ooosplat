import { test, expect, type NativeApp } from '../fixtures/native';
import { completed, derive, generate } from '../fixtures/lifecycle';
import { McpClient } from '../fixtures/mcp';
import net from 'node:net';
import { spawn } from 'node:child_process';
import { readFile } from 'node:fs/promises';
import path from 'node:path';

const hardMessage = '至少需要2张有重叠的图片才能生成模型，请继续添加图片。';

async function acknowledgeSmallTask(app: NativeApp, total: number) {
  const dialog = app.page.locator('.preflight-dialog');
  await expect(dialog.locator('#preflight-description')).toContainText(`本次共包含 ${total} 张图片`);
  await expect(dialog.locator('input[type=checkbox]')).toHaveCount(1);
  await dialog.locator('input[type=checkbox]').check();
  await dialog.locator('button.primary-action').click();
  await expect(dialog).toHaveCount(0);
}

async function assertNoTask(app: NativeApp) {
  const s = await app.snapshot();
  expect(s.tasks).toHaveLength(0);
  expect(s.calls.filter(c => c.operation === 'mapper' || c.operation === 'train')).toHaveLength(0);
}

test.describe('two singleton sources', () => {
  test.use({ scenario: { name: 'singleton-sources', inputs: [
    { name: 'left', kind: 'images', count: 1 },
    { name: 'right', kind: 'images', count: 1 },
  ] } });
  test('one image is a valid input and a second independent source enables generation', async ({ app }) => {
    await app.chooseInputs([0]);
    await expect(app.page.getByRole('alertdialog')).toHaveCount(0);
    await app.quality('fast');
    await app.generate();
    const insufficient = app.page.getByRole('alertdialog', { name: '图片数量不足' });
    await expect(insufficient).toContainText(hardMessage);
    await assertNoTask(app);
    await insufficient.getByRole('button', { name: '关闭', exact: true }).last().click();
    await app.chooseInputs([1]);
    await app.generate();
    await acknowledgeSmallTask(app, 2);
    const s = await completed(app);
    const sources = app.project(s).state.inputs.sources;
    expect(sources.map((source: any) => source.names.length)).toEqual([1, 1]);
    expect(new Set(sources.flatMap((source: any) => source.names)).size).toBe(2);
    expect(s.calls.filter(call => call.operation === 'train')).toHaveLength(1);
  });
  test('selecting a single loose PNG never reports an unsupported format', async ({ app }) => {
    const file = path.join((await app.snapshot()).inputs[0], 'image-0000.png');
    await app.page.evaluate(p => (window as any).__e2eDialogResults.push([p]), file);
    await app.page.getByRole('button', { name: '添加文件', exact: true }).click();
    await expect(app.page.locator('.material-item')).toHaveCount(1);
    await expect(app.page.locator('.material-row.checking')).toHaveCount(0);
    await expect(app.page.getByRole('alertdialog')).toHaveCount(0);
    await app.generate();
    await expect(app.page.getByRole('alertdialog', { name: '图片数量不足' })).toContainText(hardMessage);
    await assertNoTask(app);
  });
  test('legacy single-path MCP accepts inspection and rejects generation with the typed count error', async ({ app }) => {
    const server = net.createServer();
    await new Promise<void>(resolve => server.listen(0, '127.0.0.1', resolve));
    const port = (server.address() as net.AddressInfo).port;
    await new Promise<void>(resolve => server.close(() => resolve()));
    const connection = await app.page.evaluate(({port, root}) => (window as any).__TAURI_INTERNALS__.invoke('set_mcp_settings', {
      settings: {enabled:true, port, inputRoots:[root]},
    }), {port, root:path.join(app.root,'fixtures')});
    expect(connection).toMatchObject({listening:true, address:`http://127.0.0.1:${port}/mcp`});
    let client = new McpClient(`http://127.0.0.1:${port}/mcp`);
    // The native startup can still be applying saved MCP settings. Wait for
    // the local session handshake, not a fixed sleep or a repeated tool call.
    await expect.poll(async () => {
      try { await client.initialize(); return true; }
      catch (error) {
        const code = (error as {cause?:{code?:string}})?.cause?.code;
        if (code !== 'ECONNRESET' && code !== 'ECONNREFUSED') throw error;
        client = new McpClient(`http://127.0.0.1:${port}/mcp`);
        return false;
      }
    }, {timeout:10_000,message:'MCP listener must accept a local session before inspection'}).toBe(true);
    const input = path.join((await app.snapshot()).inputs[0], 'image-0000.png');
    const inspected = await client.call('inspect_generation_input', {input_path:input, quality:'fast'});
    expect(inspected.questions).toEqual([]);
    await expect(client.call('create_generation_task', {
      input_path:input, quality:'fast', client_request_id:'single-photo',
      preflight_id:inspected.preflight_id, input_source_identity:inspected.input_source_identity,
      answers:{small_images:true},
    })).rejects.toThrow('INSUFFICIENT_IMAGES');
    await assertNoTask(app);
  });
  test('CLI can inspect a loose image but cannot start a singleton task even with the small-count flag', async ({ app }) => {
    const file = path.join((await app.snapshot()).inputs[0], 'image-0000.png');
    await app.stop();
    const token = await readFile(path.join(app.root,'.owner'),'utf8');
    const cli = async (...extra: string[]) => new Promise<{code:number|null;output:string}>((resolve,reject) => {
      const child = spawn(path.resolve('src-tauri/target/debug/splatstudio-e2e.exe'), [
        'generate',file,'--quality','fast','--projects-root',path.join(app.root,'cli-projects'),...extra,
      ], {cwd:path.resolve('.'),windowsHide:true,
        env:{...process.env,OOOSPLAT_E2E_ROOT:app.root,OOOSPLAT_E2E_TOKEN:token,TEMP:path.join(app.root,'temp'),TMP:path.join(app.root,'temp')},
        stdio:['ignore','pipe','pipe']});
      let output='';
      child.stdout.on('data',data=>output+=data);
      child.stderr.on('data',data=>output+=data);
      child.once('error',reject);
      child.once('exit',code=>resolve({code,output}));
    });
    const inspected = await cli('--inspect');
    expect(inspected.code, inspected.output).toBe(0);
    expect(inspected.output).toMatch(/"imageCount"\s*:\s*1/);
    const rejected = await cli('--accept-small-image-warning');
    expect(rejected.code).toBe(1);
    expect(rejected.output).toContain(hardMessage);
    await app.start();
    await assertNoTask(app);
  });
});

for (const [left, right] of [[15, 15], [14, 15], [20, 20]]) {
  test.describe(`${left} + ${right} images`, () => {
    test.use({ scenario: { name: `image-count-${left}-${right}`, inputs: [
      { name: 'left', kind: 'images', count: left },
      { name: 'right', kind: 'images', count: right },
    ] } });
    test('the task-wide count controls the only warning', async ({ app }) => {
      await app.chooseInputs([0, 1]); await app.quality('fast'); await app.generate();
      if (left + right < 30) {
        await assertNoTask(app);
        await acknowledgeSmallTask(app, left + right);
      }
      const s = await completed(app);
      expect(app.project(s).state.inputs.sources.map((source: any) => source.names.length)).toEqual([left, right]);
      expect(app.page.locator('.preflight-dialog')).toHaveCount(0);
    });
  });
}

test.describe('mixed still and video', () => {
  test.use({ scenario: { name: 'singleton-video', inputs: [
    { name: 'still', kind: 'images', count: 1 },
    { name: 'clip.mp4', kind: 'video', duration: 5, fps: 30 },
  ] } });
  test('even one photo accompanying a video requires no small-image acknowledgment', async ({ app }) => {
    await app.chooseInputs([0, 1]); await app.quality('fast'); await app.generate();
    const s = await completed(app);
    expect(app.project(s).state.inputs.sources.map((source: any) => source.names.length)).toEqual([1, 30]);
    await expect(app.page.locator('.preflight-dialog')).toHaveCount(0);
  });
});

test.describe('singleton reshoot', () => {
  test.use({ scenario: { name: 'singleton-reshoot', inputs: [
    { name: 'original', kind: 'images', count: 30 },
    { name: 'new', kind: 'images', count: 1 },
  ] } });
  test('an existing scene can accept one new still after the ordinary reshoot questions', async ({ app }) => {
    const base = await generate(app);
    await completed(app, base.taskId);
    const next = await derive(app, base, [1], 'appearance');
    const s = await completed(app, next.taskId);
    const sources = app.project(s, next.taskId).state.inputs.sources;
    expect(sources.find((source: any) => source.id !== '__source').names).toHaveLength(1);
    await expect(app.page.locator('.preflight-dialog')).toHaveCount(0);
  });
});
