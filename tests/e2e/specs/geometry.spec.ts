import { test, expect, expectStartupCapabilityChecks } from '../fixtures/native';
import { ordinary, flags } from '../expected/recipes';
import { readFile, writeFile } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import path from 'node:path';

const sha = (bytes: Buffer) => createHash('sha256').update(bytes).digest('hex');
const photos = { name: 'photos', kind: 'images' as const, width: 256, height: 256, count: 30 };

test.describe('Windows conversion path budget', () => {
  test.use({ scenario: { name: 'geometry-path-budget', inputs: [photos], geometry: true } });
  test('rejects an over-budget derived image path before feature extraction', async ({ app }) => {
    const parent = path.join(app.root, 'projects');
    const deep = path.join(parent, 'd'.repeat(Math.max(1, 180 - parent.length - 1)));
    expect(deep.length).toBe(180);
    await app.page.evaluate(p => (window as any).__e2eDialogResults.push(p), deep);
    const picker = app.page.locator('.control-pane button.path-picker.compact').first();
    await picker.click();
    await expect(picker).toContainText(path.basename(deep));
    await app.chooseInputs();
    await app.setGeometryAssistance(true);
    await app.quality('fast');
    await app.generate();
    const done = await app.waitTerminal('failed');
    const message = '项目路径过长，请选择层级较少的保存位置，或缩短项目名称。';
    expect(app.task(done).error).toMatchObject({message: expect.stringContaining(message)});
    expect(app.task(done).error).toMatchObject({message: expect.stringContaining('engine_path_budget_role=')});
    expect(done.calls.filter(call => ['feature_extractor', 'sequential_matcher', 'exhaustive_matcher', 'mapper', 'image_undistorter', 'predict', 'train'].includes(call.operation))).toHaveLength(0);
    await expect(app.page.locator('.failure-guidance-dialog')).toContainText(message);
  });
});

test.describe('WebGPU without compatibility fallback', () => {
  test.use({ scenario: { name: 'geometry-webgpu', inputs: [photos], geometry: true, geometryWebgpu: true } });
  test('uses the qualified Dawn index, not the Brush ordinal', async ({ app }) => {
    await app.chooseInputs(); await app.setGeometryAssistance(true); await app.quality('fast'); await app.generate();
    const done = await app.waitTerminal();
    expect(done.calls.filter(c => c.operation === 'predict')).toHaveLength(1);
    const project = app.project(done);
    expect(project.state.brushTraining.geometry.device).toEqual({kind:'webgpu', index:3});
    const logs = await readFile(path.join(project.path, `logs/activity-${app.task(done).run_id}.log`),'utf8');
    expect(logs).toContain('MoGe-2：WebGPU · E2E GPU 0');
  });
});
test.describe('WebGPU failure isolation', () => {
  test.use({ scenario: { name: 'geometry-webgpu-crash', inputs: [photos], geometry: true, geometryWebgpu: true,
    faults: [{ operation:'inference:predict', occurrence:1, outcome:'crash' }] } });
  test('isolates an abnormal exit without retrying CPU and finishes with ordinary training', async ({ app }) => {
    await app.chooseInputs(); await app.setGeometryAssistance(true); await app.quality('fast'); await app.generate();
    const done = await app.waitTerminal();
    expect(done.calls.filter(c => c.operation === 'predict')).toHaveLength(1);
    const trains = done.calls.filter(c => c.engine === 'brush' && c.operation === 'train');
    expect(trains).toHaveLength(1);
    expect(flags(trains[0].args)).toMatchObject({'--geometry-supervision': 'off'});
    expect(app.project(done).state.brushTraining.geometry.rgbFallback.failure.detail).toContain('0xC0000005');
    expect(app.task(done).result.warning).toContain('深度与法线辅助未能正常运行，本次已按普通方式完成生成。');
  });
});

test.describe('WebGPU failure with an untrusted resource', () => {
  test.use({ scenario: { name: 'geometry-webgpu-resource-changed', inputs: [photos], geometry: true, geometryWebgpu: true,
    faults: [{ operation: 'inference:predict', occurrence: 1, outcome: 'crash', gate: 'before-inference-crash' }] } });
  test('does not start CPU or Brush when the model identity changed', async ({ app }) => {
    await app.chooseInputs(); await app.setGeometryAssistance(true); await app.quality('fast'); await app.generate();
    await expect.poll(async () => (await app.snapshot()).pending).toContain('before-inference-crash');
    await writeFile(path.join(app.root, 'engines', 'geometry', 'model.onnx'), 'corrupted test resource');
    await app.release('before-inference-crash');
    const done = await app.waitTerminal('failed');
    expect(done.calls.filter(c => c.operation === 'predict')).toHaveLength(1);
    expect(done.calls.filter(c => c.engine === 'brush' && c.operation === 'train')).toHaveLength(0);
    expect(app.task(done).result).toBeNull();
  });
});

test.describe('qualified MoGe device', () => {
  test.use({ scenario: { name: 'geometry-webgpu-fallback', inputs: [photos], geometry: true, geometryWebgpu: true,
    faults: [{ operation: 'inference:check-predict', occurrence: 1, outcome: 'webgpu_incompatible' }] } });
  test('qualifies CPU at preflight and uses it without runtime GPU retry', async ({ app }) => {
    await app.chooseInputs(); await app.setGeometryAssistance(true); await app.quality('fast'); await app.generate();
    const done = await app.waitTerminal();
    expect(done.calls.filter(c => c.operation === 'check-predict').map(c=>c.capabilityRequest.device.kind)).toEqual(['webgpu','cpu']);
    expect(done.calls.filter(c => c.operation === 'predict')).toHaveLength(1);
    expect(done.calls.filter(c => c.engine === 'brush' && c.operation === 'train')).toHaveLength(1);
    expect(app.project(done).state.brushTraining.geometry).toMatchObject({ device: {kind: 'cpu'}, reason: 'webgpu_preflight_device' });
  });
});

test.describe('geometry work order', () => {
  test.use({ scenario: { name: 'geometry', inputs: [photos, { ...photos, name: 'additional' }], geometry: true } });
  for (const quality of ['fast', 'balanced', 'high'] as const) {
    test(`${quality} keeps its ordinary recipe and explicitly enables all three losses`, async ({ app }) => {
      await app.chooseInputs(); await app.setGeometryAssistance(true); await app.quality(quality); await app.generate();
      const done = await app.waitTerminal();
      const training = done.calls.filter(c => c.engine === 'brush' && c.operation === 'train');
      expect(training).toHaveLength(1);
      const args = flags(training[0].args);
      const expected = ordinary[quality];
      expect(args).toMatchObject({ '--total-train-iters': String(expected.steps), '--max-resolution': '256', '--refine-every': String(expected.refine), '--growth-grad-threshold': String(expected.gradient), '--growth-select-fraction': String(expected.fraction), '--growth-stop-iter': String(expected.stop), '--geometry-supervision': 'on', '--geometry-orientation': 'true', '--geometry-free-space': 'true', '--geometry-depth-distortion': 'true', '--geometry-orientation-weight': '0.05', '--geometry-free-space-weight': '0.02', '--geometry-depth-distortion-weight': '0.01' });
      // All views see each of the 32 sparse tracks, so the mean track length is
      // the view count and cancels the view count in the effective-pixel sum.
      expect(Number(args['--max-splats'])).toBe(Math.round(expected.coefficient * Math.sqrt(2462476 * .063362106 * 256 * 256)));
      const inference = done.calls.filter(c => c.operation === 'predict');
      expect(inference).toHaveLength(1);
      const conversions = done.calls.filter(c => c.operation === 'image_undistorter');
      expect(conversions).toHaveLength(1);
      const conversion = flags(conversions[0].args);
      const project = app.project(done);
      const input = path.relative(project.path, conversion['--input_path']).replaceAll('\\', '/');
      const output = path.relative(project.path, conversion['--output_path']).replaceAll('\\', '/');
      expect(input).toMatch(/^work\/ud\/g\/[0-9a-f]{16}\/i$/);
      expect(output).toBe(input.slice(0, -1) + 'o');
      expect(inference[0].sequence).toBeLessThan(training[0].sequence);
      if (quality === 'fast') {
        const content = await readFile(path.join(project.path, `logs/activity-${app.task(done).run_id}.log`), 'utf8');
        const events = content.trim().split(/\r?\n/).map(line => JSON.parse(line) as { message?: string; stage?: string; substage?: string; current?: number | null });
        const messages = events.map(event => event.message);
        const expectedMessages = [
          '正在生成深度图与法线图（CPU）：0/30',
          '正在生成深度图与法线图（CPU）：30/30',
          '深度图与法线图生成完成：30/30',
          '正在校准深度尺度',
          '正在计算多视角自由空间：30/30',
          '几何训练数据准备完成',
          '正在计算多视角空域投票：64/64',
          '空域剔除完成：已剔除 32 个 Splat，保留 32 个 Splat',
        ];
        let previous = -1;
        for (const message of expectedMessages) {
          const index = messages.indexOf(message);
          expect(index, message).toBeGreaterThan(previous);
          expect(events[index].current).toBeNull();
          previous = index;
        }
        expect(events[messages.indexOf(expectedMessages[1])]).toMatchObject({stage: 'trainingSplats', substage: 'trainingPreparation'});
        expect(events[messages.indexOf(expectedMessages.at(-1)!)]).toMatchObject({stage: 'exporting'});
        const task = app.task(done);
        const visibleMessages = await app.page.evaluate(async ({ taskId, runId }) => {
          const page = await (window as any).__TAURI_INTERNALS__.invoke('read_shared_task_logs', {request: {task_id: taskId, run_id: runId, max_bytes: 131072, tail_lines: 500}});
          return (page.activity_events ?? []).map((event: {message: string}) => event.message);
        }, {taskId: task.task_id, runId: task.run_id});
        expect(visibleMessages).toEqual(expect.arrayContaining(expectedMessages));
        await app.page.locator('.engine-summary').hover();
        await expect(app.page.locator('.engine-diagnostics-item[aria-label="MoGe-2"]')).toContainText(/正常|Ready/);
        await app.page.keyboard.press('Escape');
      }
      const tx = JSON.parse(await readFile(path.join(project.path, 'work/publish-transaction.json'), 'utf8'));
      const g = tx.identity.geometry;
      expect(g).toMatchObject({ rawCount: 64, defaultThreshold: 2 });
      const raw = await readFile(path.join(project.path, g.rawPath));
      const final = await readFile(path.join(project.path, 'final.ply'));
      expect(sha(raw)).toBe(g.rawSha256); expect(sha(final)).toBe(g.filteredSha256);
      expect(project.metadata.output.splatCount).toBe(32);
      expect(project.state.brushTraining.geometry.effective).toMatchObject({ orientation: true, freeSpace: true, depthDistortion: true, postCull: true, minimumVotes: 2 });

      if (quality === 'fast') {
        const projectId = app.task(done).project_id;
        const result = await app.page.evaluate(async id => {
          const invoke = (window as any).__TAURI_INTERNALS__.invoke;
          const preview = await invoke('prepare_gaussian_preview', { projectId: id });
          const mask = async (threshold: number) => Array.from(new Uint8Array(await invoke('read_gaussian_culling_mask', { projectId: id, token: preview.culling.token, threshold })));
          const initial = await mask(2), restored = await mask(preview.culling.maximumThreshold);
          const edit = await invoke('begin_gaussian_edit_save', { projectId: id, editState: { crop: null, baseRevision: preview.editing.revision, cullingThreshold: preview.culling.maximumThreshold } });
          const manual = Uint8Array.of(1,0,0,0,0,0,0,0);
          const saved = await invoke('commit_gaussian_edit_save', manual, { headers: { 'x-ooosplat-edit-id': edit.editId } });
          await invoke('release_gaussian_preview', { projectId: id });
          const reopened = await invoke('prepare_gaussian_preview', { projectId: id });
          const exported = await invoke('export_transformed_gaussian', { projectId: id, transform: reopened.transform, editRevision: saved.revision });
          await invoke('release_gaussian_preview', { projectId: id });
          return { initial, restored, saved, reopened, exported };
        }, projectId);
        expect(result.initial).toEqual([255,255,255,255,0,0,0,0]);
        expect(result.restored).toEqual(Array(8).fill(0));
        expect(result.reopened.editing).toMatchObject({ sourceSplatCount: 64, deletedCount: 1, cullingThreshold: g.maximumThreshold });
        expect(result.exported.splatCount).toBe(63);
        expect(sha(await readFile(path.join(project.path, 'final.ply')))).toBe(g.filteredSha256);
        // Warm reshoot must inherit the saved restored points and manual
        // deletion, but must not bake a display-space transform into SfM.
        await app.page.evaluate(id => (window as any).__TAURI_INTERNALS__.invoke('save_gaussian_transform', { projectId: id, transform: { position: [10, 20, 30], rotation: [12, 20, 30], scale: 2 } }), projectId);
        const headerEnd = raw.indexOf('end_header\n') + 'end_header\n'.length;
        const stride = (raw.length - headerEnd) / 64;
        const effective = Buffer.concat([Buffer.from(raw.subarray(0, headerEnd).toString().replace('element vertex 64', 'element vertex 63')), raw.subarray(headerEnd + stride)]);
        const before = await Promise.all(['project.json', 'state.json', 'final.ply', g.rawPath, g.votesPath].map(async name => sha(await readFile(path.join(project.path, name)))));
        await app.reshoot(); await app.chooseInputs([1]); await app.setGeometryAssistance(true); await app.generate(); await app.answerReshoot('good', 'same');
        const reshoot = await app.waitCompleted(2);
        const second = reshoot.calls.filter(c => c.engine === 'brush' && c.operation === 'train').at(-1)!;
        expect(second.datasetInitFiles).toEqual(['init.ply']);
        expect(second.datasetInitSha256?.[0][1]).toBe(sha(effective));
        expect(await Promise.all(['project.json', 'state.json', 'final.ply', g.rawPath, g.votesPath].map(async name => sha(await readFile(path.join(project.path, name)))))).toEqual(before);
      }
    });
  }
});

test.describe('geometry publication interruption', () => {
  test.use({ scenario: { name: 'geometry-publish', inputs: [photos], geometry: true, faults: [{ operation: 'publication:prepared', occurrence: 1, outcome: 'io', gate: 'geometry-publish' }] } });
  test('retains raw and votes, reconciles without a second inference or training execution', async ({ app }) => {
    await app.chooseInputs(); await app.setGeometryAssistance(true); await app.quality('fast'); await app.generate();
    await expect.poll(async () => (await app.snapshot()).pending).toContain('geometry-publish');
    const before = await app.snapshot();
    const project = app.project(before);
    const tx = JSON.parse(await readFile(path.join(project.path, 'work/publish-transaction.json'), 'utf8'));
    expect(tx.phase).toBe('prepared'); expect(tx.identity.geometry).toBeDefined();
    expect(project.state.brushTraining.geometry.raw.sha256).toBe(tx.identity.geometry.rawSha256);
    await app.release('geometry-publish'); await app.waitTerminal('failed');
    await app.stop(); await app.start();
    const restarted = await app.snapshot();
    expectStartupCapabilityChecks(before,restarted,['brush:help','inference:check-predict']);
    let after = restarted;
    if (app.task(after).status !== 'completed') { await app.continueTask(); after = await app.waitTerminal(); }
    expect(after.calls.filter(c => c.engine !== 'publication')).toEqual(restarted.calls.filter(c => c.engine !== 'publication'));
    expect(app.project(after).metadata.output.splatCount).toBe(32);
  });
});

test.describe('geometry postprocessing interruption', () => {
  test.use({ scenario: { name: 'geometry-raw', inputs: [photos], geometry: true, barriers: [{ id: 'raw-frozen', operation: 'geometryRaw', boundary: 'checkpoint', task: 1 }] } });
  test('resumes from the immutable raw output before a vote receipt exists', async ({ app }) => {
    await app.chooseInputs(); await app.setGeometryAssistance(true); await app.quality('fast'); await app.generate();
    await app.waitHit('raw-frozen');
    const before = await app.snapshot(); const project = app.project(before);
    const raw = project.state.brushTraining.geometry.raw;
    expect(raw.output.splatCount).toBe(64);
    const hash = sha(await readFile(path.join(project.path, raw.relativePath)));
    expect(hash).toBe(raw.sha256);
    await app.crash(); await app.start();
    const restarted = await app.snapshot();
    expectStartupCapabilityChecks(before,restarted,['brush:help','inference:check-predict']);
    await app.continueTask();
    const after = await app.waitTerminal();
    expect(after.calls.filter(c => c.engine !== 'publication')).toEqual(restarted.calls.filter(c => c.engine !== 'publication'));
    expect(sha(await readFile(path.join(project.path, raw.relativePath)))).toBe(hash);
    expect(app.project(after).metadata.output.splatCount).toBe(32);
  });
});
