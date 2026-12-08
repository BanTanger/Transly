/**
 * Feature mount contract v1, frozen by T31.
 *
 * A feature owns one directory and one `mount.json`. The host calls `mount`
 * once and keeps the returned disposer; unmount clears every timer,
 * subscription and listener the feature created.
 *
 * `settings` and `windowLabel` complete the v1 projection T22 needs: a feature
 * reads the canonical Settings and writes it back through one client, and knows
 * which window it was mounted into.
 */

import type { DocumentIpc } from "../ipc/subscription";
import type { ProviderClient } from "../ipc/provider-client";
import type { SettingsClient } from "../ipc/settings-client";
import type { BackupClient } from "../ipc/backup-client";
import type { DesktopClient } from "../ipc/desktop-client";
import type { ModelsClient } from "../ipc/models-client";
import type { SpeechClient } from "../ipc/speech-client";
import type { DocumentEditClient } from "../ipc/document-edit-client";
import type { SourceClient } from "../ipc/source-client";
import type { SaveExport } from "../ipc/export-client";
import type { UpdateClient } from "../ipc/update-client";

export interface MountContext {
  readonly root: HTMLElement;
  readonly ipc: DocumentIpc;
  readonly settings: SettingsClient;
  /** T24 BYOK surface; present in every window, no secret ever returns. */
  readonly providers: ProviderClient;
  /** Opens the preferences window from the launcher surface. */
  readonly openPreferences: () => Promise<void>;
  readonly windowLabel: string;
  /** Accessible title slot for the feature's own surface. */
  readonly title: string;
  /** T25 backup/package surface; the preferences window injects it, the
   *  launcher surface never reads it. */
  readonly backup?: BackupClient;
  /** T22 resident entry: tray status, floating ball, permission pane. */
  readonly desktop?: DesktopClient;
  /** T22 model install/runtime surface. A build without the model commands
   *  injects it anyway and the section shows an actionable failure. */
  readonly models?: ModelsClient;
  /** T33 speech surface: recording capture/stop/save and the subtitle-bar
   *  session. Injected into the launcher and the speech-bar window. */
  readonly speech?: SpeechClient;
  /** T21 document correction: source edit, manual translation, retranslation. */
  readonly edits?: DocumentEditClient;
  /** T21 six-mode launcher: the native picker, subtitle/audio/web/video Job
   *  creation and the screen-capture session. The host builds it from the same
   *  transport. */
  readonly sources?: SourceClient;
  /** T21 result export: opens the native save dialog for a produced artifact. */
  readonly saveExport?: SaveExport;
  /** Read-only release check. The launcher shows the notice; preferences
   *  stores the feed token. Never downloads or installs. */
  readonly update?: UpdateClient;
  /** T21: the element the speech feature mounts into. The launcher re-homes the
   *  slot inside its 语音 section; the host mounts the feature into it once the
   *  launcher has placed it. */
  readonly speechRoot?: HTMLElement;
}

export type Unmount = () => void;

export interface FeatureMount {
  readonly id: string;
  readonly version: 1;
  mount(context: MountContext): Unmount | void;
}

export interface MountDescriptor {
  readonly id: string;
  readonly version: 1;
  readonly title: string;
}
