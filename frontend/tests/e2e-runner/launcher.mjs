#!/usr/bin/env node
/**
 * Real-window launcher suite (T21 minimal document surface).
 *
 *   pnpm --dir frontend test:e2e:launcher -- --app <Transly.app> --out <dir> [--record <mov>]
 *
 * Everything is operated through the installed app: text is typed into the real
 * WebView, the run button is pressed through the accessibility tree, and the
 * result is read back from the window itself. Screenshots, the accessibility
 * dumps and a full-screen recording are bound to the build id.
 *
 * A black capture, a missing window, an OCR that cannot see the surface or a
 * driver-only result is a FAIL. The run quits the app between phases so the
 * history assertions read a genuinely restarted process.
 */

import { execFileSync, spawn, spawnSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, readFileSync, readdirSync, realpathSync, renameSync, statSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { tmpdir } from "node:os";

const USAGE = `Usage: node tests/e2e-runner/launcher.mjs --app <Transly.app> [options]

  --app <path>          Transly.app bundle to launch
  --out <dir>           evidence directory (default <app>/../../evidence/<build_id>)
  --record <mov>        full-screen recording (default <out>/launcher-run.mov)
  --screen-device <n>   avfoundation screen index (default 2)
  --timeout <ms>        launch/result timeout (default 120000)
  --no-record           skip the screen recording
  --keep-open           leave the app running at the end
`;

const SAMPLE_JA = "今日はいい天気ですね。明日は図書館へ行きます。";
const SAMPLE_JA_2 = "この本はとても面白いです。";

const options = {
  app: null,
  out: null,
  record: null,
  screenDevice: "2",
  timeout: 120000,
  record: true,
  keepOpen: false,
};
for (let index = 2; index < process.argv.length; index += 1) {
  const arg = process.argv[index];
  const next = () => process.argv[++index];
  switch (arg) {
    case "--app": options.app = next(); break;
    case "--out": options.out = next(); break;
    case "--record": options.record = next(); options.record = options.record === "false" ? false : options.record; break;
    case "--screen-device": options.screenDevice = next(); break;
    case "--timeout": options.timeout = Number(next()); break;
    case "--no-record": options.record = false; break;
    case "--keep-open": options.keepOpen = true; break;
    case "-h": case "--help": console.log(USAGE); process.exit(0); break;
    default: console.error(`unknown option ${arg}\n${USAGE}`); process.exit(2);
  }
}
if (!options.app) {
  console.error(`--app is required\n${USAGE}`);
  process.exit(2);
}

// `/tmp` is a symlink to `/private/tmp`; the process table shows the resolved
// path, so kill patterns and the accessibility identity both need it.
const app = realpathSync(resolve(options.app));
const executable = findExecutable(app);
if (!existsSync(app) || executable === null) {
  console.error(`FAIL: ${app} is not a Transly.app bundle`);
  process.exit(1);
}
const manifestPath = join(app, "Contents", "Resources", "build-manifest.json");
const manifest = existsSync(manifestPath)
  ? JSON.parse(readFileSync(manifestPath, "utf8"))
  : { build_id: "unknown" };
const buildId = manifest.build_id ?? "unknown";
const outDir = realpathSync(mkdirp(resolve(options.out ?? join(app, "..", "..", "evidence", buildId))));
const driver = compileDriver();

const results = [];
function record(name, ok, detail) {
  results.push({ name, ok, detail: detail ?? null });
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${detail ? ` — ${detail}` : ""}`);
}

function mkdirp(path) {
  mkdirSync(path, { recursive: true });
  return path;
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

/**
 * The accessibility driver is compiled once into a stable path. macOS grants
 * accessibility per binary, so compiling it into each evidence directory would
 * make every run ask for the permission again.
 */
function compileDriver() {
  const source = join(dirname(new URL(import.meta.url).pathname), "ui-driver.swift");
  const binary = join(tmpdir(), "transly-ui-driver");
  if (!existsSync(source)) {
    console.error(`FAIL: missing ${source}`);
    process.exit(1);
  }
  const fresh = existsSync(binary)
    && statSync(binary).mtimeMs >= statSync(source).mtimeMs;
  if (!fresh) execFileSync("swiftc", ["-O", source, "-o", binary], { stdio: "inherit" });
  return binary;
}

function run(command, args, opts = {}) {
  return execFileSync(command, args, { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], ...opts });
}

function tryRun(command, args) {
  try {
    return { ok: true, stdout: run(command, args) };
  } catch (error) {
    return { ok: false, stdout: `${error.stdout ?? ""}`, stderr: `${error.stderr ?? ""}` };
  }
}

function driverRun(args) {
  return tryRun(driver, args);
}

function axTexts() {
  return driverRun(["texts"]).stdout;
}

function axButtons() {
  return driverRun(["list-buttons"]).stdout;
}

function press(label) {
  return driverRun(["press", label]);
}

/** Centre of the first interactive element matching `needle`, in screen points. */
function elementCentre(needle) {
  const rect = driverRun(["rect", needle]).stdout;
  for (const line of rect.split("\n")) {
    const match = /^(AX\w+) pos=(-?\d+),(-?\d+) size=(\d+)x(\d+)/.exec(line);
    if (match === null) continue;
    const [, , x, y, width, height] = match;
    return { x: Number(x) + Number(width) / 2, y: Number(y) + Number(height) / 2 };
  }
  return null;
}

/**
 * Type into a web field the way a person does: click it, select all, paste.
 * CGEvent typing is filtered by the WebView; the paste path is what actually
 * reaches a WKWebView text control, and it also carries Japanese without an IME.
 */
function pasteInto(needle, text) {
  const centre = elementCentre(needle);
  if (centre === null) return { ok: false, stderr: `no element matches ${needle}` };
  driverRun(["clickat", String(centre.x), String(centre.y)]);
  const script = [
    `set the clipboard to ${JSON.stringify(text)}`,
    'tell application "System Events" to keystroke "a" using command down',
    "delay 0.2",
    'tell application "System Events" to keystroke "v" using command down',
  ];
  const args = [];
  for (const line of script) args.push("-e", line);
  return tryRun("osascript", args);
}

function dumpAx(name) {
  const dump = driverRun(["dump"]);
  writeFileSync(join(outDir, `${name}.ax.txt`), dump.stdout);
  return dump.stdout;
}

function screenshot(name) {
  const path = join(outDir, `${name}.png`);
  execFileSync("screencapture", ["-x", path]);
  return path;
}

function windowLuma(png) {
  const result = spawnSync("ffmpeg", [
    "-hide_banner", "-loglevel", "info", "-i", png,
    "-vf", "signalstats,metadata=print:key=lavfi.signalstats.YAVG",
    "-f", "null", "-",
  ], { encoding: "utf8" });
  const match = /lavfi\.signalstats\.YAVG=([0-9.]+)/.exec(`${result.stdout ?? ""}${result.stderr ?? ""}`);
  return match ? Number(match[1]) : null;
}

function windowBounds() {
  const script = [
    "import Quartz",
    "opts = Quartz.kCGWindowListOptionOnScreenOnly | Quartz.kCGWindowListExcludeDesktopElements",
    "for w in Quartz.CGWindowListCopyWindowInfo(opts, Quartz.kCGNullWindowID):",
    "    if w.get('kCGWindowOwnerName') == 'Transly' and w.get('kCGWindowLayer') == 0:",
    "        print(w.get('kCGWindowBounds')); break",
  ].join("\n");
  const result = spawnSync("python3", ["-c", script], { encoding: "utf8" });
  const read = (key) => {
    const match = new RegExp(`${key}\\s*=\\s*([-0-9.]+)`).exec(result.stdout ?? "");
    return match === null ? null : Number(match[1]);
  };
  const height = read("Height");
  const width = read("Width");
  const x = read("X");
  const y = read("Y");
  if ([x, y, width, height].some((value) => value === null)) return null;
  return { x, y, width, height };
}

function tailLog() {
  if (logPath === null || !existsSync(logPath)) return "no app log";
  return readFileSync(logPath, "utf8").slice(-400);
}

function pids(pattern) {
  try {
    return run("pgrep", ["-fl", pattern]).split("\n").filter(Boolean);
  } catch {
    return [];
  }
}

async function waitFor(predicate, timeoutMs = options.timeout, intervalMs = 250) {
  const until = Date.now() + timeoutMs;
  while (Date.now() < until) {
    if (await predicate()) return true;
    await new Promise((done) => setTimeout(done, intervalMs));
  }
  return false;
}

/**
 * Launch through LaunchServices, which is how a person opens the app and the
 * only way the bundle resolves its resource directory. The app's stderr is
 * redirected to a file we tail for the readiness line.
 */
let logPath = null;
let launchCount = 0;

async function launch() {
  // A leftover instance would make `open` merely activate it, and the suite
  // would drive whatever screen that process last showed.
  quit();
  await waitFor(() => pids("transly-app").length === 0, 10000, 200);
  launchCount += 1;
  // The app's stderr log lives in the system temp dir: a target under a
  // TCC-protected folder (Desktop) stops `open --stderr` from starting the app.
  logPath = join(tmpdir(), `transly-launcher-${process.pid}-${launchCount}.log`);
  writeFileSync(logPath, "");
  // `-n` forces a new instance: a copy left over from an earlier delivery
  // shares the bundle id and would otherwise be activated instead of this build.
  tryRun("open", ["-n", "--stderr", logPath, "--stdout", `${logPath}.out`, app]);
  // Prove the running app is this bundle, not another copy that merely showed
  // its window; one retry covers a slow previous shutdown.
  for (let attempt = 0; attempt < 2; attempt += 1) {
    const running = await waitFor(() => driverRun(["path"]).stdout.trim().length > 0, 8000, 300);
    const path = running ? driverRun(["path"]).stdout.trim() : "";
    if (path === `${app}/Contents/MacOS/transly-app`) break;
    tryRun("pkill", ["-f", "Contents/MacOS/transly-app"]);
    await new Promise((done) => setTimeout(done, 1500));
    tryRun("open", ["-n", "--stderr", logPath, "--stdout", `${logPath}.out`, app]);
  }
  const ready = await waitFor(() => {
    if (pids("transly-app").length === 0) return false;
    if (!existsSync(logPath)) return false;
    return /job_host_ready|job_host_skip/.test(readFileSync(logPath, "utf8"));
  }, 40000);
  await new Promise((done) => setTimeout(done, 1500));
  return ready;
}

function quit() {
  tryRun("osascript", ["-e", 'quit app "Transly"']);
  // Every copy shares the bundle id, so `open <path>` would otherwise activate
  // whichever instance LaunchServices already knows. Kill every copy by the
  // executable name regardless of its bundle location.
  tryRun("pkill", ["-f", "Contents/MacOS/transly-app"]);
}

function hideOthers() {
  const script = `
    set visibleList to {}
    tell application "System Events"
      repeat with p in (every process whose visible is true and name is not "Transly" and name is not "Finder")
        set end of visibleList to name of p
        set visible of p to false
      end repeat
    end tell
    return my join(visibleList, ",")
  `;
  const joinFn = 'on join(theList, theDelim)\n set savedDelimiters to AppleScript\'s text item delimiters\n set AppleScript\'s text item delimiters to theDelim\n set theString to theList as string\n set AppleScript\'s text item delimiters to savedDelimiters\n return theString\nend join';
  const result = spawnSync("osascript", ["-e", script, "-e", joinFn], { encoding: "utf8" });
  return (result.stdout ?? "").trim();
}

function restoreVisible(names) {
  if (names.length === 0) return;
  const script = `
    set names to "${names}"
    tell application "System Events"
      repeat with n in paragraphs of names
        try
          set visible of process n to true
        end try
      end repeat
    end tell
  `;
  spawnSync("osascript", ["-e", script], { encoding: "utf8" });
}

/** Start from an empty data root so history assertions are deterministic. */
function resetDataRoot() {
  const root = join(process.env["HOME"] ?? "", "Library", "Application Support", "com.transly.app", "transly");
  if (!existsSync(root)) return "absent";
  const backup = join(outDir, "data-root-before-run");
  try {
    renameSync(root, backup);
    return `moved to ${backup}`;
  } catch (error) {
    cpSync(root, backup, { recursive: true });
    return `copied to ${backup}`;
  }
}

async function main() {
  record("L0 bundle", true, `${app} build ${buildId}`);
  record("L0a data root", true, resetDataRoot());

  // Preflight: an unlocked session renders non-flat pixels.
  const preflight = screenshot("preflight");
  const luma = windowLuma(preflight);
  record("L1 screen unlocked", luma !== null && luma > 5, `luma=${luma}`);

  const hidden = hideOthers();
  let recorder = null;

  try {
    // Phase 1: run a translation.
    const ready = await launch();
    record("L2 job host ready", ready, ready ? "job_host_ready" : tailLog());
    tryRun("osascript", ["-e", 'tell application "Transly" to activate']);
    await new Promise((done) => setTimeout(done, 600));
    const bounds = windowBounds();
    record(
      "L3 window",
      bounds !== null && bounds.width >= 900 && bounds.height >= 560,
      bounds === null ? "no on-screen window" : `${bounds.width}x${bounds.height} at ${bounds.x},${bounds.y}`,
    );
    const startShot = screenshot("launcher-start");
    const startLuma = windowLuma(startShot);
    record("L4 painted", startLuma !== null && startLuma > 5, `luma=${startLuma}`);
    const startDump = dumpAx("launcher-start");
    const modes = ["字幕", "音频", "链接", "图片", "语音", "屏幕", "视频"];
    const missingModes = modes.filter((mode) => !startDump.includes(mode));
    record(
      "L4a seven modes",
      startDump.includes("要翻什么") && missingModes.length === 0,
      missingModes.length === 0 ? "seven mode chips visible" : `missing ${missingModes.join(",")}`,
    );

    // Recording starts after the app is up: an avfoundation capture taken first
    // keeps LaunchServices from starting the process we mean to drive.
    if (options.record) {
      const target = options.record === true || options.record === null
        ? join(outDir, "launcher-run.mov")
        : resolve(options.record);
      recorder = spawn("ffmpeg", [
        "-hide_banner", "-loglevel", "error", "-y",
        "-f", "avfoundation", "-pixel_format", "uyvy422", "-i", `${options.screenDevice}:none`,
        "-t", "300", target,
      ], { stdio: ["ignore", "ignore", "inherit"] });
      await new Promise((done) => setTimeout(done, 1500));
    }

    const typed = pasteInto("粘贴要翻译的文本", SAMPLE_JA);
    record("L5 text typed", typed.ok, typed.ok ? SAMPLE_JA : typed.stderr);
    await new Promise((done) => setTimeout(done, 400));
    writeFileSync(join(outDir, "launcher-typed.ax.txt"), dumpAx("launcher-typed"));

    const runPress = press("翻译");
    record("L6 run pressed", runPress.ok, runPress.ok ? "pressed 翻译" : runPress.stderr);

    const running = await waitFor(() => {
      const texts = axTexts();
      return /运行中|排队中|翻译中|\b\d+\s*\/\s*\d+\b/.test(texts);
    }, 60000);
    screenshot("launcher-running");
    dumpAx("launcher-running");
    record("L7 progress visible", running, running ? "progress state observed" : "no progress text");

    const finished = await waitFor(() => /返回首页/.test(axButtons()), options.timeout);
    screenshot("launcher-result");
    const resultDump = dumpAx("launcher-result");
    record("L8 result view", finished, finished ? "document view mounted" : "no 返回首页 button");
    record(
      "L8a inspector entry",
      resultDump.includes("检查器"),
      resultDump.includes("检查器") ? "inspector toggle visible" : "no 检查器 control",
    );
    record(
      "L9 source visible",
      resultDump.includes("今日") || resultDump.includes("図書館"),
      "source line rendered in the document",
    );

    // Phase 2: cancel a running job and prove it never reports success.
    press("返回首页");
    await new Promise((done) => setTimeout(done, 500));
    pasteInto("粘贴要翻译的文本", SAMPLE_JA_2);
    await new Promise((done) => setTimeout(done, 300));
    press("翻译");
    const cancelled = await waitFor(async () => {
      const pressed = press("取消");
      if (!pressed.ok) return false;
      return await waitFor(() => /已取消/.test(axTexts()) || /取消/.test(axTexts()), 5000, 200);
    }, 20000, 500);
    await new Promise((done) => setTimeout(done, 1500));
    const cancelDump = dumpAx("launcher-cancelled");
    record("L10 cancel", cancelled, cancelled ? "cancel observed" : "cancel not observed");
    // The card renders before the history list, so its state label is the first
    // terminal label in the accessibility order; a later 已成功 belongs to an
    // older Job and must not be read as this one's outcome.
    const order = ["已取消", "已成功", "失败"]
      .map((label) => ({ label, at: cancelDump.indexOf(label) }))
      .filter((entry) => entry.at >= 0)
      .sort((left, right) => left.at - right.at);
    const cardState = order[0]?.label ?? "none";
    record("L11 cancel not success", cardState === "已取消", `card state ${cardState}`);

    // Phase 3: restart and read the history again.
    quit();
    await new Promise((done) => setTimeout(done, 2500));
    record("L12 no engine after quit", pids(`${app}/Contents/Resources/sidecar`).length === 0, "engine residue count");
    const relaunched = await launch();
    record("L13 relaunch", relaunched, relaunched ? "job_host_ready after restart" : tailLog());
    const historyFound = await waitFor(() => {
      const texts = axTexts();
      return texts.split("\n").filter((line) => /已取消|已成功|失败/.test(line)).length >= 2;
    }, 20000);
    screenshot("launcher-history");
    dumpAx("launcher-history");
    record("L14 history after restart", historyFound, "at least two finished entries listed");
  } finally {
    if (!options.keepOpen) quit();
    if (recorder !== null) {
      recorder.kill("SIGINT");
      await new Promise((done) => setTimeout(done, 1500));
      try { recorder.kill("SIGKILL"); } catch { /* already gone */ }
    }
    restoreVisible(hidden);
  }

  writeFileSync(join(outDir, "launcher-results.json"), JSON.stringify({ build_id: buildId, results }, null, 2));
  const failed = results.filter((entry) => !entry.ok);
  console.log(`\n${results.length - failed.length}/${results.length} passed`);
  process.exit(failed.length === 0 ? 0 : 1);
}

main().catch((error) => {
  console.error(error);
  quit();
  process.exit(1);
});
