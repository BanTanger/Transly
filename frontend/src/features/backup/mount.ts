/**
 * The backup and package-compatibility view (T25).
 *
 * Backup is the canonical `docs/design/20-desktop-integration.md` §6 operation:
 * create a consistent full snapshot, list complete backups, verify one, and
 * request a stop-write restore. The package check validates a pasted
 * `package-manifest.json` against the running package with no network access.
 *
 * The view only calls the typed [`BackupClient`]; it never owns the transport,
 * a file picker or the restore file swap itself.
 */

import type { FeatureMount, MountContext, Unmount } from "../../app/mount-contract";
import type {
  BackupClient,
  BackupSummary,
  PackageCheckReport,
} from "../../ipc/backup-client";

import "./backup.css";

export interface BackupMountContext extends MountContext {
  readonly backup?: BackupClient;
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

export function mountBackup(context: BackupMountContext): Unmount {
  const { root, backup: client } = context;
  if (!client) {
    return () => {};
  }
  const backup = client;
  let disposed = false;
  const disposers: Unmount[] = [];
  root.textContent = "";

  const shell = element("main", "backup");
  shell.append(
    element("h1", "backup-title", "备份与恢复"),
    element("p", "backup-hint", "完整本地备份包含数据库与全部持久资源，不含模型、缓存、日志与凭据。"),
  );

  const createRow = element("div", "backup-row");
  const createButton = element("button", "backup-create", "立即备份");
  createButton.type = "button";
  createRow.append(createButton);
  shell.append(createRow);

  const list = element("ul", "backup-list");
  const status = element("p", "backup-status");
  shell.append(list, status);

  const checkSection = element("section", "backup-check");
  checkSection.append(element("h2", "backup-section-title", "检查本地新版本"));
  const checkHint = element(
    "p",
    "backup-hint",
    "粘贴新包旁的 package-manifest.json 内容，检查是否兼容手动替换。",
  );
  const checkInput = element("textarea", "backup-check-input");
  checkInput.placeholder = '{ "product": "Transly", "version": "0.2.0", ... }';
  const checkButton = element("button", "backup-check-run", "检查");
  checkButton.type = "button";
  const checkResult = element("p", "backup-check-result");
  checkSection.append(checkHint, checkInput, checkButton, checkResult);
  shell.append(checkSection);
  root.append(shell);

  function renderSummary(item: BackupSummary): HTMLElement {
    const row = element("li", "backup-item");
    row.append(
      element("span", "backup-item-name", item.name),
      element("span", "backup-item-meta", `${item.asset_count} 资源 · ${item.created_at}`),
    );
    const verify = element("button", "backup-item-action", "校验");
    verify.type = "button";
    const restore = element("button", "backup-item-action", "恢复");
    restore.type = "button";
    row.append(verify, restore);

    const onVerify = async () => {
      if (disposed) return;
      try {
        const report = await backup.verify(item.name);
        status.textContent = report.compatible
          ? `校验通过：${item.name}`
          : `校验失败：schema 不兼容（${report.data_schema_version}）`;
      } catch (error) {
        status.textContent = error instanceof Error ? error.message : String(error);
      }
    };
    const onRestore = async () => {
      if (disposed) return;
      try {
        const report = await backup.restore(item.name);
        status.textContent = report.action === "restart_required"
          ? `已就绪：退出 Transly 后完成恢复（${report.asset_count} 资源）`
          : "恢复请求已提交";
      } catch (error) {
        status.textContent = error instanceof Error ? error.message : String(error);
      }
    };
    verify.addEventListener("click", onVerify);
    restore.addEventListener("click", onRestore);
    disposers.push(() => verify.removeEventListener("click", onVerify));
    disposers.push(() => restore.removeEventListener("click", onRestore));
    return row;
  }

  function renderCheck(report: PackageCheckReport): string {
    const label = {
      replace: "可替换（更新）",
      rebuild: "可替换（本地重建）",
      downgrade: "可替换（降级）",
      incompatible: "不兼容",
    }[report.action];
    const failed = report.checks.filter((check) => !check.passed);
    const detail = failed.map((check) => `${check.name}: ${check.detail}`).join("；");
    return detail.length > 0 ? `${label} —— ${detail}` : label;
  }

  async function refresh(): Promise<void> {
    if (disposed) return;
    list.textContent = "";
    try {
      const items = await backup.list();
      if (items.length === 0) {
        list.append(element("li", "backup-empty", "暂无备份"));
      } else {
        for (const item of items) {
          list.append(renderSummary(item));
        }
      }
    } catch (error) {
      status.textContent = error instanceof Error ? error.message : String(error);
    }
  }

  const onCreate = async () => {
    if (disposed) return;
    createButton.disabled = true;
    try {
      const report = await backup.create();
      status.textContent = `已备份：${report.name}（${report.asset_count} 资源）`;
      await refresh();
    } catch (error) {
      status.textContent = error instanceof Error ? error.message : String(error);
    } finally {
      if (!disposed) createButton.disabled = false;
    }
  };
  createButton.addEventListener("click", onCreate);
  disposers.push(() => createButton.removeEventListener("click", onCreate));

  const onCheck = async () => {
    if (disposed) return;
    const content = checkInput.value.trim();
    if (content.length === 0) {
      checkResult.textContent = "请先粘贴清单内容";
      return;
    }
    try {
      const report = await backup.checkPackage(content);
      checkResult.textContent = renderCheck(report);
    } catch (error) {
      checkResult.textContent = error instanceof Error ? error.message : String(error);
    }
  };
  checkButton.addEventListener("click", onCheck);
  disposers.push(() => checkButton.removeEventListener("click", onCheck));

  void refresh();

  return () => {
    disposed = true;
    for (const dispose of disposers) dispose();
    root.textContent = "";
  };
}

const backup: FeatureMount = {
  id: "backup",
  version: 1,
  mount(context: MountContext) {
    return mountBackup(context as BackupMountContext);
  },
};

export default backup;
