/**
 * The document surface: the result document and inspector, rendered through
 * the shared `components/document/doc-view`. The launcher window hosts this
 * same view inline; a future document window mounts this feature directly.
 *
 * The document id arrives as `data-document-id` on the host root element (or
 * `#document=<id>` in the window hash) because the frozen v1 mount context
 * carries no document id.
 */

import type { FeatureMount, MountContext, Unmount } from "../../app/mount-contract";
import { DocumentStore } from "../../app/store/document-store";
import { mountDocumentView } from "../../components/document/doc-view";

import "./document.css";

function readDocumentId(root: HTMLElement): string | null {
  const attribute = root.dataset["documentId"];
  if (typeof attribute === "string" && attribute.length > 0) return attribute;
  const hash = window.location.hash;
  if (hash.startsWith("#document=")) {
    const id = hash.slice("#document=".length);
    if (id.length > 0) return id;
  }
  return null;
}

export function mountDocument(context: MountContext): Unmount {
  const { root, ipc } = context;
  let disposed = false;
  let unmount: Unmount | null = null;

  root.textContent = "";
  root.dataset["feature"] = "document";

  const message = document.createElement("p");
  message.className = "document-placeholder";
  message.textContent = "未指定文档";
  root.append(message);

  const documentId = readDocumentId(root);
  if (documentId !== null) {
    void (async () => {
      const store = new DocumentStore({ ipc, documentId, jobId: null });
      try {
        await store.open();
      } catch {
        if (disposed) return;
        message.textContent = "无法打开文档";
        return;
      }
      if (disposed) return;
      message.remove();
      unmount = mountDocumentView({
        root,
        ipc,
        store,
        edits: context.edits,
        saveExport: context.saveExport,
      });
    })();
  }

  return () => {
    disposed = true;
    unmount?.();
    unmount = null;
    root.textContent = "";
  };
}

const documentFeature: FeatureMount = {
  id: "document",
  version: 1,
  mount: mountDocument,
};

export default documentFeature;
