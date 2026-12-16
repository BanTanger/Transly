/**
 * Canonical WebView -> Rust command table, frozen v1.
 *
 * Source of truth: the `Result<T>` command list in
 * `docs/design/15-data-model.md` §2.9, which reuses the
 * `docs/design/20-desktop-integration.md` §2 WebView -> Rust surface. Argument
 * shapes come from the same signatures, so the type of every `call` argument is
 * fixed here and an unregistered command does not exist at compile time
 * (`docs/design/21-frontend-architecture.md` §2 rule 1).
 *
 * `frontend/tests/ipc/commands.test.ts` re-parses those two design blocks and
 * fails when this table drifts. F04 regenerates the same names from
 * `command_specs/*.json`; until then this file is the frozen v1 table and must
 * be edited together with the design documents.
 */

import type {
  AssetKind,
  DocumentSummary,
  HistoryItem,
  Id,
  InputRef,
  JobOptions,
  JobSummary,
  Label,
  Lang,
  OutputFormat,
  Pipeline,
  Quality,
  Retention,
  SegmentPage,
  SelectedTranslationSummary,
  TextBlock,
  TextEntityKind,
  TextRange,
  TextRef,
  WarningPage,
} from "../generated/types";
import type { LicenseDeclaration } from "./models-client";

/**
 * `list_text_blocks` page. `TextBlockPage` is part of the §2.9 command surface
 * but not of the generated contract set, so it is projected here from the
 * generated `TextBlock` shape.
 */
export interface TextBlockPage {
  readonly segment_id: Id;
  readonly document_revision: number;
  readonly items: TextBlock[];
  readonly next_cursor: string | null;
}

/**
 * `list_history_items` item. §2.9 adds the two `text_ref` fields to the
 * generated `HistoryItem` so a long entry is read through `read_text_range`
 * instead of being truncated.
 */
export type HistoryItemPageItem = HistoryItem & {
  readonly source_text_ref: TextRef | null;
  readonly target_text_ref: TextRef | null;
};

export interface HistoryItemPage {
  readonly history_id: Id;
  readonly items: HistoryItemPageItem[];
  readonly next_cursor: string | null;
}

/** `TranslationSummary` uses the same projection as `Segment.selected_translation` (§2.9). */
export type TranslationSummary = SelectedTranslationSummary;

/**
 * `retain_recording` projection. §2.9 names `AssetSummary` without listing
 * fields; the command only flips the retention class of an existing Asset, so
 * the projection is its identity plus that class.
 */
export interface AssetSummary {
  readonly id: Id;
  readonly kind: AssetKind;
  readonly retention: Retention;
}

/** `list_jobs` page. Jobs are ordered by `updated_at DESC, id` (§2.9). */
export interface JobListPage {
  readonly items: JobSummary[];
  readonly next_cursor: string | null;
}

/**
 * Partial `JobOptions` accepted by `create_text_job` and `export_document`.
 * Missing fields are resolved from the canonical Settings.
 */
export interface OptionsArgs {
  readonly quality?: Quality;
  readonly target_lang?: Lang;
  readonly provider_profile_id?: Id | null;
  readonly output_format?: OutputFormat;
  readonly bilingual?: boolean;
  readonly polish?: boolean;
  readonly allow_stale_user?: boolean;
  readonly rerun_nonce?: string | null;
  readonly selected_segment_ids?: Id[];
  readonly keyword_rules_version?: Label;
  readonly pipeline_schema_version?: number;
}

export interface Commands {
  get_document: {
    args: { document_id: Id };
    data: DocumentSummary;
  };
  list_segments: {
    args: {
      document_id: Id;
      cursor?: string | null;
      /** 1..100; the backend may return fewer when the 768 KiB budget is reached. */
      limit?: number;
      document_revision?: number | null;
    };
    data: SegmentPage;
  };
  list_text_blocks: {
    args: {
      segment_id: Id;
      cursor?: string | null;
      limit?: number;
      document_revision: number;
    };
    data: TextBlockPage;
  };
  read_text_range: {
    args: {
      entity_kind: TextEntityKind;
      entity_id: Id;
      field: Label;
      version: number;
      offset: number;
      /** 4..262144; offsets count Unicode scalars, not UTF-8 bytes. */
      max_bytes?: number;
    };
    data: TextRange;
  };
  get_job: {
    args: { job_id: Id };
    data: JobSummary;
  };
  list_job_warnings: {
    args: { job_id: Id; cursor?: string | null; limit?: number };
    data: WarningPage;
  };
  list_history_items: {
    args: { history_id: Id; cursor?: string | null; limit?: number };
    data: HistoryItemPage;
  };
  create_job: {
    args: {
      client_request_id: Id;
      document_id: Id | null;
      pipeline: Pipeline;
      input_ref: InputRef;
      options: JobOptions;
    };
    data: JobSummary;
  };
  resume_job: {
    args: { job_id: Id };
    data: JobSummary;
  };
  approve_job_model_download: {
    args: { job_id: Id; declaration: LicenseDeclaration | null };
    data: JobSummary;
  };
  cancel_job: {
    args: { job_id: Id };
    data: JobSummary;
  };
  select_translation: {
    args: {
      segment_id: Id;
      translation_id: Id;
      expected_source_revision: number;
    };
    data: TranslationSummary;
  };
  retain_recording: {
    args: { asset_id: Id };
    data: AssetSummary;
  };
  create_text_job: {
    args: {
      client_request_id: Id;
      text: string;
      source_lang: Lang;
      options?: OptionsArgs;
    };
    data: JobSummary;
  };
  list_jobs: {
    args: { document_id?: Id | null; cursor?: string | null; limit?: number };
    data: JobListPage;
  };
  export_document: {
    args: { document_id: Id; output_format?: OutputFormat };
    data: JobSummary;
  };
}

export type CommandName = keyof Commands;
export type CommandArgs<C extends CommandName> = Commands[C]["args"];
export type CommandData<C extends CommandName> = Commands[C]["data"];

export interface CommandSpec {
  /** Parameter names in the §2.9 signature, in order; optional parameters are still listed. */
  readonly arguments: readonly string[];
  /** Return type name in the §2.9 signature. */
  readonly returns: string;
}

export const commandSpecs = {
  get_document: { arguments: ["document_id"], returns: "DocumentSummary" },
  list_segments: {
    arguments: ["document_id", "cursor", "limit", "document_revision"],
    returns: "SegmentPage",
  },
  list_text_blocks: {
    arguments: ["segment_id", "cursor", "limit", "document_revision"],
    returns: "TextBlockPage",
  },
  read_text_range: {
    arguments: ["entity_kind", "entity_id", "field", "version", "offset", "max_bytes"],
    returns: "TextRange",
  },
  get_job: { arguments: ["job_id"], returns: "JobSummary" },
  list_job_warnings: { arguments: ["job_id", "cursor", "limit"], returns: "WarningPage" },
  list_history_items: { arguments: ["history_id", "cursor", "limit"], returns: "HistoryItemPage" },
  create_job: {
    arguments: ["client_request_id", "document_id", "pipeline", "input_ref", "options"],
    returns: "JobSummary",
  },
  resume_job: { arguments: ["job_id"], returns: "JobSummary" },
  approve_job_model_download: { arguments: ["job_id", "declaration"], returns: "JobSummary" },
  cancel_job: { arguments: ["job_id"], returns: "JobSummary" },
  select_translation: {
    arguments: ["segment_id", "translation_id", "expected_source_revision"],
    returns: "TranslationSummary",
  },
  retain_recording: { arguments: ["asset_id"], returns: "AssetSummary" },
  create_text_job: {
    arguments: ["client_request_id", "text", "source_lang", "options"],
    returns: "JobSummary",
  },
  list_jobs: {
    arguments: ["document_id", "cursor", "limit"],
    returns: "JobListPage",
  },
  export_document: {
    arguments: ["document_id", "output_format"],
    returns: "JobSummary",
  },
} as const satisfies { readonly [C in CommandName]: CommandSpec };

export const COMMAND_NAMES = Object.freeze(Object.keys(commandSpecs) as CommandName[]);

const COMMAND_SET: ReadonlySet<string> = new Set(COMMAND_NAMES);

export function isCommandName(value: string): value is CommandName {
  return COMMAND_SET.has(value);
}
