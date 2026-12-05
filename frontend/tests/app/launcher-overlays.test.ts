import { describe, expect, it } from "vitest";

import { launcherOverlays } from "../../src/app/launcher-overlays";
import type { GlossaryClient } from "../../src/ipc/glossary-client";
import type { HistoryClient } from "../../src/ipc/history-client";

const glossary: GlossaryClient = {
  list: async () => [],
  upsert: async () => {
    throw new Error("unused");
  },
  remove: async () => {},
};

const history: HistoryClient = { list: async () => [] };

function ids(clients: Parameters<typeof launcherOverlays>[0]): string[] {
  return launcherOverlays(clients).map((overlay) => overlay.id);
}

describe("launcher overlay composition", () => {
  it("offers nothing when no client is wired", () => {
    expect(launcherOverlays({})).toEqual([]);
  });

  it("maps each wired client to the launcher's toggle and panel", () => {
    const overlays = launcherOverlays({ glossary, history });
    expect(overlays.map((overlay) => overlay.label)).toEqual(["术语", "历史"]);
    expect(overlays.map((overlay) => overlay.toggleTestId)).toEqual([
      "launcher-glossary-toggle",
      "launcher-history-toggle",
    ]);
    expect(overlays.map((overlay) => overlay.panelTestId)).toEqual([
      "launcher-glossary",
      "launcher-history-panel",
    ]);
  });

  it("omits an overlay whose client is missing", () => {
    expect(ids({ glossary })).toEqual(["glossary"]);
    expect(ids({ history })).toEqual(["history"]);
  });
});
