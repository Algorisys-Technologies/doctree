import * as Y from "yjs";
import { Folder, type PageMeta, type TreeItem } from "./folder";
import type { PageKind } from "./kinds";

/** What someone may do with a page: read it, also comment on it, or also edit it. */
export type AccessLevel = "view" | "comment" | "edit";

/**
 * A restricted page the user may open: its subtree is a folder doc of its own,
 * shown under the page it sits under (`parentId`, in folder `parentFolder`),
 * after that page's own children, in `position` order.
 */
export interface Section {
  pageId: string;
  folder: Folder;
  parentFolder: string;
  parentId: string | null;
  position: number;
  access: AccessLevel;
}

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
 *
 * Restricted pages (sections) are folder docs of their own, mounted under
 * the page they sit under. Moving a section's own page is the server's to do
 * (`onSectionMove`); pages moved into or out of a section are re-tagged by
 * the server when it gets the folder docs' updates.
 */
export class Pages {
  private sections = new Map<string, Section>();
  private watchers = new Set<() => void>();
  private watched: Folder[] = [];

  constructor(
    readonly shared: Folder,
    readonly mine?: Folder,
    private readonly onPrivacy?: (change: PrivacyChange) => void,
    private readonly onSectionMove?: (pageId: string, parentId: string, afterId?: string) => void,
  ) {
    this.watch();
  }

  /** Sections first: while a page moves into one, the copy there is the one that counts. */
  private get all(): Folder[] {
    const sections = [...this.sections.values()].map((s) => s.folder);
    return this.mine ? [...sections, this.shared, this.mine] : [...sections, this.shared];
  }

  /** The restricted pages the user may open now (replacing those known before). */
  setSections(sections: Section[]) {
    this.sections = new Map(sections.map((s) => [s.pageId, s]));
    this.watch();
    for (const fn of this.watchers) fn();
  }

  /** The section a page is in (the nearest restricted page at or above it). */
  sectionOf(id: string): Section | undefined {
    const f = this.folderOf(id);
    return [...this.sections.values()].find((s) => s.folder === f);
  }

  /** The page has a list of its own (it is a section's page). */
  isRestricted(id: string): boolean {
    return this.sections.has(id);
  }

  /** What the user may do with a page: by its section's list; any other page, edit. */
  access(id: string): AccessLevel {
    return this.sectionOf(id)?.access ?? "edit";
  }

  /** Where a section shows: under its page when that is here, else at the top. */
  private mountOf(s: Section): string {
    const at = s.parentId ?? s.parentFolder;
    if (at === this.mine?.rootId) return this.rootId;
    const f = this.folderOf(at);
    return f && f !== s.folder ? at : this.rootId;
  }

  /** Whether `id` is `ancestor` or somewhere under it, sections included. */
  private isUnder(id: string, ancestor: string): boolean {
    for (let at: string | undefined = id; at !== undefined && at !== this.rootId; at = this.parentOf(at)) {
      if (at === ancestor) return true;
    }
    return false;
  }

  private sectionsUnder(parentId: string): Section[] {
    return [...this.sections.values()].filter((s) => this.mountOf(s) === parentId).sort((a, b) => a.position - b.position);
  }

  private watch() {
    const docs = new Set(this.all.map((f) => f.doc));
    for (const f of this.watched) if (!docs.has(f.doc)) f.doc.off("update", this.fire);
    for (const f of this.all) if (!this.watched.includes(f)) f.doc.on("update", this.fire);
    this.watched = this.all;
  }

  private fire = () => {
    for (const fn of this.watchers) fn();
  };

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

  /** Call `fn` on every change to any folder, and when sections come or go; returns a function that stops it. */
  observe(fn: () => void): () => void {
    this.watchers.add(fn);
    return () => {
      this.watchers.delete(fn);
    };
  }

  /** Every page id, in every folder. */
  ids(): string[] {
    return this.all.flatMap((f) => [...f.pages.keys()]);
  }

  meta(id: string): PageMeta | undefined {
    return this.folderOf(id)?.meta(id);
  }

  /** The visible tree under a page, with the sections mounted there (marked `restricted`). */
  tree(parentId: string = this.rootId): TreeItem[] {
    const f = this.folderOf(parentId);
    const out: TreeItem[] = [];
    if (f) {
      for (const id of f.children.get(parentId)?.toArray() ?? []) {
        if (f.trash.has(id) || this.sections.has(id)) continue;
        const m = f.meta(id);
        if (m) out.push({ id, name: m.name, kind: m.kind, icon: m.icon, children: this.tree(id) });
      }
    }
    for (const s of this.sectionsUnder(parentId)) {
      if (s.folder.trash.has(s.pageId)) continue;
      const m = s.folder.meta(s.pageId);
      if (m) out.push({ id: s.pageId, name: m.name, kind: m.kind, icon: m.icon, restricted: true, children: this.tree(s.pageId) });
    }
    return out;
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
    const s = this.sections.get(id);
    if (s) return this.mountOf(s);
    return this.folderOf(id)?.parentOf(id);
  }

  subtree(id: string): string[] {
    return this.folderOf(id)?.subtree(id) ?? [id];
  }

  isTrashed(id: string): boolean {
    for (let at: string | undefined = id; at !== undefined; ) {
      const f = this.folderOf(at);
      if (!f) return false;
      if (f.isTrashed(at)) return true;
      // Up through a section's page to where it is mounted.
      const s = [...this.sections.values()].find((x) => x.folder === f);
      at = s ? (s.parentId ?? undefined) : undefined;
    }
    return false;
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
    // A section's page moves by its mount, which the server keeps.
    if (this.access(id) !== "edit" || this.access(newParentId) !== "edit") throw new Error("you may not edit there");
    if (this.isUnder(newParentId, id)) throw new Error("cannot move a page into its own subtree");
    const s = this.sections.get(id);
    if (s) {
      // Within the folder it shows in (another section, or private, would be a new list).
      const into = newParentId === this.rootId ? this.shared : this.folderOf(newParentId);
      if (into?.rootId !== s.parentFolder) throw new Error("a restricted page moves within the pages it shows among");
      this.onSectionMove?.(id, newParentId, afterId);
      return;
    }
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
    if (from === this.mine || to === this.mine) this.report(ids, to === this.mine);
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
