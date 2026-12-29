import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { localDevConfig, localDevOverrides } from "./tauri-command.mjs";
import { prepareDesktopCommands } from "./prepare-dev.mjs";

test("ordinary development builds both matching clients alongside the desktop without starting either", () => {
  const root = path.resolve("checkout with spaces");
  const calls = [];
  prepareDesktopCommands(root, (...args) => calls.push(args));
  assert.deepEqual(calls, [["cargo", ["build", "--locked", "--bin", "ooosplat", "--bin", "splatstudio"],
    { cwd: path.join(root, "src-tauri"), stdio: "inherit", windowsHide: true }]]);
});

const root = path.resolve("example-checkout");
const missing = () => { throw Object.assign(new Error("not found"), { code: "ENOENT" }); };

test("an ordinary cloned repository needs no local configuration", () => {
  assert.deepEqual(localDevOverrides(root, ["dev"], {}, missing), {});
});

test("only dev reads the ignored configuration and relative paths are checkout relative", () => {
  const parent = { CARGO_HOME: "original", OOOSPLAT_BRUSH: "old-experiment" };
  const config = { env: { CARGO_HOME: "../cache/cargo", CARGO_TARGET_DIR: "src-tauri/target", TMP: "../cache/tmp",
    CARGO_PROFILE_DEV_DEBUG: "0", CARGO_BUILD_JOBS: "2", OOOSPLAT_BRUSH: "engines/brush/brush_app.exe",
    OOOSPLAT_INFERENCE_RESOURCES: "engines/inference/bundle/resources.json" } };
  const overrides = localDevOverrides(root, ["dev", "--no-watch"], parent, (filename, encoding) => {
    assert.equal(filename, path.join(root, localDevConfig));
    assert.equal(encoding, "utf8");
    return JSON.stringify(config);
  });
  assert.deepEqual(overrides, { CARGO_HOME: path.resolve(root, "../cache/cargo"), CARGO_TARGET_DIR: path.resolve(root, "src-tauri/target"),
    TMP: path.resolve(root, "../cache/tmp"), CARGO_PROFILE_DEV_DEBUG: "0", CARGO_BUILD_JOBS: "2",
    OOOSPLAT_BRUSH: path.resolve(root, "engines/brush/brush_app.exe"), OOOSPLAT_INFERENCE_RESOURCES: path.resolve(root, "engines/inference/bundle/resources.json") });
  assert.deepEqual(parent, { CARGO_HOME: "original", OOOSPLAT_BRUSH: "old-experiment" });
});

test("build, CI, help and version never read the machine-local file", () => {
  const forbiddenRead = () => assert.fail("local config must not be read");
  for (const args of [["build", "--bundles", "nsis"], ["info"], ["--version"], ["dev", "--help"]]) {
    assert.deepEqual(localDevOverrides(root, args, {}, forbiddenRead), {});
  }
  for (const CI of ["true", "1"]) assert.deepEqual(localDevOverrides(root, ["dev"], { CI }, forbiddenRead), {});
});

test("invalid configuration fails clearly rather than silently using the system disk", () => {
  for (const config of [{}, { env: [] }, { env: { CARGO_HOME: "" } }, { env: { CARGO_HOME: 42 } }, { env: { PATH: "unsafe" } }]) {
    assert.throws(() => localDevOverrides(root, ["dev"], {}, () => JSON.stringify(config)));
  }
  assert.throws(() => localDevOverrides(root, ["dev"], {}, () => { throw Object.assign(new Error("permission denied"), { code: "EACCES" }); }), /permission denied/);
});

test("the executable entry forwards arguments unchanged and applies overrides only in a local dev process", t => {
  const entryRoot = mkdtempSync(path.join(tmpdir(), "ooo-tauri-command-"));
  const checkout = realpathSync(entryRoot);
  t.after(() => rmSync(checkout, { recursive: true, force: true }));
  const scripts = path.join(checkout, "scripts");
  const cli = path.join(checkout, "node_modules", "@tauri-apps", "cli");
  mkdirSync(scripts, { recursive: true });
  mkdirSync(cli, { recursive: true });
  copyFileSync(fileURLToPath(new URL("./tauri-command.mjs", import.meta.url)), path.join(scripts, "tauri-command.mjs"));
  writeFileSync(path.join(cli, "tauri.js"), 'console.log(JSON.stringify({args:process.argv.slice(2),cargo:process.env.CARGO_HOME}));');
  const env = { ...process.env, CI: "", CARGO_HOME: "parent-cargo" };
  const run = (args, extraEnv = {}, entryDirectory = path.join(entryRoot, "scripts")) => {
    const result = spawnSync(process.execPath, [path.join(entryDirectory, "tauri-command.mjs"), ...args], {
      cwd: checkout, env: { ...env, ...extraEnv }, encoding: "utf8", timeout: 10000,
    });
    assert.equal(result.status, 0, result.stderr);
    return JSON.parse(result.stdout);
  };
  const args = ["dev", "--config", '{"build":{"devUrl":"http://localhost:1420"}}'];
  assert.deepEqual(run(args), { args, cargo: "parent-cargo" });
  mkdirSync(path.dirname(path.join(checkout, localDevConfig)), { recursive: true });
  writeFileSync(path.join(checkout, localDevConfig), JSON.stringify({ env: { CARGO_HOME: "cache/cargo", TEMP: "cache/tmp", TMP: "cache/tmp" } }));
  assert.equal(existsSync(path.join(checkout, "cache", "tmp")), false);
  assert.deepEqual(run(args), { args, cargo: path.join(checkout, "cache", "cargo") });
  assert.equal(existsSync(path.join(checkout, "cache", "tmp")), true);
  assert.deepEqual(run(args, { CI: "true" }), { args, cargo: "parent-cargo" });
  const build = ["build", "--bundles", "nsis"];
  assert.deepEqual(run(build), { args: build, cargo: "parent-cargo" });
  const linkedScripts = path.join(checkout, "linked scripts");
  symlinkSync(scripts, linkedScripts, process.platform === "win32" ? "junction" : "dir");
  assert.deepEqual(run(args, {}, linkedScripts), { args, cargo: path.join(checkout, "cache", "cargo") });
  assert.deepEqual(run(build, {}, linkedScripts), { args: build, cargo: "parent-cargo" });
});
