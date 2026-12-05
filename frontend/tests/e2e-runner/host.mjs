#!/usr/bin/env node
/**
 * Real-window host suite for T31 F05.
 *
 *   pnpm --dir frontend test:e2e -- --suite host --app <path/to/Transly.app> \
 *       [--out <evidence dir>] [--record <clip.mov>] [--keep-open]
 *
 * The suite launches the installed app (never a mock WebView), captures the
 * screen, and asserts the window is actually visible. A black frame is a FAIL;
 * an app that cannot be launched is a FAIL with the screenshot left behind.
 *
 * It deliberately does not treat driver output as proof: the process check,
 * the screenshot luma gate and the stderr `job_host_ready` line are all
 * independent signals, and every one must pass.
 */

import { execFileSync, spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, readdirSync, realpathSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";

const USAGE = `Usage: node tests/e2e-runner/host.mjs --app <Transly.app> [options]

  --suite <name>      suite to run ("host", "glossary-history", "quick-result", "preferences-desktop" or "speech")
  --app <path>        Transly.app bundle to launch (required for "host")
  --out <dir>         evidence directory (default <app>/../../evidence)
  --record <mov>      record the run to this .mov with ffmpeg avfoundation
  --keep-open         do not quit the app at the end
  --interactive       real-window/device checks need a human (accepted, inert when no app)
  --timeout <ms>      launch/ready timeout (default 20000)
`;

const options = { suite: "host", app: null, out: null, record: null, keepOpen: false, timeout: 20000, screenDevice: "2", interactive: false };
for (let index = 2; index < process.argv.length; index += 1) {
  const arg = process.argv[index];
  const next = () => process.argv[++index];
  switch (arg) {
    case "--suite": options.suite = next(); break;
    case "--app": options.app = next(); break;
    case "--out": options.out = next(); break;
    case "--record": options.record = next(); break;
    case "--screen-device": options.screenDevice = next(); break;
    case "--keep-open": options.keepOpen = true; break;
    case "--interactive": options.interactive = true; break;
    case "--timeout": options.timeout = Number(next()); break;
    case "-h": case "--help": console.log(USAGE); process.exit(0); break;
    // pnpm forwards its own `--` separator to the script; ignore it.
    case "--": break;
    default: console.error(`unknown option ${arg}\n${USAGE}`); process.exit(2);
  }
}

const SUITES = new Set(["host", "glossary-history", "quick-result", "preferences-desktop", "speech"]);
if (!SUITES.has(options.suite)) {
  console.error(
    `unknown suite ${JSON.stringify(options.suite)}; expected "host", "glossary-history", "quick-result", "preferences-desktop" or "speech"`,
  );
  process.exit(2);
}
if (options.suite === "host" && !options.app) {
  console.error(`--app is required for the host suite\n${USAGE}`);
  process.exit(2);
}

// The preferences suite needs a real window. Without an installed app every
// gate is NOT VERIFIED, never a pass: the UI unit suite is the only evidence
// that exists in a headless run.
if (options.suite === "preferences-desktop" && !options.app) {
  const report = {
    build_id: "unknown",
    suite: "preferences-desktop",
    started_at: new Date().toISOString(),
    results: [
      { name: "P14 window 720x520 and five categories", ok: null, detail: "no installed app" },
      { name: "P14/P17 instant apply survives reopen", ok: null, detail: "no installed app" },
      { name: "P16 six themes preserve input, job and focus order", ok: null, detail: "no installed app" },
      { name: "P16 reduced-motion at the window", ok: null, detail: "no installed app" },
      { name: "P15 tray/hotkey/floating-ball real runs", ok: null, detail: "no installed app" },
      { name: "P25 model/permission remedies in the app", ok: null, detail: "no installed app" },
    ],
  };
  const out = join(tmpdir(), "transly-evidence", "preferences-desktop");
  mkdirSync(out, { recursive: true });
  writeFileSync(join(out, "preferences-desktop-report.json"), `${JSON.stringify(report, null, 2)}\n`);
  for (const result of report.results) console.log(`UNVERIFIED ${result.name} — ${result.detail}`);
  console.log(`\nUNVERIFIED preferences-desktop suite — ${join(out, "preferences-desktop-report.json")}`);
  process.exit(0);
}

function findExecutable(bundle) {
  const dir = join(bundle, "Contents", "MacOS");
  if (!existsSync(dir)) return null;
  for (const name of readdirSync(dir)) {
    const candidate = join(dir, name);
    try {
      if (statSync(candidate).isFile()) return candidate;
    } catch {
      /* skip unreadable entries */
    }
  }
  return null;
}

const results = [];
function record(name, ok, detail) {
  results.push({ name, ok, detail });
  const label = ok === true ? "PASS" : ok === false ? "FAIL" : "UNVERIFIED";
  console.log(`${label} ${name}${detail ? ` — ${detail}` : ""}`);
}

function run(command, args, opts = {}) {
  return execFileSync(command, args, { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], ...opts });
}

// App-dependent state. `glossary-history` treats a missing or unreachable app
// as a NOT VERIFIED gate, never a hard exit, so `app` may stay null.
if (options.suite === "preferences-desktop" && options.app) {
  // The real-window checks live in the dedicated preferences runner; this
  // entry only supplies the uniform `--suite` surface the ticket names.
  const args = [join(dirname(new URL(import.meta.url).pathname), "preferences.mjs"), "--app", options.app];
  if (options.out) args.push("--out", options.out);
  if (options.record) args.push("--record", options.record);
  args.push("--timeout", String(options.timeout));
  const child = spawnSync(process.execPath, args, { stdio: "inherit" });
  process.exit(child.status ?? 1);
}

const app = options.app ? resolve(options.app) : null;
const executable = app === null ? null : findExecutable(app);
const manifestPath = app === null ? null : join(app, "Contents", "Resources", "build-manifest.json");
const appReachable = app !== null && existsSync(app) && executable !== null;
if (options.suite === "host" && !appReachable) {
  console.error(`FAIL: ${app} is not a Transly.app bundle`);
  process.exit(1);
}
const manifest =
  app !== null && manifestPath !== null && existsSync(manifestPath)
    ? JSON.parse(readFileSync(manifestPath, "utf8"))
    : { build_id: "unknown" };
const buildId = manifest.build_id ?? "unknown";
const defaultOut =
  app === null
    ? join(tmpdir(), "transly-evidence", buildId)
    : join(app, "..", "..", "evidence", buildId);
const requestedOut = resolve(options.out ?? defaultOut);
mkdirSync(requestedOut, { recursive: true });
const outDir = realpathSync(requestedOut);

/** Write the JSON report and exit with the suite's pass/fail status. */
function finish(suite, extra = {}) {
  const failed = results.filter((result) => result.ok === false);
  const unverified = results.filter((result) => result.ok === null);
  const report = {
    build_id: buildId,
    suite,
    started_at: new Date().toISOString(),
    results,
    ...extra,
  };
  const reportPath = join(outDir, `${suite}-report.json`);
  writeFileSync(reportPath, `${JSON.stringify(report, null, 2)}\n`);
  const verdict = failed.length > 0 ? "FAIL" : unverified.length > 0 ? "UNVERIFIED" : "PASS";
  console.log(`\n${verdict} ${suite} suite — ${reportPath}`);
  process.exit(failed.length === 0 ? 0 : 1);
}

/** Compile the accessibility driver once, or return null when unavailable. */
function compileDriver() {
  const source = join(dirname(new URL(import.meta.url).pathname), "ui-driver.swift");
  const binary = join(tmpdir(), "transly-ui-driver");
  if (!existsSync(source)) return null;
  try {
    execFileSync("swiftc", ["-O", source, "-o", binary], { stdio: "inherit" });
    return binary;
  } catch {
    return null;
  }
}

/** Feature mount ids from the generated Rust registry. */
function readMounts(repoRoot) {
  const path = join(repoRoot, "src-tauri", "src", "ui_registry_generated.rs");
  if (!existsSync(path)) return [];
  const source = readFileSync(path, "utf8");
  const marker = "pub(crate) static MOUNTS: &[&str] = &[";
  const start = source.indexOf(marker);
  if (start < 0) return [];
  const body = source.slice(start + marker.length);
  const end = body.indexOf("];");
  if (end < 0) return [];
  return [...body.slice(0, end).matchAll(/"([a-z0-9_]+)"/g)].map((match) => match[1]);
}

function codeSignVerified() {
  try {
    run("codesign", ["--verify", "--deep", "--strict", app]);
    return true;
  } catch {
    return false;
  }
}

function averageLuma(png) {
  const result = spawnSync("ffmpeg", [
    "-hide_banner", "-loglevel", "info", "-i", png,
    "-vf", "signalstats,metadata=print:key=lavfi.signalstats.YAVG",
    "-f", "null", "-",
  ], { encoding: "utf8" });
  const match = /lavfi\.signalstats\.YAVG=([0-9.]+)/.exec(`${result.stdout ?? ""}${result.stderr ?? ""}`);
  return match ? Number(match[1]) : null;
}

/** The on-screen Transly window id, so the capture is the window and not the desktop. */
function findWindowId() {
  const script = [
    "import Quartz",
    "opts = Quartz.kCGWindowListOptionOnScreenOnly | Quartz.kCGWindowListExcludeDesktopElements",
    "for w in Quartz.CGWindowListCopyWindowInfo(opts, Quartz.kCGNullWindowID):",
    "    if w.get('kCGWindowOwnerName') == 'Transly' and w.get('kCGWindowLayer') == 0:",
    "        print(w.get('kCGWindowNumber')); break",
  ].join("\n");
  const result = spawnSync("python3", ["-c", script], { encoding: "utf8" });
  const id = (result.stdout ?? "").trim();
  return /^\d+$/.test(id) ? id : null;
}

function ocr(png) {
  const result = spawnSync("tesseract", [png, "stdout", "--psm", "6"], { encoding: "utf8" });
  return result.stdout ?? "";
}

async function waitFor(predicate, timeoutMs, intervalMs = 200) {
  const until = Date.now() + timeoutMs;
  while (Date.now() < until) {
    if (predicate()) return true;
    await new Promise((done) => setTimeout(done, intervalMs));
  }
  return false;
}

function pids(pattern) {
  try {
    return run("pgrep", ["-fl", pattern]).split("\n").filter(Boolean);
  } catch {
    return [];
  }
}

async function main() {
  record("H0 bundle", true, app);
  record("H1 codesign", codeSignVerified(), "ad-hoc signature verifies");

  // Launch through LaunchServices: a directly spawned executable loses its
  // bundle context, so the engine layout resolves to "unknown path" and the
  // app reports `job_host_skip`. The log lives outside TCC-protected folders.
  try { run("pkill", ["-f", "Contents/MacOS/transly-app"]); } catch { /* none running */ }
  await new Promise((done) => setTimeout(done, 800));
  const logPath = join(tmpdir(), `transly-host-${process.pid}.log`);
  writeFileSync(logPath, "");
  run("open", ["-n", "--stderr", logPath, "--stdout", `${logPath}.out`, app]);
  const readLog = () => (existsSync(logPath) ? readFileSync(logPath, "utf8") : "");
  let stderr = "";
  let recorder = null;
  if (options.record) {
    recorder = spawn("ffmpeg", [
      "-hide_banner", "-loglevel", "error", "-y",
      "-f", "avfoundation", "-i", `${options.screenDevice}:none`, "-t", "10", options.record,
    ], { stdio: ["ignore", "ignore", "inherit"] });
  }

  await new Promise((done) => setTimeout(done, 1200));
  const running = pids(executable);
  record("H2 process", running.length > 0, running[0] ?? "not running");

  // Wait for the host to report ready before capturing; the shell paints right
  // after that line, so the screenshot is not a white first frame.
  const ready = await waitFor(() => {
    stderr = readLog();
    return /job_host_ready|job_host_skip/.test(stderr);
  }, options.timeout);
  record(
    "H3 job host",
    /job_host_ready/.test(stderr),
    ready ? (stderr.match(/job_host_\w+/g) ?? []).join(",") : "no job_host line",
  );
  await new Promise((done) => setTimeout(done, 1200));

  const screenshot = join(outDir, "host-window.png");
  const windowId = findWindowId();
  record("H4 window", windowId !== null, windowId === null ? "no Transly window" : `id=${windowId}`);

  let text = "";
  // tesseract under-reads 12 px CJK, so the window text gate asks for the title
  // it does read and the launcher surface is proven through accessibility.
  const driver = join(tmpdir(), "transly-ui-driver");
  const surfaceCheck = (value) => {
    if (!/Transly/.test(value)) return false;
    if (!existsSync(driver)) return /Ready|翻译|历史/.test(value);
    try {
      const texts = run(driver, ["texts"]);
      return /翻译|历史/.test(texts);
    } catch {
      return false;
    }
  };
  const surfaceText = (value) => /Transly/.test(value) && /翻译|历史|Ready/.test(value);
  for (let attempt = 0; attempt < 4 && !surfaceCheck(text); attempt += 1) {
    try {
      run("screencapture", ["-x", ...(windowId === null ? [] : ["-l", windowId]), screenshot]);
    } catch (error) {
      record("H5 screenshot", false, String(error));
      break;
    }
    text = ocr(screenshot);
    if (!surfaceCheck(text)) {
      await new Promise((done) => setTimeout(done, 600));
    }
  }
  if (existsSync(screenshot)) {
    const luma = averageLuma(screenshot);
    record(
      "H5 screenshot",
      luma !== null && luma > 8,
      luma === null ? "luma unreadable" : `YAVG=${luma.toFixed(1)}`,
    );
    record(
      "H6 surface text",
      surfaceCheck(text),
      `len=${text.length} ${JSON.stringify(text.replace(/\s+/g, " ").trim().slice(0, 60))}`,
    );
  }

  if (!options.keepOpen) {
    try { run("osascript", ["-e", 'quit app "Transly"']); } catch { /* fall through to kill */ }
    const gone = await waitFor(() => pids(executable).length === 0, 8000);
    if (!gone) {
      try { run("pkill", ["-f", "Contents/MacOS/transly-app"]); } catch { /* gone */ }
    }
  }
  if (recorder) {
    try { recorder.kill("SIGINT"); } catch { /* already gone */ }
  }

  const residual = pids("transly-engine").filter((line) => !line.includes("e2e-runner"));
  record("H7 no engine residue", residual.length === 0, residual.join("; ") || "none");

  writeFileSync(logPath, stderr);
  finish("host", { app, stderr_tail: stderr.split("\n").slice(-20).join("\n") });
}

/**
 * T23 glossary-history suite. The non-window checks run against the frozen
 * registry and mount table and need no installed app; the real-window overlay
 * check runs only when an app is reachable and is otherwise recorded as NOT
 * VERIFIED.
 */
async function runGlossaryHistory() {
  const repoRoot = resolve(process.cwd(), "..");

  const registryOk = (() => {
    try {
      run("python3", [join(repoRoot, "scripts", "generate-ui-registry.py"), "--check"]);
      return true;
    } catch {
      return false;
    }
  })();
  record("G0 registry in sync", registryOk, "generate-ui-registry --check");
  const mounts = readMounts(repoRoot);
  record("G1 glossary mount listed", mounts.includes("glossary"), mounts.join(","));
  record("G2 history mount listed", mounts.includes("history"), mounts.join(","));

  if (!appReachable) {
    record("G3 real-window overlays", null, "NOT VERIFIED: no installed app");
    finish("glossary-history", { app: options.app ?? "no installed app" });
    return;
  }

  record("G3 bundle", true, app);
  try { run("pkill", ["-f", "Contents/MacOS/transly-app"]); } catch { /* none running */ }
  await new Promise((done) => setTimeout(done, 800));
  const logPath = join(tmpdir(), `transly-glossary-history-${process.pid}.log`);
  writeFileSync(logPath, "");
  run("open", ["-n", "--stderr", logPath, "--stdout", `${logPath}.out`, app]);
  const readLog = () => (existsSync(logPath) ? readFileSync(logPath, "utf8") : "");
  let stderr = "";
  const ready = await waitFor(() => {
    stderr = readLog();
    return /job_host_ready|job_host_skip/.test(stderr);
  }, options.timeout);
  record(
    "G4 job host",
    /job_host_ready/.test(stderr),
    ready ? (stderr.match(/job_host_\w+/g) ?? []).join(",") : "no job_host line",
  );
  await new Promise((done) => setTimeout(done, 1200));

  const driver = compileDriver();
  if (driver === null) {
    record("G5 overlay buttons", false, "driver unavailable");
  } else {
    try {
      const buttons = run(driver, ["list-buttons"]);
      record(
        "G5 overlay buttons",
        /术语/.test(buttons) && /历史/.test(buttons),
        `术语=${/术语/.test(buttons)} 历史=${/历史/.test(buttons)}`,
      );
    } catch (error) {
      record("G5 overlay buttons", false, String(error));
    }
  }

  if (!options.keepOpen) {
    try { run("osascript", ["-e", 'quit app "Transly"']); } catch { /* fall through to kill */ }
    const gone = await waitFor(() => pids(executable).length === 0, 8000);
    if (!gone) {
      try { run("pkill", ["-f", "Contents/MacOS/transly-app"]); } catch { /* gone */ }
    }
  }

  const residual = pids("transly-engine").filter((line) => !line.includes("e2e-runner"));
  record("G6 no engine residue", residual.length === 0, residual.join("; ") || "none");

  finish("glossary-history", { app, stderr_tail: stderr.split("\n").slice(-20).join("\n") });
}

/**
 * T32 quick-result suite. The non-window checks run against the frozen
 * registry, mount table and command spec. The real two-OS window gates need an
 * installed app and a bound OS hotkey; without them they are NOT VERIFIED, and
 * driver output is never accepted as a substitute.
 */
async function runQuickResult() {
  const repoRoot = resolve(process.cwd(), "..");

  const registryOk = (() => {
    try {
      run("python3", [join(repoRoot, "scripts", "generate-ui-registry.py"), "--check"]);
      return true;
    } catch {
      return false;
    }
  })();
  record("Q0 registry in sync", registryOk, "generate-ui-registry --check");

  const mounts = readMounts(repoRoot);
  record("Q1 quick_result mount listed", mounts.includes("quick_result"), mounts.join(","));

  const registrySource = readFileSync(
    join(repoRoot, "src-tauri", "src", "ui_registry_generated.rs"),
    "utf8",
  );
  const commands = [
    "desktop_quick_result_start",
    "desktop_quick_result_status",
    "desktop_quick_result_cancel",
    "desktop_quick_result_close",
    "quick_result_trigger",
    "quick_result_close_window",
  ];
  record(
    "Q2 quick_result commands registered",
    commands.every((name) => registrySource.includes(`name: "${name}"`)),
    commands.join(","),
  );

  if (!appReachable) {
    record("Q3 selection overlay", null, "NOT VERIFIED: no installed app");
    record("Q4 screenshot OCR overlay", null, "NOT VERIFIED: no installed app");
    record("Q5 cancel then late result", null, "NOT VERIFIED: no installed app");
    finish("quick-result", { app: options.app ?? "no installed app" });
    return;
  }

  record("Q3 bundle", true, app);
  try { run("pkill", ["-f", "Contents/MacOS/transly-app"]); } catch { /* none running */ }
  await new Promise((done) => setTimeout(done, 800));
  // The GUI launch gets its environment through launchctl; the smoke hook runs
  // a real trigger and opens the overlay without a bound hotkey.
  try { run("launchctl", ["setenv", "TRANSLY_SMOKE_QUICK_RESULT_TEXT", "今日は晴れです。"]); } catch { /* ignores */ }
  const logPath = join(tmpdir(), `transly-quick-result-${process.pid}.log`);
  writeFileSync(logPath, "");
  run("open", ["-n", "--stderr", logPath, "--stdout", `${logPath}.out`, app]);
  const readLog = () => (existsSync(logPath) ? readFileSync(logPath, "utf8") : "");
  let stderr = "";
  const ready = await waitFor(() => {
    stderr = readLog();
    return /job_host_ready|job_host_skip/.test(stderr);
  }, options.timeout);
  record(
    "Q4 job host",
    /job_host_ready/.test(stderr),
    ready ? (stderr.match(/job_host_\w+/g) ?? []).join(",") : "no job_host line",
  );
  await new Promise((done) => setTimeout(done, 1500));

  const driver = compileDriver();
  if (driver === null) {
    record("Q5 overlay text", false, "accessibility driver unavailable");
  } else {
    try {
      const texts = run(driver, ["texts"]);
      record(
        "Q5 overlay text",
        /原文/.test(texts) && /今日は晴れです/.test(texts),
        `原文=${/原文/.test(texts)} 今日は晴れです=${/今日は晴れです/.test(texts)}`,
      );
    } catch (error) {
      record("Q5 overlay text", false, String(error));
    }
  }

  record("Q6 screenshot OCR overlay", null, "NOT VERIFIED: no real screen region + OCR weights");
  record("Q7 cancel then late result", null, "NOT VERIFIED: no installed app window interaction");

  if (!options.keepOpen) {
    try { run("osascript", ["-e", 'quit app "Transly"']); } catch { /* fall through to kill */ }
    const gone = await waitFor(() => pids(executable).length === 0, 8000);
    if (!gone) {
      try { run("pkill", ["-f", "Contents/MacOS/transly-app"]); } catch { /* gone */ }
    }
  }
  try { run("launchctl", ["unsetenv", "TRANSLY_SMOKE_QUICK_RESULT_TEXT"]); } catch { /* ignores */ }

  const residual = pids("transly-engine").filter((line) => !line.includes("e2e-runner"));
  record("Q8 no engine residue", residual.length === 0, residual.join("; ") || "none");

  finish("quick-result", { app, stderr_tail: stderr.split("\n").slice(-20).join("\n") });
}

/**
 * T33 speech suite. The non-window checks run against the frozen registry and
 * mount table; the real two-OS recording run, the screen calibration and the
 * packaged app are NOT VERIFIED without an installed app and real audio/screen
 * devices, and driver output is never accepted as a substitute.
 */
async function runSpeech() {
  const repoRoot = resolve(process.cwd(), "..");

  const registryOk = (() => {
    try {
      run("python3", [join(repoRoot, "scripts", "generate-ui-registry.py"), "--check"]);
      return true;
    } catch {
      return false;
    }
  })();
  record("S0 registry in sync", registryOk, "generate-ui-registry --check");

  const mounts = readMounts(repoRoot);
  record("S1 speech mount listed", mounts.includes("speech"), mounts.join(","));

  const registrySource = readFileSync(
    join(repoRoot, "src-tauri", "src", "ui_registry_generated.rs"),
    "utf8",
  );
  const commands = [
    "retain_recording",
    "speech_bar_open",
    "speech_bar_close",
    "speech_bar_open_region",
    "speech_bar_close_region",
    "speech_bar_resize",
    "speech_bar_save_position",
    "speech_bar_import_srt",
    "speech_bar_mount_document",
    "speech_bar_play",
    "speech_bar_pause",
    "speech_bar_toggle",
    "speech_bar_nudge",
    "speech_bar_seek",
    "speech_bar_set_calibration",
    "speech_bar_sample",
    "speech_bar_get_state",
    "speech_bar_close_session",
  ];
  record(
    "S2 speech commands registered",
    commands.every((name) => registrySource.includes(`name: "${name}"`)),
    commands.join(","),
  );

  record(
    "S3 recording source/timer/stop",
    null,
    "NOT VERIFIED: no installed app and no real audio device",
  );
  record(
    "S4 permission denial terminates without switching microphone",
    null,
    "NOT VERIFIED: no installed app and no real audio device",
  );
  record(
    "S5 subtitle bar real window",
    null,
    "NOT VERIFIED: no installed app",
  );
  record(
    "S6 screen calibration (region + OCR match)",
    null,
    "NOT VERIFIED: no real screen and no OCR model",
  );
  record(
    "S7 unsaved recording leaves no history/audio",
    null,
    "NOT VERIFIED: no installed app",
  );

  finish("speech", { app: options.app ?? "no installed app" });
}

const runner =
  options.suite === "host"
    ? main
    : options.suite === "quick-result"
      ? runQuickResult
      : options.suite === "speech"
        ? runSpeech
        : runGlossaryHistory;
runner().catch((error) => {
  console.error(`FAIL ${options.suite} suite: ${error?.stack ?? error}`);
  process.exit(1);
});
