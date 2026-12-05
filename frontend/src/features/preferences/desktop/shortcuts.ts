/**
 * Shortcut editing rules (`docs/design/20-desktop-integration.md` §4).
 *
 * The OS registration is authoritative and lives in Rust; this module only
 * rejects a value before it is sent, so the user sees a format error instead
 * of a network round trip. A conflict still comes back from Rust as
 * `capture.hotkey_conflict`, and the old binding stays.
 */

export const SHORTCUT_ACTIONS: readonly { readonly key: string; readonly label: string }[] = [
  { key: "launcher", label: "显示 / 隐藏启动器" },
  { key: "selection", label: "翻译选中文字" },
  { key: "screenshot", label: "截图翻译" },
  { key: "speech", label: "开始 / 停止系统声音" },
];

const MODIFIER = /^(CmdOrCtrl|Cmd|Command|Ctrl|Control|Alt|Option|Shift|Super|Meta)$/;
/**
 * The platform keymap registers letters, digits and Space only
 * (`capture::shortcuts::keymap`); a value outside it would be accepted by the
 * settings row and then fail at the OS, so it is refused here instead.
 */
const KEY = /^([A-Za-z0-9]|Space)$/;

/**
 * A binding is `Modifier(+Modifier...)+Key`. `null` (unbound) is represented by
 * the empty string in the editor, never by a fake key.
 */
export function isPlausibleAccelerator(raw: string): boolean {
  const parts = raw.trim().split("+");
  if (parts.length < 2) return false;
  const key = parts[parts.length - 1]!;
  if (!KEY.test(key)) return false;
  const modifiers = parts.slice(0, -1);
  return modifiers.every((modifier) => MODIFIER.test(modifier)) && new Set(modifiers).size === modifiers.length;
}

/** The editor value for one binding; empty means unbound. */
export function displayAccelerator(value: string | null | undefined): string {
  return value ?? "";
}

/**
 * The Settings value for an editor value. Empty means disabled (`null`), which
 * is a legal state; an invalid non-empty value is refused locally.
 */
export function parseAccelerator(
  raw: string,
): { readonly ok: true; readonly value: string | null } | { readonly ok: false } {
  const trimmed = raw.trim();
  if (trimmed === "") return { ok: true, value: null };
  if (!isPlausibleAccelerator(trimmed)) return { ok: false };
  return { ok: true, value: trimmed };
}

/** Product copy for a failed registration. Never the raw transport message. */
export function shortcutErrorText(messageKey: string | undefined): string {
  if (messageKey === "capture.hotkey_conflict") {
    return "该快捷键已被占用，保留原来的绑定";
  }
  return "快捷键未能保存，保留原来的绑定";
}
