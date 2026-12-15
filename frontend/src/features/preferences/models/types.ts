/**
 * Model install/runtime projection types (`docs/design/16-model-manager.md`
 * §9 and §10).
 *
 * The UI never stores six booleans. A snapshot carries the raw install phase
 * and runtime state; [`projectUiState`] derives exactly one of the six states
 * from them. Fields the engine could not measure stay `null` instead of being
 * rendered as a fake 100 %.
 */

export type InstallPhase =
  | "queued"
  | "downloading"
  | "paused"
  | "verifying"
  | "installed"
  | "failed"
  | "cancelled";

export type RuntimeState =
  | "stopped"
  | "starting"
  | "ready"
  | "busy"
  | "stopping"
  | "backoff"
  | "failed";

/** `null` bytes mean "not measured"; never substitute zero progress. */
export interface InstallSnapshot {
  readonly phase: InstallPhase;
  readonly operation_id: string | null;
  readonly bytes_done: number | null;
  readonly bytes_total: number | null;
  readonly file_index: number | null;
  readonly file_count: number | null;
  readonly partial_retained: boolean;
  readonly queue_position: number | null;
  readonly error_code: string | null;
  readonly retryable: boolean;
  /** `models://progress` sequence; the caller drops events that do not advance. */
  readonly seq: number;
}

export interface RuntimeSnapshot {
  readonly state: RuntimeState;
  readonly detail: string | null;
  readonly error_code: string | null;
}

export interface ModelLicense {
  readonly requires_acceptance: boolean;
  readonly accepted: boolean;
  /** The exact text digest shown to the user; `null` for no-license entries. */
  readonly text_sha256: string | null;
  /** The declaration the user already recorded, reused for a download. */
  readonly declaration: "region_applicable" | "region_restricted" | "private_use" | null;
}

export type ModelRole = "translate" | "asr" | "ocr" | "detect" | "inpaint";

export interface ModelEntry {
  readonly catalog_id: string;
  readonly asset_id: string | null;
  readonly name: string;
  /** Catalog role; drives the capability checklist. */
  readonly role: ModelRole;
  /** Other catalog ids this entry needs before it can run. */
  readonly dependencies: readonly string[];
  readonly size_bytes: number;
  readonly installed_bytes: number;
  /**
   * Whether the catalog names a remote source for every member. A `local`
   * origin entry (a controlled build shipped as an offline package) has none,
   * so it can never be downloaded; the row must not offer the action.
   */
  readonly downloadable: boolean;
  readonly license: ModelLicense | null;
  /** `null` when no install operation or receipt exists. */
  readonly install: InstallSnapshot | null;
  readonly runtime: RuntimeSnapshot | null;
  /** The first pinned weights URL; `null` when this build pins no source. */
  readonly download_url: string | null;
  /** Why this build cannot fetch the entry, or `null` when it can. */
  readonly download_blocked: "offline_package" | "runtime_missing" | null;
  /**
   * Whether the local runtime can execute this entry: a translate-role GGUF.
   * An OCR, ASR or ONNX model is installed for another stage and must never
   * offer a load button llama-server cannot honour.
   */
  readonly loadable: boolean;
}

export interface ModelCapabilities {
  /** A supported llama-server was found under the configured model root. */
  readonly runtime: boolean;
  /** Native GGUF picker is delivered. */
  readonly import: boolean;
  /**
   * The pinned llama.cpp release for this platform. The installer no longer
   * bundles the runtime, so the settings show this as a clickable download
   * link; `null` on a platform with no matching release asset.
   */
  readonly runtime_download_url: string | null;
}

export interface ModelList {
  readonly items: readonly ModelEntry[];
  readonly capabilities: ModelCapabilities;
}

export type UiState =
  | "not_downloaded"
  | "downloading"
  | "verifying"
  | "ready"
  | "running"
  | "failed";

export const UI_STATE_LABEL: Readonly<Record<UiState, string>> = {
  not_downloaded: "未下载",
  downloading: "下载中",
  verifying: "校验中",
  ready: "就绪",
  running: "运行中",
  failed: "失败",
};

export type ModelAction =
  | "download"
  | "pause"
  | "resume"
  | "cancel"
  | "retry"
  | "remove"
  | "accept_license"
  | "open_system_settings"
  | "refresh"
  | "load"
  | "unload";

export const ACTION_LABEL: Readonly<Record<ModelAction, string>> = {
  download: "下载",
  pause: "暂停",
  resume: "继续",
  cancel: "取消",
  retry: "重新获取",
  remove: "删除",
  accept_license: "阅读并接受许可",
  open_system_settings: "打开系统设置",
  refresh: "重新检测",
  load: "加载",
  unload: "卸载",
};
