import type { Mark, Node as PMNode } from "prosemirror-model";
import { MAX_INDENT, schema } from "./schema";

/**
 * Markdown in and out of the block editor's documents.
 *
 * Blocks are flat with an `indent`, so nesting is written as two spaces per
 * level. Some blocks have no Markdown form and come back as their nearest
 * kind: a toggle is written as a bullet, a callout as a quote that starts
 * with its icon (and a quote that starts with an emoji is read as a callout),
 * underline as `<u>…</u>`. Embeds are written by the caller, or left out.
 * A mention is a link to `kind:id` (`[Plans](page:…)`); reading takes such
 * links back as mentions for the kinds the caller names.
 */

export interface ToMarkdownOptions {
  /** Markdown for an embed block (e.g. a table for a database), or "" to leave it out. */
  embed?(attrs: { kind: string; ref: string }): string;
  /** Where an image's picture is for readers of the Markdown (e.g. a data: URL for a stored file). */
  imageSrc?(src: string): string;
  /** Markdown for a mention. Default: a link to `kind:id` with its label. */
  mention?(attrs: { kind: string; id: string; label: string }): string;
}

export interface FromMarkdownOptions {
  /** Links to `kind:id` for these kinds are read as mentions. */
  mentionKinds?: string[];
}

const LIST_TYPES = new Set(["bullet", "numbered", "todo", "toggle"]);

export function toMarkdown(doc: PMNode, opts: ToMarkdownOptions = {}): string {
  const out: string[] = [];
  let prev: PMNode | null = null;
  // Per indent level: the last block's type there, and the running number of a numbered list.
  let lastAt: string[] = [];
  const counters: number[] = [];
  const blocks = readingOrder(doc);
  blocks.forEach((block) => {
    const indent = Math.min(Number(block.attrs.indent ?? 0), MAX_INDENT);
    const pad = "  ".repeat(indent);
    const type = block.type.name;
    if (type === "numbered") counters[indent] = lastAt[indent] === "numbered" ? (counters[indent] ?? 0) + 1 : 1;
    lastAt = lastAt.slice(0, indent);
    lastAt[indent] = type;
    const text = inlineMarkdown(block, opts);
    let md: string;
    switch (type) {
      case "heading":
        md = `${"#".repeat(Math.min(Math.max(Number(block.attrs.level) || 1, 1), 3))} ${text}`;
        break;
      case "bullet":
      case "toggle":
        md = `- ${text}`;
        break;
      case "numbered":
        md = `${counters[indent]}. ${text}`;
        break;
      case "todo":
        md = `- [${block.attrs.checked ? "x" : " "}] ${text}`;
        break;
      case "quote":
        md = `> ${text}`;
        break;
      case "callout":
        md = `> ${block.attrs.icon || "💡"} ${text}`;
        break;
      case "code": {
        const body = block.textContent;
        const fence = "`".repeat(Math.max(3, longestRun(body, "`") + 1));
        md = [`${fence}${block.attrs.language ?? ""}`, ...body.split("\n"), fence].join("\n");
        break;
      }
      case "divider":
        md = "---";
        break;
      case "image":
        md = block.attrs.src
          ? `![${escapeText(String(block.attrs.alt ?? ""))}](${linkTarget(opts.imageSrc?.(String(block.attrs.src)) ?? String(block.attrs.src))})`
          : "";
        break;
      case "file":
        // A stored file means nothing outside the app: its name stands in.
        md = block.attrs.name ? `📎 ${escapeText(String(block.attrs.name))}` : "";
        break;
      case "table":
        md = tableMarkdown(block, opts);
        break;
      case "math": {
        const tex = String(block.attrs.tex ?? "").trim();
        md = tex ? `$$\n${tex}\n$$` : "";
        break;
      }
      case "embed":
        md =
          block.attrs.kind === "toc"
            ? tocMarkdown(blocks, opts)
            : WEB_EMBEDS.has(String(block.attrs.kind))
              ? webLink(String(block.attrs.ref))
              : (opts.embed?.({ kind: String(block.attrs.kind), ref: String(block.attrs.ref) }) ?? "");
        break;
      default:
        md = text;
    }
    if (md === "" && type !== "paragraph") return;
    const lines = md.split("\n").map((l) => (l ? pad + l : l));
    // List items of a run sit together; everything else is set apart by a blank line.
    const tight = prev && LIST_TYPES.has(type) && LIST_TYPES.has(prev.type.name);
    if (prev && !tight) out.push("");
    if (type === "paragraph" && text === "") {
      // An empty paragraph is spacing: nothing to write, beyond the blank line.
      prev = block;
      return;
    }
    out.push(...lines);
    prev = block;
  });
  // Collapse runs of blank lines that empty paragraphs leave.
  return (
    out
      .join("\n")
      .replace(/\n{3,}/g, "\n\n")
      .trim() + "\n"
  );
}

/**
 * A table of contents: the headings, as a list nested by level (sub-headings
 * under the heading before them).
 */
function tocMarkdown(blocks: PMNode[], opts: ToMarkdownOptions): string {
  const lines: string[] = [];
  let top = 3;
  const headings = blocks.filter((b) => b.type.name === "heading" && b.textContent.trim());
  for (const h of headings) top = Math.min(top, headingLevel(h));
  for (const h of headings) lines.push(`${"  ".repeat(headingLevel(h) - top)}- ${inlineMarkdown(h, opts)}`);
  return lines.join("\n");
}

/** Bookmarks and embedded web pages: their address, as a link. */
const WEB_EMBEDS = new Set(["bookmark", "web"]);
const webLink = (url: string) => (/^https?:\/\//i.test(url) ? `[${escapeText(url)}](${linkTarget(url)})` : "");

const headingLevel = (h: PMNode) => Math.min(Math.max(Number(h.attrs.level) || 1, 1), 3);

/**
 * The document's blocks in reading order. Markdown has no columns: the blocks
 * of each column follow one another, at the columns block's indent.
 */
function readingOrder(doc: PMNode): PMNode[] {
  const out: PMNode[] = [];
  doc.forEach((block) => {
    if (block.type.name !== "columns") return void out.push(block);
    const shift = Number(block.attrs.indent ?? 0);
    block.forEach((column) =>
      column.forEach((b) => out.push(shift ? b.type.create({ ...b.attrs, indent: Number(b.attrs.indent ?? 0) + shift }, b.content, b.marks) : b)),
    );
  });
  return out;
}

/** A table as a GFM table. Markdown tables always have a header row: without one, the header cells are left empty. */
function tableMarkdown(table: PMNode, opts: ToMarkdownOptions): string {
  const rows: string[][] = [];
  table.forEach((row) => {
    const cells: string[] = [];
    row.forEach((cell) => cells.push(inlineMarkdown(cell, opts).replace(/<br>/g, " ").replace(/\|/g, "\\|")));
    rows.push(cells);
  });
  const cols = Math.max(1, ...rows.map((r) => r.length));
  const line = (cells: string[]) => `| ${Array.from({ length: cols }, (_, i) => cells[i] ?? "").join(" | ")} |`;
  const head = table.attrs.header ? rows.shift()! : [];
  return [line(head), `|${" --- |".repeat(cols)}`, ...rows.map(line)].join("\n");
}

/** The cells of a Markdown table row: split on unescaped pipes, outer pipes optional. */
function tableCells(line: string): string[] {
  let body = line.trim();
  if (body.startsWith("|")) body = body.slice(1);
  if (body.endsWith("|") && !body.endsWith("\\|")) body = body.slice(0, -1);
  const cells: string[] = [];
  let cur = "";
  for (let i = 0; i < body.length; i++) {
    const c = body[i]!;
    if (c === "\\" && body[i + 1] === "|") {
      cur += "|";
      i++;
    } else if (c === "|") {
      cells.push(cur.trim());
      cur = "";
    } else cur += c;
  }
  cells.push(cur.trim());
  return cells;
}

const TABLE_RULE = /^\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?$/;

function longestRun(s: string, ch: string): number {
  let best = 0;
  let run = 0;
  for (const c of s) {
    run = c === ch ? run + 1 : 0;
    best = Math.max(best, run);
  }
  return best;
}

function linkTarget(url: string): string {
  return /[\s()<>]/.test(url) ? `<${url.replace(/>/g, "%3E")}>` : url;
}

function escapeText(s: string): string {
  return s.replace(/([\\`*_[\]~<])/g, "\\$1");
}

/** Characters that would start a block at the beginning of a line. */
function escapeLineStart(s: string): string {
  return s.replace(/^(\s*)(#{1,6}\s|>|[-+]\s|\d+[.)]\s|---|```)/, (_m, sp: string, tok: string) => `${sp}\\${tok}`);
}

/** Order in which marks open (outermost first), so nesting comes out the same each time. */
const MARK_ORDER = ["link", "bold", "italic", "strike", "underline"];
const OPEN: Record<string, (m: Mark) => string> = {
  link: () => "[",
  bold: () => "**",
  italic: () => "_",
  strike: () => "~~",
  underline: () => "<u>",
};
const CLOSE: Record<string, (m: Mark) => string> = {
  link: (m) => `](${linkTarget(String(m.attrs.href))})`,
  bold: () => "**",
  italic: () => "_",
  strike: () => "~~",
  underline: () => "</u>",
};

function inlineMarkdown(block: PMNode, opts: ToMarkdownOptions = {}): string {
  let s = "";
  const active: Mark[] = [];
  let pendingSpace = "";
  const sorted = (marks: readonly Mark[]) =>
    marks.filter((m) => MARK_ORDER.includes(m.type.name)).sort((a, b) => MARK_ORDER.indexOf(a.type.name) - MARK_ORDER.indexOf(b.type.name));
  const closeFrom = (i: number) => {
    while (active.length > i) {
      const m = active.pop()!;
      s += CLOSE[m.type.name]?.(m) ?? "";
    }
  };
  block.forEach((node) => {
    if (node.type.name === "math_inline") {
      const tex = String(node.attrs.tex ?? "").trim();
      closeFrom(0);
      s += pendingSpace;
      pendingSpace = "";
      if (tex) s += `$${tex}$`;
      return;
    }
    if (node.type.name === "mention") {
      const a = node.attrs as { kind: string; id: string; label: string };
      closeFrom(0);
      s += pendingSpace;
      pendingSpace = "";
      s += opts.mention ? opts.mention(a) : `[${escapeText(a.label || a.id)}](${linkTarget(`${a.kind}:${a.id}`)})`;
      return;
    }
    if (!node.isText) return;
    const raw = node.text ?? "";
    const code = node.marks.find((m) => m.type.name === "inlineCode");
    const core = raw.trim();
    if (!core) {
      pendingSpace += raw;
      return;
    }
    const lead = raw.slice(0, raw.indexOf(core));
    const trail = raw.slice(raw.indexOf(core) + core.length);
    const want = sorted(node.marks);
    // Keep the marks both have, in order; close the rest.
    let keep = 0;
    while (keep < active.length && keep < want.length && active[keep]!.eq(want[keep]!)) keep++;
    closeFrom(keep);
    s += pendingSpace;
    pendingSpace = "";
    if (want.length > keep) {
      s += lead;
      for (const m of want.slice(keep)) {
        s += OPEN[m.type.name]?.(m) ?? "";
        active.push(m);
      }
    } else s += lead;
    if (code) {
      const ticks = "`".repeat(longestRun(core, "`") + 1);
      const pad = core.startsWith("`") || core.endsWith("`") ? " " : "";
      s += `${ticks}${pad}${core}${pad}${ticks}`;
    } else s += escapeText(core);
    pendingSpace = trail;
  });
  closeFrom(0);
  s += pendingSpace;
  // A line break inside a block (Shift+Enter).
  return escapeLineStart(s.replace(/\n/g, "<br>"));
}

// ---- reading -------------------------------------------------------------

type Block = { type: string; attrs: Record<string, unknown>; text?: string; code?: string; rows?: string[][] };

/** Read Markdown into a document of the editor's schema. Block ids are left for the editor to assign. */
export function fromMarkdown(markdown: string, opts: FromMarkdownOptions = {}): PMNode {
  mentionKinds = opts.mentionKinds ?? [];
  try {
    return readMarkdown(markdown);
  } finally {
    mentionKinds = [];
  }
}

/** The kinds `fromMarkdown` reads as mentions, for the call in progress. */
let mentionKinds: string[] = [];

function readMarkdown(markdown: string): PMNode {
  const lines = markdown.replace(/\r\n?/g, "\n").split("\n");
  const blocks: Block[] = [];
  // Leading-space widths of the nesting levels seen so far.
  let levels: number[] = [0];
  const levelOf = (spaces: number): number => {
    while (levels.length > 1 && levels[levels.length - 1]! > spaces) levels.pop();
    if (levels[levels.length - 1]! < spaces) levels.push(spaces);
    return Math.min(levels.length - 1, MAX_INDENT);
  };
  let para: string[] = [];
  let paraIndent = 0;
  const flush = () => {
    if (para.length) blocks.push({ type: "paragraph", attrs: { indent: paraIndent }, text: para.join(" ").replace(/\u0000$/, "") });
    para = [];
  };

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i]!;
    if (!line.trim()) {
      flush();
      continue;
    }
    const spaces = line.match(/^[ \t]*/)![0].replace(/\t/g, "    ").length;
    const body = line.trim();
    if (spaces === 0) levels = [0];

    // Fenced code: everything up to the closing fence, as it is.
    const fence = body.match(/^(`{3,}|~{3,})\s*([\w+#.-]*)/);
    if (fence) {
      flush();
      const indent = levelOf(spaces);
      const code: string[] = [];
      for (i++; i < lines.length; i++) {
        const l = lines[i]!;
        if (l.trim().startsWith(fence[1]!) && l.trim().replace(/[`~]/g, "") === "") break;
        code.push(l.slice(Math.min(spaces, l.match(/^ */)![0].length)));
      }
      blocks.push({ type: "code", attrs: { indent, language: fence[2] ?? "" }, code: code.join("\n") });
      continue;
    }
    // A table: a row of cells, then a rule of dashes, then more rows.
    if (
      body.includes("|") &&
      i + 1 < lines.length &&
      TABLE_RULE.test(lines[i + 1]!.trim()) &&
      tableCells(lines[i + 1]!).length === tableCells(body).length
    ) {
      flush();
      const indent = levelOf(spaces);
      const head = tableCells(body);
      const rows = [head];
      // Rows run to a blank line or the start of another kind of block.
      for (i += 2; i < lines.length && lines[i]!.trim() && !/^(#{1,6}\s|>|```|~~~|[-*+]\s|\d{1,9}[.)]\s)/.test(lines[i]!.trim()); i++) {
        rows.push(tableCells(lines[i]!));
      }
      i--;
      const header = head.some((c) => c !== "");
      blocks.push({ type: "table", attrs: { indent, header }, rows: header ? rows : rows.slice(1).length ? rows.slice(1) : rows });
      continue;
    }
    // A block equation: "$$ … $$" on one line, or between "$$" lines.
    const oneLine = body.match(/^\$\$(.+)\$\$$/);
    if (oneLine || body === "$$") {
      flush();
      const indent = levelOf(spaces);
      let tex = oneLine?.[1] ?? "";
      if (!oneLine) {
        const lines2: string[] = [];
        for (i++; i < lines.length && lines[i]!.trim() !== "$$"; i++) lines2.push(lines[i]!.trim());
        tex = lines2.join("\n");
      }
      blocks.push({ type: "math", attrs: { indent, tex: tex.trim() } });
      continue;
    }
    let m: RegExpMatchArray | null;
    if ((m = body.match(/^(#{1,6})\s+(.*?)\s*#*$/))) {
      flush();
      blocks.push({ type: "heading", attrs: { indent: levelOf(spaces), level: Math.min(m[1]!.length, 3) }, text: m[2] });
    } else if (/^([-*_])(\s*\1){2,}$/.test(body)) {
      flush();
      blocks.push({ type: "divider", attrs: { indent: levelOf(spaces) } });
    } else if ((m = body.match(/^[-*+]\s+\[([ xX])\](?:\s+(.*))?$/))) {
      flush();
      blocks.push({ type: "todo", attrs: { indent: levelOf(spaces), checked: m[1] !== " " }, text: m[2] ?? "" });
    } else if ((m = body.match(/^[-*+](?:\s+(.*))?$/))) {
      flush();
      blocks.push({ type: "bullet", attrs: { indent: levelOf(spaces) }, text: m[1] ?? "" });
    } else if ((m = body.match(/^\d{1,9}[.)](?:\s+(.*))?$/))) {
      flush();
      blocks.push({ type: "numbered", attrs: { indent: levelOf(spaces) }, text: m[1] ?? "" });
    } else if (body.startsWith(">")) {
      flush();
      // A quote runs over the lines that follow it with ">".
      const parts = [body.replace(/^>\s?/, "")];
      while (i + 1 < lines.length && lines[i + 1]!.trim().startsWith(">")) parts.push(lines[++i]!.trim().replace(/^>\s?/, ""));
      const text = parts.filter((p) => p !== "").join(" ");
      const callout = text.match(/^(\p{Extended_Pictographic}️?)\s+(.*)$/u);
      const indent = levelOf(spaces);
      if (callout) blocks.push({ type: "callout", attrs: { indent, icon: callout[1] }, text: callout[2] });
      else blocks.push({ type: "quote", attrs: { indent }, text });
    } else if ((m = body.match(/^!\[([^\]]*)\]\(<?([^)\s>]+)>?(?:\s+"[^"]*")?\)$/))) {
      flush();
      blocks.push({ type: "image", attrs: { indent: levelOf(spaces), src: m[2], alt: m[1] } });
    } else {
      if (!para.length) paraIndent = levelOf(spaces);
      // A line that ends with a backslash or two spaces breaks the line, not the paragraph.
      const last = para.length - 1;
      if (last >= 0 && para[last]!.endsWith("\u0000")) para[last] = para[last]!.slice(0, -1) + "\n" + body;
      else if (last >= 0) para[last] += " " + body;
      else para.push(body);
      if (/(\\| {2,})$/.test(line)) para[para.length - 1] = para[para.length - 1]!.replace(/\\$/, "") + "\u0000";
    }
  }
  flush();
  const nodes = blocks.map((b) => {
    const type = schema.nodes[b.type]!;
    if (b.rows) {
      const cols = Math.max(1, ...b.rows.map((r) => r.length));
      return type.create(
        b.attrs,
        b.rows.map((r) =>
          schema.nodes.table_row!.create(
            null,
            Array.from({ length: cols }, (_, c) => schema.nodes.table_cell!.create(null, r[c] ? parseInline(r[c]!) : null)),
          ),
        ),
      );
    }
    if (b.code !== undefined) return type.create(b.attrs, b.code ? schema.text(b.code) : null);
    return type.create(b.attrs, b.text !== undefined ? parseInline(b.text) : null);
  });
  if (!nodes.length) nodes.push(schema.nodes.paragraph!.create());
  return schema.nodes.doc!.create(null, nodes);
}

/** Inline Markdown: emphasis, strike, code, links, `<u>` and escapes. Not every corner of CommonMark. */
export function parseInline(src: string, marks: readonly Mark[] = []): PMNode[] {
  const out: PMNode[] = [];
  let text = "";
  const push = () => {
    if (text) out.push(schema.text(text, marks));
    text = "";
  };
  const isWord = (c: string | undefined) => !!c && /[\p{L}\p{N}]/u.test(c);
  const withMark = (name: string, attrs?: Record<string, unknown>) => {
    const mark = schema.marks[name]!.create(attrs);
    return mark.addToSet(marks);
  };
  let i = 0;
  while (i < src.length) {
    const c = src[i];
    const rest = src.slice(i);
    if (c === "\\" && i + 1 < src.length && /[!-/:-@[-`{-~]/.test(src[i + 1]!)) {
      text += src[i + 1]!;
      i += 2;
      continue;
    }
    if (c === "`") {
      const ticks = rest.match(/^`+/)![0];
      const end = src.indexOf(ticks, i + ticks.length);
      if (end > 0) {
        push();
        let code = src.slice(i + ticks.length, end);
        if (code.startsWith(" ") && code.endsWith(" ") && code.trim()) code = code.slice(1, -1);
        if (code) out.push(schema.text(code, [schema.marks.inlineCode!.create()]));
        i = end + ticks.length;
        continue;
      }
    }
    let m: RegExpMatchArray | null;
    // Inline math, as Pandoc reads it: "$" then TeX not starting or ending with a space,
    // then "$" not followed by a digit. So "$5 to $10" stays text.
    if (c === "$" && !isWord(src[i - 1]) && (m = rest.match(/^\$([^\s$](?:[^$]*?[^\s$\\])?)\$(?!\d)/))) {
      push();
      out.push(schema.nodes.math_inline!.create({ tex: m[1] }));
      i += m[0].length;
      continue;
    }
    if (c === "<" && (m = rest.match(/^<br\s*\/?>/i))) {
      text += "\n";
      i += m[0].length;
      continue;
    }
    if (c === "<" && (m = rest.match(/^<u>([\s\S]*?)<\/u>/))) {
      push();
      out.push(...parseInline(m[1]!, withMark("underline")));
      i += m[0].length;
      continue;
    }
    if (c === "<" && (m = rest.match(/^<(https?:\/\/[^\s>]+)>/))) {
      push();
      out.push(schema.text(m[1]!, withMark("link", { href: m[1] })));
      i += m[0].length;
      continue;
    }
    if (c === "[") {
      const close = matchingBracket(src, i);
      if (close > 0 && (m = src.slice(close + 1).match(/^\(<?([^)\s>]*)>?(?:\s+"[^"]*")?\)/))) {
        push();
        const mention = /^([a-z][a-z0-9-]*):([\w-]+)$/.exec(m[1]!);
        if (mention && mentionKinds.includes(mention[1]!)) {
          const label = parseInline(src.slice(i + 1, close)).map((n) => n.textContent).join("");
          out.push(schema.nodes.mention!.create({ kind: mention[1], id: mention[2], label }));
          i = close + 1 + m[0].length;
          continue;
        }
        out.push(...parseInline(src.slice(i + 1, close), withMark("link", { href: m[1] })));
        i = close + 1 + m[0].length;
        continue;
      }
    }
    if (c === "!" && src[i + 1] === "[" && (m = rest.match(/^!\[([^\]]*)\]\(([^)]*)\)/))) {
      // An image inside text: keep its description.
      text += m[1];
      i += m[0].length;
      continue;
    }
    const delim = rest.startsWith("**")
      ? "**"
      : rest.startsWith("__")
        ? "__"
        : rest.startsWith("~~")
          ? "~~"
          : c === "*" || c === "_"
            ? c
            : "";
    if (delim && !/\s/.test(src[i + delim.length] ?? " ")) {
      // `_` only counts at word edges, so snake_case stays as it is.
      const underscore = delim[0] === "_";
      if (!(underscore && isWord(src[i - 1]))) {
        let end = i + delim.length;
        for (;;) {
          end = src.indexOf(delim, end);
          if (end < 0) break;
          const ok =
            !/\s/.test(src[end - 1] ?? "") &&
            src[end - 1] !== "\\" &&
            !(underscore && isWord(src[end + delim.length])) &&
            // A single `*` must not be half of a `**`.
            !(delim.length === 1 && (src[end + 1] === delim || src[end - 1] === delim));
          if (ok && end > i + delim.length) break;
          end += 1;
        }
        if (end > 0) {
          push();
          const name = delim === "~~" ? "strike" : delim.length === 2 ? "bold" : "italic";
          out.push(...parseInline(src.slice(i + delim.length, end), withMark(name)));
          i = end + delim.length;
          continue;
        }
      }
    }
    text += c;
    i++;
  }
  push();
  return out;
}

function matchingBracket(s: string, open: number): number {
  let depth = 0;
  for (let i = open; i < s.length; i++) {
    if (s[i] === "\\") {
      i++;
      continue;
    }
    if (s[i] === "[") depth++;
    else if (s[i] === "]" && --depth === 0) return i;
  }
  return -1;
}
