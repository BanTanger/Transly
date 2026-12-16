/**
 * 「模型与运行」 inside the general category (`docs/design/16-model-manager.md`
 * §10: the model manager lives in the existing 720×520 preferences surface).
 *
 * Every row shows exactly one projected state and only the actions that state
 * allows. Errors are inline, persistent blocks with a remedy action; no raw
 * exception, path or token is rendered, and nothing is announced as a toast
 * that disappears before the user can act.
 *
 * Unmounting never pauses or cancels an install: the download belongs to the
 * engine, not to this window, so closing settings leaves it running.
 */

import { IpcCallError } from "../../../ipc/envelope";
import type { Unmount } from "../../../app/mount-contract";
import type { PrivacyPane } from "../desktop/remedies";
import { EMPTY_LIST, remedyFor } from "../desktop/remedies";
import type { LicenseDeclaration, ModelsClient } from "../../../ipc/models-client";
import { intentKey } from "../../../ipc/models-client";
import {
  ACTION_LABEL,
  UI_STATE_LABEL,
  type ModelAction,
  type ModelEntry,
  type ModelCapabilities,
  type UiState,
} from "./types";
import { actionsFor, formatBytes, progressPercent, progressText, projectUiState } from "./projection";
import {
  CAPABILITY_INTRO,
  CAPABILITY_STATUS_LABEL,
  REQUIREMENT_STATUS_LABEL,
  projectCapabilities,
  type FeatureCapability,
} from "./capabilities";

import "./models.css";

/** The desktop seam the section needs for a real "open system settings". */
export interface ModelRemedyHost {
  openPrivacy(pane: PrivacyPane): Promise<void>;
}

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

const DECLARATIONS: readonly { value: LicenseDeclaration; label: string }[] = [
  { value: "region_applicable", label: "许可适用我的所在地" },
  { value: "private_use", label: "仅本人非分发使用" },
  { value: "region_restricted", label: "我在受限地区" },
];

/** A failure is inline state; it is never thrown to the console as the only
 * record of what happened. `catalogId` names the row the action belonged to;
 * `null` means the whole list could not be read. */
interface SectionState {
  entries: readonly ModelEntry[];
  capabilities: ModelCapabilities;
  failure: { readonly code: string; readonly catalogId: string | null } | null;
  licenseFor: string | null;
  /** The row whose pinned URL could not be handed to the browser. */
  openFailureFor: string | null;
  /** The pinned llama.cpp runtime URL could not be handed to the browser. */
  runtimeDownloadFailure: boolean;
  busy: string | null;
}

/** Why this build cannot fetch an entry. Fixed copy, never a raw code. */
const DOWNLOAD_BLOCKED_NOTE: Readonly<
  Record<NonNullable<ModelEntry["download_blocked"]>, string>
> = {
  offline_package: "该模型只随离线包发布，本版本不能直接下载",
  runtime_missing: "该模型需要的运行组件不在本版本安装包内，无法运行；可以移除以释放空间",
};

export function mountModelsSection(
  container: HTMLElement,
  client: ModelsClient,
  host?: ModelRemedyHost,
): Unmount {
  let disposed = false;
  let state: SectionState = {
    entries: [],
    capabilities: { runtime: false, import: false, runtime_download_url: null },
    failure: null,
    licenseFor: null,
    openFailureFor: null,
    runtimeDownloadFailure: false,
    busy: null,
  };

  container.textContent = "";
  const section = element("section", "models");
  section.dataset["testid"] = "models-section";
  section.setAttribute("aria-label", "模型与运行");
  const heading = element("h2", "models-title", "模型与运行");
  const body = element("div", "models-body");
  section.append(heading, body);
  container.append(section);

  function failureCode(error: unknown): string {
    if (error instanceof IpcCallError) {
      // The command boundary carries the service gate in the message key; the
      // code alone would claim that no model is installed when this build has
      // no model backend at all.
      if (
        error.messageKey === "command.unknown" ||
        error.messageKey === "error.host_unavailable" ||
        error.messageKey === "error.model_service_unavailable"
      ) {
        return "MODEL_SERVICE_UNAVAILABLE";
      }
      // A refused model operation is not "no local model installed"; the row
      // that failed keeps the actionable remedy.
      if (error.messageKey === "error.model_operation") return "MODEL_OPERATION_FAILED";
      // The code selects the product copy; the raw code itself is never shown.
      return String(error.code);
    }
    return "UNKNOWN";
  }

  async function reload(): Promise<void> {
    if (disposed) return;
    try {
      const list = await client.list();
      if (disposed) return;
      // The license form owns the DOM until the user decides. A poll that
      // rebuilt the list here would replace the open `<select>` under the
      // cursor and discard the choice; the reload after the form closes
      // refreshes the rows instead.
      if (state.licenseFor !== null) return;
      state = {
        ...state,
        entries: list.items,
        capabilities: list.capabilities,
        failure: null,
        busy: null,
      };
      render();
    } catch (error) {
      if (disposed) return;
      state = { ...state, entries: [], failure: { code: failureCode(error), catalogId: null } };
      render();
    }
  }

  function entryFor(catalogId: string): ModelEntry | null {
    return state.entries.find((entry) => entry.catalog_id === catalogId) ?? null;
  }

  async function run(
    catalogId: string,
    action: ModelAction,
    pane: PrivacyPane = "screen",
  ): Promise<void> {
    const entry = entryFor(catalogId);
    if (entry === null) return;
    const operationId = entry.install?.operation_id ?? null;
    // Never send a download the backend must refuse. An unaccepted license is
    // the row's own next step (§11 `LICENSE_REQUIRED`), so the license block
    // opens in place instead of a failure surfacing above the whole list.
    if (
      (action === "download" || action === "retry") &&
      entry.license?.requires_acceptance === true &&
      entry.license.accepted === false
    ) {
      state = { ...state, licenseFor: catalogId, busy: null, failure: null };
      render();
      return;
    }
    state = { ...state, busy: `${catalogId}:${action}` };
    render();
    try {
      switch (action) {
        case "download":
        case "retry":
          await client.download({
            catalog_id: entry.catalog_id,
            intent_key: intentKey(entry.catalog_id),
            license: licensePair(entry),
          });
          break;
        case "pause":
          if (operationId !== null) await client.pause(operationId);
          break;
        case "resume":
          if (operationId !== null) await client.resume(operationId);
          break;
        case "cancel":
          if (operationId !== null) await client.cancel(operationId);
          break;
        case "remove":
          if (entry.asset_id !== null) await client.remove(entry.asset_id);
          break;
        case "load":
          if (entry.asset_id !== null) await client.load(entry.asset_id);
          break;
        case "unload":
          if (entry.asset_id !== null) await client.unload(entry.asset_id);
          break;
        case "accept_license":
          if (disposed) return;
          state = { ...state, licenseFor: catalogId, busy: null };
          render();
          return;
        case "open_system_settings":
          if (host !== undefined) await host.openPrivacy(pane);
          break;
        case "refresh":
          break;
      }
      state = { ...state, failure: null };
      await reload();
    } catch (error) {
      if (disposed) return;
      // One row's action failed; the rest of the list is unaffected, so the
      // remedy belongs on that row.
      state = { ...state, busy: null, failure: { code: failureCode(error), catalogId } };
      render();
    }
  }

  function licensePair(
    entry: ModelEntry,
  ): { text_sha256: string; declaration: LicenseDeclaration } | null {
    if (entry.license?.requires_acceptance !== true) return null;
    if (!entry.license.accepted) return null;
    if (entry.license.text_sha256 === null || entry.license.declaration === null) return null;
    return { text_sha256: entry.license.text_sha256, declaration: entry.license.declaration };
  }

  /** The URL is in the DOM as text, so a browser that never opened still
   * leaves the user a way forward. */
  function openDownload(entry: ModelEntry): void {
    void (async () => {
      try {
        await client.openDownload(entry.catalog_id);
        if (state.openFailureFor !== null) {
          state = { ...state, openFailureFor: null };
          render();
        }
      } catch {
        if (disposed) return;
        state = { ...state, openFailureFor: entry.catalog_id };
        render();
      }
    })();
  }

  /** The installer no longer bundles `llama-server`. When the runtime is absent
   * the settings must still point at the pinned release instead of a dead end;
   * the user downloads it and places it under the models root. */
  function runtimeBanner(): HTMLElement | null {
    const url = state.capabilities.runtime_download_url;
    if (state.capabilities.runtime || url === null) return null;
    const block = element("div", "models-runtime");
    block.dataset["testid"] = "model-runtime-download";
    block.setAttribute("role", "note");
    block.append(
      element("p", "models-remedy-title", "本地推理组件未随安装包提供"),
      element(
        "p",
        "models-remedy-detail",
        `把 llama-server 和相邻库解压到 <模型根>/runtime/llama/${url.includes("vulkan") ? "vulkan" : "metal"}/，然后重新检测。`,
      ),
    );
    const actions = element("div", "models-remedy-actions");
    const open = element("button", "models-action", "打开下载地址");
    open.type = "button";
    open.dataset["action"] = "open_runtime_download";
    open.dataset["url"] = url;
    open.addEventListener("click", () => {
      void (async () => {
        try {
          await client.openRuntimeDownload();
          if (state.runtimeDownloadFailure) {
            state = { ...state, runtimeDownloadFailure: false };
            render();
          }
        } catch {
          if (disposed) return;
          state = { ...state, runtimeDownloadFailure: true };
          render();
        }
      })();
    });
    const refresh = element("button", "models-action", "重新检测");
    refresh.type = "button";
    refresh.dataset["action"] = "refresh_runtime";
    refresh.addEventListener("click", () => void reload());
    actions.append(open, refresh);
    block.append(actions);
    if (state.runtimeDownloadFailure) {
      block.append(
        element("p", "models-blocked", "无法自动打开浏览器，请手动复制下面的地址。"),
        element("code", "models-download-url", url),
      );
    }
    return block;
  }

  /** `catalogId` is `null` for a failure that belongs to the section: there is
   * no row to act on, so only an action that reaches the backend without an
   * entry may render. Every other action would return before any command runs,
   * which is a button that does nothing when clicked. */
  function remedyBlock(code: string, catalogId: string | null): HTMLElement {
    const remedy = remedyFor(code);
    const block = element("div", "models-remedy");
    block.dataset["testid"] = "model-remedy";
    block.setAttribute("role", "alert");
    block.append(
      element("p", "models-remedy-title", remedy.title),
      element("p", "models-remedy-detail", remedy.detail),
    );
    const actions = element("div", "models-remedy-actions");
    for (const remedyAction of remedy.actions) {
      if (catalogId === null && remedyAction.kind !== "refresh") continue;
      const button = element("button", "models-action", remedyAction.label);
      button.type = "button";
      button.dataset["action"] = remedyAction.kind;
      button.dataset["catalogId"] = catalogId ?? "";
      button.addEventListener("click", () => {
        if (remedyAction.kind === "refresh" || remedyAction.kind === "import") void reload();
        else if (remedyAction.kind === "install") void run(catalogId ?? "", "download");
        else if (remedyAction.kind === "open_system_settings")
          void run(catalogId ?? "", "open_system_settings", remedyAction.pane);
        else void run(catalogId ?? "", remedyAction.kind as ModelAction);
      });
      actions.append(button);
    }
    block.append(actions);
    return block;
  }

  function licenseBlock(entry: ModelEntry): HTMLElement {
    const block = element("div", "models-license");
    block.dataset["testid"] = "model-license";
    block.append(
      element(
        "p",
        "models-remedy-detail",
        "启用前需要接受该模型的许可。声明仅记录你的选择，不收集位置。",
      ),
    );
    const select = element("select", "models-select");
    select.dataset["testid"] = "license-declaration";
    for (const option of DECLARATIONS) {
      const item = element("option", undefined, option.label);
      item.value = option.value;
      select.append(item);
    }
    const confirm = element("button", "models-action", "同意并继续");
    confirm.type = "button";
    confirm.dataset["action"] = "license_confirm";
    confirm.addEventListener("click", () => {
      const sha = entry.license?.text_sha256;
      if (sha === null || sha === undefined) return;
      void (async () => {
        try {
          const declaration = select.value as LicenseDeclaration;
          await client.acceptLicense(entry.catalog_id, sha, declaration);
          if (entry.asset_id === null) {
            await client.download({
              catalog_id: entry.catalog_id,
              intent_key: intentKey(entry.catalog_id),
              license: { text_sha256: sha, declaration },
            });
          }
          state = { ...state, licenseFor: null, failure: null };
          await reload();
        } catch (error) {
          if (disposed) return;
          state = {
            ...state,
            licenseFor: null,
            failure: { code: failureCode(error), catalogId: entry.catalog_id },
          };
          render();
        }
      })();
    });
    const cancel = element("button", "models-action is-quiet", "稍后");
    cancel.type = "button";
    cancel.addEventListener("click", () => {
      state = { ...state, licenseFor: null };
      render();
      void reload();
    });
    const actions = element("div", "models-remedy-actions");
    actions.append(select, confirm, cancel);
    block.append(actions);
    return block;
  }

  function row(entry: ModelEntry): HTMLElement {
    const uiState: UiState = projectUiState(entry);
    const line = element("article", "models-row");
    line.dataset["testid"] = "model-row";
    line.dataset["catalogId"] = entry.catalog_id;
    line.dataset["state"] = uiState;

    const head = element("div", "models-row-head");
    head.append(
      element("span", "models-name", entry.name),
      element("span", "models-state", UI_STATE_LABEL[uiState]),
    );
    if (uiState === "downloading" || uiState === "verifying") {
      head.append(element("span", "models-badge", uiState === "verifying" ? "校验" : "下载"));
    }
    line.append(head);

    const size = entry.installed_bytes > 0 ? entry.installed_bytes : entry.size_bytes;
    line.append(element("p", "models-size", formatBytes(size)));

    if (entry.download_url !== null) {
      const download = element("div", "models-download");
      download.dataset["testid"] = "model-download-url";
      const url = element("code", "models-download-url", entry.download_url);
      const button = element("button", "models-action is-quiet", "打开下载地址");
      button.type = "button";
      button.dataset["action"] = "open_download";
      button.dataset["catalogId"] = entry.catalog_id;
      button.addEventListener("click", () => openDownload(entry));
      download.append(url, button);
      line.append(download);
    }
    if (state.openFailureFor === entry.catalog_id) {
      line.append(
        element("p", "models-blocked", "无法自动打开浏览器，请手动复制上面的地址。"),
      );
    }
    if (entry.download_blocked !== null) {
      line.append(element("p", "models-blocked", DOWNLOAD_BLOCKED_NOTE[entry.download_blocked]));
    }

    const progress = progressText(entry.install);
    const percent = progressPercent(entry.install);
    if (progress !== null) {
      const bar = element("div", "models-progress");
      bar.dataset["testid"] = "model-progress";
      bar.setAttribute("role", "progressbar");
      if (percent !== null) {
        bar.setAttribute("aria-valuenow", String(percent));
        bar.setAttribute("aria-valuemin", "0");
        bar.setAttribute("aria-valuemax", "100");
      }
      const fill = element("span", "models-progress-fill");
      fill.style.inlineSize = `${percent ?? 30}%`;
      bar.append(fill);
      line.append(bar, element("p", "models-size", progress));
    }

    if (uiState === "running" && entry.runtime?.detail !== null) {
      line.append(element("p", "models-size", runtimeLabel(entry.runtime?.detail ?? "")));
    }
    if (uiState === "downloading" && entry.install?.queue_position !== null) {
      line.append(
        element("p", "models-size", `排队第 ${entry.install?.queue_position} 位`),
      );
    }

    if (uiState === "not_downloaded" && !entry.downloadable) {
      // No remote source exists for this entry, so there is no download to
      // offer. Say where the bytes come from instead of a button that fails.
      line.append(element("p", "models-size", "随应用离线包分发，本版本没有下载来源。"));
    }

    // One remedy per row: the failure of the click that just happened wins over
    // the operation snapshot, which still describes the previous attempt.
    const rowFailure = state.failure?.catalogId === entry.catalog_id ? state.failure.code : null;
    if (uiState === "failed" || rowFailure !== null) {
      line.append(
        remedyBlock(
          rowFailure ?? entry.install?.error_code ?? entry.runtime?.error_code ?? "UNKNOWN",
          entry.catalog_id,
        ),
      );
    }

    if (state.licenseFor === entry.catalog_id) {
      line.append(licenseBlock(entry));
    }

    const actions = element("div", "models-actions");
    for (const action of actionsFor(uiState, entry, state.capabilities.runtime)) {
      const button = element("button", "models-action", ACTION_LABEL[action]);
      button.type = "button";
      button.dataset["action"] = action;
      button.dataset["catalogId"] = entry.catalog_id;
      button.disabled = state.busy === `${entry.catalog_id}:${action}`;
      if (action === "load" || action === "unload") {
        button.disabled = state.busy !== null;
        if (state.busy === `${entry.catalog_id}:${action}`) {
          button.textContent = action === "load" ? "正在加载…" : "正在卸载…";
        } else if (action === "load") {
          button.textContent = "加载并设为默认";
        }
      }
      button.addEventListener("click", () => void run(entry.catalog_id, action));
      actions.append(button);
    }
    line.append(actions);
    return line;
  }

  function runtimeLabel(detail: string): string {
    const labels: Readonly<Record<string, string>> = {
      starting: "准备中",
      ready: "空闲",
      busy: "执行中",
      stopping: "卸载中",
      backoff: "等待重试",
    };
    return labels[detail] ?? "运行中";
  }

  function focusCatalogRow(catalogId: string): void {
    const rows = body.querySelectorAll<HTMLElement>('[data-testid="model-row"]');
    let target: HTMLElement | null = null;
    for (const row of rows) {
      if (row.dataset["catalogId"] === catalogId) {
        target = row;
        break;
      }
    }
    if (target === null) return;
    if (typeof target.scrollIntoView === "function") {
      target.scrollIntoView({ block: "nearest", behavior: "smooth" });
    }
    target.classList.add("is-focused");
    window.setTimeout(() => target?.classList.remove("is-focused"), 1600);
  }

  function checklist(features: readonly FeatureCapability[]): HTMLElement {
    const panel = element("div", "models-capabilities");
    panel.dataset["testid"] = "models-capabilities";
    panel.append(element("p", "models-capabilities-intro", CAPABILITY_INTRO));
    const list = element("div", "models-capabilities-list");
    for (const feature of features) {
      const card = element("article", "models-capability");
      card.dataset["testid"] = "models-capability";
      card.dataset["feature"] = feature.id;
      card.dataset["status"] = feature.status;
      const head = element("div", "models-capability-head");
      head.append(
        element("span", "models-capability-title", feature.title),
        element("span", "models-capability-status", CAPABILITY_STATUS_LABEL[feature.status]),
      );
      card.append(head);
      card.append(element("p", "models-capability-detail", feature.detail));
      const reqs = element("ul", "models-capability-reqs");
      for (const requirement of feature.requirements) {
        const item = element("li", "models-capability-req");
        item.dataset["status"] = requirement.status;
        item.dataset["kind"] = requirement.kind;
        const label = element(
          "span",
          "models-capability-req-label",
          `${REQUIREMENT_STATUS_LABEL[requirement.status]} · ${requirement.label}`,
        );
        item.append(label);
        if (
          requirement.kind === "model" &&
          requirement.installCatalogId !== null &&
          (requirement.status === "missing" || requirement.status === "blocked")
        ) {
          const jump = element("button", "models-action is-quiet", "查看");
          jump.type = "button";
          jump.dataset["action"] = "focus_model";
          jump.dataset["catalogId"] = requirement.installCatalogId;
          jump.addEventListener("click", () => focusCatalogRow(requirement.installCatalogId!));
          item.append(jump);
        }
        reqs.append(item);
      }
      card.append(reqs);
      if (feature.installCatalogId !== null) {
        const actions = element("div", "models-capability-actions");
        const install = element("button", "models-action", "安装所需模型");
        install.type = "button";
        install.dataset["action"] = "install_capability";
        install.dataset["catalogId"] = feature.installCatalogId;
        install.dataset["feature"] = feature.id;
        install.addEventListener("click", () => {
          focusCatalogRow(feature.installCatalogId!);
          void run(feature.installCatalogId!, "download");
        });
        actions.append(install);
        card.append(actions);
      }
      list.append(card);
    }
    panel.append(list);
    return panel;
  }

  function render(): void {
    body.textContent = "";
    // Only a list failure is section-wide; a row action's failure renders on
    // that row, so the header never claims the whole install surface is down.
    const failure = state.failure;
    const sectionFailure = failure !== null && failure.catalogId === null ? failure : null;
    if (sectionFailure !== null) {
      const block = remedyBlock(sectionFailure.code, null);
      block.dataset["scope"] = "section";
      body.append(block);
    }
    const runtime = runtimeBanner();
    if (runtime !== null) body.append(runtime);
    if (state.entries.length === 0) {
      if (sectionFailure === null) body.append(remedyBlock(EMPTY_LIST, null));
      syncPolling();
      return;
    }
    body.append(checklist(projectCapabilities(state.entries)));
    for (const entry of state.entries) body.append(row(entry));
    syncPolling();
  }

  // The install progress lives on the backend operation; the list snapshot
  // taken when the download starts never changes on its own (the design's
  // `models://progress` stream has no producer). Re-read the list while an
  // install is active so the percentage, phase and failure text move without
  // reopening the window.
  let poll: ReturnType<typeof setInterval> | null = null;
  function syncPolling(): void {
    if (disposed) return;
    const active =
      state.licenseFor === null &&
      state.entries.some((entry) => {
        const phase = entry.install?.phase;
        return phase === "queued" || phase === "downloading" || phase === "verifying";
      });
    if (active && poll === null) {
      poll = setInterval(() => void reload(), 1000);
    } else if (!active && poll !== null) {
      clearInterval(poll);
      poll = null;
    }
  }

  render();
  void reload();

  return () => {
    disposed = true;
    if (poll !== null) clearInterval(poll);
    poll = null;
    container.textContent = "";
  };
}
