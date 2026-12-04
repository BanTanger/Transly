/**
 * The host's fixed feature registry.
 *
 * Registration is static: only descriptors compiled into this build exist.
 * Duplicate ids and mounts that fail validation are refused, so an unimplemented
 * feature can never appear as a fake entry.
 */

import type { FeatureMount, MountContext, Unmount } from "./mount-contract";

const VALID_ID = /^[a-z][a-z0-9_]{1,63}$/;

export class MountRegistry {
  private readonly mounts = new Map<string, FeatureMount>();
  private readonly disposers: Unmount[] = [];

  register(mount: FeatureMount): void {
    if (!VALID_ID.test(mount.id)) {
      throw new Error(`invalid mount id: ${mount.id}`);
    }
    if (mount.version !== 1) {
      throw new Error(`mount ${mount.id} must be version 1`);
    }
    if (this.mounts.has(mount.id)) {
      throw new Error(`duplicate mount: ${mount.id}`);
    }
    this.mounts.set(mount.id, mount);
  }

  ids(): readonly string[] {
    return [...this.mounts.keys()].sort();
  }

  mountAll(context: MountContext): void {
    for (const mount of this.mounts.values()) {
      const dispose = mount.mount(context);
      if (typeof dispose === "function") {
        this.disposers.push(dispose);
      }
    }
  }

  unmountAll(): void {
    while (this.disposers.length > 0) {
      const dispose = this.disposers.pop();
      dispose?.();
    }
  }
}
