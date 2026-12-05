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
