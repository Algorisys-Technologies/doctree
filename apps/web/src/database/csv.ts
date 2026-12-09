import { parseImportDate } from "@algorisys/zen-ui-solid";
import { CollabKind, Database, Row, importCsv, tableToCsv, type CellValue, type CsvImport, type CsvLookups } from "@doctree/model";
import { download, fileName } from "../markdown";
import type { Workspace } from "../workspace";
import { viewRows } from "./Grid";
import { rowTitle } from "./relation";
import type { OpenDatabase } from "./useDatabase";

/** Row docs written at a time during an import. */
const BATCH = 200;

/** Save a view as CSV: its visible fields, its rows filtered and sorted as it shows them. */
export async function exportViewCsv(open: OpenDatabase, viewId: string, pageName: string) {
  await open.loaded();
  const fields = open.db.visibleFields(viewId);
  const rows = viewRows(open, viewId, fields);
  const views = open.db.viewIds();
  const view = open.db.view(viewId)?.name;
  const name = views.length > 1 && view ? `${pageName || "Untitled"} - ${view}` : pageName;
  // The byte order mark tells Excel the file is UTF-8.
  download(fileName(name, "csv"), "﻿" + tableToCsv(fields, rows, open.ctx), "text/csv");
}

/** Find members by name or email, and rows of open databases by title. */
export function csvLookups(ws: Workspace, open?: OpenDatabase): CsvLookups {
  const titles = new Map<string, Map<string, string>>();
  return {
    person(text) {
      const t = text.trim().toLowerCase();
      return ws.people().find((p) => p.name.trim().toLowerCase() === t || p.email?.toLowerCase() === t)?.id;
    },
    row(databaseId, title) {
      let byTitle = titles.get(databaseId);
      if (!byTitle) {
        byTitle = new Map();
        const other = open?.other(databaseId);
        // The first row with a title wins.
        if (other) for (const id of [...other.db.rowIds()].reverse()) byTitle.set(rowTitle(other, id).trim().toLowerCase(), id);
        titles.set(databaseId, byTitle);
      }
      return byTitle.get(title.trim().toLowerCase());
    },
    date(text) {
      const d = parseImportDate(text, navigator.language);
      if (!d) return null;
      const p = (n: number) => String(n).padStart(2, "0");
      return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
    },
  };
}

/**
 * Write each row's cells into a new row doc, then add the rows to the
 * database in one change, so nobody sees half-filled rows. Returns their ids.
 */
export async function writeRows(ws: Workspace, db: Database, rows: Array<Record<string, CellValue>>): Promise<string[]> {
  const ids = rows.map(() => crypto.randomUUID());
  for (let i = 0; i < ids.length; i += BATCH) {
    const batch = ids.slice(i, i + BATCH).map((id, j) => ({ handle: ws.openCollab(id, CollabKind.Row, { fresh: true }), cells: rows[i + j]! }));
    try {
      await Promise.all(batch.map((b) => b.handle.ready));
      for (const b of batch) new Row(b.handle.doc).setMany(b.cells, ws.userId);
    } finally {
      await Promise.all(batch.map((b) => b.handle.destroy()));
    }
  }
  db.addRows(ws.userId, ids);
  return ids;
}

/** Import rows into an open database (fields and choices are added as needed). */
export async function importIntoDatabase(
  ws: Workspace,
  open: OpenDatabase,
  table: string[][],
  columns?: Array<string | null>,
): Promise<CsvImport> {
  await open.loaded();
  const result = importCsv(open.db, table, csvLookups(ws, open), { columns });
  await writeRows(ws, open.db, result.rows);
  return result;
}

/** A new database page from a CSV file, under `parentId`. Returns the page's id and its rows' ids. */
export async function importAsDatabase(
  ws: Workspace,
  parentId: string,
  file: { name: string },
  table: string[][],
  page: { id?: string; name?: string } = {},
): Promise<{ id: string; rows: number; rowIds: string[]; titles: string[] }> {
  if (!table.length || !table[0]!.some((h) => h.trim())) throw new Error(`${file.name} has no columns.`);
  const id = page.id ?? crypto.randomUUID();
  const h = ws.openCollab(id, CollabKind.Database, { fresh: true });
  let rowIds: string[] = [];
  let titles: string[] = [];
  try {
    await h.ready;
    const db = new Database(h.doc);
    const result = importCsv(db, table, csvLookups(ws));
    const title = db.primaryField()?.id;
    titles = result.rows.map((r) => (title && typeof r[title] === "string" ? (r[title] as string) : ""));
    rowIds = await writeRows(ws, db, result.rows);
  } finally {
    await h.destroy();
  }
  // The page last, so nobody opens it before its rows are there.
  ws.folder.addPage(parentId, { id, name: page.name ?? file.name.replace(/\.(csv|tsv|txt)$/i, ""), kind: "database" }, ws.userId);
  return { id, rows: rowIds.length, rowIds, titles };
}
