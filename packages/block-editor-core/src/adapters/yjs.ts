import type { Schema } from "prosemirror-model";
import type { Transaction } from "prosemirror-state";
import { initProseMirrorDoc, redo, undo, yCursorPlugin, ySyncPlugin, ySyncPluginKey, yUndoPlugin } from "y-prosemirror";
import type { Awareness } from "y-protocols/awareness";
import type * as Y from "yjs";
import type { StorageAdapter } from "./types";

/**
 * A collaborative document stored in a Y.XmlFragment. Edits from other
 * clients arrive through the fragment; pass an Awareness to show their cursors.
 */
export function yjsAdapter(opts: { fragment: Y.XmlFragment; awareness?: Awareness }): StorageAdapter {
  let mapping: ReturnType<typeof initProseMirrorDoc>["mapping"] | undefined;
  return {
    kind: "yjs",
    initialDoc(schema: Schema) {
      const init = initProseMirrorDoc(opts.fragment, schema);
      mapping = init.mapping;
      return init.doc.childCount > 0 ? init.doc : undefined;
    },
    plugins() {
      const plugins = [ySyncPlugin(opts.fragment, mapping ? { mapping } : {}), yUndoPlugin()];
      if (opts.awareness) plugins.push(yCursorPlugin(opts.awareness));
      return plugins;
    },
    undo: (state) => undo(state),
    redo: (state) => redo(state),
    isRemote(tr: Transaction) {
      const meta = tr.getMeta(ySyncPluginKey) as { isChangeOrigin?: boolean } | undefined;
      return Boolean(meta?.isChangeOrigin);
    },
  };
}
