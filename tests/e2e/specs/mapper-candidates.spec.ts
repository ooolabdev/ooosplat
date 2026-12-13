import { test, expect, type NativeApp, type Snapshot } from '../fixtures/native';

const photos = { name: 'private-photos', kind: 'images', count: 32 } as const;

async function previewFailure(app: NativeApp, result: Snapshot, operation: string | null) {
  expect(result.calls.filter(c => c.operation === 'train')).toHaveLength(0);
  const error = app.task(result).error as { failure_id: string };
  expect(error.failure_id).toBeTruthy();
  // Exercise the normal consent preview, never send_error_report.
  const { report } = await app.page.evaluate(failureId =>
    (window as any).__TAURI_INTERNALS__.invoke('prepare_error_report', { failureId }), error.failure_id);
  expect(report.reportId).toBe(error.failure_id);
  expect(report.detail + report.logTail).not.toMatch(/private-photos|[A-Za-z]:[\\/]/i);
  if (operation === null) {
    expect(report.logTail).toBe('');
  } else {
    expect(report.logTail.match(/E2E simulated colmap:\w+/g)).toEqual([`E2E simulated colmap:${operation}`]);
  }
  return report as { detail: string; logTail: string };
}

for (const inputs of [[photos], [photos, { ...photos, name: 'other-photos' }]]) {
  test.describe(`Mapper siblings: ${inputs.length} source(s)`, () => {
    test.use({ scenario: { name: 'mapper-empty-then-valid', inputs,
      faults: [{ operation: 'colmap:mapper', occurrence: 1, outcome: 'mapper_empty_then_valid' }] } });
    test('uses the healthy model after three registered images with no points', async ({ app }) => {
      await app.chooseInputs(inputs.map((_, index) => index));
      await app.quality('fast');
      await app.generate();
      const result = await app.waitTerminal();
      expect(result.calls.filter(c => c.operation === 'mapper')).toHaveLength(1);
      expect(result.calls.filter(c => c.operation === 'train')).toHaveLength(1);
      expect(app.project(result).metadata.output).toMatchObject({
        registeredImages: inputs.length * photos.count, points3d: 32,
      });
      expect(app.task(result).error).toBeNull();
    });
  });
}

for (const outcome of ['mapper_empty_only', 'mapper_dangling_empty', 'mapper_broken_nonempty', 'crash'] as const) {
  test.describe(`Mapper terminal evidence: ${outcome}`, () => {
    test.use({ scenario: { name: `terminal-${outcome}`, inputs: [photos],
      faults: [{ operation: 'colmap:mapper', occurrence: 1, outcome }] } });
    test('reports the failing invocation without launching training or exposing input paths', async ({ app }) => {
      await app.chooseInputs();
      await app.quality('fast');
      await app.generate();
      const result = await app.waitTerminal('failed');
      const calls = result.calls.filter(c => c.operation === 'mapper');
      expect(calls).toHaveLength(1);
      expect(calls[0].outcome).toBe(outcome === 'crash' ? 'failed' : 'success');
      const report = await previewFailure(app, result, 'mapper');
      if (outcome === 'crash') {
        expect(report.logTail).toContain('E2E execution failed');
        expect(report.detail).toContain('COLMAP step=mapper_execution outcome=process_failure exit_code=-1073741819');
      } else {
        expect(report.logTail).toContain('E2E execution success');
        if (outcome === 'mapper_empty_only') {
          expect(report.detail).toMatch(/COLMAP step=\w+ outcome=no_usable_model exit_code=0 registered_images=3 points_3d=0/);
        } else {
          expect(report.detail).toContain('COLMAP step=submodel_check outcome=validation_rejected exit_code=0 registered_images=unknown points_3d=unknown');
        }
      }
    });
  });
}

for (const [operation, step] of [
  ['feature_extractor', 'feature_database'],
  ['exhaustive_matcher', 'matching_database'],
] as const) {
  test.describe(`COLMAP database: ${operation}`, () => {
    test.use({ scenario: { name: `bad-row-${operation}`, inputs: [photos],
      faults: [{ operation: `colmap:${operation}`, occurrence: 1, outcome: 'truncated_matrix' }] } });
    test('attributes a damaged row to its successful producer, not Mapper', async ({ app }) => {
      await app.chooseInputs();
      await app.quality('fast');
      await app.generate();
      const result = await app.waitTerminal('failed');
      expect(result.calls.filter(c => c.operation === operation).map(c => c.outcome)).toEqual(['success']);
      expect(result.calls.filter(c => c.operation === 'mapper')).toHaveLength(0);
      const report = await previewFailure(app, result, operation);
      expect(report.logTail).toContain('E2E execution success');
      expect(report.detail).toContain(`COLMAP step=${step} outcome=validation_rejected exit_code=0 registered_images=unknown points_3d=unknown`);
    });
  });
}

for (const outcome of ['truncated_matrix', 'damaged_prior_group'] as const) {
  test.describe(`shared feature database: ${outcome}`, () => {
    test.use({ scenario: {
      name: `two-source-${outcome}`, inputs: [photos, { ...photos, name: 'other-photos' }],
      faults: [{ operation: 'colmap:feature_extractor', occurrence: 2, outcome }],
    } });
    test('distinguishes a direct group rejection from a later database-wide rejection', async ({ app }) => {
      await app.chooseInputs([0, 1]);
      await app.quality('fast');
      await app.generate();
      const result = await app.waitTerminal('failed');
      expect(result.calls.filter(c => c.operation === 'feature_extractor').map(c => c.outcome)).toEqual(['success', 'success']);
      const direct = outcome === 'truncated_matrix';
      const report = await previewFailure(app, result, direct ? 'feature_extractor' : null);
      if (direct) expect(report.logTail).toContain('E2E truncated matrix fixture');
      expect(report.detail).toContain(`COLMAP step=feature_database outcome=validation_rejected exit_code=${direct ? 0 : 'unknown'}`);
    });
  });
}

test.describe('Mapper retry evidence', () => {
  test.use({ scenario: {
    name: 'seed-crash-after-rejection', inputs: [photos],
    faults: [
      { operation: 'colmap:mapper', occurrence: 1, outcome: 'mapper_rejected_success' },
      { operation: 'colmap:mapper', occurrence: 2, outcome: 'crash' },
    ],
  } });
  test('freezes the terminal attempt, not the earlier rejected initialization', async ({ app }) => {
    await app.chooseInputs();
    await app.quality('fast');
    await app.generate();
    const result = await app.waitTerminal('failed');
    expect(result.calls.filter(c => c.operation === 'mapper').map(c => c.outcome)).toEqual(['success', 'failed']);
    const report = await previewFailure(app, result, 'mapper');
    expect(report.logTail).toContain('engine process terminated abnormally');
    expect(report.logTail).not.toContain('Discarding reconstruction due to bad initial pair');
    expect(report.detail).toContain('outcome=process_failure exit_code=-1073741819');
  });
});
