import { parseResult, unwrap } from "./envelope";
import type { IpcTransport } from "./subscription";
import type { RegisteredCommand } from "./command-routes.generated";

/**
 * Typed portable import/export client (T23).
 *
 * Export returns JSON content plus a filename; the feature owns the OS save or
 * load dialog, never the canonical data. Import parses and merges on the Rust
 * side and returns a kind-specific report. Neither carries a secret, a path or
 * a Job.
 */
export type PortableKind = "settings" | "glossary" | "history";

export interface PortableExport {
  readonly content: string;
  readonly file_name: string;
  readonly kind: PortableKind;
}

export interface PortableClient {
  exportJson(kind: PortableKind): Promise<PortableExport>;
  importJson(kind: PortableKind, content: string): Promise<unknown>;
}

async function call<T>(
  transport: IpcTransport,
  command: RegisteredCommand,
  args: Readonly<Record<string, unknown>>,
): Promise<T> {
  return unwrap(parseResult<T>(await transport.invoke(command, args)));
}

export function createPortableClient(transport: IpcTransport): PortableClient {
  return {
    exportJson(kind) {
      return call<PortableExport>(transport, "portable_export", { kind });
    },
    importJson(kind, content) {
      return call<unknown>(transport, "portable_import", { kind, content });
    },
  };
}
