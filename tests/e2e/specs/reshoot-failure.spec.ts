import { test, expect } from '../fixtures/native';
import { generate, derive, completed } from '../fixtures/lifecycle';
import { connectNativeMcp } from '../fixtures/mcp';

for (const outcome of ['zero', 'export', 'crash'] as const) {
  test.describe(`warm failure ${outcome}`, () => {
    test.use({ scenario: { name: `warm-${outcome}`, inputs: [{ name: 'original', kind: 'images' }, { name: 'new', kind: 'images' }],
      faults: [{ operation: 'brush:train', occurrence: 2, outcome }],
    } });
    test('only a numerical result may trigger authorized cold fallback', async ({ app }) => {
      await app.chooseInputs(); await app.quality('fast'); await app.generate(); await app.waitTerminal();
      await app.reshoot();
      await app.chooseInputs([1]); await app.generate(); await app.answerReshoot('good');
      await expect.poll(async () => (await app.snapshot()).tasks.filter(t => ['completed', 'failed'].includes(t.status)).length).toBe(2);
      const s = await app.snapshot();
      const derived = app.project(s);
      const task = s.tasks.find(t => t.task_id === derived.taskId)!;
      const train = s.calls.filter(c => c.operation === 'train');
      expect(train[1].datasetInitFiles).toHaveLength(1);
      if (outcome === 'zero') {
        expect(task.status).toBe('completed'); expect(train).toHaveLength(3);
        expect(train[2].datasetInitFiles).toHaveLength(0);
        expect(derived.state.reshoot.recipe.trainingFallbacks).toBe(1);
      } else {
        expect(task.status).toBe('failed'); expect(train).toHaveLength(2);
        expect(derived.state.reshoot.recipe.trainingFallbacks).toBe(0);
        expect(task.automatically_retried).toBe(false);
      }
    });
  });
}

test.describe('zero new registration', () => {
  test.use({ scenario: { name: 'no-new-frames', inputs: [{ name: 'original', kind: 'images' }, { name: 'new', kind: 'images' }],
    faults: [{ operation: 'colmap:mapper', occurrence: 2, outcome: 'success', registered: 30 }],
  } });
  test('retry authorization disabled cannot publish just the old scene', async ({ app }) => {
    await app.chooseInputs(); await app.quality('fast'); await app.generate(); await app.waitTerminal();
    await app.reshoot();
    await app.chooseInputs([1]); await app.page.locator('.planner-switch:not(.geometry-assistance-switch)').click();
    await app.generate(); await app.answerReshoot('appearance');
    await expect.poll(async () => (await app.snapshot()).tasks.some(t => t.status === 'failed')).toBe(true);
    const s = await app.snapshot(); expect(s.calls.filter(c => c.operation === 'train')).toHaveLength(1);
    // Both 30-image groups were exhaustively paired. Expansion adds no
    // verified geometry and must not run an identical Mapper a second time.
    expect(s.calls.filter(c => c.operation === 'mapper')).toHaveLength(2);
    const failed=s.tasks.find(t=>t.status==='failed')!;
    expect(failed.runs.at(-1).run_observations.sfm).toMatchObject({mapperStarts:1,expansion:'already_covered',expansionMapperStarted:false});
  });
});

test.describe('reshoot expansion with new verified pairs', () => {
  test.use({scenario:{name:'reshoot-novel-cross-pairs',inputs:[
    // 216 source frames fit the harness's 500-frame ceiling while still
    // exceeding the production 20,000-pair cross-source retrieval threshold.
    {name:'base.mp4',kind:'video',fps:6,duration:36},
    {name:'new',kind:'images',count:100},
  ],faults:[{operation:'colmap:mapper',task:2,occurrence:1,outcome:'success',registeredBySource:{new:0}}]}});
  test('new cross-source geometry triggers one additional Mapper',async({app})=>{
    const parent=await generate(app);await completed(app,parent.taskId);
    const ref=await derive(app,parent,[1],'appearance');const s=await completed(app,ref.taskId);
    const calls=s.calls.filter(c=>c.scope?.taskId===ref.taskId);
    expect(calls.filter(c=>c.operation==='mapper')).toHaveLength(2);
    const queries=calls.filter(c=>c.operation==='vocab_tree_retriever');
    expect(queries.map(c=>c.args[c.args.indexOf('--num_images')+1])).toEqual(['30','60']);
    expect(app.task(s,ref.taskId).runs.at(-1).run_observations.sfm).toMatchObject({mapperStarts:2,expansion:'changed_geometry',expansionMapperStarted:true});
    expect(app.project(s,ref.taskId).state.inputs.sourceAdoption).toEqual(expect.arrayContaining([expect.objectContaining({sourceId:expect.any(String),registeredFrames:100,adopted:true})]));
    const client=await connectNativeMcp(app);
    const status=await client.call('get_task_status',{task_id:ref.taskId});
    expect(status.runs.at(-1).run_observations.sfm).toMatchObject({mapper_starts:2,expansion:'changed_geometry',expansion_mapper_started:true,last_mapper:{global_frames_ratio:1.30,global_points_ratio:1.30}});
  });
});
