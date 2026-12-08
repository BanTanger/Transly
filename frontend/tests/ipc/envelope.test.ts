import { describe, expect, it } from "vitest";

import {
  EnvelopeError,
  IpcCallError,
  expectData,
  failure,
  isFailure,
  isOk,
  ok,
  parseResult,
  unwrap,
} from "../../src/ipc/envelope";

describe("Result envelope", () => {
  it("unpacks a success envelope and rejects a malformed one", () => {
    const parsed = parseResult<{ id: string }>(
      JSON.stringify({ schema_version: 1, ok: true, data: { id: "a" } }),
    );

    expect(isOk(parsed)).toBe(true);
    expect(unwrap(parsed)).toEqual({ id: "a" });

    expect(() => parseResult({ schema_version: 2, ok: true, data: {} })).toThrow(EnvelopeError);
    expect(() => parseResult({ schema_version: 1, ok: true })).toThrow(/missing data/);
    expect(() => parseResult({ schema_version: 1, ok: false })).toThrow(/error/);
    expect(() =>
      parseResult({ schema_version: 1, ok: false, error: { code: "", message_key: "x", retryable: false } }),
    ).toThrow(/code/);
    expect(() => parseResult({ schema_version: 1, ok: "yes", data: {} })).toThrow(/ok must be a boolean/);
    expect(() => parseResult("[not json")).toThrow(/JSON/);
    expect(() => parseResult([])).toThrow(/object/);
    expect(() => parseResult(null)).toThrow(EnvelopeError);

    expect(parseResult({ schema_version: 1, ok: true, data: null }).ok).toBe(true);
    expect(ok({ value: 1 })).toEqual({ schema_version: 1, ok: true, data: { value: 1 } });
    expect(failure("INVALID_ARGUMENT", "errors.invalid_argument").ok).toBe(false);
  });

  it("passes the error code, message key and retryable flag through unchanged", () => {
    const result = parseResult<never>({
      schema_version: 1,
      ok: false,
      error: { code: "CURSOR_STALE", message_key: "errors.cursor_stale", retryable: true },
    });

    expect(isFailure(result)).toBe(true);
    let thrown: unknown;
    try {
      unwrap(result);
    } catch (error) {
      thrown = error;
    }
    expect(thrown).toBeInstanceOf(IpcCallError);
    const call = thrown as IpcCallError;
    expect(call.code).toBe("CURSOR_STALE");
    expect(call.messageKey).toBe("errors.cursor_stale");
    expect(call.retryable).toBe(true);

    const gap = parseResult<never>({
      schema_version: 1,
      ok: false,
      error: { code: "EVENT_GAP", message_key: "errors.event_gap", retryable: false },
    });
    expect(gap.ok).toBe(false);
    expect(() => unwrap(gap)).toThrow(/EVENT_GAP/);

    // A newer Rust build may return a code this build does not know yet.
    const future = parseResult<never>({
      schema_version: 1,
      ok: false,
      error: { code: "FUTURE_CODE", message_key: "errors.future", retryable: false },
    });
    expect(() => unwrap(future)).toThrow(IpcCallError);
    expect((future as { error: { code: string } }).error.code).toBe("FUTURE_CODE");

    // Rust names the failed package checks in `detail`; it must reach the caller.
    const detailed = parseResult<never>({
      schema_version: 1,
      ok: false,
      error: {
        code: "INVALID_ARGUMENT",
        message_key: "update.incompatible_package",
        retryable: false,
        detail: "schema: readable 1-1 does not cover the current database 5",
      },
    });
    let refusal: unknown;
    try {
      unwrap(detailed);
    } catch (error) {
      refusal = error;
    }
    expect(refusal).toBeInstanceOf(IpcCallError);
    expect((refusal as IpcCallError).detail).toBe(
      "schema: readable 1-1 does not cover the current database 5",
    );

    // An unknown detail shape must not invalidate an otherwise usable failure.
    const oddDetail = parseResult<never>({
      schema_version: 1,
      ok: false,
      error: { code: "INTERNAL_ERROR", message_key: "error.internal", retryable: false, detail: 7 },
    });
    expect(oddDetail.ok).toBe(false);
    expect((oddDetail as { error: { detail?: unknown } }).error.detail).toBeUndefined();
  });

  it("rejects data that fails its contract guard", () => {
    const envelope = { schema_version: 1, ok: true, data: { id: 1 } };
    const guard = (value: unknown): value is { id: string } =>
      typeof value === "object" &&
      value !== null &&
      typeof (value as { id?: unknown }).id === "string";

    expect(() => expectData(envelope, guard, "DocumentSummary")).toThrow(/DocumentSummary/);
  });
});
