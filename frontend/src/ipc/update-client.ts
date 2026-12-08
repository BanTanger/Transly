/**
 * Update-check client.
 *
 * The commands are transport primitives with their own Tauri commands, because
 * the check performs a network call that must not run on the WebView thread.
 * Every reply is the same `Result<T>` envelope as the business commands, so one
 * unwrap path covers them.
 *
 * The token never comes back: the client can store it, clear it, and learn
 * whether one exists, and nothing else.
 */

import type { IpcTransport } from "./subscription";
import { parseResult, unwrap } from "./envelope";
import type { RegisteredCommand } from "./command-routes.generated";

export interface UpdateTokenStatus {
  readonly current_version: string;
  readonly has_token: boolean;
}

export interface UpdateReport {
  readonly current_version: string;
  readonly latest_version: string;
  readonly update_available: boolean;
  readonly release_url: string;
  readonly published_at: string | null;
  readonly notes: string | null;
}

/** The result of a one-click install. The app exits right after this arrives. */
export interface InstallReport {
  readonly current_version: string;
  readonly installed_version: string;
  readonly backup: string;
  readonly restarting: boolean;
}

export interface UpdateClient {
  /** The running version and whether a read-only feed token is stored. */
  status(): Promise<UpdateTokenStatus>;
  setToken(token: string): Promise<{ readonly has_token: boolean }>;
  clearToken(): Promise<{ readonly has_token: boolean }>;
  /** Ask GitHub for the latest published release. Never installs anything. */
  check(): Promise<UpdateReport>;
  /**
   * Download this platform's package, verify it against the release manifest,
   * take a full backup and hand the replacement to a helper that runs after
   * the app exits. The reply arrives before the exit.
   */
  install(): Promise<InstallReport>;
  /** Open the fixed Releases page in the default browser. */
  openRelease(): Promise<void>;
}

async function read<T>(
  transport: IpcTransport,
  command: RegisteredCommand,
  args: Record<string, unknown>,
): Promise<T> {
  return unwrap(parseResult<T>(await transport.invoke(command, args)));
}

export function createUpdateClient(transport: IpcTransport): UpdateClient {
  return {
    status: () => read<UpdateTokenStatus>(transport, "update_token_status", {}),
    setToken: (token) => read<{ has_token: boolean }>(transport, "update_set_token", { token }),
    clearToken: () => read<{ has_token: boolean }>(transport, "update_clear_token", {}),
    check: () => read<UpdateReport>(transport, "update_check", {}),
    install: () => read<InstallReport>(transport, "update_install", {}),
    async openRelease() {
      await read<null>(transport, "update_open_release", {});
    },
  };
}
