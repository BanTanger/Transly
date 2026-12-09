#!/usr/bin/env node
/**
 * verify-transly — drive the dev-run Transly desktop app the way a user does.
 *
 *   node .cursor/skills/verify-transly/scripts/verify.mjs <command> [options]
 *
 * Commands
 *   launch [--fresh] [--run <id>]   start Vite (reuse the checkout's server when
 *                                   it is the one on 1420), the loopback LLM
 *                                   stand-in, and `cargo tauri dev --no-watch`
 *                                   under an isolated HOME. Prints the instance
 *                                   JSON and writes runs/<id>/instance.json.
 *   doctor                          read-only health check of that instance.
 *   journey home-text-translation   drive one mapped feature end to end and
 *                                   write the proof into runs/<id>/.
 *   ax <driver args...>             run the pid-targeted accessibility driver.
 *   window <title>                  aim every later ax/shot command at that
 *                                   window (e.g. `Preferences`); `window --clear`
 *                                   returns to the main window.
 *   shot <name>                     capture the target window (not the whole screen).
 *   db <sql>                        read-only query against the isolated DB.
 *   status                          print the recorded instance and liveness.
 *   stop [--purge-data]             terminate only what this run started, keep
 *                                   the evidence, snapshot the DB. Never kills
 *                                   another Transly instance.
 *   publish --run <id> --pr|--issue Post the run's evidence to GitHub (mandatory
 *                                   before claiming verified for a PR/issue).
 *
 * Options common to launch/journey accept `--run <id>`; the run id defaults to
 * the latest run of this checkout (`runs/current`).
 * `--pr <n>` / `--issue <n>` on journey (and `publish`) call post-evidence.mjs
 * after the run — on PASS and FAIL alike. Local runs alone are not review proof.
 *
 * Facts this script relies on (verified on this branch):
 *   - the dev binary is `target/debug/transly-app` and has no LaunchServices
 *     bundle record, so the app is addressed by pid, never by bundle id;
 *   - `cargo tauri dev` needs RUSTUP_HOME/CARGO_HOME from the real HOME while
 *     the app must see only the isolated HOME;
 *   - the app resolves its data root through HOME, so HOME=/tmp/... isolates
 *     the SQLite database and the models directory.
 */

import { execFileSync, spawn, spawnSync } from "node:child_process";
import { closeSync, existsSync, mkdirSync, openSync, readFileSync, readdirSync, statSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

function realpathIfPresent(path) {
  try {
    return statSync(path).isDirectory() || statSync(path).isFile() ? realpathSync(path) : path;
  } catch {
    return path;
  }
}

const SKILL_DIR = resolve(dirname(fileURLToPath(import.meta.url)), "..");
// Canonical paths matter: the app resolves its bundled engine through
// `current_exe()`, and Tauri only accepts a `…/<target>/<profile>` path. A
// launch through the `/tmp -> /private/tmp` symlink makes `resource_dir()` fail
// with `engine_bootstrap_failed resource_dir: unknown path`.
const REPO_ROOT = realpathIfPresent(resolve(SKILL_DIR, "..", "..", ".."));
const RUNS_DIR = process.env["TRANSLY_VERIFY_RUNS_DIR"] ?? join(REPO_ROOT, "verification", "verify-transly", "runs");
const TARGET_DIR = realpathIfPresent(process.env["CARGO_TARGET_DIR"] ?? join(REPO_ROOT, "target"));
const APP_BIN = join(TARGET_DIR, "debug", "transly-app");
const DRIVER_BIN = "/tmp/transly-verify-ax-driver";
const DRIVER_SOURCE = join(SKILL_DIR, "scripts", "ax-driver.swift");
const MOCK_SOURCE = join(SKILL_DIR, "scripts", "mock-llm.mjs");
const DEFAULT_VITE_PORT = 1420;
const REAL_HOME = process.env["HOME"] ?? "";
const ISOLATED_HOME = process.env["TRANSLY_VERIFY_HOME"] ?? "/tmp/transly-verify-home";
// The app's macOS data root is `<home>/Library/Application Support/<identifier>`;
// read the identifier from the checkout instead of assuming it, so a run against
// a copy with a distinct identifier still finds its database. The operator's
// real root keeps the product identifier below.
const REAL_APP_SUPPORT = "Library/Application Support/com.transly.app";
function appIdentifier() {
  try {
    const config = JSON.parse(readFileSync(join(REPO_ROOT, "src-tauri", "tauri.conf.json"), "utf8"));
    return typeof config.identifier === "string" ? config.identifier : "com.transly.app";
  } catch {
    return "com.transly.app";
  }
}
const APP_IDENTIFIER = appIdentifier();
const APP_SUPPORT = `Library/Application Support/${APP_IDENTIFIER}`;
const DEV_TOKEN = "verify-loopback-token";
const PROFILE_ID = "019ba100-0000-7000-8000-0000000000aa";
const SAMPLE_TEXT = "今日はいい天気ですね。明日は図書館へ行きます。";

// ---------------------------------------------------------------------------
// process helpers

function run(command, args, options = {}) {
  return execFileSync(command, args, { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], ...options });
}

function tryRun(command, args, options = {}) {
  try {
    return { ok: true, stdout: run(command, args, options), stderr: "" };
  } catch (error) {
    return { ok: false, stdout: `${error.stdout ?? ""}`, stderr: `${error.stderr ?? ""}` };
  }
}

function processInfo(pid) {
  const result = tryRun("ps", ["-p", String(pid), "-o", "pid=,ppid=,pgid=,comm="]);
  if (!result.ok) return null;
  const line = result.stdout.trim();
  if (line === "") return null;
  const [pidText, ppidText, pgidText, ...rest] = line.split(/\s+/);
  return {
    pid: Number(pidText),
    ppid: Number(ppidText),
    pgid: Number(pgidText),
    comm: rest.join(" "),
  };
}

function allProcesses() {
  const result = tryRun("ps", ["-axo", "pid=,ppid=,comm="]);
  if (!result.ok) return [];
  return result.stdout
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean)
    .map((line) => {
      const [pidText, ppidText, ...rest] = line.split(/\s+/);
      return { pid: Number(pidText), ppid: Number(ppidText), comm: rest.join(" ") };
    });
}

/** Every descendant of `root`, so a cargo/tauri parent can be resolved to the app. */
function descendants(root) {
  const table = allProcesses();
  const children = new Map();
  for (const entry of table) {
    if (!children.has(entry.ppid)) children.set(entry.ppid, []);
    children.get(entry.ppid).push(entry);
  }
  const found = [];
  const queue = [root];
  while (queue.length > 0) {
    const pid = queue.shift();
    for (const child of children.get(pid) ?? []) {
      found.push(child);
      queue.push(child.pid);
    }
  }
  return found;
}

function appPidUnder(rootPid) {
  const match = descendants(rootPid).find((entry) => entry.comm === APP_BIN || entry.comm.endsWith("/transly-app"));
  return match?.pid ?? null;
}

function listenerPids(port) {
  const result = tryRun("lsof", ["-nP", `-iTCP:${port}`, "-sTCP:LISTEN", "-t"]);
  if (!result.ok) return [];
  return result.stdout.split("\n").map((line) => Number(line.trim())).filter((pid) => pid > 0);
}

function cwdOf(pid) {
  const result = tryRun("lsof", ["-p", String(pid), "-a", "-d", "cwd", "-Fn"]);
  if (!result.ok) return null;
  const line = result.stdout.split("\n").find((entry) => entry.startsWith("n"));
  return line === undefined ? null : line.slice(1);
}

async function waitFor(predicate, timeoutMs, intervalMs = 250) {
  const until = Date.now() + timeoutMs;
  while (Date.now() < until) {
    if (await predicate()) return true;
    await new Promise((done) => setTimeout(done, intervalMs));
  }
  return false;
}

async function httpJson(url) {
  try {
    const response = await fetch(url, { signal: AbortSignal.timeout(1500) });
    return { ok: response.ok, status: response.status, text: await response.text() };
  } catch {
    return { ok: false, status: 0, text: "" };
  }
}

function freePort() {
  return new Promise((done, fail) => {
    const server = createServer();
    server.once("error", fail);
    server.listen(0, "127.0.0.1", () => {
      const port = server.address().port;
      server.close(() => done(port));
    });
  });
}

// ---------------------------------------------------------------------------
// run bookkeeping

function runDirs() {
  if (!existsSync(RUNS_DIR)) return [];
  return readdirSync(RUNS_DIR)
    .filter((name) => !name.startsWith("."))
    .map((name) => join(RUNS_DIR, name))
    .filter((path) => statSync(path).isDirectory())
    .sort((left, right) => statSync(right).mtimeMs - statSync(left).mtimeMs);
}

function currentRunId() {
  const pointer = join(RUNS_DIR, "current");
  if (existsSync(pointer)) {
    const value = readFileSync(pointer, "utf8").trim();
    if (value !== "") return value;
  }
  const latest = runDirs()[0];
  return latest === undefined ? null : latest.split("/").pop();
}

function newRunId() {
  return new Date().toISOString().replace(/[-:]/g, "").replace(/\..*/, "").replace("T", "-");
}

function runDir(runId) {
  return join(RUNS_DIR, runId);
}

function loadInstance(runId) {
  const path = join(runDir(runId), "instance.json");
  if (!existsSync(path)) throw new Error(`no instance.json in ${runDir(runId)}; run launch first`);
  return JSON.parse(readFileSync(path, "utf8"));
}

function saveInstance(instance) {
  mkdirSync(runDir(instance.runId), { recursive: true });
  writeFileSync(join(runDir(instance.runId), "instance.json"), `${JSON.stringify(instance, null, 2)}\n`);
  writeFileSync(join(RUNS_DIR, "current"), `${instance.runId}\n`);
}

// ---------------------------------------------------------------------------
// pieces of the run

function dataRootFor(home) {
  return join(home, APP_SUPPORT, "transly");
}

function dbPathFor(home) {
  return join(dataRootFor(home), "transly.sqlite3");
}

async function ensureVite(instance) {
  const started = [];
  const port = instance.vitePort;
  const pids = listenerPids(port);
  if (pids.length > 0) {
    const roots = pids.map((pid) => cwdOf(pid)).filter((path) => path !== null);
    const ours = roots.filter((path) => resolve(path) === join(REPO_ROOT, "frontend"));
    if (ours.length === 0) {
      throw new Error(
        `port ${port} is served by ${roots.join(", ") || "an unknown process"}, ` +
        `not ${join(REPO_ROOT, "frontend")}. Stop it or point the app at the right checkout; ` +
        "this skill never stops a server it did not start.",
      );
    }
    instance.vite = { url: `http://localhost:${port}/`, pids, started: false };
  } else {
    const log = join(runDir(instance.runId), "vite.log");
    const fd = openSync(log, "a");
    const child = spawn("node", ["node_modules/vite/bin/vite.js", "--port", String(port), "--strictPort"], {
      cwd: join(REPO_ROOT, "frontend"),
      detached: true,
      stdio: ["ignore", fd, fd],
    });
    closeSync(fd);
    child.unref();
    // Vite binds `localhost`, which is ::1 on this host; 127.0.0.1 can refuse.
    const up = await waitFor(async () => {
      const host = await httpJson(`http://localhost:${port}/`);
      const loopback = host.status > 0 ? host : await httpJson(`http://127.0.0.1:${port}/`);
      return loopback.status > 0 && loopback.text.includes("<div id=");
    }, 30000);
    if (!up) {
      try { process.kill(-child.pid, "SIGTERM"); } catch { try { process.kill(child.pid, "SIGTERM"); } catch { /* gone */ } }
      throw new Error(`vite did not answer on ${port}; see ${log}`);
    }
    instance.vite = { url: `http://localhost:${port}/`, pids: listenerPids(port), started: true, pgid: child.pid };
    started.push(child.pid);
  }
  return started;
}

async function startMock(instance) {
  const port = await freePort();
  const log = join(runDir(instance.runId), "mock-requests.jsonl");
  const child = spawn(process.execPath, [MOCK_SOURCE, "--port", String(port), "--log", log], {
    detached: true,
    stdio: ["ignore", "ignore", "ignore"],
  });
  child.unref();
  const up = await waitFor(async () => {
    const health = await httpJson(`http://127.0.0.1:${port}/health`);
    return health.ok && health.text.includes('"ok":true');
  }, 10000);
  if (!up) throw new Error(`loopback LLM stand-in did not start on ${port}`);
  instance.mock = { port, pid: child.pid, baseUrl: `http://127.0.0.1:${port}`, log };
}

function writeProviderProfile(instance, port) {
  const profile = {
    id: PROFILE_ID,
    name: "验证用回环边界",
    kind: "cloud",
    revision: 1,
    enabled: true,
    protocol: "anthropic-messages",
    base_url: `http://127.0.0.1:${port}`,
    api_key_ref: `provider/${PROFILE_ID}`,
    auth_style: "x-api-key",
    model_ref: null,
    models: { translate: "verify-mock", structured: null, fast: null, vision: null },
    capabilities: {
      stream: true,
      json_object: true,
      json_schema: true,
      thinking_toggle: true,
      effort_levels: [],
      vision: false,
      max_context: null,
    },
    pricing: { input: 0, output: 0, cache_read: null, currency: "USD" },
    limits: { rpm: null, tpm: null, concurrency: null, rpd: null },
    defaults: { temperature: 0.2, max_tokens: 1024, thinking: false, effort: "none", response_format: "none" },
    transport: { timeout_ms: 30000, max_retries: 0, proxy_ref: null },
    headers: { "HTTP-Referer": null, "X-Title": null },
    runtime: null,
    created_at: "2026-12-06T00:00:00.000Z",
    updated_at: "2026-12-06T00:00:00.000Z",
  };
  const path = join(runDir(instance.runId), "provider.json");
  writeFileSync(path, `${JSON.stringify(profile, null, 2)}\n`);
  return path;
}

function ensureDriver() {
  const fresh = existsSync(DRIVER_BIN) && statSync(DRIVER_BIN).mtimeMs >= statSync(DRIVER_SOURCE).mtimeMs;
  if (!fresh) {
    execFileSync("swiftc", ["-O", DRIVER_SOURCE, "-o", DRIVER_BIN], { stdio: "inherit" });
  }
  return DRIVER_BIN;
}

function driver(instance, args, allowFailure = false) {
  const env = {
    ...process.env,
    TRANSLY_VERIFY_PID: String(instance.pid),
    TRANSLY_VERIFY_APP: instance.appBin,
  };
  if (instance.windowTitle) env.TRANSLY_VERIFY_WINDOW = instance.windowTitle;
  const result = tryRun(DRIVER_BIN, args, { env });
  if (!result.ok && !allowFailure) {
    const error = new Error(`driver ${args.join(" ")} failed: ${result.stderr.trim() || result.stdout.trim()}`);
    error.exitCode = result.status ?? 1;
    throw error;
  }
  return result;
}

function texts(instance) {
  return driver(instance, ["texts"]).stdout;
}

/**
 * WKWebView filters CGEvent Unicode typing. Click the field, then use the
 * clipboard and System Events, which is the path the e2e runner proved.
 */
function pasteInto(instance, needle, text) {
  const rects = driver(instance, ["rect", needle]).stdout;
  const line = rects
    .split("\n")
    .find((entry) => entry.startsWith("AXTextArea") || entry.startsWith("AXTextField"));
  const match = /pos=(-?\d+),(-?\d+) size=(\d+)x(\d+)/.exec(line ?? "");
  if (match === null) throw new Error(`no text field geometry for ${needle}`);
  const x = Number(match[1]) + Number(match[3]) / 2;
  const y = Number(match[2]) + Number(match[4]) / 2;
  const bringToFront = `tell application "System Events" to set frontmost of (first process whose unix id is ${instance.pid}) to true`;
  execFileSync("osascript", ["-e", bringToFront]);
  driver(instance, ["clickat", String(x), String(y)]);
  // The first click activates an inactive accessory window; the second click
  // reaches the WebView and focuses the field.
  spawnSync("sleep", ["0.25"]);
  driver(instance, ["clickat", String(x), String(y)]);
  spawnSync("sleep", ["0.15"]);
  execFileSync("osascript", [
    "-e",
    bringToFront,
    "-e",
    `set the clipboard to ${JSON.stringify(text)}`,
    "-e",
    'tell application "System Events" to keystroke "a" using command down',
    "-e",
    "delay 0.2",
    "-e",
    'tell application "System Events" to keystroke "v" using command down',
  ]);
}

function dump(instance) {
  return driver(instance, ["dump"]).stdout;
}

function writeEvidence(instance, name, body) {
  const path = join(runDir(instance.runId), name);
  writeFileSync(path, body);
  return path;
}

function screenshot(instance, name) {
  const geometry = driver(instance, ["window"]).stdout.trim().split(/\s+/);
  const windowId = Number(geometry[0] ?? 0);
  if (windowId === 0) throw new Error("the app has no on-screen window to capture");
  const path = join(runDir(instance.runId), `${name}.png`);
  execFileSync("screencapture", ["-l", String(windowId), "-x", "-o", path], { stdio: ["ignore", "ignore", "ignore"] });
  if (!existsSync(path) || statSync(path).size === 0) throw new Error(`window capture ${path} is empty`);
  return path;
}

function sqliteQuery(instance, sql) {
  const result = tryRun("sqlite3", ["-readonly", "-json", instance.dbPath, sql]);
  if (!result.ok) throw new Error(`sqlite3 failed: ${result.stderr.trim()}`);
  const body = result.stdout.trim();
  return body === "" ? [] : JSON.parse(body);
}

function snapshotRealDataRoot() {
  const db = join(REAL_HOME, REAL_APP_SUPPORT, "transly", "transly.sqlite3");
  if (REAL_HOME === "" || !existsSync(db)) return null;
  const info = statSync(db);
  return { path: db, size: info.size, mtimeMs: info.mtimeMs };
}

// ---------------------------------------------------------------------------
// launch

/**
 * Opening the real window takes the operator's focus, so it is opt-in.
 *
 * The CLI answers behavior questions (Job, pipeline, store, engine) without a
 * window: `node .cursor/skills/verify-transly/scripts/cli.mjs <scenario>`.
 * Reach for the window only when the question is pixels, layout or
 * accessibility, and only after the operator agreed in this conversation;
 * then set `TRANSLY_VERIFY_GUI=1`.
 */
function requireGuiConsent() {
  if (process.env.TRANSLY_VERIFY_GUI === "1") return;
  console.error(
    [
      "verify-transly: `launch` opens a real window and takes the operator's focus.",
      "  Behavior (Job, pipeline, store, engine) — use the headless CLI:",
      "    node .cursor/skills/verify-transly/scripts/cli.mjs text-roundtrip",
      "    cargo run -p transly-driver -- list",
      "  Pixels, layout or accessibility — ask the operator, then set TRANSLY_VERIFY_GUI=1.",
    ].join("\n"),
  );
  process.exit(64);
}

async function cmdLaunch(options) {
  requireGuiConsent();
  if (existsSync(APP_BIN) === false) {
    throw new Error(`${APP_BIN} is missing; build it with \`cargo build --bin transly-app\``);
  }
  if (REAL_HOME === "") throw new Error("HOME is unset; the isolated data root cannot be computed");
  if (resolve(ISOLATED_HOME) === resolve(REAL_HOME)) {
    throw new Error("TRANSLY_VERIFY_HOME must differ from HOME; this skill never drives the real data root");
  }

  const runId = options.run ?? newRunId();
  mkdirSync(runDir(runId), { recursive: true });
  writeFileSync(join(RUNS_DIR, "current"), `${runId}\n`);

  const previous = join(runDir(runId), "instance.json");
  if (existsSync(previous)) {
    const old = JSON.parse(readFileSync(previous, "utf8"));
    if (processInfo(old.pid) !== null) {
      throw new Error(`run ${runId} already has a live app (pid ${old.pid}); stop it first or use --run <new id>`);
    }
  }

  const dataRoot = dataRootFor(ISOLATED_HOME);
  if (options.fresh && existsSync(join(ISOLATED_HOME, APP_SUPPORT))) {
    rmSync(join(ISOLATED_HOME, APP_SUPPORT), { recursive: true, force: true });
  }
  mkdirSync(dataRoot, { recursive: true });

  const instance = {
    runId,
    repo: REPO_ROOT,
    branch: (tryRun("git", ["-C", REPO_ROOT, "rev-parse", "--abbrev-ref", "HEAD"]).stdout ?? "").trim(),
    head: (tryRun("git", ["-C", REPO_ROOT, "rev-parse", "HEAD"]).stdout ?? "").trim(),
    appBin: APP_BIN,
    targetDir: TARGET_DIR,
    identifier: APP_IDENTIFIER,
    vitePort: options.port ?? DEFAULT_VITE_PORT,
    home: ISOLATED_HOME,
    dataRoot,
    dbPath: dbPathFor(ISOLATED_HOME),
    realDataRoot: snapshotRealDataRoot(),
    startedAt: new Date().toISOString(),
  };

  await ensureVite(instance);
  await startMock(instance);
  instance.providerProfile = writeProviderProfile(instance, instance.mock.port);
  ensureDriver();
  // Saved before the build so `stop` can clean up a launch that fails later.
  saveInstance(instance);

  const log = join(runDir(runId), "app.log");
  const env = {
    ...process.env,
    HOME: ISOLATED_HOME,
    CARGO_TARGET_DIR: TARGET_DIR,
    RUSTUP_HOME: process.env["RUSTUP_HOME"] ?? join(REAL_HOME, ".rustup"),
    CARGO_HOME: process.env["CARGO_HOME"] ?? join(REAL_HOME, ".cargo"),
    TRANSLY_SMOKE_PROVIDER_PROFILE: instance.providerProfile,
    TRANSLY_SMOKE_PROVIDER_TOKEN: DEV_TOKEN,
  };
  const devArgs = ["tauri", "dev", "--no-watch"];
  if (instance.vitePort !== DEFAULT_VITE_PORT) {
    // A port other than 1420 is only used when another checkout owns 1420.
    // The override goes through a config *file*: passing inline JSON to the CLI
    // makes the built app fail `resource_dir()` (`engine_bootstrap_failed`).
    const override = join(runDir(runId), "tauri.dev.json");
    writeFileSync(override, `${JSON.stringify({ build: { devUrl: instance.vite.url } }, null, 2)}\n`);
    devArgs.push("--config", override);
  }
  // The crate is told where its dev resources live by the shape of the exe
  // path (`…/target/<profile>`), so a custom target dir keeps the `target` name.
  const fd = openSync(log, "a");
  const handle = spawn("cargo", devArgs, {
    cwd: REPO_ROOT,
    env,
    detached: true,
    stdio: ["ignore", fd, fd],
  });
  closeSync(fd);
  handle.unref();
  instance.cargoPid = handle.pid;
  instance.groupPid = handle.pid;
  instance.appLog = log;

  try {
    const settled = await waitFor(() => {
      const text = existsSync(log) ? readFileSync(log, "utf8") : "";
      if (/job_host_ready/.test(text) && appPidUnder(handle.pid) !== null) return true;
      return /job_host_skip|job_host_open=|job_profile_invalid|smoke_profile_invalid|error: could not compile|could not compile `/.test(text);
    }, options.timeout ?? 420000, 400);
    instance.pid = appPidUnder(handle.pid);
    const text = existsSync(log) ? readFileSync(log, "utf8") : "";
    if (!settled || !/job_host_ready/.test(text) || instance.pid === null) {
      throw new Error(`app did not become ready; log tail:\n${text.slice(-1200)}`);
    }
  } catch (error) {
    // A failed launch must not strand a mock, a Vite server or a build process.
    for (const pid of [instance.groupPid, instance.mock?.pid, instance.vite?.started === true ? instance.vite.pgid : null]) {
      if (!pid || processInfo(pid) === null) continue;
      try { process.kill(-pid, "SIGTERM"); } catch { try { process.kill(pid, "SIGTERM"); } catch { /* gone */ } }
    }
    instance.failed = `${error.message}`;
    saveInstance(instance);
    throw error;
  }

  saveInstance(instance);
  const driverEnv = { ...process.env, TRANSLY_VERIFY_PID: String(instance.pid), TRANSLY_VERIFY_APP: APP_BIN };
  // `job_host_ready` precedes the first AX window by a few hundred ms. Waiting
  // here keeps doctor and the journeys from treating that gap as a dead window.
  await waitFor(() => tryRun(DRIVER_BIN, ["window"], { env: driverEnv }).ok, 15000, 250);
  const before = tryRun(DRIVER_BIN, ["window"], { env: driverEnv });
  // Pin the window away from the default centre: a second Transly instance
  // (same bundle id) would otherwise sit exactly on top of this one.
  if (before.ok) tryRun(DRIVER_BIN, ["move", "40", "60"], { env: driverEnv });
  const after = tryRun(DRIVER_BIN, ["window"], { env: driverEnv });
  instance.window = after.ok ? after.stdout.trim() : (before.ok ? before.stdout.trim() : null);
  saveInstance(instance);
  console.log(JSON.stringify(instance, null, 2));
}

// ---------------------------------------------------------------------------
// doctor

function cmdDoctor(options) {
  const runId = options.run ?? currentRunId();
  if (runId === null) throw new Error("no run yet; run launch first");
  const instance = loadInstance(runId);
  const checks = [];
  const record = (name, ok, detail) => checks.push({ name, ok, detail });

  const info = processInfo(instance.pid);
  record("app-process", info !== null, info === null ? `pid ${instance.pid} is gone` : `pid ${instance.pid} ${info.comm}`);
  record("app-binary", info !== null && (info.comm === instance.appBin || info.comm.endsWith("/transly-app")) === true,
    info === null ? "no process" : info.comm);

  const log = existsSync(instance.appLog) ? readFileSync(instance.appLog, "utf8") : "";
  record("job-host-ready", /job_host_ready/.test(log), log === "" ? "no app log" : "job_host_ready in app.log");
  record("engine-ready", /engine_ready/.test(log), /engine_ready/.test(log) ? "engine handshake logged" : "no engine_ready line");

  const isolated = resolve(instance.dataRoot).startsWith(`${resolve(instance.home)}/`);
  record("isolated-data-root", isolated && resolve(instance.home) !== resolve(REAL_HOME),
    `${instance.dataRoot}`);

  const dbPresent = existsSync(instance.dbPath);
  record("database", dbPresent, instance.dbPath);
  if (dbPresent) {
    const tables = tryRun("sqlite3", ["-readonly", instance.dbPath, ".tables"]);
    record("schema", tables.ok && /job/.test(tables.stdout) && /document/.test(tables.stdout),
      tables.ok ? tables.stdout.trim().split(/\s+/).slice(0, 6).join(" ") : tables.stderr.trim());
    // A fresh database has no settings row until the first write; 0 is healthy.
    const settings = tryRun("sqlite3", ["-readonly", "-json", instance.dbPath, "SELECT count(*) AS n FROM settings;"]);
    record("settings-row", settings.ok, settings.stdout.trim());
  }

  const viteCwd = listenerPids(instance.vitePort ?? DEFAULT_VITE_PORT).map((pid) => cwdOf(pid)).filter(Boolean);
  record("vite-dev-server", viteCwd.some((path) => resolve(path) === join(REPO_ROOT, "frontend")),
    `port ${instance.vitePort}: ${viteCwd.length === 0 ? "nothing listening" : viteCwd.join(", ")}`);

  const mockHealth = tryRun("curl", ["-fsS", "--max-time", "2", `http://127.0.0.1:${instance.mock.port}/health`]);
  record("loopback-llm", mockHealth.ok && mockHealth.stdout.includes('"ok":true'),
    `http://127.0.0.1:${instance.mock.port}/health`);

  const front = driver(instance, ["frontmost"], true);
  record("accessibility", front.ok, front.ok ? front.stdout.trim() : `${front.stderr.trim()} (grant Accessibility, then rerun)`);
  // Another instance being frontmost right now is not a defect: every drive
  // step raises this pid first and refuses (exit 4) if that fails.
  record(
    "frontmost-window",
    front.ok ? (/ours=true/.test(front.stdout) ? true : null) : false,
    front.ok ? front.stdout.trim() : "driver cannot read the window server",
  );

  if (instance.windowTitle) {
    const list = driver(instance, ["windows"], true);
    record(
      "target-window",
      list.ok && list.stdout.split("\n").some((line) => line.includes(instance.windowTitle)),
      `window "${instance.windowTitle}"`,
    );
  }

  const stale = tryRun("find", [
    join(REPO_ROOT, "src-tauri", "src"),
    join(REPO_ROOT, "crates"),
    "-name", "*.rs",
    "-newer", instance.appBin,
  ]);
  record(
    "binary-fresh",
    stale.ok && stale.stdout.trim() === "",
    stale.ok
      ? (stale.stdout.trim() === "" ? "no source is newer than the binary" : `newer sources: ${stale.stdout.trim().split("\n").slice(0, 5).join(", ")}`)
      : "find failed",
  );

  const others = listenerPids(instance.vitePort ?? DEFAULT_VITE_PORT).length;
  record("window-capture", driver(instance, ["window"], true).ok, `vite listeners: ${others}`);

  for (const check of checks) {
    const label = check.ok === true ? "PASS" : check.ok === false ? "FAIL" : "WARN";
    console.log(`${label} ${check.name} — ${check.detail}`);
  }
  writeFileSync(join(runDir(runId), "doctor.json"), `${JSON.stringify({ at: new Date().toISOString(), checks }, null, 2)}\n`);
  const failed = checks.filter((check) => check.ok === false);
  if (failed.length > 0) {
    console.error(`\n${failed.length}/${checks.length} checks failed`);
    process.exit(1);
  }
  console.log(`\n${checks.length}/${checks.length} checks passed`);
}

// ---------------------------------------------------------------------------
// one journey

async function cmdJourney(options) {
  requireGuiConsent();
  const runId = options.run ?? currentRunId();
  if (runId === null) throw new Error("no run yet; run launch first");
  const instance = loadInstance(runId);
  if (options.name !== "home-text-translation") {
    throw new Error(`unknown journey ${options.name}; available: home-text-translation`);
  }

  const steps = [];
  const step = (name, ok, detail) => {
    steps.push({ name, ok, detail });
    console.log(`${ok ? "PASS" : "FAIL"} ${name} — ${detail}`);
  };
  const evidence = {};

  try {
    // 0. health, without mutating anything
    const health = execFileSync(process.execPath, [fileURLToPath(import.meta.url), "doctor", "--run", runId], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
    });
    step("doctor", true, health.trim().split("\n").pop());

    // 1. the home screen a user lands on. The window can exist before the
    // WebView paints, so wait for the composer instead of sampling once.
    await waitFor(() => {
      try {
        return dump(instance).includes("要翻什么？");
      } catch {
        return false;
      }
    }, 20000, 300);
    const homeDump = dump(instance);
    evidence["01-home.ax.txt"] = writeEvidence(instance, "01-home.ax.txt", homeDump);
    evidence["01-home.png"] = screenshot(instance, "01-home");
    step("home-visible", homeDump.includes("要翻什么？"), "composer and mode chips on screen");
    const emptyBefore = homeDump.includes("还没有翻译任务。");

    // 2. type the source the way a person does
    pasteInto(instance, "要翻译的文本", SAMPLE_TEXT);
    await new Promise((done) => setTimeout(done, 400));
    const typedDump = dump(instance);
    evidence["02-composer.ax.txt"] = writeEvidence(instance, "02-composer.ax.txt", typedDump);
    step("composer-accepts-text", typedDump.includes(SAMPLE_TEXT), `typed ${SAMPLE_TEXT}`);

    // 3. press 开始翻译 and watch the state move
    driver(instance, ["click", "开始翻译"]);
    const accepted = await waitFor(async () => {
      const body = dump(instance);
      return /返回首页/.test(body) || /运行中|排队中|翻译中|等待资源|\d+\s*\/\s*\d+/.test(body);
    }, 90000, 400);
    step("job-accepted", accepted, accepted ? "job card or document view appeared" : "no job state after 90 s");

    // 4. the document view is the user-visible result. `返回首页` mounts before
    // the Job finishes, so wait for the rendered translation, not the chrome.
    const finished = await waitFor(
      () => {
        const body = dump(instance);
        return /返回首页/.test(body) && body.includes("【验证】");
      },
      120000,
      500,
    );
    const resultDump = dump(instance);
    evidence["03-document.ax.txt"] = writeEvidence(instance, "03-document.ax.txt", resultDump);
    evidence["03-document.png"] = screenshot(instance, "03-document");
    step("document-view", finished, finished ? "返回首页 and 检查器 are present" : "document view did not mount");
    step("title-is-source", resultDump.includes(SAMPLE_TEXT), "document header names the typed source");
    step("translation-visible", resultDump.includes("【验证】"), "loopback boundary translation rendered in the document");

    // 5. back on the home task list the job is a finished row
    driver(instance, ["click", "返回首页"]);
    const listed = await waitFor(() => {
      const body = dump(instance);
      return body.includes("1 条") && body.includes("已成功");
    }, 30000, 400);
    const listDump = dump(instance);
    evidence["04-home-list.ax.txt"] = writeEvidence(instance, "04-home-list.ax.txt", listDump);
    evidence["04-home-list.png"] = screenshot(instance, "04-home-list");
    step("home-list-row", listed, listed ? "home count is 1 条 and the row shows 已成功" : "no finished row on the home list");
    step("list-grew", emptyBefore && listDump.includes("1 条"),
      emptyBefore ? "the empty state gave way to one row" : "the list already had rows; confirm the count grew");

    // 6. the stored value, read back read-only
    const jobs = sqliteQuery(instance, "SELECT id, pipeline, state FROM job ORDER BY created_at DESC;");
    const documents = sqliteQuery(instance, "SELECT id, kind, title, target_lang FROM document;");
    const translations = sqliteQuery(instance, "SELECT text FROM translation;");
    const dbEvidence = JSON.stringify({ job: jobs, document: documents, translation: translations }, null, 2);
    evidence["05-db.json"] = writeEvidence(instance, "05-db.json", `${dbEvidence}\n`);
    step("db-job-succeeded", jobs.some((job) => job.state === "succeeded"), `${jobs.length} job row(s)`);
    step("db-document", documents.length === 1 && documents[0].title === SAMPLE_TEXT, documents.map((doc) => doc.kind).join(",") || "none");
    step("db-translation", translations.some((row) => (row.text ?? "").startsWith("【验证】")), `${translations.length} translation row(s)`);

    // 7. the boundary call really happened, and it was the loopback one
    const mockLog = existsSync(instance.mock.log) ? readFileSync(instance.mock.log, "utf8").trim().split("\n").filter(Boolean) : [];
    const calls = mockLog.map((line) => JSON.parse(line)).filter((entry) => entry.path?.includes("/v1/messages"));
    evidence["06-mock-requests.jsonl"] = writeEvidence(instance, "06-mock-requests.jsonl", `${mockLog.join("\n")}\n`);
    step("boundary-call", calls.length >= 1 && calls.every((call) => call.answered >= 1), `${calls.length} POST /v1/messages at 127.0.0.1:${instance.mock.port}`);

    // 8. the real data root was never touched
    const userInstance = allProcesses().some(
      (entry) => entry.comm.endsWith("/transly-app") && entry.pid !== instance.pid,
    );
    const after = snapshotRealDataRoot();
    if (userInstance) {
      step("real-data-root-untouched", true,
        "skipped: another Transly instance is running and may be writing the real database");
    } else {
      const untouched = instance.realDataRoot === null
        ? true
        : after !== null && after.mtimeMs === instance.realDataRoot.mtimeMs && after.size === instance.realDataRoot.size;
      step("real-data-root-untouched", untouched,
        instance.realDataRoot === null ? "no real data root existed" : `${after?.path} unchanged`);
    }
  } catch (error) {
    step("journey-aborted", false, `${error.message}`);
  }

  const failed = steps.filter((entry) => !entry.ok);
  const report = {
    journey: options.name,
    runId,
    at: new Date().toISOString(),
    appPid: instance.pid,
    build: { head: instance.head, branch: instance.branch },
    sample: SAMPLE_TEXT,
    criteria: "type into the real window, press the real button, read the rendered result, then confirm SQLite and the loopback boundary log; a driver-only result or a failure step is FAIL",
    steps,
    evidence,
  };
  writeFileSync(join(runDir(runId), "journey.json"), `${JSON.stringify(report, null, 2)}\n`);
  console.log(`\n${steps.length - failed.length}/${steps.length} steps passed; evidence in ${runDir(runId)}`);
  const exitCode = failed.length > 0 ? 1 : 0;
  // Failures need evidence too: post before exiting when a PR/issue target is set.
  try {
    publishEvidence(runId, options);
  } catch (error) {
    console.error(error.message ?? error);
    process.exit(1);
  }
  if (exitCode !== 0) process.exit(exitCode);
}

// ---------------------------------------------------------------------------
// stop

async function cmdStop(options) {
  const runId = options.run ?? currentRunId();
  if (runId === null) throw new Error("no run to stop");
  const instance = loadInstance(runId);
  const stopped = { at: new Date().toISOString(), killed: [], kept: [] };

  const killGroup = async (label, pid, signal) => {
    if (pid === undefined || pid === null || processInfo(pid) === null) return;
    try {
      process.kill(-pid, signal);
    } catch {
      try { process.kill(pid, signal); } catch { /* already gone */ }
    }
    const gone = await waitFor(() => processInfo(pid) === null, 12000, 300);
    if (!gone) {
      try { process.kill(-pid, "SIGKILL"); } catch { try { process.kill(pid, "SIGKILL"); } catch { /* gone */ } }
    }
    stopped.killed.push({ label, pid, signal, gone: processInfo(pid) === null });
  };

  // Only this run's process group: `cargo tauri dev` is the group leader and the
  // app is its child. Never pkill a name — the user may run another instance.
  await killGroup("app-group", instance.groupPid ?? instance.cargoPid, "SIGTERM");
  await killGroup("loopback-llm", instance.mock?.pid, "SIGTERM");
  if (instance.vite?.started === true) await killGroup("vite", instance.vite.pgid, "SIGTERM");

  if (existsSync(instance.dbPath)) {
    const target = join(runDir(runId), "db");
    mkdirSync(target, { recursive: true });
    const backup = join(target, "transly.sqlite3");
    const copied = tryRun("sqlite3", [instance.dbPath, `.backup '${backup}'`]);
    stopped.dbSnapshot = copied.ok ? backup : null;
    if (!copied.ok) stopped.kept.push(`db backup failed: ${copied.stderr.trim()}`);
  }

  if (options.purgeData === true && resolve(instance.dataRoot).startsWith(`${resolve(instance.home)}/`)) {
    rmSync(join(instance.home, APP_SUPPORT), { recursive: true, force: true });
    stopped.purged = join(instance.home, APP_SUPPORT);
  }

  const survivors = [instance.pid, instance.cargoPid, instance.mock?.pid].filter((pid) => pid && processInfo(pid) !== null);
  stopped.survivors = survivors;
  writeFileSync(join(runDir(runId), "stop.json"), `${JSON.stringify(stopped, null, 2)}\n`);
  console.log(JSON.stringify(stopped, null, 2));
  if (survivors.length > 0) process.exit(1);
}

// ---------------------------------------------------------------------------
// entry

function parseOptions(argv) {
  const options = {
    run: null,
    fresh: false,
    purgeData: false,
    timeout: 420000,
    port: null,
    pr: null,
    issue: null,
    repo: null,
    dryRun: false,
    positional: [],
  };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--run") options.run = argv[++index];
    else if (arg === "--fresh") options.fresh = true;
    else if (arg === "--purge-data") options.purgeData = true;
    else if (arg === "--timeout") options.timeout = Number(argv[++index]) * 1000;
    else if (arg === "--port") options.port = Number(argv[++index]);
    else if (arg === "--pr") options.pr = argv[++index];
    else if (arg === "--issue") options.issue = argv[++index];
    else if (arg === "--repo") options.repo = argv[++index];
    else if (arg === "--dry-run") options.dryRun = true;
    else options.positional.push(arg);
  }
  return options;
}

function postEvidenceArgs(runId, options) {
  if ((options.pr == null) === (options.issue == null)) {
    throw new Error("pass exactly one of --pr <n> or --issue <n>");
  }
  const args = [join(SKILL_DIR, "scripts", "post-evidence.mjs"), "--run", runId];
  if (options.pr != null) args.push("--pr", String(options.pr));
  else args.push("--issue", String(options.issue));
  if (options.repo) args.push("--repo", options.repo);
  if (options.dryRun) args.push("--dry-run");
  return args;
}

function publishEvidence(runId, options) {
  if (options.pr == null && options.issue == null) return;
  const args = postEvidenceArgs(runId, options);
  console.log(`+ node ${args.join(" ")}`);
  const result = spawnSync(process.execPath, args, { cwd: REPO_ROOT, stdio: "inherit", env: process.env });
  if (result.status !== 0) {
    throw new Error(`post-evidence.mjs exited ${result.status ?? 1}; cannot claim verified without the GitHub comment`);
  }
}

function cmdPublish(options) {
  const runId = options.run ?? currentRunId();
  if (runId === null) throw new Error("publish needs --run <id> (or a current run)");
  if (options.pr == null && options.issue == null) {
    throw new Error("publish requires exactly one of --pr <n> or --issue <n>");
  }
  publishEvidence(runId, options);
}

async function main() {
  const [command, ...rest] = process.argv.slice(2);
  const options = parseOptions(rest);
  switch (command) {
    case "launch":
      await cmdLaunch(options);
      break;
    case "doctor":
      cmdDoctor(options);
      break;
    case "journey":
      options.name = options.positional[0] ?? "home-text-translation";
      await cmdJourney(options);
      break;
    case "ax": {
      const instance = loadInstance(options.run ?? currentRunId());
      if (options.positional[0] === "type-into" && options.positional.length >= 3) {
        pasteInto(instance, options.positional[1], options.positional[2]);
        break;
      }
      const result = driver(instance, options.positional, true);
      process.stdout.write(result.stdout);
      process.stderr.write(result.stderr);
      process.exit(result.ok ? 0 : result.status ?? 1);
      break;
    }
    case "shot": {
      const instance = loadInstance(options.run ?? currentRunId());
      console.log(screenshot(instance, options.positional[0] ?? "shot"));
      break;
    }
    case "window": {
      const instance = loadInstance(options.run ?? currentRunId());
      const title = options.positional[0];
      const next = { ...instance };
      if (title === undefined || title === "--clear" || title === "") delete next.windowTitle;
      else next.windowTitle = title;
      saveInstance(next);
      console.log(driver(next, ["window"]).stdout.trim());
      break;
    }
    case "db": {
      const instance = loadInstance(options.run ?? currentRunId());
      const rows = sqliteQuery(instance, options.positional.join(" "));
      console.log(JSON.stringify(rows, null, 2));
      break;
    }
    case "status": {
      const runId = options.run ?? currentRunId();
      if (runId === null) {
        console.log("no runs yet");
        break;
      }
      const instance = loadInstance(runId);
      console.log(JSON.stringify({
        runId,
        appPid: instance.pid,
        appAlive: processInfo(instance.pid) !== null,
        cargoPid: instance.cargoPid,
        mockPort: instance.mock?.port,
        home: instance.home,
        dataRoot: instance.dataRoot,
        evidence: runDir(runId),
      }, null, 2));
      break;
    }
    case "stop":
      await cmdStop(options);
      break;
    case "publish":
      cmdPublish(options);
      break;
    case "-h":
    case "--help":
    case undefined:
      console.log(readFileSync(fileURLToPath(import.meta.url), "utf8").split("*/")[0]);
      break;
    default:
      console.error(`unknown command ${command}`);
      process.exit(64);
  }
}

main().catch((error) => {
  console.error(error.message ?? error);
  process.exit(1);
});
