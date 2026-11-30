import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const workspace = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const targetRoot = path.resolve(workspace, process.env.CARGO_TARGET_DIR || "src-tauri/target");
const generatedEngines = path.join(targetRoot, "release", "engines");
const relative = path.relative(targetRoot, generatedEngines);

if (!relative || relative.startsWith(`..${path.sep}`) || path.isAbsolute(relative)) {
  throw new Error(`Refusing to clean outside the Tauri target directory: ${generatedEngines}`);
}

if (fs.existsSync(generatedEngines)) {
  const root = fs.realpathSync(targetRoot);
  const actual = fs.realpathSync(generatedEngines);
  if (path.relative(root, actual) !== path.join("release", "engines") || fs.lstatSync(generatedEngines).isSymbolicLink()) {
    throw new Error("Refusing to clean redirected Tauri engine resources.");
  }
  fs.rmSync(generatedEngines, { recursive: true, force: true });
}
console.log("Removed stale generated Tauri engine resources.");
