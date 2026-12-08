import { keymap } from "prosemirror-keymap";
import type { Node as PMNode } from "prosemirror-model";
import { Plugin, PluginKey, TextSelection, type Command, type EditorState, type Transaction } from "prosemirror-state";
import { Decoration, DecorationSet, type EditorView, type NodeView } from "prosemirror-view";
import { schema } from "./schema";
import { blockIndexAt, indentOf, posOfBlock, subtreeRange } from "./structure";

/**
 * Simple tables: a `table` block of `table_row`s of `table_cell`s, each cell
 * holding inline text. Tab and Shift+Tab move between cells, Enter goes down a
 * row, and the arrows leave the table at its edges. Rows and columns are added
 * and removed with the commands here; `TableView` draws buttons for them.
 */

export interface TableMessages {
  tableMenu: string;
  tableAddRow: string;
  tableAddColumn: string;
  tableRowAbove: string;
  tableRowBelow: string;
  tableColumnLeft: string;
  tableColumnRight: string;
  tableDeleteRow: string;
  tableDeleteColumn: string;
  tableDeleteTable: string;
  tableHeaderRow: string;
}

/** Where the cursor is in a table. */
export interface CellRef {
  table: PMNode;
  /** Position before the table. */
  tablePos: number;
  row: number;
  col: number;
}

const n = schema.nodes;

/** The table cell holding the selection's start, if any. */
export function cellAt(state: EditorState): CellRef | null {
  const $from = state.selection.$from;
  for (let d = $from.depth; d > 0; d--) {
    if ($from.node(d).type === n.table_cell) {
      return { table: $from.node(d - 2), tablePos: $from.before(d - 2), row: $from.index(d - 2), col: $from.index(d - 1) };
    }
  }
  return null;
}

/** Position before cell (row, col) of the table at `tablePos`. */
export function cellPos(table: PMNode, tablePos: number, row: number, col: number): number {
  let pos = tablePos + 1;
  for (let r = 0; r < row; r++) pos += table.child(r).nodeSize;
  pos += 1;
  const cells = table.child(row);
  for (let c = 0; c < col; c++) pos += cells.child(c).nodeSize;
  return pos;
}

function emptyRow(cols: number): PMNode {
  return n.table_row!.create(null, Array.from({ length: cols }, () => n.table_cell!.create()));
}

/** A new table, `rows` × `cols`, empty. */
export function createTable(rows = 3, cols = 3, attrs: Record<string, unknown> = {}): PMNode {
  return n.table!.create(attrs, Array.from({ length: rows }, () => emptyRow(cols)));
}

/** Put the cursor in cell (row, col) of the table at `tablePos` in `tr.doc`: at its end, or its start. */
function selectCell(tr: Transaction, tablePos: number, row: number, col: number, atStart = false): Transaction {
  const table = tr.doc.nodeAt(tablePos)!;
  const pos = cellPos(table, tablePos, row, col);
  const cell = tr.doc.nodeAt(pos)!;
  return tr.setSelection(TextSelection.create(tr.doc, atStart ? pos + 1 : pos + 1 + cell.content.size));
}

/**
 * Insert a 3 × 3 table after the block holding the selection, or in place of
 * it when it is an empty text block, and put the cursor in the first cell.
 */
export const insertTable: Command = (state, dispatch) => {
  const index = blockIndexAt(state.doc, state.selection.from);
  const block = state.doc.child(index);
  const tr = state.tr;
  let pos: number;
  if (block.isTextblock && block.type !== n.code && block.content.size === 0) {
    pos = posOfBlock(state.doc, index);
    tr.replaceWith(pos, pos + block.nodeSize, createTable(3, 3, { indent: indentOf(block) }));
  } else {
    pos = posOfBlock(state.doc, subtreeRange(state.doc, index)[1]);
    tr.insert(pos, createTable(3, 3, { indent: indentOf(block) }));
  }
  dispatch?.(selectCell(tr, pos, 0, 0).scrollIntoView());
  return true;
};

/** Move to the next (1) or previous (-1) cell. Past the last cell, a row is added. */
export function goToCell(dir: 1 | -1): Command {
  return (state, dispatch) => {
    const at = cellAt(state);
    if (!at) return false;
    const { table, tablePos } = at;
    const cols = table.child(at.row).childCount;
    let row = at.row;
    let col = at.col + dir;
    if (col >= cols) [row, col] = [row + 1, 0];
    if (col < 0) {
      if (row === 0) return true;
      row -= 1;
      col = table.child(row).childCount - 1;
    }
    const tr = state.tr;
    if (row >= table.childCount) tr.insert(tablePos + table.nodeSize - 1, emptyRow(cols));
    dispatch?.(selectCell(tr, tablePos, row, Math.min(col, tr.doc.nodeAt(tablePos)!.child(row).childCount - 1)).scrollIntoView());
    return true;
  };
}

/** Enter in a cell: the same column one row down, adding a row past the last. */
export const cellEnter: Command = (state, dispatch) => {
  const at = cellAt(state);
  if (!at) return false;
  const { table, tablePos, row, col } = at;
  const tr = state.tr;
  if (row + 1 >= table.childCount) tr.insert(tablePos + table.nodeSize - 1, emptyRow(table.child(row).childCount));
  const next = tr.doc.nodeAt(tablePos)!.child(row + 1);
  dispatch?.(selectCell(tr, tablePos, row + 1, Math.min(col, next.childCount - 1)).scrollIntoView());
  return true;
};

/** Leave the table: a paragraph after it, with the cursor in it. */
export const exitTable: Command = (state, dispatch) => {
  const at = cellAt(state);
  if (!at) return false;
  const end = at.tablePos + at.table.nodeSize;
  const tr = state.tr.insert(end, n.paragraph!.create({ indent: indentOf(at.table) }));
  dispatch?.(tr.setSelection(TextSelection.create(tr.doc, end + 1)).scrollIntoView());
  return true;
};

/** Up and down move between rows; down from the last row of the last block opens a paragraph after it. */
export function cellArrow(dir: "up" | "down"): Command {
  return (state, dispatch, view) => {
    const at = cellAt(state);
    if (!at || !state.selection.empty) return false;
    if (view && !view.endOfTextblock(dir)) return false;
    const row = at.row + (dir === "down" ? 1 : -1);
    if (row >= 0 && row < at.table.childCount) {
      const col = Math.min(at.col, at.table.child(row).childCount - 1);
      dispatch?.(selectCell(state.tr, at.tablePos, row, col, dir === "down").scrollIntoView());
      return true;
    }
    if (dir === "down" && at.tablePos + at.table.nodeSize === state.doc.content.size) return exitTable(state, dispatch, view);
    return false;
  };
}

/** Backspace at the start of a cell, or Delete at its end, would merge cells: do nothing instead. */
export function cellEdge(side: "start" | "end"): Command {
  return (state) => {
    const { $from, empty } = state.selection;
    if (!empty || $from.parent.type !== n.table_cell) return false;
    return side === "start" ? $from.parentOffset === 0 : $from.parentOffset === $from.parent.content.size;
  };
}

/** The cell to act on: the one given, or the one holding the selection. */
function target(state: EditorState, at?: CellRef): CellRef | null {
  if (!at) return cellAt(state);
  const table = state.doc.nodeAt(at.tablePos);
  return table && table.type === n.table ? { ...at, table } : null;
}

/** Add an empty row above or below the cell's row. */
export function addRow(where: "above" | "below", at?: CellRef): Command {
  return (state, dispatch) => {
    const t = target(state, at);
    if (!t) return false;
    const row = Math.min(t.row, t.table.childCount - 1);
    const cols = t.table.child(row).childCount;
    let pos = t.tablePos + 1;
    for (let r = 0; r < row + (where === "below" ? 1 : 0); r++) pos += t.table.child(r).nodeSize;
    const tr = state.tr.insert(pos, emptyRow(cols));
    const newRow = where === "below" ? row + 1 : row;
    dispatch?.(selectCell(tr, t.tablePos, newRow, Math.min(t.col, cols - 1)).scrollIntoView());
    return true;
  };
}

/** Add an empty column left or right of the cell's column. */
export function addColumn(where: "left" | "right", at?: CellRef): Command {
  return (state, dispatch) => {
    const t = target(state, at);
    if (!t) return false;
    const tr = state.tr;
    // Bottom row first, so the positions of the rows above stay put.
    for (let r = t.table.childCount - 1; r >= 0; r--) {
      const row = t.table.child(r);
      const col = Math.min(t.col + (where === "right" ? 1 : 0), row.childCount);
      const pos = col === row.childCount ? cellPos(t.table, t.tablePos, r, row.childCount - 1) + row.lastChild!.nodeSize : cellPos(t.table, t.tablePos, r, col);
      tr.insert(pos, n.table_cell!.create());
    }
    const newCol = where === "right" ? t.col + 1 : t.col;
    dispatch?.(selectCell(tr, t.tablePos, Math.min(t.row, t.table.childCount - 1), newCol).scrollIntoView());
    return true;
  };
}

/** Remove the table, leaving an empty paragraph in its place. */
export function deleteTable(at?: CellRef): Command {
  return (state, dispatch) => {
    const t = target(state, at);
    if (!t) return false;
    const tr = state.tr.replaceWith(t.tablePos, t.tablePos + t.table.nodeSize, n.paragraph!.create({ indent: indentOf(t.table) }));
    dispatch?.(tr.setSelection(TextSelection.create(tr.doc, t.tablePos + 1)).scrollIntoView());
    return true;
  };
}

/** Remove the cell's row; removing the only row removes the table. */
export function deleteRow(at?: CellRef): Command {
  return (state, dispatch, view) => {
    const t = target(state, at);
    if (!t) return false;
    if (t.table.childCount === 1) return deleteTable(t)(state, dispatch, view);
    let pos = t.tablePos + 1;
    for (let r = 0; r < t.row; r++) pos += t.table.child(r).nodeSize;
    const tr = state.tr.delete(pos, pos + t.table.child(t.row).nodeSize);
    const row = Math.min(t.row, t.table.childCount - 2);
    const cols = tr.doc.nodeAt(t.tablePos)!.child(row).childCount;
    dispatch?.(selectCell(tr, t.tablePos, row, Math.min(t.col, cols - 1)).scrollIntoView());
    return true;
  };
}

/** Remove the cell's column; removing the only column removes the table. */
export function deleteColumn(at?: CellRef): Command {
  return (state, dispatch, view) => {
    const t = target(state, at);
    if (!t) return false;
    let widest = 0;
    t.table.forEach((row) => (widest = Math.max(widest, row.childCount)));
    if (widest <= 1) return deleteTable(t)(state, dispatch, view);
    const tr = state.tr;
    for (let r = t.table.childCount - 1; r >= 0; r--) {
      const row = t.table.child(r);
      // A row keeps at least one cell.
      if (t.col >= row.childCount || row.childCount === 1) continue;
      const pos = cellPos(t.table, t.tablePos, r, t.col);
      tr.delete(pos, pos + row.child(t.col).nodeSize);
    }
    const table = tr.doc.nodeAt(t.tablePos)!;
    const row = Math.min(t.row, table.childCount - 1);
    dispatch?.(selectCell(tr, t.tablePos, row, Math.min(t.col, table.child(row).childCount - 1)).scrollIntoView());
    return true;
  };
}

/** Show the first row as a header row, or not. */
export function toggleHeaderRow(at?: CellRef): Command {
  return (state, dispatch) => {
    const t = target(state, at);
    if (!t) return false;
    dispatch?.(state.tr.setNodeAttribute(t.tablePos, "header", !t.table.attrs.header));
    return true;
  };
}

export const tableKey = new PluginKey("zbe-table");

/**
 * Table keys, ahead of the editor's own; marks the table holding the cursor
 * (`zbe-table-active`) so its buttons show; and pastes only text into cells.
 */
export function tablePlugins(): Plugin[] {
  return [
    keymap({
      Tab: goToCell(1),
      "Shift-Tab": goToCell(-1),
      Enter: cellEnter,
      "Mod-Enter": exitTable,
      ArrowUp: cellArrow("up"),
      ArrowDown: cellArrow("down"),
      Backspace: cellEdge("start"),
      Delete: cellEdge("end"),
    }),
    new Plugin({
      key: tableKey,
      props: {
        decorations(state) {
          const at = cellAt(state);
          if (!at) return null;
          return DecorationSet.create(state.doc, [
            Decoration.node(at.tablePos, at.tablePos + at.table.nodeSize, { class: "zbe-table-active" }),
          ]);
        },
        handlePaste(view, _event, slice) {
          const at = cellAt(view.state);
          if (!at) return false;
          let blocks = false;
          slice.content.forEach((node) => (blocks ||= node.isBlock));
          if (!blocks) return false;
          // Blocks cannot go in a cell: keep their text, one space between blocks.
          const text = slice.content.textBetween(0, slice.content.size, " ", " ").replace(/\s+/g, " ").trim();
          if (text) view.dispatch(view.state.tr.insertText(text).scrollIntoView());
          return true;
        },
      },
    }),
  ];
}

/**
 * Draws a table: the rows in a scrolling box, "+" buttons below and to the
 * right to add a row or a column, and a "⋯" button by the table that opens a
 * menu for the row and column under the cursor.
 */
export class TableView implements NodeView {
  dom: HTMLElement;
  contentDOM: HTMLElement;
  private menu: HTMLElement;
  private extras: HTMLElement[];
  private closeOnOutside = (e: MouseEvent) => {
    if (!this.menu.parentElement!.contains(e.target as Node)) this.closeMenu();
  };

  constructor(
    private node: PMNode,
    private view: EditorView,
    private getPos: () => number | undefined,
    messages: TableMessages,
  ) {
    this.dom = document.createElement("div");
    this.dom.className = "zbe-block zbe-table";
    const scroll = document.createElement("div");
    scroll.className = "zbe-table-scroll";
    const table = document.createElement("table");
    this.contentDOM = document.createElement("tbody");
    table.append(this.contentDOM);
    scroll.append(table);

    // The side column: the menu button on top, the add-a-column button below it.
    const side = document.createElement("div");
    side.className = "zbe-table-side";
    side.contentEditable = "false";
    const menuBtn = this.button("⋯", () => (this.menu.hidden ? this.openMenu() : this.closeMenu()));
    menuBtn.className = "zbe-table-menu-btn";
    menuBtn.setAttribute("aria-label", messages.tableMenu);
    menuBtn.setAttribute("aria-haspopup", "menu");
    menuBtn.title = messages.tableMenu;

    this.menu = document.createElement("div");
    this.menu.className = "zbe-table-menu";
    this.menu.setAttribute("role", "menu");
    this.menu.hidden = true;
    const item = (label: string, make: (at?: CellRef) => Command, danger = false) => {
      const b = this.button(label, () => {
        this.closeMenu();
        // The menu acts on the cell holding the cursor; with the cursor elsewhere, on the first cell.
        if (cellAt(this.view.state)?.tablePos === this.getPos()) make()(this.view.state, this.view.dispatch, this.view);
        else this.atEdge((t) => make(t));
      });
      b.setAttribute("role", "menuitem");
      if (danger) b.classList.add("zbe-danger");
      this.menu.append(b);
    };
    item(messages.tableHeaderRow, (at) => toggleHeaderRow(at));
    item(messages.tableRowAbove, (at) => addRow("above", at));
    item(messages.tableRowBelow, (at) => addRow("below", at));
    item(messages.tableColumnLeft, (at) => addColumn("left", at));
    item(messages.tableColumnRight, (at) => addColumn("right", at));
    item(messages.tableDeleteRow, (at) => deleteRow(at), true);
    item(messages.tableDeleteColumn, (at) => deleteColumn(at), true);
    item(messages.tableDeleteTable, (at) => deleteTable(at), true);

    // Add a row at the bottom, or a column at the right, wherever the cursor is.
    const addRowEnd = this.button("+", () => this.atEdge((t) => addRow("below", { ...t, row: t.table.childCount - 1 })));
    addRowEnd.className = "zbe-table-add zbe-table-add-row";
    addRowEnd.setAttribute("aria-label", messages.tableAddRow);
    addRowEnd.title = messages.tableAddRow;
    addRowEnd.contentEditable = "false";
    const addColEnd = this.button("+", () =>
      this.atEdge((t) => {
        let widest = 0;
        t.table.forEach((r) => (widest = Math.max(widest, r.childCount)));
        return addColumn("right", { ...t, col: widest - 1 });
      }),
    );
    addColEnd.className = "zbe-table-add zbe-table-add-col";
    addColEnd.setAttribute("aria-label", messages.tableAddColumn);
    addColEnd.title = messages.tableAddColumn;
    side.append(menuBtn, addColEnd, this.menu);
    this.extras = [side, addRowEnd];

    this.dom.append(scroll, side, addRowEnd);
    this.dom.addEventListener("keydown", (e) => {
      if (e.key === "Escape" && !this.menu.hidden) {
        e.preventDefault();
        this.closeMenu();
        this.view.focus();
      }
    });
    this.sync(node);
  }

  private openMenu() {
    this.menu.hidden = false;
    this.dom.classList.add("zbe-table-menu-open");
    document.addEventListener("mousedown", this.closeOnOutside, true);
  }

  private closeMenu() {
    this.menu.hidden = true;
    this.dom.classList.remove("zbe-table-menu-open");
    document.removeEventListener("mousedown", this.closeOnOutside, true);
  }

  destroy() {
    this.closeMenu();
  }

  private button(label: string, onClick: () => void): HTMLButtonElement {
    const b = document.createElement("button");
    b.type = "button";
    b.tabIndex = -1;
    b.textContent = label;
    // Keep the selection in the cell while clicking.
    b.addEventListener("mousedown", (e) => e.preventDefault());
    b.addEventListener("click", (e) => {
      e.preventDefault();
      if (this.view.editable) onClick();
      this.view.focus();
    });
    return b;
  }

  private atEdge(make: (t: CellRef) => Command) {
    const pos = this.getPos();
    if (pos === undefined) return;
    const table = this.view.state.doc.nodeAt(pos);
    if (!table) return;
    make({ table, tablePos: pos, row: 0, col: 0 })(this.view.state, this.view.dispatch, this.view);
  }

  private sync(node: PMNode) {
    this.node = node;
    const d = this.dom;
    d.dataset.blockType = "table";
    d.dataset.id = (node.attrs.id as string | null) ?? "";
    d.dataset.indent = String(node.attrs.indent);
    d.dataset.header = String(node.attrs.header);
    d.style.setProperty("--zbe-indent", String(node.attrs.indent));
  }

  update(node: PMNode): boolean {
    if (node.type !== this.node.type) return false;
    this.sync(node);
    return true;
  }

  stopEvent(event: Event): boolean {
    return this.extras.some((el) => el.contains(event.target as Node));
  }

  ignoreMutation(m: { target: Node; type: string }): boolean {
    if (m.type === "selection") return false;
    if (this.extras.some((el) => el.contains(m.target))) return true;
    return m.target === this.dom && m.type === "attributes";
  }
}
