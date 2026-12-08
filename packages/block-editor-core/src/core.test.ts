import { describe, expect, test } from "bun:test";
import type { Node as PMNode } from "prosemirror-model";
import { EditorState, TextSelection, type Command } from "prosemirror-state";
import { prosemirrorToYXmlFragment } from "y-prosemirror";
import * as Y from "yjs";
import { yjsAdapter } from "./adapters/yjs";
import { defaultBlockItems, filterBlockItems } from "./blocks";
import { backspaceBlock, enterBlock, moveBlock, setBlockType, shiftIndent } from "./commands";
import { assignIds, idsPlugin } from "./ids";
import { schema } from "./schema";
import { hiddenBlocks, ordinals, subtreeRange } from "./structure";

const n = schema.nodes;
type Spec = [string, string, Record<string, unknown>?];

let counter = 0;
const nextId = () => `b${++counter}`;

function doc(...specs: Spec[]): PMNode {
  return schema.node(
    "doc",
    null,
    specs.map(([type, text, attrs]) => schema.nodes[type]!.create(attrs ?? {}, text ? schema.text(text) : null)),
  );
}

/** A state with the cursor in block `block` at text offset `offset`. */
function stateWith(d: PMNode, block = 0, offset = 0): EditorState {
  let state = EditorState.create({ schema, doc: d, plugins: [idsPlugin({ generate: nextId })] });
  const fix = assignIds(state, nextId);
  if (fix) state = state.apply(fix);
  let pos = 0;
  for (let i = 0; i < block; i++) pos += state.doc.child(i).nodeSize;
  return state.apply(state.tr.setSelection(TextSelection.create(state.doc, pos + 1 + offset)));
}

function run(state: EditorState, cmd: Command): EditorState {
  let next = state;
  const ok = cmd(state, (tr) => {
    next = state.apply(tr);
  });
  expect(ok).toBe(true);
  return next;
}

const shape = (s: EditorState) =>
  s.doc.content.content.map((b) => `${b.type.name}:${b.attrs.indent}:${b.textContent}`);

describe("ids", () => {
  test("every block gets a unique id, and a split block gets a new one", () => {
    let s = stateWith(doc(["paragraph", "hello"], ["paragraph", "world"]), 0, 5);
    const ids = s.doc.content.content.map((b) => b.attrs.id);
    expect(new Set(ids).size).toBe(2);
    s = run(s, enterBlock);
    const after = s.doc.content.content.map((b) => b.attrs.id as string);
    expect(new Set(after).size).toBe(3);
    expect(after[0]).toBe(ids[0]);
  });

  test("new ids join the change's history, unless the change stays out of it", () => {
    const s = stateWith(doc(["paragraph", "hello"]), 0, 5);
    const split = s.applyTransaction(s.tr.split(6));
    expect(split.transactions.length).toBe(2);
    // The Yjs binding records a change by its last transaction: it must not opt out.
    expect(split.transactions[1]!.getMeta("addToHistory")).toBe(true);
    const quiet = s.applyTransaction(s.tr.split(6).setMeta("addToHistory", false));
    expect(quiet.transactions[1]!.getMeta("addToHistory")).toBe(false);
  });

  test("an emptied document gets a paragraph back", () => {
    let s = stateWith(doc(["paragraph", "x"]));
    s = s.apply(s.tr.delete(0, s.doc.content.size));
    expect(s.doc.childCount).toBe(1);
    expect(s.doc.child(0).type.name).toBe("paragraph");
  });
});

describe("Enter", () => {
  test("continues lists and resets todo", () => {
    let s = stateWith(doc(["todo", "buy milk", { checked: true }]), 0, 8);
    s = run(s, enterBlock);
    expect(shape(s)).toEqual(["todo:0:buy milk", "todo:0:"]);
    expect(s.doc.child(1).attrs.checked).toBe(false);
  });

  test("an empty list item becomes a paragraph; an empty indented paragraph outdents", () => {
    let s = stateWith(doc(["bullet", "a"], ["bullet", "", { indent: 1 }]), 1);
    s = run(s, enterBlock);
    expect(shape(s)).toEqual(["bullet:0:a", "paragraph:1:"]);
    s = run(s, enterBlock);
    expect(shape(s)).toEqual(["bullet:0:a", "paragraph:0:"]);
  });

  test("a heading is followed by a paragraph", () => {
    let s = stateWith(doc(["heading", "Title", { level: 1 }]), 0, 5);
    s = run(s, enterBlock);
    expect(shape(s)).toEqual(["heading:0:Title", "paragraph:0:"]);
  });

  test("Enter at the start of a block pushes it down", () => {
    let s = stateWith(doc(["bullet", "item"]), 0, 0);
    s = run(s, enterBlock);
    expect(shape(s)).toEqual(["bullet:0:", "bullet:0:item"]);
    expect(s.selection.$from.index(0)).toBe(1);
  });
});

describe("Backspace at block start", () => {
  test("turns a styled block into a paragraph, then outdents", () => {
    let s = stateWith(doc(["paragraph", "a"], ["quote", "q", { indent: 1 }]), 1);
    s = run(s, backspaceBlock);
    expect(shape(s)).toEqual(["paragraph:0:a", "paragraph:1:q"]);
    s = run(s, backspaceBlock);
    expect(shape(s)).toEqual(["paragraph:0:a", "paragraph:0:q"]);
    expect(backspaceBlock(s)).toBe(false); // falls through to ProseMirror's join
  });
});

describe("indent", () => {
  test("refuses to go more than one level deeper than the block above", () => {
    const s = stateWith(doc(["paragraph", "a"], ["paragraph", "b", { indent: 1 }]), 1);
    expect(shiftIndent(1)(s)).toBe(false);
    expect(shiftIndent(1)(stateWith(doc(["paragraph", "a"]), 0))).toBe(false);
  });

  test("moves a block together with its children", () => {
    let s = stateWith(doc(["paragraph", "a"], ["paragraph", "b"], ["paragraph", "c", { indent: 1 }], ["paragraph", "d"]), 1);
    s = run(s, shiftIndent(1));
    expect(shape(s)).toEqual(["paragraph:0:a", "paragraph:1:b", "paragraph:2:c", "paragraph:0:d"]);
    s = run(s, shiftIndent(-1));
    expect(shape(s)).toEqual(["paragraph:0:a", "paragraph:0:b", "paragraph:1:c", "paragraph:0:d"]);
  });
});

describe("structure", () => {
  test("numbering restarts after a different block at the same indent", () => {
    const d = doc(
      ["numbered", "1"], ["numbered", "2"], ["numbered", "2.1", { indent: 1 }], ["numbered", "3"],
      ["paragraph", "break"], ["numbered", "1 again"],
    );
    expect([...ordinals(d).entries()]).toEqual([[0, 1], [1, 2], [2, 1], [3, 3], [5, 1]]);
  });

  test("a closed toggle hides its children only", () => {
    const d = doc(["toggle", "t", { open: false }], ["paragraph", "in", { indent: 1 }], ["paragraph", "deep", { indent: 2 }], ["paragraph", "out"]);
    expect([...hiddenBlocks(d)]).toEqual([1, 2]);
    expect(subtreeRange(d, 0)).toEqual([0, 3]);
  });

  test("moving a block takes its children and fits the new spot", () => {
    let s = stateWith(doc(["paragraph", "a"], ["bullet", "b", { indent: 1 }], ["bullet", "b1", { indent: 2 }], ["paragraph", "c"]), 0);
    // Move "b" (with b1) to the very top: it cannot stay indented there.
    s = run(s, moveBlock(1, 0));
    expect(shape(s)).toEqual(["bullet:0:b", "bullet:1:b1", "paragraph:0:a", "paragraph:0:c"]);
  });

  test("a block dropped between a parent and its child becomes the child's sibling", () => {
    let s = stateWith(doc(["bullet", "p"], ["bullet", "child", { indent: 1 }], ["paragraph", "x"]), 0);
    s = run(s, moveBlock(2, 1));
    expect(shape(s)).toEqual(["bullet:0:p", "paragraph:1:x", "bullet:1:child"]);
  });

  test("a block dropped at the end takes the indent of the block above", () => {
    let s = stateWith(doc(["paragraph", "x"], ["bullet", "p"], ["bullet", "child", { indent: 1 }]), 0);
    s = run(s, moveBlock(0, 3));
    expect(shape(s)).toEqual(["bullet:0:p", "bullet:1:child", "paragraph:1:x"]);
  });
});

describe("block type", () => {
  test("keeps text, id and indent; code drops marks", () => {
    const bold = schema.marks.bold!.create();
    const d = schema.node("doc", null, [n.paragraph!.create({ indent: 0 }, schema.text("bold", [bold]))]);
    let s = stateWith(d);
    const id = s.doc.child(0).attrs.id;
    s = run(s, setBlockType(n.code!));
    expect(s.doc.child(0).type.name).toBe("code");
    expect(s.doc.child(0).attrs.id).toBe(id);
    expect(s.doc.child(0).textContent).toBe("bold");
    expect(s.doc.child(0).firstChild!.marks).toEqual([]);
  });
});

describe("slash menu items", () => {
  test("prefix matches come first", () => {
    const titles = filterBlockItems(defaultBlockItems(), "h").map((i) => i.title);
    expect(titles.slice(0, 3)).toEqual(["Heading 1", "Heading 2", "Heading 3"]);
    expect(filterBlockItems(defaultBlockItems(), "task").map((i) => i.id)).toEqual(["todo"]);
  });
});

describe("yjs adapter", () => {
  test("reads back a document stored in a Y.XmlFragment", () => {
    const original = doc(["heading", "Plan", { level: 2, id: "h" }], ["todo", "ship", { checked: true, id: "t", indent: 0 }]);
    const ydoc = new Y.Doc();
    const fragment = ydoc.getXmlFragment("content");
    prosemirrorToYXmlFragment(original, fragment);
    const loaded = yjsAdapter({ fragment }).initialDoc(schema)!;
    expect(loaded.toJSON()).toEqual(original.toJSON());
  });
});
