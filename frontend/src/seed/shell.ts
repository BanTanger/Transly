/** Height of the window bar, mirrored into CSS by `mountSeedShell`. */
export const WINDOW_BAR_HEIGHT = 38;

export function mountSeedShell(root: HTMLElement): void {
  root.style.setProperty("--window-bar-height", `${WINDOW_BAR_HEIGHT}px`);

  const bar = document.createElement("header");
  bar.className = "window-bar";
  bar.textContent = "Transly";

  const content = document.createElement("main");
  content.className = "window-content";

  root.replaceChildren(bar, content);
}
