#!/usr/bin/env node
/**
 * Publish a verify-transly run's evidence to a GitHub PR or issue comment.
 *
 * Local runs alone are not proof for review. When verifying work for a PR or
 * issue, this script is mandatory before claiming verified.
 *
 *   node .cursor/skills/verify-transly/scripts/post-evidence.mjs --run <id|path> --pr <n>
 *   node .cursor/skills/verify-transly/scripts/post-evidence.mjs --run <id|path> --issue <n>
 *   node .cursor/skills/verify-transly/scripts/post-evidence.mjs --run <id|path> --pr <n> --dry-run
 *   node .cursor/skills/verify-transly/scripts/post-evidence.mjs --run <id|path> --pr <n> --repo BanTanger/Transly
 *
 * Publish channel (documented choice):
 *   Push a short-lived orphan-style branch `evidence/<run-id>` that contains
 *   only the run artifacts, then link them with
 *   `https://raw.githubusercontent.com/<owner>/<repo>/evidence/<run-id>/<file>`.
 *   That is the most reliable way `gh` can make PNGs/videos render or open from
 *   a PR/issue comment (gists struggle with binary media and nested paths).
 *   The branch is evidence-only and may be deleted after review.
 *
 * Exit codes:
 *   0  posted (or dry-run printed a well-formed body)
 *   1  publish or argument failure (never silent skip)
 *   2  usage
 */

import { execFileSync, spawnSync } from "node:child_process";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const SKILL_DIR = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const REPO_ROOT = resolve(SKILL_DIR, "..", "..", "..");
const DEFAULT_REPO = "BanTanger/Transly";
const EVIDENCE_HEADER = "## verify-transly evidence";
const MEDIA_EXT = new Set([".png", ".jpg", ".jpeg", ".gif", ".webp", ".mp4", ".webm", ".mov"]);
const TEXT_CANDIDATES = [
  "journey.json",
  "doctor.json",
  "summary.json",
  "instance.json",
  "stop.json",
  "provider.json",
  "provider-profile.json",
  "05-db.json",
  "06-mock-requests.jsonl",
  "mock-requests.jsonl",
];

function usage(exit = 2) {
  const source = readFileSync(fileURLToPath(import.meta.url), "utf8");
  console.log(source.split("*/")[0].replace(/^\/\*\*?/, "").replace(/^ \* ?/gm, "").trimEnd());
  process.exit(exit);
}

function parseArgs(argv) {
  const options = {
    run: null,
    pr: null,
    issue: null,
    repo: null,
    dryRun: false,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--run") options.run = argv[++i];
    else if (arg === "--pr") options.pr = argv[++i];
    else if (arg === "--issue") options.issue = argv[++i];
    else if (arg === "--repo") options.repo = argv[++i];
    else if (arg === "--dry-run") options.dryRun = true;
    else if (arg === "-h" || arg === "--help") usage(0);
    else {
      console.error(`unknown argument: ${arg}`);
      usage(2);
    }
  }
  if (!options.run) {
    console.error("missing --run <id|path>");
    usage(2);
  }
  const targets = [options.pr, options.issue].filter((v) => v != null);
  if (targets.length !== 1) {
    console.error("exactly one of --pr <n> or --issue <n> is required");
    usage(2);
  }
  return options;
}

function resolveRepo(explicit) {
  if (explicit) return explicit;
  const fromEnv = process.env.TRANSLY_VERIFY_REPO;
  if (fromEnv) return fromEnv;
  try {
    const url = execFileSync("gh", ["repo", "view", "--json", "nameWithOwner", "-q", ".nameWithOwner"], {
      cwd: REPO_ROOT,
      encoding: "utf8",
    }).trim();
    if (url) return url;
  } catch {
    /* fall through */
  }
  return DEFAULT_REPO;
}

function resolveRunDir(runArg) {
  const asPath = resolve(runArg);
  if (existsSync(asPath) && statSync(asPath).isDirectory()) return asPath;

  const candidates = [
    join(REPO_ROOT, "verification", "verify-transly", "runs", runArg),
    join(REPO_ROOT, "verification", "verify-transly", "cli", runArg),
    join(REPO_ROOT, "verification", "verify-transly-settings", "runs", runArg),
  ];
  for (const candidate of candidates) {
    if (existsSync(candidate) && statSync(candidate).isDirectory()) return candidate;
  }
  throw new Error(
    `run not found: ${runArg} (tried path and verification/verify-transly/{runs,cli}/<id>)`,
  );
}

function safeReadJson(path) {
  if (!existsSync(path)) return null;
  try {
    return JSON.parse(readFileSync(path, "utf8"));
  } catch (error) {
    return { _parseError: String(error.message ?? error), _rawPath: path };
  }
}

function listFilesRecursive(dir, prefix = "") {
  const out = [];
  if (!existsSync(dir)) return out;
  for (const name of readdirSync(dir)) {
    if (name === ".git" || name === "db") continue;
    const full = join(dir, name);
    const rel = prefix ? `${prefix}/${name}` : name;
    const st = statSync(full);
    if (st.isDirectory()) out.push(...listFilesRecursive(full, rel));
    else out.push({ rel, full, size: st.size });
  }
  return out;
}

function gitHead() {
  try {
    return execFileSync("git", ["rev-parse", "HEAD"], { cwd: REPO_ROOT, encoding: "utf8" }).trim();
  } catch {
    return "unknown";
  }
}

function deriveVerdict(runDir, journey, doctor, summary) {
  if (summary?.verdict) return String(summary.verdict).toUpperCase();
  if (journey?.steps && Array.isArray(journey.steps)) {
    if (journey.steps.length === 0) return "INCONCLUSIVE";
    return journey.steps.every((s) => s.ok) ? "PASS" : "FAIL";
  }
  if (doctor?.ok === true || doctor?.verdict === "pass") return "PASS";
  if (doctor?.ok === false || doctor?.verdict === "fail") return "FAIL";
  if (existsSync(join(runDir, "summary.json")) === false && journey == null && doctor == null) {
    return "INCONCLUSIVE";
  }
  return "INCONCLUSIVE";
}

function branchNameFor(runId) {
  const safe = String(runId).replace(/[^A-Za-z0-9._-]+/g, "-").replace(/^-+|-+$/g, "");
  return `evidence/${safe || "run"}`;
}

function rawUrl(repo, branch, rel) {
  const encoded = rel.split("/").map(encodeURIComponent).join("/");
  return `https://raw.githubusercontent.com/${repo}/${branch}/${encoded}`;
}

function treeUrl(repo, branch) {
  return `https://github.com/${repo}/tree/${branch}`;
}

function selectUploadFiles(runDir) {
  const all = listFilesRecursive(runDir);
  const selected = [];
  const seen = new Set();

  const take = (rel) => {
    const hit = all.find((f) => f.rel === rel || basename(f.rel) === rel);
    if (!hit || seen.has(hit.rel)) return;
    // Skip huge sqlite dumps from comments payload; still mention path locally.
    if (hit.rel.endsWith(".sqlite3")) return;
    if (hit.size > 45 * 1024 * 1024) return; // keep branch push reasonable
    seen.add(hit.rel);
    selected.push(hit);
  };

  for (const name of TEXT_CANDIDATES) take(name);
  for (const file of all) {
    const ext = extname(file.rel).toLowerCase();
    if (MEDIA_EXT.has(ext) || file.rel.endsWith(".ax.txt") || file.rel.endsWith(".jsonl")) {
      take(file.rel);
    }
  }
  // Always include a tiny manifest so the branch is non-empty and discoverable.
  return { all, selected };
}

function writeManifest(staging, meta) {
  writeFileSync(join(staging, "MANIFEST.json"), `${JSON.stringify(meta, null, 2)}\n`);
}

function pushEvidenceBranch({ repo, branch, runDir, selected, meta, dryRun }) {
  const staging = mkdtempSync(join(tmpdir(), "transly-evidence-"));
  try {
    for (const file of selected) {
      const dest = join(staging, file.rel);
      mkdirSync(dirname(dest), { recursive: true });
      copyFileSync(file.full, dest);
    }
    writeManifest(staging, meta);

    if (dryRun) {
      return {
        branch,
        tree: treeUrl(repo, branch),
        pushed: false,
        stagingNote: staging,
        files: selected.map((f) => f.rel).concat(["MANIFEST.json"]),
      };
    }

    const git = (args, opts = {}) => {
      const result = spawnSync("git", args, {
        cwd: staging,
        encoding: "utf8",
        ...opts,
      });
      if (result.status !== 0) {
        throw new Error(
          `git ${args.join(" ")} failed (${result.status}): ${(result.stderr || result.stdout || "").trim()}`,
        );
      }
      return result.stdout.trim();
    };

    git(["init"]);
    git(["checkout", "-b", branch]);
    // Identity for the orphan evidence commit only.
    git(["config", "user.email", "verify-transly@users.noreply.github.com"]);
    git(["config", "user.name", "verify-transly"]);
    git(["add", "-A"]);
    git(["commit", "-m", `verify-transly evidence ${meta.runId}`]);

    // Prefer gh to push so auth matches the logged-in BanTanger session.
    const push = spawnSync(
      "gh",
      ["repo", "sync", "--help"],
      { encoding: "utf8" },
    );
    void push; // probe only; real push below via git+gh credential helper

    const remote = `https://github.com/${repo}.git`;
    git(["remote", "add", "origin", remote]);
    const pushed = spawnSync(
      "git",
      ["push", "-u", "origin", `HEAD:refs/heads/${branch}`, "--force"],
      { cwd: staging, encoding: "utf8", env: process.env },
    );
    if (pushed.status !== 0) {
      // Fallback: gh api create-blob/tree is heavy; try gh with a bundle via
      // `gh auth setup-git` style remote. Surface the error for the agent.
      throw new Error(
        `failed to push evidence branch ${branch}: ${(pushed.stderr || pushed.stdout || "").trim()}`,
      );
    }

    return {
      branch,
      tree: treeUrl(repo, branch),
      pushed: true,
      files: selected.map((f) => f.rel).concat(["MANIFEST.json"]),
    };
  } finally {
    if (!dryRun) {
      try {
        rmSync(staging, { recursive: true, force: true });
      } catch {
        /* keep staging on cleanup failure; not fatal after push */
      }
    }
  }
}

function buildBody({
  verdict,
  runId,
  runDir,
  repo,
  branch,
  publish,
  journey,
  doctor,
  summary,
  sha,
  media,
  textFiles,
}) {
  const lines = [];
  lines.push(EVIDENCE_HEADER);
  lines.push("");
  lines.push(`**Verdict:** \`${verdict}\``);
  lines.push(`**Run id:** \`${runId}\``);
  lines.push(`**Git SHA:** \`${sha}\``);
  lines.push(`**Posted at:** ${new Date().toISOString()} (UTC)`);
  lines.push(`**Local path:** \`${runDir}\``);
  if (journey?.journey) lines.push(`**Journey / scenario:** \`${journey.journey}\``);
  else if (summary?.scenario) lines.push(`**Journey / scenario:** \`${summary.scenario}\``);
  else if (summary?.command) lines.push(`**Command:** \`${summary.command}\``);
  lines.push("");
  lines.push(
    "Local `verification/verify-transly/` runs are git-ignored. This comment is the reviewable proof: screenshots and video are on the evidence branch below so other agents can open them from GitHub.",
  );
  lines.push("");

  if (journey?.steps?.length) {
    lines.push("### Steps");
    lines.push("");
    lines.push("| Step | Result | Detail |");
    lines.push("|---|---|---|");
    for (const step of journey.steps) {
      const mark = step.ok ? "PASS" : "FAIL";
      const detail = String(step.detail ?? "").replace(/\|/g, "\\|").replace(/\n/g, " ");
      lines.push(`| ${step.name} | ${mark} | ${detail} |`);
    }
    lines.push("");
  } else if (summary?.lines?.length) {
    lines.push("### Summary");
    lines.push("");
    lines.push("```");
    for (const line of summary.lines) lines.push(String(line));
    lines.push("```");
    lines.push("");
  } else if (doctor) {
    lines.push("### Doctor");
    lines.push("");
    lines.push("```json");
    lines.push(JSON.stringify(doctor, null, 2).slice(0, 4000));
    lines.push("```");
    lines.push("");
  }

  const images = media.filter((m) => [".png", ".jpg", ".jpeg", ".gif", ".webp"].includes(extname(m.rel).toLowerCase()));
  const videos = media.filter((m) => [".mp4", ".webm", ".mov"].includes(extname(m.rel).toLowerCase()));

  if (images.length) {
    lines.push("### Screenshots");
    lines.push("");
    for (const img of images) {
      const url = rawUrl(repo, branch, img.rel);
      lines.push(`#### \`${img.rel}\``);
      lines.push("");
      lines.push(`![${img.rel}](${url})`);
      lines.push("");
      lines.push(`<${url}>`);
      lines.push("");
    }
  } else {
    lines.push("### Screenshots");
    lines.push("");
    lines.push("_No PNG/JPEG screenshots in this run directory._");
    lines.push("");
  }

  if (videos.length) {
    lines.push("### Video");
    lines.push("");
    for (const vid of videos) {
      const url = rawUrl(repo, branch, vid.rel);
      lines.push(`- [\`${vid.rel}\`](${url})`);
    }
    lines.push("");
  }

  lines.push("### Full artifacts");
  lines.push("");
  if (publish?.tree) {
    lines.push(`- Evidence branch: [\`${branch}\`](${publish.tree})`);
  }
  for (const file of textFiles) {
    lines.push(`- [\`${file.rel}\`](${rawUrl(repo, branch, file.rel)})`);
  }
  lines.push(`- Local run directory: \`${runDir}\``);
  lines.push("");
  lines.push(
    "_Agents: treat this comment as the source of truth for review. Do not claim verified from a local-only run path._",
  );
  lines.push("");
  return `${lines.join("\n")}\n`;
}

function postComment({ repo, pr, issue, body }) {
  const tmp = mkdtempSync(join(tmpdir(), "transly-comment-"));
  const bodyPath = join(tmp, "body.md");
  writeFileSync(bodyPath, body);
  try {
    if (pr != null) {
      const result = spawnSync(
        "gh",
        ["pr", "comment", String(pr), "--repo", repo, "--body-file", bodyPath],
        { encoding: "utf8", env: process.env },
      );
      if (result.status !== 0) {
        throw new Error(`gh pr comment failed: ${(result.stderr || result.stdout || "").trim()}`);
      }
      return (result.stdout || "").trim();
    }
    const result = spawnSync(
      "gh",
      ["issue", "comment", String(issue), "--repo", repo, "--body-file", bodyPath],
      { encoding: "utf8", env: process.env },
    );
    if (result.status !== 0) {
      throw new Error(`gh issue comment failed: ${(result.stderr || result.stdout || "").trim()}`);
    }
    return (result.stdout || "").trim();
  } finally {
    rmSync(tmp, { recursive: true, force: true });
  }
}

function main() {
  const options = parseArgs(process.argv.slice(2));
  const repo = resolveRepo(options.repo);
  const runDir = resolveRunDir(options.run);
  const runId = basename(runDir);

  const journey = safeReadJson(join(runDir, "journey.json"));
  const doctor = safeReadJson(join(runDir, "doctor.json"));
  const summary = safeReadJson(join(runDir, "summary.json"));
  const instance = safeReadJson(join(runDir, "instance.json"));
  const sha = journey?.build?.head || instance?.head || summary?.head || gitHead();
  const verdict = deriveVerdict(runDir, journey, doctor, summary);

  const { all, selected } = selectUploadFiles(runDir);
  const media = selected.filter((f) => MEDIA_EXT.has(extname(f.rel).toLowerCase()));
  const textFiles = selected.filter((f) => !MEDIA_EXT.has(extname(f.rel).toLowerCase()));

  const branch = branchNameFor(runId);
  const meta = {
    skill: "verify-transly",
    runId,
    verdict,
    sha,
    repo,
    branch,
    at: new Date().toISOString(),
    localPath: runDir,
    target: options.pr != null ? { type: "pr", number: Number(options.pr) } : { type: "issue", number: Number(options.issue) },
    files: selected.map((f) => ({ rel: f.rel, size: f.size })),
    skipped: all.filter((f) => !selected.some((s) => s.rel === f.rel)).map((f) => f.rel),
  };

  const publish = pushEvidenceBranch({
    repo,
    branch,
    runDir,
    selected,
    meta,
    dryRun: options.dryRun,
  });

  const body = buildBody({
    verdict,
    runId,
    runDir,
    repo,
    branch,
    publish,
    journey,
    doctor,
    summary,
    sha,
    media,
    textFiles,
  });

  if (!body.includes(EVIDENCE_HEADER)) {
    throw new Error("internal error: comment body missing required header");
  }

  if (options.dryRun) {
    process.stdout.write(body);
    console.error(`[dry-run] would post to ${options.pr != null ? `PR #${options.pr}` : `issue #${options.issue}`} on ${repo}`);
    console.error(`[dry-run] would push branch ${branch} with ${publish.files.length} file(s)`);
    console.error(`[dry-run] staging left at ${publish.stagingNote}`);
    return;
  }

  const url = postComment({
    repo,
    pr: options.pr,
    issue: options.issue,
    body,
  });
  console.log(JSON.stringify({
    ok: true,
    verdict,
    runId,
    repo,
    branch,
    tree: publish.tree,
    comment: url || null,
    files: publish.files.length,
  }, null, 2));
}

try {
  main();
} catch (error) {
  console.error(`post-evidence: ${error.message ?? error}`);
  process.exit(1);
}
