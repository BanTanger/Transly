/**
 * System motion preference (`docs/ui/DESIGN.md` §9: every surface must support
 * `prefers-reduced-motion`).
 *
 * The CSS media query already shortens durations; `data-motion` makes the
 * decision observable to behaviour that is not pure CSS (a future animated
 * caret, a test) without duplicating the media query in every component.
 */

export type MotionPreference = "reduced" | "full";

const QUERY = "(prefers-reduced-motion: reduce)";

/** True when the platform asks for reduced motion. jsdom has no matchMedia. */
export function prefersReducedMotion(win: Window | undefined = globalThis.window): boolean {
  if (win === undefined || typeof win.matchMedia !== "function") return false;
  return win.matchMedia(QUERY).matches;
}

export function motionPreference(win: Window | undefined = globalThis.window): MotionPreference {
  return prefersReducedMotion(win) ? "reduced" : "full";
}

/**
 * Apply the preference to `data-motion` and follow later changes. Returns the
 * disposer; unmounting removes the listener and leaves the last value, so a
 * window that already mounted does not flash back to motion.
 */
export function applyMotionPreference(
  doc: Document = document,
  win: Window | undefined = globalThis.window,
): () => void {
  const root = doc.documentElement;
  const write = (value: MotionPreference): void => {
    root.dataset["motion"] = value;
  };
  write(motionPreference(win));
  if (win === undefined || typeof win.matchMedia !== "function") return () => {};
  const query = win.matchMedia(QUERY);
  // Safari < 14 exposes addListener only.
  const listener = (event: { matches: boolean }): void => {
    write(event.matches ? "reduced" : "full");
  };
  if (typeof query.addEventListener === "function") {
    query.addEventListener("change", listener);
    return () => query.removeEventListener("change", listener);
  }
  const legacy = query as unknown as {
    addListener?: (fn: (event: { matches: boolean }) => void) => void;
    removeListener?: (fn: (event: { matches: boolean }) => void) => void;
  };
  legacy.addListener?.(listener);
  return () => legacy.removeListener?.(listener);
}
