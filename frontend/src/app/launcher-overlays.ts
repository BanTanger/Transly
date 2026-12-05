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

/** One header toggle plus the section the launcher mounts it into on demand. */
export interface OverlaySpec {
  readonly id: string;
  readonly label: string;
  readonly toggleTestId: string;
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
      label: "术语",
      toggleTestId: "launcher-glossary-toggle",
      panelTestId: "launcher-glossary",
      mount: (root, context) =>
        mountGlossary({ ...context, root, glossary, portable: clients.portable }),
    });
  }
  const history = clients.history;
  if (history) {
    overlays.push({
      id: "history",
      label: "历史",
      toggleTestId: "launcher-history-toggle",
      panelTestId: "launcher-history-panel",
      mount: (root, context) => mountHistory({ ...context, root, history }),
    });
  }
  return overlays;
}
