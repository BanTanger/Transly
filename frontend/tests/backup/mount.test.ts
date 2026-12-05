import { describe, expect, it, vi } from "vitest";

import type { MountContext } from "../../src/app/mount-contract";
import { mountBackup, type BackupMountContext } from "../../src/features/backup/mount";
import type {
  BackupClient,
  BackupSummary,
  PackageCheckReport,
} from "../../src/ipc/backup-client";

function base(root: HTMLElement): MountContext {
  return {
    root,
    ipc: {
      call: async () => {
        throw new Error("unused");
      },
      subscribe: () => {
        throw new Error("unused");
      },
    },
    settings: {
      get: async () => {
        throw new Error("unused");
      },
      set: async () => {
        throw new Error("unused");
      },
      reset: async () => {
        throw new Error("unused");
      },
    },
    providers: {
      list: async () => ({ items: [], default_profile_id: null }),
      get: async () => {
        throw new Error("unused");
      },
      upsert: async () => {
        throw new Error("unused");
      },
      setSecret: async () => {
        throw new Error("unused");
      },
      clearSecret: async () => {
        throw new Error("unused");
      },
      test: async () => {
        throw new Error("unused");
      },
    },
    openPreferences: async () => {},
    windowLabel: "preferences",
    title: "Transly",
  };
}

function summary(name: string): BackupSummary {
  return {
    name,
    created_at: "2026-12-05T00:00:00.000Z",
    data_schema_version: 2,
    asset_count: 3,
    total_byte_size: 128,
  };
}

function compatibleReport(): PackageCheckReport {
  return {
    compatible: true,
    action: "replace",
    current_version: "0.1.0",
    candidate_version: "0.2.0",
    checks: [{ name: "arch", passed: true, detail: "aarch64" }],
  };
}

function client(overrides: Partial<BackupClient> = {}): BackupClient {
  return {
    list: async () => [summary("backup-1")],
    create: async () => ({
      name: "backup-2",
      created_at: "2026-12-05T00:00:00.000Z",
      data_schema_version: 2,
      database_byte_size: 64,
      asset_count: 2,
      total_byte_size: 128,
    }),
    verify: async () => ({
      name: "backup-1",
      data_schema_version: 2,
      asset_count: 3,
      total_byte_size: 128,
      compatible: true,
    }),
    restore: async () => ({
      name: "backup-1",
      verified: true,
      schema_compatible: true,
      asset_count: 3,
      action: "restart_required",
    }),
    checkPackage: async () => compatibleReport(),
    ...overrides,
  };
}

describe("backup view", () => {
  it("lists backups and unmounts cleanly", async () => {
    const root = document.createElement("div");
    const context: BackupMountContext = { ...base(root), backup: client() };
    const unmount = mountBackup(context);

    await vi.waitFor(() =>
      expect(root.querySelectorAll(".backup-item")).toHaveLength(1),
    );
    expect(root.querySelector(".backup-item-name")?.textContent).toBe("backup-1");

    unmount();
    expect(root.childElementCount).toBe(0);
  });

  it("creates a backup and refreshes the list", async () => {
    const list = vi.fn(async () => [summary("backup-1")]);
    const create = vi.fn(async () => ({
      name: "backup-2",
      created_at: "2026-12-05T00:00:00.000Z",
      data_schema_version: 2,
      database_byte_size: 64,
      asset_count: 2,
      total_byte_size: 128,
    }));
    const root = document.createElement("div");
    const context: BackupMountContext = { ...base(root), backup: client({ list, create }) };
    mountBackup(context);

    await vi.waitFor(() =>
      expect(root.querySelectorAll(".backup-item")).toHaveLength(1),
    );
    root.querySelector<HTMLButtonElement>(".backup-create")!.click();

    await vi.waitFor(() => expect(create).toHaveBeenCalledTimes(1));
    await vi.waitFor(() =>
      expect(root.querySelector(".backup-status")?.textContent).toContain("backup-2"),
    );
  });

  it("reports an incompatible package check", async () => {
    const checkPackage = vi.fn(async () => ({
      compatible: false,
      action: "incompatible" as const,
      current_version: "0.1.0",
      candidate_version: "0.2.0",
      checks: [
        { name: "arch", passed: false, detail: "x86_64 does not match this host (aarch64)" },
      ],
    }));
    const root = document.createElement("div");
    const context: BackupMountContext = { ...base(root), backup: client({ checkPackage }) };
    mountBackup(context);

    const input = root.querySelector<HTMLTextAreaElement>(".backup-check-input")!;
    input.value = '{"product":"Transly"}';
    root.querySelector<HTMLButtonElement>(".backup-check-run")!.click();

    await vi.waitFor(() =>
      expect(root.querySelector(".backup-check-result")?.textContent).toContain("不兼容"),
    );
  });
});
