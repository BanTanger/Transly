/**
 * Remedy table for the error domains the preferences surface owns
 * (`docs/design/16-model-manager.md` §11, P25).
 *
 * A failure becomes product copy plus executable actions. The raw code, the
 * raw exception and any value from the failure never reach the DOM: the table
 * is static, so a path, a token or an input string cannot leak through a
 * reason line. Every entry carries at least one action; a dead end would be a
 * toast in disguise.
 */

export type PrivacyPane = "screen" | "accessibility" | "microphone" | "input";

export type RemedyAction =
  | { readonly kind: "install"; readonly label: string }
  | { readonly kind: "import"; readonly label: string }
  | { readonly kind: "download"; readonly label: string }
  | { readonly kind: "resume"; readonly label: string }
  | { readonly kind: "retry"; readonly label: string }
  | { readonly kind: "accept_license"; readonly label: string }
  | { readonly kind: "open_system_settings"; readonly pane: PrivacyPane; readonly label: string }
  | { readonly kind: "refresh"; readonly label: string };

export interface Remedy {
  readonly title: string;
  readonly detail: string;
  readonly actions: readonly RemedyAction[];
}

/** Empty list is not an error code but the same kind of dead end. */
export const EMPTY_LIST = "EMPTY_LIST";

const REFRESH: RemedyAction = { kind: "refresh", label: "重新检测" };

const TABLE: Readonly<Record<string, Remedy>> = {
  DEPENDENCY_MISSING: {
    title: "依赖模型未安装",
    detail: "这一项要等它依赖的模型安装完成。先安装列表里点名的依赖，再回到这一项。",
    actions: [REFRESH],
  },
  MODEL_MISSING: {
    title: "模型文件缺失",
    detail: "安装记录还在，但权重文件已不在。重新下载即可继续。",
    actions: [{ kind: "download", label: "重新下载" }, REFRESH],
  },
  MODEL_SERVICE_UNAVAILABLE: {
    title: "模型服务未连接",
    detail: "本地模型服务没有启动。点「重新检测」重试；仍失败时重启 Transly 再试。",
    actions: [REFRESH],
  },
  MODEL_UNAVAILABLE: {
    title: "本地模型不可用",
    detail: "当前没有可加载的本地模型。先安装一个内置模型。",
    actions: [{ kind: "download", label: "下载模型" }, REFRESH],
  },
  MODEL_OPERATION_FAILED: {
    title: "操作未完成",
    detail: "这次操作被模型服务拒绝，本地文件没有改动。重新检测后再试。",
    actions: [REFRESH],
  },
  MODEL_CORRUPT: {
    title: "模型文件损坏",
    detail: "校验未通过。重新获取损坏的分片后会自动完整校验。",
    actions: [{ kind: "retry", label: "重新获取" }, REFRESH],
  },
  CHECKSUM_MISMATCH: {
    title: "校验不通过",
    detail: "下载的分片与清单不一致，已隔离。换可信来源重新获取该分片。",
    actions: [{ kind: "retry", label: "重新获取" }, REFRESH],
  },
  INCOMPLETE_SHARDS: {
    title: "分片不完整",
    detail: "还缺分片文件。补齐同一版本的全部分片后再导入。",
    actions: [REFRESH],
  },
  NETWORK_OFFLINE: {
    title: "网络不可用",
    detail: "已保留已下载的部分。联网后继续，不会转用镜像或云端。",
    actions: [{ kind: "resume", label: "继续" }, REFRESH],
  },
  NETWORK_RETRY_EXHAUSTED: {
    title: "下载多次失败",
    detail: "已保留已下载的部分。检查网络或代理后继续。",
    actions: [{ kind: "resume", label: "继续" }, REFRESH],
  },
  SOURCE_UNAUTHORIZED: {
    title: "来源不可访问",
    detail: "当前来源拒绝访问，已停止重试。换一个允许的来源。",
    actions: [REFRESH],
  },
  SOURCE_NOT_FOUND: {
    title: "来源不存在",
    detail: "清单里的文件不在该来源。换一个来源或更新应用后重试。",
    actions: [REFRESH],
  },
  LICENSE_REQUIRED: {
    title: "需要先接受许可",
    detail: "阅读模型许可并声明适用范围后才能启用。",
    actions: [{ kind: "accept_license", label: "阅读并接受" }],
  },
  LICENSE_RESTRICTED: {
    title: "许可地域不适用",
    detail: "该模型在受限地域不提供启用。请选择 Qwen3 或其他可用模型。",
    actions: [REFRESH],
  },
  PERMISSION_DENIED: {
    title: "系统权限被拒绝",
    detail: "在系统设置的隐私与安全性中允许 Transly，然后回到这里重试。",
    actions: [
      { kind: "open_system_settings", pane: "screen", label: "打开系统设置" },
      REFRESH,
    ],
  },
  PATH_DENIED: {
    title: "目录不可写",
    detail: "模型目录无法写入。换个可写目录，或先释放空间。",
    actions: [
      { kind: "open_system_settings", pane: "screen", label: "打开系统设置" },
      REFRESH,
    ],
  },
  DISK_FULL: {
    title: "磁盘空间不足",
    detail: "已保留同步完成的部品。清理未完成或隔离文件后继续。",
    actions: [REFRESH],
  },
  INVALID_ARGUMENT: {
    title: "设置未通过校验",
    detail: "该值不被接受，已保留修改前的设置。修正后自动生效。",
    actions: [{ kind: "refresh", label: "重新读取" }],
  },
  [EMPTY_LIST]: {
    title: "还没有可用的模型",
    detail: "翻译、语音、图片 OCR 各需要不同模型。下载一个内置模型，或导入 GGUF，再回到这里看能力清单。",
    actions: [
      { kind: "install", label: "下载内置模型" },
      { kind: "import", label: "导入 GGUF" },
      REFRESH,
    ],
  },
};

const FALLBACK: Remedy = {
  title: "操作未完成",
  detail: "可以重试；失败原因不会显示原始异常。",
  actions: [{ kind: "refresh", label: "重新读取" }],
};

/** Lookup by code. Unknown codes share the safe fallback, never the message. */
export function remedyFor(code: string | null | undefined): Remedy {
  if (code === null || code === undefined) return FALLBACK;
  return TABLE[code] ?? FALLBACK;
}

/** Whether a code is a blocking failure that must stay visible inline. */
export function isBlocking(code: string | null | undefined): boolean {
  return code !== null && code !== undefined && code.length > 0;
}
