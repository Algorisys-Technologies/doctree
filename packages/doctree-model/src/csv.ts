import {
  cellText,
  isComputed,
  readChecklist,
  writeChecklist,
  type CellContext,
  type CellValue,
  type Database,
  type FieldInfo,
  type FieldType,
} from "./database";

/**
 * CSV for databases: reading and writing the format (RFC 4180, as Excel,
 * Google Sheets, Notion and Airtable write it), and turning a table into
 * fields and cells, and back.
 */

// ---- the format ------------------------------------------------------------------

/**
 * Read CSV text into rows of cells. Takes commas, semicolons (Excel in many
 * locales) or tabs, whichever the first line uses most; quoted cells may hold
 * the separator, quotes ("") and line breaks. Blank lines are dropped.
 */
export function parseCsv(text: string): string[][] {
  const src = text.replace(/^﻿/, "");
  const sep = guessSeparator(src);
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = "";
  let quoted = false; // inside quotes
  let started = false; // the cell has content (so a quote is literal)
  const endCell = () => {
    row.push(cell);
    cell = "";
    started = false;
  };
  const endRow = () => {
    endCell();
    if (row.length > 1 || row[0] !== "") rows.push(row);
    row = [];
  };
  for (let i = 0; i < src.length; i++) {
    const c = src[i]!;
    if (quoted) {
      if (c !== '"') cell += c;
      else if (src[i + 1] === '"') {
        cell += '"';
        i++;
      } else quoted = false;
      continue;
    }
    if (c === '"' && !started) {
      quoted = true;
      started = true;
    } else if (c === sep) endCell();
    else if (c === "\n" || c === "\r") {
      if (c === "\r" && src[i + 1] === "\n") i++;
      endRow();
    } else {
      cell += c;
      started = true;
    }
  }
  if (started || cell !== "" || row.length) endRow();
  return rows;
}

function guessSeparator(src: string): string {
  let best = ",";
  let most = 0;
  for (const sep of [",", ";", "\t"]) {
    let n = 0;
    let quoted = false;
    for (const c of src) {
      if (c === '"') quoted = !quoted;
      else if (!quoted && (c === "\n" || c === "\r")) break;
      else if (!quoted && c === sep) n++;
    }
    if (n > most) {
      most = n;
      best = sep;
    }
  }
  return best;
}

/**
 * Write rows as CSV: commas, CRLF line ends, quotes where needed. Text that a
 * spreadsheet would run as a formula (=, +, -, @ first) gets a leading `'`,
 * which `parseCsv` users take off again (see `unguard`); plain numbers are left
 * alone.
 */
export function toCsv(rows: string[][]): string {
  return rows.map((r) => r.map((c) => quote(guard(c))).join(",")).join("\r\n") + "\r\n";
}

const FORMULA_START = /^[=+\-@\t\r]/;

function guard(text: string): string {
  return FORMULA_START.test(text) && !isPlainNumber(text) ? `'${text}` : text;
}

/** Undo `guard`: a `'` before a formula character is taken off. */
export function unguard(text: string): string {
  return text.startsWith("'") && FORMULA_START.test(text.slice(1)) ? text.slice(1) : text;
}

function quote(text: string): string {
  return /[",\r\n]|^\s|\s$/.test(text) ? `"${text.replace(/"/g, '""')}"` : text;
}

const isPlainNumber = (text: string) => /^[-+]?(\d+\.?\d*|\.\d+)(e[-+]?\d+)?$/i.test(text.trim());

// ---- export ----------------------------------------------------------------------

/**
 * A cell as CSV text, written so that `importCsv` reads it back: option and
 * people names, linked rows by title, checklists as "[x] item" lines,
 * numbers in full, checkboxes as Yes or No. Uploaded files cannot leave the
 * workspace, so media keeps only web links.
 */
export function csvText(field: FieldInfo, value: CellValue, ctx?: CellContext): string {
  switch (field.type) {
    case "checkbox":
      return value === true ? "Yes" : "No";
    case "number":
      return typeof value === "number" ? String(value) : "";
    case "checklist":
      return readChecklist(value)
        .map((i) => `[${i.done ? "x" : " "}] ${i.text}`)
        .join("\n");
    case "media":
      return (Array.isArray(value) ? value : []).filter((s) => /^https?:\/\//i.test(s)).join(", ");
    case "relation": {
      const ids = Array.isArray(value) ? value : [];
      const other = field.relation ? ctx?.database(field.relation.databaseId) : undefined;
      const primary = other?.db.primaryField();
      if (!other || !primary) return ids.join(", ");
      return ids.map((id) => cellText(primary, other.db.cell(primary, id, other.row(id), ctx)) || "Untitled").join(", ");
    }
    default:
      return cellText(field, value, ctx?.personName);
  }
}

/** A table as CSV: a header of field names, then one line per row. */
export function tableToCsv(fields: FieldInfo[], rows: Array<{ cells: Record<string, CellValue> }>, ctx?: CellContext): string {
  return toCsv([fields.map((f) => f.name), ...rows.map((r) => fields.map((f) => csvText(f, r.cells[f.id] ?? null, ctx)))]);
}

// ---- import ----------------------------------------------------------------------

/** How to find people and linked rows named in a CSV. Names nobody matches are left out. */
export interface CsvLookups {
  /** A member's user id from their name or email. */
  person?(text: string): string | undefined;
  /** A row of another database, by its title. */
  row?(databaseId: string, title: string): string | undefined;
  /** A day (YYYY-MM-DD) from text, read as the user's locale writes dates; `csvDate` is tried after it. */
  date?(text: string): string | null;
}

/** Make a new field from the column (in `CsvImportOptions.columns`). */
export const NEW_FIELD = "+new";

export interface CsvImportOptions {
  /**
   * Where each column goes, by index: a field id, `NEW_FIELD`, or null to
   * leave it out. Absent: columns go to the fields of the same name, and the
   * rest become new fields.
   */
  columns?: Array<string | null>;
}

export interface CsvImport {
  /** One entry per imported line: its cells by field id. */
  rows: Array<Record<string, CellValue>>;
  /** Fields the import added. */
  created: string[];
  /** Columns left out: no name, or a field the app works out (formulas, created time …) or holds files. */
  skipped: string[];
}

const TRUE_WORDS = new Set(["yes", "y", "true", "1", "x", "checked", "✓", "✔", "on"]);
const FALSE_WORDS = new Set(["no", "n", "false", "0", "", "unchecked", "off"]);
const BOOL_WORDS = new Set(["yes", "no", "true", "false", "checked", "unchecked"]);

/** A number from text as people write it ("1,234.5", "$ 12", "-3e2"); null if it is not one. */
export function csvNumber(text: string): number | null {
  const t = text.trim().replace(/^([-+]?)[$€£¥₹]\s?/, "$1").replace(/[,\s_]/g, "");
  return isPlainNumber(t) ? Number(t) : null;
}

/** A day (YYYY-MM-DD) from an ISO date or time, 2026/12/09, or a date in words ("Dec 9, 2026"); null otherwise. */
export function csvDate(text: string): string | null {
  const t = text.trim();
  const iso = /^(\d{4})[-/](\d{1,2})[-/](\d{1,2})(?:$|[T ])/.exec(t);
  const p = (n: number | string) => String(n).padStart(2, "0");
  if (iso) {
    const [y, m, d] = [Number(iso[1]), Number(iso[2]), Number(iso[3])];
    return m >= 1 && m <= 12 && d >= 1 && d <= 31 ? `${y}-${p(m)}-${p(d)}` : null;
  }
  // Words for the month and a four-digit year, so 01/02/2026 (which day is it?) is not guessed.
  if (!/[a-z]{3}/i.test(t) || !/\b\d{4}\b/.test(t)) return null;
  const ms = Date.parse(t);
  if (Number.isNaN(ms)) return null;
  const d = new Date(ms);
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
}

const isUrl = (t: string) => /^https?:\/\/\S+$/i.test(t);
const splitList = (t: string) =>
  t
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);

/** The most fitting field type for a column, from its values. */
export function inferFieldType(values: string[]): FieldType {
  const vals = values.map((v) => unguard(v).trim()).filter(Boolean);
  if (!vals.length) return "text";
  if (vals.every((v) => BOOL_WORDS.has(v.toLowerCase()))) return "checkbox";
  if (vals.every((v) => csvNumber(v) !== null)) return "number";
  if (vals.every((v) => csvDate(v) !== null)) return "date";
  if (vals.every(isUrl)) return "url";
  // A few short values, each used again and again: choices.
  const fewRepeated = (items: string[]) => {
    const distinct = new Set(items.map((s) => s.toLowerCase()));
    return distinct.size <= 20 && items.length >= 2 * distinct.size && items.every((s) => s.length <= 50 && !/\n/.test(s));
  };
  if (vals.some((v) => v.includes(",")) && fewRepeated(vals.flatMap(splitList))) return "multiSelect";
  if (fewRepeated(vals)) return "select";
  return "text";
}

/**
 * Turn a parsed CSV (header first) into fields and cells of `db`. Columns go to
 * the fields `opts.columns` says, or else to the fields of the same name;
 * other columns become new fields, typed from their values. An empty database gets a grid view, and its first column
 * becomes the title. Select choices are added as they are met. Writes the
 * schema to `db`; the caller writes the returned cells to new row docs and
 * then adds the rows (`Database.addRows`).
 */
export function importCsv(db: Database, table: string[][], lookups: CsvLookups = {}, opts: CsvImportOptions = {}): CsvImport {
  const [header = [], ...records] = table;
  const created: string[] = [];
  const skipped: string[] = [];
  const columns: Array<string | null> = []; // field id per column
  const fresh = db.isEmpty;

  db.doc.transact(() => {
    if (fresh) db.addView("Grid", "grid");
    const used = new Set<string>();
    header.forEach((raw, i) => {
      const name = unguard(raw).trim();
      if (fresh && i === 0) {
        const id = db.addField(name || "Name", "text", { primary: true });
        used.add(id);
        columns.push(id);
        return;
      }
      const chosen = opts.columns ? (opts.columns[i] ?? null) : undefined;
      if (!name || chosen === null) {
        columns.push(null);
        return;
      }
      const existing = fresh || chosen === NEW_FIELD ? undefined : chosen ? db.field(chosen) : db.fieldByName(name);
      if (existing && !used.has(existing.id)) {
        used.add(existing.id);
        if (isComputed(existing.type) || existing.type === "media") {
          skipped.push(name);
          columns.push(null);
        } else columns.push(existing.id);
        return;
      }
      const type = inferFieldType(records.map((r) => r[i] ?? ""));
      const id = db.addField(name, type);
      used.add(id);
      created.push(id);
      columns.push(id);
    });
  });

  // Options by lower-case name, per field, so each cell does not re-read the field.
  const options = new Map<string, Map<string, string>>();
  const optionId = (field: FieldInfo, name: string): string => {
    let byName = options.get(field.id);
    if (!byName) {
      byName = new Map(db.field(field.id)!.options.map((o) => [o.name.toLowerCase(), o.id]));
      options.set(field.id, byName);
    }
    const key = name.toLowerCase();
    let id = byName.get(key);
    if (!id) {
      id = db.addOption(field.id, name);
      byName.set(key, id);
    }
    return id;
  };

  const fields = columns.map((id) => (id ? db.field(id)! : null));
  const rows: Array<Record<string, CellValue>> = [];
  db.doc.transact(() => {
    for (const record of records) {
      const cells: Record<string, CellValue> = {};
      let any = false;
      fields.forEach((field, i) => {
        if (!field) return;
        const value = cellFromText(field, unguard(record[i] ?? "").trim(), lookups, optionId);
        if (value === null || value === "" || (Array.isArray(value) && !value.length)) return;
        if (field.type === "checkbox" && value === false) return;
        cells[field.id] = value;
        any = true;
      });
      if (any) rows.push(cells);
    }
  });
  return { rows, created, skipped };
}

function cellFromText(
  field: FieldInfo,
  text: string,
  lookups: CsvLookups,
  optionId: (field: FieldInfo, name: string) => string,
): CellValue {
  if (!text) return null;
  switch (field.type) {
    case "number":
      // Not a number: kept as written, so changing the field to text shows it.
      return csvNumber(text) ?? text;
    case "checkbox": {
      const t = text.toLowerCase();
      return TRUE_WORDS.has(t) ? true : FALSE_WORDS.has(t) ? false : null;
    }
    case "date":
      return lookups.date?.(text) ?? csvDate(text) ?? text;
    case "select":
      return optionId(field, text);
    case "multiSelect":
      return [...new Set(splitList(text).map((name) => optionId(field, name)))];
    case "checklist":
      return writeChecklist(
        text
          .split(/\r?\n/)
          .map((line) => line.trim())
          .filter(Boolean)
          .map((line) => {
            const m = /^(?:[-*]\s*)?\[([ xX])\]\s*(.*)$/.exec(line);
            return m ? { done: m[1] !== " ", text: m[2]! } : { done: false, text: line };
          }),
      );
    case "person":
      return splitList(text).flatMap((name) => lookups.person?.(name) ?? []);
    case "relation": {
      const target = field.relation?.databaseId;
      return target ? splitList(text).flatMap((title) => lookups.row?.(target, title) ?? []) : null;
    }
    default:
      return text;
  }
}
