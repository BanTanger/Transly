/**
 * Typed desktop-entry client (T22): tray status, floating-ball sync, the
 * permission-pane remedy and the shortcut registration snapshot.
 *
 * `desktop_sync`, `tray_status`, `desktop_open_privacy` and
 * `desktop_show_launcher` are transport primitives with their own Tauri
 * commands; `desktop_get_state` is the existing capture-scope command. All of
 * them answer the §2.9 envelope, so one unwrap path is enough.
 */

import type { IpcTransport } from "./subscription";
import { parseResult, unwrap } from "./envelope";
import type { RegisteredCommand } from "./command-routes.generated";

export type PrivacyPane = "screen" | "accessibility" | "microphone" | "input";

export interface TrayStatus {
  readonly available: boolean;
  readonly message_key: string | null;
}

export interface DesktopSyncResult {
  readonly floating_ball: boolean;
  readonly auto_selection: boolean;
}

export interface DesktopState {
  readonly permissions: Readonly<Record<string, string>>;
  readonly shortcuts: Readonly<Record<string, string | null>>;
}

export interface DesktopClient {
  /** Re-read the canonical settings and create/destroy the floating ball. */
  sync(): Promise<DesktopSyncResult>;
  trayStatus(): Promise<TrayStatus>;
  /** Bring the user to the matching System Settings privacy pane. */
  openPrivacy(pane: PrivacyPane): Promise<void>;
  showLauncher(): Promise<void>;
  /** Open the resident tray menu on the floating ball. */
  showBallMenu(): Promise<void>;
  /** Persist the floating ball's current position. */
  saveBallPosition(): Promise<void>;
  /** Which accelerators the OS actually registered this session. */
  state(): Promise<DesktopState>;
}

async function read<T>(
  transport: IpcTransport,
  command: RegisteredCommand,
  args: Record<string, unknown>,
): Promise<T> {
  return unwrap(parseResult<T>(await transport.invoke(command, args)));
}

export function createDesktopClient(transport: IpcTransport): DesktopClient {
  return {
    sync: () => read<DesktopSyncResult>(transport, "desktop_sync", {}),
    trayStatus: () => read<TrayStatus>(transport, "tray_status", {}),
    openPrivacy: async (pane) => {
      await read<null>(transport, "desktop_open_privacy", { pane });
    },
    showLauncher: async () => {
      await read<null>(transport, "desktop_show_launcher", {});
    },
    showBallMenu: async () => {
      await read<null>(transport, "desktop_show_ball_menu", {});
    },
    saveBallPosition: async () => {
      await read<null>(transport, "desktop_save_ball_position", {});
    },
    state: () => read<DesktopState>(transport, "desktop_get_state", {}),
  };
}
