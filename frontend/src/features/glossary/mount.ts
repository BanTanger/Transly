import type { FeatureMount, MountContext, Unmount } from "../../app/mount-contract";
import type { GlossaryTerm } from "../../generated/types";
import type { GlossaryClient } from "../../ipc/glossary-client";
import type { PortableClient } from "../../ipc/portable-client";

import "./glossary.css";

/**
 * The glossary sub-view (T23). Terms are the canonical glossary table; an edit
 * writes through the client immediately and a failed write leaves the visible
 * row unchanged (the canonical reply replaces it). Import/export goes through
 * the portable client and never owns the transport.
 */
export interface GlossaryMountContext extends MountContext {
  readonly glossary?: GlossaryClient;
  readonly portable?: PortableClient;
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

export function mountGlossary(context: GlossaryMountContext): Unmount {
  const { root, glossary: client, portable } = context;
  if (!client) {
    return () => {};
  }
  const glossary = client;
  let disposed = false;
  const disposers: Unmount[] = [];
  root.textContent = "";

  const shell = element("main", "glossary");
  const list = element("ul", "glossary-list");
  const form = element("form", "glossary-form");
  const source = element("input", "glossary-input");
  source.placeholder = "原文";
  source.required = true;
  const target = element("input", "glossary-input");
  target.placeholder = "译文";
  target.required = true;
  const matchMode = element("select", "glossary-select");
  for (const [value, label] of [
    ["exact", "精确"],
    ["word", "词"],
    ["substring", "子串"],
  ] as const) {
    const option = element("option", undefined, label);
    option.value = value;
    matchMode.append(option);
  }
  const submit = element("button", "glossary-add", "添加");
  submit.type = "submit";
  form.append(source, target, matchMode, submit);
  shell.append(list, form);
  root.append(shell);

  function renderTerm(term: GlossaryTerm): HTMLElement {
    const row = element("li", "glossary-row");
    const text = element(
      "span",
      "glossary-row-text",
      `${term.source} → ${term.target}`,
    );
    row.append(text);
    const remove = element("button", "glossary-remove", "删除");
    remove.type = "button";
    const onRemove = async () => {
      await glossary.remove(term.id);
      if (disposed) return;
      await refresh();
    };
    remove.addEventListener("click", onRemove);
    disposers.push(() => remove.removeEventListener("click", onRemove));
    row.append(remove);
    return row;
  }

  async function refresh(): Promise<void> {
    const terms = await glossary.list(null, null);
    if (disposed) return;
    list.textContent = "";
    for (const term of terms) list.append(renderTerm(term));
  }

  const onSubmit = async (event: Event) => {
    event.preventDefault();
    if (source.value === "" || target.value === "") return;
    await glossary.upsert({
      source_lang: "en",
      target_lang: "zh-Hans",
      source: source.value,
      target: target.value,
      match_mode: matchMode.value as GlossaryTerm["match_mode"],
    });
    source.value = "";
    target.value = "";
    if (disposed) return;
    await refresh();
  };
  form.addEventListener("submit", onSubmit);
  disposers.push(() => form.removeEventListener("submit", onSubmit));

  // Export is a read-only action; the host owns the save dialog. The secrecy
  // notice (history contains source and target text) is the host's concern.
  if (portable) {
    const exportRow = element("div", "glossary-actions");
    const exportButton = element("button", "glossary-export", "导出 JSON");
    exportButton.type = "button";
    const onExport = () => {
      void portable.exportJson("glossary");
    };
    exportButton.addEventListener("click", onExport);
    disposers.push(() => exportButton.removeEventListener("click", onExport));
    exportRow.append(exportButton);
    shell.append(exportRow);
  }

  void refresh();

  return () => {
    disposed = true;
    for (const dispose of disposers.splice(0).reverse()) dispose();
    root.textContent = "";
  };
}

const glossary: FeatureMount = {
  id: "glossary",
  version: 1,
  mount: (context) => mountGlossary(context as GlossaryMountContext),
};

export default glossary;
