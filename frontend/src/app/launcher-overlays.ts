/**
 * Launcher overlay composition (T23). The launcher feature renders the overlay
 * descriptors the host hands it and never imports another feature; the app
 * layer owns the glossary/history wiring, exactly as `docs/tech-proposal.md` §2
 * assigns cross-feature assembly to `frontend/src/app/`.
 *
 * An overlay is only offered when its transport-primitive client is wired, so
 * an unwired build never shows a surface that cannot render.
 */

import type { MountContext, Unmount } from "./mount-contract";
import { mountGlossary } from "../features/glossary/mount";
import { mountHistory } from "../features/history/mount";
import type { GlossaryClient } from "../ipc/glossary-client";
import type { HistoryClient } from "../ipc/history-client";
import type { PortableClient } from "../ipc/portable-client";

/** One launcher overlay. The header owns no toggle: history opens on ⌘J. */
export interface OverlaySpec {
  readonly id: string;
  readonly panelTestId: string;
  mount(root: HTMLElement, context: MountContext): Unmount;
}

export interface OverlayClients {
  readonly glossary?: GlossaryClient;
  readonly history?: HistoryClient;
  readonly portable?: PortableClient;
}

export function launcherOverlays(clients: OverlayClients): readonly OverlaySpec[] {
  const overlays: OverlaySpec[] = [];
  const glossary = clients.glossary;
  if (glossary) {
    overlays.push({
      id: "glossary",
      panelTestId: "launcher-glossary",
      mount: (root, context) =>
        mountGlossary({ ...context, root, glossary, portable: clients.portable }),
    });
  }
  const history = clients.history;
  if (history) {
    overlays.push({
      id: "history",
      panelTestId: "launcher-history-panel",
      mount: (root, context) => mountHistory({ ...context, root, history }),
    });
  }
  return overlays;
}
