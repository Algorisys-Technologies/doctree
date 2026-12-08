import { Plugin, PluginKey } from "prosemirror-state";
import { Decoration, DecorationSet } from "prosemirror-view";
import { blockListAt, blockLists, hiddenBlocks, inListBlock, ordinals } from "./structure";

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
        const { $from, empty } = state.selection;
        const here = empty && inListBlock($from) ? blockListAt($from) : null;
        // Each list of blocks (the page, each column) numbers and folds on its own.
        for (const list of blockLists(state.doc)) {
          const nums = ordinals(list.node);
          const hidden = hiddenBlocks(list.node);
          const cursorBlock = here && here.start === list.start ? $from.index(here.depth - 1) : -1;

          list.node.forEach((node, rel, index) => {
            const offset = list.start + rel;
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
                text = t === "paragraph" ? messages.empty : t === "quote" ? messages.quote : messages.list;
              }
              if (text) {
                placeholder = text;
                attrs.class = `${attrs.class ?? ""} zbe-empty`.trim();
              }
            }
            if (Object.keys(attrs).length) {
              // The node view reads placeholder and ordinal from the spec and puts them on its own elements.
              decos.push(
                Decoration.node(offset, offset + node.nodeSize, attrs, {
                  placeholder,
                  ordinal,
                }),
              );
            }
          });
        }
        return DecorationSet.create(state.doc, decos);
      },
    },
  });
}
