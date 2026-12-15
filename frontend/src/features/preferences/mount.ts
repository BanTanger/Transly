import type { FeatureMount, MountContext, Unmount } from "../../app/mount-contract";
import type { Settings, Theme } from "../../generated/types";
import { IpcCallError } from "../../ipc/envelope";
import { mountModelsSection } from "./models/section";
import { mountProviderSection } from "./providers/mount";
import { mountUpdateSection } from "./update/section";
import { applyMotionPreference } from "./desktop/motion";
import { remedyFor } from "./desktop/remedies";
import {
  SHORTCUT_ACTIONS,
  displayAccelerator,
  parseAccelerator,
  shortcutErrorText,
} from "./desktop/shortcuts";
import { THEMES, applyTheme } from "../../app/theme";
import {
  SOURCE_LANGUAGES,
  TARGET_LANGUAGES,
  UI_LANGUAGES,
} from "../../app/languages";

import "./preferences.css";

const CATEGORIES = [
  { id: "general", label: "通用" },
  { id: "capture", label: "捕获" },
  { id: "language", label: "语言" },
  { id: "output", label: "输出" },
  { id: "shortcuts", label: "快捷键" },
] as const;

type CategoryId = (typeof CATEGORIES)[number]["id"];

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

/** One inline failure. It is not a toast: it stays until the next success. */
interface InlineError {
  readonly title: string;
  readonly detail: string;
}

function errorFrom(reason: unknown): InlineError {
  if (reason instanceof IpcCallError) {
    if (reason.messageKey === "capture.hotkey_conflict") {
      return { title: "快捷键冲突", detail: shortcutErrorText(reason.messageKey) };
    }
    const remedy = remedyFor(String(reason.code));
    return { title: remedy.title, detail: remedy.detail };
  }
  const remedy = remedyFor("UNKNOWN");
  return { title: remedy.title, detail: remedy.detail };
}

/**
 * The five-category preferences surface. Every control writes through the
 * settings client immediately; there is no save button, and a failed write
 * leaves the visible value unchanged (the canonical reply replaces it).
 *
 * A theme switch re-renders the body, so the active control is restored by its
 * stable focus key: switching themes must not lose a typed shortcut, the
 * focused control or the category. Nothing here touches a Job.
 */
export function mountPreferences(context: MountContext): Unmount {
  const { root, settings: client, desktop, models } = context;
  let current: Settings | null = null;
  let active: CategoryId = "general";
  let disposed = false;
  let inlineError: InlineError | null = null;
  let registered: ReadonlySet<string> | null = null;
  let trayAvailable: boolean | null = null;
  const disposers: Unmount[] = [];

  root.textContent = "";
  const shell = element("main", "preferences");
  const nav = element("nav", "prefs-categories");
  nav.setAttribute("aria-label", "设置分类");
  const body = element("section", "prefs-body");
  shell.append(nav, body);
  root.append(shell);

  disposers.push(applyMotionPreference(document, globalThis.window));

  // The provider and model sub-views mount once and move between renders, so
  // an in-progress provider edit or a download row is not rebuilt on a click.
  const providerSlot = element("div", "prefs-provider");
  disposers.push(mountProviderSection(providerSlot, context));

  const updateSlot = element("div", "prefs-update-block");
  if (context.update !== undefined) {
    disposers.push(mountUpdateSection(updateSlot, context.update));
  }

  const modelsSlot = element("div", "prefs-models");
  if (models !== undefined) {
    disposers.push(
      mountModelsSection(modelsSlot, models, {
        openPrivacy: async (pane) => {
          await desktop?.openPrivacy(pane);
        },
      }),
    );
  }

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

  async function save(next: Settings, options: { rerender?: boolean } = {}): Promise<boolean> {
    if (disposed) return false;
    current = next;
    applyTheme(next.theme);
    if (options.rerender !== false) render();
    try {
      const canonical = await client.set(next);
      if (disposed) return false;
      current = canonical;
      applyTheme(canonical.theme);
      inlineError = null;
      // The floating ball is a real window; sync it after the row is accepted
      // so a rejected write never opens or closes one.
      if (desktop !== undefined) {
        try {
          await desktop.sync();
        } catch {
          /* the setting is canonical; a window failure shows no raw error */
        }
      }
      render();
      return true;
    } catch (reason) {
      if (disposed) return false;
      inlineError = errorFrom(reason);
      current = await client.get().catch(() => current);
      if (current !== null) applyTheme(current.theme);
      render();
      return false;
    }
  }

  async function patch(update: (value: Settings) => Settings): Promise<boolean> {
    if (current === null) return false;
    // Re-read the canonical row first: the provider sub-view writes the same
    // Settings through its own client, and a stale snapshot would undo it.
    return save(update(await client.get()));
  }

  function focusKeyOf(node: Element | null): string | null {
    if (node === null) return null;
    const key = (node as HTMLElement).dataset["focusKey"];
    return key ?? null;
  }

  function toggle(
    key: string,
    label: string,
    value: boolean,
    onChange: (next: boolean) => void,
  ): HTMLElement {
    // A div row with an explicit label target: wrapping the input in a label
    // makes a click dispatch a second activation (and a second change) in
    // some engines, which would silently undo the toggle.
    const row = element("div", "prefs-row");
    const input = element("input", "prefs-switch-input");
    input.type = "checkbox";
    input.id = `prefs-${key}`;
    input.checked = value;
    input.dataset["focusKey"] = key;
    input.setAttribute("role", "switch");
    input.setAttribute("aria-checked", String(value));
    const text = element("label", "prefs-label", label);
    text.htmlFor = input.id;
    const track = element("span", "prefs-switch");
    track.setAttribute("aria-hidden", "true");
    track.append(element("span", "prefs-switch-knob"));
    const wrap = element("span", "prefs-switch-wrap");
    wrap.append(input, track);
    // `click` rather than `change`: a checkbox toggles before the click
    // listener runs, Space activates it natively, and the handler works for a
    // detached component root (the unit-test harness).
    const listener = () => {
      input.setAttribute("aria-checked", String(input.checked));
      onChange(input.checked);
    };
    input.addEventListener("click", listener);
    disposers.push(() => input.removeEventListener("click", listener));
    row.append(text, wrap);
    return row;
  }

  function select(
    key: string,
    label: string,
    value: string,
    options: readonly { value: string; label: string }[],
    onChange: (next: string) => void,
  ): HTMLElement {
    const row = element("div", "prefs-row");
    const control = element("select", "prefs-select");
    control.id = `prefs-${key}`;
    control.dataset["focusKey"] = key;
    for (const option of options) {
      const item = element("option", undefined, option.label);
      item.value = option.value;
      control.append(item);
    }
    control.value = value;
    const listener = () => onChange(control.value);
    control.addEventListener("change", listener);
    disposers.push(() => control.removeEventListener("change", listener));
    const text = element("label", "prefs-label", label);
    text.htmlFor = control.id;
    const wrap = element("span", "prefs-select-wrap");
    wrap.append(control);
    row.append(text, wrap);
    return row;
  }

  function themeBlock(theme: Theme): HTMLElement {
    const block = element("div", "prefs-section");
    block.append(element("h2", "prefs-section-title", "主题"));
    const swatches = element("div", "theme-swatches");
    for (const option of THEMES) {
      const button = element("button", "theme-swatch", undefined);
      button.type = "button";
      button.dataset["theme"] = option.id;
      button.dataset["focusKey"] = `theme-${option.id}`;
      button.setAttribute("aria-pressed", String(option.id === theme));
      button.classList.toggle("is-active", option.id === theme);
      const preview = element("span", "theme-preview");
      preview.dataset["theme"] = option.id;
      preview.setAttribute("aria-hidden", "true");
      preview.append(
        element("span", "theme-preview-dot"),
        element("span", "theme-preview-line"),
        element("span", "theme-preview-line is-short"),
      );
      const labelLine = element("span", "theme-swatch-label");
      labelLine.append(element("span", "theme-swatch-name", option.label));
      if (option.id === theme) {
        labelLine.append(element("span", "theme-swatch-check", "✓"));
      }
      button.append(preview, labelLine);
      const listener = () => void patch((value) => ({ ...value, theme: option.id }));
      button.addEventListener("click", listener);
      disposers.push(() => button.removeEventListener("click", listener));
      swatches.append(button);
    }
    block.append(swatches);
    return block;
  }

  function trayNote(): HTMLElement | null {
    if (desktop === undefined || trayAvailable !== false) return null;
    const note = element("p", "prefs-note", "托盘不可用，关闭主窗口将退出 Transly。");
    note.dataset["testid"] = "tray-unavailable";
    return note;
  }

  function general(value: Settings): Node[] {
    const nodes: Node[] = [
      themeBlock(value.theme),
      select("ui-language", "界面语言", value.ui_language, UI_LANGUAGES, (next) =>
        void patch((settings) => ({ ...settings, ui_language: next as Settings["ui_language"] })),
      ),
      toggle("start-at-login", "开机启动", value.desktop.start_at_login, (next) =>
        void patch((settings) => ({
          ...settings,
          desktop: { ...settings.desktop, start_at_login: next },
        })),
      ),
    ];
    if (models !== undefined) nodes.push(modelsSlot);
    if (context.update !== undefined) nodes.push(updateSlot);
    return nodes;
  }

  function capture(value: Settings): Node[] {
    const nodes: Node[] = [
      toggle("auto-selection", "自动划词", value.desktop.auto_selection_enabled, (next) =>
        void patch((settings) => ({
          ...settings,
          desktop: { ...settings.desktop, auto_selection_enabled: next },
        })),
      ),
      toggle("floating-ball", "悬浮球", value.desktop.floating_ball.enabled, (next) =>
        void patch((settings) => ({
          ...settings,
          desktop: {
            ...settings.desktop,
            floating_ball: { ...settings.desktop.floating_ball, enabled: next },
          },
        })),
      ),
      element(
        "p",
        "prefs-note",
        "悬浮球默认关闭。关闭它只销毁这个窗口，不停止任务。",
      ),
    ];
    if (desktop !== undefined) {
      const note = trayNote();
      if (note !== null) nodes.push(note);
    }
    return nodes;
  }

  function shortcutRow(value: Settings, action: { key: string; label: string }): HTMLElement {
    const bindings = value.desktop.shortcuts as unknown as Record<string, string | null>;
    const row = element("div", "prefs-row prefs-shortcut");
    const label = element("span", "prefs-label", action.label);
    const control = element("input", "prefs-input");
    control.type = "text";
    control.dataset["focusKey"] = `shortcut-${action.key}`;
    control.setAttribute("aria-label", action.label);
    control.value = displayAccelerator(bindings[action.key]);
    control.placeholder = "未绑定";
    const hint = element("span", "prefs-note", "");
    hint.dataset["testid"] = `shortcut-hint-${action.key}`;
    if (registered !== null && !registered.has(action.key)) {
      hint.textContent = "本次未注册，可重新绑定";
    }
    const commit = (): void => {
      const parsed = parseAccelerator(control.value);
      if (!parsed.ok) {
        hint.textContent = "格式无效，写成 CmdOrCtrl+Shift+K";
        return;
      }
      control.value = parsed.value ?? "";
      void patch((settings) => {
        const next = {
          ...(settings.desktop.shortcuts as unknown as Record<string, string | null>),
          [action.key]: parsed.value,
        };
        return {
          ...settings,
          desktop: {
            ...settings.desktop,
            shortcuts: next as unknown as Settings["desktop"]["shortcuts"],
          },
        };
      });
    };
    control.addEventListener("change", commit);
    disposers.push(() => control.removeEventListener("change", commit));
    row.append(label, control, hint);
    return row;
  }

  function shortcuts(value: Settings): Node[] {
    const section = element("div", "prefs-section");
    section.append(
      element("h2", "prefs-section-title", "全局快捷键"),
      element(
        "p",
        "prefs-note",
        "默认只保留两个全局入口。冲突时保留原来的绑定。",
      ),
    );
    for (const action of SHORTCUT_ACTIONS) section.append(shortcutRow(value, action));
    return [section];
  }

  function errorBlock(error: InlineError): HTMLElement {
    const block = element("div", "prefs-inline-error");
    block.dataset["testid"] = "prefs-inline-error";
    block.setAttribute("role", "alert");
    block.append(
      element("p", "prefs-inline-title", error.title),
      element("p", "prefs-inline-detail", error.detail),
    );
    const dismiss = element("button", "prefs-dismiss", "知道了");
    dismiss.type = "button";
    dismiss.addEventListener("click", () => {
      inlineError = null;
      render();
    });
    block.append(dismiss);
    return block;
  }

  function render(): void {
    const previousFocus = focusKeyOf(document.activeElement);
    for (const [id, button] of buttons) {
      const selected = id === active;
      button.setAttribute("aria-selected", String(selected));
      button.classList.toggle("is-active", selected);
    }
    body.textContent = "";
    body.append(
      element("h1", "prefs-title", CATEGORIES.find((category) => category.id === active)!.label),
    );
    if (inlineError !== null) body.append(errorBlock(inlineError));
    if (current === null) {
      body.append(element("p", "prefs-loading", "加载中…"));
      return;
    }
    const value = current;
    if (active === "general") body.append(...general(value));
    else if (active === "capture") body.append(...capture(value));
    else if (active === "language") {
      body.append(
        select("source-lang", "源语言", value.source_lang ?? "auto", SOURCE_LANGUAGES, (next) =>
          void patch((settings) => ({
            ...settings,
            source_lang: next as Settings["source_lang"],
          })),
        ),
        select("target-lang", "目标语言", value.target_lang, TARGET_LANGUAGES, (next) =>
          void patch((settings) => ({ ...settings, target_lang: next as Settings["target_lang"] })),
        ),
        toggle("bilingual", "双语对照", value.bilingual, (next) =>
          void patch((settings) => ({
            ...settings,
            bilingual: next,
          })),
        ),
        providerSlot,
      );
    } else if (active === "output") {
      body.append(
        select("quality", "质量", value.quality, QUALITIES, (next) =>
          void patch((settings) => ({ ...settings, quality: next as Settings["quality"] })),
        ),
        toggle("history", "历史记录", value.history_enabled, (next) =>
          void patch((settings) => ({ ...settings, history_enabled: next })),
        ),
      );
    } else {
      body.append(...shortcuts(value));
    }
    if (previousFocus !== null) {
      const next = body.querySelector<HTMLElement>(`[data-focus-key="${previousFocus}"]`);
      next?.focus();
    }
  }

  function openTarget(): void {
    const target = window.localStorage.getItem("transly.preferences.target");
    if (target !== "providers" && target !== "models") return;
    if (current === null) return;
    window.localStorage.removeItem("transly.preferences.target");
    active = target === "providers" ? "language" : "general";
    render();
    const slot = target === "providers" ? providerSlot : modelsSlot;
    slot.scrollIntoView?.({ block: "start" });
  }
  window.addEventListener("storage", openTarget);
  disposers.push(() => window.removeEventListener("storage", openTarget));

  render();
  void client
    .get()
    .then((value) => {
      if (disposed) return;
      current = value;
      applyTheme(value.theme);
      render();
      openTarget();
    })
    .catch(() => {
      if (disposed) return;
      body.textContent = "";
      body.append(
        element("h1", "prefs-title", "设置"),
        element("p", "prefs-error", "设置不可用"),
      );
    });

  // Which bindings the OS actually holds. A failed registration leaves the
  // action unbound and the row shows a rebind hint; nothing is claimed.
  if (desktop !== undefined) {
    void desktop
      .state()
      .then((state) => {
        if (disposed) return;
        const bound = new Set(
          Object.entries(state.shortcuts)
            .filter(([, accelerator]) => accelerator !== null)
            .map(([action]) => action),
        );
        registered = bound;
        if (active === "shortcuts") render();
      })
      .catch(() => {
        /* the registration snapshot is advisory; settings stay canonical */
      });
    void desktop
      .trayStatus()
      .then((status) => {
        if (disposed) return;
        trayAvailable = status.available;
        if (!status.available && active === "capture") render();
      })
      .catch(() => {
        /* tray status is advisory */
      });
  }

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
