import type { FeatureMount, MountContext, Unmount } from "../../app/mount-contract";
import type { Settings, Theme } from "../../generated/types";
import { mountProviderSection } from "./providers/mount";

import "./preferences.css";

const CATEGORIES = [
  { id: "general", label: "通用" },
  { id: "capture", label: "捕获" },
  { id: "language", label: "语言" },
  { id: "output", label: "输出" },
  { id: "shortcuts", label: "快捷键" },
] as const;

type CategoryId = (typeof CATEGORIES)[number]["id"];

const THEMES: readonly { id: Theme; label: string }[] = [
  { id: "quiet", label: "静默" },
  { id: "liquid", label: "液态玻璃" },
  { id: "paper", label: "纸感" },
  { id: "swiss", label: "瑞士" },
  { id: "terminal", label: "终端" },
  { id: "bento", label: "便当" },
];

const LANGUAGES = [
  { value: "zh-Hans", label: "简体中文" },
  { value: "en", label: "English" },
  { value: "ja", label: "日本語" },
];

const QUALITIES = [
  { value: "fast", label: "快速" },
  { value: "standard", label: "标准" },
  { value: "refined", label: "精修" },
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

function applyTheme(theme: Theme): void {
  document.documentElement.dataset["theme"] = theme;
}

/**
 * The five-category preferences surface. Every control writes through the
 * settings client immediately; there is no save button, and a failed write
 * leaves the visible value unchanged (the canonical reply replaces it).
 */
export function mountPreferences(context: MountContext): Unmount {
  const { root, settings: client } = context;
  let current: Settings | null = null;
  let active: CategoryId = "general";
  let disposed = false;
  const disposers: Unmount[] = [];

  root.textContent = "";
  const shell = element("main", "preferences");
  const nav = element("nav", "prefs-categories");
  nav.setAttribute("aria-label", "设置分类");
  const body = element("section", "prefs-body");
  shell.append(nav, body);
  root.append(shell);

  // T24: the BYOK sub-view lives inside the 语言 category so the five-category
  // contract stays intact. It is mounted once and moved between renders.
  const providerSlot = element("div", "prefs-provider");
  disposers.push(mountProviderSection(providerSlot, context));

  const buttons = new Map<CategoryId, HTMLButtonElement>();
  for (const category of CATEGORIES) {
    const button = element("button", "prefs-category", category.label);
    button.type = "button";
    button.dataset["category"] = category.id;
    const onClick = () => {
      active = category.id;
      render();
    };
    button.addEventListener("click", onClick);
    disposers.push(() => button.removeEventListener("click", onClick));
    nav.append(button);
    buttons.set(category.id, button);
  }

  async function save(next: Settings): Promise<void> {
    if (disposed) return;
    current = next;
    applyTheme(next.theme);
    render();
    const canonical = await client.set(next);
    if (disposed) return;
    current = canonical;
    applyTheme(canonical.theme);
    render();
  }

  async function patch(update: (value: Settings) => Settings): Promise<void> {
    if (current === null) return;
    // Re-read the canonical row first: the provider sub-view writes the same
    // Settings through its own client, and a stale snapshot would undo it.
    await save(update(await client.get()));
  }

  function toggle(
    label: string,
    value: boolean,
    onChange: (next: boolean) => void,
  ): HTMLElement {
    const row = element("label", "prefs-row");
    const input = element("input", "prefs-switch");
    input.type = "checkbox";
    input.checked = value;
    const listener = () => onChange(input.checked);
    input.addEventListener("change", listener);
    disposers.push(() => input.removeEventListener("change", listener));
    row.append(element("span", "prefs-label", label), input);
    return row;
  }

  function select(
    label: string,
    value: string,
    options: readonly { value: string; label: string }[],
    onChange: (next: string) => void,
  ): HTMLElement {
    const row = element("label", "prefs-row");
    const control = element("select", "prefs-select");
    for (const option of options) {
      const item = element("option", undefined, option.label);
      item.value = option.value;
      control.append(item);
    }
    control.value = value;
    const listener = () => onChange(control.value);
    control.addEventListener("change", listener);
    disposers.push(() => control.removeEventListener("change", listener));
    row.append(element("span", "prefs-label", label), control);
    return row;
  }

  function themeBlock(theme: Theme): HTMLElement {
    const block = element("div", "prefs-section");
    block.append(element("h2", "prefs-section-title", "主题"));
    const swatches = element("div", "theme-swatches");
    for (const option of THEMES) {
      const button = element("button", "theme-swatch", option.label);
      button.type = "button";
      button.dataset["theme"] = option.id;
      button.setAttribute("aria-pressed", String(option.id === theme));
      button.classList.toggle("is-active", option.id === theme);
      const listener = () => void patch((value) => ({ ...value, theme: option.id }));
      button.addEventListener("click", listener);
      disposers.push(() => button.removeEventListener("click", listener));
      swatches.append(button);
    }
    block.append(swatches);
    return block;
  }

  function render(): void {
    for (const [id, button] of buttons) {
      const selected = id === active;
      button.setAttribute("aria-selected", String(selected));
      button.classList.toggle("is-active", selected);
    }
    body.textContent = "";
    body.append(
      element("h1", "prefs-title", CATEGORIES.find((category) => category.id === active)!.label),
    );
    if (current === null) {
      body.append(element("p", "prefs-loading", "加载中…"));
      return;
    }
    const value = current;
    if (active === "general") {
      body.append(
        themeBlock(value.theme),
        select("界面语言", value.ui_language, LANGUAGES, (next) =>
          void patch((settings) => ({ ...settings, ui_language: next })),
        ),
        toggle("开机启动", value.desktop.start_at_login, (next) =>
          void patch((settings) => ({
            ...settings,
            desktop: { ...settings.desktop, start_at_login: next },
          })),
        ),
      );
    } else if (active === "capture") {
      body.append(
        toggle("自动划词", value.desktop.auto_selection_enabled, (next) =>
          void patch((settings) => ({
            ...settings,
            desktop: { ...settings.desktop, auto_selection_enabled: next },
          })),
        ),
        toggle("悬浮球", value.desktop.floating_ball.enabled, (next) =>
          void patch((settings) => ({
            ...settings,
            desktop: {
              ...settings.desktop,
              floating_ball: { ...settings.desktop.floating_ball, enabled: next },
            },
          })),
        ),
      );
    } else if (active === "language") {
      body.append(
        select("目标语言", value.target_lang, LANGUAGES, (next) =>
          void patch((settings) => ({ ...settings, target_lang: next })),
        ),
        toggle("双语对照", value.bilingual, (next) =>
          void patch((settings) => ({ ...settings, bilingual: next })),
        ),
        providerSlot,
      );
    } else if (active === "output") {
      body.append(
        select("质量", value.quality, QUALITIES, (next) =>
          void patch((settings) => ({ ...settings, quality: next as Settings["quality"] })),
        ),
        toggle("历史记录", value.history_enabled, (next) =>
          void patch((settings) => ({ ...settings, history_enabled: next })),
        ),
      );
    } else {
      const shortcuts = value.desktop.shortcuts as unknown as Record<string, string | null>;
      const actions: readonly { label: string; key: string }[] = [
        { label: "启动器", key: "launcher" },
        { label: "划词", key: "selection" },
        { label: "截图", key: "screenshot" },
        { label: "语音", key: "speech" },
      ];
      const section = element("div", "prefs-section");
      for (const action of actions) {
        const row = element("label", "prefs-row");
        const input = element("input", "prefs-input");
        input.type = "text";
        input.value = shortcuts[action.key] ?? "";
        const listener = () =>
          void patch((settings) => {
            const next = {
              ...(settings.desktop.shortcuts as unknown as Record<string, string | null>),
              [action.key]: input.value === "" ? null : input.value,
            };
            return {
              ...settings,
              desktop: {
                ...settings.desktop,
                shortcuts: next as unknown as Settings["desktop"]["shortcuts"],
              },
            };
          });
        input.addEventListener("change", listener);
        disposers.push(() => input.removeEventListener("change", listener));
        row.append(element("span", "prefs-label", action.label), input);
        section.append(row);
      }
      body.append(section);
    }
  }

  render();
  void client
    .get()
    .then((value) => {
      if (disposed) return;
      current = value;
      applyTheme(value.theme);
      render();
    })
    .catch(() => {
      if (disposed) return;
      body.textContent = "";
      body.append(
        element("h1", "prefs-title", "设置"),
        element("p", "prefs-error", "设置不可用"),
      );
    });

  return () => {
    disposed = true;
    for (const dispose of disposers.splice(0).reverse()) dispose();
    root.textContent = "";
  };
}

const preferences: FeatureMount = {
  id: "preferences",
  version: 1,
  mount: (context) => mountPreferences(context),
};

export default preferences;
