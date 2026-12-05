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
import type { SettingsClient } from "../ipc/settings-client";

export interface MountContext {
  readonly root: HTMLElement;
  readonly ipc: DocumentIpc;
  readonly settings: SettingsClient;
  readonly windowLabel: string;
  /** Accessible title slot for the feature's own surface. */
  readonly title: string;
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
