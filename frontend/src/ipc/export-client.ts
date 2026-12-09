/**
 * Native "save the produced export" bridge.
 *
 * `export_document` writes the artifact into the app's own Asset store; it never
 * asks the user where to put a file and the WebView never sees a path. This
 * command opens the native save dialog for that exact asset and writes it
 * through the grant boundary, returning only the file name.
 */

import { invokeCommand } from "./tauri-invoke";

import type { OutputFormat } from "../generated/types";

export type ExportSaveStatus = "saved" | "cancelled" | "missing";

export interface ExportSaveResult {
  readonly status: ExportSaveStatus;
  readonly file_name: string | null;
}

export type SaveExport = (
  documentId: string,
  format: OutputFormat,
) => Promise<ExportSaveResult>;

function isResult(value: unknown): value is ExportSaveResult {
  if (typeof value !== "object" || value === null) return false;
  const record = value as Readonly<Record<string, unknown>>;
  const status = record["status"];
  const fileName = record["file_name"];
  return (
    (status === "saved" || status === "cancelled" || status === "missing") &&
    (fileName === null || typeof fileName === "string")
  );
}

export function createExportSaveClient(): SaveExport {
  return async (documentId, format) => {
    const result = await invokeCommand<unknown>("desktop_save_export", {
      documentId,
      outputFormat: format,
    });
    if (!isResult(result)) {
      throw new Error("desktop_save_export returned an unexpected payload");
    }
    return result;
  };
}
