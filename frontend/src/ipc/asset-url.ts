/**
 * `transly://asset/` URL construction.
 *
 * `docs/design/21-frontend-architecture.md` §5: Rust registers the scheme,
 * WebView only ever sees `transly://asset/<asset_id>/<variant>`, and an
 * absolute path or base64 payload never crosses the IPC boundary. The builder
 * is the single place that produces those URLs, so traversal input is rejected
 * here instead of reaching the custom scheme handler.
 */

import type { Id } from "../generated/types";

export const ASSET_SCHEME = "transly";
export const ASSET_HOST = "asset";

/** Canonical UUIDv7, lowercase, as required for persistent IDs by §2.9. */
const ASSET_ID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

const VARIANT_PATTERN = /^(?:original|preview|thumb|page-[1-9]\d{0,4})$/;

export type AssetVariant = "original" | "preview" | "thumb" | `page-${number}`;

export interface ParsedAssetUrl {
  readonly assetId: Id;
  readonly variant: AssetVariant;
}

export class AssetUrlError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "AssetUrlError";
  }
}

export function isAssetId(value: string): boolean {
  return ASSET_ID_PATTERN.test(value);
}

/**
 * Build `transly://asset/<asset_id>/<variant>`.
 *
 * Throws `AssetUrlError` for a non-canonical ID or an unknown variant, so a
 * caller that received a forged ID from an event cannot turn it into a path.
 */
export function assetUrl(assetId: Id, variant: AssetVariant = "original"): string {
  if (!isAssetId(assetId)) {
    throw new AssetUrlError(`asset id is not a canonical UUIDv7: ${JSON.stringify(assetId)}`);
  }
  if (typeof variant !== "string" || !VARIANT_PATTERN.test(variant)) {
    throw new AssetUrlError(`unknown asset variant: ${JSON.stringify(variant)}`);
  }
  return `${ASSET_SCHEME}://${ASSET_HOST}/${assetId}/${variant}`;
}

/**
 * Parse an asset URL back into its identity, or `null` when it is not a
 * well-formed asset URL. Used by the scheme handler and by tests that assert no
 * absolute path reaches the DOM.
 */
export function parseAssetUrl(url: string): ParsedAssetUrl | null {
  if (typeof url !== "string") return null;
  const prefix = `${ASSET_SCHEME}://${ASSET_HOST}/`;
  if (!url.startsWith(prefix)) return null;
  const rest = url.slice(prefix.length);
  const separator = rest.indexOf("/");
  if (separator < 0) return null;
  const assetId = rest.slice(0, separator);
  const variant = rest.slice(separator + 1);
  if (!isAssetId(assetId) || !VARIANT_PATTERN.test(variant)) return null;
  return { assetId, variant: variant as AssetVariant };
}

export function isAssetUrl(value: string): boolean {
  return parseAssetUrl(value) !== null;
}
