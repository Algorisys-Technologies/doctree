import { expect, test } from "bun:test";
import { fromMarkdown, toMarkdown } from "./markdown";
import { schema } from "./schema";

const blocks = (md: string) => {
  const out: Array<[string, string, Record<string, unknown>]> = [];
  fromMarkdown(md).forEach((b) => {
    const { id: _id, ...attrs } = b.attrs as Record<string, unknown>;
    out.push([b.type.name, b.textContent, attrs]);
  });
  return out;
};

test("reads the common blocks", () => {
  const md = [
    "# Title",
    "",
    "Some text",
    "over two lines.",
    "",
    "- one",
    "  - nested",
    "    1. deep",
    "- [x] done",
    "- [ ] not yet",
    "",
    "> quoted",
    "> more",
    "",
    "> 💡 a callout",
    "",
    "```ts",
    "const a = 1;",
    "",
    "```",
    "",
    "---",
    "",
    "![A cat](https://x.test/cat.png)",
    "#### Small",
  ].join("\n");
  expect(blocks(md)).toEqual([
    ["heading", "Title", { indent: 0, level: 1 }],
    ["paragraph", "Some text over two lines.", { indent: 0 }],
    ["bullet", "one", { indent: 0 }],
    ["bullet", "nested", { indent: 1 }],
    ["numbered", "deep", { indent: 2 }],
    ["todo", "done", { indent: 0, checked: true }],
    ["todo", "not yet", { indent: 0, checked: false }],
    ["quote", "quoted more", { indent: 0 }],
    ["callout", "a callout", { indent: 0, icon: "💡" }],
    ["code", "const a = 1;\n", { indent: 0, language: "ts" }],
    ["divider", "", { indent: 0 }],
    ["image", "", { indent: 0, src: "https://x.test/cat.png", alt: "A cat", width: null }],
    ["heading", "Small", { indent: 0, level: 3 }],
  ]);
  // Four-space nesting is one level per step too.
  expect(blocks("- a\n    - b\n        - c").map((b) => b[2].indent)).toEqual([0, 1, 2]);
});

test("reads inline marks", () => {
  const p = fromMarkdown(
    "**bold _both_** and *it* ~~gone~~ `x*y` [link **b**](https://a.test) <u>under</u> snake_case_name \\*not\\*",
  ).firstChild!;
  const parts: Array<[string, string[]]> = [];
  p.forEach((n) => parts.push([n.text!, n.marks.map((m) => (m.type.name === "link" ? `link:${m.attrs.href}` : m.type.name))]));
  expect(parts).toEqual([
    ["bold ", ["bold"]],
    ["both", ["bold", "italic"]],
    [" and ", []],
    ["it", ["italic"]],
    [" ", []],
    ["gone", ["strike"]],
    [" ", []],
    ["x*y", ["inlineCode"]],
    [" ", []],
    ["link ", ["link:https://a.test"]],
    ["b", ["bold", "link:https://a.test"]],
    [" ", []],
    ["under", ["underline"]],
    [" snake_case_name *not*", []],
  ]);
});

test("writes and reads back the same document", () => {
  const md = [
    "## Plan",
    "",
    "Text with **bold**, _italic_, ~~strike~~, <u>under</u>, `code` and a [link](https://a.test).",
    "",
    "1. first",
    "2. second",
    "  - inside",
    "3. third",
    "- [x] done",
    "- toggle-ish",
    "",
    "> 🔥 hot",
    "",
    "```js",
    "let x = `a`;",
    "```",
    "",
    "---",
    "",
    "\\# not a heading, and 1. not a list",
  ].join("\n");
  const doc = fromMarkdown(md);
  expect(toMarkdown(doc)).toBe(md + "\n");
  expect(toMarkdown(fromMarkdown(toMarkdown(doc))).trim()).toBe(md);
});

test("writes what has no Markdown form as its nearest kind, and embeds by callback", () => {
  const n = (name: string) => schema.nodes[name]!;
  const doc = n("doc").create(null, [
    n("toggle").create({ open: false }, schema.text("Hidden")),
    n("paragraph").create({ indent: 1 }, schema.text("inside")),
    n("paragraph").create(),
    n("paragraph").create(),
    n("embed").create({ kind: "database", ref: "db1" }),
    n("embed").create({ kind: "unknown", ref: "x" }),
    n("paragraph").create(null, [schema.text("a ", [schema.marks.bold!.create()]), schema.text("b")]),
  ]);
  const md = toMarkdown(doc, { embed: ({ kind, ref }) => (kind === "database" ? `| ${ref} |\n| --- |` : "") });
  expect(md).toBe("- Hidden\n\n  inside\n\n| db1 |\n| --- |\n\n**a** b\n");
});

test("a table of contents is written as the headings, nested by level", () => {
  const n = (name: string) => schema.nodes[name]!;
  const h = (level: number, text: string) => n("heading").create({ level }, text ? schema.text(text) : undefined);
  const doc = n("doc").create(null, [
    n("embed").create({ kind: "toc", ref: "" }),
    h(2, "Plan"),
    h(3, "Week 1"),
    h(2, ""), // empty headings are left out
    h(2, "Budget"),
  ]);
  expect(toMarkdown(doc)).toBe("- Plan\n  - Week 1\n- Budget\n\n## Plan\n\n### Week 1\n\n## \n\n## Budget\n");
});

test("bookmarks and web embeds are written as links", () => {
  const n = (name: string) => schema.nodes[name]!;
  const doc = n("doc").create(null, [
    n("embed").create({ kind: "bookmark", ref: "https://example.com/a_b" }),
    n("embed").create({ kind: "web", ref: "https://www.youtube.com/watch?v=x" }),
    n("embed").create({ kind: "bookmark", ref: "javascript:alert(1)" }),
    n("embed").create({ kind: "bookmark", ref: "" }),
  ]);
  expect(toMarkdown(doc)).toBe("[https://example.com/a\\_b](https://example.com/a_b)\n\n[https://www.youtube.com/watch?v=x](https://www.youtube.com/watch?v=x)\n");
});

test("line breaks inside a block", () => {
  const doc = fromMarkdown("> one<br>two\n\nthree\\\nfour  \nfive\nsix");
  expect(doc.child(0).textContent).toBe("one\ntwo");
  expect(doc.child(1).textContent).toBe("three\nfour\nfive six");
  expect(toMarkdown(doc)).toBe("> one<br>two\n\nthree<br>four<br>five six\n");
});

test("empty list items stay list items", () => {
  expect(blocks("- \n1. \n- [ ] \n-").map((b) => [b[0], b[1]])).toEqual([
    ["bullet", ""],
    ["numbered", ""],
    ["todo", ""],
    ["bullet", ""],
  ]);
});
