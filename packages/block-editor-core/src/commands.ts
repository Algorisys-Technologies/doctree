import type { Attrs, Node as PMNode, NodeType } from "prosemirror-model";
import { NodeSelection, TextSelection, type Command, type EditorState, type Transaction } from "prosemirror-state";
import { MAX_INDENT, schema } from "./schema";
import {
  blockIndexAt,
  blockListAt,
  blockListFrom,
  indentOf,
  inListBlock,
  maxIndentAt,
  posOfBlock,
  subtreeRange,
  type BlockList,
} from "./structure";

// Blocks live in lists: the document, or a column of a columns block. The
// commands below act on the list that holds the selection; the ones taking a
// block index also take the list (its start position, 0 for the document).

/** Document position before block `index` of `list`. */
export function blockPos(list: BlockList, index: number): number {
  return list.start + posOfBlock(list.node, index);
}

/** Index in `list` of the block holding document position `pos`. */
export function blockIndexIn(list: BlockList, pos: number): number {
  return blockIndexAt(list.node, pos - list.start);
}

/** The list holding the selection, and the indexes of the first and last selected blocks in it. */
function selectedBlocks(state: EditorState): { list: BlockList; a: number; b: number } {
  const { from, to } = state.selection;
  const list = blockListAt(state.doc.resolve(from));
  const end = list.start + list.node.content.size;
  // A selected block ends where the next one starts: count it, not the next.
  const last = state.selection instanceof NodeSelection ? to - 1 : to;
  const a = blockIndexIn(list, from);
  const b = last > end ? list.node.childCount - 1 : Math.max(a, blockIndexIn(list, last));
  return { list, a, b };
}

/** Blocks that hold other blocks or cells: turning them into another type would lose those. */
function holdsBlocks(node: PMNode): boolean {
  return node.type === schema.nodes.table || node.type === schema.nodes.columns;
}

/**
 * Turn the selected blocks into `type`, keeping id and indent.
 * Text is kept when going between text blocks; code keeps only plain text.
 */
export function setBlockType(type: NodeType, attrs: Attrs = {}): Command {
  return (state, dispatch) => {
    const { list, a, b } = selectedBlocks(state);
    const tr = state.tr;
    for (let i = a; i <= b; i++) {
      const now = blockListFrom(tr.doc, list.start);
      const pos = blockPos(now, i);
      const node = now.node.child(i);
      const merged = { ...attrs, id: node.attrs.id, indent: node.attrs.indent };
      if (holdsBlocks(node)) continue;
      if (node.isTextblock && type.isTextblock) {
        if (node.type === type && Object.entries(attrs).every(([k, v]) => node.attrs[k] === v)) continue;
        // clearIncompatible drops marks code blocks do not allow.
        tr.clearIncompatible(pos, type);
        tr.setNodeMarkup(pos, type, merged);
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
    const { list, b } = selectedBlocks(state);
    const [, end] = subtreeRange(list.node, b);
    const pos = blockPos(list, end);
    const node = type.create({ ...attrs, indent: indentOf(list.node.child(b)) });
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
 *
 * Columns do not go in columns: a columns block asked for in a column goes
 * after the columns block holding it.
 */
export function placeBlock(state: EditorState, node: PMNode): { tr: Transaction; pos: number } {
  const $from = state.doc.resolve(state.selection.from);
  let list = blockListAt($from);
  if (node.type === schema.nodes.columns && list.depth > 1) list = blockListFrom(state.doc, 0);
  const index = blockIndexIn(list, state.selection.from);
  const block = list.node.child(index);
  const placed = node.type.create({ ...node.attrs, indent: list.depth > 1 && node.type === schema.nodes.columns ? 0 : indentOf(block) }, node.content, node.marks);
  const tr = state.tr;
  if (block.isTextblock && block.type !== schema.nodes.code && block.content.size === 0) {
    const pos = blockPos(list, index);
    tr.replaceWith(pos, pos + block.nodeSize, placed);
    return { tr, pos };
  }
  const pos = blockPos(list, subtreeRange(list.node, index)[1]);
  tr.insert(pos, placed);
  return { tr, pos };
}

/** Put an empty block of `type` (an image, a file) where the selection is, selected. */
export function insertMediaBlock(type: NodeType): Command {
  return (state, dispatch) => {
    const { tr, pos } = placeBlock(state, type.create());
    dispatch?.(tr.setSelection(NodeSelection.create(tr.doc, pos)).scrollIntoView());
    return true;
  };
}

/**
 * Shift the selected blocks and their children by `delta` (+1 indent, -1 outdent).
 * Indenting is refused past one level deeper than the block before.
 */
export function shiftIndent(delta: 1 | -1): Command {
  return (state, dispatch) => {
    const { list, a, b: b0 } = selectedBlocks(state);
    const [, b] = subtreeRange(list.node, b0);
    const first = list.node.child(a);
    if (delta > 0 && indentOf(first) + 1 > Math.min(MAX_INDENT, maxIndentAt(list.node, a))) return false;
    if (delta < 0 && indentOf(first) === 0) return false;
    const tr = state.tr;
    for (let i = a; i < b; i++) {
      const node = list.node.child(i);
      const next = Math.max(0, Math.min(MAX_INDENT, indentOf(node) + delta));
      // Attribute changes keep positions, so `list` stays good for the whole loop.
      if (next !== indentOf(node)) tr.setNodeAttribute(blockPos(list, i), "indent", next);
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
  if (!empty || !inListBlock($from)) return false;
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
    const pos = $from.before();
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
  if (!empty || !inListBlock($from) || $from.parentOffset !== 0) return false;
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

/**
 * Move block `from` of the list starting at `fromList` (with its children) so
 * it sits before block `to` of the list starting at `toList` (by default the
 * same list). A columns block does not go into a column.
 */
export function moveBlock(from: number, to: number, fromList = 0, toList = fromList): Command {
  return (state, dispatch) => {
    const src = blockListFrom(state.doc, fromList);
    const dst = blockListFrom(state.doc, toList);
    const same = src.start === dst.start;
    const [a, b] = subtreeRange(src.node, from);
    if (same && to >= a && to <= b) return false; // into itself
    const start = blockPos(src, a);
    const end = blockPos(src, b);
    if (dst.start > start && dst.start < end) return false; // into a column of a block that moves
    if (dst.depth > 1) for (let i = a; i < b; i++) if (src.node.child(i).type === schema.nodes.columns) return false;
    const slice = state.doc.slice(start, end);
    const target = blockPos(dst, to);
    const tr = state.tr;
    // A column may not be left empty.
    if (src.depth > 1 && a === 0 && b === src.node.childCount) tr.replaceWith(start, end, schema.nodes.paragraph!.create());
    else tr.delete(start, end);
    const at = tr.mapping.map(target, same && to > a ? -1 : 1);
    const dstStart = tr.mapping.map(dst.start, -1);
    tr.insert(at, slice.content);
    // Fit the moved subtree to its new spot: it takes the indent of the block it
    // lands before (so it never adopts that block as a child), or of the block
    // above when it lands last, and never more than one level below the block above.
    const list = blockListFrom(tr.doc, dstStart);
    const newIndex = blockIndexIn(list, at + 1);
    const count = b - a;
    const next = newIndex + count < list.node.childCount ? list.node.child(newIndex + count) : null;
    const prev = newIndex > 0 ? list.node.child(newIndex - 1) : null;
    const wanted = next ? indentOf(next) : prev ? indentOf(prev) : 0;
    const fitted = Math.min(wanted, maxIndentAt(list.node, newIndex));
    const shift = fitted - indentOf(list.node.child(newIndex));
    if (shift !== 0) {
      for (let i = newIndex; i < newIndex + count; i++) {
        const n = list.node.child(i);
        tr.setNodeAttribute(blockPos(list, i), "indent", Math.max(0, Math.min(MAX_INDENT, indentOf(n) + shift)));
      }
    }
    dispatch?.(tr.scrollIntoView());
    return true;
  };
}

/** Delete block `index` of the list starting at `listStart`, and its children. */
export function deleteBlock(index: number, listStart = 0): Command {
  return (state, dispatch) => {
    const list = blockListFrom(state.doc, listStart);
    const [a, b] = subtreeRange(list.node, index);
    const from = blockPos(list, a);
    const to = blockPos(list, b);
    // Lists are never left empty: an empty paragraph stays.
    const tr = a === 0 && b === list.node.childCount ? state.tr.replaceWith(from, to, schema.nodes.paragraph!.create()) : state.tr.delete(from, to);
    const now = blockListFrom(tr.doc, listStart);
    const at = Math.min(blockPos(now, Math.min(a, now.node.childCount - 1)) + 1, tr.doc.content.size);
    tr.setSelection(TextSelection.near(tr.doc.resolve(at)));
    dispatch?.(tr.scrollIntoView());
    return true;
  };
}

/** Copy block `index` of the list starting at `listStart` (with its children) right after itself. The copies get fresh ids. */
export function duplicateBlock(index: number, listStart = 0): Command {
  return (state, dispatch) => {
    const list = blockListFrom(state.doc, listStart);
    const [a, b] = subtreeRange(list.node, index);
    const copies: PMNode[] = [];
    for (let i = a; i < b; i++) copies.push(withoutIds(list.node.child(i)));
    dispatch?.(state.tr.insert(blockPos(list, b), copies).scrollIntoView());
    return true;
  };
}

/** A copy of a block with no ids, in it or in the blocks it holds, so fresh ones get assigned. */
function withoutIds(node: PMNode): PMNode {
  if (node.isTextblock || node.isLeaf) return "id" in node.attrs ? node.type.create({ ...node.attrs, id: null }, node.content, node.marks) : node;
  const kids: PMNode[] = [];
  node.forEach((c) => kids.push(withoutIds(c)));
  const attrs = "id" in node.attrs ? { ...node.attrs, id: null } : node.attrs;
  return node.type.create(attrs, kids, node.marks);
}

/** Put the cursor at the end of block `index` of the list starting at `listStart` (or select it, if it has no text). */
export function selectBlock(index: number, listStart = 0): Command {
  return (state, dispatch) => {
    const list = blockListFrom(state.doc, listStart);
    const pos = blockPos(list, index);
    const node = list.node.child(index);
    const sel = node.isTextblock
      ? TextSelection.create(state.doc, pos + 1 + node.content.size)
      : NodeSelection.create(state.doc, pos);
    dispatch?.(state.tr.setSelection(sel));
    return true;
  };
}
