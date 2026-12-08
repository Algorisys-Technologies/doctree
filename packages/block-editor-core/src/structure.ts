import type { Node as PMNode, ResolvedPos } from "prosemirror-model";

/**
 * A list of blocks: the document itself, or one column of a columns block.
 * Blocks in a list are flat (nesting is `indent`), and every helper below
 * that takes a `doc` works on any list: pass the list's node, and add its
 * `start` to the positions it returns.
 */
export interface BlockList {
  node: PMNode;
  /** Document position where the list's content starts. */
  start: number;
  /** Depth of the list's blocks in a resolved position. */
  depth: number;
}

/** Nodes whose content is a list of blocks. */
export function isBlockList(node: PMNode): boolean {
  return node.type.name === "doc" || node.type.name === "column";
}

/** The innermost list of blocks around `$pos`. */
export function blockListAt($pos: ResolvedPos): BlockList {
  for (let d = $pos.depth; d > 0; d--) {
    if (isBlockList($pos.node(d))) return { node: $pos.node(d), start: $pos.start(d), depth: d + 1 };
  }
  return { node: $pos.doc, start: 0, depth: 1 };
}

/** The list whose content starts at `start`, in `doc` (after a change, say). */
export function blockListFrom(doc: PMNode, start: number): BlockList {
  return start === 0 ? { node: doc, start: 0, depth: 1 } : blockListAt(doc.resolve(start));
}

/** Whether `$pos` is in the text of a block that sits in a list of blocks (not in a table cell, say). */
export function inListBlock($pos: ResolvedPos): boolean {
  return $pos.depth >= 1 && isBlockList($pos.node($pos.depth - 1));
}

/** Index, in its list, of the block holding `$pos`. */
export function indexInList($pos: ResolvedPos, list: BlockList): number {
  return Math.min($pos.index(list.depth - 1), list.node.childCount - 1);
}

/** Every list of blocks in the document, the document first, with where each starts. */
export function blockLists(doc: PMNode): BlockList[] {
  const out: BlockList[] = [{ node: doc, start: 0, depth: 1 }];
  doc.descendants((node, pos) => {
    if (node.type.name === "column") out.push({ node, start: pos + 1, depth: doc.resolve(pos + 1).depth + 1 });
    // Only columns blocks hold lists: no need to look inside anything else.
    return node.type.name === "columns" || node.type.name === "column";
  });
  return out;
}

/** One top-level block with its position. */
export interface BlockRef {
  node: PMNode;
  index: number;
  /** Position before the block. */
  pos: number;
}

export function blocks(doc: PMNode): BlockRef[] {
  const out: BlockRef[] = [];
  doc.forEach((node, offset, index) => out.push({ node, index, pos: offset }));
  return out;
}

export function indentOf(node: PMNode): number {
  return (node.attrs.indent as number | undefined) ?? 0;
}

/**
 * The block at `index` and its descendants: the blocks right after it with a
 * deeper indent. Returns [from, to) as block indexes.
 */
export function subtreeRange(doc: PMNode, index: number): [number, number] {
  const head = doc.child(index);
  const d = indentOf(head);
  let end = index + 1;
  while (end < doc.childCount && indentOf(doc.child(end)) > d) end++;
  return [index, end];
}

/** Index of the top-level block that contains document position `pos`. */
export function blockIndexAt(doc: PMNode, pos: number): number {
  const clamped = Math.max(0, Math.min(pos, doc.content.size));
  return Math.min(doc.resolve(clamped).index(0), doc.childCount - 1);
}

/** Document position before block `index`. */
export function posOfBlock(doc: PMNode, index: number): number {
  let pos = 0;
  for (let i = 0; i < index; i++) pos += doc.child(i).nodeSize;
  return pos;
}

/**
 * The number each numbered block shows. A numbered block continues the count of
 * the nearest earlier block at the same indent, if that one is also numbered and
 * nothing shallower sits between them.
 */
export function ordinals(doc: PMNode): Map<number, number> {
  const out = new Map<number, number>();
  // last[d] = ordinal of the most recent block at indent d, or 0 if it was not numbered.
  const last: number[] = [];
  doc.forEach((node, _offset, index) => {
    const d = indentOf(node);
    last.length = d + 1; // anything deeper is a different run
    if (node.type.name === "numbered") {
      const n = (last[d] ?? 0) + 1;
      last[d] = n;
      out.set(index, n);
    } else {
      last[d] = 0;
    }
  });
  return out;
}

/** Indexes of blocks hidden inside closed toggles. */
export function hiddenBlocks(doc: PMNode): Set<number> {
  const hidden = new Set<number>();
  let closedAt = -1; // indent of the innermost closed toggle we are inside, or -1
  doc.forEach((node, _offset, index) => {
    const d = indentOf(node);
    if (closedAt >= 0 && d > closedAt) {
      hidden.add(index);
      return;
    }
    closedAt = -1;
    if (node.type.name === "toggle" && node.attrs.open === false) closedAt = d;
  });
  return hidden;
}

/** The deepest indent block `index` may take: one more than the block before it. */
export function maxIndentAt(doc: PMNode, index: number): number {
  return index === 0 ? 0 : indentOf(doc.child(index - 1)) + 1;
}
