import { schema } from "@doctree/block-editor-core";
import type { Node as PMNode } from "prosemirror-model";
import { prosemirrorToYXmlFragment } from "y-prosemirror";
import type * as Y from "yjs";

type B = [type: string, text: string, attrs?: Record<string, unknown>];

function build(blocks: B[]): PMNode {
  return schema.node(
    "doc",
    null,
    blocks.map(([type, text, attrs]) =>
      schema.nodes[type]!.create({ id: crypto.randomUUID(), ...attrs }, text ? schema.text(text) : null),
    ),
  );
}

/** The welcome page every new local workspace starts with. */
export function fillWelcome(fragment: Y.XmlFragment) {
  prosemirrorToYXmlFragment(
    build([
      ["paragraph", "Doctree keeps your pages, notes and plans in one place. Everything is saved as you type, and keeps working offline."],
      ["heading", "Try the editor", { level: 2 }],
      ["todo", "Type / to open the block menu", { checked: false }],
      ["todo", "Start a line with # , - , 1. or [] for headings, lists and to-dos", { checked: false }],
      ["todo", "Select text to make it bold, italic or a link", { checked: false }],
      ["todo", "Hover a block and drag ⋮⋮ to move it, or click it for more", { checked: false }],
      ["toggle", "Tab and Shift+Tab nest blocks: open me", { open: false }],
      ["paragraph", "Nested blocks move with their parent and hide inside closed toggles.", { indent: 1 }],
      ["callout", "Signed in, your pages sync to all your devices. Use Share in the sidebar to edit together in real time."],
    ]),
    fragment,
  );
}
