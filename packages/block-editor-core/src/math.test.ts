import { describe, expect, test } from "bun:test";
import { EditorState, NodeSelection, TextSelection, type Command } from "prosemirror-state";
import { fromMarkdown, toMarkdown } from "./markdown";
import { insertMathBlock, insertMathInline } from "./math";
import { schema } from "./schema";

const n = schema.nodes;

function run(state: EditorState, cmd: Command): EditorState {
  let next = state;
  expect(cmd(state, (tr) => (next = state.apply(tr)))).toBe(true);
  return next;
}

describe("math", () => {
  test("a block equation replaces an empty block, and is selected so its editor opens", () => {
    const s = run(EditorState.create({ schema, doc: n.doc!.create(null, [n.paragraph!.create()]) }), insertMathBlock);
    expect(s.doc.childCount).toBe(1);
    expect(s.doc.child(0).type.name).toBe("math");
    expect(s.selection instanceof NodeSelection).toBe(true);
  });

  test("an inline equation takes the selected text as its TeX", () => {
    const d = n.doc!.create(null, [n.paragraph!.create(null, schema.text("area is x^2 here"))]);
    const s0 = EditorState.create({ schema, doc: d, selection: TextSelection.create(d, 9, 12) });
    const s = run(s0, insertMathInline);
    const para = s.doc.child(0);
    expect(para.childCount).toBe(3);
    expect(para.child(1).type.name).toBe("math_inline");
    expect(para.child(1).attrs.tex).toBe("x^2");
  });

  test("an equation's text is its TeX, for search and copying", () => {
    const p = n.paragraph!.create(null, [schema.text("E is "), n.math_inline!.create({ tex: "mc^2" })]);
    expect(p.textContent).toBe("E is mc^2");
    expect(n.math!.create({ tex: "\\int x" }).textContent).toBe("\\int x");
  });
});

describe("math in Markdown", () => {
  test("block and inline equations round trip", () => {
    const d = n.doc!.create(null, [
      n.math!.create({ tex: "\\sum_{i=1}^n i = \\frac{n(n+1)}{2}" }),
      n.paragraph!.create(null, [schema.text("Then "), n.math_inline!.create({ tex: "a+b" }), schema.text(" holds.")]),
    ]);
    const md = toMarkdown(d);
    expect(md).toBe("$$\n\\sum_{i=1}^n i = \\frac{n(n+1)}{2}\n$$\n\nThen $a+b$ holds.\n");
    const back = fromMarkdown(md);
    expect(back.child(0).type.name).toBe("math");
    expect(back.child(0).attrs.tex).toBe("\\sum_{i=1}^n i = \\frac{n(n+1)}{2}");
    expect(back.child(1).child(1).type.name).toBe("math_inline");
    expect(back.child(1).child(1).attrs.tex).toBe("a+b");
  });

  test("one-line block equations and multi-line ones are read", () => {
    expect(fromMarkdown("$$ x = 1 $$").child(0).attrs.tex).toBe("x = 1");
    expect(fromMarkdown("$$\na\nb\n$$").child(0).attrs.tex).toBe("a\nb");
  });

  test("prices are not math", () => {
    const p = fromMarkdown("It costs $5 to $10, or $20.").child(0);
    expect(p.childCount).toBe(1);
    expect(p.textContent).toBe("It costs $5 to $10, or $20.");
  });

  test("an empty block equation is left out", () => {
    expect(toMarkdown(n.doc!.create(null, [n.math!.create()]))).toBe("\n");
  });
});
