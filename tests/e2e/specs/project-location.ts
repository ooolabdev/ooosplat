import { realpath } from 'node:fs/promises';
import path from 'node:path';
import type { Locator } from '@playwright/test';
import { expect, type NativeApp } from '../fixtures/native';

export async function expectFileManagerTarget(app: NativeApp, button: Locator, current: string,
  kind: 'output' | 'model') {
  // Only the final native OS handoff is replaced in the isolated client.
  const events = await app.page.evaluateHandle(async kind => {
    const api = (window as any).__TAURI_INTERNALS__;
    const paths: string[] = [];
    const event = kind === 'model' ? 'e2e-model-revealed' : 'e2e-output-inspected';
    const handler = api.transformCallback(({ payload }: { payload: string }) => paths.push(payload));
    const eventId = await api.invoke('plugin:event|listen', { event, handler, target: { kind: 'Any' } });
    return { paths, event, eventId, handler };
  }, kind);
  try {
    await button.click();
    await expect.poll(async () => (await events.jsonValue()).paths.length).toBe(1);
    const [located] = (await events.jsonValue()).paths;
    expect(path.toNamespacedPath(await realpath(located))).toBe(path.toNamespacedPath(await realpath(current)));
    return located;
  } finally {
    await events.evaluate(async ({ event, eventId, handler }) => {
      const api = (window as any).__TAURI_INTERNALS__;
      await api.invoke('plugin:event|unlisten', { event, eventId });
      api.unregisterCallback(handler);
    });
    await events.dispose();
  }
}
