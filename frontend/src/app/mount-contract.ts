/**
 * Feature mount contract v1, frozen by T31.
 *
 * A feature owns one directory and one `mount.json`. The host calls `mount`
 * once and keeps the returned disposer; unmount clears every timer,
 * subscription and listener the feature created.
 */

import type { DocumentIpc } from "../ipc/subscription";

export interface MountContext {
  readonly root: HTMLElement;
  readonly ipc: DocumentIpc;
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
