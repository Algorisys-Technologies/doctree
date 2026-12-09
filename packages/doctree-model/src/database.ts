import * as Y from "yjs";
import { compileFormula, type FormulaValue } from "./formula";

/**
 * The database doc: the schema and the views of one database, with no cell data.
 *
 *   fields: Map<fieldId, Map{name, type, primary?, options: Map<optionKind, Map>}>
 *           (option kinds: select {choices}, relation {databaseId},
 *            rollup {relationField, targetField, calc}, formula {expression})
 *   rows:   Map<rowId, Map{createdAt, createdBy}>     which rows belong here
 *   views:  Map<viewId, Map{name, layout, rowOrder: Array, fieldOrder: Array,
 *                           widths: Map, hidden: Map, sorts: Array, filters: Array}>
 *
 * Each row's cells live in that row's own doc (see `Row`), so editing one row
 * never touches another, and a large database loads row by row.
 *
 * A field's options are kept per kind of option (all select types share one),
 * so changing a field's type and back keeps its choices. Cells are never
 * rewritten when a type changes: they are read through the field's current
 * type (`readCell`), and the old value comes back if the type is changed back.
 */

export const FIELD_TYPES = [
  "text",
  "number",
  "select",
  "multiSelect",
  "checkbox",
  "date",
  "url",
  "checklist",
  "media",
  "person",
  "relation",
  "rollup",
  "formula",
  "createdTime",
  "editedTime",
  "createdBy",
  "editedBy",
] as const;
export type FieldType = (typeof FIELD_TYPES)[number];

/** Fields whose value the app works out (from the row's history); nobody types into them. */
export const COMPUTED_TYPES: readonly FieldType[] = ["rollup", "formula", "createdTime", "editedTime", "createdBy", "editedBy"];
/** Fields holding user ids. */
export const isPersonLike = (type: FieldType) => type === "person" || type === "createdBy" || type === "editedBy";

/** One checklist item, as a checklist cell stores it: "x:" (done) or "o:" (to do), then the text. */
export interface ChecklistItem {
  text: string;
  done: boolean;
}
export const readChecklist = (v: CellValue): ChecklistItem[] =>
  (Array.isArray(v) ? v : []).map((s) => ({ done: s.startsWith("x:"), text: /^[xo]:/.test(s) ? s.slice(2) : s }));
export const writeChecklist = (items: ChecklistItem[]): string[] => items.map((i) => `${i.done ? "x" : "o"}:${i.text}`);
/** The share of a checklist that is done, 0 to 1 (null when it has no items). */
export function checklistProgress(v: CellValue): number | null {
  const items = readChecklist(v);
  return items.length ? items.filter((i) => i.done).length / items.length : null;
}

/** A user's name for showing and sorting people; the app knows the members. */
export type PersonNames = (userId: string) => string;
export const isComputed = (type: FieldType) => COMPUTED_TYPES.includes(type);
/** Fields holding a day (YYYY-MM-DD) or a time (YYYY-MM-DDTHH:MM): filtered by day. */
export const isDateLike = (type: FieldType) => type === "date" || type === "createdTime" || type === "editedTime";

/** How a rollup sums up the related rows' values. */
export const ROLLUP_CALCS = ["show", "count", "countValues", "sum", "average", "min", "max"] as const;
export type RollupCalc = (typeof ROLLUP_CALCS)[number];

export interface RollupConfig {
  /** A relation field of this database. */
  relationField?: string;
  /** A field of the related database. */
  targetField?: string;
  calc: RollupCalc;
}

/**
 * Other databases a cell may need: a relation's titles, a rollup's values.
 * The app passes the ones it has open; a missing one reads as empty.
 */
export interface CellContext {
  database(id: string): { db: Database; row(id: string): Row | undefined } | undefined;
  /** People's names, for person fields in rollups and formulas. */
  personName?: PersonNames;
}

export const OPTION_COLORS = ["gray", "brown", "orange", "yellow", "green", "blue", "purple", "pink", "red"] as const;
export type OptionColor = (typeof OPTION_COLORS)[number];

export interface SelectOption {
  id: string;
  name: string;
  color: OptionColor;
}

export interface FieldInfo {
  id: string;
  name: string;
  type: FieldType;
  /** The row's title. Exactly one field is primary; it cannot be deleted or change type. */
  primary: boolean;
  /** The select choices. Shown for select types; kept (and used to read old values) for the rest. */
  options: SelectOption[];
  /** For relations: the database whose rows it links to. */
  relation?: { databaseId: string };
  /** For rollups. */
  rollup?: RollupConfig;
  /** For formulas: the expression (see formula.ts). */
  formula?: string;
}

export type ViewLayout = "grid" | "board" | "calendar" | "gallery" | "list" | "timeline";

export interface Sort {
  fieldId: string;
  desc: boolean;
}

/** Typed filters; what each operator means depends on the field's type. */
export type FilterOp = "contains" | "notContains" | "is" | "isNot" | "isEmpty" | "isNotEmpty" | "gt" | "lt" | "checked" | "unchecked";

export interface Filter {
  fieldId: string;
  op: FilterOp;
  /** Text, a number, an option id, or a date (YYYY-MM-DD), by field type. */
  value?: string | number;
}

export interface ViewInfo {
  id: string;
  name: string;
  layout: ViewLayout;
  /** For boards: the select field that makes the columns. */
  groupBy?: string;
  /** For calendars and timelines: the date field that places rows (a timeline's start). */
  dateField?: string;
  /** For timelines: where a row's bar ends (none: one day long). */
  endField?: string;
  /** For galleries: the media field whose first picture tops each card (none: no pictures). */
  coverField?: string;
}

/** What a cell holds, by field type. */
export type CellValue = string | number | boolean | string[] | null;

const SELECT = "select"; // the option kind both select types share

export class Database {
  readonly fields: Y.Map<Y.Map<unknown>>;
  readonly rows: Y.Map<Y.Map<unknown>>;
  readonly views: Y.Map<Y.Map<unknown>>;

  constructor(readonly doc: Y.Doc) {
    this.fields = doc.getMap("fields");
    this.rows = doc.getMap("rows");
    this.views = doc.getMap("views");
  }

  /** Whether the database has been set up (a new doc is empty until `init`). */
  get isEmpty(): boolean {
    return this.fields.size === 0 && this.views.size === 0;
  }

  /**
   * Give a new database its first fields, view and rows. Returns the row ids, so
   * the caller can create their docs if it wants to fill them.
   */
  init(by: string, opts: { viewName?: string; rows?: number } = {}): string[] {
    const rowIds: string[] = [];
    this.doc.transact(() => {
      const view = this.addView(opts.viewName ?? "Grid", "grid");
      this.addField("Name", "text", { primary: true });
      const status = this.addField("Status", "select");
      for (const name of ["Not started", "In progress", "Done"]) this.addOption(status, name);
      for (let i = 0; i < (opts.rows ?? 3); i++) rowIds.push(this.addRow(by, view));
    });
    return rowIds;
  }

  // ---- fields ---------------------------------------------------------------

  field(id: string): FieldInfo | undefined {
    const f = this.fields.get(id);
    if (!f) return undefined;
    const type = (f.get("type") as FieldType) ?? "text";
    return {
      id,
      name: (f.get("name") as string) ?? "",
      type,
      primary: f.get("primary") === true,
      // Kept whatever the type, so values chosen before a type change still read.
      options: this.optionList(f, SELECT).map(readOption),
      relation: type === "relation" ? this.relationOf(f) : undefined,
      rollup: type === "rollup" ? this.rollupOf(f) : undefined,
      formula: type === "formula" ? ((this.config(f, "formula")?.get("expression") as string | undefined) ?? "") : undefined,
    };
  }

  private config(f: Y.Map<unknown>, kind: string): Y.Map<unknown> | undefined {
    return (f.get("options") as Y.Map<Y.Map<unknown>> | undefined)?.get(kind);
  }

  private setConfig(fieldId: string, kind: string, values: Record<string, unknown>) {
    const f = this.fields.get(fieldId);
    if (!f) return;
    this.doc.transact(() => {
      const all = f.get("options") as Y.Map<Y.Map<unknown>>;
      let entry = all.get(kind);
      if (!entry) {
        entry = new Y.Map();
        all.set(kind, entry);
      }
      for (const [k, v] of Object.entries(values)) {
        if (v === undefined) entry.delete(k);
        else entry.set(k, v);
      }
    });
  }

  private relationOf(f: Y.Map<unknown>): { databaseId: string } | undefined {
    const id = this.config(f, "relation")?.get("databaseId");
    return typeof id === "string" ? { databaseId: id } : undefined;
  }

  private rollupOf(f: Y.Map<unknown>): RollupConfig {
    const c = this.config(f, "rollup");
    const calc = c?.get("calc") as RollupCalc | undefined;
    return {
      relationField: c?.get("relationField") as string | undefined,
      targetField: c?.get("targetField") as string | undefined,
      calc: calc && ROLLUP_CALCS.includes(calc) ? calc : "show",
    };
  }

  /** Link a relation field to a database (this one included). */
  setRelation(fieldId: string, databaseId: string) {
    this.setConfig(fieldId, "relation", { databaseId });
  }

  setRollup(fieldId: string, config: Partial<RollupConfig>) {
    this.setConfig(fieldId, "rollup", { ...config });
  }

  setFormula(fieldId: string, expression: string) {
    this.setConfig(fieldId, "formula", { expression });
  }

  /** A field by name (formulas refer to fields by name); the first one wins. */
  fieldByName(name: string): FieldInfo | undefined {
    const wanted = name.trim().toLowerCase();
    for (const id of this.fields.keys()) {
      const f = this.field(id);
      if (f && f.name.trim().toLowerCase() === wanted) return f;
    }
    return undefined;
  }

  primaryField(): FieldInfo | undefined {
    for (const [id, f] of this.fields) if (f.get("primary") === true) return this.field(id);
    return undefined;
  }

  addField(name: string, type: FieldType, opts: { primary?: boolean; after?: string; viewId?: string } = {}): string {
    const id = crypto.randomUUID();
    this.doc.transact(() => {
      const f = new Y.Map<unknown>();
      this.fields.set(id, f);
      f.set("name", name);
      f.set("type", type);
      if (opts.primary) f.set("primary", true);
      f.set("options", new Y.Map());
      for (const [viewId, v] of this.views) {
        const order = v.get("fieldOrder") as Y.Array<string>;
        const at = opts.after && viewId === (opts.viewId ?? viewId) ? order.toArray().indexOf(opts.after) : -1;
        order.insert(at >= 0 ? at + 1 : opts.primary ? 0 : order.length, [id]);
      }
    });
    return id;
  }

  renameField(id: string, name: string) {
    this.fields.get(id)?.set("name", name);
  }

  setFieldType(id: string, type: FieldType) {
    const f = this.fields.get(id);
    if (!f || f.get("primary") === true) return;
    f.set("type", type);
  }

  /** Cells keep their values in the row docs; they are just no longer shown. */
  deleteField(id: string) {
    const f = this.fields.get(id);
    if (!f || f.get("primary") === true) return;
    this.doc.transact(() => {
      this.fields.delete(id);
      for (const v of this.views.values()) {
        removeValue(v.get("fieldOrder") as Y.Array<string>, id);
        (v.get("widths") as Y.Map<number>).delete(id);
        (v.get("hidden") as Y.Map<boolean>).delete(id);
        const sorts = v.get("sorts") as Y.Array<Sort>;
        const filters = v.get("filters") as Y.Array<Filter>;
        replaceArray(
          sorts,
          sorts.toArray().filter((s) => s.fieldId !== id),
        );
        replaceArray(
          filters,
          filters.toArray().filter((x) => x.fieldId !== id),
        );
        for (const key of ["groupBy", "dateField", "endField", "coverField"]) if (v.get(key) === id) v.delete(key);
      }
    });
  }

  private optionList(f: Y.Map<unknown>, kind: string): Y.Array<Y.Map<unknown>> {
    const all = f.get("options") as Y.Map<Y.Map<unknown>>;
    let entry = all.get(kind);
    if (!entry) {
      entry = new Y.Map();
      all.set(kind, entry);
    }
    let list = entry.get("choices") as Y.Array<Y.Map<unknown>> | undefined;
    if (!list) {
      list = new Y.Array();
      entry.set("choices", list);
    }
    return list;
  }

  addOption(fieldId: string, name: string, color?: OptionColor): string {
    const f = this.fields.get(fieldId);
    if (!f) throw new Error(`no field ${fieldId}`);
    const id = crypto.randomUUID();
    this.doc.transact(() => {
      const list = this.optionList(f, SELECT);
      const o = new Y.Map<unknown>();
      list.push([o]);
      o.set("id", id);
      o.set("name", name);
      o.set("color", color ?? OPTION_COLORS[list.length % OPTION_COLORS.length]);
    });
    return id;
  }

  updateOption(fieldId: string, optionId: string, change: { name?: string; color?: OptionColor }) {
    const f = this.fields.get(fieldId);
    if (!f) return;
    const o = this.optionList(f, SELECT)
      .toArray()
      .find((x) => x.get("id") === optionId);
    if (!o) return;
    this.doc.transact(() => {
      if (change.name !== undefined) o.set("name", change.name);
      if (change.color !== undefined) o.set("color", change.color);
    });
  }

  /** Cells that chose it read as empty from then on. */
  deleteOption(fieldId: string, optionId: string) {
    const f = this.fields.get(fieldId);
    if (!f) return;
    const list = this.optionList(f, SELECT);
    const i = list.toArray().findIndex((x) => x.get("id") === optionId);
    if (i >= 0) list.delete(i, 1);
  }

  // ---- views ----------------------------------------------------------------

  addView(name: string, layout: ViewLayout): string {
    const id = crypto.randomUUID();
    // A new view starts with the fields and rows of an existing one, in its order.
    const first = this.viewIds()[0];
    const fieldOrder = first ? this.fieldOrder(first) : [...this.fields.keys()];
    const rowOrder = first ? this.rowOrder(first) : [...this.rows.keys()];
    this.doc.transact(() => {
      const v = new Y.Map<unknown>();
      this.views.set(id, v);
      v.set("name", name);
      v.set("layout", layout);
      v.set("position", Math.max(0, ...[...this.views.values()].map((x) => (x.get("position") as number) ?? 0)) + 1);
      v.set("fieldOrder", Y.Array.from(fieldOrder));
      v.set("rowOrder", Y.Array.from(rowOrder));
      v.set("widths", new Y.Map());
      v.set("hidden", new Y.Map());
      v.set("sorts", new Y.Array());
      v.set("filters", new Y.Array());
      if (layout === "board") {
        const group = [...this.fields.keys()].find((f) => this.field(f)?.type === "select");
        if (group) v.set("groupBy", group);
      }
      if (layout === "calendar" || layout === "timeline") {
        const dates = fieldOrder.filter((f) => this.field(f)?.type === "date");
        if (dates[0]) v.set("dateField", dates[0]);
        if (layout === "timeline" && dates[1]) v.set("endField", dates[1]);
      }
      if (layout === "gallery") {
        const media = fieldOrder.find((f) => this.field(f)?.type === "media");
        if (media) v.set("coverField", media);
      }
    });
    return id;
  }

  /** Views in the order they were made (two made at once: by id). */
  viewIds(): string[] {
    return [...this.views.entries()]
      .sort((a, b) => ((a[1].get("position") as number) ?? 0) - ((b[1].get("position") as number) ?? 0) || a[0].localeCompare(b[0]))
      .map(([id]) => id);
  }

  view(id: string): ViewInfo | undefined {
    const v = this.views.get(id);
    if (!v) return undefined;
    return {
      id,
      name: (v.get("name") as string) ?? "",
      layout: (v.get("layout") as ViewLayout) ?? "grid",
      groupBy: v.get("groupBy") as string | undefined,
      dateField: v.get("dateField") as string | undefined,
      endField: v.get("endField") as string | undefined,
      coverField: v.get("coverField") as string | undefined,
    };
  }

  renameView(id: string, name: string) {
    this.views.get(id)?.set("name", name);
  }

  /** Group a view's rows by a select field, or stop grouping (null). */
  setGroupBy(viewId: string, fieldId: string | null) {
    const v = this.views.get(viewId);
    if (fieldId) v?.set("groupBy", fieldId);
    else v?.delete("groupBy");
  }

  setDateField(viewId: string, fieldId: string) {
    this.views.get(viewId)?.set("dateField", fieldId);
  }

  /** A timeline's end date field, or none (null): bars are one day long. */
  setEndField(viewId: string, fieldId: string | null) {
    const v = this.views.get(viewId);
    if (fieldId) v?.set("endField", fieldId);
    else v?.delete("endField");
  }

  /** A gallery's cover pictures: a media field, or none (null). */
  setCoverField(viewId: string, fieldId: string | null) {
    const v = this.views.get(viewId);
    if (fieldId) v?.set("coverField", fieldId);
    else v?.delete("coverField");
  }

  /** The last view cannot be deleted. */
  deleteView(id: string) {
    if (this.views.size > 1) this.views.delete(id);
  }

  /**
   * The view's fields in order, hidden ones included. Fields another client
   * added concurrently, and so missing from this order, come last.
   */
  fieldOrder(viewId: string): string[] {
    const v = this.views.get(viewId);
    const order = v ? (v.get("fieldOrder") as Y.Array<string>).toArray() : [];
    return withRest(order, [...this.fields.keys()], (id) => this.fields.has(id));
  }

  /** Visible fields in order; the primary field is always visible. */
  visibleFields(viewId: string): FieldInfo[] {
    const hidden = this.views.get(viewId)?.get("hidden") as Y.Map<boolean> | undefined;
    return this.fieldOrder(viewId)
      .map((id) => this.field(id)!)
      .filter((f) => f.primary || !hidden?.get(f.id));
  }

  isHidden(viewId: string, fieldId: string): boolean {
    return ((this.views.get(viewId)?.get("hidden") as Y.Map<boolean> | undefined)?.get(fieldId) ?? false) === true;
  }

  setHidden(viewId: string, fieldId: string, hidden: boolean) {
    const map = this.views.get(viewId)?.get("hidden") as Y.Map<boolean> | undefined;
    if (!map) return;
    if (hidden) map.set(fieldId, true);
    else map.delete(fieldId);
  }

  width(viewId: string, fieldId: string): number | undefined {
    return (this.views.get(viewId)?.get("widths") as Y.Map<number> | undefined)?.get(fieldId);
  }

  setWidth(viewId: string, fieldId: string, width: number) {
    (this.views.get(viewId)?.get("widths") as Y.Map<number> | undefined)?.set(fieldId, Math.round(width));
  }

  /** Put the view's fields in this order (ids not given keep their relative order, after these). */
  setFieldOrder(viewId: string, ids: string[]) {
    const v = this.views.get(viewId);
    if (!v) return;
    const next = withRest(ids, this.fieldOrder(viewId), (id) => this.fields.has(id));
    replaceArray(v.get("fieldOrder") as Y.Array<string>, next);
  }

  /** The view's rows in its manual order. Rows added concurrently come last. */
  rowOrder(viewId: string): string[] {
    const v = this.views.get(viewId);
    const order = v ? (v.get("rowOrder") as Y.Array<string>).toArray() : [];
    return withRest(order, [...this.rows.keys()], (id) => this.rows.has(id));
  }

  /** Move one row to `index` in the view's manual order (a small edit, so concurrent moves merge). */
  moveRow(viewId: string, rowId: string, index: number) {
    const v = this.views.get(viewId);
    if (!v) return;
    const order = v.get("rowOrder") as Y.Array<string>;
    this.doc.transact(() => {
      removeValue(order, rowId);
      // Index in the full order; rows missing from the stored array were appended.
      const visible = order.toArray();
      const target = this.rowOrder(viewId).filter((id) => id !== rowId)[index];
      const at = target === undefined ? visible.length : visible.indexOf(target);
      order.insert(at < 0 ? visible.length : at, [rowId]);
    });
  }

  sorts(viewId: string): Sort[] {
    const list = this.views.get(viewId)?.get("sorts") as Y.Array<Sort> | undefined;
    return (list?.toArray() ?? []).filter((s) => this.fields.has(s.fieldId));
  }

  setSorts(viewId: string, sorts: Sort[]) {
    const list = this.views.get(viewId)?.get("sorts") as Y.Array<Sort> | undefined;
    if (list) replaceArray(list, sorts);
  }

  filters(viewId: string): Filter[] {
    const list = this.views.get(viewId)?.get("filters") as Y.Array<Filter> | undefined;
    return (list?.toArray() ?? []).filter((f) => this.fields.has(f.fieldId));
  }

  setFilters(viewId: string, filters: Filter[]) {
    const list = this.views.get(viewId)?.get("filters") as Y.Array<Filter> | undefined;
    if (list) replaceArray(list, filters);
  }

  // ---- rows -----------------------------------------------------------------

  /** Add a row (its cells live in a row doc with the same id). */
  addRow(by: string, viewId?: string, after?: string): string {
    const id = crypto.randomUUID();
    this.doc.transact(() => {
      const r = new Y.Map<unknown>();
      this.rows.set(id, r);
      r.set("createdAt", Date.now());
      r.set("createdBy", by);
      for (const [vid, v] of this.views) {
        const order = v.get("rowOrder") as Y.Array<string>;
        const at = after && vid === (viewId ?? vid) ? order.toArray().indexOf(after) : -1;
        order.insert(at >= 0 ? at + 1 : order.length, [id]);
      }
    });
    return id;
  }

  /**
   * Add many rows at once, at the end of every view, with these ids (their row
   * docs may already hold cells, as after an import). One change, so a big
   * import syncs and re-renders once.
   */
  addRows(by: string, ids: string[]) {
    if (!ids.length) return;
    const at = Date.now();
    this.doc.transact(() => {
      for (const id of ids) {
        const r = new Y.Map<unknown>();
        this.rows.set(id, r);
        r.set("createdAt", at);
        r.set("createdBy", by);
      }
      for (const v of this.views.values()) (v.get("rowOrder") as Y.Array<string>).push(ids);
    });
  }

  /** Remove rows from the database. Returns their ids, whose docs can then be deleted. */
  deleteRows(ids: string[]): string[] {
    const gone = ids.filter((id) => this.rows.has(id));
    this.doc.transact(() => {
      for (const id of gone) {
        this.rows.delete(id);
        for (const v of this.views.values()) removeValue(v.get("rowOrder") as Y.Array<string>, id);
      }
    });
    return gone;
  }

  rowIds(): string[] {
    return [...this.rows.keys()];
  }

  /** When and by whom a row was added. */
  rowCreated(rowId: string): { at?: number; by?: string } {
    const r = this.rows.get(rowId);
    return { at: r?.get("createdAt") as number | undefined, by: r?.get("createdBy") as string | undefined };
  }

  /**
   * A cell as a view shows it: stored cells read through the field's type,
   * computed ones worked out. Rollups need `ctx` for the related database.
   */
  cell(field: FieldInfo, rowId: string, row: Row | undefined, ctx?: CellContext, depth = 0): CellValue {
    switch (field.type) {
      case "createdTime":
        return stamp(this.rowCreated(rowId).at);
      case "editedTime":
        return stamp((row?.meta.get("editedAt") as number | undefined) ?? this.rowCreated(rowId).at);
      case "createdBy": {
        const by = this.rowCreated(rowId).by;
        return by ? [by] : null;
      }
      case "editedBy": {
        const by = (row?.meta.get("editedBy") as string | undefined) ?? this.rowCreated(rowId).by;
        return by ? [by] : null;
      }
      case "rollup":
        return depth > MAX_DEPTH ? null : this.rollup(field, row, ctx, depth);
      case "formula": {
        if (depth > MAX_DEPTH || !field.formula) return null;
        try {
          const v = compileFormula(field.formula).run((name) => {
            const f = this.fieldByName(name);
            return f && f.id !== field.id ? formulaValue(f, this.cell(f, rowId, row, ctx, depth + 1), ctx?.personName) : null;
          });
          return typeof v === "number" && !Number.isFinite(v) ? null : v;
        } catch {
          return null; // the field menu shows the error
        }
      }
      default:
        return readCell(field, row?.raw(field.id));
    }
  }

  private rollup(field: FieldInfo, row: Row | undefined, ctx: CellContext | undefined, depth: number): CellValue {
    const cfg = field.rollup;
    const rel = cfg?.relationField ? this.field(cfg.relationField) : undefined;
    if (!cfg || rel?.type !== "relation" || !rel.relation) return null;
    const ids = readCell(rel, row?.raw(rel.id));
    const linked = Array.isArray(ids) ? ids : [];
    if (cfg.calc === "count") return linked.length;
    const other = ctx?.database(rel.relation.databaseId);
    const target = cfg.targetField ? other?.db.field(cfg.targetField) : undefined;
    if (!other || !target) return null;
    const values = linked.map((id) => other.db.cell(target, id, other.row(id), ctx, depth + 1));
    const filled = values.filter((v) => !(v === null || v === "" || (Array.isArray(v) && v.length === 0)));
    if (cfg.calc === "countValues") return filled.length;
    if (cfg.calc === "show") return filled.map((v) => cellText(target, v, ctx?.personName)).join(", ") || null;
    const nums = filled
      .map((v) => (typeof v === "number" ? v : typeof v === "boolean" ? Number(v) : Number(v)))
      .filter((n) => Number.isFinite(n));
    if (!nums.length) return null;
    switch (cfg.calc) {
      case "sum":
        return nums.reduce((a, b) => a + b, 0);
      case "average":
        return nums.reduce((a, b) => a + b, 0) / nums.length;
      case "min":
        return Math.min(...nums);
      case "max":
        return Math.max(...nums);
    }
    return null;
  }
}

/** How deep computed fields may read other computed fields (a formula of a rollup of …). */
const MAX_DEPTH = 6;

/** A cell as a formula sees it. */
function formulaValue(field: FieldInfo, value: CellValue, names?: PersonNames): FormulaValue {
  if (value === null) return null;
  if (isPersonLike(field.type)) return cellText(field, value, names) || null;
  if (field.type === "relation") return Array.isArray(value) ? value.length : 0;
  if (field.type === "checklist") return checklistProgress(value);
  if (field.type === "select" || field.type === "multiSelect") return cellText(field, value) || null;
  if (Array.isArray(value)) return value.join(", ");
  return value;
}

/** A local time as YYYY-MM-DDTHH:MM, which sorts as text and starts with its day. */
export function stamp(ms: number | undefined): CellValue {
  if (typeof ms !== "number") return null;
  const d = new Date(ms);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}T${p(d.getHours())}:${p(d.getMinutes())}`;
}

/** One database row: `cells: Map<fieldId, value>` and `meta: Map{icon, ...}`. */
export class Row {
  readonly cells: Y.Map<unknown>;
  readonly meta: Y.Map<unknown>;

  constructor(readonly doc: Y.Doc) {
    this.cells = doc.getMap("cells");
    this.meta = doc.getMap("meta");
  }

  raw(fieldId: string): unknown {
    return this.cells.get(fieldId);
  }

  /** Set a cell; an empty value removes it. Records when the row was last edited, and by whom. */
  set(fieldId: string, value: CellValue, by?: string) {
    this.setMany({ [fieldId]: value }, by);
  }

  /** Set several cells in one change (empty values remove theirs). */
  setMany(cells: Record<string, CellValue>, by?: string) {
    this.doc.transact(() => {
      for (const [fieldId, value] of Object.entries(cells)) {
        const empty = value === null || value === "" || (Array.isArray(value) && value.length === 0);
        if (empty) this.cells.delete(fieldId);
        else this.cells.set(fieldId, value);
      }
      this.meta.set("editedAt", Date.now());
      if (by) this.meta.set("editedBy", by);
    });
  }
}

function readOption(o: Y.Map<unknown>): SelectOption {
  return {
    id: o.get("id") as string,
    name: (o.get("name") as string) ?? "",
    color: (o.get("color") as OptionColor) ?? "gray",
  };
}

/** `first` (filtered by `keep`), then the ids of `all` it lacks, without duplicates. */
function withRest(first: string[], all: string[], keep: (id: string) => boolean): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const id of [...first, ...all]) {
    if (seen.has(id) || !keep(id)) continue;
    seen.add(id);
    out.push(id);
  }
  return out;
}

function removeValue<T>(arr: Y.Array<T>, value: T) {
  const items = arr.toArray();
  for (let i = items.length - 1; i >= 0; i--) if (items[i] === value) arr.delete(i, 1);
}

function replaceArray<T>(arr: Y.Array<T>, items: T[]) {
  const doc = arr.doc;
  const run = () => {
    arr.delete(0, arr.length);
    arr.push(items);
  };
  if (doc) doc.transact(run);
  else run();
}

// ---- reading cells through their field's type ---------------------------------

/**
 * A cell as the field's current type sees it. Never throws: a value written
 * under another type is converted when it makes sense, and reads as empty
 * otherwise.
 */
export function readCell(field: FieldInfo, raw: unknown): CellValue {
  if (raw === undefined || raw === null || isComputed(field.type)) return null;
  switch (field.type) {
    case "text":
    case "url":
      return Array.isArray(raw)
        ? optionNames(field, raw).join(", ") || raw.join(", ")
        : typeof raw === "boolean"
          ? raw
            ? "Yes"
            : ""
          : String(raw);
    case "number": {
      const n = typeof raw === "number" ? raw : typeof raw === "string" ? Number(raw.replace(/[, ]/g, "")) : NaN;
      return Number.isFinite(n) && raw !== "" ? n : null;
    }
    case "checkbox":
      return raw === true || raw === "true" || raw === "Yes" || raw === 1;
    case "date":
      return typeof raw === "string" && /^\d{4}-\d{2}-\d{2}/.test(raw) ? raw.slice(0, 10) : null;
    case "select": {
      const ids = toOptionIds(field, raw);
      return ids[0] ?? null;
    }
    case "multiSelect": {
      const ids = toOptionIds(field, raw);
      return ids.length ? ids : null;
    }
    case "checklist":
      return Array.isArray(raw)
        ? raw.filter((x): x is string => typeof x === "string")
        : typeof raw === "string" && raw.trim()
          ? raw.split(/\n|, /).map((t) => `o:${t.trim()}`)
          : [];
    case "media": {
      // Pictures: the `src` of each, as the editor stores them.
      const srcs = Array.isArray(raw) ? raw : [];
      return srcs.filter((x): x is string => typeof x === "string" && x !== "");
    }
    case "person": {
      const ids = Array.isArray(raw) ? raw : typeof raw === "string" ? [raw] : [];
      return ids.filter((x): x is string => typeof x === "string" && x !== "");
    }
    case "relation": {
      const ids = Array.isArray(raw) ? raw : typeof raw === "string" ? [raw] : [];
      return ids.filter((x): x is string => typeof x === "string" && x !== "");
    }
    default:
      return null; // computed: see Database.cell
  }
}

function toOptionIds(field: FieldInfo, raw: unknown): string[] {
  const values = Array.isArray(raw) ? raw : typeof raw === "string" ? [raw] : [];
  const out: string[] = [];
  for (const v of values) {
    if (typeof v !== "string") continue;
    // An option id, or text that names an option (after a change from a text field).
    const option = field.options.find((o) => o.id === v) ?? field.options.find((o) => o.name.toLowerCase() === v.trim().toLowerCase());
    if (option && !out.includes(option.id)) out.push(option.id);
  }
  return out;
}

function optionNames(field: FieldInfo, ids: unknown[]): string[] {
  return ids.flatMap((id) => field.options.find((o) => o.id === id)?.name ?? []);
}

/** The cell as plain text: for search, sorting and copying. */
export function cellText(field: FieldInfo, value: CellValue, names?: PersonNames): string {
  if (value === null) return "";
  if (isPersonLike(field.type)) return (Array.isArray(value) ? value : [String(value)]).map((id) => names?.(id) ?? id).join(", ");
  if (field.type === "select" || field.type === "multiSelect") {
    const ids = Array.isArray(value) ? value : [String(value)];
    return optionNames(field, ids).join(", ");
  }
  if (field.type === "checkbox") return value ? "Yes" : "No";
  if (field.type === "relation") return Array.isArray(value) ? `${value.length} linked` : "";
  if (field.type === "media") return Array.isArray(value) ? (value.length === 1 ? "1 file" : `${value.length} files`) : "";
  if (field.type === "checklist") {
    const items = readChecklist(value);
    return items.length ? `${items.filter((i) => i.done).length}/${items.length}` : "";
  }
  if (typeof value === "boolean") return value ? "Yes" : "No";
  if (typeof value === "number") return String(Math.round(value * 1e6) / 1e6);
  return String(value);
}

const isEmpty = (v: CellValue) => v === null || v === "" || v === false || (Array.isArray(v) && v.length === 0);

/** Compare two cells of one field for sorting. Empty cells go last either way. */
export function compareCells(field: FieldInfo, a: CellValue, b: CellValue, names?: PersonNames): number {
  const ea = isEmpty(a);
  const eb = isEmpty(b);
  if (field.type !== "checkbox" && (ea || eb)) return ea === eb ? 0 : ea ? 1 : -1;
  switch (field.type) {
    case "number":
      return (a as number) - (b as number);
    case "checkbox":
      return Number(a === true) - Number(b === true);
    case "relation":
      return (Array.isArray(a) ? a.length : 0) - (Array.isArray(b) ? b.length : 0);
    case "checklist":
      return (checklistProgress(a) ?? 0) - (checklistProgress(b) ?? 0);
    case "person":
    case "createdBy":
    case "editedBy":
      return cellText(field, a, names).localeCompare(cellText(field, b, names), undefined, { sensitivity: "base" });
    case "rollup":
    case "formula":
      if (typeof a === "number" && typeof b === "number") return a - b;
      if (typeof a === "boolean" && typeof b === "boolean") return Number(a) - Number(b);
      return cellText(field, a).localeCompare(cellText(field, b), undefined, { numeric: true, sensitivity: "base" });
    case "select":
    case "multiSelect": {
      // By the options' order, which the user controls.
      const rank = (v: CellValue) => field.options.findIndex((o) => o.id === (Array.isArray(v) ? v[0] : v));
      return rank(a) - rank(b);
    }
    default:
      return cellText(field, a).localeCompare(cellText(field, b), undefined, { numeric: true, sensitivity: "base" });
  }
}

/** The operators that make sense for a field type, the first being the default. */
export function filterOps(type: FieldType): FilterOp[] {
  switch (type) {
    case "number":
      return ["is", "isNot", "gt", "lt", "isEmpty", "isNotEmpty"];
    case "checkbox":
      return ["checked", "unchecked"];
    case "select":
      return ["is", "isNot", "isEmpty", "isNotEmpty"];
    case "multiSelect":
    case "person":
    case "createdBy":
    case "editedBy":
      return ["contains", "notContains", "isEmpty", "isNotEmpty"];
    case "date":
      return ["is", "gt", "lt", "isEmpty", "isNotEmpty"];
    case "createdTime":
    case "editedTime":
      return ["is", "gt", "lt"];
    case "relation":
    case "media":
      return ["isNotEmpty", "isEmpty"];
    case "checklist":
      return ["checked", "unchecked", "isEmpty", "isNotEmpty"];
    case "rollup":
    case "formula":
      return ["is", "isNot", "contains", "gt", "lt", "isEmpty", "isNotEmpty"];
    default:
      return ["contains", "notContains", "is", "isNot", "isEmpty", "isNotEmpty"];
  }
}

/** Whether a cell passes a filter. A filter with no value yet lets everything through. */
export function matchesFilter(field: FieldInfo, value: CellValue, filter: Filter): boolean {
  const { op } = filter;
  if (op === "isEmpty") return isEmpty(value);
  if (op === "isNotEmpty") return !isEmpty(value);
  if (field.type === "checklist" && (op === "checked" || op === "unchecked")) {
    // Checked: every item done.
    const done = checklistProgress(value) === 1;
    return op === "checked" ? done : !done;
  }
  if (op === "checked") return value === true;
  if (op === "unchecked") return value !== true;
  const target = filter.value;
  if (target === undefined || target === "") return true;
  switch (field.type) {
    case "number": {
      const n = Number(target);
      if (value === null || !Number.isFinite(n)) return op === "isNot";
      const v = value as number;
      return op === "is" ? v === n : op === "isNot" ? v !== n : op === "gt" ? v > n : op === "lt" ? v < n : true;
    }
    case "select":
      return op === "is" ? value === target : op === "isNot" ? value !== target : true;
    case "multiSelect":
    case "person":
    case "createdBy":
    case "editedBy": {
      const has = Array.isArray(value) && value.includes(String(target));
      return op === "contains" ? has : op === "notContains" ? !has : true;
    }
    case "rollup":
    case "formula": {
      const n = Number(target);
      if (typeof value === "number" && String(target).trim() !== "" && Number.isFinite(n)) {
        return op === "is"
          ? value === n
          : op === "isNot"
            ? value !== n
            : op === "gt"
              ? value > n
              : op === "lt"
                ? value < n
                : String(value).includes(String(target));
      }
      const v = cellText(field, value).toLowerCase();
      const t = String(target).toLowerCase();
      if (op === "gt" || op === "lt") return value !== null && (op === "gt" ? v > t : v < t);
      return op === "is" ? v === t : op === "isNot" ? v !== t : op === "contains" ? v.includes(t) : true;
    }
    case "date":
    case "createdTime":
    case "editedTime": {
      if (value === null) return false;
      // By day: times are compared on their date part.
      const v = String(value).slice(0, 10);
      const t = String(target);
      return op === "is" ? v === t : op === "gt" ? v > t : op === "lt" ? v < t : true;
    }
    default: {
      const v = cellText(field, value).toLowerCase();
      const t = String(target).toLowerCase();
      if (op === "contains") return v.includes(t);
      if (op === "notContains") return !v.includes(t);
      if (op === "is") return v === t;
      if (op === "isNot") return v !== t;
      return true;
    }
  }
}
