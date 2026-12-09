/**
 * Raw-transport client for the quick-result window (T32).
 *
 * The four `desktop_quick_result_*` commands ride the checked `ui_invoke` entry
 * (they are transport primitives, not §2.9 business commands); the two window
 * commands are the direct Tauri entries `quick_result_trigger` and
 * `quick_result_close_window`. The client only parses the frozen envelope, so
 * the feature never touches `invoke` itself.
 */

import { isFailure, parseResult, unwrap } from "./envelope";
import type { IpcTransport } from "./subscription";
import type { RegisteredCommand } from "./command-routes.generated";

export type QuickTrigger = "selection" | "clipboard" | "screenshot" | "text";

export type QuickResultPhase =
  | "idle"
  | "needs_input"
  | "reading"
  | "running"
  | "succeeded"
  | "failed"
  | "cancelled";

export interface QuickWarning {
  readonly code: string;
  readonly message: string;
}

export interface QuickError {
  readonly code: string;
  readonly message_key: string;
  readonly retryable: boolean;
  /** Missing dependency's component name, carried by the envelope's `detail`. */
  readonly detail?: string;
}

/** `Snapshot` from `src-tauri/src/quick_result.rs`; absent fields are omitted. */
export interface QuickResultSnapshot {
  readonly session_id: number;
  readonly phase: QuickResultPhase;
  readonly trigger?: QuickTrigger;
  readonly text?: string;
  readonly asset_id?: string;
  readonly job_id?: string;
  readonly warnings: readonly QuickWarning[];
  readonly error?: QuickError;
  readonly cancelled: boolean;
}

export interface QuickResultClient {
  status(): Promise<QuickResultSnapshot>;
  cancel(): Promise<QuickResultSnapshot>;
  close(): Promise<QuickResultSnapshot>;
  trigger(
    kind: QuickTrigger,
    options?: Readonly<Record<string, unknown>>,
  ): Promise<QuickResultSnapshot>;
  closeWindow(): Promise<void>;
}

function isRecord(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** A snapshot must at least carry the closed phase and the cancel latch. */
function isSnapshot(value: unknown): value is QuickResultSnapshot {
  if (!isRecord(value)) return false;
  if (typeof value["session_id"] !== "number") return false;
  if (typeof value["phase"] !== "string") return false;
  if (typeof value["cancelled"] !== "boolean") return false;
  const warnings = value["warnings"];
  if (!Array.isArray(warnings)) return false;
  return true;
}

function snapshotOf(raw: unknown): QuickResultSnapshot {
  const value = unwrap(parseResult<unknown>(raw));
  if (!isSnapshot(value)) {
    throw new Error("quick_result returned a malformed snapshot");
  }
  return value;
}

async function call(
  transport: IpcTransport,
  command: RegisteredCommand,
  args: Readonly<Record<string, unknown>> = {},
): Promise<QuickResultSnapshot> {
  return snapshotOf(await transport.invoke(command, args));
}

export function createQuickResultClient(transport: IpcTransport): QuickResultClient {
  return {
    status: () => call(transport, "desktop_quick_result_status"),
    cancel: () => call(transport, "desktop_quick_result_cancel"),
    close: () => call(transport, "desktop_quick_result_close"),
    trigger: (kind, options) =>
      call(transport, "quick_result_trigger", options === undefined ? { kind } : { kind, options }),
    async closeWindow() {
      const result = parseResult<unknown>(
        await transport.invoke("quick_result_close_window", {}),
      );
      if (isFailure(result)) {
        throw new Error(result.error.message_key);
      }
    },
  };
}
