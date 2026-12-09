/**
 * Notion's "Markdown & CSV" export, read into a plan of pages and databases.
 *
 * In the export, a page is `Name <id>.md`, and the pages inside it are in a
 * folder of the same name. A database is `Name <id>.csv` (or `_all.csv`, with
 * every row), and its rows' pages are in its folder. Links and pictures are
 * paths relative to the page. This part only plans: what to make, where, and
 * the Markdown with links turned into page mentions.
 */

export interface NotionPage {
  /** The page's path in the export (its .md or .csv). */
  path: string;
  name: string;
  kind: "document" | "database";
  /** The path of the page it goes in; null: at the top. */
  parent: string | null;
  /** A document's Markdown (its title line taken off). */
  markdown?: string;
  /** A database's rows, as CSV. */
  csv?: string;
  /** A database's row pages: row name → Markdown of its body. */
  rows?: Map<string, string>;
}

const ID_SUFFIX = /\s+[0-9a-f]{32}$/i;
const ext = (p: string) => p.match(/\.([a-z0-9]+)$/i)?.[1]?.toLowerCase() ?? "";
const stem = (p: string) => p.replace(/\.[a-z0-9]+$/i, "");
const dirOf = (p: string) => (p.includes("/") ? p.slice(0, p.lastIndexOf("/")) : "");
const baseOf = (p: string) => p.slice(p.lastIndexOf("/") + 1);

/** A page's name from its file name: Notion adds a space and the page id. */
export function notionName(path: string): string {
  return stem(baseOf(path)).replace(/_all$/, "").replace(ID_SUFFIX, "").trim() || "Untitled";
}

/** `to`, a link written in the page at `from`, as a path in the export (or null for web links). */
export function resolvePath(from: string, to: string): string | null {
  if (/^[a-z][a-z0-9+.-]*:/i.test(to) || to.startsWith("#") || to.startsWith("/")) return null;
  let target: string;
  try {
    target = decodeURIComponent(to.split("#")[0]!.split("?")[0]!);
  } catch {
    target = to;
  }
  const parts = dirOf(from) ? dirOf(from).split("/") : [];
  for (const seg of target.split("/")) {
    if (seg === "..") parts.pop();
    else if (seg && seg !== ".") parts.push(seg);
  }
  return parts.join("/");
}

/** Take off a `# Title` first line; returns the title (if any) and the rest. */
function splitTitle(md: string): { title?: string; body: string } {
  const m = /^﻿?#\s+(.+?)\s*(?:\r?\n|$)/.exec(md);
  return m ? { title: m[1], body: md.slice(m[0].length).replace(/^\s*\n/, "") } : { body: md };
}

/** A row page starts with its properties ("Status: Done" lines): the CSV has those. */
function dropProperties(body: string): string {
  const lines = body.split(/\r?\n/);
  let i = 0;
  while (i < lines.length && /^[^\s:#>*\-|`[][^:\n]{0,80}:\s/.test(lines[i]!)) i++;
  if (i === 0) return body;
  return lines.slice(i).join("\n").replace(/^\s*\n/, "");
}

/**
 * The pages to make from an export: `texts` has each .md and .csv file's
 * text, by path. Parents come before what is inside them.
 */
export function planNotion(texts: Map<string, string>): NotionPage[] {
  const paths = [...texts.keys()].map((p) => p.replace(/\\/g, "/"));
  // Databases by the path of their folder ("a/Tasks <id>"); `_all.csv` wins over the plain one.
  const databases = new Map<string, string>();
  for (const p of paths.filter((p) => ext(p) === "csv")) {
    const key = stem(p).replace(/_all$/, "");
    if (!databases.has(key) || /_all\.csv$/i.test(p)) databases.set(key, p);
  }
  const documents = new Map<string, string>(); // folder path → .md path
  for (const p of paths.filter((p) => ext(p) === "md")) documents.set(stem(p), p);

  const pages = new Map<string, NotionPage>();
  // The page a path sits in: the nearest folder that is a page's or a database's.
  const owner = (p: string): { page: string | null; database: string | null } => {
    for (let d = dirOf(p); d; d = dirOf(d)) {
      if (databases.has(d)) return { page: databases.get(d)!, database: databases.get(d)! };
      if (documents.has(d)) return { page: documents.get(d)!, database: null };
    }
    return { page: null, database: null };
  };

  for (const [key, p] of databases) {
    pages.set(p, { path: p, name: notionName(key), kind: "database", parent: owner(p).page, csv: texts.get(p) ?? "", rows: new Map() });
  }
  for (const p of documents.values()) {
    const { title, body } = splitTitle(texts.get(p) ?? "");
    const where = owner(p);
    // A row's page: its body goes to the row (only directly in the database's folder).
    if (where.database && dirOf(p) === stem(where.database).replace(/_all$/, "")) {
      pages.get(where.database)!.rows!.set(title ?? notionName(p), dropProperties(body));
      continue;
    }
    pages.set(p, { path: p, name: title?.trim() || notionName(p), kind: "document", parent: where.page, markdown: body });
  }
  // Parents first.
  const out: NotionPage[] = [];
  const seen = new Set<string>();
  const visit = (page: NotionPage) => {
    if (seen.has(page.path)) return;
    seen.add(page.path);
    // A page inside a row's page goes in the database (rows are not pages here).
    let parentPath = page.parent;
    while (parentPath && !pages.has(parentPath)) parentPath = owner(parentPath).page;
    page.parent = parentPath;
    if (parentPath) visit(pages.get(parentPath)!);
    out.push(page);
  };
  [...pages.values()].sort((a, b) => a.path.localeCompare(b.path)).forEach(visit);
  return out;
}

/**
 * A page's Markdown with its links to other imported pages as page mentions
 * (`[name](page:<id>)`), and its pictures in the export as `notion-file:<n>`
 * (`pictures[n]` is the picture's path). `ids` maps export paths to new ids.
 */
export function rewriteLinks(
  from: string,
  markdown: string,
  ids: Map<string, string>,
  exists: (path: string) => boolean,
  pictures: string[],
): string {
  const find = (target: string): string | undefined => {
    if (ids.has(target)) return ids.get(target);
    // A link to a database may name either of its CSV files.
    if (ext(target) === "csv") return ids.get(stem(target).replace(/_all$/, "") + "_all.csv") ?? ids.get(stem(target).replace(/_all$/, "") + ".csv");
    return undefined;
  };
  // ![alt](src) and [text](href); hrefs may be <wrapped> and have spaces then.
  return markdown.replace(/(!?)\[((?:[^\]\\]|\\.)*)\]\((<[^>]*>|[^)\s]*)(\s+"[^"]*")?\)/g, (all, bang: string, text: string, href: string) => {
    const raw = href.startsWith("<") ? href.slice(1, -1) : href;
    const path = resolvePath(from, raw);
    if (path === null) return all;
    if (bang) {
      if (!exists(path)) return all;
      let n = pictures.indexOf(path);
      if (n < 0) n = pictures.push(path) - 1;
      return `![${text}](notion-file:${n})`;
    }
    const id = find(path);
    return id ? `[${text}](page:${id})` : all;
  });
}
