import type { Attrs, Node as PMNode, NodeType } from "prosemirror-model";
import { NodeSelection, TextSelection, type Command, type EditorState, type Transaction } from "prosemirror-state";
import { MAX_INDENT, schema } from "./schema";
import { blockIndexAt, indentOf, maxIndentAt, posOfBlock, subtreeRange } from "./structure";

/** Block indexes covered by the selection. */
function selectedBlocks(state: EditorState): [number, number] {
  const { from, to } = state.selection;
  return [blockIndexAt(state.doc, from), blockIndexAt(state.doc, to)];
}

/**
 * Turn the selected blocks into `type`, keeping id and indent.
 * Text is kept when going between text blocks; code keeps only plain text.
 */
export function setBlockType(type: NodeType, attrs: Attrs = {}): Command {
  return (state, dispatch) => {
    const [a, b] = selectedBlocks(state);
    const tr = state.tr;
    for (let i = a; i <= b; i++) {
      const pos = posOfBlock(tr.doc, i);
      const node = tr.doc.child(i);
      const merged = { ...attrs, id: node.attrs.id, indent: node.attrs.indent };
      // A table holds rows of cells: turning it into another block would lose them.
      if (node.type === schema.nodes.table) continue;
      if (node.isTextblock && type.isTextblock) {
        if (node.type === type && Object.entries(attrs).every(([k, v]) => node.attrs[k] === v)) continue;
        // clearIncompatible drops marks code blocks do not allow.
        tr.clearIncompatible(pos, type);
        tr.setNodeMarkup(pos, type, merged);
      } else if (type.isTextblock) {
        tr.replaceWith(pos, pos + node.nodeSize, type.create(merged));
      } else {
        tr.replaceWith(pos, pos + node.nodeSize, type.create(merged));
      }
    }
    if (!tr.docChanged) return false;
    dispatch?.(tr.scrollIntoView());
    return true;
  };
}

/** Insert a new block after the block holding the selection and put the cursor in it. */
export function insertBlockAfter(type: NodeType, attrs: Attrs = {}): Command {
  return (state, dispatch) => {
    const [, b] = selectedBlocks(state);
    const [, end] = subtreeRange(state.doc, b);
    const pos = posOfBlock(state.doc, end);
    const node = type.create({ ...attrs, indent: indentOf(state.doc.child(b)) });
    const tr = state.tr.insert(pos, node);
    if (type.isTextblock) tr.setSelection(TextSelection.create(tr.doc, pos + 1));
    else tr.setSelection(NodeSelection.create(tr.doc, pos));
    dispatch?.(tr.scrollIntoView());
    return true;
  };
}

/**
 * Put `node` (a whole block) where the selection is: in place of the block
 * holding it when that is an empty text block (the line "/" was typed on),
 * otherwise after it and its children. Returns the transaction and the new
 * block's position. The node's indent is set to the block's.
 */
export function placeBlock(state: EditorState, node: PMNode): { tr: Transaction; pos: number } {
  const index = blockIndexAt(state.doc, state.selection.from);
  const block = state.doc.child(index);
  const placed = node.type.create({ ...node.attrs, indent: indentOf(block) }, node.content, node.marks);
  const tr = state.tr;
  if (block.isTextblock && block.type !== schema.nodes.code && block.content.size === 0) {
    const pos = posOfBlock(state.doc, index);
    tr.replaceWith(pos, pos + block.nodeSize, placed);
    return { tr, pos };
  }
  const pos = posOfBlock(state.doc, subtreeRange(state.doc, index)[1]);
  tr.insert(pos, placed);
  return { tr, pos };
}

/**
 * Shift the selected blocks and their children by `delta` (+1 indent, -1 outdent).
 * Indenting is refused past one level deeper than the block before.
 */
export function shiftIndent(delta: 1 | -1): Command {
  return (state, dispatch) => {
    const [a, b0] = selectedBlocks(state);
    const [, b] = subtreeRange(state.doc, b0);
    const first = state.doc.child(a);
    if (delta > 0 && indentOf(first) + 1 > Math.min(MAX_INDENT, maxIndentAt(state.doc, a))) return false;
    if (delta < 0 && indentOf(first) === 0) return false;
    const tr = state.tr;
    for (let i = a; i < b; i++) {
      const node = tr.doc.child(i);
      const next = Math.max(0, Math.min(MAX_INDENT, indentOf(node) + delta));
      if (next !== indentOf(node)) tr.setNodeAttribute(posOfBlock(tr.doc, i), "indent", next);
    }
    if (!tr.docChanged) return false;
    dispatch?.(tr);
    return true;
  };
}

/** Block types that continue on Enter; the rest give way to a paragraph. */
const CONTINUES = new Set(["bullet", "numbered", "todo", "toggle"]);

/**
 * Enter in a text block:
 * - an empty list / todo / toggle / heading / quote / callout becomes a paragraph;
 * - an empty indented paragraph outdents;
 * - otherwise split, the new block continuing lists (todo unchecked) or as a paragraph.
 */
export const enterBlock: Command = (state, dispatch) => {
  const { $from, empty } = state.selection;
  if (!empty || $from.depth !== 1) return false;
  const block = $from.parent;
  if (!block.isTextblock || block.type === schema.nodes.code) return false;

  if (block.content.size === 0) {
    if (block.type !== schema.nodes.paragraph) {
      return setBlockType(schema.nodes.paragraph!)(state, dispatch);
    }
    if (indentOf(block) > 0) return shiftIndent(-1)(state, dispatch);
  }

  const atStart = $from.parentOffset === 0 && block.content.size > 0;
  const nextType = CONTINUES.has(block.type.name) ? block.type : schema.nodes.paragraph!;
  const nextAttrs: Record<string, unknown> = { indent: block.attrs.indent, id: null };
  if (block.type === schema.nodes.toggle) nextAttrs.open = true;

  if (atStart) {
    // Enter at the start of a block pushes it down and leaves an empty one above.
    const pos = $from.before(1);
    const tr = state.tr.insert(pos, block.type === schema.nodes.heading ? schema.nodes.paragraph!.create(nextAttrs) : nextType.create(nextAttrs));
    // The new empty block takes 2 positions, so the cursor stays in the pushed-down block.
    tr.setSelection(TextSelection.create(tr.doc, $from.pos + 2));
    dispatch?.(tr.scrollIntoView());
    return true;
  }

  const tr = state.tr;
  tr.split($from.pos, 1, [{ type: nextType, attrs: nextAttrs }]);
  dispatch?.(tr.scrollIntoView());
  return true;
};

/**
 * Backspace at the start of a block:
 * - a non-paragraph block becomes a paragraph;
 * - an indented paragraph outdents;
 * otherwise falls through to ProseMirror's join.
 */
export const backspaceBlock: Command = (state, dispatch) => {
  const { $from, empty } = state.selection;
  if (!empty || $from.depth !== 1 || $from.parentOffset !== 0) return false;
  const block = $from.parent;
  if (block.type !== schema.nodes.paragraph) {
    return setBlockType(schema.nodes.paragraph!)(state, dispatch);
  }
  if (indentOf(block) > 0) return shiftIndent(-1)(state, dispatch);
  return false;
};

/** In a code block, Enter inserts a newline; Mod-Enter leaves the block. */
export const codeNewline: Command = (state, dispatch) => {
  const { $from } = state.selection;
  if ($from.parent.type !== schema.nodes.code) return false;
  dispatch?.(state.tr.insertText("\n").scrollIntoView());
  return true;
};

export const exitCode: Command = (state, dispatch) => {
  const { $from } = state.selection;
  if ($from.parent.type !== schema.nodes.code) return false;
  return insertBlockAfter(schema.nodes.paragraph!)(state, dispatch);
};

/** Flip a block attribute (todo `checked`, toggle `open`) at a block position. */
export function toggleBlockAttr(pos: number, attr: "checked" | "open"): Command {
  return (state, dispatch) => {
    const node = state.doc.nodeAt(pos);
    if (!node || !(attr in node.attrs)) return false;
    dispatch?.(state.tr.setNodeAttribute(pos, attr, !node.attrs[attr]).setMeta("addToHistory", attr === "checked"));
    return true;
  };
}

/** Move the block at `from` (with its children) so it sits before block index `to`. */
export function moveBlock(from: number, to: number): Command {
  return (state, dispatch) => {
    const [a, b] = subtreeRange(state.doc, from);
    if (to >= a && to <= b) return false; // into itself
    const start = posOfBlock(state.doc, a);
    const end = posOfBlock(state.doc, b);
    const slice = state.doc.slice(start, end);
    const target = posOfBlock(state.doc, to);
    const tr = state.tr;
    tr.delete(start, end);
    const at = tr.mapping.map(target, to > a ? -1 : 1);
    tr.insert(at, slice.content);
    // Fit the moved subtree to its new spot: it takes the indent of the block it
    // lands before (so it never adopts that block as a child), or of the block
    // above when it lands last, and never more than one level below the block above.
    const newIndex = blockIndexAt(tr.doc, at + 1);
    const count = b - a;
    const next = newIndex + count < tr.doc.childCount ? tr.doc.child(newIndex + count) : null;
    const prev = newIndex > 0 ? tr.doc.child(newIndex - 1) : null;
    const wanted = next ? indentOf(next) : prev ? indentOf(prev) : 0;
    const fitted = Math.min(wanted, maxIndentAt(tr.doc, newIndex));
    const shift = fitted - indentOf(tr.doc.child(newIndex));
    if (shift !== 0) {
      for (let i = newIndex; i < newIndex + count; i++) {
        const n = tr.doc.child(i);
        tr.setNodeAttribute(posOfBlock(tr.doc, i), "indent", Math.max(0, Math.min(MAX_INDENT, indentOf(n) + shift)));
      }
    }
    dispatch?.(tr.scrollIntoView());
    return true;
  };
}

/** Delete block `index` and its children. */
export function deleteBlock(index: number): Command {
  return (state, dispatch) => {
    const [a, b] = subtreeRange(state.doc, index);
    const tr = state.tr.delete(posOfBlock(state.doc, a), posOfBlock(state.doc, b));
    if (tr.doc.childCount === 0) tr.insert(0, schema.nodes.paragraph!.create());
    const at = Math.min(posOfBlock(tr.doc, Math.min(a, tr.doc.childCount - 1)) + 1, tr.doc.content.size);
    tr.setSelection(TextSelection.near(tr.doc.resolve(at)));
    dispatch?.(tr.scrollIntoView());
    return true;
  };
}

/** Copy block `index` (with its children) right after itself. The copies get fresh ids. */
export function duplicateBlock(index: number): Command {
  return (state, dispatch) => {
    const [a, b] = subtreeRange(state.doc, index);
    const copies: PMNode[] = [];
    for (let i = a; i < b; i++) {
      const node = state.doc.child(i);
      copies.push(node.type.create({ ...node.attrs, id: null }, node.content, node.marks));
    }
    dispatch?.(state.tr.insert(posOfBlock(state.doc, b), copies).scrollIntoView());
    return true;
  };
}

/** Put the cursor at the end of block `index` (or select it, if it has no text). */
export function selectBlock(index: number): Command {
  return (state, dispatch) => {
    const pos = posOfBlock(state.doc, index);
    const node = state.doc.child(index);
    const sel = node.isTextblock
      ? TextSelection.create(state.doc, pos + 1 + node.content.size)
      : NodeSelection.create(state.doc, pos);
    dispatch?.(state.tr.setSelection(sel));
    return true;
  };
}
