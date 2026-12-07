import { describe, expect, test } from "bun:test";
import * as Y from "yjs";
import {
  Database,
  Row,
  cellText,
  checklistProgress,
  compareCells,
  filterOps,
  matchesFilter,
  readCell,
  readChecklist,
  writeChecklist,
  type CellContext,
} from "./database";

const sync = (a: Y.Doc, b: Y.Doc) => {
  Y.applyUpdate(b, Y.encodeStateAsUpdate(a, Y.encodeStateVector(b)));
  Y.applyUpdate(a, Y.encodeStateAsUpdate(b, Y.encodeStateVector(a)));
};

describe("Database", () => {
  test("init makes a primary field, a select with choices, a view and rows", () => {
    const db = new Database(new Y.Doc());
    expect(db.isEmpty).toBe(true);
    const rows = db.init("me");
    const view = db.viewIds()[0]!;
    expect(rows).toHaveLength(3);
    expect(db.rowOrder(view)).toEqual(rows);
    const fields = db.visibleFields(view);
    expect(fields.map((f) => f.name)).toEqual(["Name", "Status"]);
    expect(fields[0]!.primary).toBe(true);
    expect(fields[1]!.options.map((o) => o.name)).toEqual(["Not started", "In progress", "Done"]);
  });

  test("the primary field cannot be deleted or retyped", () => {
    const db = new Database(new Y.Doc());
    db.init("me");
    const primary = db.primaryField()!;
    db.setFieldType(primary.id, "number");
    db.deleteField(primary.id);
    expect(db.field(primary.id)?.type).toBe("text");
  });

  test("changing a field's type keeps cells and select choices", () => {
    const db = new Database(new Y.Doc());
    db.init("me", { rows: 0 });
    const f = db.addField("Tags", "multiSelect");
    const red = db.addOption(f, "Red");
    const row = new Row(new Y.Doc());
    row.set(f, [red]);
    db.setFieldType(f, "text");
    expect(readCell(db.field(f)!, row.raw(f))).toBe("Red");
    db.setFieldType(f, "select");
    expect(readCell(db.field(f)!, row.raw(f))).toBe(red);
    db.setFieldType(f, "multiSelect");
    expect(readCell(db.field(f)!, row.raw(f))).toEqual([red]);
  });

  test("text that names an option reads as that option", () => {
    const db = new Database(new Y.Doc());
    db.init("me", { rows: 0 });
    const f = db.addField("Kind", "text");
    const row = new Row(new Y.Doc());
    row.set(f, " bug ");
    db.setFieldType(f, "select");
    const bug = db.addOption(f, "Bug");
    expect(readCell(db.field(f)!, row.raw(f))).toBe(bug);
    db.setFieldType(f, "number");
    expect(readCell(db.field(f)!, row.raw(f))).toBeNull();
  });

  test("deleting a field removes it from views, sorts and filters", () => {
    const db = new Database(new Y.Doc());
    db.init("me", { rows: 0 });
    const view = db.viewIds()[0]!;
    const f = db.addField("Size", "number");
    db.setSorts(view, [{ fieldId: f, desc: true }]);
    db.setFilters(view, [{ fieldId: f, op: "gt", value: 2 }]);
    db.deleteField(f);
    expect(db.fieldOrder(view)).not.toContain(f);
    expect(db.sorts(view)).toEqual([]);
    expect(db.filters(view)).toEqual([]);
  });

  test("rows added on two devices at once both appear, in a stable order", () => {
    const a = new Y.Doc();
    const dbA = new Database(a);
    dbA.init("me", { rows: 1 });
    const b = new Y.Doc();
    sync(a, b);
    const dbB = new Database(b);
    const view = dbA.viewIds()[0]!;
    const x = dbA.addRow("me", view);
    const y = dbB.addRow("you", view);
    sync(a, b);
    expect(dbA.rowOrder(view)).toEqual(dbB.rowOrder(view));
    expect(dbA.rowOrder(view)).toContain(x);
    expect(dbA.rowOrder(view)).toContain(y);
  });

  test("a field added while another device reorders fields still shows", () => {
    const a = new Y.Doc();
    const dbA = new Database(a);
    dbA.init("me", { rows: 0 });
    const view = dbA.viewIds()[0]!;
    const b = new Y.Doc();
    sync(a, b);
    const dbB = new Database(b);
    const added = dbA.addField("Due", "date");
    const [name, status] = dbB.fieldOrder(view);
    dbB.setFieldOrder(view, [status!, name!]);
    sync(a, b);
    expect(new Set(dbA.fieldOrder(view))).toEqual(new Set([name!, status!, added]));
    expect(dbA.fieldOrder(view)).toEqual(dbB.fieldOrder(view));
  });

  test("moveRow and deleteRows", () => {
    const db = new Database(new Y.Doc());
    const [r1, r2, r3] = db.init("me") as [string, string, string];
    const view = db.viewIds()[0]!;
    db.moveRow(view, r3!, 0);
    expect(db.rowOrder(view)).toEqual([r3, r1, r2]);
    db.moveRow(view, r3!, 2);
    expect(db.rowOrder(view)).toEqual([r1, r2, r3]);
    expect(db.deleteRows([r2!, "nope"])).toEqual([r2!]);
    expect(db.rowOrder(view)).toEqual([r1, r3]);
  });

  test("a new view copies the order of the first", () => {
    const db = new Database(new Y.Doc());
    const [r1, r2] = db.init("me", { rows: 2 }) as [string, string];
    const grid = db.viewIds()[0]!;
    db.moveRow(grid, r2!, 0);
    const board = db.addView("Board", "board");
    expect(db.viewIds()).toEqual([grid, board]);
    expect(db.rowOrder(board)).toEqual([r2, r1]);
    expect(db.view(board)?.groupBy).toBe(db.visibleFields(grid)[1]!.id);
  });
});

describe("cells", () => {
  const field = (type: Parameters<typeof readCell>[0]["type"]) => ({
    id: "f",
    name: "F",
    type,
    primary: false,
    options: [
      { id: "a", name: "Alpha", color: "red" as const },
      { id: "b", name: "Beta", color: "blue" as const },
    ],
  });

  test("numbers from text", () => {
    expect(readCell(field("number"), "1,234.5")).toBe(1234.5);
    expect(readCell(field("number"), "abc")).toBeNull();
    expect(readCell(field("number"), "")).toBeNull();
  });

  test("sorting puts empty cells last and follows option order", () => {
    const f = field("select");
    const sorted = ["b", null, "a"].sort((x, y) => compareCells(f, x, y));
    expect(sorted).toEqual(["a", "b", null]);
    const n = field("number");
    expect([3, null, 1].sort((x, y) => compareCells(n, x, y))).toEqual([1, 3, null]);
  });

  test("filters by type", () => {
    expect(matchesFilter(field("text"), "Hello there", { fieldId: "f", op: "contains", value: "THERE" })).toBe(true);
    expect(matchesFilter(field("number"), 5, { fieldId: "f", op: "gt", value: 7 })).toBe(false);
    expect(matchesFilter(field("multiSelect"), ["a", "b"], { fieldId: "f", op: "contains", value: "b" })).toBe(true);
    expect(matchesFilter(field("checkbox"), false, { fieldId: "f", op: "unchecked" })).toBe(true);
    expect(matchesFilter(field("date"), "2026-12-07", { fieldId: "f", op: "lt", value: "2027-01-01" })).toBe(true);
    expect(matchesFilter(field("text"), null, { fieldId: "f", op: "isEmpty" })).toBe(true);
    expect(matchesFilter(field("text"), "x", { fieldId: "f", op: "contains" })).toBe(true); // no value yet
  });
});

describe("calendar views", () => {
  test("a calendar view picks the first date field, and forgets it when deleted", () => {
    const db = new Database(new Y.Doc());
    db.init("me", { rows: 0 });
    const due = db.addField("Due", "date");
    const cal = db.addView("Calendar", "calendar");
    expect(db.view(cal)?.dateField).toBe(due);
    db.deleteField(due);
    expect(db.view(cal)?.dateField).toBeUndefined();
  });
});

describe("grouping", () => {
  test("a grid starts ungrouped, can be grouped by a select field, and ungrouped", () => {
    const db = new Database(new Y.Doc());
    db.init("me", { rows: 0 });
    const grid = db.viewIds()[0]!;
    const status = db.addField("Status", "select");
    expect(db.view(grid)?.groupBy).toBeUndefined();
    db.setGroupBy(grid, status);
    expect(db.view(grid)?.groupBy).toBe(status);
    expect(db.view(db.addView("Grid 2", "grid"))?.groupBy).toBeUndefined();
    db.setGroupBy(grid, null);
    expect(db.view(grid)?.groupBy).toBeUndefined();
  });
});

describe("computed time fields", () => {
  test("created and last edited times come from the row, and filter by day", () => {
    const db = new Database(new Y.Doc());
    db.init("me", { rows: 0 });
    const created = db.addField("Created", "createdTime");
    const edited = db.addField("Edited", "editedTime");
    const rowId = db.addRow("me");
    const row = new Row(new Y.Doc());
    const c = db.cell(db.field(created)!, rowId, row);
    expect(c).toMatch(/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}$/);
    // Not edited yet: last edited is when it was made.
    expect(db.cell(db.field(edited)!, rowId, row)).toBe(c);
    row.meta.set("editedAt", new Date(2030, 0, 2, 9, 5).getTime());
    expect(db.cell(db.field(edited)!, rowId, row)).toBe("2030-01-02T09:05");
    row.set(db.primaryField()!.id, "Hello", "you");
    expect(row.meta.get("editedBy")).toBe("you");
    expect(matchesFilter(db.field(created)!, "2030-01-02T09:05", { fieldId: created, op: "is", value: "2030-01-02" })).toBe(true);
    expect(matchesFilter(db.field(created)!, "2030-01-02T09:05", { fieldId: created, op: "gt", value: "2030-01-01" })).toBe(true);
  });
});

describe("relations, rollups and formulas", () => {
  test("a rollup sums up the linked rows; a formula reads the row", () => {
    // Projects link to tasks; tasks have hours.
    const tasks = new Database(new Y.Doc());
    tasks.init("me", { rows: 0 });
    const hours = tasks.addField("Hours", "number");
    const taskRows = new Map<string, Row>();
    for (const [title, h] of [
      ["Design", 3],
      ["Build", 5],
      ["Ship", null],
    ] as const) {
      const id = tasks.addRow("me");
      const r = new Row(new Y.Doc());
      r.set(tasks.primaryField()!.id, title);
      if (h !== null) r.set(hours, h);
      taskRows.set(id, r);
    }
    const projects = new Database(new Y.Doc());
    projects.init("me", { rows: 0 });
    const link = projects.addField("Tasks", "relation");
    projects.setRelation(link, "tasks-db");
    const total = projects.addField("Total", "rollup");
    projects.setRollup(total, { relationField: link, targetField: hours, calc: "sum" });
    const names = projects.addField("Names", "rollup");
    projects.setRollup(names, { relationField: link, targetField: tasks.primaryField()!.id, calc: "show" });
    const count = projects.addField("Count", "rollup");
    projects.setRollup(count, { relationField: link, calc: "count" });
    const rate = projects.addField("Rate", "number");
    const cost = projects.addField("Cost", "formula");
    projects.setFormula(cost, 'prop("Total") * prop("Rate")');
    const label = projects.addField("Label", "formula");
    projects.setFormula(label, 'concat(prop("Tasks"), " tasks, ", if(prop("Cost") > 100, "big", "small"))');

    const pid = projects.addRow("me");
    const p = new Row(new Y.Doc());
    p.set(link, [...taskRows.keys()]);
    p.set(rate, 25);
    const ctx: CellContext = {
      database: (id) => (id === "tasks-db" ? { db: tasks, row: (r) => taskRows.get(r) } : undefined),
    };
    const cell = (f: string) => projects.cell(projects.field(f)!, pid, p, ctx);
    expect(projects.field(link)?.relation).toEqual({ databaseId: "tasks-db" });
    expect(cell(link)).toEqual([...taskRows.keys()]);
    expect(cell(total)).toBe(8);
    expect(cell(names)).toBe("Design, Build, Ship");
    expect(cell(count)).toBe(3);
    expect(cell(cost)).toBe(200);
    expect(cell(label)).toBe("3 tasks, big");
    // Without the other database, the rollup is empty, and so is what reads it.
    expect(projects.cell(projects.field(total)!, pid, p)).toBeNull();
    expect(projects.cell(projects.field(cost)!, pid, p)).toBeNull();
    // A formula that reads itself (through another) stops instead of looping.
    const a = projects.addField("A", "formula");
    const b = projects.addField("B", "formula");
    projects.setFormula(a, 'prop("B") + 1');
    projects.setFormula(b, 'prop("A") + 1');
    expect(cell(a)).toBeNull();
    // Sorting and filtering computed values.
    const f = projects.field(cost)!;
    expect(compareCells(f, 9, 10)).toBeLessThan(0);
    expect(matchesFilter(f, 200, { fieldId: cost, op: "gt", value: "150" })).toBe(true);
    expect(matchesFilter(projects.field(label)!, "3 tasks, big", { fieldId: label, op: "contains", value: "BIG" })).toBe(true);
  });
});

describe("people", () => {
  test("person cells, created by and last edited by", () => {
    const db = new Database(new Y.Doc());
    db.init("me", { rows: 0 });
    const owner = db.addField("Owner", "person");
    const by = db.addField("Created by", "createdBy");
    const editedBy = db.addField("Edited by", "editedBy");
    const id = db.addRow("ann");
    const row = new Row(new Y.Doc());
    const names: Record<string, string> = { ann: "Ann", bo: "Bo", cy: "Cy" };
    const ctx: CellContext = { database: () => undefined, personName: (u) => names[u] ?? "Someone" };
    const cell = (f: string) => db.cell(db.field(f)!, id, row, ctx);
    expect(cell(by)).toEqual(["ann"]);
    expect(cell(editedBy)).toEqual(["ann"]);
    row.set(owner, ["cy", "bo"], "bo");
    expect(cell(owner)).toEqual(["cy", "bo"]);
    expect(cell(editedBy)).toEqual(["bo"]);
    const f = db.field(owner)!;
    expect(cellText(f, ["cy", "bo"], ctx.personName)).toBe("Cy, Bo");
    expect(compareCells(f, ["bo"], ["ann"], ctx.personName)).toBeGreaterThan(0);
    expect(matchesFilter(f, ["cy", "bo"], { fieldId: owner, op: "contains", value: "bo" })).toBe(true);
    expect(matchesFilter(f, ["cy"], { fieldId: owner, op: "notContains", value: "bo" })).toBe(true);
    const fx = db.addField("Who", "formula");
    db.setFormula(fx, 'concat(prop("Owner"), " / ", prop("Created by"))');
    expect(cell(fx)).toBe("Cy, Bo / Ann");
  });
});

describe("checklists", () => {
  test("items, progress, sorting and filtering", () => {
    const db = new Database(new Y.Doc());
    db.init("me", { rows: 0 });
    const list = db.addField("Steps", "checklist");
    const f = db.field(list)!;
    const v = writeChecklist([
      { text: "Plan", done: true },
      { text: "Do: it", done: false },
    ]);
    expect(readChecklist(readCell(f, v))).toEqual([
      { text: "Plan", done: true },
      { text: "Do: it", done: false },
    ]);
    expect(cellText(f, v)).toBe("1/2");
    expect(checklistProgress(v)).toBe(0.5);
    expect(compareCells(f, v, writeChecklist([{ text: "a", done: true }]))).toBeLessThan(0);
    expect(matchesFilter(f, v, { fieldId: list, op: "checked" })).toBe(false);
    expect(matchesFilter(f, writeChecklist([{ text: "a", done: true }]), { fieldId: list, op: "checked" })).toBe(true);
    // Text from a text field becomes items to do.
    expect(readChecklist(readCell(f, "milk\neggs"))).toEqual([
      { text: "milk", done: false },
      { text: "eggs", done: false },
    ]);
  });
});

test("media cells hold pictures, and filter by having any", () => {
  const db = new Database(new Y.Doc());
  db.init("me", { rows: 2 });
  const media = db.addField("Photos", "media");
  const field = db.field(media)!;
  expect(readCell(field, ["a.png", 3, "", "b.png"])).toEqual(["a.png", "b.png"]);
  expect(readCell(field, "nope")).toEqual([]);
  expect(cellText(field, ["a.png"])).toBe("1 file");
  expect(cellText(field, ["a.png", "b.png"])).toBe("2 files");
  expect(filterOps("media")).toEqual(["isNotEmpty", "isEmpty"]);
  expect(matchesFilter(field, [], { fieldId: media, op: "isEmpty", value: "" })).toBe(true);
  expect(matchesFilter(field, ["a.png"], { fieldId: media, op: "isNotEmpty", value: "" })).toBe(true);
});
