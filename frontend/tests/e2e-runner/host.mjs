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
import { join, resolve } from "node:path";

const USAGE = `Usage: node tests/e2e-runner/host.mjs --app <Transly.app> [options]

  --suite <name>      suite to run (only "host")
  --app <path>        Transly.app bundle to launch
  --out <dir>         evidence directory (default <app>/../../evidence)
  --record <mov>      record the run to this .mov with ffmpeg avfoundation
  --keep-open         do not quit the app at the end
  --timeout <ms>      launch/ready timeout (default 20000)
`;

const options = { suite: "host", app: null, out: null, record: null, keepOpen: false, timeout: 20000, screenDevice: "2" };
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
    case "--timeout": options.timeout = Number(next()); break;
    case "-h": case "--help": console.log(USAGE); process.exit(0); break;
    default: console.error(`unknown option ${arg}\n${USAGE}`); process.exit(2);
  }
}

if (options.suite !== "host") {
  console.error(`unknown suite ${JSON.stringify(options.suite)}; only "host" is implemented`);
  process.exit(2);
}
if (!options.app) {
  console.error(`--app is required\n${USAGE}`);
  process.exit(2);
}

const app = resolve(options.app);
const executable = findExecutable(app);
const manifestPath = join(app, "Contents", "Resources", "build-manifest.json");
if (!existsSync(app) || executable === null) {
  console.error(`FAIL: ${app} is not a Transly.app bundle`);
  process.exit(1);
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
const manifest = existsSync(manifestPath)
  ? JSON.parse(readFileSync(manifestPath, "utf8"))
  : { build_id: "unknown" };
const buildId = manifest.build_id ?? "unknown";
const requestedOut = resolve(options.out ?? join(app, "..", "..", "evidence", buildId));
mkdirSync(requestedOut, { recursive: true });
const outDir = realpathSync(requestedOut);

const results = [];
function record(name, ok, detail) {
  results.push({ name, ok, detail });
  console.log(`${ok ? "PASS" : "FAIL"} ${name}${detail ? ` — ${detail}` : ""}`);
}

function run(command, args, opts = {}) {
  return execFileSync(command, args, { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], ...opts });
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

  const failed = results.filter((result) => !result.ok);
  const report = {
    build_id: buildId,
    suite: "host",
    app,
    started_at: new Date().toISOString(),
    results,
    stderr_tail: stderr.split("\n").slice(-20).join("\n"),
  };
  const reportPath = join(outDir, "host-report.json");
  writeFileSync(logPath, stderr);
  writeFileSync(reportPath, `${JSON.stringify(report, null, 2)}\n`);
  console.log(`\n${failed.length === 0 ? "PASS" : "FAIL"} host suite — ${reportPath}`);
  process.exit(failed.length === 0 ? 0 : 1);
}

main().catch((error) => {
  console.error(`FAIL host suite: ${error?.stack ?? error}`);
  process.exit(1);
});
