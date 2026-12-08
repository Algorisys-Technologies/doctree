import { Plugin, PluginKey, type EditorState, type Transaction } from "prosemirror-state";
import { blockLists } from "./structure";

export const idsKey = new PluginKey("zbe-ids");

export type IdGenerator = () => string;

const defaultId: IdGenerator = () =>
  globalThis.crypto?.randomUUID?.() ?? Math.random().toString(36).slice(2) + Date.now().toString(36);

/**
 * A transaction that gives every block a unique id and keeps the document
 * non-empty, or null when nothing needs fixing. The first block keeps an id;
 * later duplicates (from a split or a paste) get fresh ones.
 */
export function assignIds(state: EditorState, generate: IdGenerator = defaultId): Transaction | null {
  const tr = state.tr;
  if (state.doc.childCount === 0) {
    tr.insert(0, state.schema.nodes.paragraph!.create({ id: generate() }));
    return tr.setMeta("addToHistory", false);
  }
  const seen = new Set<string>();
  // Blocks in columns have ids too.
  for (const list of blockLists(state.doc))
    list.node.forEach((node, rel) => {
      const offset = list.start + rel;
      const id = node.attrs.id as string | null;
      if (!id || seen.has(id)) {
        const fresh = generate();
        seen.add(fresh);
        tr.setNodeAttribute(offset, "id", fresh);
      } else {
        seen.add(id);
      }
    });
  return tr.steps.length ? tr.setMeta("addToHistory", false) : null;
}

/** Keeps block ids unique after every local change, and fixes a freshly loaded document. */
export function idsPlugin(opts: { generate?: IdGenerator; skip?: (tr: Transaction) => boolean } = {}) {
  const generate = opts.generate ?? defaultId;
  return new Plugin({
    key: idsKey,
    appendTransaction(trs, _old, state) {
      if (!trs.some((t) => t.docChanged)) return null;
      if (opts.skip && trs.every((t) => opts.skip!(t))) return null;
      const tr = assignIds(state, generate);
      // New ids belong to the change that made the blocks: undo takes both back.
      // (The Yjs binding records or skips a whole change by its last
      // transaction, so a follow-up kept out of history would keep the new
      // blocks of a split or a paste out of it too.)
      if (tr && trs.some((t) => t.docChanged && t.getMeta("addToHistory") !== false)) tr.setMeta("addToHistory", true);
      return tr;
    },
    view(view) {
      // Defer: a collaborative binding may still be filling the document.
      queueMicrotask(() => {
        if (view.isDestroyed) return;
        const tr = assignIds(view.state, generate);
        if (tr) view.dispatch(tr);
      });
      return {};
    },
  });
}
