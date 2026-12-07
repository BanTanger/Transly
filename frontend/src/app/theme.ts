/**
 * The six themes (`docs/ui/DESIGN.md` §2). One field, one choice: there is no
 * light/dark switch and no per-component colour. `data-theme` is the only
 * switch, and `quiet` is the default.
 */

import type { Theme } from "../generated/types";

export const THEMES: readonly { readonly id: Theme; readonly label: string }[] = [
  { id: "quiet", label: "静默" },
  { id: "liquid", label: "液态玻璃" },
  { id: "paper", label: "纸面" },
  { id: "swiss", label: "瑞士网格" },
  { id: "terminal", label: "终端" },
  { id: "bento", label: "便当" },
];

export const DEFAULT_THEME: Theme = "quiet";

export function isKnownTheme(value: string): value is Theme {
  return THEMES.some((theme) => theme.id === value);
}

/** Apply one theme id. An unknown value falls back to the default, never to a
 * half-applied mix. */
export function applyTheme(theme: Theme, doc: Document = document): void {
  doc.documentElement.dataset["theme"] = isKnownTheme(theme) ? theme : DEFAULT_THEME;
}

/**
 * Cross-window theme signal. The backend emits this after a canonical Settings
 * write; every open window applies it immediately instead of waiting for focus.
 */
export const SETTINGS_CHANGED_EVENT = "transly:settings-changed";

export interface SettingsChangedPayload {
  readonly theme: Theme;
}

/** Subscribe to theme changes. Returns a disposer that also closes a listener
 * that resolves after unmount. */
export function watchTheme(onTheme: (theme: Theme) => void): () => void {
  let closed = false;
  let unlisten: (() => void) | null = null;
  void import("@tauri-apps/api/event")
    .then(({ listen }) =>
      listen<SettingsChangedPayload>(SETTINGS_CHANGED_EVENT, (event) => {
        const theme = event.payload?.theme;
        if (typeof theme === "string" && isKnownTheme(theme)) onTheme(theme);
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
