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
  /** False when this running copy cannot replace itself in place. */
  readonly installable: boolean;
  /** The message key explaining the block; null when installable. */
  readonly install_block: string | null;
  readonly release_url: string;
  readonly published_at: string | null;
  readonly notes: string | null;
}

/** Where an in-flight install is, as Rust reports it. */
export type UpdateStage = "manifest" | "download" | "verify" | "backup" | "install";

export interface UpdateProgress {
  readonly stage: UpdateStage;
  readonly received: number;
  readonly total: number;
}

/** The event Rust emits while an install runs. The literal is repeated in
 * `src-tauri/src/update/install.rs`, which owns the sender. */
export const UPDATE_PROGRESS_EVENT = "transly:update-progress";

const STAGES: ReadonlySet<string> = new Set<UpdateStage>([
  "manifest",
  "download",
  "verify",
  "backup",
  "install",
]);

function byteCount(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) && value > 0 ? value : 0;
}

function sizeLabel(bytes: number): string {
  if (bytes < 1024 * 1024) return `${Math.ceil(bytes / 1024)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(0)} MB`;
}

/** One line for the install status, so a slow download never looks hung. */
export function progressText(progress: UpdateProgress): string {
  switch (progress.stage) {
    case "manifest":
      return "正在读取更新清单…";
    case "download": {
      if (progress.total === 0) return "正在下载安装包…";
      const percent = Math.min(100, Math.floor((progress.received / progress.total) * 100));
      return `正在下载 ${percent}%（${sizeLabel(progress.received)} / ${sizeLabel(progress.total)}）`;
    }
    case "verify":
      return "正在校验安装包…";
    case "backup":
      return "正在备份本地数据…";
    case "install":
      return "正在替换应用…";
  }
}

/** Subscribe to install progress. Returns a disposer that also closes a
 * listener that resolves after unmount. */
export function watchUpdateProgress(onProgress: (progress: UpdateProgress) => void): () => void {
  let closed = false;
  let unlisten: (() => void) | null = null;
  void import("@tauri-apps/api/event")
    .then(({ listen }) =>
      listen<UpdateProgress>(UPDATE_PROGRESS_EVENT, (event) => {
        const payload = event.payload as Partial<UpdateProgress> | null | undefined;
        if (payload === null || payload === undefined) return;
        if (typeof payload.stage !== "string" || !STAGES.has(payload.stage)) return;
        onProgress({
          stage: payload.stage as UpdateStage,
          received: byteCount(payload.received),
          total: byteCount(payload.total),
        });
      }),
    )
    .then((stop) => {
      if (closed) stop();
      else unlisten = stop;
    })
    .catch(() => {
      /* no event bridge outside Tauri */
    });
  return () => {
    closed = true;
    unlisten?.();
    unlisten = null;
  };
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
