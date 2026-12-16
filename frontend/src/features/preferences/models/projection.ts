/**
 * The six-state projection of the install and runtime machines
 * (`docs/design/16-model-manager.md` §10).
 *
 * Priority is fixed: blocking failure, active download/verify, active runtime,
 * ready, not downloaded. That order is the whole model, so it lives in one
 * function instead of scattered conditionals; a second copy would drift.
 */

import type {
  InstallSnapshot,
  ModelAction,
  ModelEntry,
  RuntimeSnapshot,
  UiState,
} from "./types";

const RUNNING_STATES: ReadonlySet<RuntimeSnapshot["state"]> = new Set([
  "starting",
  "ready",
  "busy",
  "stopping",
  "backoff",
]);

const ACTIVE_INSTALL: ReadonlySet<InstallSnapshot["phase"]> = new Set([
  "queued",
  "downloading",
]);

/** Blocking failure first; then the two active machines; then ready. */
export function projectUiState(entry: ModelEntry): UiState {
  const install = entry.install;
  const runtime = entry.runtime;

  const installFailed = install?.phase === "failed" || Boolean(install?.error_code);
  const runtimeFailed = runtime?.state === "failed" || Boolean(runtime?.error_code);
  if (installFailed || runtimeFailed) return "failed";

  if (install !== null && ACTIVE_INSTALL.has(install.phase)) return "downloading";
  if (install?.phase === "verifying") return "verifying";

  if (runtime !== null && RUNNING_STATES.has(runtime.state)) return "running";

  if (install?.phase === "installed" || entry.installed_bytes > 0) return "ready";

  return "not_downloaded";
}

/** A verified installation and a separate runtime are both required to start. */
export function actionsFor(
  state: UiState,
  entry: ModelEntry,
  runtimeAvailable = false,
): ModelAction[] {
  const actions = stateActions(state, entry, runtimeAvailable);
  if (entry.download_blocked === null) return actions;
  // A model this build cannot fetch offers nothing that fetches it: no
  // download, no retry and no license acceptance. A never-downloaded blocked
  // row has no other truthful action either.
  if (state === "not_downloaded") return [];
  return actions.filter(
    (action) => action !== "download" && action !== "retry" && action !== "accept_license",
  );
}

function stateActions(
  state: UiState,
  entry: ModelEntry,
  runtimeAvailable: boolean,
): ModelAction[] {
  const partial = entry.install?.partial_retained === true;
  switch (state) {
    case "not_downloaded": {
      // A manifest with no remote source cannot be fetched; download and
      // resume would fail with SOURCE_NOT_FOUND every time.
      if (!entry.downloadable) return [];
      const actions: ModelAction[] = [];
      if (entry.license?.requires_acceptance === true && entry.license.accepted === false) {
        actions.push("accept_license");
      }
      if (partial) actions.push("resume", "remove");
      else actions.push("download");
      return actions;
    }
    case "downloading":
      return ["pause", "cancel"];
    case "verifying":
      return ["cancel"];
    case "ready":
      if (entry.asset_id === null) return ["refresh"];
      if (runtimeAvailable && entry.loadable && entry.license?.requires_acceptance && !entry.license.accepted) {
        return ["accept_license", "remove"];
      }
      if (entry.runtime?.state === "stopped") return runtimeAvailable ? ["load", "unload"] : ["unload"];
      return runtimeAvailable && entry.loadable ? ["load", "remove"] : ["remove"];
    case "running":
      return entry.asset_id === null ? [] : ["unload"];
    case "failed":
      return entry.downloadable ? ["retry", "open_system_settings", "refresh"] : [];
  }
}

/** A truthful progress line: no percent when the total is unknown. */
export function progressText(install: InstallSnapshot | null): string | null {
  if (install === null) return null;
  const { bytes_done: done, bytes_total: total } = install;
  if (install.file_count !== null && install.file_count > 1) {
    const index = install.file_index ?? 0;
    return `文件 ${index}/${install.file_count}`;
  }
  if (done === null || total === null || total <= 0) return null;
  return `${formatBytes(done)} / ${formatBytes(total)}`;
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "—";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${unit === 0 ? value.toFixed(0) : value.toFixed(1)} ${units[unit]}`;
}

/** Percent for the indeterminate case is `null`, never a guessed number. */
export function progressPercent(install: InstallSnapshot | null): number | null {
  if (install === null) return null;
  const { bytes_done: done, bytes_total: total } = install;
  if (done === null || total === null || total <= 0) return null;
  return Math.min(100, Math.max(0, Math.round((done / total) * 100)));
}
