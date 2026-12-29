import { mkdirSync, readFileSync, realpathSync } from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const workspace = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
export const localDevConfig = ".ooosplat-dev.local.json";

// Deliberately restrict the ignored, machine-local file to development cache
// and engine settings. Never apply it to packaging, CI, or other CLI actions.
const pathKeys = new Set([
  "CARGO_HOME", "CARGO_TARGET_DIR", "TEMP", "TMP", "npm_config_cache",
  "OOOSPLAT_BRUSH", "OOOSPLAT_INFERENCE_RESOURCES",
]);
const scalarKeys = new Set(["CARGO_PROFILE_DEV_DEBUG", "CARGO_INCREMENTAL", "CARGO_BUILD_JOBS"]);

function isLocalDev(args, parentEnv) {
  const ci = Boolean(parentEnv.CI) && !["false", "0"].includes(parentEnv.CI.toLowerCase());
  return args[0] === "dev" && !ci && !args.some(arg => ["--help", "-h", "--version", "-V"].includes(arg));
}

export function localDevOverrides(root, args, parentEnv = process.env, read = readFileSync) {
  if (!isLocalDev(args, parentEnv)) return {};
  const filename = path.join(root, localDevConfig);
  let contents;
  try {
    contents = read(filename, "utf8");
  } catch (error) {
    if (error?.code === "ENOENT") return {};
    throw error;
  }
  const config = JSON.parse(contents);
  if (!config || typeof config !== "object" || Array.isArray(config)
      || Object.keys(config).some(key => key !== "env") || !config.env
      || typeof config.env !== "object" || Array.isArray(config.env)) {
    throw new Error(`${localDevConfig} must contain an env object`);
  }
  const overrides = {};
  for (const [key, value] of Object.entries(config.env)) {
    if (!pathKeys.has(key) && !scalarKeys.has(key)) throw new Error(`Unsupported local development setting: ${key}`);
    if (typeof value !== "string" || !value.trim() || value.includes("\0")) throw new Error(`Invalid local development setting: ${key}`);
    overrides[key] = pathKeys.has(key) ? path.resolve(root, value) : value;
  }
  return overrides;
}

function isEntryPoint() {
  if (!process.argv[1]) return false;
  const entry = path.resolve(process.argv[1]);
  const modulePath = fileURLToPath(import.meta.url);
  if (entry === modulePath) return true;
  try {
    // Node may resolve module URLs through a filesystem alias (for example
    // macOS /var -> /private/var) while argv retains the spelling used to launch.
    return realpathSync(entry) === realpathSync(modulePath);
  } catch {
    return false;
  }
}

if (isEntryPoint()) {
  try {
    const args = process.argv.slice(2);
    const overrides = localDevOverrides(workspace, args);
    // A user may have cleared the disposable cache since the last launch.
    // Recreate only the explicitly configured temporary directories before
    // starting Tauri/Cargo; never modify the user's global environment.
    for (const key of ["TEMP", "TMP"]) if (overrides[key]) mkdirSync(overrides[key], { recursive: true });
    Object.assign(process.env, overrides);
    // Plain local dev needs the bundled command clients. Only Windows x64
    // bootstraps engine and npm prerequisites. Never override explicit options.
    if (args.length === 1 && isLocalDev(args, process.env)) {
      const { prepareDev, prepareDesktopCommands } = await import("./prepare-dev.mjs");
      if (process.platform === "win32" && process.arch === "x64") prepareDev(workspace);
      prepareDesktopCommands(workspace);
    }
    // Run the installed CLI's normal entry point in this same process. This
    // preserves argument handling, console/signals and the exit behavior.
    const cli = path.join(workspace, "node_modules", "@tauri-apps", "cli", "tauri.js");
    process.argv[1] = cli;
    await import(pathToFileURL(cli).href);
  } catch (error) {
    console.error(`Cannot start Tauri: ${error.message}`);
    process.exitCode = 1;
  }
}
