// This runs before the checkout has a node_modules directory.
import { execFileSync } from "node:child_process";
import { lstatSync, readFileSync, readdirSync, statSync } from "node:fs";
import path from "node:path";
import { desktopBinaries } from "./desktop-binaries.mjs";

// Tauri dev runs only the default binary. The integration self-check must
// use the CLI next to that binary, not an unrelated installation on PATH.
export function prepareDesktopCommands(root, run = execFileSync) {
  run("cargo", ["build", "--locked", "--bin", desktopBinaries.cli, "--bin", desktopBinaries.legacyCli], {
    cwd: path.join(root, "src-tauri"), stdio: "inherit", windowsHide: true,
  });
}

function npm(root, ...args) {
  const cli = process.env.npm_execpath;
  if (!cli) throw new Error("Start development with npm run tauri -- dev");
  execFileSync(process.execPath, [cli, ...args], { cwd: root, stdio: "inherit", windowsHide: true });
}

export function prepareDev(root) {
  const file = name => path.join(root, name);
  const stat = name => statSync(file(name), { throwIfNoEntry: false });
  const present = name => stat(name)?.isFile();
  const read = name => JSON.parse(readFileSync(file(name), "utf8"));

  const { dependencies, devDependencies } = read("package.json");
  const modules = [
    ...Object.keys({ ...dependencies, ...devDependencies }).map(name => name + "/package.json"),
    "@tauri-apps/cli/tauri.js", "@tauri-apps/cli-win32-x64-msvc/cli.win32-x64-msvc.node",
    ".bin/vite.cmd", "@rolldown/binding-win32-x64-msvc/rolldown-binding.win32-x64-msvc.node",
  ];
  if (!modules.every(name => present("node_modules/" + name))) {
    // npm ci deletes node_modules. Repair a partial install in place instead.
    const install = stat("node_modules") ? ["install", "--no-save"] : ["ci"];
    npm(root, ...install, "--include=dev", "--include=optional", "--no-audit", "--no-fund");
  }

  if (process.env.OOOSPLAT_ENGINE_DIR || process.env.OOOSPLAT_BRUSH || process.env.OOOSPLAT_INFERENCE_RESOURCES) return;
  const required = read("engines/manifest.json").requiredFiles;
  const brush = "engines/brush/INSTALL-INFO.json";
  const brushHash = required.find(item => item.path === "engines/brush/brush_app.exe").sha256.toLowerCase();
  if (!required.every(item => present(item.path)) || !present("engines/colmap/bin/colmap.exe") ||
      !present(brush) || read(brush).binarySha256 !== brushHash) {
    // setup:engines can replace complete directories. Do not follow a user's
    // junction or sweep unrelated files from an existing FFmpeg install.
    for (const name of ["engines", "engines/ffmpeg", "engines/colmap", "engines/brush"]) {
      if (lstatSync(file(name), { throwIfNoEntry: false })?.isSymbolicLink()) {
        throw new Error("Refusing automatic setup through a linked directory: " + name);
      }
    }
    if (stat("engines/ffmpeg")) {
      const known = new Set([...required.map(item => item.path), "engines/ffmpeg/README.md", "engines/ffmpeg/ffplay.exe"]);
      for (const entry of readdirSync(file("engines/ffmpeg"), { withFileTypes: true })) {
        if (!entry.isFile() || !known.has("engines/ffmpeg/" + entry.name)) {
          throw new Error("Preserving unrecognized FFmpeg files; check engines/ffmpeg before setup.");
        }
      }
    }
    npm(root, "run", "setup:engines");
  }

  // The app embeds this manifest at compile time. Rebuild the worker before
  // launching Tauri when switching to a branch with a newer protocol.
  const bundle = "engines/inference/bundle/";
  const manifest = bundle + "resources.json";
  const built = stat(manifest)?.mtimeMs;
  if (built && present(bundle + "BUILD-INFO.json")) {
    const pack = read(manifest);
    const assets = [pack.worker, pack.runtime, ...pack.runtimeLibraries, pack.webgpu.plugin,
      ...Object.values(pack.models).flatMap(model => Object.values(model.graphs))];
    const src = "src-tauri/inference-worker/src/";
    const inputs = [
      "engines/manifest.json", "engines/inference-runtime.json", "scripts/inference-bundle.py",
      "rust-toolchain.toml", "src-tauri/Cargo.lock", "src-tauri/Cargo.toml", "src-tauri/inference-worker/Cargo.toml",
      ...readdirSync(file(src), { recursive: true }).filter(name => /\.(rs|wgsl)$/.test(name)).map(name => src + name),
    ];
    if (pack.brushSha256 === brushHash && assets.every(asset => present(bundle + asset.path)) &&
        inputs.every(name => stat(name).mtimeMs <= built)) return;
  }
  npm(root, "run", "prepare:inference");
}
