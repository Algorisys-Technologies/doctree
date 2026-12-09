import { CollabKind, Database, copyDoc, rowBodyId, type CopyKind, type PageKind, type TreeItem } from "@doctree/model";
import type { PageHandle, Workspace } from "./workspace";

const KIND: Record<CopyKind, CollabKind> = {
  document: CollabKind.Document,
  database: CollabKind.Database,
  row: CollabKind.Row,
};

/**
 * Copy a page and the pages under it (not those in the trash) to `parentId`.
 * Databases come with their rows and the rows' pages; links among the copied
 * pages and rows point at the copies. Returns the new page's id.
 */
export async function duplicatePage(
  ws: Workspace,
  pageId: string,
  parentId: string,
  opts: { name?: string; afterId?: string } = {},
): Promise<string> {
  const pages = ws.folder;
  const root = pages.meta(pageId);
  if (!root) throw new Error("No such page.");
  type Node = { id: string; name: string; kind: PageKind; icon: string; children: Node[] };
  const tree: Node = { id: pageId, name: root.name, kind: root.kind, icon: root.icon, children: pages.tree(pageId) as TreeItem[] };
  const all: Node[] = [];
  const walk = (n: Node) => {
    all.push(n);
    n.children.forEach(walk);
  };
  walk(tree);

  // New ids for every page and every row, so links among them can follow.
  const ids = new Map<string, string>(all.map((n) => [n.id, crypto.randomUUID()]));
  const handles: PageHandle[] = [];
  const open = (oid: string, kind: CopyKind, fresh = false) => {
    const h = ws.openCollab(oid, KIND[kind], { fresh });
    handles.push(h);
    return h;
  };
  try {
    // What to copy: [from, to, kind].
    const jobs: Array<[string, string, CopyKind]> = [];
    for (const n of all) {
      if (n.kind === "document") jobs.push([n.id, ids.get(n.id)!, "document"]);
      if (n.kind !== "database") continue;
      jobs.push([n.id, ids.get(n.id)!, "database"]);
      const h = open(n.id, "database");
      await h.ready;
      for (const row of new Database(h.doc).rowIds()) {
        const copy = crypto.randomUUID();
        ids.set(row, copy);
        jobs.push([row, copy, "row"]);
        jobs.push([await rowBodyId(row), await rowBodyId(copy), "document"]);
      }
    }
    const map = (s: string) => ids.get(s) ?? s;
    const stamp = { by: ws.userId, at: Date.now() };
    // The copies have new ids: nothing to wait for on the server.
    const opened = jobs.map(([from, to, kind]) => [open(from, kind), open(to, kind, true), kind] as const);
    await Promise.all(opened.flatMap(([a, b]) => [a.ready, b.ready]));
    for (const [from, to, kind] of opened) copyDoc(from.doc, to.doc, kind, map, stamp);
  } finally {
    await Promise.all(handles.map((h) => h.destroy()));
  }

  // The tree last, so nobody opens a copy before its content is there.
  const add = (n: Node, parent: string, name: string, afterId?: string) => {
    const id = pages.addPage(parent, { id: ids.get(n.id)!, name, kind: n.kind, icon: n.icon }, ws.userId, afterId);
    for (const c of n.children) add(c, id, c.name);
  };
  add(tree, parentId, opts.name ?? root.name, opts.afterId);
  return ids.get(pageId)!;
}
