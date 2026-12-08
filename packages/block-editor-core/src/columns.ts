import type { Attrs, Node as PMNode } from "prosemirror-model";
import { TextSelection, type Command, type EditorState } from "prosemirror-state";
import { placeBlock } from "./commands";
import { MAX_INDENT, schema } from "./schema";
import { indentOf } from "./structure";

/**
 * Columns: a columns block holds two to four columns side by side, each a
 * list of blocks like the page. The editor commands work inside a column as
 * on the page (see commands.ts); a column goes when its last, empty block is
 * deleted with Backspace, and the columns block goes when one column is left.
 */

export const MIN_COLUMNS = 2;
export const MAX_COLUMNS = 4;

/** A columns block of `count` columns, each holding an empty paragraph, or the blocks given for it. */
export function createColumns(count: number, attrs: Attrs = {}, content: PMNode[][] = []): PMNode {
  const n = schema.nodes;
  const cols = Math.max(MIN_COLUMNS, Math.min(MAX_COLUMNS, count));
  return n.columns!.create(
    attrs,
    Array.from({ length: cols }, (_, i) => n.column!.create(null, content[i]?.length ? content[i] : [n.paragraph!.create()])),
  );
}

/**
 * Insert `count` columns where the selection is, with the cursor in the first.
 * A paragraph follows them when they would end the page, so there is a place
 * to type below.
 */
export function insertColumns(count: number): Command {
  return (state, dispatch) => {
    const { tr, pos } = placeBlock(state, createColumns(count));
    const end = pos + tr.doc.nodeAt(pos)!.nodeSize;
    if (end === tr.doc.content.size) tr.insert(end, schema.nodes.paragraph!.create());
    // Into the columns block, the first column, its paragraph.
    dispatch?.(tr.setSelection(TextSelection.create(tr.doc, pos + 3)).scrollIntoView());
    return true;
  };
}

/** The column whose blocks start at `listStart`, and the columns block around it. */
function columnAt(doc: PMNode, listStart: number) {
  if (listStart <= 0 || listStart > doc.content.size) return null;
  const $p = doc.resolve(listStart);
  const d = $p.depth;
  if (d < 2 || $p.node(d).type !== schema.nodes.column) return null;
  return { columns: $p.node(d - 1), columnsPos: $p.before(d - 1), index: $p.index(d - 1), from: $p.before(d), to: $p.after(d) };
}

/** Start of the list of the column holding the selection, or -1. */
function cursorColumn(state: EditorState): number {
  const { $from } = state.selection;
  for (let d = $from.depth; d > 0; d--) if ($from.node(d).type === schema.nodes.column) return $from.start(d);
  return -1;
}

/** Add an empty column after the column whose blocks start at `listStart` (up to four). */
export function insertColumnAt(listStart: number): Command {
  return (state, dispatch) => {
    const at = columnAt(state.doc, listStart);
    if (!at || at.columns.childCount >= MAX_COLUMNS) return false;
    const tr = state.tr.insert(at.to, schema.nodes.column!.create(null, schema.nodes.paragraph!.create()));
    dispatch?.(tr.setSelection(TextSelection.create(tr.doc, at.to + 2)).scrollIntoView());
    return true;
  };
}

/** Add an empty column after the one holding the cursor. */
export const insertColumn: Command = (state, dispatch) => insertColumnAt(cursorColumn(state))(state, dispatch);

/**
 * Remove the column whose blocks start at `listStart`, with its blocks. With
 * two columns, the columns block goes and the other column's blocks take its
 * place.
 */
export function removeColumnAt(listStart: number): Command {
  return (state, dispatch) => {
    const at = columnAt(state.doc, listStart);
    if (!at) return false;
    const { columns, columnsPos, index } = at;
    const tr = state.tr;
    if (columns.childCount > 2) {
      tr.delete(at.from, at.to);
      // The cursor goes to the end of the column before, or the start of the one after.
      const near = index > 0 ? at.from - 1 : at.from + 1;
      tr.setSelection(TextSelection.near(tr.doc.resolve(near), index > 0 ? -1 : 1));
    } else {
      const other = columns.child(index === 0 ? 1 : 0);
      const shift = indentOf(columns);
      const kept: PMNode[] = [];
      other.forEach((b) => kept.push(b.type.create({ ...b.attrs, indent: Math.min(MAX_INDENT, indentOf(b) + shift) }, b.content, b.marks)));
      tr.replaceWith(columnsPos, columnsPos + columns.nodeSize, kept);
      const size = kept.reduce((n, b) => n + b.nodeSize, 0);
      const near = index === 0 ? columnsPos + 1 : columnsPos + size - 1;
      tr.setSelection(TextSelection.near(tr.doc.resolve(Math.min(near, tr.doc.content.size)), index === 0 ? 1 : -1));
    }
    dispatch?.(tr.scrollIntoView());
    return true;
  };
}

/** Delete the whole columns block around the column whose blocks start at `listStart`. */
export function deleteColumnsAt(listStart: number): Command {
  return (state, dispatch) => {
    const at = columnAt(state.doc, listStart);
    if (!at) return false;
    const end = at.columnsPos + at.columns.nodeSize;
    const tr = state.tr;
    // The page is never left empty.
    if (at.columnsPos === 0 && end === state.doc.content.size) tr.replaceWith(0, end, schema.nodes.paragraph!.create());
    else tr.delete(at.columnsPos, end);
    tr.setSelection(TextSelection.near(tr.doc.resolve(Math.min(at.columnsPos, tr.doc.content.size))));
    dispatch?.(tr.scrollIntoView());
    return true;
  };
}

/** Backspace in the only block of a column, when it is an empty paragraph: remove the column. */
export const backspaceColumn: Command = (state, dispatch) => {
  const { $from, empty } = state.selection;
  if (!empty || $from.parentOffset !== 0 || $from.depth < 3) return false;
  const block = $from.parent;
  const column = $from.node(-1);
  if (column.type !== schema.nodes.column || column.childCount !== 1) return false;
  if (block.type !== schema.nodes.paragraph || block.content.size > 0 || indentOf(block) > 0) return false;
  return removeColumnAt($from.start(-1))(state, dispatch);
};
