/**
 * User-facing text for the frozen `message_key` vocabulary.
 *
 * The Job layer stores a stable key (`stage.engine_transport`), never display
 * copy. The UI must translate it or a failure reads as a wire name. Unknown
 * keys fall back to the key itself, which stays diagnosable; an empty key falls
 * back to the error code.
 */

const MESSAGE_TEXT: Readonly<Record<string, string>> = {
  "stage.engine_transport": "引擎通信失败",
  "stage.engine_timeout": "引擎响应超时",
  "stage.engine_failed": "引擎执行失败",
  "stage.translation_failed": "翻译失败",
  "stage.translation_missing": "翻译结果缺失",
  "stage.invalid_output": "引擎返回了无效结果",
  "stage.invalid_request": "请求参数无效",
  "stage.cancelled": "已取消",
  "stage.mismatch": "任务状态不一致",
  "stage.payload": "任务载荷无效",
  "stage.local_runtime_missing": "本地运行组件缺失",
  "stage.page_manifest_unavailable": "页面内容不可用",
  "stage.web_manifest_unavailable": "网页内容不可用",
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
  "error.model_unavailable": "模型不可用",
  "error.engine_unavailable": "引擎不可用",
  "error.cloud_request_failed": "模型请求失败",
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
