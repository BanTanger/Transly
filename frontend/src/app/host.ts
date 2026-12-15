/**
 * The installed-app host: Tauri invoke/Channel transport, the frozen IPC
 * adapter, the shared settings and provider clients and the mount registry.
 * `main.ts` only calls `startHost`.
 */

import { getCurrentWindow } from "@tauri-apps/api/window";

import { createIpc } from "../ipc/adapter";
import { createActivityLog } from "./activity";
import { createDiagnosticsClient } from "../ipc/diagnostics-client";
import { DIRECT_COMMANDS } from "../ipc/command-routes.generated";
import { createDesktopClient } from "../ipc/desktop-client";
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
import type { ScreenRegion } from "../ipc/source-client";
import { Channel, invokeCommand } from "../ipc/tauri-invoke";
import type { IpcChannel, IpcTransport } from "../ipc/subscription";
import { createModelsClient } from "../ipc/models-client";
import { mountFloatingBall } from "../features/preferences/desktop/ball";
import launcher from "../features/launcher/mount";
import preferences from "../features/preferences/mount";
import quickResult from "../features/quick-result/mount";
import speech from "../features/speech/mount";
import { launcherOverlays } from "./launcher-overlays";
import { MountRegistry } from "./mount-registry";
import { waitForHost } from "./startup";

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

export function tauriTransport(): IpcTransport {
  return {
    // Business commands (including `settings_*`) go through the checked
    // `ui_invoke` entry; transport primitives keep their own command.
    // `DIRECT_COMMANDS` is generated from `generate_handler!`, so a command that
    // is registered in Rust is routed directly without a second edit here.
    invoke: (command, args) =>
      DIRECT_COMMANDS.has(command)
        ? invokeCommand(command, args)
        : invokeCommand("ui_invoke", { command, args }),
    channel(): IpcChannel {
      return new Channel<unknown>();
    },
  };
}

export interface HostHandle {
  readonly registry: MountRegistry;
  readonly status: "ready" | "unavailable";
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
  const windowLabel = currentWindowLabel();
  const diagnostics = createDiagnosticsClient(transport);
  if (!(await waitForHost(root, diagnostics))) {
    return { registry, status: "unavailable", windowLabel, unmount: () => root.replaceChildren() };
  }
  // Every click and the commands it runs share an activity id. The sink is a
  // fire-and-forget Tauri command: a failed write never changes the action.
  const activity = createActivityLog((event) => {
    void invokeCommand("log_ui_event", { event }).catch(() => {
      /* diagnostics are best effort */
    });
  }, windowLabel);
  const ipc = createIpc(transport, activity);
  const settings = createSettingsClient(transport);
  const desktop = createDesktopClient(transport);
  const models = createModelsClient(transport);
  const providers = createProviderClient(transport);
  const quick = createQuickResultClient(transport);
  const glossary = createGlossaryClient(transport);
  const history = createHistoryClient(transport);
  const portable = createPortableClient(transport);
  const edits = createDocumentEditClient(transport);
  const speechClient = createSpeechClient(transport);
  const updateClient = createUpdateClient(transport);
  const sources = createSourceClient(transport);
  const saveExport = createExportSaveClient();
  // Launcher-only: the element the speech feature builds its surface inside.
  let speechSlot: HTMLElement | null = null;
  if (windowLabel === PREFERENCES_LABEL) {
    // The five-category surface owns the whole 720x520 window; nothing stacks
    // below it.
    registry.register(preferences);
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
  const openPreferences = async (target?: "providers" | "models"): Promise<void> => {
    if (target) window.localStorage.setItem("transly.preferences.target", target);
    await invokeCommand("open_preferences");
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
    diagnostics,
    desktop,
    models,
    speech: speechClient,
    edits,
    update: updateClient,
    sources,
    saveExport,
    speechRoot: speechSlot ?? undefined,
    onScreenRegionSelected: async (region: ScreenRegion) => {
      await sources.startScreenCapture("screenshot", region);
    },
    activity,
  };
  registry.mountAll(context);
  const disposeClicks = activity.bindClicks(document);
  return {
    registry,
    status: "ready",
    windowLabel,
    unmount: () => {
      disposeClicks();
      registry.unmountAll();
    },
  };
}
