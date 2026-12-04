export const SEED_THEME = "quiet" as const;

export function applySeedTheme(root: HTMLElement = document.documentElement): void {
  root.dataset.theme = SEED_THEME;
}
