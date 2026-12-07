import type { Node as PMNode, Schema } from "prosemirror-model";
import { history, redo, undo } from "prosemirror-history";
import { Plugin } from "prosemirror-state";
import type { StorageAdapter } from "./types";

export type JSONDoc = ReturnType<PMNode["toJSON"]>;

/** A plain, single-user document: JSON in, JSON out through `onChange`. */
export function jsonAdapter(opts: { content?: JSONDoc; onChange?: (doc: JSONDoc) => void } = {}): StorageAdapter {
  return {
    kind: "json",
    initialDoc(schema: Schema) {
      return opts.content ? schema.nodeFromJSON(opts.content) : undefined;
    },
    plugins() {
      const plugins = [history()];
      if (opts.onChange) {
        const onChange = opts.onChange;
        plugins.push(
          new Plugin({
            view: () => ({
              update(view, prev) {
                if (!view.state.doc.eq(prev.doc)) onChange(view.state.doc.toJSON());
              },
            }),
          }),
        );
      }
      return plugins;
    },
    undo,
    redo,
  };
}
