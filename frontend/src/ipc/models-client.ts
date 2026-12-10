/**
 * Typed model-manager client (`docs/design/16-model-manager.md` §9).
 *
 * Calls the frozen `models_*` names through the one IPC envelope. The list
 * command returns the catalog projection; a build that has not registered it
 * fails as `command.unknown`, which the section shows as an actionable remedy,
 * never as a fake ready row.
 */

import type { IpcTransport } from "./subscription";
import { parseResult, unwrap } from "./envelope";
import type { RegisteredCommand } from "./command-routes.generated";
import type { ModelCapabilities, ModelEntry } from "../features/preferences/models/types";

export interface ModelListResult {
  readonly items: readonly ModelEntry[];
  readonly capabilities: ModelCapabilities;
}

export interface OperationSnapshot {
  readonly operation_id: string;
  readonly catalog_id: string | null;
  readonly phase: string;
  readonly seq: number;
  readonly bytes_done: number | null;
  readonly bytes_total: number | null;
  readonly partial_retained: boolean;
  readonly error_code: string | null;
  readonly retryable: boolean;
}

export type LicenseDeclaration = "region_applicable" | "region_restricted" | "private_use";

export interface DownloadRequest {
  readonly catalog_id: string;
  readonly intent_key: string;
  readonly license: { readonly text_sha256: string; readonly declaration: LicenseDeclaration } | null;
}

export interface ModelActivation {
  readonly asset_id: string | null;
  readonly profile_id: string | null;
  readonly state: string;
}

export interface ModelsClient {
  list(): Promise<ModelListResult>;
  /** Reopen the settings surface: read the snapshot before any subscription. */
  operation(operationId: string): Promise<OperationSnapshot>;
  download(request: DownloadRequest): Promise<OperationSnapshot>;
  /** Open the entry's pinned weights URL in the user's browser. */
  openDownload(catalogId: string): Promise<void>;
  /** Open the pinned llama.cpp runtime release for this platform. */
  openRuntimeDownload(): Promise<void>;
  pause(operationId: string): Promise<OperationSnapshot>;
  resume(operationId: string): Promise<OperationSnapshot>;
  cancel(operationId: string): Promise<OperationSnapshot>;
  acceptLicense(
    catalogId: string,
    textSha256: string,
    declaration: LicenseDeclaration,
  ): Promise<void>;
  remove(assetId: string): Promise<void>;
  /** Register the model as the default local provider and start llama-server. */
  load(assetId: string): Promise<ModelActivation>;
  /** Stop and reap the loaded llama-server; a Job holding it reports busy. */
  unload(assetId: string): Promise<ModelActivation>;
}

async function read<T>(
  transport: IpcTransport,
  command: RegisteredCommand,
  args: Record<string, unknown>,
): Promise<T> {
  return unwrap(parseResult<T>(await transport.invoke(command, args)));
}

/** A stable intent for one catalog entry per click; a repeated click while the
 * operation is active still returns that operation from the backend. */
export function intentKey(catalogId: string): string {
  const random =
    typeof globalThis.crypto?.randomUUID === "function"
      ? globalThis.crypto.randomUUID()
      : `${Date.now()}-${Math.random().toString(16).slice(2)}`;
  return `${catalogId}:${random}`;
}

export function createModelsClient(transport: IpcTransport): ModelsClient {
  return {
    list: () => read<ModelListResult>(transport, "models_list", {}),
    operation: (operationId) =>
      read<OperationSnapshot>(transport, "models_get_operation", {
        operation_id: operationId,
      }),
    download: (request) =>
      read<OperationSnapshot>(transport, "models_download", {
        catalog_id: request.catalog_id,
        source_id: null,
        intent_key: request.intent_key,
        hardware: null,
        license_text_sha256: request.license?.text_sha256 ?? null,
        declaration: request.license?.declaration ?? null,
      }),
    openDownload: async (catalogId) => {
      await read<unknown>(transport, "models_open_download", { catalog_id: catalogId });
    },
    openRuntimeDownload: async () => {
      await read<unknown>(transport, "models_open_runtime_download", {});
    },
    pause: (operationId) =>
      read<OperationSnapshot>(transport, "models_pause", { operation_id: operationId }),
    resume: (operationId) =>
      read<OperationSnapshot>(transport, "models_resume", {
        operation_id: operationId,
        license_text_sha256: null,
        declaration: null,
      }),
    cancel: (operationId) =>
      read<OperationSnapshot>(transport, "models_cancel", { operation_id: operationId }),
    acceptLicense: async (catalogId, textSha256, declaration) => {
      await read<unknown>(transport, "models_accept_license", {
        catalog_id: catalogId,
        license_text_sha256: textSha256,
        declaration,
      });
    },
    load: (assetId) =>
      read<ModelActivation>(transport, "models_load", { asset_id: assetId }),
    unload: (assetId) =>
      read<ModelActivation>(transport, "models_unload", { asset_id: assetId }),
    remove: async (assetId) => {
      const plan = await read<{ confirmation_token: string }>(
        transport,
        "models_remove_plan",
        { asset_id: assetId },
      );
      await read<unknown>(transport, "models_remove", {
        confirmation_token: plan.confirmation_token,
      });
    },
  };
}
