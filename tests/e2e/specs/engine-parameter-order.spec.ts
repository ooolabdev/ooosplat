import { randomUUID } from 'node:crypto';
import { readdir } from 'node:fs/promises';
import path from 'node:path';
import { connectNativeMcp, type McpClient } from '../fixtures/mcp';
import { expect, test, type NativeApp } from '../fixtures/native';
import { componentGpu } from './desktop-projects';

test.use({ scenario: {
  name: 'engine-parameter-order',
  inputs: [
    { name: 'orbit-32', kind: 'images', count: 32, width: 160, height: 96, focalMm: 35 },
    { name: 'zoom', kind: 'images', count: 10, width: 160, height: 96, focalMm: 50 },
  ],
  gpuAdapters: [componentGpu],
} });

interface Rejection {
  code: string;
  message: string;
  details?: { field?: string; engine?: string; requires_desktop_confirmation?: boolean };
}

async function rejected(client: McpClient, args: object): Promise<Rejection> {
  try {
    await client.call('start_component_project', args);
  } catch (error) {
    const prefix = 'MCP tool rejected request: ';
    if (!(error instanceof Error) || !error.message.startsWith(prefix)) throw error;
    const reply = JSON.parse(error.message.slice(prefix.length));
    expect(reply.structuredContent?.error).toMatchObject({ code: expect.any(String), message: expect.any(String) });
    return reply.structuredContent.error;
  }
  throw new Error('The desktop unexpectedly accepted the component project');
}

// Standalone operations can exist even when there are no generation tasks.
async function inventory(app: NativeApp) {
  async function list(kind: string) {
    const reply = await app.runCli(['--json', kind, 'list'], 'ooosplat-e2e');
    expect(reply.code, kind + ' list').toBe(0);
    return JSON.parse(reply.stdout);
  }
  const data = path.join(app.root, 'app-data');
  const files = await readdir(data);
  expect(files).not.toContain('engine-components');
  expect(files).not.toContain('component-storage.json');
  const desktop = await app.page.evaluate(() => (window as any).__TAURI_INTERNALS__.invoke('desktop_snapshot'));
  expect(desktop).toMatchObject({ active: null, operations: [] });
  expect(await list('project')).toMatchObject({ projects: [] });
  expect(await list('task')).toMatchObject({ tasks: [], operations: [] });
  expect(await list('artifact')).toMatchObject({ artifacts: [] });
  return {
    folders: (await readdir(path.join(data, 'projects'))).sort(),
    work: (await app.snapshot()).calls
      .filter(call => call.operation !== 'help' && !call.operation.startsWith('check-'))
      .map(call => [call.engine, call.operation]),
  };
}

test('MCP validates InstantGS options before checking either missing component', async ({ app }) => {
  const client = await connectNativeMcp(app);
  const [input] = (await app.snapshot()).inputs;
  const before = await inventory(app);
  for (const sfm of ['colmap', 'flashsfm', 'vggt-mu']) {
    for (const trainerArgs of ['--iterations 750', '--iterations 751', '--iterations 1000001', '--bad-switch 1']) {
      const label = sfm + ' ' + trainerArgs;
      const error = await rejected(client, {
        input, name: 'Orbit preview', sfm, trainer: 'instantgs', trainerArgs, quality: 'balanced',
      });
      if (trainerArgs === '--iterations 751') {
        expect.soft(error.code, label).toBe('COMPONENT_MISSING');
        expect.soft(error.details?.requires_desktop_confirmation, label).toBe(true);
      } else {
        expect.soft(error.code, label).toBe('INVALID_ARGUMENT');
        expect.soft(error.details, label).toMatchObject({ field: 'trainerArgs', engine: 'instantgs' });
        expect.soft(error.details?.requires_desktop_confirmation, label).toBeUndefined();
        for (const hint of ['trainerArgs', '751', '1000000', '--iterations 1000']) {
          expect.soft(error.message, label).toContain(hint);
        }
        expect.soft(error.message, label).not.toContain('--bad-switch');
      }
    }
  }
  expect(await inventory(app)).toEqual(before);
});

test('MCP checks control and input grants before options, then GPU selection', async ({ app }) => {
  const client = await connectNativeMcp(app);
  const [input] = (await app.snapshot()).inputs;
  const before = await inventory(app);
  const { control } = await client.call('get_app_status', { capabilities_only: true });
  const args = {
    input, name: 'Orbit preview', sfm: 'vggt-mu', trainer: 'instantgs', quality: 'balanced',
    gpu: 'unavailable-gpu', sfmArgs: '--image-size 255', trainerArgs: '--private-option private-value',
  };
  const stale = await rejected(client, { ...args, control_revision: control.revision + 1 });
  expect(stale.code).toBe('CONTROL_CHANGED');
  const session = randomUUID();
  const denied = await rejected(client, { ...args, control_revision: control.revision, agent_session: session });
  expect(denied.code).toBe('CONTROL_NOT_GRANTED');
  expect(JSON.stringify(denied)).not.toContain(session);
  expect((await rejected(client, { ...args, input: app.root })).code).toBe('PATH_NOT_AUTHORIZED');
  const photo = path.join(input, (await readdir(input))[0]);
  expect((await rejected(client, { ...args, input: photo })).code).toBe('UNSUPPORTED_INPUT');

  const sfm = await rejected(client, args);
  expect(sfm).toMatchObject({ code: 'INVALID_ARGUMENT', details: { field: 'sfmArgs', engine: 'vggt-mu' } });
  expect(sfm.message).toContain('--image-size 256');
  const fixed = { ...args, sfmArgs: '--image-size 256' };
  const train = await rejected(client, fixed);
  expect(train).toMatchObject({ code: 'INVALID_ARGUMENT', details: { field: 'trainerArgs', engine: 'instantgs' } });
  expect(JSON.stringify(train)).not.toContain('private-');
  expect((await rejected(client, { ...fixed, trainerArgs: '--iterations 1000000' })).code)
    .toBe('GPU_SELECTION_UNAVAILABLE');
  expect(await inventory(app)).toEqual(before);
});

test('MCP verifies each extra source grant and its camera before any installation request', async ({ app }) => {
  const client = await connectNativeMcp(app);
  const [input, zoom] = (await app.snapshot()).inputs;
  const args = { input, name: 'Orbit', sfm: 'flashsfm', trainer: 'brush', quality: 'balanced' };
  const before = await inventory(app);
  const unauthorized = await rejected(client, { ...args, additionalInputs: [zoom, app.root] });
  expect(unauthorized.code).toBe('PATH_NOT_AUTHORIZED');
  const incompatible = await rejected(client, { ...args, additionalInputs: [zoom] });
  expect(incompatible.code).toBe('UNSUPPORTED_INPUT');
  expect(incompatible.details?.requires_desktop_confirmation).toBeUndefined();
  const files = (await readdir(input)).filter(file => file.endsWith('.png')).map(file => path.join(input, file));
  expect(files.length).toBe(32);
  const missing = await rejected(client, { ...args, input: files[0], additionalInputs: files.slice(1) });
  expect(missing.code).toBe('COMPONENT_MISSING');
  expect(missing.details?.requires_desktop_confirmation).toBe(true);
  expect(await inventory(app)).toEqual(before);
});
