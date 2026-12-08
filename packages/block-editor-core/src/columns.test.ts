import { describe, expect, test } from "bun:test";
import type { Node as PMNode } from "prosemirror-model";
import { EditorState, NodeSelection, TextSelection, type Command } from "prosemirror-state";
import { assignIds } from "./ids";
import { backspaceColumn, createColumns, deleteColumnsAt, insertColumn, insertColumns } from "./columns";
import { deleteBlock, duplicateBlock, enterBlock, moveBlock, setBlockType, shiftIndent } from "./commands";
import { toMarkdown } from "./markdown";
import { schema } from "./schema";
import { blockListAt } from "./structure";

const n = schema.nodes;
const p = (text = "", attrs = {}) => n.paragraph!.create(attrs, text ? schema.text(text) : null);
const doc = (...blocks: PMNode[]) => n.doc!.create(null, blocks);

/** A state with the cursor at the end of the text `at` (first match). */
function stateAt(d: PMNode, at: string, offset = at.length): EditorState {
  let pos = -1;
  d.descendants((node, p0) => {
    if (pos < 0 && node.isText && node.text!.includes(at)) pos = p0 + node.text!.indexOf(at) + offset;
    return pos < 0;
  });
  if (pos < 0) throw new Error(`no ${at}`);
  return EditorState.create({ doc: d, selection: TextSelection.create(d, pos) });
}

function run(state: EditorState, cmd: Command): EditorState {
  let next = state;
  expect(cmd(state, (tr) => (next = state.apply(tr)))).toBe(true);
  return next;
}

/** The page as text: blocks per line, columns as [a | b]. */
function outline(d: PMNode): string {
  const line = (b: PMNode): string =>
    b.type.name === "columns"
      ? `[${b.content.content.map((c) => c.content.content.map(line).join(", ")).join(" | ")}]`
      : `${"  ".repeat(b.attrs.indent ?? 0)}${b.type.name}:${b.textContent}`;
  return d.content.content.map(line).join("\n");
}

describe("columns", () => {
  test("insert replaces the empty line and adds one below when last", () => {
    const s0 = stateAt(doc(p("Intro"), p("x")), "x");
    const cleared = s0.apply(s0.tr.delete(s0.selection.from - 1, s0.selection.from));
    const s = run(cleared, insertColumns(2));
    expect(outline(s.doc)).toBe("paragraph:Intro\n[paragraph: | paragraph:]\nparagraph:");
    expect(blockListAt(s.selection.$from).depth).toBe(3);
  });

  test("columns asked for in a column go after the columns block", () => {
    const s = run(stateAt(doc(createColumns(2, {}, [[p("a")], [p("b")]]), p("end")), "a"), insertColumns(3));
    expect(outline(s.doc)).toBe("[paragraph:a | paragraph:b]\n[paragraph: | paragraph: | paragraph:]\nparagraph:end");
  });

  test("Enter, input and indent work inside a column", () => {
    let s = stateAt(doc(createColumns(2, {}, [[n.bullet!.create(null, schema.text("one"))], [p("b")]])), "one");
    s = run(s, enterBlock);
    s = s.apply(s.tr.insertText("two"));
    s = run(s, shiftIndent(1));
    expect(outline(s.doc)).toBe("[bullet:one,   bullet:two | paragraph:b]");
    s = run(s, setBlockType(n.heading!, { level: 2 }));
    expect(outline(s.doc)).toBe("[bullet:one,   heading:two | paragraph:b]");
  });

  test("Backspace in the only, empty block of a column removes the column", () => {
    const three = doc(createColumns(3, {}, [[p("a")], [p()], [p("c")]]));
    const at = (() => {
      let pos = 0;
      three.descendants((node, p0) => {
        if (node.type === n.paragraph && node.content.size === 0) pos = p0 + 1;
      });
      return pos;
    })();
    let s = EditorState.create({ doc: three, selection: TextSelection.create(three, at) });
    s = run(s, backspaceColumn);
    expect(outline(s.doc)).toBe("[paragraph:a | paragraph:c]");
    expect(s.selection.$from.parent.textContent).toBe("a");
  });

  test("with two columns, removing one leaves the other's blocks in place", () => {
    const d = doc(p("top"), createColumns(2, { indent: 1 }, [[p("a"), p("b", { indent: 1 })], [p()]]), p("end"));
    let pos = 0;
    d.descendants((node, p0) => {
      if (node.type === n.paragraph && node.content.size === 0) pos = p0 + 1;
    });
    const s = run(EditorState.create({ doc: d, selection: TextSelection.create(d, pos) }), backspaceColumn);
    expect(outline(s.doc)).toBe("paragraph:top\n  paragraph:a\n    paragraph:b\nparagraph:end");
  });

  test("insertColumn adds a column after the cursor's, up to four", () => {
    let s = stateAt(doc(createColumns(2, {}, [[p("a")], [p("b")]])), "a");
    s = run(s, insertColumn);
    expect(outline(s.doc)).toBe("[paragraph:a | paragraph: | paragraph:b]");
    s = run(s, insertColumn);
    expect(insertColumn(s)).toBe(false);
  });

  test("block commands take the column's list", () => {
    const d = doc(p("page"), createColumns(2, {}, [[p("alpha"), p("beta")], [p("gamma")]]));
    const first = blockListAt(stateAt(d, "alpha").selection.$from).start;
    let s = EditorState.create({ doc: d });
    s = run(s, duplicateBlock(1, first));
    expect(outline(s.doc)).toBe("paragraph:page\n[paragraph:alpha, paragraph:beta, paragraph:beta | paragraph:gamma]");
    s = run(s, deleteBlock(0, first));
    expect(outline(s.doc)).toBe("paragraph:page\n[paragraph:beta, paragraph:beta | paragraph:gamma]");
    // Into the second column, before "gamma".
    const second = blockListAt(stateAt(s.doc, "gamma").selection.$from).start;
    s = run(s, moveBlock(0, 0, first, second));
    expect(outline(s.doc)).toBe("paragraph:page\n[paragraph:beta | paragraph:beta, paragraph:gamma]");
    // Out to the top of the page: the column is not left empty.
    s = run(s, moveBlock(0, 0, first, 0));
    expect(outline(s.doc)).toBe("paragraph:beta\nparagraph:page\n[paragraph: | paragraph:beta, paragraph:gamma]");
    // And from the page into a column, after its last block.
    const second2 = blockListAt(stateAt(s.doc, "gamma").selection.$from).start;
    s = run(s, moveBlock(1, 2, 0, second2));
    expect(outline(s.doc)).toBe("paragraph:beta\n[paragraph: | paragraph:beta, paragraph:gamma, paragraph:page]");
  });

  test("the whole columns block can go", () => {
    const d = doc(p("top"), createColumns(2, {}, [[p("alpha")], [p("beta")]]));
    const list = blockListAt(stateAt(d, "beta").selection.$from).start;
    const s = run(EditorState.create({ doc: d }), deleteColumnsAt(list));
    expect(outline(s.doc)).toBe("paragraph:top");
    const only = doc(createColumns(2, {}, [[p("alpha")], [p("beta")]]));
    const s2 = run(EditorState.create({ doc: only }), deleteColumnsAt(blockListAt(stateAt(only, "alpha").selection.$from).start));
    expect(outline(s2.doc)).toBe("paragraph:");
  });

  test("a columns block does not move into a column", () => {
    const d = doc(createColumns(2, {}, [[p("a")], [p("b")]]), createColumns(2, {}, [[p("c")], [p("d")]]));
    const target = blockListAt(stateAt(d, "c").selection.$from).start;
    const s = EditorState.create({ doc: d });
    expect(moveBlock(0, 0, 0, target)(s)).toBe(false);
  });

  test("blocks in columns get ids, and copies get fresh ones", () => {
    let s = EditorState.create({ doc: doc(createColumns(2, {}, [[p("a")], [p("b")]])) });
    let k = 0;
    s = s.apply(assignIds(s, () => `id${++k}`)!);
    const ids: string[] = [];
    s.doc.descendants((node) => void (node.isTextblock && ids.push(node.attrs.id)));
    expect(ids).toEqual(["id2", "id3"]);
    s = run(s, duplicateBlock(0));
    s = s.apply(assignIds(s, () => `id${++k}`)!);
    const all: string[] = [];
    s.doc.descendants((node) => void ("id" in node.attrs && all.push(node.attrs.id)));
    expect(new Set(all).size).toBe(all.length);
  });

  test("turning blocks into another type leaves columns alone", () => {
    const d = doc(p("x"), createColumns(2, {}, [[p("a")], [p("b")]]));
    const s = EditorState.create({ doc: d, selection: NodeSelection.create(d, 3) });
    expect(setBlockType(n.heading!, { level: 1 })(s)).toBe(false);
  });

  test("Markdown writes the columns one after the other", () => {
    const d = doc(createColumns(2, {}, [[n.heading!.create({ level: 2 }, schema.text("Left")), p("one")], [p("two")]]));
    expect(toMarkdown(d)).toBe("## Left\n\none\n\ntwo\n");
  });
});
