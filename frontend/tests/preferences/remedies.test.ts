import { describe, expect, it } from "vitest";

import { EMPTY_LIST, remedyFor } from "../../src/features/preferences/desktop/remedies";

const DOMAINS = [
  "DEPENDENCY_MISSING",
  "MODEL_MISSING",
  "MODEL_CORRUPT",
  "MODEL_SERVICE_UNAVAILABLE",
  "MODEL_OPERATION_FAILED",
  "CHECKSUM_MISMATCH",
  "NETWORK_OFFLINE",
  "NETWORK_RETRY_EXHAUSTED",
  "PERMISSION_DENIED",
  "PATH_DENIED",
  "LICENSE_REQUIRED",
  "INVALID_ARGUMENT",
  EMPTY_LIST,
];

describe("error remedies", () => {
  it("gives each owned error domain copy and at least one executable action", () => {
    for (const code of DOMAINS) {
      const remedy = remedyFor(code);
      expect(remedy.title.length, code).toBeGreaterThan(0);
      expect(remedy.detail.length, code).toBeGreaterThan(0);
      expect(remedy.actions.length, code).toBeGreaterThan(0);
      for (const action of remedy.actions) {
        expect(action.label.length).toBeGreaterThan(0);
      }
    }
  });

  it("routes each domain to the action the user can take", () => {
    expect(remedyFor("MODEL_MISSING").actions.map((action) => action.kind)).toContain("download");
    expect(remedyFor("MODEL_CORRUPT").actions.map((action) => action.kind)).toContain("retry");
    expect(remedyFor("NETWORK_OFFLINE").actions.map((action) => action.kind)).toContain("resume");
    expect(remedyFor("PERMISSION_DENIED").actions).toContainEqual(
      expect.objectContaining({ kind: "open_system_settings", pane: "screen" }),
    );
    const emptyKinds = remedyFor(EMPTY_LIST).actions.map((action) => action.kind);
    expect(emptyKinds).toContain("refresh");
    expect(emptyKinds).toContain("install");
    expect(emptyKinds).toContain("import");
    expect(remedyFor("INVALID_ARGUMENT").actions.map((action) => action.kind)).toContain("refresh");
    expect(remedyFor("LICENSE_REQUIRED").actions.map((action) => action.kind)).toContain(
      "accept_license",
    );
  });

  it("never renders a raw code, exception, path or secret", () => {
    for (const code of [...DOMAINS, "SOMETHING_UNEXPECTED", ""]) {
      const remedy = remedyFor(code);
      const text = `${remedy.title} ${remedy.detail} ${remedy.actions.map((a) => a.label).join(" ")}`;
      expect(text, code).not.toMatch(/\/Users\/|sk-|Bearer |token=|Error:|panicked/);
      if (code.length > 0) expect(text, code).not.toContain(code);
    }
  });

  it("falls back safely for a missing code", () => {
    expect(remedyFor(null).actions.length).toBeGreaterThan(0);
    expect(remedyFor(undefined).title).toBe("操作未完成");
  });
});
