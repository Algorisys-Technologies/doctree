import * as Y from "yjs";
import { Folder, type PageMeta, type TreeItem } from "./folder";
import type { PageKind } from "./kinds";

/** A page doc whose privacy changed: the server is told, so it can lock or unlock it. */
export interface PrivacyChange {
  docs: Array<{ oid: string; kind: "document" | "database" }>;
  private: boolean;
}

/**
 * The page tree a member sees: the workspace's folder, and (with an account)
 * their own private folder, a separate doc only they can open. Pages are found
 * in whichever folder holds them; a move between the two carries the subtree
 * across and reports the privacy change.
 */
export class Pages {
  private readonly all: Folder[];

  constructor(
    readonly shared: Folder,
    readonly mine?: Folder,
    private readonly onPrivacy?: (change: PrivacyChange) => void,
  ) {
    this.all = mine ? [shared, mine] : [shared];
  }

  get rootId(): string {
    return this.shared.rootId;
  }

  /** The private folder's root, when there is one. */
  get privateRootId(): string | undefined {
    return this.mine?.rootId;
  }

  /** The folder a page (or a folder root) is in. */
  folderOf(id: string): Folder | undefined {
    return this.all.find((f) => f.rootId === id || f.pages.has(id));
  }

  isPrivate(id: string): boolean {
    return !!this.mine && this.folderOf(id) === this.mine;
  }

  /** Call `fn` on every change to either folder; returns a function that stops it. */
  observe(fn: () => void): () => void {
    for (const f of this.all) f.doc.on("update", fn);
    return () => {
      for (const f of this.all) f.doc.off("update", fn);
    };
  }

  /** Every page id, in both folders. */
  ids(): string[] {
    return this.all.flatMap((f) => [...f.pages.keys()]);
  }

  meta(id: string): PageMeta | undefined {
    return this.folderOf(id)?.meta(id);
  }

  tree(parentId: string = this.rootId): TreeItem[] {
    return this.folderOf(parentId)?.tree(parentId) ?? [];
  }

  addPage(parentId: string, page: { name: string; kind: PageKind; icon?: string; id?: string }, by: string, afterId?: string): string {
    const folder = this.folderOf(parentId) ?? this.shared;
    const id = folder.addPage(parentId, page, by, afterId);
    if (folder === this.mine) this.report([id], true);
    return id;
  }

  setTemplate(id: string, template: boolean) {
    this.folderOf(id)?.setTemplate(id, template);
  }

  /** Templates of both folders, by name. */
  templates(): PageMeta[] {
    return this.all.flatMap((f) => f.templates()).sort((a, b) => a.name.localeCompare(b.name));
  }

  rename(id: string, name: string) {
    this.folderOf(id)?.rename(id, name);
  }

  parentOf(id: string): string | undefined {
    return this.folderOf(id)?.parentOf(id);
  }

  subtree(id: string): string[] {
    return this.folderOf(id)?.subtree(id) ?? [id];
  }

  isTrashed(id: string): boolean {
    return this.folderOf(id)?.isTrashed(id) ?? false;
  }

  moveToTrash(id: string, by: string) {
    this.folderOf(id)?.moveToTrash(id, by);
  }

  restore(id: string) {
    this.folderOf(id)?.restore(id);
  }

  removeForever(id: string): string[] {
    return this.folderOf(id)?.removeForever(id) ?? [];
  }

  trashed(): Array<PageMeta & { deletedAt: number }> {
    return this.all.flatMap((f) => f.trashed()).sort((a, b) => b.deletedAt - a.deletedAt);
  }

  /**
   * Move a page (and its subtree) under a new parent, in either folder. Across
   * folders the pages keep their ids (so their content stays), and the move is
   * reported as a privacy change.
   */
  move(id: string, newParentId: string, afterId?: string) {
    const from = this.folderOf(id);
    const to = this.folderOf(newParentId);
    if (!from || !to) throw new Error("no such page");
    if (from === to) return from.move(id, newParentId, afterId);
    const ids = from.subtree(id);
    // Copy first, then remove: a crash in between leaves a copy, never a loss.
    to.doc.transact(() => {
      for (const x of ids) {
        const src = from.pages.get(x);
        if (!src) continue;
        const props = new Y.Map<unknown>();
        for (const [k, v] of src) props.set(k, v);
        to.pages.set(x, props);
        const kids = from.children.get(x)?.toArray() ?? [];
        if (kids.length) to.children.set(x, Y.Array.from(kids));
        const trashed = from.trash.get(x);
        if (trashed && x !== id) to.trash.set(x, trashed);
      }
      const list = to.children.get(newParentId) ?? to.children.set(newParentId, new Y.Array<string>());
      const at = afterId === undefined ? list.length : list.toArray().indexOf(afterId) + 1;
      list.insert(at < 0 ? list.length : at, [id]);
    });
    from.removeForever(id);
    this.report(ids, to === this.mine);
  }

  private report(ids: string[], isPrivate: boolean) {
    if (!this.onPrivacy) return;
    const docs = ids.flatMap((oid) => {
      const kind = this.meta(oid)?.kind;
      return kind === "document" || kind === "database" ? [{ oid, kind }] : [];
    });
    if (docs.length) this.onPrivacy({ docs, private: isPrivate });
  }
}
