#!/usr/bin/env node
/**
 * Headless verification: drive the real app Job service through
 * `transly-driver`, with no window and no focus change.
 *
 *   node .cursor/skills/verify-transly/scripts/cli.mjs text-roundtrip
 *   node .cursor/skills/verify-transly/scripts/cli.mjs text-roundtrip --translate "第{n}句"
 *   node .cursor/skills/verify-transly/scripts/cli.mjs --no-provider video -- --fixture-url http://127.0.0.1:8765
 *
 * What it wires up:
 *   - `scripts/mock-llm.mjs` on a free loopback port, the sanctioned external
 *     model boundary (`crates/runtime/src/llm/cloud.rs` accepts a loopback
 *     `messages_url`), answering one translation per requested segment id.
 *   - a canonical `ProviderProfile` for it, written under the run directory.
 *   - `cargo run -p transly-driver -- scenario <id> ...` against the real
 *     `JobHost`, store, and Python engine.
 *
 * Nothing here starts Tauri, Vite, or the accessibility driver, so the
 * operator's window and focus are never touched. `verify.mjs launch` is the
 * opt-in path for questions only the pixels can answer.
 *
 * Options:
 *   --translate <template>  mock reply; `{n}` is the 1-based segment index
 *                           (default `【验证】第{n}句译文`, no kana, has Han)
 *   --no-provider           skip the mock and the profile (scenarios that take
 *                           their own fixtures, such as video or pdf)
 *   --run <id>              run directory name (default: UTC timestamp)
 *   --pr <n> / --issue <n>  after the run, publish evidence to GitHub (PASS and
 *                           FAIL). Required when claiming verified for a PR/issue.
 *   --repo <owner/name>     override repo for publishing (default: gh detection)
 *   --dry-run               with --pr/--issue, print the comment body only
 *   --                      everything after it goes to the driver unchanged
 *
 * Exit code is the driver's (or 1 if publishing fails). Evidence lands in
 * `verification/verify-transly/cli/<run>/`. Local paths alone are not review proof.
 */

import { spawn, spawnSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const SKILL = dirname(dirname(fileURLToPath(import.meta.url)));
const REPO = resolve(SKILL, "..", "..", "..");
const MOCK = resolve(SKILL, "scripts", "mock-llm.mjs");
const FIXTURES = resolve(REPO, "contracts", "fixtures.json");

function usage() {
  const source = readFileSync(fileURLToPath(import.meta.url), "utf8");
  console.log(source.split("*/")[0].replace(/^\/\*\*?/, "").replace(/^ \* ?/gm, ""));
  process.exit(2);
}

function freePort() {
  return new Promise((resolvePort, reject) => {
    const server = createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolvePort(port));
    });
  });
}

function profileFixture() {
  const { fixtures } = JSON.parse(readFileSync(FIXTURES, "utf8"));
  const fixture = fixtures.find((entry) => entry.name === "provider_profile" && entry.valid);
  if (fixture === undefined) {
    throw new Error(`no valid provider_profile fixture in ${FIXTURES}`);
  }
  return fixture.value;
}

function enginePython() {
  for (const candidate of [
    resolve(REPO, "engine", ".venv", "bin", "python"),
    resolve(REPO, "engine", ".venv", "Scripts", "python.exe"),
  ]) {
    try {
      readFileSync(candidate);
      return candidate;
    } catch {
      /* try the next interpreter */
    }
  }
  return process.platform === "win32" ? "python" : "python3";
}

async function main() {
  const argv = process.argv.slice(2);
  let translate = "【验证】第{n}句译文";
  let protocol = "anthropic-messages";
  let provider = true;
  let runId = new Date().toISOString().replace(/[:.]/g, "-");
  let pr = null;
  let issue = null;
  let repo = null;
  let dryRun = false;
  const passthrough = [];
  let scenario = null;

  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--translate") translate = argv[++index];
    else if (arg === "--protocol") protocol = argv[++index];
    else if (arg === "--no-provider") provider = false;
    else if (arg === "--run") runId = argv[++index];
    else if (arg === "--pr") pr = argv[++index];
    else if (arg === "--issue") issue = argv[++index];
    else if (arg === "--repo") repo = argv[++index];
    else if (arg === "--dry-run") dryRun = true;
    else if (arg === "--") {
      passthrough.push(...argv.slice(index + 1));
      break;
    } else if (arg === "-h" || arg === "--help") usage();
    else if (scenario === null) scenario = arg;
    else passthrough.push(arg);
  }
  if (scenario === null) usage();
  if (pr != null && issue != null) {
    throw new Error("pass exactly one of --pr or --issue, not both");
  }

  const evidence = resolve(REPO, "verification", "verify-transly", "cli", runId);
  mkdirSync(evidence, { recursive: true });

  let mock = null;
  const driverArgs = ["run", "-q", "-p", "transly-driver", "--", "scenario", scenario];
  if (provider) {
    if (scenario === "job-recovery") {
      process.env.TRANSLY_TEST_HOLD_REPLY = resolve(evidence, `hold-${randomUUID()}`);
    }
    const port = await freePort();
    const log = resolve(evidence, "mock-requests.jsonl");
    // Never inherit this process's stdio: an orphaned mock would hold the
    // caller's pipe open and hang the shell that ran the command.
    mock = spawn(process.execPath, [MOCK, "--port", String(port), "--log", log, "--translate", translate], {
      stdio: ["ignore", "pipe", "ignore"],
    });
    await new Promise((ready, fail) => {
      mock.stdout.once("data", (chunk) => {
        const match = /http:\/\/127\.0\.0\.1:(\d+)/.exec(String(chunk));
        if (match === null) fail(new Error("mock-llm did not report its port"));
        else ready();
      });
      mock.once("exit", (code) => fail(new Error(`mock-llm exited early (${code})`)));
    });
    const profile = profileFixture();
    const gemini = protocol === "gemini-native";
    Object.assign(profile, {
      id: "019ba100-0000-7000-8000-000000000099",
      name: "VerifyMock",
      protocol,
      base_url: `http://127.0.0.1:${port}${gemini ? "/v1beta" : "/v1"}`,
      // The mock is a loopback boundary; the throwaway token still resolves so
      // a keyed adapter can build its header or query.
      api_key_ref: null,
      auth_style: gemini ? "query-key" : "bearer",
    });
    const profilePath = resolve(evidence, "provider-profile.json");
    writeFileSync(profilePath, `${JSON.stringify(profile, null, 2)}\n`);
    driverArgs.push("--provider-profile", profilePath, "--python", enginePython());
    process.env.TRANSLY_SMOKE_PROVIDER_TOKEN ??= "verify-transly-cli";
  }
  driverArgs.push(...passthrough);

  console.log(`+ cargo ${driverArgs.join(" ")}`);
  console.log(`  evidence: ${evidence}`);
  let status = 1;
  try {
    const run = spawnSync("cargo", driverArgs, { cwd: REPO, stdio: "inherit", env: process.env });
    status = run.status ?? 1;
  } finally {
    if (mock !== null) {
      mock.kill("SIGTERM");
    }
  }

  const summary = {
    skill: "verify-transly",
    path: "cli",
    scenario,
    command: `cargo ${driverArgs.join(" ")}`,
    verdict: status === 0 ? "PASS" : "FAIL",
    exitCode: status,
    at: new Date().toISOString(),
    head: (() => {
      try {
        return spawnSync("git", ["rev-parse", "HEAD"], { cwd: REPO, encoding: "utf8" }).stdout.trim();
      } catch {
        return "unknown";
      }
    })(),
    lines: [
      `scenario=${scenario}`,
      `exit=${status}`,
      `evidence=${evidence}`,
    ],
  };
  writeFileSync(resolve(evidence, "summary.json"), `${JSON.stringify(summary, null, 2)}\n`);

  if (pr != null || issue != null) {
    const post = resolve(SKILL, "scripts", "post-evidence.mjs");
    const args = [post, "--run", evidence];
    if (pr != null) args.push("--pr", String(pr));
    if (issue != null) args.push("--issue", String(issue));
    if (repo) args.push("--repo", repo);
    if (dryRun) args.push("--dry-run");
    console.log(`+ node ${args.join(" ")}`);
    const published = spawnSync(process.execPath, args, { cwd: REPO, stdio: "inherit", env: process.env });
    if (published.status !== 0) {
      console.error("cli: post-evidence failed; cannot claim verified without the GitHub comment");
      process.exit(1);
    }
  }

  process.exit(status);
}

main().catch((error) => {
  console.error(`cli: ${error.message ?? error}`);
  process.exit(1);
});
