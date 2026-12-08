/**
 * Document edit client (T21).
 *
 * Source correction, manual translation, version selection and explicit
 * retranslation are real host commands outside the frozen §2.9 typed table
 * (`edit_source`, `submit_manual_translation`, `select_translation`,
 * `retranslate`). They still answer the same Result envelope, so they are
 * parsed here exactly once and never through `invoke` directly.
 */

import { parseResult, unwrap } from "./envelope";
import type { RegisteredCommand } from "./command-routes.generated";
import type { IpcTransport } from "./subscription";
import type {
  JobSummary,
  SegmentSummary,
  SelectedTranslationSummary,
} from "../generated/types";

export interface DocumentEditClient {
  /** Replace one segment's source text; a revision conflict is refused. */
  editSource(segmentId: string, sourceText: string, expectedSourceRevision: number): Promise<SegmentSummary>;
  /** Store a user translation and select it. */
  submitManual(segmentId: string, text: string, expectedSourceRevision: number): Promise<SelectedTranslationSummary>;
  /** Select an existing translation version for the segment. */
  selectTranslation(
    segmentId: string,
    translationId: string,
    expectedSourceRevision: number,
  ): Promise<SelectedTranslationSummary>;
  /** Queue one explicit retranslation of the document. */
  retranslate(documentId: string, options?: RetranslateOptions): Promise<JobSummary>;
  /** Remove the Job from `list_jobs`; a running Job is cancelled first. */
  deleteJob(jobId: string): Promise<void>;
}

export interface RetranslateOptions {
  /** Force a new Job instead of reusing the deterministic request identity. */
  readonly rerunNonce?: string;
}

export function createDocumentEditClient(transport: IpcTransport): DocumentEditClient {
  return {
    editSource: (segmentId, sourceText, expectedSourceRevision) =>
      read<SegmentSummary>(transport, "edit_source", {
        segment_id: segmentId,
        source_text: sourceText,
        expected_source_revision: expectedSourceRevision,
      }),
    submitManual: (segmentId, text, expectedSourceRevision) =>
      read<SelectedTranslationSummary>(transport, "submit_manual_translation", {
        segment_id: segmentId,
        text,
        expected_source_revision: expectedSourceRevision,
      }),
    selectTranslation: (segmentId, translationId, expectedSourceRevision) =>
      read<SelectedTranslationSummary>(transport, "select_translation", {
        segment_id: segmentId,
        translation_id: translationId,
        expected_source_revision: expectedSourceRevision,
      }),
    retranslate: (documentId, options) =>
      read<JobSummary>(transport, "retranslate", {
        document_id: documentId,
        options:
          options?.rerunNonce === undefined ? {} : { rerun_nonce: options.rerunNonce },
      }),
    deleteJob: (jobId) =>
      read<unknown>(transport, "delete_job", { job_id: jobId }).then(() => undefined),
  };
}

async function read<T>(
  transport: IpcTransport,
  command: RegisteredCommand,
  args: Readonly<Record<string, unknown>>,
): Promise<T> {
  return unwrap(parseResult<T>(await transport.invoke(command, args)));
}
