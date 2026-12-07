import { Folder } from "@doctree/model";
import { openDoc, type DocStore, type PersistedDoc } from "@doctree/sync";
import * as Y from "yjs";
import { fillWelcome } from "./seed";

const KEY = "doctree.local-workspace";

interface LocalIds {
  workspaceId: string;
  userId: string;
}

function localIds(): LocalIds {
  const saved = localStorage.getItem(KEY);
  if (saved) return JSON.parse(saved) as LocalIds;
  const ids = { workspaceId: crypto.randomUUID(), userId: crypto.randomUUID() };
  localStorage.setItem(KEY, JSON.stringify(ids));
  return ids;
}

export interface Workspace {
  folder: Folder;
  userId: string;
  store: DocStore;
  /** Open a page's document. The caller destroys it when done. */
  openPage(pageId: string): PersistedDoc;
  /** Delete a page and its subtree for good, documents included. */
  deleteForever(pageId: string): Promise<void>;
}

/** The fragment a page's blocks live in. */
export const contentOf = (doc: Y.Doc) => doc.getXmlFragment("content");

/**
 * Phase 1: one local workspace per device, persisted in `store`.
 * The folder doc's id is the workspace id; a page's document id is the page id.
 */
export async function openLocalWorkspace(store: DocStore): Promise<Workspace> {
  const { workspaceId, userId } = localIds();
  const persisted = openDoc(store, workspaceId);
  await persisted.ready;
  const folder = new Folder(persisted.doc, workspaceId);

  if (folder.pages.size === 0) {
    const general = folder.addPage(workspaceId, { name: "General", kind: "space" }, userId);
    folder.addPage(workspaceId, { name: "Private", kind: "space" }, userId);
    const welcome = folder.addPage(general, { name: "Welcome to Doctree", kind: "document", icon: "👋" }, userId);
    const page = openDoc(store, welcome);
    await page.ready;
    fillWelcome(contentOf(page.doc));
    await page.destroy();
  }

  return {
    folder,
    userId,
    store,
    openPage: (pageId) => openDoc(store, pageId),
    async deleteForever(pageId) {
      const ids = folder.removeForever(pageId);
      await Promise.all(ids.map((id) => store.remove(id)));
    },
  };
}
