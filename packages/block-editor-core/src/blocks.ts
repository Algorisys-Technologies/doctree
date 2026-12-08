import type { Command } from "prosemirror-state";
import { insertBlockAfter, insertMediaBlock, setBlockType } from "./commands";
import { schema } from "./schema";
import { insertMathBlock, insertMathInline } from "./math";
import { insertColumns } from "./columns";
import { insertTable } from "./tables";

/**
 * One entry in the slash menu and the "turn into" menu.
 * Apps add their own (page links, databases, embeds) next to these.
 */
export interface BlockItem {
  id: string;
  /** Group heading in the menu, e.g. "Basic", "Media". */
  group: string;
  title: string;
  description?: string;
  /** Short text or emoji shown as the item's icon. */
  icon: string;
  keywords: string[];
  /** Runs after the "/query" text is removed. */
  command: Command;
  /** Whether "turn into" offers it (only text-to-text conversions). */
  turnInto?: boolean;
}

const n = schema.nodes;

export function defaultBlockItems(): BlockItem[] {
  return [
    { id: "paragraph", group: "Basic", title: "Text", icon: "Aa", keywords: ["text", "paragraph", "plain"], command: setBlockType(n.paragraph!), turnInto: true },
    { id: "heading1", group: "Basic", title: "Heading 1", icon: "H1", keywords: ["h1", "heading", "title"], command: setBlockType(n.heading!, { level: 1 }), turnInto: true },
    { id: "heading2", group: "Basic", title: "Heading 2", icon: "H2", keywords: ["h2", "heading", "subtitle"], command: setBlockType(n.heading!, { level: 2 }), turnInto: true },
    { id: "heading3", group: "Basic", title: "Heading 3", icon: "H3", keywords: ["h3", "heading"], command: setBlockType(n.heading!, { level: 3 }), turnInto: true },
    { id: "bullet", group: "Basic", title: "Bulleted list", icon: "•", keywords: ["bullet", "list", "ul", "unordered"], command: setBlockType(n.bullet!), turnInto: true },
    { id: "numbered", group: "Basic", title: "Numbered list", icon: "1.", keywords: ["numbered", "list", "ol", "ordered"], command: setBlockType(n.numbered!), turnInto: true },
    { id: "todo", group: "Basic", title: "To-do list", icon: "☐", keywords: ["todo", "task", "checkbox", "check"], command: setBlockType(n.todo!, { checked: false }), turnInto: true },
    { id: "toggle", group: "Basic", title: "Toggle list", icon: "▸", keywords: ["toggle", "collapse", "details"], command: setBlockType(n.toggle!, { open: true }), turnInto: true },
    { id: "quote", group: "Basic", title: "Quote", icon: "❝", keywords: ["quote", "blockquote", "citation"], command: setBlockType(n.quote!), turnInto: true },
    { id: "callout", group: "Basic", title: "Callout", icon: "💡", keywords: ["callout", "note", "tip", "info"], command: setBlockType(n.callout!), turnInto: true },
    { id: "code", group: "Basic", title: "Code", icon: "</>", keywords: ["code", "snippet", "pre"], command: setBlockType(n.code!), turnInto: true },
    { id: "divider", group: "Basic", title: "Divider", icon: "—", keywords: ["divider", "hr", "line", "separator"], command: insertBlockAfter(n.divider!) },
    { id: "table", group: "Basic", title: "Table", description: "Rows and columns of text", icon: "▦", keywords: ["table", "grid", "rows", "columns", "cells"], command: insertTable },
    { id: "columns2", group: "Basic", title: "2 columns", description: "Two columns of blocks side by side", icon: "◫", keywords: ["columns", "layout", "side", "split", "two"], command: insertColumns(2) },
    { id: "columns3", group: "Basic", title: "3 columns", description: "Three columns of blocks side by side", icon: "⫼", keywords: ["columns", "layout", "side", "split", "three"], command: insertColumns(3) },
    { id: "math", group: "Basic", title: "Equation", description: "A block of math in TeX", icon: "∑", keywords: ["equation", "math", "tex", "latex", "formula", "katex"], command: insertMathBlock },
    { id: "math-inline", group: "Basic", title: "Inline equation", description: "Math inside the text", icon: "√", keywords: ["inline", "equation", "math", "tex", "latex"], command: insertMathInline },
    { id: "image", group: "Media", title: "Image", icon: "🖼", keywords: ["image", "picture", "photo", "upload", "img"], command: insertMediaBlock(n.image!) },
    { id: "file", group: "Media", title: "File", description: "Attach a file to download", icon: "📎", keywords: ["file", "attachment", "attach", "upload", "pdf", "document"], command: insertMediaBlock(n.file!) },
  ];
}

/** Items matching a query: by title, then keywords; prefix matches first. */
export function filterBlockItems(items: BlockItem[], query: string): BlockItem[] {
  const q = query.trim().toLowerCase();
  if (!q) return items;
  const scored: Array<[number, BlockItem]> = [];
  for (const item of items) {
    const title = item.title.toLowerCase();
    let score = -1;
    if (title.startsWith(q)) score = 0;
    else if (item.keywords.some((k) => k.startsWith(q))) score = 1;
    else if (title.includes(q) || item.keywords.some((k) => k.includes(q))) score = 2;
    if (score >= 0) scored.push([score, item]);
  }
  return scored.sort((a, b) => a[0] - b[0]).map(([, item]) => item);
}
