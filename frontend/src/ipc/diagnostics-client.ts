/**
 * Diagnostic log client.
 *
 * The three commands are transport primitives with their own Tauri commands,
 * because a log read must not run on the WebView thread and a write must never
 * block the action it describes. Every reply is the same `Result<T>` envelope
 * as the business commands, so one unwrap path covers them.
 *
 * Every field is optional: a line written by an older build still renders, and
 * the Rust side drops any field outside the §6 whitelist before the WebView
 * sees it. The client never parses or trusts a raw log line.
 */

import type { IpcTransport } from "./subscription";
import { parseResult, unwrap } from "./envelope";

export type LogOutcome = "ok" | "failed" | "cancelled";

export interface LogEntry {
  readonly timestamp?: number;
  readonly level?: string;
  readonly component?: string;
  readonly code?: string;
  readonly build_id?: string;
  readonly session_id?: string;
  readonly job_id?: string;
  readonly generation?: number;
  readonly duration_ms?: number;
  readonly byte_count?: number;
  readonly exit_code?: number;
  readonly stage?: string;
  readonly missing_component?: string;
  readonly activity_id?: string;
  readonly action?: string;
  readonly command?: string;
  readonly outcome?: LogOutcome;
  readonly window?: string;
  readonly target_kind?: string;
  readonly target_id?: string;
  readonly error_code?: string;
  readonly message_key?: string;
  readonly http_status?: number;
}

export interface LogPage {
  readonly entries: LogEntry[];
  readonly truncated: boolean;
  readonly log_dir: string;
}

export interface LogFilter {
  readonly jobId?: string;
  readonly activityId?: string;
  readonly limit?: number;
}

export interface DiagnosticsClient {
  /** Newest matching entries, ascending in the reply. */
  read(filter: LogFilter): Promise<LogPage>;
  /** Open the rotated log directory in the OS file manager. */
  reveal(): Promise<void>;
}

export function createDiagnosticsClient(transport: IpcTransport): DiagnosticsClient {
  return {
    async read(filter: LogFilter): Promise<LogPage> {
      const args: Record<string, unknown> = {};
      if (filter.jobId !== undefined) args["job_id"] = filter.jobId;
      if (filter.activityId !== undefined) args["activity_id"] = filter.activityId;
      if (filter.limit !== undefined) args["limit"] = filter.limit;
      return unwrap(
        parseResult<LogPage>(await transport.invoke("get_diagnostics_log", args)),
      );
    },
    async reveal(): Promise<void> {
      unwrap(parseResult<null>(await transport.invoke("desktop_reveal_logs", {})));
    },
  };
}
