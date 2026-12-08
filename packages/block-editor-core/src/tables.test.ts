import { describe, expect, test } from "bun:test";
import type { Node as PMNode } from "prosemirror-model";
import { EditorState, TextSelection, type Command } from "prosemirror-state";
import { setBlockType } from "./commands";
import { fromMarkdown, toMarkdown } from "./markdown";
import { schema } from "./schema";
import {
  addColumn,
  addRow,
  cellAt,
  cellEdge,
  cellEnter,
  cellPos,
  createTable,
  deleteColumn,
  deleteRow,
  exitTable,
  goToCell,
  insertTable,
  toggleHeaderRow,
} from "./tables";

const n = schema.nodes;

/** A table from rows of cell texts. */
function table(rows: string[][], attrs: Record<string, unknown> = {}): PMNode {
  return n.table!.create(
    attrs,
    rows.map((r) => n.table_row!.create(null, r.map((t) => n.table_cell!.create(null, t ? schema.text(t) : null)))),
  );
}

/** A state with the cursor at the end of cell (row, col) of the table that is block `block`. */
function inCell(blocks: PMNode[], block: number, row: number, col: number): EditorState {
  const doc = n.doc!.create(null, blocks);
  let tablePos = 0;
  for (let i = 0; i < block; i++) tablePos += doc.child(i).nodeSize;
  const t = doc.child(block);
  const pos = cellPos(t, tablePos, row, col) + 1 + t.child(row).child(col).content.size;
  return EditorState.create({ schema, doc, selection: TextSelection.create(doc, pos) });
}

function run(state: EditorState, cmd: Command): EditorState {
  let next = state;
  const ok = cmd(state, (tr) => (next = state.apply(tr)));
  expect(ok).toBe(true);
  return next;
}

/** The texts of every cell of the first table in the doc. */
function texts(state: EditorState): string[][] {
  let out: string[][] = [];
  state.doc.forEach((b) => {
    if (b.type !== n.table || out.length) return;
    b.forEach((row) => {
      const r: string[] = [];
      row.forEach((c) => r.push(c.textContent));
      out.push(r);
    });
  });
  return out;
}

const where = (s: EditorState) => {
  const at = cellAt(s)!;
  return [at.row, at.col];
};

describe("tables", () => {
  test("insertTable replaces an empty paragraph, and goes after a full one", () => {
    let s = EditorState.create({ schema, doc: n.doc!.create(null, [n.paragraph!.create()]) });
    s = run(s, insertTable);
    expect(s.doc.childCount).toBe(1);
    expect(s.doc.child(0).type.name).toBe("table");
    expect(texts(s)).toEqual([["", "", ""], ["", "", ""], ["", "", ""]]);
    expect(where(s)).toEqual([0, 0]);

    const d = n.doc!.create(null, [n.paragraph!.create(null, schema.text("Hi"))]);
    s = EditorState.create({ schema, doc: d, selection: TextSelection.create(d, 2) });
    s = run(s, insertTable);
    expect(s.doc.child(0).textContent).toBe("Hi");
    expect(s.doc.child(1).type.name).toBe("table");
  });

  test("Tab walks the cells and adds a row past the last; Shift+Tab walks back", () => {
    let s = inCell([table([["a", "b"], ["c", "d"]])], 0, 0, 1);
    s = run(s, goToCell(1));
    expect(where(s)).toEqual([1, 0]);
    s = run(s, goToCell(1));
    s = run(s, goToCell(1));
    expect(texts(s)).toEqual([["a", "b"], ["c", "d"], ["", ""]]);
    expect(where(s)).toEqual([2, 0]);
    s = run(s, goToCell(-1));
    expect(where(s)).toEqual([1, 1]);
  });

  test("Enter goes down a row, adding one at the bottom", () => {
    let s = inCell([table([["a", "b"]])], 0, 0, 1);
    s = run(s, cellEnter);
    expect(texts(s)).toEqual([["a", "b"], ["", ""]]);
    expect(where(s)).toEqual([1, 1]);
  });

  test("rows and columns are added and removed around the cursor", () => {
    let s = inCell([table([["a", "b"], ["c", "d"]])], 0, 0, 0);
    s = run(s, addRow("below"));
    expect(texts(s)).toEqual([["a", "b"], ["", ""], ["c", "d"]]);
    s = run(s, addColumn("right"));
    expect(texts(s)).toEqual([["a", "", "b"], ["", "", ""], ["c", "", "d"]]);
    expect(where(s)).toEqual([1, 1]);
    s = run(s, addColumn("left"));
    expect(texts(s)).toEqual([["a", "", "", "b"], ["", "", "", ""], ["c", "", "", "d"]]);
    s = run(s, deleteColumn());
    s = run(s, deleteColumn());
    expect(texts(s)).toEqual([["a", "b"], ["", ""], ["c", "d"]]);
    s = run(s, deleteRow());
    expect(texts(s)).toEqual([["a", "b"], ["c", "d"]]);
    s = run(s, addRow("above"));
    expect(texts(s)[0]).toEqual(["a", "b"]);
    expect(texts(s)).toHaveLength(3);
  });

  test("removing the last row or column removes the table", () => {
    let s = inCell([table([["a", "b"]])], 0, 0, 0);
    s = run(s, deleteRow());
    expect(s.doc.child(0).type.name).toBe("paragraph");
    s = inCell([table([["a"], ["b"]])], 0, 1, 0);
    s = run(s, deleteColumn());
    expect(s.doc.childCount).toBe(1);
    expect(s.doc.child(0).type.name).toBe("paragraph");
  });

  test("Backspace at the start of a cell does not merge cells", () => {
    const s = inCell([table([["", "b"]])], 0, 0, 0);
    expect(cellEdge("start")(s)).toBe(true);
    const t = inCell([table([["a", "b"]])], 0, 0, 0);
    expect(cellEdge("start")(t)).toBe(false); // the cursor is after "a"
  });

  test("Mod+Enter leaves the table into a new paragraph", () => {
    let s = inCell([table([["a"]])], 0, 0, 0);
    s = run(s, exitTable);
    expect(s.doc.childCount).toBe(2);
    expect(s.selection.$from.parent.type.name).toBe("paragraph");
  });

  test("the header row can be switched off", () => {
    let s = inCell([table([["a"]])], 0, 0, 0);
    expect(s.doc.child(0).attrs.header).toBe(true);
    s = run(s, toggleHeaderRow());
    expect(s.doc.child(0).attrs.header).toBe(false);
  });

  test("turning blocks into another type leaves a table alone", () => {
    const d = n.doc!.create(null, [table([["a"]])]);
    const s = EditorState.create({ schema, doc: d, selection: TextSelection.create(d, 3) });
    expect(setBlockType(n.heading!, { level: 1 })(s)).toBe(false);
  });

  test("createTable makes empty cells", () => {
    expect(createTable(2, 4).childCount).toBe(2);
    expect(createTable(2, 4).child(0).childCount).toBe(4);
  });
});

describe("tables in Markdown", () => {
  test("round trip with a header row, escaped pipes and formatting", () => {
    const d = n.doc!.create(null, [table([["Name", "Score"], ["a|b", "10"]])]);
    const md = toMarkdown(d);
    expect(md).toBe("| Name | Score |\n| --- | --- |\n| a\\|b | 10 |\n");
    const back = fromMarkdown(md);
    expect(back.child(0).type.name).toBe("table");
    expect(back.child(0).attrs.header).toBe(true);
    expect(back.child(0).child(1).child(0).textContent).toBe("a|b");
  });

  test("a table without a header row writes empty header cells, and reads back without one", () => {
    const d = n.doc!.create(null, [table([["x", "y"]], { header: false })]);
    const md = toMarkdown(d);
    expect(md).toBe("|  |  |\n| --- | --- |\n| x | y |\n");
    const back = fromMarkdown(md).child(0);
    expect(back.attrs.header).toBe(false);
    expect(back.childCount).toBe(1);
    expect(back.child(0).child(1).textContent).toBe("y");
  });

  test("reads GFM tables without outer pipes, padding short rows", () => {
    const back = fromMarkdown("a | b\n--|--\n1\n\nafter").child(0);
    expect(back.type.name).toBe("table");
    expect(back.child(1).childCount).toBe(2);
    expect(back.child(1).child(0).textContent).toBe("1");
  });

  test("a line with a pipe over a plain rule is not a table", () => {
    const d = fromMarkdown("a | b\n---\n");
    expect(d.child(0).type.name).toBe("paragraph");
  });
});
