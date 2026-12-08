import { Schema, type DOMOutputSpec, type Node as PMNode, type NodeSpec, type MarkSpec } from "prosemirror-model";

/**
 * The document is a FLAT list of blocks. Nesting is an `indent` attribute:
 * a block's children are the blocks right after it with a deeper indent.
 * This keeps editing, collaborative merging and drag-and-drop simple; the
 * tree is derived (see structure.ts) wherever it is needed.
 *
 * The one place blocks nest is a columns block: each of its columns is a
 * flat list of blocks of its own, like the document.
 *
 * Every block carries `id` (stable, assigned by the ids plugin) and `indent`.
 */
export const MAX_INDENT = 8;

export const TEXT_BLOCKS = [
  "paragraph",
  "heading",
  "bullet",
  "numbered",
  "todo",
  "toggle",
  "quote",
  "callout",
] as const;
export const BLOCK_TYPES = [...TEXT_BLOCKS, "code", "divider", "image", "file", "embed", "table", "math", "columns"] as const;
export type BlockType = (typeof BLOCK_TYPES)[number];

const baseAttrs = { id: { default: null }, indent: { default: 0 } };

function indentOf(el: HTMLElement): number {
  const v = Number(el.getAttribute("data-indent") ?? 0);
  return Number.isFinite(v) ? Math.max(0, Math.min(MAX_INDENT, v)) : 0;
}

/** Depth of a pasted <li> = how many lists it sits inside, minus one. */
function listDepth(el: HTMLElement): number {
  let depth = -1;
  for (let p: HTMLElement | null = el; p; p = p.parentElement) {
    if (p.tagName === "UL" || p.tagName === "OL") depth++;
  }
  return Math.max(0, Math.min(MAX_INDENT, depth));
}

function blockDOM(node: PMNode, tag: string, extra: Record<string, string> = {}): DOMOutputSpec {
  return [
    tag,
    {
      class: `zbe-block zbe-${node.type.name}`,
      "data-block-type": node.type.name,
      "data-id": node.attrs.id ?? "",
      "data-indent": String(node.attrs.indent),
      style: `--zbe-indent:${node.attrs.indent}`,
      ...extra,
    },
    0,
  ];
}

function internal(type: string) {
  return {
    tag: `[data-block-type="${type}"]`,
    priority: 60,
    getAttrs: (el: HTMLElement) => ({ indent: indentOf(el) }),
  };
}

const nodes: Record<string, NodeSpec> = {
  doc: { content: "block+" },
  text: { group: "inline" },

  paragraph: {
    group: "block",
    content: "inline*",
    attrs: baseAttrs,
    parseDOM: [internal("paragraph"), { tag: "p" }],
    toDOM: (n) => blockDOM(n, "p"),
  },
  heading: {
    group: "block",
    content: "inline*",
    defining: true,
    attrs: { ...baseAttrs, level: { default: 1 } },
    parseDOM: [
      { ...internal("heading"), getAttrs: (el: HTMLElement) => ({ indent: indentOf(el), level: Number(el.getAttribute("data-level") ?? 1) }) },
      { tag: "h1", attrs: { level: 1 } },
      { tag: "h2", attrs: { level: 2 } },
      { tag: "h3", attrs: { level: 3 } },
      { tag: "h4", attrs: { level: 3 } },
    ],
    toDOM: (n) => blockDOM(n, `h${n.attrs.level}`, { "data-level": String(n.attrs.level) }),
  },
  bullet: {
    group: "block",
    content: "inline*",
    attrs: baseAttrs,
    parseDOM: [internal("bullet"), { tag: "ul > li", getAttrs: (el: HTMLElement) => ({ indent: listDepth(el) }) }],
    toDOM: (n) => blockDOM(n, "div"),
  },
  numbered: {
    group: "block",
    content: "inline*",
    attrs: baseAttrs,
    parseDOM: [internal("numbered"), { tag: "ol > li", getAttrs: (el: HTMLElement) => ({ indent: listDepth(el) }) }],
    toDOM: (n) => blockDOM(n, "div"),
  },
  todo: {
    group: "block",
    content: "inline*",
    attrs: { ...baseAttrs, checked: { default: false } },
    parseDOM: [
      { ...internal("todo"), getAttrs: (el: HTMLElement) => ({ indent: indentOf(el), checked: el.getAttribute("data-checked") === "true" }) },
    ],
    toDOM: (n) => blockDOM(n, "div", { "data-checked": String(n.attrs.checked) }),
  },
  toggle: {
    group: "block",
    content: "inline*",
    attrs: { ...baseAttrs, open: { default: true } },
    parseDOM: [
      { ...internal("toggle"), getAttrs: (el: HTMLElement) => ({ indent: indentOf(el), open: el.getAttribute("data-open") !== "false" }) },
      { tag: "details > summary" },
    ],
    toDOM: (n) => blockDOM(n, "div", { "data-open": String(n.attrs.open) }),
  },
  quote: {
    group: "block",
    content: "inline*",
    attrs: baseAttrs,
    parseDOM: [internal("quote"), { tag: "blockquote" }],
    toDOM: (n) => blockDOM(n, "blockquote"),
  },
  callout: {
    group: "block",
    content: "inline*",
    attrs: { ...baseAttrs, icon: { default: "💡" } },
    parseDOM: [
      { ...internal("callout"), getAttrs: (el: HTMLElement) => ({ indent: indentOf(el), icon: el.getAttribute("data-icon") ?? "💡" }) },
    ],
    toDOM: (n) => blockDOM(n, "div", { "data-icon": n.attrs.icon }),
  },
  code: {
    group: "block",
    content: "text*",
    marks: "",
    code: true,
    defining: true,
    attrs: { ...baseAttrs, language: { default: "" } },
    parseDOM: [
      {
        tag: "pre",
        preserveWhitespace: "full",
        getAttrs: (el: HTMLElement) => ({ indent: indentOf(el), language: el.getAttribute("data-language") ?? "" }),
      },
    ],
    toDOM: (n) => [
      "pre",
      {
        class: "zbe-block zbe-code",
        "data-block-type": "code",
        "data-id": n.attrs.id ?? "",
        "data-indent": String(n.attrs.indent),
        "data-language": n.attrs.language,
        style: `--zbe-indent:${n.attrs.indent}`,
      },
      ["code", 0],
    ],
  },
  divider: {
    group: "block",
    atom: true,
    selectable: true,
    attrs: baseAttrs,
    parseDOM: [{ tag: "hr" }],
    toDOM: (n) => [
      "div",
      { class: "zbe-block zbe-divider", "data-block-type": "divider", "data-id": n.attrs.id ?? "", "data-indent": String(n.attrs.indent), style: `--zbe-indent:${n.attrs.indent}` },
      ["hr"],
    ],
  },
  file: {
    group: "block",
    atom: true,
    selectable: true,
    draggable: false,
    attrs: { ...baseAttrs, src: { default: "" }, name: { default: "" }, size: { default: null } },
    parseDOM: [
      {
        tag: "div[data-block-type=file]",
        getAttrs: (el: HTMLElement) => ({
          src: el.dataset.src ?? "",
          name: el.dataset.name ?? "",
          size: el.dataset.size ? Number(el.dataset.size) : null,
          indent: indentOf(el),
        }),
      },
    ],
    toDOM: (n) => [
      "div",
      {
        class: "zbe-block zbe-file",
        "data-block-type": "file",
        "data-id": n.attrs.id ?? "",
        "data-indent": String(n.attrs.indent),
        "data-src": n.attrs.src,
        "data-name": n.attrs.name,
        "data-size": n.attrs.size === null ? "" : String(n.attrs.size),
        style: `--zbe-indent:${n.attrs.indent}`,
      },
      `📎 ${n.attrs.name}`,
    ],
  },
  image: {
    group: "block",
    atom: true,
    selectable: true,
    draggable: false,
    attrs: { ...baseAttrs, src: { default: "" }, alt: { default: "" }, width: { default: null } },
    parseDOM: [
      {
        tag: "img[src]",
        getAttrs: (el: HTMLElement) => ({ src: el.getAttribute("src"), alt: el.getAttribute("alt") ?? "" }),
      },
    ],
    toDOM: (n) => [
      "figure",
      { class: "zbe-block zbe-image", "data-block-type": "image", "data-id": n.attrs.id ?? "", "data-indent": String(n.attrs.indent), style: `--zbe-indent:${n.attrs.indent}` },
      ["img", { src: n.attrs.src, alt: n.attrs.alt, ...(n.attrs.width ? { width: String(n.attrs.width) } : {}) }],
    ],
  },
};

// An embed: content drawn by the app (see embeds.ts); the editor keeps only these attributes.
nodes.embed = {
  group: "block",
  atom: true,
  selectable: true,
  draggable: false,
  attrs: { ...baseAttrs, kind: { default: "" }, ref: { default: "" } },
  parseDOM: [
    {
      tag: "div[data-block-type=embed]",
      getAttrs: (el: HTMLElement) => ({ kind: el.getAttribute("data-embed-kind") ?? "", ref: el.getAttribute("data-embed-ref") ?? "", indent: indentOf(el) }),
    },
  ],
  toDOM: (n) => [
    "div",
    {
      class: "zbe-block zbe-embed",
      "data-block-type": "embed",
      "data-embed-kind": n.attrs.kind,
      "data-embed-ref": n.attrs.ref,
      "data-id": n.attrs.id ?? "",
      "data-indent": String(n.attrs.indent),
      style: `--zbe-indent:${n.attrs.indent}`,
    },
  ],
};

// A simple table: one block whose rows hold cells of inline text. Blocks never
// nest inside cells, so the document stays a flat list of blocks.
// `header` styles the first row as a header row.
nodes.table = {
  group: "block",
  content: "table_row+",
  isolating: true,
  attrs: { ...baseAttrs, header: { default: true } },
  parseDOM: [
    {
      tag: "div[data-block-type=table]",
      priority: 60,
      contentElement: "tbody",
      getAttrs: (el: HTMLElement) => ({ indent: indentOf(el), header: el.getAttribute("data-header") !== "false" }),
    },
    { tag: "table", getAttrs: (el: HTMLElement) => ({ header: !!el.querySelector("th, thead") }) },
  ],
  toDOM: (n) => [
    "div",
    {
      class: "zbe-block zbe-table",
      "data-block-type": "table",
      "data-id": n.attrs.id ?? "",
      "data-indent": String(n.attrs.indent),
      "data-header": String(n.attrs.header),
      style: `--zbe-indent:${n.attrs.indent}`,
    },
    ["table", ["tbody", 0]],
  ],
};
nodes.table_row = {
  content: "table_cell+",
  parseDOM: [{ tag: "tr" }],
  toDOM: () => ["tr", 0],
};
nodes.table_cell = {
  content: "inline*",
  isolating: true,
  parseDOM: [{ tag: "td" }, { tag: "th" }],
  toDOM: () => ["td", 0],
};

// Math, written in TeX: a block equation, and an inline one inside text.
// Only the TeX is stored; drawing it is the app's (see math.ts).
nodes.math = {
  group: "block",
  atom: true,
  selectable: true,
  draggable: false,
  attrs: { ...baseAttrs, tex: { default: "" } },
  parseDOM: [
    {
      tag: "div[data-block-type=math]",
      getAttrs: (el: HTMLElement) => ({ indent: indentOf(el), tex: el.getAttribute("data-tex") ?? el.textContent ?? "" }),
    },
  ],
  toDOM: (n) => [
    "div",
    {
      class: "zbe-block zbe-math",
      "data-block-type": "math",
      "data-tex": n.attrs.tex,
      "data-id": n.attrs.id ?? "",
      "data-indent": String(n.attrs.indent),
      style: `--zbe-indent:${n.attrs.indent}`,
    },
    String(n.attrs.tex),
  ],
  leafText: (n) => String(n.attrs.tex ?? ""),
};
nodes.math_inline = {
  group: "inline",
  inline: true,
  atom: true,
  selectable: true,
  draggable: false,
  attrs: { tex: { default: "" } },
  parseDOM: [{ tag: "span[data-math]", getAttrs: (el: HTMLElement) => ({ tex: el.getAttribute("data-tex") ?? el.textContent ?? "" }) }],
  toDOM: (n) => ["span", { class: "zbe-math-inline", "data-math": "", "data-tex": n.attrs.tex }, String(n.attrs.tex)],
  leafText: (n) => String(n.attrs.tex ?? ""),
};

// A mention: an inline reference the app knows how to draw and open (a page,
// a person…). `label` is the name when it was inserted, for readers without the app.
nodes.mention = {
  group: "inline",
  inline: true,
  atom: true,
  selectable: true,
  draggable: false,
  attrs: { kind: { default: "" }, id: { default: "" }, label: { default: "" } },
  parseDOM: [
    {
      tag: "span[data-mention-kind]",
      getAttrs: (el: HTMLElement) => ({
        kind: el.getAttribute("data-mention-kind") ?? "",
        id: el.getAttribute("data-mention-id") ?? "",
        label: el.textContent ?? "",
      }),
    },
  ],
  toDOM: (n) => [
    "span",
    { class: "zbe-mention", "data-mention-kind": n.attrs.kind, "data-mention-id": n.attrs.id },
    String(n.attrs.label || n.attrs.id),
  ],
  leafText: (n) => String(n.attrs.label ?? ""),
};

// Columns: the one place blocks nest. A columns block holds two to four
// columns side by side, and each column is a flat list of blocks, like the
// document. Columns do not go inside columns.
nodes.columns = {
  group: "block",
  content: "column{2,4}",
  isolating: true,
  attrs: baseAttrs,
  parseDOM: [{ tag: "div[data-block-type=columns]", priority: 60, getAttrs: (el: HTMLElement) => ({ indent: indentOf(el) }) }],
  toDOM: (n) => [
    "div",
    {
      class: "zbe-block zbe-columns",
      "data-block-type": "columns",
      "data-id": n.attrs.id ?? "",
      "data-indent": String(n.attrs.indent),
      style: `--zbe-indent:${n.attrs.indent}`,
    },
    0,
  ],
};
nodes.column = {
  content: "inner+",
  isolating: true,
  parseDOM: [{ tag: "div[data-column]" }],
  toDOM: () => ["div", { class: "zbe-column", "data-column": "" }, 0],
};
// Every other block may sit in a column.
for (const [name, spec] of Object.entries(nodes)) {
  if (spec.group === "block" && name !== "columns") spec.group = "block inner";
}

const marks: Record<string, MarkSpec> = {
  bold: {
    parseDOM: [
      { tag: "strong" },
      { tag: "b", getAttrs: (el: HTMLElement) => el.style.fontWeight !== "normal" && null },
      { style: "font-weight", getAttrs: (v: string) => /^(bold(er)?|[6-9]\d{2,})$/.test(v) && null },
    ],
    toDOM: () => ["strong", 0],
  },
  italic: {
    parseDOM: [{ tag: "i" }, { tag: "em" }, { style: "font-style=italic" }],
    toDOM: () => ["em", 0],
  },
  underline: {
    parseDOM: [{ tag: "u" }, { style: "text-decoration=underline" }],
    toDOM: () => ["u", 0],
  },
  strike: {
    parseDOM: [{ tag: "s" }, { tag: "del" }, { style: "text-decoration=line-through" }],
    toDOM: () => ["s", 0],
  },
  inlineCode: {
    parseDOM: [{ tag: "code" }],
    toDOM: () => ["code", { class: "zbe-inline-code" }, 0],
    excludes: "_",
  },
  link: {
    attrs: { href: {} },
    inclusive: false,
    parseDOM: [{ tag: "a[href]", getAttrs: (el: HTMLElement) => ({ href: el.getAttribute("href") }) }],
    toDOM: (m) => ["a", { href: m.attrs.href, rel: "noopener noreferrer nofollow", target: "_blank" }, 0],
  },
};

export const schema = new Schema({ nodes, marks });

export function isTextBlock(node: PMNode): boolean {
  return (TEXT_BLOCKS as readonly string[]).includes(node.type.name);
}
