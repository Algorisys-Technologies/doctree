import { fromMarkdown, schema } from "@doctree/block-editor-core";
import { CollabKind, parseCsv, rowBodyId } from "@doctree/model";
import type { Node as PMNode } from "prosemirror-model";
import { prosemirrorToYXmlFragment } from "y-prosemirror";
import { importAsDatabase } from "./database/csv";
import { newPage, storePictures } from "./markdown";
import { planNotion, rewriteLinks } from "./notion";
import { contentOf, type Workspace } from "./workspace";
import { readZipDeep, type ZipEntry } from "./zip";

const PICTURE = /\.(png|jpe?g|gif|webp|avif|svg|bmp)$/i;
const TYPES: Record<string, string> = { png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif", webp: "image/webp", avif: "image/avif", svg: "image/svg+xml", bmp: "image/bmp" };

export interface NotionImport {
  /** The first page made at the top. */
  first?: string;
  pages: number;
  databases: number;
  rows: number;
  /** Pictures the pages show that could not be stored. */
  missing: number;
}

/** Paragraphs that only link to a page inside this one become that page's block, as in Notion. */
function childBlocks(doc: PMNode, children: Set<string>): PMNode {
  const blocks: PMNode[] = [];
  doc.forEach((b) => {
    const only = b.childCount === 1 ? b.firstChild : null;
    if (b.type.name === "paragraph" && only?.type.name === "mention" && only.attrs.kind === "page" && children.has(String(only.attrs.id))) {
      blocks.push(schema.nodes.embed!.create({ kind: "page", ref: only.attrs.id, indent: b.attrs.indent }));
    } else blocks.push(b);
  });
  return schema.nodes.doc!.create(null, blocks.length ? blocks : [schema.nodes.paragraph!.create()]);
}

/**
 * Import a Notion export (Markdown & CSV, as a .zip) under `parentId`:
 * pages with their pictures and the links between them, and databases with
 * their rows and the rows' pages.
 */
export async function importNotion(ws: Workspace, parentId: string, file: File, progress?: (done: number, of: number) => void): Promise<NotionImport> {
  const entries = await readZipDeep(new Uint8Array(await file.arrayBuffer()));
  const byPath = new Map<string, ZipEntry>(entries.map((e) => [e.path, e]));
  const decoder = new TextDecoder();
  const texts = new Map<string, string>();
  for (const e of entries) if (/\.(md|csv)$/i.test(e.path)) texts.set(e.path, decoder.decode(await e.read()));
  const plan = planNotion(texts);
  if (!plan.length) throw new Error(`${file.name} has no pages: export from Notion as "Markdown & CSV".`);

  const ids = new Map(plan.map((p) => [p.path, crypto.randomUUID()]));
  const children = new Map<string, Set<string>>();
  for (const p of plan) if (p.parent) (children.get(p.parent) ?? children.set(p.parent, new Set()).get(p.parent)!).add(ids.get(p.path)!);
  const exists = (path: string) => PICTURE.test(path) && byPath.has(path);

  // A page's Markdown as a doc: links to imported pages as mentions, pictures stored.
  const result: NotionImport = { pages: 0, databases: 0, rows: 0, missing: 0 };
  const toDoc = async (path: string, markdown: string, kids: Set<string>): Promise<PMNode> => {
    const pictures: string[] = [];
    const md = rewriteLinks(path, markdown, ids, exists, pictures);
    const files = new Map<string, File>();
    for (const [n, p] of pictures.entries()) {
      try {
        const bytes = await byPath.get(p)!.read();
        const type = TYPES[p.split(".").pop()!.toLowerCase()] ?? "application/octet-stream";
        files.set(`notion-file:${n}`, new File([bytes as BlobPart], p.split("/").pop()!, { type }));
      } catch {
        result.missing++;
      }
    }
    return storePictures(ws, childBlocks(fromMarkdown(md, { mentionKinds: ["page"] }), kids), files);
  };

  let done = 0;
  for (const page of plan) {
    const id = ids.get(page.path)!;
    const parent = page.parent ? ids.get(page.parent)! : parentId;
    if (page.kind === "document") {
      await newPage(ws, parent, { id, name: page.name }, await toDoc(page.path, page.markdown ?? "", children.get(page.path) ?? new Set()));
      result.pages++;
    } else {
      const table = parseCsv(page.csv ?? "");
      if (!table.length) table.push(["Name"]);
      const made = await importAsDatabase(ws, parent, { name: page.name }, table, { id, name: page.name });
      result.databases++;
      result.rows += made.rows;
      // Rows' pages: their bodies, matched by the row's name.
      for (const [i, rowId] of made.rowIds.entries()) {
        const body = page.rows?.get(made.titles[i] ?? "");
        if (!body?.trim()) continue;
        const doc = await toDoc(page.path.replace(/(_all)?\.csv$/i, "/row.md"), body, new Set());
        const h = ws.openCollab(await rowBodyId(rowId), CollabKind.Document, { fresh: true });
        try {
          await h.ready;
          prosemirrorToYXmlFragment(doc, contentOf(h.doc));
        } finally {
          await h.destroy();
        }
      }
    }
    if (!page.parent) result.first ??= id;
    progress?.(++done, plan.length);
  }
  return result;
}
