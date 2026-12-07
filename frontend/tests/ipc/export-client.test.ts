import { describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

import { invoke } from "@tauri-apps/api/core";

import { createExportSaveClient } from "../../src/ipc/export-client";

const DOCUMENT_ID = "019ba100-0000-7000-8000-000000000001";

describe("export save client", () => {
  it("sends the camelCase command arguments Tauri decodes", async () => {
    vi.mocked(invoke).mockResolvedValue({ status: "saved", file_name: "样本.srt" });
    const client = createExportSaveClient();

    await expect(client(DOCUMENT_ID, "srt")).resolves.toEqual({
      status: "saved",
      file_name: "样本.srt",
    });
    expect(invoke).toHaveBeenCalledWith("desktop_save_export", {
      documentId: DOCUMENT_ID,
      outputFormat: "srt",
    });
  });

  it("rejects a payload outside the closed status set", async () => {
    vi.mocked(invoke).mockResolvedValue({ status: "done", file_name: null });
    const client = createExportSaveClient();
    await expect(client(DOCUMENT_ID, "json")).rejects.toThrow("unexpected payload");
  });
});
