/** Native dialogs and paste use direct commands. Job calls share the checked transport. */

import { linkTargetOf, previewTarget, type UrlTarget } from "../app/link-target";
import { messageText } from "../app/messages";
import { invokeCommand } from "./tauri-invoke";
import { EnvelopeError, parseResult, unwrap } from "./envelope";
import type { IpcTransport } from "./subscription";
import type { RegisteredCommand } from "./command-routes.generated";
import type { BBox, Id, InputVideoRef, JobSummary, Lang } from "../generated/types";

/** File kinds the native picker knows about (`src-tauri/src/dialogs.rs`). */
export type SourceKind = "subtitle" | "video" | "audio" | "image" | "pdf";

export interface ScreenRect {
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
}

export interface ScreenRegion {
  readonly display_id: number;
  readonly rect: ScreenRect;
}

/** The two product screen entries the launcher offers. */
export type ScreenCaptureKind = "screenshot" | "selection";

/** The quick-result failure the frozen snapshot carries, if any. */
export interface SourceFailure {
  readonly code: string;
  readonly message_key: string;
  readonly retryable: boolean;
}

/** The subset of `desktop_quick_result_start`'s snapshot the launcher reads. */
export interface SourceSnapshot {
  readonly phase: string;
  readonly error?: SourceFailure | null;
}

export interface SubtitleJobInput {
  readonly client_request_id: string;
  readonly srt_path: string;
  readonly source_lang: Lang;
  readonly options: Readonly<Record<string, unknown>>;
}

export interface AudioJobInput {
  readonly client_request_id: string;
  readonly audio_path: string;
  readonly source_lang: Lang;
  readonly options: Readonly<Record<string, unknown>>;
}

export interface ImageJobInput {
  readonly client_request_id: string;
  readonly image_path: string;
  readonly source_lang: Lang;
  readonly options: Readonly<Record<string, unknown>>;
}

export interface PdfJobInput {
  readonly client_request_id: string;
  readonly pdf_path: string;
  readonly source_lang: Lang;
  readonly options: Readonly<Record<string, unknown>>;
}

export interface WebJobInput {
  readonly client_request_id: string;
  readonly url: string;
  readonly source_lang: Lang;
  readonly options: Readonly<Record<string, unknown>>;
}

export interface VideoJobInput {
  readonly client_request_id: string;
  /** The http(s) link; empty when a local file was chosen. */
  readonly url: string;
  readonly source_lang: Lang;
  /** The granted local media path; `null` when a link was pasted. */
  readonly media_path: string | null;
  readonly options: Readonly<Record<string, unknown>>;
}

export interface ModelCleanupPlan {
  readonly confirmation_token: string;
  readonly bytes: number;
  readonly files: readonly string[];
}

export interface SourceClient {
  previewLink(url: string, requestId: string): Promise<UrlTarget>;
  planModelCleanup(): Promise<ModelCleanupPlan>;
  cleanModelTrash(token: string): Promise<void>;
  chooseModelRoot(intentKey: string): Promise<boolean>;
  createPdfJob(input: PdfJobInput): Promise<JobSummary>;
  createWebJob(input: WebJobInput): Promise<JobSummary>;
  createImageJob(input: ImageJobInput): Promise<JobSummary>;
  stagePastedImage(bytes: Uint8Array): Promise<string>;
  pick(kind: SourceKind): Promise<string | null>;
  createSubtitleJob(input: SubtitleJobInput): Promise<JobSummary>;
  createAudioJob(input: AudioJobInput): Promise<JobSummary>;
  createVideoJob(input: VideoJobInput): Promise<JobSummary>;
  confirmHardsubRegion?(documentId: Id, region: BBox): Promise<JobSummary>;
  startScreenCapture(kind: "selection"): Promise<SourceSnapshot>;
  startScreenCapture(kind: "screenshot", region: ScreenRegion): Promise<SourceSnapshot>;
}

/** Injectable picker so tests never reach the Tauri runtime. */
export type SourcePicker = (kind: SourceKind) => Promise<string | null>;

const tauriPicker: SourcePicker = (kind) =>
  invokeCommand<string | null>("desktop_pick_source", { kind });

function isSourceSnapshot(value: unknown): value is SourceSnapshot {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false;
  const record = value as Record<string, unknown>;
  if (typeof record["phase"] !== "string") return false;
  const error = record["error"];
  if (error === undefined || error === null) return true;
  return (
    typeof error === "object" &&
    error !== null &&
    typeof (error as Record<string, unknown>)["message_key"] === "string"
  );
}

async function readJob(
  transport: IpcTransport,
  command: RegisteredCommand,
  args: Readonly<Record<string, unknown>>,
): Promise<JobSummary> {
  return unwrap(parseResult<JobSummary>(await transport.invoke(command, args)));
}

export function createSourceClient(
  transport: IpcTransport,
  pick: SourcePicker = tauriPicker,
): SourceClient {
  return {
    pick: (kind) => pick(kind),

    async previewLink(url, requestId) {
      const response = unwrap(parseResult(await transport.invoke("resolve_link_preview", {
        url, client_request_id: requestId,
      })));
      if (typeof response !== "object" || response === null || !("target" in response) ||
          !("final_url" in response) || typeof response.final_url !== "string" ||
          (response.target !== "web" && response.target !== "video" && response.target !== "image")) {
        throw new EnvelopeError("Invalid link preview");
      }
      if (response.target === "web" && (!("sniffed_format" in response) || response.sniffed_format == null) &&
          (!("content_type" in response) || response.content_type == null || response.content_type === "application/octet-stream") &&
          (linkTargetOf(response.final_url) === "video" || linkTargetOf(url) === "video")) {
        return "video";
      }
      return previewTarget(url, response.target, response.final_url);
    },

    async planModelCleanup() {
      return unwrap(parseResult<ModelCleanupPlan>(await transport.invoke("models_cleanup_plan", { scope: "trash" })));
    },
    async cleanModelTrash(token) {
      unwrap(parseResult(await transport.invoke("models_cleanup", { confirmation_token: token })));
    },
    async chooseModelRoot(intentKey) {
      const grant = await invokeCommand<{ scope_id: string; handle: string } | null>("desktop_pick_model_root");
      if (grant === null) return false;
      unwrap(parseResult(await transport.invoke("models_migrate_root", { ...grant, intent_key: intentKey })));
      return true;
    },

    createSubtitleJob: (input) =>
      readJob(transport, "create_subtitle_job", {
        client_request_id: input.client_request_id,
        srt_path: input.srt_path,
        source_lang: input.source_lang,
        options: input.options,
      }),

    createAudioJob: (input) =>
      readJob(transport, "create_audio_job", {
        client_request_id: input.client_request_id,
        audio_path: input.audio_path,
        source_lang: input.source_lang,
        options: input.options,
      }),

    createPdfJob: (input) =>
      readJob(transport, "create_pdf_job", {
        client_request_id: input.client_request_id,
        pdf_path: input.pdf_path,
        source_lang: input.source_lang,
        options: input.options,
      }),
    stagePastedImage: async (bytes) => {
      const result = await invokeCommand<string>("desktop_stage_pasted_image", { bytes: Array.from(bytes) })
        .catch((error: unknown) => {
          if (error === "UNSUPPORTED_OR_OVERSIZED_IMAGE") {
            throw new Error(messageText("image.paste_rejected", error));
          }
          throw typeof error === "string" ? new Error(error) : error;
        });
      if (result === "") throw new EnvelopeError("desktop_stage_pasted_image returned an empty path");
      return result;
    },

    createImageJob: (input) =>
      readJob(transport, "create_image_job", {
        client_request_id: input.client_request_id,
        image_path: input.image_path,
        source_lang: input.source_lang,
        options: input.options,
      }),

    createWebJob: (input) =>
      readJob(transport, "create_web_job", {
        client_request_id: input.client_request_id,
        url: input.url,
        source_lang: input.source_lang,
        options: input.options,
      }),

    createVideoJob: (input) => {
      // `browser`/`profile_ref` are required by the frozen InputVideoRef; a
      // launcher video never opens a browser session, so both stay inert and
      // the granted local path (when present) carries the source.
      const inputRef: InputVideoRef = {
        type: "video",
        url: input.url,
        browser: "none",
        profile_ref: "none",
        media_path: input.media_path,
      };
      return readJob(transport, "create_job", {
        client_request_id: input.client_request_id,
        pipeline: "video_link",
        source_lang: input.source_lang,
        input_ref: inputRef,
        options: input.options,
      });
    },

    confirmHardsubRegion: (documentId, region) =>
      readJob(transport, "video_set_hardsub_region", { document_id: documentId, region }),

    async startScreenCapture(kind: ScreenCaptureKind, region?: ScreenRegion) {
      let command: "quick_result_trigger" | "desktop_quick_result_start";
      let args: Readonly<Record<string, unknown>>;
      if (kind === "screenshot") {
        if (region === undefined) {
          throw new EnvelopeError("screenshot capture requires a selected screen region");
        }
        command = "quick_result_trigger";
        args = { kind, options: { display_id: region.display_id, rect: region.rect } };
      } else {
        command = "desktop_quick_result_start";
        args = { kind };
      }
      const snapshot = unwrap(parseResult<unknown>(await transport.invoke(command, args)));
      if (!isSourceSnapshot(snapshot)) {
        throw new EnvelopeError(`${command} returned a malformed snapshot`);
      }
      return snapshot;
    },
  };
}
