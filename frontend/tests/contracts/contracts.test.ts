import { describe, expect, it } from "vitest";

import { stagePaths, stateTransitions } from "../../src/generated/rules";
import { contractsSchema } from "../../src/generated/schema";
import type { Settings } from "../../src/generated/types";
import { contractGuards, isContractName, validateContract } from "../../src/generated/validators";
import type { ContractName, ValidationResult } from "../../src/generated/validators";
import { defaultSettings } from "./default-settings.generated";
import { fixtures } from "./fixtures.generated";
import type { ContractFixture } from "./fixtures.generated";

function isRecord(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function schemaEnum(name: string): readonly string[] {
  const defs: unknown = contractsSchema["$defs"];
  if (!isRecord(defs)) throw new Error("contract schema has no $defs");
  const definition = defs[name];
  if (!isRecord(definition)) throw new Error(`missing schema definition ${name}`);
  const values = definition["enum"];
  if (!Array.isArray(values)) throw new Error(`schema definition ${name} has no enum`);
  const strings = values.filter((value): value is string => typeof value === "string");
  if (strings.length !== values.length) throw new Error(`schema enum ${name} is not string-only`);
  return strings;
}

function validateFixture(fixture: ContractFixture): ValidationResult {
  const type = fixture.type;
  if (!isContractName(type)) throw new Error(`fixture ${fixture.name} uses unknown contract ${type}`);
  return validateContract(type, fixture.value);
}

function validValue(contract: ContractName): unknown {
  const found = fixtures.find((fixture) => fixture.valid && fixture.type === contract);
  if (found === undefined) throw new Error(`no valid fixture for ${contract}`);
  return structuredClone(found.value);
}

function merge(base: unknown, patch: Readonly<Record<string, unknown>>): unknown {
  if (!isRecord(base)) throw new Error("contract value must be an object");
  return { ...base, ...patch };
}

function settingsWithSpeechBar(patch: Readonly<Record<string, unknown>>): unknown {
  const base = validValue("Settings");
  if (!isRecord(base)) throw new Error("Settings fixture must be an object");
  const desktop = base["desktop"];
  if (!isRecord(desktop)) throw new Error("Settings.desktop must be an object");
  const speechBar = desktop["speech_bar"];
  if (!isRecord(speechBar)) throw new Error("Settings.desktop.speech_bar must be an object");
  return { ...base, desktop: { ...desktop, speech_bar: { ...speechBar, ...patch } } };
}

function settingsWithTheme(theme: string): unknown {
  return merge(validValue("Settings"), { theme });
}

describe("shared contract fixtures", () => {
  for (const fixture of fixtures) {
    it(fixture.name, () => {
      const result = validateFixture(fixture);
      expect(result.valid, JSON.stringify(result.errors)).toBe(fixture.valid);
    });
  }

  it("covers the acceptance-critical contracts both ways", () => {
    for (const contract of ["Job", "JobError", "Settings"] as const) {
      const outcomes = new Set(fixtures.filter((fixture) => fixture.type === contract).map((fixture) => fixture.valid));
      expect(outcomes, contract).toEqual(new Set([true, false]));
    }
  });

  it("rejects unknown contract names", () => {
    expect(isContractName("NoSuchContract")).toBe(false);
    expect(isContractName("Settings")).toBe(true);
  });
});

describe("default settings", () => {
  it("matches the designed defaults", () => {
    const typed: Settings = defaultSettings;
    expect(typed.theme).toBe("quiet");
    expect(typed.cloud_enabled).toBe(false);
    expect(typed.history_enabled).toBe(true);
    expect(typed.desktop.auto_selection_enabled).toBe(false);
    expect(typed.desktop.start_at_login).toBe(false);
    expect(typed.desktop.audio_device_id).toBeNull();
    expect(typed.desktop.floating_ball).toEqual({ enabled: false, x: null, y: null });
    expect(typed.desktop.shortcuts).toEqual({
      launcher: "CmdOrCtrl+Shift+Space",
      selection: "CmdOrCtrl+Shift+Y",
      screenshot: null,
      speech: null,
    });
    expect(typed.desktop.speech_bar).toEqual({
      width_px: 720,
      height_px: 148,
      font_scale: 1.0,
      opacity: 92,
      text_color: "follow_theme",
      position: null,
      locked: true,
      calibration_enabled: false,
    });
  });

  it("rejects foreign or authority fields", () => {
    for (const key of ["appearance_mode", "cookies", "permanent_authorization", "config"]) {
      expect(validateContract("Settings", merge(defaultSettings, { [key]: [] })).valid, key).toBe(false);
    }
  });
});

describe("speech bar geometry and ranges", () => {
  const widths: readonly (readonly [number, boolean])[] = [
    [359, false],
    [360, true],
    [720, true],
    [1200, true],
    [1201, false],
    [720.5, false],
  ];
  for (const [width, expected] of widths) {
    it(`width ${width}`, () => {
      expect(validateContract("Settings", settingsWithSpeechBar({ width_px: width })).valid).toBe(expected);
    });
  }

  const fontScales: readonly (readonly [number, boolean])[] = [
    [0.84, false],
    [0.85, true],
    [1.0, true],
    [1.6, true],
    [1.61, false],
  ];
  for (const [fontScale, expected] of fontScales) {
    it(`font scale ${fontScale}`, () => {
      expect(validateContract("Settings", settingsWithSpeechBar({ font_scale: fontScale })).valid).toBe(expected);
    });
  }

  const opacities: readonly (readonly [number, boolean])[] = [
    [39, false],
    [40, true],
    [92, true],
    [100, true],
    [101, false],
  ];
  for (const [opacity, expected] of opacities) {
    it(`opacity ${opacity}`, () => {
      expect(validateContract("Settings", settingsWithSpeechBar({ opacity })).valid).toBe(expected);
    });
  }

  const positions: readonly (readonly [unknown, boolean])[] = [
    [{ x: 0, y: 0 }, true],
    [{ x: 0.5, y: 1 }, true],
    [{ x: -0.01, y: 0.5 }, false],
    [{ x: 0.5, y: 1.01 }, false],
    [{ x: 0.5 }, false],
  ];
  for (const [position, expected] of positions) {
    it(`position ${JSON.stringify(position)}`, () => {
      expect(validateContract("Settings", settingsWithSpeechBar({ position })).valid).toBe(expected);
    });
  }

  for (const color of ["follow_theme", "white", "black", "warm_yellow"]) {
    it(`text color ${color}`, () => {
      expect(validateContract("Settings", settingsWithSpeechBar({ text_color: color })).valid).toBe(true);
    });
  }

  it("rejects unknown text color", () => {
    expect(validateContract("Settings", settingsWithSpeechBar({ text_color: "red" })).valid).toBe(false);
  });
});

describe("theme ids", () => {
  for (const theme of ["quiet", "liquid", "paper", "swiss", "terminal", "bento"]) {
    it(`accepts ${theme}`, () => {
      expect(validateContract("Settings", settingsWithTheme(theme)).valid).toBe(true);
    });
  }

  it("rejects unknown ids", () => {
    expect(validateContract("Settings", settingsWithTheme("night")).valid).toBe(false);
  });
});

describe("stage paths", () => {
  for (const [pipeline, paths] of Object.entries(stagePaths)) {
    it(`${pipeline} accepts every registered path`, () => {
      for (const stages of paths) {
        expect(validateContract("StagePath", { pipeline, stages }).valid, JSON.stringify(stages)).toBe(true);
      }
    });

    it(`${pipeline} rejects missing, duplicate, unknown and foreign stages`, () => {
      const path = paths[0];
      if (path === undefined) throw new Error(`no stage path for ${pipeline}`);
      const serialized = new Set(paths.map((candidate) => JSON.stringify(candidate)));
      const middle = Math.floor(path.length / 2);
      const missing = [...path.slice(0, middle), ...path.slice(middle + 1)];
      const duplicate = [...path, ...path.slice(0, 1)];
      const unknown = [...path.slice(0, -1), "load_model"];
      for (const candidate of [missing, duplicate, unknown]) {
        expect(serialized.has(JSON.stringify(candidate)), JSON.stringify(candidate)).toBe(false);
        expect(validateContract("StagePath", { pipeline, stages: candidate }).valid).toBe(false);
      }

      const otherPipeline = Object.keys(stagePaths).find((name) => name !== pipeline);
      if (otherPipeline === undefined) throw new Error("schema needs at least two pipelines");
      const foreign = stagePaths[otherPipeline]?.[0];
      if (foreign === undefined) throw new Error(`no stage path for ${otherPipeline}`);
      expect(validateContract("StagePath", { pipeline, stages: foreign }).valid).toBe(false);
    });
  }
});

describe("state transitions", () => {
  it("matches the declared table for every state pair", () => {
    const states = schemaEnum("JobState");
    const legal = new Set(stateTransitions.map(([from, to]) => JSON.stringify([from, to])));
    for (const from of states) {
      for (const to of states) {
        expect(
          validateContract("StateTransition", { from, to }).valid,
          `${from} -> ${to}`,
        ).toBe(legal.has(JSON.stringify([from, to])));
      }
    }
  });
});

describe("job error domain semantics", () => {
  it("binds domain_code only to video_link", () => {
    const nullError = merge(validValue("JobError"), { domain: null, domain_code: null });
    expect(validateContract("JobError", nullError).valid).toBe(true);

    const codes = schemaEnum("VideoLinkError");
    const code = codes[0];
    if (code === undefined) throw new Error("VideoLinkError enum is empty");
    const videoError = merge(nullError, { domain: "video_link", domain_code: code });
    expect(validateContract("JobError", videoError).valid).toBe(true);

    expect(validateContract("JobError", merge(nullError, { domain: "video_link", domain_code: null })).valid).toBe(false);
    expect(validateContract("JobError", merge(nullError, { domain: null, domain_code: code })).valid).toBe(false);
    expect(validateContract("JobError", merge(videoError, { domain_code: "VL_ENGINE_CRASHED" })).valid).toBe(false);
    expect(validateContract("JobError", merge(nullError, { code: "ENGINE_NOT_READY" })).valid).toBe(false);
  });
});

describe("generated guards", () => {
  it("agree with the validators", () => {
    expect(contractGuards.Settings(defaultSettings)).toBe(true);
    expect(contractGuards.Settings({})).toBe(false);
  });
});
