/**
 * Preferences → 通用 → 版本更新.
 *
 * One block owns the whole update story except the launcher notice: the running
 * version, the read-only feed token (private repository), the manual check and
 * the fixed Releases page. The token is write-only from here: it goes to the OS
 * secret store and is never read back into the WebView.
 *
 * The block mounts once and keeps its own state, so a theme switch or a
 * settings write never wipes a pasted token or the last result.
 */

import type { Unmount } from "../../../app/mount-contract";
import type { UpdateClient, UpdateReport } from "../../../ipc/update-client";
import { progressText, watchUpdateProgress } from "../../../ipc/update-client";
import { errorText, messageText } from "../../../app/messages";
import { renderMarkdown } from "../../../app/markdown";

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

export function mountUpdateSection(root: HTMLElement, client: UpdateClient | undefined): Unmount {
  root.textContent = "";
  const checkedClient = client;
  if (checkedClient === undefined) return () => {};
  // Non-optional binding: hoisted helpers below still capture the narrowed type.
  const update = checkedClient;

  let disposed = false;
  let hasToken = false;
  let busy = false;
  // False when Rust reports this copy cannot be replaced in place; the button
  // stays visible as a disabled target with the reason beside it.
  let installable = true;
  let stopProgress: (() => void) | null = null;

  const section = element("section", "prefs-section prefs-update");
  const title = element("h2", "prefs-section-title", "版本更新");
  const currentRow = element("div", "prefs-row");
  const currentLabel = element("span", "prefs-label", "当前版本");
  const currentValue = element("span", "prefs-value");
  currentValue.dataset["testid"] = "update-current";
  currentValue.textContent = "—";
  currentRow.append(currentLabel, currentValue);

  const note = element(
    "p",
    "prefs-note",
    "一键更新会下载并校验当前平台的安装包，先备份本地数据，再替换应用并重启。只读令牌只用于读取 Releases，不会回显。",
  );

  const tokenRow = element("div", "prefs-row");
  const tokenLabel = element("span", "prefs-label", "只读令牌");
  const tokenInput = element("input", "prefs-input prefs-update-token");
  tokenInput.type = "password";
  tokenInput.autocomplete = "new-password";
  tokenInput.spellcheck = false;
  tokenInput.placeholder = "ghp_…";
  tokenInput.dataset["testid"] = "update-token";
  tokenInput.setAttribute("aria-label", "更新检查只读令牌");
  const saveButton = element("button", "prefs-update-button", "保存");
  saveButton.type = "button";
  saveButton.dataset["testid"] = "update-save";
  const tokenActions = element("span", "prefs-update-actions");
  tokenActions.append(tokenInput, saveButton);
  tokenRow.append(tokenLabel, tokenActions);

  const clearButton = element("button", "prefs-update-button", "清除令牌");
  clearButton.type = "button";
  clearButton.hidden = true;
  clearButton.dataset["testid"] = "update-clear";

  const actionRow = element("div", "prefs-row");
  actionRow.append(element("span", "prefs-label", "检查"));
  const actions = element("span", "prefs-update-actions");
  const installButton = element("button", "prefs-update-button prefs-update-install", "立即更新");
  installButton.type = "button";
  installButton.hidden = true;
  installButton.dataset["testid"] = "update-install";
  const checkButton = element("button", "prefs-update-button", "检查更新");
  checkButton.type = "button";
  checkButton.dataset["testid"] = "update-check";
  const openButton = element("button", "prefs-update-button", "打开 Releases 页面");
  openButton.type = "button";
  openButton.dataset["testid"] = "update-open";
  actions.append(clearButton, installButton, checkButton, openButton);
  actionRow.append(actions);

  const status = element("p", "prefs-update-status");
  status.setAttribute("role", "status");
  status.dataset["testid"] = "update-status";
  const notes = element("div", "prefs-update-notes");
  notes.hidden = true;

  section.append(title, currentRow, note, tokenRow, actionRow, status, notes);
  root.append(section);

  function renderBusy(): void {
    saveButton.disabled = busy;
    checkButton.disabled = busy || !hasToken;
    installButton.disabled = busy || !installable;
    clearButton.disabled = busy;
    openButton.disabled = busy;
  }

  function setStatus(text: string, state: "idle" | "busy" | "done" | "error"): void {
    status.textContent = text;
    status.dataset["state"] = state;
  }

  function showReport(report: UpdateReport): void {
    installable = report.installable;
    if (report.update_available) {
      installButton.hidden = false;
      const block =
        report.installable || report.install_block === null
          ? ""
          : ` ${messageText(report.install_block, "")}`;
      setStatus(
        `有新版本 ${report.latest_version}（当前 ${report.current_version}）。${block}`,
        "done",
      );
      renderMarkdown(notes, report.notes ?? "");
      notes.hidden = report.notes === null || report.notes.trim() === "";
    } else {
      installButton.hidden = true;
      setStatus(`当前已是最新版本 ${report.current_version}。`, "done");
      notes.hidden = true;
    }
    renderBusy();
  }

  async function runCheck(): Promise<void> {
    if (busy || disposed) return;
    busy = true;
    renderBusy();
    setStatus("检查中…", "busy");
    try {
      const report = await update.check();
      if (disposed) return;
      showReport(report);
    } catch (reason) {
      if (!disposed) setStatus(errorText(reason, "更新失败，稍后重试。"), "error");
    } finally {
      busy = false;
      if (!disposed) renderBusy();
    }
  }

  async function runInstall(): Promise<void> {
    if (busy || disposed || !installable) return;
    busy = true;
    renderBusy();
    installButton.hidden = true;
    setStatus("正在下载并校验安装包，完成后 Transly 会自动重启…", "busy");
    stopProgress = watchUpdateProgress((progress) => {
      if (!disposed && busy) setStatus(progressText(progress), "busy");
    });
    try {
      const report = await update.install();
      if (disposed) return;
      setStatus(
        `已安装 ${report.installed_version}，正在重启…（更新前备份：${report.backup}）`,
        "done",
      );
    } catch (reason) {
      if (disposed) return;
      setStatus(errorText(reason, "更新失败，稍后重试。"), "error");
      installButton.hidden = false;
    } finally {
      stopProgress?.();
      stopProgress = null;
      busy = false;
      if (!disposed) renderBusy();
    }
  }

  async function loadStatus(): Promise<void> {
    try {
      const reply = await update.status();
      if (disposed) return;
      currentValue.textContent = reply.current_version;
      hasToken = reply.has_token;
      clearButton.hidden = !hasToken;
      tokenInput.placeholder = hasToken ? "已保存，重新粘贴可替换" : "ghp_…";
      renderBusy();
      // Mounting Preferences is not an explicit check. The startup path owns
      // the one automatic request, and a click owns the rest, so opening this
      // surface never spends a second call.
      setStatus(
        hasToken
          ? "已配置只读令牌，点「检查更新」读取最新版本。"
          : "尚未配置只读令牌，更新检查不会运行。",
        "idle",
      );
    } catch (reason) {
      if (!disposed) setStatus(errorText(reason, "更新失败，稍后重试。"), "error");
    }
  }

  async function saveToken(): Promise<void> {
    // Buttons disable while busy, but the input keeps focus and Enter fires
    // this directly, so the guard lives here rather than in the button state.
    if (busy || disposed) return;
    const token = tokenInput.value.trim();
    if (token === "") {
      setStatus("令牌不能为空。", "error");
      return;
    }
    busy = true;
    renderBusy();
    try {
      await update.setToken(token);
      if (disposed) return;
      tokenInput.value = "";
      tokenInput.placeholder = "已保存，重新粘贴可替换";
      hasToken = true;
      clearButton.hidden = false;
    } catch (reason) {
      if (!disposed) setStatus(errorText(reason, "更新失败，稍后重试。"), "error");
      busy = false;
      if (!disposed) renderBusy();
      return;
    }
    busy = false;
    if (!disposed) renderBusy();
    await runCheck();
  }

  async function clearToken(): Promise<void> {
    busy = true;
    renderBusy();
    try {
      await update.clearToken();
      if (disposed) return;
      hasToken = false;
      clearButton.hidden = true;
      installButton.hidden = true;
      tokenInput.placeholder = "ghp_…";
      notes.hidden = true;
      setStatus("已清除令牌，更新检查停止。", "idle");
    } catch (reason) {
      if (!disposed) setStatus(errorText(reason, "更新失败，稍后重试。"), "error");
    } finally {
      busy = false;
      if (!disposed) renderBusy();
    }
  }

  const listeners: Array<[HTMLElement, string, EventListener]> = [];
  const listen = (node: HTMLElement, type: string, listener: EventListener): void => {
    node.addEventListener(type, listener);
    listeners.push([node, type, listener]);
  };
  listen(saveButton, "click", () => void saveToken());
  listen(clearButton, "click", () => void clearToken());
  listen(checkButton, "click", () => void runCheck());
  listen(installButton, "click", () => void runInstall());
  listen(openButton, "click", () => {
    void update.openRelease().catch((reason: unknown) => {
      if (!disposed) setStatus(errorText(reason, "更新失败，稍后重试。"), "error");
    });
  });
  listen(tokenInput, "keydown", (event) => {
    if ((event as KeyboardEvent).key === "Enter") void saveToken();
  });

  renderBusy();
  void loadStatus();

  return () => {
    disposed = true;
    stopProgress?.();
    stopProgress = null;
    for (const [node, type, listener] of listeners) node.removeEventListener(type, listener);
    root.textContent = "";
  };
}
