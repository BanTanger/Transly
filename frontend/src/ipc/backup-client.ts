/**
 * Typed backup and package-check client (T25).
 *
 * Backup and package-check commands are preferences-scope transport primitives
 * (not §2.9 business commands), so they ride the raw transport and unwrap the
 * same `Result<T>` envelope as the T23 glossary/history clients.
 */

import { parseResult, unwrap } from "./envelope";
import type { IpcTransport } from "./subscription";

export interface BackupSummary {
  readonly name: string;
  readonly created_at: string;
  readonly data_schema_version: number;
  readonly asset_count: number;
  readonly total_byte_size: number;
}

export interface BackupReport {
  readonly name: string;
  readonly created_at: string;
  readonly data_schema_version: number;
  readonly database_byte_size: number;
  readonly asset_count: number;
  readonly total_byte_size: number;
}

export interface VerifyReport {
  readonly name: string;
  readonly data_schema_version: number;
  readonly asset_count: number;
  readonly total_byte_size: number;
  readonly compatible: boolean;
}

export interface RestoreReport {
  readonly name: string;
  readonly verified: boolean;
  readonly schema_compatible: boolean;
  readonly asset_count: number;
  readonly action: "restart_required";
}

export interface PackageCheck {
  readonly name: string;
  readonly passed: boolean;
  readonly detail: string;
}

export type PackageAction = "replace" | "rebuild" | "downgrade" | "incompatible";

export interface PackageCheckReport {
  readonly compatible: boolean;
  readonly action: PackageAction;
  readonly current_version: string;
  readonly candidate_version: string;
  readonly checks: readonly PackageCheck[];
}

export interface BackupClient {
  list(): Promise<BackupSummary[]>;
  create(): Promise<BackupReport>;
  verify(name: string): Promise<VerifyReport>;
  restore(name: string): Promise<RestoreReport>;
  checkPackage(content: string, artifactPath?: string): Promise<PackageCheckReport>;
}

async function call<T>(
  transport: IpcTransport,
  command: string,
  args: Readonly<Record<string, unknown>>,
): Promise<T> {
  return unwrap(parseResult<T>(await transport.invoke(command, args)));
}

export function createBackupClient(transport: IpcTransport): BackupClient {
  return {
    list() {
      return call<{ items: BackupSummary[] }>(transport, "backup_list", {}).then(
        (reply) => reply.items,
      );
    },
    create() {
      return call<BackupReport>(transport, "backup_create", {});
    },
    verify(name) {
      return call<VerifyReport>(transport, "backup_verify", { name });
    },
    restore(name) {
      return call<RestoreReport>(transport, "backup_restore", { name });
    },
    checkPackage(content, artifactPath) {
      const args: Record<string, unknown> = { content };
      if (artifactPath !== undefined) args.artifact_path = artifactPath;
      return call<PackageCheckReport>(transport, "package_check", args);
    },
  };
}
