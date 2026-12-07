import { Plugin, PluginKey } from "prosemirror-state";
import { Decoration, DecorationSet } from "prosemirror-view";
import { hiddenBlocks, ordinals } from "./structure";

export const decorationsKey = new PluginKey("zbe-decorations");

export interface PlaceholderMessages {
  /** Shown in the empty block holding the cursor. */
  empty: string;
  heading: (level: number) => string;
  list: string;
  quote: string;
}

/**
 * Derived view state that is not stored in the document:
 * - `data-ordinal` on numbered blocks,
 * - `zbe-hidden` on blocks inside a closed toggle,
 * - placeholder text on the empty block holding the cursor (and empty headings).
 */
const t0 = (node: { type: { name: string } }) => node.type.name;

export function decorationsPlugin(messages: PlaceholderMessages) {
  return new Plugin({
    key: decorationsKey,
    props: {
      decorations(state) {
        const decos: Decoration[] = [];
        const nums = ordinals(state.doc);
        const hidden = hiddenBlocks(state.doc);
        const { $from, empty } = state.selection;
        const cursorBlock = empty && $from.depth === 1 ? $from.index(0) : -1;

        state.doc.forEach((node, offset, index) => {
          const attrs: Record<string, string> = {};
          const ordinal = nums.get(index);
          if (ordinal !== undefined) attrs["data-ordinal"] = String(ordinal);
          if (hidden.has(index)) attrs.class = "zbe-hidden";
          let placeholder: string | undefined;
          if (node.isTextblock && node.content.size === 0 && t0(node) !== "code") {
            let text: string | undefined;
            const t = node.type.name;
            if (t === "heading") text = messages.heading(node.attrs.level as number);
            else if (index === cursorBlock) {
              text =
                t === "paragraph" ? messages.empty
                : t === "quote" ? messages.quote
                : messages.list;
            }
            if (text) {
              placeholder = text;
              attrs.class = `${attrs.class ?? ""} zbe-empty`.trim();
            }
          }
          if (Object.keys(attrs).length) {
            // The node view reads placeholder and ordinal from the spec and puts them on its own elements.
            decos.push(Decoration.node(offset, offset + node.nodeSize, attrs, { placeholder, ordinal }));
          }
        });
        return DecorationSet.create(state.doc, decos);
      },
    },
  });
}
