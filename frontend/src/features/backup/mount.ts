/**
 * The backup view (T25).
 *
 * Backup is the canonical `docs/design/20-desktop-integration.md` §6 operation:
 * create a consistent full snapshot, list complete backups, verify one, and
 * request a stop-write restore. Package compatibility now belongs to the
 * in-app update, which downloads its own manifest.
 *
 * The view only calls the typed [`BackupClient`]; it never owns the transport,
 * a file picker or the restore file swap itself.
 */

import type { FeatureMount, MountContext, Unmount } from "../../app/mount-contract";
import type { BackupClient, BackupSummary } from "../../ipc/backup-client";

import "./backup.css";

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

export function mountBackup(context: MountContext): Unmount {
  const { root, backup: client } = context;
  if (!client) {
    return () => {};
  }
  const backup: BackupClient = client;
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
    return mountBackup(context);
  },
};

export default backup;
