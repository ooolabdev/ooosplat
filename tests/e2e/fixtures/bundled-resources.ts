import { createHash } from 'node:crypto';
import { constants, createReadStream } from 'node:fs';
import { copyFile, lstat, mkdir, readFile, realpath } from 'node:fs/promises';
import path from 'node:path';

interface Asset {
  path: string;
  sha256: string;
}

interface Bundle {
  bundled: boolean;
  brushSha256: string;
  worker: Asset;
  runtime: Asset;
  runtimeLibraries: Asset[];
  webgpu: { plugin: Asset };
  models: Record<string, { graphs: Record<string, Asset>; auxiliary?: Asset[] }>;
}

async function ordinaryPath(absolute: string, directory: boolean) {
  const info = await lstat(absolute);
  const resolved = await realpath(absolute);
  if (info.isSymbolicLink() || path.relative(absolute, resolved) !== '' || !(directory ? info.isDirectory() : info.isFile())) {
    throw new Error('Unexpected bundled fixture path: ' + absolute);
  }
  return resolved;
}

async function makeDirectories(root: string, parts: string[]) {
  let current = root;
  for (const part of parts) {
    current = path.join(current, part);
    await mkdir(current).catch((error: NodeJS.ErrnoException) => {
      if (error.code !== 'EEXIST') throw error;
    });
    await ordinaryPath(current, true);
  }
  return current;
}

async function copyAsset(sourceRoot: string, caseRoot: string, asset: Asset) {
  const parts = asset.path.split('/');
  if (!/^[a-f0-9]{64}$/.test(asset.sha256)
      || !parts.every(part => /^[a-z0-9_-][a-z0-9_.-]*$/i.test(part) && !part.endsWith('.'))) {
    throw new Error('Unsafe bundled fixture asset: ' + asset.path);
  }
  const source = await ordinaryPath(path.join(sourceRoot, asset.path), false);
  const directory = await makeDirectories(caseRoot, parts.slice(0, -1));
  const target = path.join(directory, parts.at(-1)!);
  await copyFile(source, target, constants.COPYFILE_EXCL);
  const digest = createHash('sha256');
  for await (const chunk of createReadStream(target)) digest.update(chunk);
  if (digest.digest('hex') !== asset.sha256) throw new Error('Bundled fixture digest changed: ' + asset.path);
}

export async function stageBundledResources(caseRoot: string, engineRoot: string, expectedManifest: string | undefined) {
  if (!/^[A-Za-z]:[\\/]/.test(engineRoot) || !expectedManifest || !/^[a-f0-9]{64}$/.test(expectedManifest)) {
    throw new Error('A preverified bundled fixture requires an absolute Windows resource root and manifest SHA256');
  }
  const source = await ordinaryPath(path.resolve(engineRoot), true);
  const target = await ordinaryPath(caseRoot, true);
  const bundleRoot = await ordinaryPath(path.join(source, 'inference/bundle'), true);
  const manifest = await readFile(await ordinaryPath(path.join(bundleRoot, 'resources.json'), false));
  if (createHash('sha256').update(manifest).digest('hex') !== expectedManifest) {
    throw new Error('Preverified bundled manifest has changed');
  }
  const bundle = JSON.parse(manifest.toString('utf8')) as Bundle;
  const engineLock = JSON.parse(await readFile('engines/manifest.json', 'utf8'));
  const brush = engineLock.engines.find((item: { name: string }) => item.name === 'Brush');
  if (!bundle.bundled || bundle.brushSha256 !== brush?.runtimeBinarySha256?.toLowerCase()) {
    throw new Error('Bundled fixture does not match the current Brush lock');
  }
  const destination = await makeDirectories(target, ['engines', 'geometry']);
  const assets = [bundle.worker, bundle.runtime, ...bundle.runtimeLibraries, bundle.webgpu.plugin,
    ...Object.values(bundle.models).flatMap(model => [...Object.values(model.graphs), ...(model.auxiliary ?? [])])];
  for (const asset of assets) await copyAsset(bundleRoot, destination, asset);
  await copyAsset(bundleRoot, destination, { path: 'resources.json', sha256: expectedManifest });
  await copyAsset(source, path.join(target, 'engines'), { path: 'brush/brush_app.exe', sha256: bundle.brushSha256 });
  return { manifestSHA256: expectedManifest, brushSHA256: bundle.brushSha256, workerSHA256: bundle.worker.sha256 };
}
