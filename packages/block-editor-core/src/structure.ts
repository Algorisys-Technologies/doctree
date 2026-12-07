import type { Node as PMNode } from "prosemirror-model";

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
