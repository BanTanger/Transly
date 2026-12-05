/**
 * The six themes (`docs/ui/DESIGN.md` §2). One field, one choice: there is no
 * light/dark switch and no per-component colour. `data-theme` is the only
 * switch, and `quiet` is the default.
 */

import type { Theme } from "../../../generated/types";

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
