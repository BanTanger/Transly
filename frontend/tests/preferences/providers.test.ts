import { describe, expect, it, vi } from "vitest";

import providers, { mountProviderSection } from "../../src/features/preferences/providers/mount";
import { mountPreferences } from "../../src/features/preferences/mount";
import type { MountContext } from "../../src/app/mount-contract";
import type { ProviderProfile, Settings } from "../../src/generated/types";
import { failure, ok } from "../../src/ipc/envelope";
import { createProviderClient } from "../../src/ipc/provider-client";
import { createSettingsClient } from "../../src/ipc/settings-client";
import { defaultSettings } from "../contracts/default-settings.generated";
import { FakeTransport } from "../ipc/fake-transport";

const STORED_PROFILE: ProviderProfile = {
  api_key_ref: "keychain:transly/provider",
  auth_style: "bearer",
  base_url: "https://api.deepseek.com/v1",
  capabilities: {
    effort_levels: [],
    json_object: false,
    json_schema: false,
    max_context: 65536,
    stream: true,
    thinking_toggle: false,
    vision: false,
  },
  created_at: "2026-12-05T00:00:00.000Z",
  defaults: {
    effort: "none",
    max_tokens: 4096,
    response_format: "none",
    temperature: 0.2,
    thinking: false,
  },
  enabled: true,
  headers: {},
  id: "019ba100-0000-7000-8000-0000000000aa",
  kind: "cloud",
  limits: { concurrency: null, rpd: null, rpm: null, tpm: null },
  model_ref: null,
  models: { fast: null, structured: null, translate: "deepseek-chat", vision: null },
  name: "DeepSeek",
  pricing: { cache_read: null, currency: "USD", input: null, output: null },
  protocol: "openai-chat",
  revision: 1,
  runtime: null,
  transport: { max_retries: 2, proxy_ref: null, timeout_ms: 60000 },
  updated_at: "2026-12-05T00:00:01.000Z",
};

const NEW_PROFILE_ID = "019ba100-0000-7000-8000-0000000000bb";

type TestFailure = readonly [
  "PROVIDER_DISABLED" | "INPUT_REQUIRED",
  string,
];

interface Harness {
  readonly transport: FakeTransport;
  readonly root: HTMLElement;
  readonly unmount: () => void;
}

function harness(
  options: {
    profile?: ProviderProfile;
    settings?: Settings;
    testFailure?: TestFailure;
  } = {},
): Harness {
  const profile = options.profile ?? null;
  const settings = options.settings ?? defaultSettings;
  const transport = new FakeTransport()
    .on("settings_get", () => ok(settings))
    .on("settings_set", (args) => ok(args["value"]))
    .on("provider_list", () =>
      ok({
        items: profile === null ? [] : [profile],
        default_profile_id: profile?.id ?? null,
      }),
    )
    .on("provider_upsert", (args) =>
      ok({
        ...STORED_PROFILE,
        ...args,
        models: { ...STORED_PROFILE.models, translate: args["model"] },
        headers: { "Ocp-Apim-Subscription-Region": args["region"] },
        id: typeof args["id"] === "string" ? args["id"] : NEW_PROFILE_ID,
      }),
    )
    .on("provider_set_secret", () => ok(null))
    .on("provider_clear_secret", () => ok(null))
    .on("provider_test", () =>
      options.testFailure === undefined
        ? ok({
            profile_id: profile?.id ?? NEW_PROFILE_ID,
            protocol: "openai-chat",
            auth_style: "bearer",
            chat_path: "/chat/completions",
            cloud_enabled: true,
            has_secret: true,
            status: 200,
          })
        : failure(options.testFailure[0], options.testFailure[1]),
    );

  const ipc = {
    call: async () => {
      throw new Error("unused");
    },
    subscribe: () => {
      throw new Error("unused");
    },
  };
  const context: MountContext = {
    root: document.createElement("div"),
    ipc,
    settings: createSettingsClient(transport),
    providers: createProviderClient(transport),
    openPreferences: async () => {},
    windowLabel: "preferences",
    title: "Transly",
  };
  document.body.append(context.root);

  const unmount = mountProviderSection(context.root, context);
  return {
    transport,
    root: context.root,
    unmount: () => {
      unmount();
      context.root.remove();
    },
  };
}

function control<T extends HTMLElement>(root: HTMLElement, testid: string): T {
  const node = root.querySelector<T>(`[data-testid="${testid}"]`);
  if (node === null) throw new Error(`missing ${testid}`);
  return node;
}

function status(root: HTMLElement): string {
  return control(root, "provider-status").textContent ?? "";
}

function commands(transport: FakeTransport): string[] {
  return transport.calls.map((call) => call.command);
}

function presets(root: HTMLElement): HTMLButtonElement[] {
  return [...control(root, "provider-presets").querySelectorAll<HTMLButtonElement>("button")];
}

function pressedPreset(root: HTMLElement): string | null {
  return (
    presets(root).find((chip) => chip.getAttribute("aria-pressed") === "true")?.dataset[
      "presetId"
    ] ?? null
  );
}

function nextTask(): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, 0);
  });
}

describe("provider sub-view", () => {
  it("renders the contracted controls and presets", async () => {
    const { root, transport, unmount } = harness({ profile: STORED_PROFILE });

    const view = control(root, "provider-view");
    expect(view.tagName).toBe("SECTION");
    await vi.waitFor(() => expect(pressedPreset(root)).toBe("deepseek"));

    const chips = presets(root);
    expect(chips.map((chip) => chip.dataset["presetId"])).toEqual([
      "google-free",
      "microsoft-free",
      "deepseek",
      "openai",
      "openai-responses",
      "anthropic",
      "gemini",
      "google",
      "microsoft",
      "custom",
    ]);
    expect(chips.map((chip) => chip.textContent)).toEqual([
      "Google 翻译（免费）",
      "Microsoft 翻译（免费）",
      "DeepSeek",
      "OpenAI",
      "OpenAI Responses",
      "Anthropic",
      "Gemini",
      "Google 翻译",
      "Microsoft 翻译",
      "自定义",
    ]);
    expect(chips.filter((chip) => chip.getAttribute("aria-pressed") === "true")).toEqual([
      chips[2],
    ]);
    expect(control(root, "provider-presets").getAttribute("role")).toBe("group");
    expect(control<HTMLInputElement>(root, "provider-base-url").value).toBe(
      "https://api.deepseek.com/v1",
    );
    expect(control<HTMLInputElement>(root, "provider-model").value).toBe("deepseek-chat");
    expect(control<HTMLInputElement>(root, "provider-key").type).toBe("password");
    expect(control<HTMLInputElement>(root, "provider-key").value).toBe("");
    expect(control<HTMLButtonElement>(root, "provider-save").textContent).toBe("保存并设为默认");
    expect(control<HTMLButtonElement>(root, "provider-test").textContent).toBe("测试连接");
    expect(control<HTMLButtonElement>(root, "provider-clear").textContent).toBe("删除密钥");
    expect(control<HTMLInputElement>(root, "cloud-toggle").type).toBe("checkbox");
    expect(commands(transport)).toEqual(expect.arrayContaining(["settings_get", "provider_list"]));

    unmount();
  });

  it("marks 自定义 and keeps the stored values when no preset matches", async () => {
    const custom: ProviderProfile = {
      ...STORED_PROFILE,
      base_url: "https://gateway.example.com/v1",
      models: { ...STORED_PROFILE.models, translate: "my-own-model" },
      name: "自建网关",
    };
    const { root, unmount } = harness({ profile: custom });

    await vi.waitFor(() => expect(pressedPreset(root)).toBe("custom"));
    expect(control<HTMLInputElement>(root, "provider-base-url").value).toBe(
      "https://gateway.example.com/v1",
    );
    expect(control<HTMLInputElement>(root, "provider-model").value).toBe("my-own-model");

    unmount();
  });

  it("switches from free MT to an OpenAI-compatible endpoint without a dummy key", async () => {
    const { root, transport, unmount } = harness({ profile: STORED_PROFILE });
    await vi.waitFor(() => expect(pressedPreset(root)).toBe("deepseek"));
    control<HTMLButtonElement>(root, "provider-preset-google-free").click();
    control<HTMLButtonElement>(root, "provider-preset-custom").click();
    const model = control<HTMLInputElement>(root, "provider-model");
    expect(model.closest("label")?.style.display).toBe("");
    model.value = "local";
    control<HTMLInputElement>(root, "provider-base-url").value = "http://127.0.0.1:8080/v1";
    const auth = control<HTMLSelectElement>(root, "provider-auth");
    auth.value = "none";
    auth.dispatchEvent(new Event("change"));
    expect(control(root, "provider-key").closest("label")?.style.display).toBe("none");
    control<HTMLButtonElement>(root, "provider-save").click();
    await vi.waitFor(() => expect(status(root)).toBe("已保存，无需密钥"));
    expect(transport.calls.find((call) => call.command === "provider_upsert")?.args).toMatchObject({
      protocol: "openai-chat",
      model: "local",
      auth_style: "none",
    });
    expect(commands(transport)).not.toContain("provider_set_secret");
    unmount();
  });

  it.each([
    ["deepseek", "openai-chat", "bearer"],
    ["openai", "openai-chat", "bearer"],
    ["openai-responses", "openai-responses", "bearer"],
    ["gemini", "gemini-native", "query-key"],
  ])("saves the %s preset with its own wire protocol", async (id, protocol, auth) => {
    const { root, transport, unmount } = harness();
    await nextTask();
    control<HTMLButtonElement>(root, `provider-preset-${id}`).click();
    control<HTMLInputElement>(root, "provider-key").value = "test-key";
    control<HTMLButtonElement>(root, "provider-save").click();
    await vi.waitFor(() => expect(status(root)).toContain("已保存"));
    expect(transport.calls.find((call) => call.command === "provider_upsert")?.args).toMatchObject({
      protocol,
      auth_style: auth,
    });
    unmount();
  });

  it("never probes the previous profile for an unsaved preset or key", async () => {
    const { root, transport, unmount } = harness({ profile: STORED_PROFILE });
    await vi.waitFor(() => expect(pressedPreset(root)).toBe("deepseek"));
    const test = control<HTMLButtonElement>(root, "provider-test");
    const key = control<HTMLInputElement>(root, "provider-key");
    key.value = "unsaved";
    test.click();
    expect(status(root)).toBe("请先保存配置");
    control<HTMLButtonElement>(root, "provider-preset-gemini").click();
    expect(key.value).toBe("");
    test.click();
    expect(status(root)).toBe("请先保存配置");
    expect(commands(transport)).not.toContain("provider_test");
    key.value = "new-key";
    control<HTMLButtonElement>(root, "provider-save").click();
    await vi.waitFor(() => expect(status(root)).toContain("已保存"));
    test.click();
    await vi.waitFor(() => expect(status(root)).toContain("HTTP 200"));
    const secret = transport.calls.find((call) => call.command === "provider_set_secret");
    expect(transport.calls.find((call) => call.command === "provider_test")?.args).toEqual({
      profile_id: secret?.args["profile_id"],
      probe: true,
    });
    unmount();
  });

  it("saves with the existing profile id, stores the key and clears the key input", async () => {
    const { root, transport, unmount } = harness({ profile: STORED_PROFILE });
    await vi.waitFor(() => expect(pressedPreset(root)).toBe("deepseek"));

    const key = control<HTMLInputElement>(root, "provider-key");
    key.value = "sk-typed-key";
    control<HTMLButtonElement>(root, "provider-save").click();

    await vi.waitFor(() => expect(status(root)).toContain("已保存"));

    const upsert = transport.calls.find((call) => call.command === "provider_upsert");
    expect(upsert?.args).toMatchObject({
      id: STORED_PROFILE.id,
      name: "DeepSeek",
      protocol: "openai-chat",
      base_url: "https://api.deepseek.com/v1",
      model: "deepseek-chat",
    });
    const secret = transport.calls.find((call) => call.command === "provider_set_secret");
    expect(secret?.args).toEqual({ profile_id: STORED_PROFILE.id, secret: "sk-typed-key" });
    expect(key.value).toBe("");

    unmount();
  });

  it("omits the id when no profile exists and still stores the secret", async () => {
    const { root, transport, unmount } = harness();
    await vi.waitFor(() => expect(commands(transport)).toContain("provider_list"));

    const baseUrl = control<HTMLInputElement>(root, "provider-base-url");
    const model = control<HTMLInputElement>(root, "provider-model");
    const key = control<HTMLInputElement>(root, "provider-key");
    baseUrl.value = "https://api.example.com/v1";
    model.value = "gpt-4o-mini";
    key.value = "sk-new-key";
    control<HTMLButtonElement>(root, "provider-save").click();

    await vi.waitFor(() => expect(status(root)).toContain("已保存"));

    const upsert = transport.calls.find((call) => call.command === "provider_upsert");
    expect(upsert?.args).not.toHaveProperty("id");
    expect(upsert?.args).toMatchObject({
      base_url: "https://api.example.com/v1",
      model: "gpt-4o-mini",
    });
    expect(transport.calls.find((call) => call.command === "provider_set_secret")?.args).toEqual({
      profile_id: NEW_PROFILE_ID,
      secret: "sk-new-key",
    });
    expect(key.value).toBe("");

    unmount();
  });

  it("refuses an empty key and makes no command", async () => {
    const { root, transport, unmount } = harness({ profile: STORED_PROFILE });
    await vi.waitFor(() => expect(pressedPreset(root)).toBe("deepseek"));
    transport.calls.length = 0;

    control<HTMLButtonElement>(root, "provider-save").click();
    await vi.waitFor(() => expect(status(root)).toBe("请先填写 API Key"));
    expect(transport.calls).toHaveLength(0);

    unmount();
  });

  it("writes the cloud toggle as the full Settings value", async () => {
    const settings: Settings = { ...defaultSettings, cloud_enabled: true };
    const { root, transport, unmount } = harness({ settings, profile: STORED_PROFILE });

    const toggle = control<HTMLInputElement>(root, "cloud-toggle");
    await vi.waitFor(() => expect(toggle.checked).toBe(true));
    transport.calls.length = 0;

    toggle.click();
    await vi.waitFor(() =>
      expect(transport.calls.map((call) => call.command)).toContain("settings_set"),
    );

    const write = transport.calls.find((call) => call.command === "settings_set");
    expect(write?.args["value"]).toEqual({ ...defaultSettings, cloud_enabled: false });
    await vi.waitFor(() => expect(toggle.checked).toBe(false));

    unmount();
  });

  it("maps typed test failures to Chinese copy instead of the raw code", async () => {
    const cases: readonly [TestFailure, string][] = [
      [["PROVIDER_DISABLED", "provider.cloud_disabled"], "云端已关闭，需在下方开启"],
      [["INPUT_REQUIRED", "provider.missing_secret"], "请先填写 API Key"],
    ];
    for (const [testFailure, expected] of cases) {
      const { root, unmount } = harness({ profile: STORED_PROFILE, testFailure });
      await vi.waitFor(() => expect(pressedPreset(root)).toBe("deepseek"));

      control<HTMLButtonElement>(root, "provider-test").click();
      await vi.waitFor(() => expect(status(root)).toBe(expected));
      expect(status(root)).not.toContain(testFailure[0]);

      unmount();
    }
  });

  it("clears the secret through the stored profile", async () => {
    const { root, transport, unmount } = harness({ profile: STORED_PROFILE });
    await vi.waitFor(() => expect(pressedPreset(root)).toBe("deepseek"));

    control<HTMLButtonElement>(root, "provider-clear").click();
    await vi.waitFor(() => expect(status(root)).toBe("已清除密钥"));
    expect(transport.calls.find((call) => call.command === "provider_clear_secret")?.args).toEqual({
      profile_id: STORED_PROFILE.id,
    });

    unmount();
  });

  it("fills the chosen preset and saves its protocol", async () => {
    const { root, transport, unmount } = harness();
    await vi.waitFor(() => expect(commands(transport)).toContain("provider_list"));

    const preset = control<HTMLButtonElement>(root, "provider-preset-anthropic");
    preset.click();
    expect(pressedPreset(root)).toBe("anthropic");

    const baseUrl = control<HTMLInputElement>(root, "provider-base-url");
    const model = control<HTMLInputElement>(root, "provider-model");
    expect(baseUrl.value).toBe("https://api.anthropic.com/v1");
    expect(model.value).toBe("claude-3-5-sonnet-latest");

    control<HTMLInputElement>(root, "provider-key").value = "sk-anthropic";
    control<HTMLButtonElement>(root, "provider-save").click();
    await vi.waitFor(() => expect(status(root)).toContain("已保存"));

    expect(transport.calls.find((call) => call.command === "provider_upsert")?.args).toMatchObject({
      name: "Anthropic",
      protocol: "anthropic-messages",
      base_url: "https://api.anthropic.com/v1",
      model: "claude-3-5-sonnet-latest",
    });

    unmount();
  });

  it("selects the Google preset, hides the model row and saves without a region", async () => {
    const { root, transport, unmount } = harness();
    await vi.waitFor(() => expect(commands(transport)).toContain("provider_list"));

    const preset = control<HTMLButtonElement>(root, "provider-preset-google");
    preset.click();
    expect(pressedPreset(root)).toBe("google");

    expect(control<HTMLInputElement>(root, "provider-base-url").value).toBe(
      "https://translation.googleapis.com/language/translate/v2",
    );
    expect(control<HTMLInputElement>(root, "provider-model").closest("label")?.style.display).toBe(
      "none",
    );
    expect(control<HTMLSelectElement>(root, "provider-auth").closest("label")?.style.display).toBe(
      "none",
    );
    expect(control<HTMLInputElement>(root, "provider-region").closest("label")?.style.display).toBe(
      "none",
    );
    const note = control(root, "provider-mt-note");
    expect(note.style.display).toBe("");
    expect(note.textContent).toBe("机器翻译不支持术语表与质量档位。");

    control<HTMLInputElement>(root, "provider-key").value = "AIza-google-key";
    control<HTMLButtonElement>(root, "provider-save").click();
    await vi.waitFor(() => expect(status(root)).toContain("已保存"));

    const upsert = transport.calls.find((call) => call.command === "provider_upsert");
    expect(upsert?.args).toMatchObject({
      name: "Google 翻译",
      protocol: "google-translate",
      base_url: "https://translation.googleapis.com/language/translate/v2",
      model: "nmt",
      auth_style: "query-key",
    });
    expect(upsert?.args).not.toHaveProperty("region");

    unmount();
  });

  it("saves a free preset without a key and states the endpoint can vanish", async () => {
    const { root, transport, unmount } = harness();
    await vi.waitFor(() => expect(commands(transport)).toContain("provider_list"));

    const preset = control<HTMLButtonElement>(root, "provider-preset-google-free");
    preset.click();
    expect(pressedPreset(root)).toBe("google-free");

    expect(control<HTMLInputElement>(root, "provider-base-url").value).toBe(
      "https://clients5.google.com/translate_a/t",
    );
    expect(control<HTMLInputElement>(root, "provider-key").closest("label")?.style.display).toBe(
      "none",
    );
    expect(control<HTMLButtonElement>(root, "provider-clear").style.display).toBe("none");
    const note = control(root, "provider-mt-note");
    expect(note.style.display).toBe("");
    expect(note.textContent).toContain("未公开");
    expect(note.textContent).toContain("随时可能失效");

    transport.calls.length = 0;
    control<HTMLButtonElement>(root, "provider-save").click();
    await vi.waitFor(() => expect(status(root)).toBe("已保存，无需密钥"));

    const upsert = transport.calls.find((call) => call.command === "provider_upsert");
    expect(upsert?.args).toMatchObject({
      name: "Google 翻译（免费）",
      protocol: "google-web",
      base_url: "https://clients5.google.com/translate_a/t",
      model: "nmt",
      auth_style: "none",
    });
    expect(commands(transport)).not.toContain("provider_set_secret");

    unmount();
  });

  it("switches free recipients without replacing the old route or granting consent", async () => {
    const google: ProviderProfile = {
      ...STORED_PROFILE,
      name: "Google 翻译（免费）",
      protocol: "google-web",
      base_url: "https://clients5.google.com/translate_a/t",
      api_key_ref: null,
      auth_style: "none",
    };
    const { root, transport, unmount } = harness({ profile: google });
    await vi.waitFor(() => expect(pressedPreset(root)).toBe("google-free"));
    const toggle = control<HTMLInputElement>(root, "cloud-toggle");
    expect(toggle.checked).toBe(false);
    control<HTMLButtonElement>(root, "provider-preset-microsoft-free").click();
    expect(toggle.closest("label")?.textContent).toContain(google.name);
    control<HTMLButtonElement>(root, "provider-save").click();
    await vi.waitFor(() => expect(toggle.closest("label")?.textContent).toContain("Microsoft"));
    expect(transport.calls.find((call) => call.command === "provider_upsert")?.args).not.toHaveProperty("id");
    expect(commands(transport)).not.toContain("settings_set");
    expect(commands(transport)).not.toContain("provider_test");
    expect(toggle.checked).toBe(false);
    unmount();
  });

  it("fills the Microsoft free preset with the Edge endpoint", async () => {
    const { root, transport, unmount } = harness();
    await vi.waitFor(() => expect(commands(transport)).toContain("provider_list"));

    control<HTMLButtonElement>(root, "provider-preset-microsoft-free").click();
    expect(pressedPreset(root)).toBe("microsoft-free");
    expect(control<HTMLInputElement>(root, "provider-base-url").value).toBe(
      "https://edge.microsoft.com/translate/translatetext",
    );
    expect(control<HTMLInputElement>(root, "provider-key").closest("label")?.style.display).toBe(
      "none",
    );

    transport.calls.length = 0;
    control<HTMLButtonElement>(root, "provider-save").click();
    await vi.waitFor(() => expect(status(root)).toBe("已保存，无需密钥"));
    expect(transport.calls.find((call) => call.command === "provider_upsert")?.args).toMatchObject({
      name: "Microsoft 翻译（免费）",
      protocol: "microsoft-edge",
      base_url: "https://edge.microsoft.com/translate/translatetext",
      model: "nmt",
      auth_style: "none",
    });

    unmount();
  });

  it("shows the region input and sends it with the Microsoft preset", async () => {
    const { root, transport, unmount } = harness();
    await vi.waitFor(() => expect(commands(transport)).toContain("provider_list"));

    const preset = control<HTMLButtonElement>(root, "provider-preset-microsoft");
    preset.click();
    expect(pressedPreset(root)).toBe("microsoft");

    expect(control<HTMLInputElement>(root, "provider-base-url").value).toBe(
      "https://api.cognitive.microsofttranslator.com/translate",
    );
    const region = control<HTMLInputElement>(root, "provider-region");
    expect(region.closest("label")?.style.display).toBe("");
    region.value = "eastasia";

    control<HTMLInputElement>(root, "provider-key").value = "azure-key";
    control<HTMLButtonElement>(root, "provider-save").click();
    await vi.waitFor(() => expect(status(root)).toContain("已保存"));

    const upsert = transport.calls.find((call) => call.command === "provider_upsert");
    expect(upsert?.args).toMatchObject({
      name: "Microsoft 翻译",
      protocol: "azure-translator",
      base_url: "https://api.cognitive.microsofttranslator.com/translate",
      model: "nmt",
      auth_style: "x-api-key",
      region: "eastasia",
    });

    unmount();
  });

  it("exposes the standalone feature mount", async () => {
    const transport = new FakeTransport()
      .on("settings_get", () => ok(defaultSettings))
      .on("provider_list", () => ok({ items: [], default_profile_id: null }));
    const context: MountContext = {
      root: document.createElement("div"),
      ipc: {
        call: async () => {
          throw new Error("unused");
        },
        subscribe: () => {
          throw new Error("unused");
        },
      },
      settings: createSettingsClient(transport),
      providers: createProviderClient(transport),
      openPreferences: async () => {},
    windowLabel: "preferences",
      title: "Transly",
    };
    document.body.append(context.root);

    expect(providers.id).toBe("providers");
    expect(providers.version).toBe(1);
    const unmount = providers.mount(context);
    expect(context.root.querySelector('[data-testid="provider-view"]')).not.toBeNull();
    if (typeof unmount === "function") unmount();
    expect(context.root.childElementCount).toBe(0);

    context.root.remove();
  });

  it("appears inside the language category of the preferences surface", async () => {
    const transport = new FakeTransport()
      .on("settings_get", () => ok(defaultSettings))
      .on("provider_list", () =>
        ok({ items: [STORED_PROFILE], default_profile_id: STORED_PROFILE.id }),
      );
    const context: MountContext = {
      root: document.createElement("div"),
      ipc: {
        call: async () => {
          throw new Error("unused");
        },
        subscribe: () => {
          throw new Error("unused");
        },
      },
      settings: createSettingsClient(transport),
      providers: createProviderClient(transport),
      openPreferences: async () => {},
    windowLabel: "preferences",
      title: "Transly",
    };
    document.body.append(context.root);

    const unmount = mountPreferences(context);
    await vi.waitFor(() =>
      expect(context.root.querySelectorAll(".theme-swatch")).toHaveLength(6),
    );
    expect(context.root.querySelector('[data-testid="provider-view"]')).toBeNull();

    context.root.querySelector<HTMLButtonElement>('[data-category="language"]')!.click();
    expect(context.root.querySelector('[data-testid="provider-view"]')).not.toBeNull();

    unmount();
    expect(context.root.childElementCount).toBe(0);
    context.root.remove();
  });

  it("removes every listener on unmount", async () => {
    const { root, transport, unmount } = harness({ profile: STORED_PROFILE });
    await vi.waitFor(() => expect(pressedPreset(root)).toBe("deepseek"));

    const key = control<HTMLInputElement>(root, "provider-key");
    const save = control<HTMLButtonElement>(root, "provider-save");
    const toggle = control<HTMLInputElement>(root, "cloud-toggle");
    const preset = control<HTMLButtonElement>(root, "provider-preset-openai");
    key.value = "sk-typed-key";

    unmount();
    transport.calls.length = 0;

    save.click();
    toggle.click();
    preset.click();
    await nextTask();

    expect(transport.calls).toHaveLength(0);
    expect(root.childElementCount).toBe(0);
  });
});
