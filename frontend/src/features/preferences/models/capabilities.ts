/**
 * Feature → model capability checklist for Preferences → 模型与运行.
 *
 * The matrix is derived from catalog `role` + `dependencies` on each list
 * row (not a second hand-maintained id table). Feature labels and preferred
 * install order are the only product copy layered on top.
 */

import { projectUiState } from "./projection";
import type { ModelEntry, ModelRole } from "./types";

export type CapabilityStatus = "ready" | "partial" | "missing";

export type RequirementStatus =
  | "ready"
  | "missing"
  | "optional_missing"
  | "blocked"
  | "external";

export interface CapabilityRequirement {
  readonly id: string;
  readonly kind: "model" | "system";
  readonly label: string;
  readonly status: RequirementStatus;
  readonly optional: boolean;
  /** Catalog id to install / focus when this requirement is actionable. */
  readonly installCatalogId: string | null;
}

export interface FeatureCapability {
  readonly id: string;
  readonly title: string;
  readonly detail: string;
  readonly status: CapabilityStatus;
  readonly requirements: readonly CapabilityRequirement[];
  /** First actionable missing required model for a one-click install CTA. */
  readonly installCatalogId: string | null;
}

const TRANSLATE_PREF = ["qwen3-4b-q4_k_m", "qwen3-8b-q4_k_m", "qwen3-8b-q4_k_s", "qwen3-8b-iq4_xs"];
const ASR_PREF = ["sensevoice-small-int8", "whisper-turbo-ct2", "whisper-turbo-ggml"];
const OCR_PREF = ["rapidocr-ppocrv5-onnx"];
const DETECT_PREF = ["comic-text-detector-onnx"];
const INPAINT_PREF = ["lama-onnx"];
const OPTIONAL_TRANSLATE = new Set(["hunyuan-mt-7b-q4_k_m"]);

function isReady(entry: ModelEntry): boolean {
  const state = projectUiState(entry);
  return state === "ready" || state === "running";
}

function byId(entries: readonly ModelEntry[]): Map<string, ModelEntry> {
  return new Map(entries.map((entry) => [entry.catalog_id, entry]));
}

function ofRole(entries: readonly ModelEntry[], role: ModelRole): ModelEntry[] {
  return entries.filter((entry) => entry.role === role);
}

/** Catalog ids that appear only as someone else's dependency (e.g. Silero VAD). */
function auxiliaryIds(entries: readonly ModelEntry[]): Set<string> {
  const ids = new Set<string>();
  for (const entry of entries) {
    for (const dependency of entry.dependencies) ids.add(dependency);
  }
  return ids;
}

function prefer(entries: readonly ModelEntry[], order: readonly string[]): ModelEntry[] {
  const rank = new Map(order.map((id, index) => [id, index]));
  return [...entries].sort((left, right) => {
    const leftRank = rank.get(left.catalog_id) ?? order.length;
    const rightRank = rank.get(right.catalog_id) ?? order.length;
    if (leftRank !== rightRank) return leftRank - rightRank;
    return left.catalog_id.localeCompare(right.catalog_id);
  });
}

function modelRequirement(
  entry: ModelEntry,
  options: { optional?: boolean; label?: string } = {},
): CapabilityRequirement {
  const optional = options.optional === true;
  const ready = isReady(entry);
  let status: RequirementStatus;
  if (ready) status = "ready";
  else if (entry.download_blocked !== null) status = "blocked";
  else if (optional) status = "optional_missing";
  else status = "missing";
  return {
    id: entry.catalog_id,
    kind: "model",
    label: options.label ?? `${entry.name}（${entry.catalog_id}）`,
    status,
    optional,
    installCatalogId: ready || entry.download_blocked !== null ? null : entry.catalog_id,
  };
}

function firstInstallId(requirements: readonly CapabilityRequirement[]): string | null {
  for (const requirement of requirements) {
    if (requirement.optional) continue;
    if (requirement.status !== "missing" && requirement.status !== "blocked") continue;
    if (requirement.installCatalogId !== null) return requirement.installCatalogId;
  }
  for (const requirement of requirements) {
    if (requirement.optional) continue;
    if (requirement.status === "missing" && requirement.installCatalogId !== null) {
      return requirement.installCatalogId;
    }
  }
  return null;
}

function summarize(requirements: readonly CapabilityRequirement[]): CapabilityStatus {
  const required = requirements.filter((requirement) => !requirement.optional);
  if (required.length === 0) return "ready";
  if (required.every((requirement) => requirement.status === "ready")) return "ready";
  if (required.some((requirement) => requirement.status === "ready")) return "partial";
  return "missing";
}

function translateFeature(entries: readonly ModelEntry[]): FeatureCapability {
  const all = prefer(ofRole(entries, "translate"), [...TRANSLATE_PREF, ...OPTIONAL_TRANSLATE]);
  const recommended = all.filter((entry) => !OPTIONAL_TRANSLATE.has(entry.catalog_id));
  const optional = all.filter((entry) => OPTIONAL_TRANSLATE.has(entry.catalog_id));
  const anyReady = recommended.some(isReady) || optional.some(isReady);
  const requirements: CapabilityRequirement[] = [];
  if (recommended.length > 0) {
    const pick = recommended.find(isReady) ?? recommended[0]!;
    requirements.push(modelRequirement(pick, { label: `翻译模型 · ${pick.name}` }));
    // When the picked recommended model is ready, do not list every other Qwen
    // as missing; the feature only needs one.
    if (!isReady(pick)) {
      for (const alt of recommended.slice(1, 3)) {
        requirements.push(
          modelRequirement(alt, {
            optional: true,
            label: `备选 · ${alt.name}`,
          }),
        );
      }
    }
  }
  for (const entry of optional) {
    requirements.push(
      modelRequirement(entry, {
        optional: true,
        label: `可选 · ${entry.name}（需许可）`,
      }),
    );
  }
  // If any translate is ready, mark the primary requirement ready even when we
  // listed a different recommended id that is still missing.
  if (anyReady && requirements[0] && requirements[0].status !== "ready") {
    const readyEntry = [...recommended, ...optional].find(isReady);
    if (readyEntry !== undefined) {
      requirements[0] = modelRequirement(readyEntry, { label: `翻译模型 · ${readyEntry.name}` });
    }
  }
  const status = anyReady ? "ready" : summarize(requirements);
  return {
    id: "translate",
    title: "文本翻译",
    detail: "本地翻译至少需要一个 translate 角色模型；也可在「提供方」里配置云端。",
    status,
    requirements,
    installCatalogId: status === "ready" ? null : firstInstallId(requirements),
  };
}

function speechFeature(entries: readonly ModelEntry[]): FeatureCapability {
  const index = byId(entries);
  const auxiliary = auxiliaryIds(entries);
  const primaries = prefer(
    ofRole(entries, "asr").filter((entry) => !auxiliary.has(entry.catalog_id)),
    ASR_PREF,
  );
  const requirements: CapabilityRequirement[] = [];
  let stackReady = false;
  const preferred = primaries[0] ?? null;
  if (preferred !== null) {
    stackReady = primaries.some((primary) => {
      const deps = primary.dependencies.map((id) => index.get(id)).filter(Boolean) as ModelEntry[];
      return isReady(primary) && deps.every(isReady);
    });
    if (stackReady) {
      const readyPrimary =
        primaries.find((primary) => {
          const deps = primary.dependencies.map((id) => index.get(id)).filter(Boolean) as ModelEntry[];
          return isReady(primary) && deps.every(isReady);
        }) ?? preferred;
      requirements.push(modelRequirement(readyPrimary, { label: `语音识别 · ${readyPrimary.name}` }));
      for (const dependencyId of readyPrimary.dependencies) {
        const dependency = index.get(dependencyId);
        if (dependency !== undefined) {
          requirements.push(
            modelRequirement(dependency, { label: `语音检测 · ${dependency.name}` }),
          );
        }
      }
    } else {
      requirements.push(modelRequirement(preferred, { label: `语音识别 · ${preferred.name}` }));
      for (const dependencyId of preferred.dependencies) {
        const dependency = index.get(dependencyId);
        if (dependency !== undefined) {
          requirements.push(
            modelRequirement(dependency, { label: `语音检测 · ${dependency.name}` }),
          );
        }
      }
      for (const alt of primaries.slice(1, 3)) {
        requirements.push(
          modelRequirement(alt, {
            optional: true,
            label: `备选识别 · ${alt.name}`,
          }),
        );
      }
    }
  }
  requirements.push({
    id: "ffmpeg",
    kind: "system",
    label: "系统 FFmpeg / ffprobe",
    status: "external",
    optional: false,
    installCatalogId: null,
  });
  const modelReqs = requirements.filter((requirement) => requirement.kind === "model");
  const status: CapabilityStatus = stackReady
    ? "ready"
    : modelReqs.some((requirement) => requirement.status === "ready")
      ? "partial"
      : "missing";
  return {
    id: "speech_asr",
    title: "语音识别（音频 / 视频 / 链接）",
    detail:
      "需要一套 ASR + 其依赖的 VAD。视频和非 WAV 音频还要系统自备 FFmpeg（应用不打包）。推荐 SenseVoice。",
    status,
    requirements,
    installCatalogId: status === "ready" ? null : firstInstallId(requirements),
  };
}

function imageFeature(entries: readonly ModelEntry[]): FeatureCapability {
  const detects = prefer(ofRole(entries, "detect"), DETECT_PREF);
  const ocrs = prefer(
    ofRole(entries, "ocr").filter((entry) => entry.download_blocked !== "runtime_missing"),
    OCR_PREF,
  );
  const inpaints = prefer(ofRole(entries, "inpaint"), INPAINT_PREF);
  const detectReady = detects.find(isReady) ?? detects[0] ?? null;
  const ocrReady = ocrs.find(isReady) ?? ocrs[0] ?? null;
  const requirements: CapabilityRequirement[] = [];
  if (detectReady !== null) {
    requirements.push(modelRequirement(detectReady, { label: `文字检测 · ${detectReady.name}` }));
  }
  if (ocrReady !== null) {
    requirements.push(modelRequirement(ocrReady, { label: `文字识别 · ${ocrReady.name}` }));
  }
  for (const entry of ocrs) {
    if (ocrReady !== null && entry.catalog_id === ocrReady.catalog_id) continue;
    requirements.push(
      modelRequirement(entry, {
        optional: true,
        label: `备选 OCR · ${entry.name}`,
      }),
    );
  }
  for (const entry of inpaints) {
    requirements.push(
      modelRequirement(entry, {
        optional: true,
        label: `可选修复 · ${entry.name}`,
      }),
    );
  }
  const requiredReady =
    detects.some(isReady) && ocrs.some(isReady);
  const status: CapabilityStatus = requiredReady
    ? "ready"
    : detects.some(isReady) || ocrs.some(isReady)
      ? "partial"
      : "missing";
  return {
    id: "image_ocr",
    title: "图片 / 漫画 OCR",
    detail: "需要文字检测和识别模型。修复复杂背景时会按需安装 LaMA。",
    status,
    requirements,
    installCatalogId: status === "ready" ? null : firstInstallId(requirements),
  };
}

/** Build the onboarding checklist from the live models_list projection. */
export function projectCapabilities(entries: readonly ModelEntry[]): FeatureCapability[] {
  if (entries.length === 0) return [];
  return [translateFeature(entries), speechFeature(entries), imageFeature(entries)];
}

export const CAPABILITY_STATUS_LABEL: Readonly<Record<CapabilityStatus, string>> = {
  ready: "已就绪",
  partial: "缺一部分",
  missing: "未安装",
};

export const REQUIREMENT_STATUS_LABEL: Readonly<Record<RequirementStatus, string>> = {
  ready: "已安装",
  missing: "缺少",
  optional_missing: "未装（可选）",
  blocked: "需离线包",
  external: "系统组件",
};

export const CAPABILITY_INTRO =
  "功能要靠对应模型才能跑。上面按翻译 / 语音 / OCR 列了缺什么；点「安装所需模型」或到下方列表下载。";
