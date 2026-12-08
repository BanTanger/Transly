/**
 * The installed-app host: Tauri invoke/Channel transport, the frozen IPC
 * adapter, the shared settings and provider clients and the mount registry.
 * `main.ts` only calls `startHost`.
 */

import { Channel, invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";

import { createIpc } from "../ipc/adapter";
import { createDesktopClient } from "../ipc/desktop-client";
import { createBackupClient } from "../ipc/backup-client";
import { createGlossaryClient } from "../ipc/glossary-client";
import { createHistoryClient } from "../ipc/history-client";
import { createPortableClient } from "../ipc/portable-client";
import { createExportSaveClient } from "../ipc/export-client";
import { createProviderClient } from "../ipc/provider-client";
import { createQuickResultClient } from "../ipc/quick-result-client";
import { createSettingsClient } from "../ipc/settings-client";
import { createSourceClient } from "../ipc/source-client";
import { createDocumentEditClient } from "../ipc/document-edit-client";
import { createSpeechClient } from "../ipc/speech-client";
import { createUpdateClient } from "../ipc/update-client";
import type { IpcChannel, IpcTransport } from "../ipc/subscription";
import backup from "../features/backup/mount";
import { createModelsClient } from "../ipc/models-client";
import { mountFloatingBall } from "../features/preferences/desktop/ball";
import launcher from "../features/launcher/mount";
import preferences from "../features/preferences/mount";
import quickResult from "../features/quick-result/mount";
import speech from "../features/speech/mount";
import { launcherOverlays } from "./launcher-overlays";
import { MountRegistry } from "./mount-registry";

/** Label of the real preferences window (T22). */
export const PREFERENCES_LABEL = "preferences";

/** Label of the quick-result overlay window (T32). */
export const QUICK_RESULT_LABEL = "quick-result";

/** Label of the floating-ball window (T22). Default off. */
export const FLOATING_BALL_LABEL = "floating-ball";

/** Label of the subtitle-bar window (T33). */
export const SPEECH_BAR_LABEL = "speech-bar";

/** Label of the full-screen calibration region picker (T33). */
export const SPEECH_REGION_LABEL = "speech-bar-region";

/** Transport primitives that are their own Tauri commands. */
const DIRECT_COMMANDS: ReadonlySet<string> = new Set([
  "desktop_subscribe",
  "desktop_ack",
  "open_preferences",
  "desktop_sync",
  "desktop_show_launcher",
  "desktop_open_privacy",
  "desktop_show_ball_menu",
  "desktop_save_ball_position",
  "tray_status",
  "quick_result_trigger",
  "quick_result_close_window",
  "update_token_status",
  "update_set_token",
  "update_clear_token",
  "update_check",
  "update_open_release",
  "speech_bar_open",
  "speech_bar_close",
  "speech_bar_open_region",
  "speech_bar_close_region",
  "speech_bar_resize",
  "speech_bar_save_position",
  "speech_bar_pick_srt",
  "ui_status",
  "ui_commands",
]);

export function tauriTransport(): IpcTransport {
  return {
    // Business commands (including `settings_*`) go through the checked
    // `ui_invoke` entry; transport primitives keep their own command.
    invoke: (command, args) =>
      DIRECT_COMMANDS.has(command) ? invoke(command, args) : invoke("ui_invoke", { command, args }),
    channel(): IpcChannel {
      return new Channel<unknown>();
    },
  };
}

export interface HostHandle {
  readonly registry: MountRegistry;
  readonly status: "ready" | "unavailable" | "unknown";
  readonly windowLabel: string;
  unmount(): void;
}

/** Tauri window label, or `launcher` outside a webview (tests, SSR). */
function currentWindowLabel(): string {
  try {
    return getCurrentWindow().label;
  } catch {
    return "launcher";
  }
}

export async function startHost(
  root: HTMLElement,
  registry = new MountRegistry(),
): Promise<HostHandle> {
  const transport = tauriTransport();
  const ipc = createIpc(transport);
  const settings = createSettingsClient(transport);
  const desktop = createDesktopClient(transport);
  const models = createModelsClient(transport);
  const providers = createProviderClient(transport);
  const glossary = createGlossaryClient(transport);
  const quick = createQuickResultClient(transport);
  const history = createHistoryClient(transport);
  const portable = createPortableClient(transport);
  const backupClient = createBackupClient(transport);
  const speechClient = createSpeechClient(transport);
  const updateClient = createUpdateClient(transport);
  const sources = createSourceClient(transport);
  const edits = createDocumentEditClient(transport);
  const saveExport = createExportSaveClient();
  let status: HostHandle["status"] = "unknown";
  try {
    const reported = await invoke<string>("ui_status");
    status = reported === "ready" ? "ready" : "unavailable";
  } catch {
    status = "unavailable";
  }
  const windowLabel = currentWindowLabel();
  // Launcher-only: the element the speech feature builds its surface inside.
  let speechSlot: HTMLElement | null = null;
  if (windowLabel === PREFERENCES_LABEL) {
    // The preferences surface keeps the full 720x520 window; the backup view
    // stacks below it and is reached by scrolling, never by shrinking the
    // five-category surface (shell.css `.preferences-window`).
    root.classList.add("preferences-window");
    registry.register(preferences);
    // Backup is a data operation, not one of the five settings categories
    // (P14), so it mounts into its own container below the preferences
    // surface. The client is injected here, exactly like the T23 overlays.
    registry.register({
      id: "backup",
      version: 1,
      mount: (mountContext) => {
        const backupRoot = document.createElement("div");
        backupRoot.className = "backup-surface";
        mountContext.root.appendChild(backupRoot);
        return backup.mount({ ...mountContext, backup: backupClient, root: backupRoot });
      },
    });
  } else if (windowLabel === QUICK_RESULT_LABEL) {
    registry.register(quickResult);
  } else if (windowLabel === SPEECH_BAR_LABEL || windowLabel === SPEECH_REGION_LABEL) {
    // The subtitle bar and the calibration region picker are the speech
    // feature's own surfaces; the feature dispatches on the label.
    registry.register(speech);
  } else if (windowLabel === FLOATING_BALL_LABEL) {
    // The ball is its own tiny surface, not the launcher. It exists only when
    // Rust created the window from Settings; nothing here creates one.
    registry.register({
      id: "floating_ball",
      version: 1,
      mount: (mountContext) =>
        mountFloatingBall(mountContext.root, {
          showLauncher: () => desktop.showLauncher(),
          startDragging: () => getCurrentWindow().startDragging(),
          showMenu: () => desktop.showBallMenu(),
          savePosition: () => desktop.saveBallPosition(),
        }),
    });
  } else {
    registry.register(launcher);
    // The recording view is the 语音 mode of the launcher. The host owns the
    // slot; the launcher places it inside its 语音 section when it mounts, and
    // this registration (ordered after the launcher) builds the feature's own
    // surface inside that same slot.
    speechSlot = document.createElement("div");
    speechSlot.className = "speech-surface";
    registry.register({
      id: "speech",
      version: 1,
      mount: (mountContext) => {
        const slot = mountContext.speechRoot;
        if (slot === undefined) {
          throw new Error("speech mount requires the host speech slot");
        }
        return speech.mount({ ...mountContext, root: slot });
      },
    });
  }
  const openPreferences = async (): Promise<void> => {
    await invoke("open_preferences");
  };
  // The frozen v1 context plus the T23 overlay composition. Features never
  // import each other, so the app layer builds the glossary and history
  // descriptors and the launcher only renders them; the preferences surface
  // ignores the extra field.
  const context = {
    root,
    ipc,
    settings,
    providers,
    openPreferences,
    windowLabel,
    title: "Transly",
    quickResult: quick,
    overlays: launcherOverlays({ glossary, history, portable }),
    desktop,
    models,
    speech: speechClient,
    sources,
    saveExport,
    speechRoot: speechSlot ?? undefined,
    edits,
    update: updateClient,
  };
  registry.mountAll(context);
  return {
    registry,
    status,
    windowLabel,
    unmount: () => registry.unmountAll(),
  };
}
