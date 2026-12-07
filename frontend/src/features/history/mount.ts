import type { FeatureMount, MountContext, Unmount } from "../../app/mount-contract";
import type { Id } from "../../generated/types";
import type { HistoryClient, HistorySummary } from "../../ipc/history-client";

import "./history.css";

/**
 * The searchable history overlay (T23). First screen is at most six rows, the
 * query is a case-insensitive title substring, and there is no pagination or
 * bulk action. An entry is a read-only snapshot; opening it is the host's
 * action, so the feature only calls back with the id.
 */
export interface HistoryMountContext extends MountContext {
  readonly history?: HistoryClient;
  readonly onOpen?: (id: Id) => void;
}

const KIND_LABELS: Readonly<Record<string, string>> = {
  subtitle: "字幕",
  audio: "音频",
  web: "网页",
  speech: "语音",
  text: "文本",
  image: "图片",
  comic: "漫画",
  pdf: "PDF",
  video: "视频",
};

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

export function mountHistory(context: HistoryMountContext): Unmount {
  const { root, history: client, onOpen } = context;
  if (!client) {
    // Without a wired client an unimplemented feature must not look available.
    return () => {};
  }
  const history = client;
  let disposed = false;
  const disposers: Unmount[] = [];
  root.textContent = "";

  const shell = element("main", "history-overlay");
  const search = element("input", "history-search");
  search.type = "search";
  search.placeholder = "搜索历史";
  const list = element("ul", "history-list");
  shell.append(search, list);
  root.append(shell);

  function renderItem(item: HistorySummary): HTMLElement {
    const entry = element("button", "history-item");
    entry.type = "button";
    const title = element("span", "history-item-title", item.title);
    const meta = element(
      "span",
      "history-item-meta",
      `${KIND_LABELS[item.kind] ?? item.kind} · ${item.item_count} 条`,
    );
    entry.append(title, meta);
    if (onOpen) {
      const onClick = () => onOpen(item.id);
      entry.addEventListener("click", onClick);
      disposers.push(() => entry.removeEventListener("click", onClick));
    }
    return entry;
  }

  async function render(query: string): Promise<void> {
    const items = await history.list(query === "" ? null : query);
    if (disposed) return;
    list.textContent = "";
    for (const item of items) list.append(renderItem(item));
  }

  const onInput = () => {
    void render(search.value);
  };
  search.addEventListener("input", onInput);
  disposers.push(() => search.removeEventListener("input", onInput));

  void render("");

  return () => {
    disposed = true;
    for (const dispose of disposers.splice(0).reverse()) dispose();
    root.textContent = "";
  };
}

const history: FeatureMount = {
  id: "history",
  version: 1,
  mount: (context) => mountHistory(context as HistoryMountContext),
};

export default history;
