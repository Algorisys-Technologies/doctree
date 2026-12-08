import * as Y from "yjs";

/**
 * Sub-pages: a block that is a page of its own, a child of the page it sits
 * in. The block is an embed of kind "page" whose ref is the child's id.
 *
 * Deleting the block puts the child in the trash, and bringing the block back
 * (undo, paste) takes it out again. Only edits made here count: another
 * device that deletes the block does the same on its side.
 */

/** The folder operations sub-pages need. */
export interface SubPageFolder {
  meta(id: string): unknown;
  isTrashed(id: string): boolean;
  moveToTrash(id: string, by: string): void;
  restore(id: string): void;
}

/** Ids of the pages the top-level sub-page blocks of a page point to. */
export function subPageRefs(content: Y.XmlFragment): Set<string> {
  const out = new Set<string>();
  const scan = (nodes: Array<Y.XmlElement | Y.XmlText | Y.XmlHook>) => {
    for (const node of nodes) {
      if (!(node instanceof Y.XmlElement)) continue;
      if (node.nodeName === "embed" && node.getAttribute("kind") === "page") {
        const ref = node.getAttribute("ref");
        if (ref) out.add(String(ref));
      } else if (LISTS.has(node.nodeName)) scan(node.toArray());
    }
  };
  scan(content.toArray());
  return out;
}

/** Elements that hold blocks: a columns block and its columns. */
const LISTS = new Set(["columns", "column"]);

/**
 * Trash the pages whose blocks went away and restore those whose blocks came
 * back. Pages already in the trash (or under a trashed page) are left alone
 * when their block goes; a page is restored only if it is itself in the trash.
 */
export function reconcileSubPages(folder: SubPageFolder, before: Set<string>, after: Set<string>, by: string) {
  for (const id of before) {
    if (!after.has(id) && folder.meta(id) && !folder.isTrashed(id)) folder.moveToTrash(id, by);
  }
  for (const id of after) {
    if (!before.has(id) && folder.meta(id)) folder.restore(id);
  }
}

/**
 * Keep a page's sub-pages in step with their blocks, for edits made on this
 * device (typing, deleting, undo). Returns a function that stops watching.
 */
export function watchSubPages(content: Y.XmlFragment, folder: SubPageFolder, by: () => string, canEdit: () => boolean): () => void {
  let known = subPageRefs(content);
  const onChange = (events: Array<Y.YEvent<Y.XmlElement | Y.XmlText | Y.XmlFragment>>, tr: Y.Transaction) => {
    // Only a change to a list of blocks (the page's, a column's) adds or removes a block.
    if (!events.some((e) => e.target === content || (e.target instanceof Y.XmlElement && LISTS.has(e.target.nodeName)))) return;
    const now = subPageRefs(content);
    // Remote updates and loading arrive through applyUpdate, which is not local.
    if (tr.local && canEdit()) reconcileSubPages(folder, known, now, by());
    known = now;
  };
  content.observeDeep(onChange);
  return () => content.unobserveDeep(onChange);
}

