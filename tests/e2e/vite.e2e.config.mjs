import { lstatSync, realpathSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import workspaceConfig from '../../vite.config.ts';

const runIdPattern = /^\d{17}-[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/;

export default async function configForE2e(configEnv) {
  if (configEnv.command !== 'serve' || process.env.OOOSPLAT_E2E_FRONTEND !== '1') {
    throw new Error('The E2E Vite config requires the isolated frontend runner');
  }
  const runId = process.env.OOOSPLAT_E2E_REPORT_RUN;
  if (runId?.length !== 54 || !runIdPattern.test(runId)) throw new Error('Invalid E2E Vite run identity');

  let cacheParent = realpathSync(fileURLToPath(new URL('../../', import.meta.url)));
  for (const part of ['.cache', 'e2e', 'vite-cache']) {
    cacheParent = path.join(cacheParent, part);
    const entry = lstatSync(cacheParent, { throwIfNoEntry: false });
    if (entry && (!entry.isDirectory() || entry.isSymbolicLink() || realpathSync(cacheParent) !== cacheParent)) {
      throw new Error('The E2E Vite cache requires ordinary workspace directories');
    }
  }
  const cacheDir = path.join(cacheParent, runId);
  if (lstatSync(cacheDir, { throwIfNoEntry: false })) throw new Error('The E2E Vite cache directory already exists');

  const config = await (typeof workspaceConfig === 'function' ? workspaceConfig(configEnv) : workspaceConfig);
  return { ...config, cacheDir };
}
