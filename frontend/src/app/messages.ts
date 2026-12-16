/**
 * User-facing text for the frozen `message_key` vocabulary.
 *
 * The Job layer stores a stable key (`stage.engine_transport`), never display
 * copy. The UI must translate it or a failure reads as a wire name. Unknown
 * keys fall back to the key itself, which stays diagnosable; an empty key falls
 * back to the error code.
 */

import { IpcCallError } from "../ipc/envelope";

const MESSAGE_TEXT: Readonly<Record<string, string>> = {
  "stage.engine_transport": "引擎通信失败",
  "stage.engine_timeout": "引擎响应超时",
  "stage.engine_failed": "引擎执行失败",
  "stage.engine_not_ready": "引擎尚未就绪",
  "stage.dependency_missing": "缺少运行依赖",
  "stage.translation_failed": "翻译失败",
  "stage.translation_missing": "翻译结果缺失",
  "stage.invalid_output": "引擎返回了无效结果",
  "stage.invalid_request": "请求参数无效",
  "stage.cancelled": "已取消",
  "stage.mismatch": "任务状态不一致",
  "stage.payload": "任务载荷无效",
  "stage.local_runtime_missing": "本地运行组件缺失",
  "error.queue_full": "本地任务队列已满，请稍后继续任务",
  "stage.page_manifest_unavailable": "页面内容不可用",
  "stage.web_manifest_unavailable": "网页内容不可用",
  "stage.web_url_invalid": "链接无效，请粘贴公开的 http(s) 链接",
  "stage.web_query_not_durable": "链接包含查询参数，请粘贴不含 ? 的网页地址",
  "stage.web_fragment_not_durable": "链接包含 # 片段，请粘贴不含 # 的网页地址",
  "stage.web_host_unresolved": "无法解析链接的主机名，请检查网络后重试",
  "stage.web_private_target": "链接指向本机或内网地址，无法访问",
  "stage.missing_ffmpeg": "缺少 FFmpeg（组件：ffmpeg）。请安装后重试（Windows：winget install Gyan.FFmpeg；macOS：brew install ffmpeg）",
  "stage.missing_ffprobe": "缺少 FFmpeg（组件：ffprobe）。请安装后重试（Windows：winget install Gyan.FFmpeg；macOS：brew install ffmpeg）",
  "stage.missing_runtime_faster_whisper": "缺少 faster-whisper 运行时。当前安装包无法用 Whisper 做自动语种；请改用中文源语言，或在设置中安装 SenseVoice",
  "stage.missing_runtime_sherpa_onnx": "缺少 sherpa-onnx 运行时，无法进行语音识别",
  "stage.missing_runtime_whisper_cli": "缺少 whisper-cli 运行时，无法使用 ggml Whisper",
  "stage.missing_runtime": "缺少语音识别运行时组件，请检查安装包或改用其他模型",
  "stage.missing_silero_vad_onnx": "缺少模型 silero-vad-onnx（语音检测）。请在设置 → 模型与运行 中安装",
  "stage.missing_silero_vad_ggml": "缺少模型 silero-vad-ggml（语音检测）。请在设置 → 模型与运行 中安装",
  "stage.missing_sensevoice": "缺少模型 sensevoice-small-int8（语音识别）。请在设置 → 模型与运行 中安装",
  "stage.missing_whisper_turbo_ct2": "缺少模型 whisper-turbo-ct2（语音识别）。请在设置 → 模型与运行 中安装",
  "stage.missing_whisper_turbo_ggml": "缺少模型 whisper-turbo-ggml（语音识别）。请在设置 → 模型与运行 中安装",
  "stage.missing_model": "缺少所需模型，请在设置 → 模型与运行 中安装",
  "stage.video_login_required": "该链接需要登录或观看权限。译界不会代你登录，请用有权限的账号打开原网页确认。",
  "stage.video_region_restricted": "该内容在当前地区不可用。译界不会绕过地域限制，请改用本地媒体或字幕。",
  "stage.video_permission_denied": "没有读取浏览器会话的权限。请在系统设置中授权，或改用一次性 cookies.txt 导入。",
  "stage.video_ytdlp_outdated": "内置解析器与该网站不兼容，请安装较新的译界版本后重试。",
  "stage.video_disk_full": "临时磁盘空间不足，任务已停止并清理临时下载。请释放空间后重试。",
  "stage.video_cookie_unavailable": "浏览器会话无法安全读取。请完整退出浏览器后重新读取。",
  "stage.video_cookie_file_invalid": "cookies.txt 格式无效，或文件中没有该站点的登录态。",
  "stage.video_browser_unavailable": "所选浏览器不可读取，请选择受支持的会话来源或导入 cookies.txt。",
  "stage.video_not_single_media": "只接受一个已结束的视频链接，不支持合集、频道或直播。",
  "stage.video_no_audio": "没有可用字幕或独立音频，无法继续转写。请导入本地媒体或字幕。",
  "stage.video_hardsub_region_invalid": "这一区域没有识别到字幕，请重新框选或改用音频转写。",
  "video.region_invalid": "硬字幕区域无效，请调整边界。",
  "video.region_write_failed": "无法保存硬字幕区域，请检查可用空间。",
  "stage.video_media_too_large": "该媒体超过单条处理上限，请导入裁剪后的本地文件。",
  "stage.video_rate_limited": "站点暂时限制请求，请至少等待 60 秒后再试。",
  "stage.video_network_unavailable": "连接未完成，当前任务已停止。请检查网络后重试。",
  "stage.video_asr_failed": "本地转写未完成，没有发送到云端。请检查本地模型后重试。",
  "stage.video_cleanup_failed": "临时文件清理未完成，请关闭占用文件的程序后重试清理。",
  "stage.video_extraction_failed": "此链接暂时无法解析，请改用本地媒体或字幕。",
  "stage.pdf_manifest_unavailable": "PDF 内容不可用",
  "stage.pdf_manifest_io": "PDF 内容读取失败",
  "stage.pdf_manifest_malformed": "PDF 内容格式错误",
  "pipeline.busy": "已有任务在运行",
  "pipeline.closed": "流水线已关闭",
  "pipeline.not_implemented": "该模式尚未实现",
  "pipeline.registry_invalid": "流水线配置无效",
  "pipeline.unsupported": "不支持的任务类型",
  "error.source_unavailable": "源文件不可用",
  "error.provider_disabled": "未配置可用的模型服务",
  "provider.cloud_disabled": "云端翻译已关闭。请在设置中选择服务并开启云端，或安装本地模型。",
  "error.provider_unselected": "尚未选择翻译服务，请在设置中选择云端服务或本地模型",
  "error.model_unavailable": "模型不可用",
  "error.engine_unavailable": "引擎不可用",
  "error.cloud_request_failed": "模型请求失败",
  "error.cloud_timeout": "翻译服务响应超时，请稍后重试",
  "error.cloud_connection_refused": "连接被拒绝，请检查网络或代理后重试",
  "error.cloud_dns": "无法解析服务地址，请检查网络后重试",
  "error.cloud_network": "网络连接中断，请检查网络后重试",
  "error.cloud_http_status": "翻译服务返回 HTTP 错误，请检查服务地址和用量限制",
  "error.cloud_bad_response": "翻译服务返回了无法解析的结果",
  "input_ref.video": "视频链接无效，请粘贴以 http(s):// 开头的视频链接",
  "input_ref.web": "网页链接无效，请粘贴以 http(s):// 开头的网页链接",
  "input_ref.unsupported": "不支持的任务输入类型",
  "image.format": "这张图片无法解码，可能文件损坏或格式不受支持。请换一张 PNG、JPEG、WebP、GIF、BMP、TIFF 或 AVIF 图片。",
  "image.heic_unsupported": "当前平台不能转换 HEIC/HEIF 图片。请先将图片转换为 PNG 或 JPEG，再重新选择。",
  "image.not_image": "该链接返回的不是图片。请改用「链接」模式处理网页。",
  "image.media_link": "该链接返回音频或视频。请改用「视频」模式。",
  "image.size": "图片超过 64 MB，请缩小图片后重试。",
  "image_path": "请使用可公开访问的 HTTP 或 HTTPS 链接。",
  "image.paste_rejected": "图片格式不受支持或文件过大",
  "stage.image_inference_failed": "本地文字检测失败。请在设置中检查文字检测模型，或将图片分成几部分再翻译。",
  "error.provider_missing_secret": "该服务需要 API 密钥，请在设置中填写",
  "error.cloud_credential_rejected": "API 密钥无效或已过期，请在设置中更新",
  "error.invalid_argument": "请求参数无效",
  "error.internal": "内部错误",
  "error.local_inference_failed": "本地推理失败",
  "error.not_found": "内容不存在",
  "error.revision_conflict": "内容已被修改",
  "error.worker_spawn": "引擎启动失败",
  "error.workspace_unavailable": "工作目录不可用",
  "error.storage_error": "存储不可用",
  "error.storage_full": "存储空间不足",
  "error.storage_stopped": "存储已停止",
  "error.cancelled": "已取消",
  "error.cursor_stale": "数据已过期",
  "error.database_too_new": "数据库版本过新",
  "error.no_audio_track": "没有音轨",
  "error.ocr_empty": "未识别到文字",
  "error.web_empty": "未提取到正文",
  "error.host_unavailable": "本机服务未就绪，请在启动器中查看原因并重试。",
  "startup.engine_missing": "找不到本机引擎，请检查安装是否完整。",
  "startup.resources_missing": "引擎缺少运行文件，请重新安装 Transly。",
  "startup.manifest_invalid": "无法读取安装清单，请重新安装 Transly。",
  "startup.protocol_mismatch": "引擎与应用版本不匹配，请安装同一版本。",
  "startup.unsupported": "此安装包不支持当前系统或处理器。",
  "startup.engine_timeout": "引擎启动超时，请稍后重试。",
  "startup.engine_spawn": "无法启动引擎，请检查运行权限后重试。",
  "startup.engine_exited": "引擎在连接完成前退出，请检查安装是否完整。",
  "startup.host_open": "无法打开本机工作区，请检查数据目录的读写权限。",
  "error.logs_unavailable": "日志暂不可用，请重启 Transly 后重试。",
  "error.window_open": "无法打开窗口",
  "error.window_missing": "窗口不存在，请重新打开",
  "error.window_position": "无法保存窗口位置",
  "error.menu_unavailable": "无法打开菜单",
  "error.ball_position": "无法保存悬浮球位置",
  "error.model_service_unavailable": "模型服务未就绪",
  "error.model_operation": "模型操作失败",
  "error.srt_file_type": "只支持 .srt 文件",
  "error.srt_file_unreadable": "无法读取这个 SRT 文件",
  "error.srt_file_too_large": "SRT 文件超过 8 MB",
  "error.srt_file_encoding": "SRT 需要 UTF-8 编码",
  "command.unknown": "无法识别的命令",
  "command.arguments": "命令参数无效",
  "command.invalid_arguments": "请求参数无效",
  "command.serialize": "结果序列化失败",
  "job.source_reacquire_required": "该任务需要重新导入链接后才能继续",
  "speech_bar.open_failed": "字幕条打开失败",
  "speech_bar.close_failed": "字幕条关闭失败",
  "speech_bar.region_open_failed": "无法打开字幕区域选择",
  "speech_bar.window_missing": "字幕条窗口不存在",
  "speech_bar.resize_failed": "字幕条调整大小失败",
  "speech_bar.position_failed": "无法保存字幕条位置",
  "speech_bar.srt_parse_failed": "字幕格式错误",
  "speech_bar.no_cues": "没有可播放的字幕",
  "speech_bar.no_session": "没有正在运行的字幕会话",
  "speech_bar.bad_nudge": "字幕时间调整超出范围",
  "speech_bar.region_required": "请先选择字幕区域",
  "speech_bar.calibration_unsupported": "当前屏幕不支持字幕校准",
  "speech_bar.calibration_denied": "没有屏幕录制权限，无法校准",
  "speech_bar.calibration_off": "字幕校准已关闭",
  "capture.permission_denied": "没有捕获权限，请在系统设置中允许相应权限。",
  "capture.hotkey_conflict": "快捷键已被占用，请更改快捷键或使用托盘菜单。",
  "capture.cancelled": "已取消屏幕捕获。",
  "capture.selection_unavailable": "无法读取当前选区，请手动复制文本或选择截图区域。",
  "capture.clipboard_changed": "剪贴板已被其他应用更改，未覆盖新的内容。",
  "capture.protected_content": "所选内容受系统保护，无法捕获。",
  "capture.unsupported": "当前系统不支持此捕获功能。",
  "capture.internal": "捕获失败，请重试。",
  "quick_result.unknown_kind": "不支持此快速翻译方式。",
  "quick_result.consent_required": "请先明确允许读取剪贴板。",
  "quick_result.text_required": "请输入要翻译的文本。",
  "quick_result.region_required": "请先拖拽框选要翻译的屏幕区域。",
  "quick_result.ocr_invalid_output": "文字识别返回了无效结果。",
  "quick_result.workspace_missing": "临时识别工作区不可用，请重试。",
  "quick_result.ocr_result_missing": "未能读取文字识别结果，请重试。",
  "quick_result.ocr_result_invalid": "文字识别结果格式无效。",
  "quick_result.ocr_empty": "所选区域没有识别到文字，请重新框选。",
  "speech_bar.capture_failed": "屏幕捕获失败",
  "update.token_missing": "尚未配置只读令牌，更新检查不会运行。",
  "update.token_empty": "令牌不能为空。",
  "update.token_invalid": "令牌无权读取 Releases，请确认它有本仓库的 Contents: Read。",
  "update.no_release": "仓库还没有已发布的版本。",
  "update.network": "网络不可用，稍后重试。",
  "update.token_store": "系统凭据不可用，配置文件也写不进去，令牌没有保存。",
  "update.check_failed": "检查失败，稍后重试。",
  "update.browser_unavailable": "无法打开浏览器，请手动访问 Releases 页面。",
  "update.no_update": "已是最新版本，无需更新。",
  "update.asset_missing": "这个版本没有当前平台的安装包。",
  "update.download_failed": "下载失败，稍后重试。",
  "update.incompatible_package": "新版本与当前数据不兼容，已停止更新。",
  "update.backup_failed": "更新前的本地备份失败，已停止更新。",
  "update.running_jobs": "还有任务在运行，等它们结束后再更新。",
  "update.install_unsupported": "当前运行方式不支持应用内更新，请从 Releases 页面手动替换。",
  "update.install_permission": "没有写入安装目录的权限，请把 Transly 移到「应用程序」后重试，或从 Releases 页面手动替换。",
  "update.translocated": "Transly 正从「下载」里的只读副本运行，应用内更新无法替换它。请把 Transly.app 移到「应用程序」后重新打开再更新，或从 Releases 页面手动下载。",
  "update.install_failed": "无法启动安装程序，请重试。",
};

/** Display copy for one `Job.error`; never returns an empty string. */
export function messageText(messageKey: string, code: string): string {
  const text = MESSAGE_TEXT[messageKey];
  if (text !== undefined) return text;
  // A missing model is the common screen/OCR and speech failure; the generic
  // engine key does not tell the user what to do.
  if (code === "MODEL_UNAVAILABLE") return "模型不可用，请在设置中安装模型";
  return messageKey === "" ? code : messageKey;
}

/** Media binaries the package audit forbids: the user installs them. */
const EXTERNAL_BINARIES: ReadonlySet<string> = new Set(["ffmpeg", "ffprobe"]);

/**
 * Inference runtimes the bundle ships. Their absence means the install is
 * damaged, so a reinstall is the correct repair.
 */
const SHIPPED_RUNTIMES: ReadonlySet<string> = new Set([
  "onnxruntime",
  "sherpa-onnx",
  "sherpa_onnx",
]);

/**
 * Runtime packages and binaries this build cannot ship (#71): the model
 * variants that need them are not offered, and no reinstall adds them.
 */
const UNSHIPPED_RUNTIMES: ReadonlySet<string> = new Set([
  "ctranslate2",
  "torch",
  "transformers",
  "faster-whisper",
  "whisper-cli",
]);

/**
 * Install guidance for a stage's missing dependency.
 *
 * The release bundle ships no media binary: the package audit rejects FFmpeg
 * and GPL media libraries, so the absent `ffprobe`/`ffmpeg` is an install the
 * user performs. The hint names both installers rather than assuming the host
 * OS. A runtime the bundle ships is a broken install and a reinstall repairs
 * it; a runtime it cannot ship is unavailable in this build and a reinstall
 * cannot add it. Only a model id gets the model-manager path.
 */
export function dependencyHint(component: string): string {
  if (EXTERNAL_BINARIES.has(component)) {
    return "缺少 FFmpeg（含 ffprobe）。macOS 可运行 brew install ffmpeg，Windows 可运行 winget install Gyan.FFmpeg，安装后重新运行任务。";
  }
  if (SHIPPED_RUNTIMES.has(component)) {
    return `缺少推理运行时 ${component}。本版本随包提供该运行时，缺失说明安装已损坏，请重新安装应用。`;
  }
  if (UNSHIPPED_RUNTIMES.has(component)) {
    return `缺少推理运行时 ${component}。本版本未随包提供，重新安装也不会补上；请改用可用的模型或云端服务。`;
  }
  return `缺少模型权重 ${component}。请先在「模型管理」中安装，再重新运行任务。`;
}

/** Whether a dependency component names a model the model manager installs. */
export function isModelComponent(component: string): boolean {
  return (
    !EXTERNAL_BINARIES.has(component) &&
    !SHIPPED_RUNTIMES.has(component) &&
    !UNSHIPPED_RUNTIMES.has(component)
  );
}

/** Display copy for a rejected IPC call, with a view-owned fallback. */
export function errorText(reason: unknown, fallback: string): string {
  if (reason instanceof IpcCallError) {
    const text = messageText(reason.messageKey, String(reason.code));
    // Rust names the failed checks in `detail`; without it the user and the
    // bug report only ever see the same generic sentence.
    return reason.detail === undefined || reason.detail === ""
      ? text
      : `${text}（${reason.detail}）`;
  }
  return fallback;
}
