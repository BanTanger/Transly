import type { FeatureMount, MountContext, Unmount } from "../../../app/mount-contract";
import { IpcCallError } from "../../../ipc/envelope";
import { messageText } from "../../../app/messages";
import type { ProviderInput } from "../../../ipc/provider-client";
import type { AuthStyle, ProviderProfile, Protocol, Settings } from "../../../generated/types";

import "./providers.css";

type PresetId =
  | "google-free"
  | "microsoft-free"
  | "deepseek"
  | "openai"
  | "openai-responses"
  | "anthropic"
  | "gemini"
  | "google"
  | "microsoft"
  | "custom";

interface Preset {
  readonly id: PresetId;
  readonly name: string;
  readonly protocol: Protocol;
  readonly baseUrl: string;
  readonly model: string;
}

const PRESETS: readonly Preset[] = [
  {
    id: "google-free",
    name: "Google 翻译（免费）",
    protocol: "google-web",
    baseUrl: "https://clients5.google.com/translate_a/t",
    model: "nmt",
  },
  {
    id: "microsoft-free",
    name: "Microsoft 翻译（免费）",
    protocol: "microsoft-edge",
    baseUrl: "https://edge.microsoft.com/translate/translatetext",
    model: "nmt",
  },
  {
    id: "deepseek",
    name: "DeepSeek",
    protocol: "openai-chat",
    baseUrl: "https://api.deepseek.com/v1",
    model: "deepseek-chat",
  },
  {
    id: "openai",
    name: "OpenAI",
    protocol: "openai-chat",
    baseUrl: "https://api.openai.com/v1",
    model: "gpt-4o-mini",
  },
  {
    id: "openai-responses",
    name: "OpenAI Responses",
    protocol: "openai-responses",
    baseUrl: "https://api.openai.com/v1",
    model: "gpt-4o-mini",
  },
  {
    id: "anthropic",
    name: "Anthropic",
    protocol: "anthropic-messages",
    baseUrl: "https://api.anthropic.com/v1",
    model: "claude-3-5-sonnet-latest",
  },
  {
    id: "gemini",
    name: "Gemini",
    protocol: "gemini-native",
    baseUrl: "https://generativelanguage.googleapis.com/v1beta",
    model: "gemini-2.0-flash",
  },
  {
    id: "google",
    name: "Google 翻译",
    protocol: "google-translate",
    baseUrl: "https://translation.googleapis.com/language/translate/v2",
    model: "nmt",
  },
  {
    id: "microsoft",
    name: "Microsoft 翻译",
    protocol: "azure-translator",
    baseUrl: "https://api.cognitive.microsofttranslator.com/translate",
    model: "nmt",
  },
  { id: "custom", name: "自定义", protocol: "openai-chat", baseUrl: "", model: "" },
];

function element<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className?: string,
  text?: string,
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (className !== undefined) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function presetById(id: string): Preset {
  return PRESETS.find((preset) => preset.id === id) ?? PRESETS[PRESETS.length - 1]!;
}

/** The header style each protocol uses by default; a gateway may need another. */
const AUTH_STYLES: readonly { value: AuthStyle; label: string }[] = [
  { value: "bearer", label: "Authorization: Bearer" },
  { value: "x-api-key", label: "x-api-key" },
  { value: "query-key", label: "URL key" },
  { value: "none", label: "无认证" },
];

function defaultAuthStyle(protocol: Protocol): AuthStyle {
  if (protocol === "anthropic-messages") return "x-api-key";
  if (protocol === "gemini-native") return "query-key";
  if (protocol === "google-translate") return "query-key";
  if (protocol === "azure-translator") return "x-api-key";
  if (isKeylessProtocol(protocol)) return "none";
  if (protocol === "llama-server") return "none";
  return "bearer";
}

/** The two free endpoints accept no key, so the form never asks for one. */
function isKeylessProtocol(protocol: Protocol): boolean {
  return protocol === "google-web" || protocol === "microsoft-edge";
}

/** All four machine-translation protocols take text only, no model turn. */
function isMachineTranslation(protocol: Protocol): boolean {
  return (
    protocol === "google-translate" ||
    protocol === "azure-translator" ||
    isKeylessProtocol(protocol)
  );
}

const MT_NOTE = "机器翻译不支持术语表与质量档位。";
const KEYLESS_MT_NOTE = "机器翻译不支持术语表与质量档位。该免费端点未公开，随时可能失效。连接失败时可选择另一项免费服务，保存后测试连接。";

/** The Chinese outcome for a typed IPC failure; never the raw code. */
function failureText(error: unknown): string {
  if (error instanceof IpcCallError) {
    if (error.messageKey === "provider.cloud_disabled") return "云端已关闭，需在下方开启";
    if (error.code === "PROVIDER_DISABLED") return messageText(error.messageKey, error.code);
    if (error.code === "INPUT_REQUIRED") return "请先填写 API Key";
    // A reachability probe failure carries a classified transport reason:
    // refused, DNS, timeout or an interrupted connection. HTTP status and body
    // parsing never fail here, so the repair is always a network one.
    if (error.code === "CLOUD_REQUEST_FAILED") return messageText(error.messageKey, error.code);
  }
  return "连接不可用";
}

/**
 * BYOK provider sub-view (T24), rendered inside the 语言 preferences category.
 *
 * The key travels one way: it is read from the password input on save, handed
 * to `provider_set_secret`, and the input is cleared. Nothing ever paints it
 * back, and a failure leaves the previous status untouched by any raw error.
 */
export function mountProviderSection(container: HTMLElement, context: MountContext): Unmount {
  let disposed = false;
  let profile: ProviderProfile | null = null;
  let profiles: readonly ProviderProfile[] = [];
  let settings: Settings | null = null;
  let protocol: Protocol = "openai-chat";
  let authStyle: AuthStyle = "bearer";
  let presetId: PresetId = "custom";
  const disposers: Unmount[] = [];

  container.textContent = "";
  const section = element("section", "providers");
  section.dataset["testid"] = "provider-view";
  section.setAttribute("aria-label", "云翻译服务");
  container.append(section);

  const title = element("h2", "providers-title", "云翻译服务");
  const hint = element(
    "p",
    "providers-hint",
    "API Key 只保存在系统凭据或本地配置文件中，不写入数据库，也不回显。",
  );

  const presetGroup = element("div", "providers-presets");
  presetGroup.dataset["testid"] = "provider-presets";
  presetGroup.setAttribute("role", "group");
  presetGroup.setAttribute("aria-label", "预设");

  const presetChips: { readonly id: PresetId; readonly button: HTMLButtonElement }[] = [];
  for (const preset of PRESETS) {
    const chip = element("button", "providers-preset", preset.name);
    chip.type = "button";
    chip.dataset["testid"] = `provider-preset-${preset.id}`;
    chip.dataset["presetId"] = preset.id;
    chip.setAttribute("aria-pressed", "false");
    presetGroup.append(chip);
    presetChips.push({ id: preset.id, button: chip });
  }

  const baseUrlInput = element("input", "providers-control");
  baseUrlInput.type = "text";
  baseUrlInput.dataset["testid"] = "provider-base-url";
  baseUrlInput.placeholder = "https://api.example.com/v1";
  baseUrlInput.autocomplete = "off";

  const modelInput = element("input", "providers-control");
  modelInput.type = "text";
  modelInput.dataset["testid"] = "provider-model";
  modelInput.placeholder = "模型名称";
  modelInput.autocomplete = "off";

  const authSelect = element("select", "providers-control");
  authSelect.dataset["testid"] = "provider-auth";
  for (const style of AUTH_STYLES) {
    const option = element("option", undefined, style.label);
    option.value = style.value;
    authSelect.append(option);
  }
  authSelect.value = authStyle;

  const regionInput = element("input", "providers-control");
  regionInput.type = "text";
  regionInput.dataset["testid"] = "provider-region";
  regionInput.placeholder = "区域，例如 eastasia（可选）";
  regionInput.autocomplete = "off";

  const keyInput = element("input", "providers-control");
  keyInput.type = "password";
  keyInput.dataset["testid"] = "provider-key";
  keyInput.placeholder = "API Key";
  keyInput.autocomplete = "off";
  keyInput.spellcheck = false;

  function row(labelText: string, control: HTMLElement): HTMLLabelElement {
    const label = element("label", "providers-row");
    label.append(element("span", "providers-label", labelText), control);
    return label;
  }

  const saveButton = element("button", "providers-button", "保存并设为默认");
  saveButton.type = "button";
  saveButton.dataset["testid"] = "provider-save";

  const testButton = element("button", "providers-button", "测试连接");
  testButton.type = "button";
  testButton.dataset["testid"] = "provider-test";

  const clearButton = element("button", "providers-button", "删除密钥");
  clearButton.type = "button";
  clearButton.dataset["testid"] = "provider-clear";

  const actions = element("div", "providers-actions");
  actions.append(saveButton, testButton, clearButton);

  const status = element("span", "providers-status");
  status.dataset["testid"] = "provider-status";
  status.setAttribute("role", "status");
  status.setAttribute("aria-live", "polite");

  const cloudLabel = element("label", "providers-toggle");
  const cloudInput = element("input", "providers-switch");
  cloudInput.type = "checkbox";
  cloudInput.dataset["testid"] = "cloud-toggle";
  const cloudPermission = element("span", "providers-label", "允许云端翻译");
  cloudLabel.append(cloudPermission, cloudInput);

  function showRecipient(): void {
    cloudPermission.textContent = profile?.kind === "cloud"
      ? `允许云端翻译。新任务会将待译内容发送给已保存的服务「${profile.name}」。`
      : "允许云端翻译。使用云端服务时，待译内容会发送给所选服务。";
  }

  const modelRow = row("模型", modelInput);
  const authRow = row("认证方式", authSelect);
  const regionRow = row("区域", regionInput);
  const keyRow = row("API Key", keyInput);
  const mtNote = element("p", "providers-hint", MT_NOTE);
  mtNote.dataset["testid"] = "provider-mt-note";

  section.append(
    title,
    hint,
    presetGroup,
    row("Base URL", baseUrlInput),
    modelRow,
    authRow,
    regionRow,
    mtNote,
    keyRow,
    actions,
    status,
    cloudLabel,
  );

  function needsKey(): boolean {
    if (protocol === "openai-chat" || protocol === "openai-responses") return authStyle !== "none";
    return !isKeylessProtocol(protocol);
  }

  /** Machine translation hides the model and auth widgets; only Azure wants a
   * region, and only machine translation shows the glossary note. The keyless
   * endpoints also hide the key widgets, since they take no secret. */
  function applyProtocolUi(): void {
    const mt = isMachineTranslation(protocol);
    const keyless = isKeylessProtocol(protocol);
    modelRow.style.display = mt ? "none" : "";
    authRow.style.display = mt ? "none" : "";
    regionRow.style.display = protocol === "azure-translator" ? "" : "none";
    keyRow.style.display = needsKey() ? "" : "none";
    clearButton.style.display = keyRow.style.display;
    mtNote.style.display = mt ? "" : "none";
    mtNote.textContent = keyless ? KEYLESS_MT_NOTE : MT_NOTE;
  }

  function setStatus(text: string): void {
    status.textContent = text;
  }

  /** Repaint which chip is pressed; the inputs are left untouched. */
  function markSelected(id: PresetId): void {
    presetId = id;
    for (const chip of presetChips) {
      const selected = chip.id === id;
      chip.button.setAttribute("aria-pressed", selected ? "true" : "false");
      chip.button.classList.toggle("is-selected", selected);
    }
  }

  /** Repaint the chips and fill the form from the preset the user picked. */
  function applyPreset(id: PresetId): void {
    if (id === "custom" && presetId === "custom" && protocol === "openai-chat") return;
    markSelected(id);
    const preset = presetById(id);
    protocol = preset.protocol;
    authStyle = defaultAuthStyle(protocol);
    authSelect.value = authStyle;
    baseUrlInput.value = preset.baseUrl;
    modelInput.value = preset.model;
    regionInput.value = "";
    keyInput.value = "";
    applyProtocolUi();
    setStatus("");
  }

  async function save(): Promise<void> {
    const mt = isMachineTranslation(protocol);
    const keyless = !needsKey();
    const baseUrl = baseUrlInput.value.trim();
    const model = modelInput.value.trim();
    const key = keyInput.value;
    if (baseUrl === "") {
      setStatus("请先填写 Base URL");
      return;
    }
    if (!mt && model === "") {
      setStatus("请先填写模型");
      return;
    }
    if (!keyless && key.trim() === "") {
      setStatus("请先填写 API Key");
      return;
    }
    const preset = presetById(presetId);
    const region = regionInput.value.trim();
    const existing = profiles.find((item) =>
      (keyless || item.id === profile?.id) &&
      item.kind === "cloud" && item.protocol === protocol && item.base_url === baseUrl,
    );
    const input: ProviderInput = {
      ...(existing === undefined ? {} : { id: existing.id }),
      name: preset.id === "custom" && profile?.base_url === baseUrl ? profile.name : preset.name,
      protocol,
      base_url: baseUrl,
      model: mt ? model || "nmt" : model,
      auth_style: authStyle,
      ...(protocol === "azure-translator" && region !== "" ? { region } : {}),
    };
    saveButton.disabled = true;
    testButton.disabled = true;
    try {
      const saved = await context.providers.upsert(input);
      if (!keyless) await context.providers.setSecret(saved.id, key);
      if (disposed) return;
      profile = saved;
      profiles = [saved, ...profiles.filter((item) => item.id !== saved.id)];
      showRecipient();
      if (keyInput.value !== key) return;
      keyInput.value = "";
      if (matchesForm(saved)) {
        setStatus(keyless ? "已保存，无需密钥" : "密钥已保存到系统凭据或本地配置文件");
      }
    } catch (error) {
      if (disposed) return;
      setStatus(failureText(error));
    } finally {
      saveButton.disabled = false;
      testButton.disabled = false;
    }
  }

  function matchesForm(saved: ProviderProfile): boolean {
    return (
      saved.protocol === protocol &&
      saved.auth_style === authStyle &&
      saved.base_url === baseUrlInput.value.trim() &&
      keyInput.value === "" &&
      (saved.models.translate ?? "") === modelInput.value.trim() &&
      (saved.headers["Ocp-Apim-Subscription-Region"] ?? "") === regionInput.value.trim()
    );
  }

  async function test(): Promise<void> {
    const existing = profile;
    if (existing === null || !matchesForm(existing)) {
      setStatus("请先保存配置");
      return;
    }
    try {
      const result = await context.providers.test(existing.id);
      if (disposed || profile !== existing || !matchesForm(existing)) return;
      setStatus(
        result.status !== null
          ? `服务已响应（HTTP ${result.status}），仅确认可达，尚未验证翻译`
          : "服务可达",
      );
    } catch (error) {
      if (disposed || profile !== existing || !matchesForm(existing)) return;
      setStatus(failureText(error));
    }
  }

  async function clear(): Promise<void> {
    const existing = profile;
    if (existing === null) {
      setStatus("请先保存配置");
      return;
    }
    try {
      await context.providers.clearSecret(existing.id);
      if (disposed) return;
      setStatus("已清除密钥");
    } catch (error) {
      if (disposed) return;
      setStatus(failureText(error));
    }
  }

  async function onCloudChange(): Promise<void> {
    if (settings === null) {
      cloudInput.checked = false;
      return;
    }
    const desired = cloudInput.checked;
    try {
      // Re-read the canonical Settings so toggling cloud never reverts a
      // concurrent write from another tab in the same window.
      const latest = await context.settings.get();
      if (disposed) return;
      const next: Settings = { ...structuredClone(latest), cloud_enabled: desired };
      const canonical = await context.settings.set(next);
      if (disposed) return;
      settings = canonical;
      cloudInput.checked = canonical.cloud_enabled;
    } catch {
      if (disposed) return;
      cloudInput.checked = settings.cloud_enabled;
    }
  }

  applyProtocolUi();

  const listeners: readonly [HTMLElement, string, EventListener][] = [
    ...presetChips.map(
      (chip): [HTMLElement, string, EventListener] => [
        chip.button,
        "click",
        () => applyPreset(chip.id),
      ],
    ),
    [authSelect, "change", () => {
      const selected = AUTH_STYLES.find((style) => style.value === authSelect.value);
      if (!selected) return;
      authStyle = selected.value;
      if (!needsKey()) keyInput.value = "";
      applyProtocolUi();
      setStatus("");
    }],
    ...[baseUrlInput, modelInput, regionInput, keyInput].map(
      (input): [HTMLElement, string, EventListener] => [input, "input", () => setStatus("")],
    ),
    [saveButton, "click", () => void save()],
    [testButton, "click", () => void test()],
    [clearButton, "click", () => void clear()],
    [cloudInput, "change", () => void onCloudChange()],
  ];
  for (const [target, type, listener] of listeners) {
    target.addEventListener(type, listener);
    disposers.push(() => target.removeEventListener(type, listener));
  }

  void context.settings
    .get()
    .then((value) => {
      if (disposed) return;
      settings = value;
      cloudInput.checked = value.cloud_enabled;
    })
    .catch(() => {
      if (disposed) return;
      settings = null;
    });

  void context.providers
    .list()
    .then((list) => {
      if (disposed) return;
      profiles = list.items;
      const stored = list.items.find((item) =>
        item.kind === "cloud" && item.id === list.default_profile_id,
      ) ?? null;
      profile = stored;
      showRecipient();
      if (stored === null) return;
      protocol = stored.protocol;
      authStyle = stored.auth_style;
      authSelect.value = authStyle;
      const baseUrl = stored.base_url ?? "";
      baseUrlInput.value = baseUrl;
      modelInput.value = stored.models.translate ?? "";
      regionInput.value = stored.headers["Ocp-Apim-Subscription-Region"] ?? "";
      const matched = PRESETS.find(
        (preset) =>
          preset.id !== "custom" &&
          preset.protocol === stored.protocol &&
          preset.baseUrl === baseUrl,
      );
      markSelected(matched?.id ?? "custom");
      applyProtocolUi();
    })
    .catch(() => {
      if (disposed) return;
      setStatus("配置不可用");
    });

  return () => {
    disposed = true;
    for (const dispose of disposers.splice(0).reverse()) dispose();
    container.textContent = "";
  };
}

const providers: FeatureMount = {
  id: "providers",
  version: 1,
  mount: (context) => mountProviderSection(context.root, context),
};

export default providers;
