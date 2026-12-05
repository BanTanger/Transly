import { describe, expect, it } from "vitest";

import type { GlossaryTerm } from "../../src/generated/types";
import { ok } from "../../src/ipc/envelope";
import { createGlossaryClient } from "../../src/ipc/glossary-client";
import { createHistoryClient, type HistorySummary } from "../../src/ipc/history-client";
import { createPortableClient } from "../../src/ipc/portable-client";
import { FakeTransport } from "../ipc/fake-transport";

function term(source: string, target: string): GlossaryTerm {
  return {
    id: `term-${source}`,
    source_lang: "en",
    target_lang: "zh-Hans",
    source,
    target,
    match_mode: "exact",
    case_sensitive: false,
    note: "",
    enabled: true,
    revision: 1,
    updated_at: "2026-12-04T00:00:00.000Z",
  };
}

function summary(title: string): HistorySummary {
  return {
    id: `history-${title}`,
    kind: "text",
    title,
    saved_at: "2026-12-04T00:00:00.000Z",
    item_count: 1,
    snapshot_hash: `sha256:${"00".repeat(32)}`,
  };
}

describe("glossary client", () => {
  it("lists, upserts and removes through the transport", async () => {
    const transport = new FakeTransport()
      .on("glossary_list", () => ok({ items: [term("dog", "狗")] }))
      .on("glossary_upsert", () => ok(term("cat", "猫")))
      .on("glossary_delete", () => ok({ deleted: true }));
    const client = createGlossaryClient(transport);

    await expect(client.list("en", "zh-Hans")).resolves.toEqual([term("dog", "狗")]);
    expect(transport.calls[0]).toMatchObject({
      command: "glossary_list",
      args: { source_lang: "en", target_lang: "zh-Hans" },
    });

    await expect(
      client.upsert({ source_lang: "en", target_lang: "zh-Hans", source: "cat", target: "猫", match_mode: "exact" }),
    ).resolves.toEqual(term("cat", "猫"));

    await expect(client.remove("term-dog")).resolves.toBeUndefined();
    expect(transport.commands()).toEqual([
      "glossary_list",
      "glossary_upsert",
      "glossary_delete",
    ]);
  });
});

describe("history client", () => {
  it("lists with a query", async () => {
    const transport = new FakeTransport().on("history_list", () =>
      ok({ items: [summary("示例")] }),
    );
    const client = createHistoryClient(transport);

    await expect(client.list("示例")).resolves.toEqual([summary("示例")]);
    expect(transport.calls[0]).toMatchObject({
      command: "history_list",
      args: { query: "示例" },
    });
  });
});

describe("portable client", () => {
  it("exports and imports one kind at a time", async () => {
    const transport = new FakeTransport()
      .on("portable_export", () =>
        ok({ content: "{}", file_name: "transly-settings.json", kind: "settings" }),
      )
      .on("portable_import", () => ok({ revision: 2 }));
    const client = createPortableClient(transport);

    await expect(client.exportJson("settings")).resolves.toMatchObject({
      file_name: "transly-settings.json",
    });
    await expect(client.importJson("settings", "{}")).resolves.toEqual({ revision: 2 });
    expect(transport.commands()).toEqual(["portable_export", "portable_import"]);
  });
});
