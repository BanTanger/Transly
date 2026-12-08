/**
 * Result envelope for every WebView -> Rust command.
 *
 * Shape source: `docs/design/15-data-model.md` §2.9 and
 * `docs/design/20-desktop-integration.md` §2. The envelope is the only place
 * that knows the wire representation; views receive `Result<T>` and the IPC
 * layer turns a failure into a typed `IpcCallError`.
 *
 * Error codes are passed through unchanged. `ErrorCode` carries canonical
 * business failures and `TransportCode` carries the desktop/transport failures
 * from `docs/design/20-desktop-integration.md` §2 (for example `EVENT_GAP`,
 * `CURSOR_STALE`); the union keeps both intact instead of mapping one onto the
 * other. Unknown string codes are preserved so a newer Rust build degrades into
 * a displayable error instead of a crash.
 */

import type { ErrorCode, Label, TransportCode } from "../generated/types";

export const SCHEMA_VERSION = 1 as const;

export type IpcErrorCode = ErrorCode | TransportCode;

export interface IpcError {
  readonly code: IpcErrorCode;
  readonly message_key: Label;
  readonly retryable: boolean;
  /** Failed-check detail from Rust, when the command reports one. */
  readonly detail?: string;
}

export type Result<T> =
  | { readonly schema_version: typeof SCHEMA_VERSION; readonly ok: true; readonly data: T }
  | { readonly schema_version: typeof SCHEMA_VERSION; readonly ok: false; readonly error: IpcError };

/** The envelope itself is malformed; no business data can be recovered. */
export class EnvelopeError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "EnvelopeError";
  }
}

/** A well-formed failure envelope, raised by `unwrap`. */
export class IpcCallError extends Error {
  readonly code: IpcErrorCode;
  readonly messageKey: Label;
  readonly retryable: boolean;
  readonly detail: string | undefined;

  constructor(error: IpcError) {
    super(`${error.code}: ${error.message_key}`);
    this.name = "IpcCallError";
    this.code = error.code;
    this.messageKey = error.message_key;
    this.retryable = error.retryable;
    this.detail = error.detail;
  }
}

function isRecord(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function ok<T>(data: T): Result<T> {
  return { schema_version: SCHEMA_VERSION, ok: true, data };
}

export function failure(
  code: IpcErrorCode,
  messageKey: Label,
  retryable = false,
): Result<never> {
  return { schema_version: SCHEMA_VERSION, ok: false, error: { code, message_key: messageKey, retryable } };
}

export function isOk<T>(result: Result<T>): result is Extract<Result<T>, { ok: true }> {
  return result.ok;
}

export function isFailure<T>(result: Result<T>): result is Extract<Result<T>, { ok: false }> {
  return !result.ok;
}

function parseError(raw: unknown): IpcError {
  if (!isRecord(raw)) {
    throw new EnvelopeError("failure envelope is missing its error object");
  }
  const code = raw["code"];
  const messageKey = raw["message_key"];
  const retryable = raw["retryable"];
  if (typeof code !== "string" || code.length === 0) {
    throw new EnvelopeError("error.code must be a non-empty string");
  }
  if (typeof messageKey !== "string" || messageKey.length === 0) {
    throw new EnvelopeError("error.message_key must be a non-empty string");
  }
  if (typeof retryable !== "boolean") {
    throw new EnvelopeError("error.retryable must be a boolean");
  }
  // `detail` is optional on the wire. A newer Rust build may add it, and an
  // older one omits it, so an unexpected shape must not fail the envelope.
  const detail = raw["detail"];
  const error: IpcError = {
    code: code as IpcErrorCode,
    message_key: messageKey,
    retryable,
  };
  return typeof detail === "string" ? { ...error, detail } : error;
}

/**
 * Parse a raw `invoke` reply (object or JSON string) into `Result<T>`.
 *
 * Only the envelope is validated. `T` is validated by the caller that owns the
 * contract (see `expectData`), so a paging call can reject `SegmentPage` while a
 * job call rejects `JobSummary`.
 */
export function parseResult<T = unknown>(raw: unknown): Result<T> {
  let value: unknown = raw;
  if (typeof value === "string") {
    try {
      value = JSON.parse(value) as unknown;
    } catch {
      throw new EnvelopeError("envelope is not valid JSON");
    }
  }
  if (!isRecord(value)) {
    throw new EnvelopeError("envelope must be an object");
  }
  if (value["schema_version"] !== SCHEMA_VERSION) {
    throw new EnvelopeError(
      `unsupported envelope schema_version ${String(value["schema_version"])}`,
    );
  }
  const okFlag = value["ok"];
  if (okFlag === true) {
    if (!Object.prototype.hasOwnProperty.call(value, "data")) {
      throw new EnvelopeError("success envelope is missing data");
    }
    return { schema_version: SCHEMA_VERSION, ok: true, data: value["data"] as T };
  }
  if (okFlag === false) {
    return { schema_version: SCHEMA_VERSION, ok: false, error: parseError(value["error"]) };
  }
  throw new EnvelopeError("envelope.ok must be a boolean");
}

/** Parse an envelope and reject a `data` value that fails its contract guard. */
export function expectData<T>(
  raw: unknown,
  guard: (value: unknown) => value is T,
  contractName: string,
): T {
  const data = unwrap(parseResult<T>(raw));
  if (!guard(data)) {
    throw new EnvelopeError(`data is not a valid ${contractName}`);
  }
  return data;
}

/** Return `data` on success, throw the carried `IpcCallError` on failure. */
export function unwrap<T>(result: Result<T>): T {
  if (result.ok) return result.data;
  throw new IpcCallError(result.error);
}
