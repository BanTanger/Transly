/**
 * `transly://asset/` and `transly://media/` URL construction.
 *
 * `docs/design/21-frontend-architecture.md` §5: the WebView only ever sees
 * `transly://asset/<asset_id>/<variant>` on WebKit, and
 * `http://transly.localhost/asset/<asset_id>/<variant>` on WebView2 and
 * Android WebView, which intercept an HTTP origin for JS-issued subresources
 * instead of a custom scheme. An absolute path or base64 payload never crosses
 * the IPC boundary. The builders are the single place that produces those
 * URLs, so traversal input is rejected here instead of reaching the scheme
 * handler.
 */

import type { Id } from "../generated/types";

export const ASSET_SCHEME = "transly";
export const ASSET_HOST = "asset";

const MEDIA_HOST = "media";

/** The HTTP origin WebView2 and Android WebView route through `asset_scheme.rs`. */
const HTTP_ORIGIN = "http://transly.localhost";

const ASSET_PREFIXES = [
  `${ASSET_SCHEME}://${ASSET_HOST}/`,
  `${HTTP_ORIGIN}/${ASSET_HOST}/`,
] as const;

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
 * Whether this WebView routes subresources through the interceptable HTTP
 * origin instead of the `transly://` custom scheme: WebView2 on Windows and
 * Android WebView do, WebKit on macOS/iOS does not. Pure and injectable so a
 * test can assert both platforms without a real WebView.
 */
export function usesHttpScheme(userAgent: string = navigator.userAgent): boolean {
  return /Windows|Android/i.test(userAgent);
}

/** `transly://<host>` on WebKit, `http://transly.localhost/<host>` elsewhere. */
function originFor(host: string, userAgent: string = navigator.userAgent): string {
  return usesHttpScheme(userAgent) ? `${HTTP_ORIGIN}/${host}` : `${ASSET_SCHEME}://${host}`;
}

/**
 * Build `<origin>/asset/<asset_id>/<variant>`, with the origin the current
 * platform can load.
 *
 * Throws `AssetUrlError` for a non-canonical ID or an unknown variant, so a
 * caller that received a forged ID from an event cannot turn it into a path.
 */
export function assetUrl(
  assetId: Id,
  variant: AssetVariant = "original",
  userAgent: string = navigator.userAgent,
): string {
  if (!isAssetId(assetId)) {
    throw new AssetUrlError(`asset id is not a canonical UUIDv7: ${JSON.stringify(assetId)}`);
  }
  if (typeof variant !== "string" || !VARIANT_PATTERN.test(variant)) {
    throw new AssetUrlError(`unknown asset variant: ${JSON.stringify(variant)}`);
  }
  return `${originFor(ASSET_HOST, userAgent)}/${assetId}/${variant}`;
}

/**
 * Build `<origin>/media/<document_id>/original`, the result player's picture.
 * The URL carries the document id only; Rust resolves the downloaded asset or
 * the local grant, so a forged id answers 404 instead of reaching a file.
 */
export function mediaUrl(documentId: Id, userAgent: string = navigator.userAgent): string {
  if (!isAssetId(documentId)) {
    throw new AssetUrlError(
      `document id is not a canonical UUIDv7: ${JSON.stringify(documentId)}`,
    );
  }
  return `${originFor(MEDIA_HOST, userAgent)}/${documentId}/original`;
}

/**
 * Parse an asset URL back into its identity, or `null` when it is not a
 * well-formed asset URL. Both platform origins are accepted, so a built URL
 * round-trips on the platform that produced it. Used by the scheme handler and
 * by tests that assert no absolute path reaches the DOM.
 */
export function parseAssetUrl(url: string): ParsedAssetUrl | null {
  if (typeof url !== "string") return null;
  const prefix = ASSET_PREFIXES.find((candidate) => url.startsWith(candidate));
  if (prefix === undefined) return null;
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
