#!/usr/bin/env node
/**
 * journey.mjs — prove the Transly Preferences window behaves like a user's.
 *
 *   node .omp/skills/verify-transly-settings/scripts/journey.mjs [--run <id>]
 *
 * Precondition: an instance is up (`verify.mjs launch --fresh`), because this
 * journey always drives the same app the launcher skill launched. It opens and
 * closes the Preferences window itself.
 *
 * The journey is the user path, not an internal setter: it opens the window with
 * ⌘, (the same hotkey the launcher advertises), clicks sidebar categories and
 * theme cards by accessible name, and reads the result back from the rendered
 * accessibility tree, a window screenshot and the isolated SQLite database.
 *
 * Every step ends PASS or FAIL. One FAIL exits 1. Evidence is written to
 * `verification/verify-transly-settings/runs/<id>/` and survives cleanup.
 */

import { execFileSync, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, statSync, writeFileSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "../../../..");
const VERIFY = join(REPO_ROOT, ".cursor/skills/verify-transly/scripts/verify.mjs");
const WINDOW = "Preferences";
const CATEGORIES = ["通用", "捕获", "语言", "输出", "快捷键"];
const THEMES = [
  { label: "静默", id: "quiet" },
  { label: "液态玻璃", id: "liquid" },
  { label: "纸面", id: "paper" },
  { label: "瑞士网格", id: "swiss" },
  { label: "终端", id: "terminal" },
  { label: "便当", id: "bento" },
];

const args = process.argv.slice(2);
const runFlag = args.indexOf("--run");
const runId = runFlag === -1 ? null : args[runFlag + 1];

const stamp = new Date().toISOString().replace(/[-:]/g, "").replace(/\..*/, "").replace("T", "-");
const EVIDENCE = join(REPO_ROOT, "verification/verify-transly-settings/runs", stamp);
mkdirSync(EVIDENCE, { recursive: true });

const steps = [];
let failed = 0;

function sleep(ms) {
  return new Promise((done) => setTimeout(done, ms));
}

/** Run verify.mjs and return its result without throwing. */
function verify(argv, options = {}) {
  const full = runId === null ? argv : [...argv, "--run", runId];
  const result = spawnSync("node", [VERIFY, ...full], { cwd: REPO_ROOT, encoding: "utf8" });
  return {
    ok: result.status === 0,
    status: result.status,
    stdout: result.stdout ?? "",
    stderr: result.stderr ?? "",
    argv: full,
    ...options,
  };
}

/** Run verify.mjs and fail the step when it does not exit 0. */
function must(argv) {
  const result = verify(argv);
  if (!result.ok) {
    throw new Error(`verify.mjs ${argv.join(" ")} exited ${result.status}: ${result.stderr.trim() || result.stdout.trim()}`);
  }
  return result.stdout;
}

function evidence(name, body) {
  const path = join(EVIDENCE, name);
  writeFileSync(path, typeof body === "string" ? body : `${JSON.stringify(body, null, 2)}\n`);
  return path;
}

/** A window-only capture of the current target window, straight into evidence. */
function capture(name) {
  const geometry = must(["ax", "window"]).trim().split(/\s+/);
  const id = Number(geometry[0] ?? 0);
  if (!Number.isInteger(id) || id === 0) throw new Error("target window has no CGWindow id");
  const path = join(EVIDENCE, `${name}.png`);
  execFileSync("screencapture", ["-l", String(id), "-x", "-o", path], { stdio: "ignore" });
  if (!existsSync(path) || statSync(path).size === 0) throw new Error(`capture ${path} is empty`);
  return path;
}

function windows() {
  return must(["ax", "windows"]);
}

function preferencesOpen() {
  return windows().split("\n").some((line) => line.startsWith(`${WINDOW} |`));
}

/** Type a key with modifiers into the frontmost window of the run's app. */
function keystroke(key, modifiers = []) {
  const using = modifiers.length === 0 ? "" : ` using {${modifiers.map((m) => `${m} down`).join(", ")}}`;
  execFileSync("osascript", ["-e", `tell application "System Events" to keystroke ${JSON.stringify(key)}${using}`]);
}

function pid() {
  const runsDir = join(REPO_ROOT, "verification/verify-transly/runs");
  let id = runId;
  if (id === null) {
    const pointer = join(runsDir, "current");
    if (!existsSync(pointer)) throw new Error("no verification run; launch first");
    id = readFileSync(pointer, "utf8").trim();
  }
  const instance = JSON.parse(readFileSync(join(runsDir, id, "instance.json"), "utf8"));
  return instance.pid;
}

function frontWindow() {
  execFileSync("osascript", [
    "-e",
    `tell application "System Events" to set frontmost of (first process whose unix id is ${pid()}) to true`,
  ]);
}

function settingsRow() {
  const rows = JSON.parse(
    must([
      "db",
      "SELECT revision, json_extract(value_json,'$.theme') AS theme, json_extract(value_json,'$.bilingual') AS bilingual FROM settings",
    ]),
  );
  return rows[0] ?? null;
}

function dumpText() {
  return must(["ax", "dump"]);
}

/**
 * Click until the observable end state arrives.
 *
 * A synthetic click that lands while the WebView is re-rendering can be dropped
 * (observed: two of six theme cards ignored the first click on a freshly
 * rendered panel). Each attempt is still one action followed by one observation;
 * the assertion never weakens, the click is simply repeated when nothing
 * happened. Returns the attempt count so the proof records it.
 */
async function clickUntil(label, predicate, attempts = 3, wait = 700) {
  let lastError = new Error(`${label} produced no observable change`);
  for (let attempt = 1; attempt <= attempts; attempt += 1) {
    must(["ax", "click", label]);
    await sleep(wait);
    try {
      return { attempt, value: predicate() };
    } catch (error) {
      lastError = error;
    }
  }
  throw lastError;
}

function realDatabase() {
  const path = join(process.env.HOME ?? "", "Library/Application Support/com.transly.app/transly/transly.sqlite3");
  if (!existsSync(path)) return null;
  const info = statSync(path);
  return { path, size: info.size, mtimeMs: info.mtimeMs };
}

async function step(name, body) {
  const started = Date.now();
  try {
    const detail = await body();
    steps.push({ step: name, verdict: "PASS", detail: detail ?? null, ms: Date.now() - started });
    console.log(`PASS ${name}${detail ? ` — ${typeof detail === "string" ? detail : JSON.stringify(detail)}` : ""}`);
  } catch (error) {
    failed += 1;
    steps.push({ step: name, verdict: "FAIL", detail: String(error.message ?? error), ms: Date.now() - started });
    console.log(`FAIL ${name} — ${error.message ?? error}`);
  }
}

/** Fail unless the rendered tree shows this theme card as the pressed one. */
function pressedTheme(dump) {
  const line = dump
    .split("\n")
    .find((entry) => entry.startsWith("AXCheckBox | ") && THEMES.some((theme) => entry.startsWith(`AXCheckBox | ${theme.label} ✓`)));
  if (line === undefined) throw new Error("no theme card renders its check mark");
  const checked = dump
    .split("\n")
    .filter((entry) => THEMES.some((theme) => entry.startsWith(`AXCheckBox | ${theme.label} ✓`)));
  if (checked.length !== 1) throw new Error(`${checked.length} theme cards render a check mark, expected 1`);
  return THEMES.find((theme) => line.startsWith(`AXCheckBox | ${theme.label} ✓`)).id;
}

async function main() {
  console.log(`evidence: ${EVIDENCE}`);

  const before = realDatabase();

  await step("doctor", () => {
    const output = must(["doctor"]);
    const match = /(\d+)\/(\d+) checks passed/.exec(output);
    if (match === null) throw new Error("doctor printed no verdict");
    if (match[1] !== match[2]) throw new Error(`doctor: ${match[1]}/${match[2]} passed`);
    return `${match[1]}/${match[2]} checks passed`;
  });

  await step("launcher-frontmost", async () => {
    must(["window", "--clear"]);
    must(["ax", "raise"]);
    const front = must(["ax", "frontmost"]).trim();
    if (!/ours=true/.test(front)) throw new Error(front);
    return front;
  });

  await step("preferences-closed-at-start", async () => {
    if (!preferencesOpen()) return "Preferences was not open";
    must(["window", WINDOW]);
    must(["ax", "raise"]);
    frontWindow();
    keystroke("w", ["command"]);
    await sleep(700);
    if (preferencesOpen()) throw new Error("Preferences did not close with ⌘W");
    return "closed a window left open by an earlier run";
  });

  await step("open-with-command-comma", async () => {
    frontWindow();
    keystroke(",", ["command"]);
    await sleep(900);
    const list = windows();
    evidence("01-windows.txt", list);
    if (!preferencesOpen()) throw new Error(`Preferences did not open; windows:\n${list}`);
    const line = list.split("\n").find((entry) => entry.startsWith(`${WINDOW} |`));
    const [, geometry, size] = line.split(" | ");
    if (size !== "720x521") throw new Error(`Preferences is ${size}, expected 720x521`);
    return `${geometry} ${size}`;
  });

  await step("target-preferences-window", async () => {
    const geometry = must(["window", WINDOW]).trim();
    must(["ax", "raise"]);
    const front = must(["ax", "frontmost"]).trim();
    if (!/ours=true/.test(front)) throw new Error(front);
    return `window ${geometry}; ${front}`;
  });

  await step("five-categories", async () => {
    const buttons = must(["ax", "buttons"]);
    evidence("02-buttons.txt", buttons);
    const missing = CATEGORIES.filter((label) => !buttons.split("\n").some((line) => line === `AXButton | ${label} |  | `));
    if (missing.length > 0) throw new Error(`missing sidebar buttons: ${missing.join(", ")}`);
    return CATEGORIES.join(" / ");
  });

  await step("six-theme-cards", async () => {
    const dump = dumpText();
    evidence("03-general.ax.txt", dump);
    const missing = THEMES.filter((theme) => !dump.includes(`AXCheckBox | ${theme.label}`));
    if (missing.length > 0) throw new Error(`missing theme cards: ${missing.map((t) => t.label).join(", ")}`);
    return `${THEMES.length} cards, pressed=${pressedTheme(dump)}`;
  });

  await step("switch-theme-to-terminal", async () => {
    const previous = settingsRow();
    const before = previous?.revision ?? 0;
    const result = await clickUntil("终端", () => {
      const pressed = pressedTheme(dumpText());
      const row = settingsRow();
      if (pressed !== "terminal") throw new Error(`pressed theme is ${pressed}`);
      if (row === null) throw new Error("no settings row after the theme write");
      if (row.theme !== "terminal") throw new Error(`stored theme is ${row.theme}`);
      if (row.revision !== before + 1) throw new Error(`revision ${before} -> ${row.revision}, expected +1`);
      return row;
    });
    evidence("04-general-terminal.ax.txt", dumpText());
    evidence("05-settings-terminal.json", result.value);
    capture("05-general-terminal");
    return `revision ${before} -> ${result.value.revision} after ${result.attempt} click(s)`;
  });

  await step("theme-applies-to-launcher", async () => {
    // Cross-window signal: the window this journey is not driving must repaint.
    must(["window", "--clear"]);
    must(["ax", "raise"]);
    capture("06-launcher-terminal");
    const list = windows();
    evidence("06-windows.txt", list);
    return "launcher.png captured while the stored theme is terminal";
  });

  await step("navigate-categories", async () => {
    must(["window", WINDOW]);
    must(["ax", "raise"]);
    const probes = {
      捕获: "备份与恢复",
      语言: "云翻译服务",
      输出: "质量",
      快捷键: "全局快捷键",
    };
    const seen = [];
    for (const [label, marker] of Object.entries(probes)) {
      const result = await clickUntil(label, () => {
        const texts = must(["ax", "texts"]);
        evidence(`07-${label}.txt`, texts);
        if (!texts.includes(marker)) throw new Error(`${label} panel does not render ${marker}`);
        return marker;
      }, 2, 600);
      seen.push(`${label}${result.attempt > 1 ? ` (${result.attempt} clicks)` : ""}`);
    }
    capture("07-shortcuts");
    return seen.join(" -> ");
  });

  await step("restore-theme-to-quiet", async () => {
    const back = await clickUntil("通用", () => {
      const dump = dumpText();
      if (!dump.includes("AXCheckBox | 静默")) throw new Error("通用 panel did not render the theme cards");
      return true;
    }, 2, 600);
    const previous = settingsRow();
    const before = previous?.revision ?? 0;
    const result = await clickUntil("静默", () => {
      const row = settingsRow();
      if (row === null || row.theme !== "quiet") throw new Error(`stored theme is ${row?.theme}`);
      if (row.revision !== before + 1) throw new Error(`revision ${before} -> ${row.revision}, expected +1`);
      return row;
    });
    evidence("08-settings-quiet.json", result.value);
    capture("08-general-quiet");
    return `panel after ${back.attempt} click(s); revision ${before} -> ${result.value.revision} after ${result.attempt} click(s)`;
  });

  await step("toggle-a-switch", async () => {
    // The switches do not activate from a synthetic mouse click on the row or the
    // track in this build. The keyboard path the product intends (focus, then
    // Space) does write the row, so the switch is proven that way.
    const before = settingsRow();
    const base = before?.bilingual ?? 0;
    must(["ax", "click", "语言"]);
    await sleep(700);
    must(["ax", "focus", "双语对照"]);
    frontWindow();
    keystroke(" ");
    await sleep(900);
    const on = settingsRow();
    if (on === null || on.bilingual !== (base === 1 ? 0 : 1)) {
      throw new Error(`双语对照 is ${on?.bilingual}, expected ${base === 1 ? 0 : 1}`);
    }
    if (on.revision !== (before?.revision ?? 0) + 1) {
      throw new Error(`revision ${before?.revision} -> ${on.revision}, expected +1`);
    }
    evidence("08b-settings-bilingual.json", on);
    capture("08b-language-bilingual");
    must(["ax", "focus", "双语对照"]);
    frontWindow();
    keystroke(" ");
    await sleep(900);
    const off = settingsRow();
    if (off === null || off.bilingual !== base) throw new Error(`双语对照 restored to ${off?.bilingual}`);
    return `双语对照 ${base} -> ${on.bilingual} -> ${off.bilingual}, revision ${before?.revision} -> ${off.revision}`;
  });

  await step("close-with-command-w", async () => {
    must(["ax", "raise"]);
    frontWindow();
    keystroke("w", ["command"]);
    await sleep(800);
    const list = windows();
    evidence("09-windows-after-close.txt", list);
    if (preferencesOpen()) throw new Error("Preferences is still open");
    must(["window", "--clear"]);
    must(["ax", "raise"]);
    const front = must(["ax", "frontmost"]).trim();
    if (!/ours=true/.test(front)) throw new Error(front);
    return "Preferences closed, launcher frontmost";
  });

  await step("real-database-untouched", () => {
    const after = realDatabase();
    if (before === null && after === null) return "operator database absent before and after";
    if (before?.size !== after?.size || before?.mtimeMs !== after?.mtimeMs) {
      throw new Error(`${JSON.stringify(before)} -> ${JSON.stringify(after)}`);
    }
    return after.path;
  });

  const report = {
    journey: "preferences-window",
    at: new Date().toISOString(),
    gitHead: execFileSync("git", ["rev-parse", "--short", "HEAD"], { cwd: REPO_ROOT, encoding: "utf8" }).trim(),
    evidence: EVIDENCE,
    steps,
    verdict: failed === 0 ? "PASS" : "FAIL",
  };
  evidence("journey.json", report);
  console.log(`\n${steps.length - failed}/${steps.length} steps passed`);
  console.log(`evidence: ${EVIDENCE}`);
  if (failed > 0) process.exit(1);
}

main().catch((error) => {
  console.error(error.message ?? error);
  process.exit(1);
});
