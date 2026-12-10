/**
 * Deterministic contract fixtures for IPC tests. IDs are canonical UUIDv7 so
 * `assetUrl` accepts them; timestamps are fixed so a replay is reproducible.
 */

import type {
  DocumentSummary,
  JobEvent,
  JobSummary,
  SegmentSummary,
  TextRef,
} from "../../src/generated/types";

export const DOCUMENT_ID = "019ba100-0000-7000-8000-000000000001";
export const JOB_ID = "019ba100-0000-7000-8000-000000000003";
export const CREATED_AT = "2026-12-04T00:00:00.000Z";

export function uuid(index: number): string {
  return `019ba100-0000-7000-8000-${index.toString(16).padStart(12, "0")}`;
}

export function makeDocumentSummary(patch: Partial<DocumentSummary> = {}): DocumentSummary {
  return {
    flags: { keyword_blocked: false, blocked_count: 0, keyword_rules_version: "1" },
    id: DOCUMENT_ID,
    kind: "text",
    revision: 4,
    segment_count: 1200,
    source_lang: "ja",
    stale_count: 0,
    target_lang: "zh-Hans",
    title: "样本",
    translated_count: 0,
    updated_at: CREATED_AT,
    ...patch,
  };
}

export function makeJobSummary(patch: Partial<JobSummary> = {}): JobSummary {
  return {
    attempt: 1,
    created_at: CREATED_AT,
    document_id: DOCUMENT_ID,
    error: null,
    event_seq: 10,
    generation: 2,
    id: JOB_ID,
    pipeline: "subtitle",
    progress: { completed: 0, total: 1200, unit: "segment" },
    provider_profile_id: null,
    stage: "translate",
    state: "running",
    updated_at: CREATED_AT,
    warnings_count: 0,
    ...patch,
  };
}

export function makeJobEvent(patch: Partial<JobEvent> = {}): JobEvent {
  return {
    document_id: DOCUMENT_ID,
    error: null,
    event: "job.progress",
    event_seq: 11,
    generation: 2,
    job_id: JOB_ID,
    progress: { completed: 1, total: 1200, unit: "segment" },
    schema_version: 1,
    stage: "translate",
    state: "running",
    updated_at: CREATED_AT,
    warnings: [],
    warnings_count: 0,
    ...patch,
  };
}

export function makeSegmentSummary(index: number, patch: Partial<SegmentSummary> = {}): SegmentSummary {
  return {
    block_count: 0,
    flags: {
      keyword_blocked: false,
      keyword_rules_version: "1",
      matched_rule_ids: [],
      needs_review: false,
    },
    id: uuid(index + 1),
    kind: "sentence",
    ordinal: index,
    selected_translation: null,
    source_lang: "ja",
    source_revision: 1,
    source_text: `原文 ${index}`,
    source_text_ref: null,
    stale_reasons: [],
    translatable: true,
    ...patch,
    start_ms: patch.start_ms ?? null,
    end_ms: patch.end_ms ?? null,
  };
}

export function makeTextRef(patch: Partial<TextRef> = {}): TextRef {
  return {
    entity_id: uuid(1),
    entity_kind: "segment",
    field: "source_text",
    total_scalars: 12,
    version: 1,
    ...patch,
  };
}
