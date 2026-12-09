import * as Y from "yjs";
import type { PageKind } from "./kinds";

/**
 * The folder doc: one per workspace, holding the page tree.
 *
 *   pages:    Map<pageId, Map<prop, value>>   one key per property, so edits merge
 *   children: Map<parentId, Array<pageId>>    order lives here; a move is one array edit
 *   trash:    Map<pageId, {deletedAt, deletedBy}>
 *
 * The workspace id is the root parent: top-level pages (usually spaces) are its children.
 */
export interface PageMeta {
  id: string;
  name: string;
  kind: PageKind;
  icon: string;
  createdAt: number;
  createdBy: string;
  /** Offered as a template when making new pages. */
  template: boolean;
}

export interface TreeItem {
  id: string;
  name: string;
  kind: PageKind;
  icon: string;
  /** A restricted page: only the people and groups on its list see it. */
  restricted?: boolean;
  children: TreeItem[];
}

export class Folder {
  readonly pages: Y.Map<Y.Map<unknown>>;
  readonly children: Y.Map<Y.Array<string>>;
  readonly trash: Y.Map<{ deletedAt: number; deletedBy: string }>;

  constructor(
    readonly doc: Y.Doc,
    readonly rootId: string,
  ) {
    this.pages = doc.getMap("pages");
    this.children = doc.getMap("children");
    this.trash = doc.getMap("trash");
  }

  private childList(parentId: string): Y.Array<string> {
    let list = this.children.get(parentId);
    if (!list) {
      list = new Y.Array<string>();
      this.children.set(parentId, list);
    }
    return list;
  }

  /** Create a page under `parentId`, after `afterId` (or at the end). Returns the new id. */
  addPage(parentId: string, page: { name: string; kind: PageKind; icon?: string; id?: string }, by: string, afterId?: string): string {
    const id = page.id ?? crypto.randomUUID();
    this.doc.transact(() => {
      const props = new Y.Map<unknown>();
      this.pages.set(id, props);
      props.set("name", page.name);
      props.set("kind", page.kind);
      props.set("icon", page.icon ?? "");
      props.set("createdAt", Date.now());
      props.set("createdBy", by);
      this.insertChild(parentId, id, afterId);
    });
    return id;
  }

  private insertChild(parentId: string, id: string, afterId?: string) {
    const list = this.childList(parentId);
    const at = afterId === undefined ? list.length : list.toArray().indexOf(afterId) + 1;
    list.insert(at < 0 ? list.length : at, [id]);
  }

  setTemplate(id: string, template: boolean) {
    const p = this.pages.get(id);
    if (!p) return;
    if (template) p.set("template", true);
    else p.delete("template");
  }

  /** Pages marked as templates, not in the trash. */
  templates(): PageMeta[] {
    return [...this.pages.keys()]
      .filter((id) => this.pages.get(id)?.get("template") === true && !this.isTrashed(id))
      .map((id) => this.meta(id)!);
  }

  rename(id: string, name: string) {
    this.pages.get(id)?.set("name", name);
  }

  parentOf(id: string): string | undefined {
    for (const [parentId, list] of this.children) {
      if (list.toArray().includes(id)) return parentId;
    }
    return undefined;
  }

  /** Move a page (and its subtree) under a new parent. Refuses to move a page into itself. */
  move(id: string, newParentId: string, afterId?: string) {
    if (id === newParentId || this.isAncestor(id, newParentId)) {
      throw new Error("cannot move a page into its own subtree");
    }
    this.doc.transact(() => {
      const from = this.parentOf(id);
      if (from !== undefined) {
        const list = this.childList(from);
        const i = list.toArray().indexOf(id);
        if (i >= 0) list.delete(i, 1);
      }
      this.insertChild(newParentId, id, afterId);
    });
  }

  private isAncestor(ancestorId: string, id: string): boolean {
    for (let p = this.parentOf(id); p !== undefined; p = this.parentOf(p)) {
      if (p === ancestorId) return true;
    }
    return false;
  }

  moveToTrash(id: string, by: string) {
    this.trash.set(id, { deletedAt: Date.now(), deletedBy: by });
  }

  restore(id: string) {
    this.trash.delete(id);
  }

  /** A page and every page under it, depth first. */
  subtree(id: string): string[] {
    const out = [id];
    for (const child of this.children.get(id)?.toArray() ?? []) out.push(...this.subtree(child));
    return out;
  }

  /** Pages in the trash, most recently deleted first. */
  trashed(): Array<PageMeta & { deletedAt: number }> {
    const out: Array<PageMeta & { deletedAt: number }> = [];
    for (const [id, info] of this.trash) {
      const m = this.meta(id);
      if (m) out.push({ ...m, deletedAt: info.deletedAt });
    }
    return out.sort((a, b) => b.deletedAt - a.deletedAt);
  }

  /** True when the page or one of its ancestors is in the trash. */
  isTrashed(id: string): boolean {
    for (let p: string | undefined = id; p !== undefined; p = this.parentOf(p)) {
      if (this.trash.has(p)) return true;
    }
    return false;
  }

  /**
   * Delete a page and its subtree for good. Returns the removed page ids, so the
   * caller can delete their documents too.
   */
  removeForever(id: string): string[] {
    const ids = this.subtree(id);
    this.doc.transact(() => {
      const parent = this.parentOf(id);
      if (parent !== undefined) {
        const list = this.children.get(parent)!;
        const i = list.toArray().indexOf(id);
        if (i >= 0) list.delete(i, 1);
      }
      for (const x of ids) {
        this.pages.delete(x);
        this.children.delete(x);
        this.trash.delete(x);
      }
    });
    return ids;
  }

  meta(id: string): PageMeta | undefined {
    const p = this.pages.get(id);
    if (!p) return undefined;
    return {
      id,
      name: (p.get("name") as string) ?? "",
      kind: (p.get("kind") as PageKind) ?? "document",
      icon: (p.get("icon") as string) ?? "",
      createdAt: (p.get("createdAt") as number) ?? 0,
      createdBy: (p.get("createdBy") as string) ?? "",
      template: p.get("template") === true,
    };
  }

  /** The visible tree (trashed pages and their subtrees are left out). */
  tree(parentId: string = this.rootId): TreeItem[] {
    const ids = this.children.get(parentId)?.toArray() ?? [];
    const out: TreeItem[] = [];
    for (const id of ids) {
      if (this.trash.has(id)) continue;
      const m = this.meta(id);
      if (!m) continue;
      out.push({ id, name: m.name, kind: m.kind, icon: m.icon, children: this.tree(id) });
    }
    return out;
  }
}
