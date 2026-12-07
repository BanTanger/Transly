import { describe, expect, it, vi } from "vitest";

import type { MountContext } from "../../src/app/mount-contract";
import { mountGlossary, type GlossaryMountContext } from "../../src/features/glossary/mount";
import { mountHistory, type HistoryMountContext } from "../../src/features/history/mount";
import type { GlossaryTerm, Settings } from "../../src/generated/types";
import type { GlossaryClient } from "../../src/ipc/glossary-client";
import type { HistoryClient, HistorySummary } from "../../src/ipc/history-client";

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
      get: async () => ({} as Settings),
      set: async (value: Settings) => value,
      reset: async () => ({} as Settings),
    },
    providers: {
      list: async () => {
        throw new Error("unused");
      },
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
    windowLabel: "launcher",
    title: "Transly",
  };
}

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

describe("history overlay", () => {
  it("renders at most six rows and filters by query", async () => {
    const titles = ["苹果", "香蕉", "橙子", "葡萄", "西瓜", "梨", "桃", "李"];
    const entries = titles.map(summary);
    const list = vi.fn(async (query: string | null) => {
      const needle = query?.toLowerCase() ?? "";
      return entries.filter((entry) => entry.title.toLowerCase().includes(needle)).slice(0, 6);
    });
    const client: HistoryClient = { list };
    const ctx = { ...base(document.createElement("div")), history: client } as HistoryMountContext;

    const unmount = mountHistory(ctx);

    // First screen is at most six rows.
    await vi.waitFor(() =>
      expect(ctx.root.querySelectorAll(".history-item")).toHaveLength(6),
    );

    // Typing a query narrows the list to one row.
    const search = ctx.root.querySelector<HTMLInputElement>(".history-search")!;
    search.value = "苹果";
    search.dispatchEvent(new Event("input"));
    await vi.waitFor(() =>
      expect(ctx.root.querySelectorAll(".history-item")).toHaveLength(1),
    );
    expect(list).toHaveBeenCalledWith("苹果");

    unmount();
    expect(ctx.root.childElementCount).toBe(0);
  });

  it("opens an entry through the host callback", async () => {
    const list = vi.fn(async () => [summary("示例")]);
    const onOpen = vi.fn();
    const client: HistoryClient = { list };
    const ctx = {
      ...base(document.createElement("div")),
      history: client,
      onOpen,
    } as HistoryMountContext;

    const unmount = mountHistory(ctx);
    await vi.waitFor(() =>
      expect(ctx.root.querySelectorAll(".history-item")).toHaveLength(1),
    );
    ctx.root.querySelector<HTMLButtonElement>(".history-item")!.click();
    expect(onOpen).toHaveBeenCalledWith("history-示例");

    unmount();
  });
});

describe("glossary sub-view", () => {
  it("renders terms and removes one", async () => {
    const list = vi.fn(async () => [term("dog", "狗"), term("cat", "猫")]);
    const remove = vi.fn(async () => undefined);
    const client: GlossaryClient = {
      list,
      upsert: vi.fn(async () => term("x", "y")),
      remove,
    };
    const ctx = { ...base(document.createElement("div")), glossary: client } as GlossaryMountContext;

    const unmount = mountGlossary(ctx);
    await vi.waitFor(() =>
      expect(ctx.root.querySelectorAll(".glossary-row")).toHaveLength(2),
    );

    ctx.root.querySelector<HTMLButtonElement>(".glossary-remove")!.click();
    await vi.waitFor(() => expect(remove).toHaveBeenCalledWith("term-dog"));

    unmount();
    expect(ctx.root.childElementCount).toBe(0);
  });

  it("adds a term through the form", async () => {
    const list = vi.fn(async () => [] as GlossaryTerm[]);
    const upsert = vi.fn(async () => term("dog", "狗"));
    const client: GlossaryClient = { list, upsert, remove: vi.fn(async () => undefined) };
    const ctx = { ...base(document.createElement("div")), glossary: client } as GlossaryMountContext;

    mountGlossary(ctx);
    const form = ctx.root.querySelector<HTMLFormElement>(".glossary-form")!;
    const inputs = form.querySelectorAll<HTMLInputElement>(".glossary-input");
    inputs[0]!.value = "dog";
    inputs[1]!.value = "狗";
    form.dispatchEvent(new Event("submit", { cancelable: true }));

    await vi.waitFor(() => expect(upsert).toHaveBeenCalledTimes(1));
    expect(upsert).toHaveBeenCalledWith(
      expect.objectContaining({ source: "dog", target: "狗", match_mode: "exact" }),
    );
  });
});
