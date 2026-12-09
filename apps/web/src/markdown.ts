import { fromMarkdown, schema, toMarkdown } from "@doctree/block-editor-core";
import { CollabKind, cellText } from "@doctree/model";
import type { Node as PMNode } from "prosemirror-model";
import { createRoot } from "solid-js";
import { prosemirrorToYXmlFragment, yXmlFragmentToProseMirrorRootNode } from "y-prosemirror";
import { viewRows } from "./database/Grid";
import { rowTitle } from "./database/relation";
import { useDatabase } from "./database/useDatabase";
import { FILE_SCHEME } from "./files";
import { contentOf, type Workspace } from "./workspace";

// ---- export --------------------------------------------------------------

/** A synced block's content as Markdown (what is inside it is not followed further). */
async function syncedMarkdown(ws: Workspace, id: string): Promise<string> {
  const h = ws.openCollab(id, CollabKind.Block);
  try {
    await h.ready;
    return toMarkdown(yXmlFragmentToProseMirrorRootNode(contentOf(h.doc), schema)).trimEnd();
  } finally {
    void h.destroy();
  }
}

/** A page as Markdown: its title, then its content. Databases become tables; pictures are put inline. */
export async function pageMarkdown(ws: Workspace, pageId: string): Promise<string> {
  const meta = ws.folder.meta(pageId);
  const title = `# ${(meta?.icon ? `${meta.icon} ` : "") + (meta?.name || "Untitled")}\n\n`;
  if (meta?.kind === "database") return title + (await databaseTable(ws, pageId));
  const h = ws.openCollab(pageId, CollabKind.Document);
  try {
    await h.ready;
    const doc = yXmlFragmentToProseMirrorRootNode(contentOf(h.doc), schema);
    const tables = new Map<string, string>();
    const synced = new Map<string, string>();
    const pictures = new Map<string, string>();
    const work: Promise<void>[] = [];
    // Blocks in columns count too: look below the page's own blocks.
    doc.descendants((block) => {
      const { kind, ref, src } = block.attrs as { kind?: string; ref?: string; src?: string };
      if (block.type.name === "embed" && kind === "synced" && ref && !synced.has(ref)) {
        synced.set(ref, "");
        work.push(syncedMarkdown(ws, ref).then((m) => void synced.set(ref, m)));
      }
      if (block.type.name === "embed" && kind === "database" && ref && !tables.has(ref)) {
        tables.set(ref, "");
        work.push(databaseTable(ws, ref).then((t) => void tables.set(ref, t)));
      }
      // Only pictures go into the Markdown; attached files are named.
      if (block.type.name === "image" && src?.startsWith(FILE_SCHEME) && !pictures.has(src)) {
        pictures.set(src, src);
        work.push(
          dataUrl(ws, src).then(
            (u) => void pictures.set(src, u),
            () => {},
          ),
        );
      }
    });
    await Promise.all(work);
    return (
      title +
      toMarkdown(doc, {
        embed: ({ kind, ref }) =>
          kind === "synced"
            ? (synced.get(ref) ?? "")
            : kind === "database"
            ? (tables.get(ref) ?? "")
            : kind === "page"
              ? // A sub-page: its name, as a line of its own.
                `📄 ${(ws.folder.meta(ref)?.name || "Untitled").replace(/([\\`*_[\]~<])/g, "\\$1")}`
              : "",
        imageSrc: (src) => pictures.get(src) ?? src,
        // A link to a page means nothing outside the workspace: keep its name.
        mention: ({ kind, id, label }) =>
          (kind === "page" ? ws.folder.meta(id)?.name || label : label).replace(/([\\`*_[\]~<])/g, "\\$1"),
      })
    );
  } finally {
    await h.destroy();
  }
}

/** A database's first view as a Markdown table, rows filtered and sorted as that view says. */
export async function databaseTable(ws: Workspace, databaseId: string): Promise<string> {
  let dispose = () => {};
  const open = createRoot((d) => {
    dispose = d;
    return useDatabase(ws, databaseId);
  });
  try {
    await open.loaded();
    const db = open.db;
    const viewId = db.viewIds()[0];
    if (!viewId) return "";
    const fields = db.visibleFields(viewId);
    const rows = viewRows(open, viewId, fields);
    const cell = (s: string) => s.replace(/\\/g, "\\\\").replace(/\|/g, "\\|").replace(/\n/g, " ") || " ";
    const text = (fieldId: string, value: (typeof rows)[number]["cells"][string]) => {
      const f = db.field(fieldId)!;
      if (f.type === "relation" && Array.isArray(value)) {
        const other = open.other(f.relation?.databaseId ?? "");
        return other ? value.map((id) => rowTitle(other, id)).join(", ") : cellText(f, value);
      }
      return cellText(f, value, open.ctx.personName);
    };
    const lines = [
      `| ${fields.map((f) => cell(f.name)).join(" | ")} |`,
      `| ${fields.map(() => "---").join(" | ")} |`,
      ...rows.map((r) => `| ${fields.map((f) => cell(text(f.id, r.cells[f.id] ?? null))).join(" | ")} |`),
    ];
    return lines.join("\n");
  } finally {
    dispose();
  }
}

async function dataUrl(ws: Workspace, src: string): Promise<string> {
  const blob = await (await fetch(ws.files.resolve ? await ws.files.resolve(src) : src)).blob();
  return new Promise((resolve, reject) => {
    const r = new FileReader();
    r.onload = () => resolve(String(r.result));
    r.onerror = () => reject(r.error);
    r.readAsDataURL(blob);
  });
}

/** Save text as a file in the user's downloads. */
export function download(name: string, text: string | Blob, type = "text/markdown") {
  const url = URL.createObjectURL(new Blob([text], { type: `${type};charset=utf-8` }));
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

/** A file name from a page name. */
export function fileName(name: string, ext: string): string {
  const base =
    name
      .replace(/[\\/:*?"<>|\u0000-\u001f]+/g, " ")
      .trim()
      .slice(0, 100) || "Untitled";
  return `${base}.${ext}`;
}

// ---- import --------------------------------------------------------------

const MARKDOWN = /\.(md|markdown|mdown|txt)$/i;

/**
 * Make one page per Markdown file under `parentId`. A first `# heading` becomes
 * the page's name (else the file name). Pictures given as data: URLs, or as
 * relative paths to picture files picked along with the Markdown, are stored
 * like pasted ones. Returns the new pages' ids.
 */
export async function importMarkdown(ws: Workspace, parentId: string, files: File[]): Promise<string[]> {
  const pictures = new Map(files.filter((f) => f.type.startsWith("image/")).map((f) => [f.name.toLowerCase(), f]));
  const ids: string[] = [];
  for (const file of files.filter((f) => MARKDOWN.test(f.name))) {
    let doc = fromMarkdown(await file.text());
    let name = file.name.replace(MARKDOWN, "");
    const first = doc.firstChild;
    if (first?.type.name === "heading" && first.attrs.level === 1 && first.textContent.trim()) {
      name = first.textContent.trim();
      const rest: PMNode[] = [];
      doc.forEach((b, _o, i) => i > 0 && rest.push(b));
      doc = schema.nodes.doc!.create(null, rest.length ? rest : [schema.nodes.paragraph!.create()]);
    }
    doc = await storePictures(ws, doc, pictures);
    ids.push(await newPage(ws, parentId, { name }, doc));
  }
  return ids;
}

/** A new page of text with this content (the content is written before the page shows in the tree). */
export async function newPage(ws: Workspace, parentId: string, page: { id?: string; name: string; icon?: string }, doc: PMNode): Promise<string> {
  const id = page.id ?? crypto.randomUUID();
  const h = ws.openCollab(id, CollabKind.Document, { fresh: true });
  await h.ready;
  prosemirrorToYXmlFragment(doc, contentOf(h.doc));
  await h.destroy();
  return ws.folder.addPage(parentId, { id, name: page.name, icon: page.icon, kind: "document" }, ws.userId);
}

/** Store the pictures a page shows that are not stored yet (`pictures`: by file name, lower case). */
export async function storePictures(ws: Workspace, doc: PMNode, pictures: Map<string, File>): Promise<PMNode> {
  const blocks: PMNode[] = [];
  for (let i = 0; i < doc.childCount; i++) {
    const b = doc.child(i);
    const src = String(b.attrs.src ?? "");
    if (b.type.name !== "image" || /^https?:/i.test(src) || src.startsWith(FILE_SCHEME)) {
      blocks.push(b);
      continue;
    }
    let file: File | undefined;
    try {
      if (src.startsWith("data:")) {
        const blob = await (await fetch(src)).blob();
        file = new File([blob], "picture", { type: blob.type });
      } else file = pictures.get(decodeURIComponent(src.split(/[\\/]/).pop() ?? "").toLowerCase());
    } catch {
      file = undefined;
    }
    if (!file) {
      // A picture we cannot get: keep its description as text.
      if (b.attrs.alt) blocks.push(schema.nodes.paragraph!.create({ indent: b.attrs.indent }, schema.text(`[${b.attrs.alt}]`)));
      continue;
    }
    const { src: stored } = await ws.files.upload(file);
    blocks.push(b.type.create({ ...b.attrs, src: stored }));
  }
  return schema.nodes.doc!.create(null, blocks);
}
