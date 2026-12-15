import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { describe, expect, it } from "vitest";

import type { CommandArgs, CommandName } from "../../src/ipc/commands.generated";
import { COMMAND_NAMES, commandSpecs, isCommandName } from "../../src/ipc/commands.generated";
import { REGISTERED_COMMANDS } from "../../src/ipc/command-routes.generated";

/** Vitest runs with `frontend/` as cwd; design documents live one level up. */
const DESIGN_DIR = resolve(process.cwd(), "..", "docs", "design");

function readDesign(fileName: string): string {
  return readFileSync(resolve(DESIGN_DIR, fileName), "utf8");
}

/** The first ```text block after `heading`. */
function textBlockAfter(source: string, heading: string): string {
  const start = source.indexOf(heading);
  if (start < 0) throw new Error(`design document has no ${heading}`);
  const fence = source.indexOf("```text", start);
  if (fence < 0) throw new Error(`no text block after ${heading}`);
  const body = fence + "```text".length;
  const end = source.indexOf("```", body);
  if (end < 0) throw new Error("unterminated text block");
  return source.slice(body, end);
}

interface DocumentedCommand {
  readonly name: string;
  readonly args: readonly string[];
  readonly returns: string;
}

/** Parse the `name(arg:Type,...) -> Result<T>` signatures from §2.9. */
function parseResultSignatures(block: string): DocumentedCommand[] {
  const entries: string[] = [];
  let current: string | null = null;
  for (const rawLine of block.split("\n")) {
    const line = rawLine.trim();
    if (line.length === 0) {
      current = null;
      continue;
    }
    if (/^[a-z_]+\(/.test(line)) {
      current = line;
      entries.push(current);
      continue;
    }
    if (current !== null && /^\s/.test(rawLine)) {
      entries[entries.length - 1] = `${entries[entries.length - 1] ?? ""} ${line}`;
    }
  }
  return entries.map((entry) => {
    const match = /^([a-z_]+)\((.*)\)\s*->\s*Result<(\w+)>$/.exec(entry);
    if (match === null) throw new Error(`unparsed command signature: ${entry}`);
    const [, name = "", parameters = "", returns = ""] = match;
    const args = parameters
      .split(",")
      .map((parameter) => parameter.trim())
      .filter((parameter) => parameter.length > 0)
      .map((parameter) => {
        const [argName = ""] = parameter.split(":");
        return argName.replace(/\?$/, "").trim();
      });
    return { name, args, returns };
  });
}

/**
 * Commands that ride the raw transport (`IpcTransport.invoke`) rather than the
 * typed `DocumentIpc.call` table. `desktop_*` and `bar_session_*` are the
 * window transport; the T23 `glossary_*`, `history_list` and `portable_*`
 * commands are preferences-scope transport primitives (see `20-desktop-integration.md`
 * §2), so none of them belong to the frozen §2.9 business table.
 */
function isTransportPrimitive(name: string): boolean {
  return (
    name.startsWith("desktop_") ||
    name.startsWith("bar_session_") ||
    name.startsWith("glossary_") ||
    name === "history_list" ||
    name.startsWith("portable_")
  );
}

/** Command names in the `WebView -> Rust` block of the desktop integration doc. */
function parseWebViewCommands(block: string): string[] {
  const start = block.indexOf("WebView -> Rust");
  if (start < 0) throw new Error("desktop integration doc has no WebView -> Rust block");
  const names: string[] = [];
  for (const rawLine of block.slice(start).split("\n")) {
    const match = /^\s*([a-z_]+)\(/.exec(rawLine);
    if (match?.[1] !== undefined) names.push(match[1]);
  }
  return names;
}

type Exact<A extends PropertyKey, B extends PropertyKey> = [A] extends [B]
  ? [B] extends [A]
    ? true
    : false
  : false;

// Compile-time gate: the runtime table must list exactly the typed argument keys.
const argumentNamesMatch: {
  readonly [C in CommandName]: Exact<
    keyof CommandArgs<C>,
    (typeof commandSpecs)[C]["arguments"][number]
  >;
} = {
  get_document: true,
  list_segments: true,
  list_text_blocks: true,
  read_text_range: true,
  get_job: true,
  list_job_warnings: true,
  list_history_items: true,
  create_job: true,
  resume_job: true,
  approve_job_model_download: true,
  cancel_job: true,
  select_translation: true,
  retain_recording: true,
  create_text_job: true,
  list_jobs: true,
  export_document: true,
};

describe("generated command table", () => {
  it("matches the §2.9 Result command signatures", () => {
    const documented = parseResultSignatures(
      textBlockAfter(readDesign("15-data-model.md"), "### 2.9"),
    );

    expect(documented).toHaveLength(COMMAND_NAMES.length);
    for (const command of documented) {
      expect(isCommandName(command.name), command.name).toBe(true);
      const spec = commandSpecs[command.name as CommandName];
      expect(spec.arguments, `${command.name} arguments`).toEqual(command.args);
      expect(spec.returns, `${command.name} return`).toBe(command.returns);
    }
    expect([...COMMAND_NAMES].sort()).toEqual(documented.map((command) => command.name).sort());
  });

  it("keeps transport primitives out of the business command table", () => {
    const webView = parseWebViewCommands(
      textBlockAfter(readDesign("20-desktop-integration.md"), "### 2. IPC"),
    );

    expect(webView.length).toBeGreaterThan(0);
    for (const name of webView) {
      if (isTransportPrimitive(name)) {
        // Transport primitives are implemented by the raw transport, not `call`.
        expect(isCommandName(name), name).toBe(false);
        continue;
      }
      expect(isCommandName(name), `${name} is missing from the command table`).toBe(true);
    }
  });

  it("keeps the runtime argument table in sync with the typed table", () => {
    expect(Object.values(argumentNamesMatch).every((value) => value === true)).toBe(true);
    expect(Object.keys(commandSpecs).sort()).toEqual([...COMMAND_NAMES].sort());
    expect(isCommandName("unknown_command")).toBe(false);
  });

  it("registers every business command in the Rust-generated surface", () => {
    // `commands.generated.ts` is the frozen §2.9 table; `command-routes.generated.ts`
    // is the complete `command_specs` surface. A §2.9 command missing from
    // `command_specs` no longer reaches the dispatcher, so this fails instead of
    // answering `command.unknown` at runtime.
    const registered = new Set<string>(REGISTERED_COMMANDS);
    for (const name of COMMAND_NAMES) {
      expect(registered.has(name), `${name} is not in command_specs`).toBe(true);
    }
  });
});
