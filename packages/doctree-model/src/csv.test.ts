import { describe, expect, test } from "bun:test";
import * as Y from "yjs";
import { NEW_FIELD, csvDate, csvNumber, csvText, importCsv, inferFieldType, parseCsv, tableToCsv, toCsv, unguard } from "./csv";
import { Database, Row, type CellContext, type CellValue } from "./database";

describe("parseCsv", () => {
  test("reads quotes, doubled quotes, separators and line breaks inside quotes", () => {
    expect(parseCsv('a,b,c\r\n1,"x, y","say ""hi"""\n2,"two\nlines",\n')).toEqual([
      ["a", "b", "c"],
      ["1", "x, y", 'say "hi"'],
      ["2", "two\nlines", ""],
    ]);
  });

  test("takes a byte order mark off, and drops blank lines", () => {
    expect(parseCsv("﻿Name\n\nAda\n\n")).toEqual([["Name"], ["Ada"]]);
  });

  test("reads semicolons and tabs when the first line uses them", () => {
    expect(parseCsv("a;b\n1,5;2")).toEqual([
      ["a", "b"],
      ["1,5", "2"],
    ]);
    expect(parseCsv("a\tb\n1\t2")).toEqual([
      ["a", "b"],
      ["1", "2"],
    ]);
  });

  test("a last line without a line end, and an empty last cell", () => {
    expect(parseCsv("a,b\n1,")).toEqual([
      ["a", "b"],
      ["1", ""],
    ]);
    expect(parseCsv('a\n""\nb')).toEqual([["a"], ["b"]]); // a line with one empty cell is blank
  });
});

describe("toCsv", () => {
  test("quotes what needs it and round-trips through parseCsv", () => {
    const rows = [
      ["Name", "Notes"],
      ["Ada", 'said "hi", then left'],
      ["Bob", "line one\nline two"],
      [" padded ", ""],
    ];
    const text = toCsv(rows);
    expect(text).toBe('Name,Notes\r\nAda,"said ""hi"", then left"\r\nBob,"line one\nline two"\r\n" padded ",\r\n');
    expect(parseCsv(text)).toEqual(rows);
  });

  test("text a spreadsheet would run as a formula gets a quote mark; numbers do not", () => {
    const text = toCsv([["=1+2", "-5", "+1 555 0100", "@SUM(A1)", "-3.5e2"]]);
    expect(text).toBe("'=1+2,-5,'+1 555 0100,'@SUM(A1),-3.5e2\r\n");
    expect(parseCsv(text)[0]!.map(unguard)).toEqual(["=1+2", "-5", "+1 555 0100", "@SUM(A1)", "-3.5e2"]);
    expect(unguard("'tis")).toBe("'tis");
  });
});

describe("reading values", () => {
  test("numbers as people write them", () => {
    expect(csvNumber("1,234.5")).toBe(1234.5);
    expect(csvNumber("$ 12")).toBe(12);
    expect(csvNumber("-€3")).toBe(-3);
    expect(csvNumber("1e3")).toBe(1000);
    expect(csvNumber("12 apples")).toBeNull();
    expect(csvNumber("")).toBeNull();
  });

  test("dates: ISO, slashes, and words; never a guess at 01/02/2026", () => {
    expect(csvDate("2026-12-09")).toBe("2026-12-09");
    expect(csvDate("2026-12-09T10:30:00Z")).toBe("2026-12-09");
    expect(csvDate("2026/1/5")).toBe("2026-01-05");
    expect(csvDate("Dec 9, 2026")).toBe("2026-12-09");
    expect(csvDate("December 9, 2026 10:00 AM")).toBe("2026-12-09");
    expect(csvDate("01/02/2026")).toBeNull();
    expect(csvDate("2026-13-01")).toBeNull();
    expect(csvDate("hello")).toBeNull();
  });

  test("field types from a column's values", () => {
    expect(inferFieldType(["", ""])).toBe("text");
    expect(inferFieldType(["Yes", "no", ""])).toBe("checkbox");
    expect(inferFieldType(["1", "2.5", "1,000"])).toBe("number");
    expect(inferFieldType(["0", "1", "1"])).toBe("number");
    expect(inferFieldType(["2026-01-01", "Dec 9, 2026"])).toBe("date");
    expect(inferFieldType(["https://a.example", "http://b.example/x"])).toBe("url");
    expect(inferFieldType(["Done", "Todo", "Done", "todo"])).toBe("select");
    expect(inferFieldType(["a, b", "b", "a", "c, a", "b, c"])).toBe("multiSelect");
    expect(inferFieldType(["Ada", "Bob", "Cy"])).toBe("text");
    expect(inferFieldType(["Smith, John", "Doe, Jane"])).toBe("text");
  });
});

describe("importCsv", () => {
  test("an empty database gets a view, a title from the first column, and typed fields", () => {
    const db = new Database(new Y.Doc());
    const table = parseCsv(
      "Task,Status,Points,Due,Done,Tags,Link\n" +
        "Write,Todo,3,2026-12-10,no,\"ui, docs\",https://a.example\n" +
        "Test,Done,5,2026-12-11,yes,docs,\n" +
        "Ship,Done,,,yes,ui,\n" +
        "Plan,Todo,1,,no,,\n",
    );
    const result = importCsv(db, table);
    const view = db.viewIds()[0]!;
    const fields = db.visibleFields(view);
    expect(fields.map((f) => [f.name, f.type])).toEqual([
      ["Task", "text"],
      ["Status", "select"],
      ["Points", "number"],
      ["Due", "date"],
      ["Done", "checkbox"],
      ["Tags", "multiSelect"],
      ["Link", "url"],
    ]);
    expect(fields[0]!.primary).toBe(true);
    expect(result.created).toHaveLength(6);
    expect(result.rows).toHaveLength(4);
    const [status, points, due, done, tags] = fields.slice(1).map((f) => db.field(f.id)!);
    expect(status!.options.map((o) => o.name)).toEqual(["Todo", "Done"]);
    expect(tags!.options.map((o) => o.name)).toEqual(["ui", "docs"]);
    const first = result.rows[0]!;
    expect(first[fields[0]!.id]).toBe("Write");
    expect(first[status!.id]).toBe(status!.options[0]!.id);
    expect(first[points!.id]).toBe(3);
    expect(first[due!.id]).toBe("2026-12-10");
    expect(done!.id in first).toBe(false); // "no" is left out, like an unticked box
    expect(first[tags!.id]).toEqual(tags!.options.map((o) => o.id));
    expect(result.rows[2]![done!.id]).toBe(true);
  });

  test("into an existing database: columns by field name, new ones added, computed ones skipped", () => {
    const db = new Database(new Y.Doc());
    db.init("me", { rows: 0 });
    const status = db.fieldByName("Status")!;
    db.addField("Created", "createdTime");
    const result = importCsv(db, [
      ["name", "Status", "Created", "", "Owner"],
      ["Ada", "In progress", "2020-01-01", "x", "ada@example.com"],
      ["Bob", "Blocked", "", "", "Nobody"],
    ], { person: (t) => (t === "ada@example.com" ? "u-ada" : undefined) });
    expect(result.skipped).toEqual(["Created"]);
    const owner = db.fieldByName("Owner")!;
    expect(result.created).toEqual([owner.id]);
    // "Owner" is plain text: it became a new field, typed from its values.
    expect(owner.type).toBe("text");
    const name = db.primaryField()!;
    expect(result.rows.map((r) => r[name.id])).toEqual(["Ada", "Bob"]);
    // An existing choice is reused; a new one is added.
    const opts = db.field(status.id)!.options;
    expect(opts.map((o) => o.name)).toEqual(["Not started", "In progress", "Done", "Blocked"]);
    expect(result.rows[0]![status.id]).toBe(opts[1]!.id);
    expect(result.rows[1]![status.id]).toBe(opts[3]!.id);
  });

  test("people and linked rows are found by the lookups; unknown names are left out", () => {
    const db = new Database(new Y.Doc());
    db.init("me", { rows: 0 });
    const who = db.addField("Who", "person");
    const rel = db.addField("Project", "relation");
    db.setRelation(rel, "projects");
    const result = importCsv(
      db,
      [
        ["Name", "Who", "Project"],
        ["A", "Ada, Nobody", "Apollo, Gemini, Mercury"],
      ],
      {
        person: (t) => ({ Ada: "u-ada" })[t],
        row: (db, title) => (db === "projects" ? ({ Apollo: "r1", Gemini: "r2" } as Record<string, string>)[title] : undefined),
      },
    );
    expect(result.rows[0]![who]).toEqual(["u-ada"]);
    expect(result.rows[0]![rel]).toEqual(["r1", "r2"]);
  });

  test("text in a number column is kept as written; empty lines are dropped", () => {
    const db = new Database(new Y.Doc());
    db.init("me", { rows: 0 });
    const n = db.addField("N", "number");
    const result = importCsv(db, [["Name", "N"], ["a", "about 3"], ["", ""], ["b", "4"]]);
    expect(result.rows.map((r) => r[n])).toEqual(["about 3", 4]);
  });

  test("a chosen mapping: a column onto a field of another name, a new field, one left out", () => {
    const db = new Database(new Y.Doc());
    db.init("me", { rows: 0 });
    const name = db.primaryField()!;
    const status = db.fieldByName("Status")!;
    const result = importCsv(
      db,
      [
        ["Title", "State", "Status", "Due"],
        ["a", "Done", "ignored", "09/12/2026"],
      ],
      { date: (t) => (t === "09/12/2026" ? "2026-12-09" : null) },
      { columns: [name.id, status.id, null, NEW_FIELD] },
    );
    const due = db.fieldByName("Due")!;
    expect(due.type).toBe("text"); // one value cannot tell; the reader is only used for date fields
    expect(result.created).toEqual([due.id]);
    expect(result.rows[0]![name.id]).toBe("a");
    expect(result.rows[0]![status.id]).toBe(status.options[2]!.id);
    expect(Object.keys(result.rows[0]!)).toHaveLength(3);

    const dated = new Database(new Y.Doc());
    dated.init("me", { rows: 0 });
    const day = dated.addField("Day", "date");
    const r = importCsv(dated, [["Name", "Day"], ["x", "09/12/2026"], ["y", "Jan 2, 2026"], ["z", "soon"]], { date: (t) => (t === "09/12/2026" ? "2026-12-09" : null) });
    // The reader first, then csvDate; text neither reads is kept as written.
    expect(r.rows.map((row) => row[day])).toEqual(["2026-12-09", "2026-01-02", "soon"]);
  });

  test("the same column name twice makes a second field", () => {
    const db = new Database(new Y.Doc());
    const result = importCsv(db, [["Name", "Note", "Note"], ["a", "x", "y"]]);
    const notes = db.visibleFields(db.viewIds()[0]!).filter((f) => f.name === "Note");
    expect(notes).toHaveLength(2);
    expect(result.rows[0]![notes[0]!.id]).toBe("x");
    expect(result.rows[0]![notes[1]!.id]).toBe("y");
  });
});

describe("export and back", () => {
  test("a database written as CSV and imported into a new one keeps its values", () => {
    const db = new Database(new Y.Doc());
    db.init("me", { rows: 0 });
    const view = db.viewIds()[0]!;
    const status = db.fieldByName("Status")!;
    const n = db.addField("Amount", "number");
    const tags = db.addField("Tags", "multiSelect");
    const red = db.addOption(tags, "red");
    const blue = db.addOption(tags, "blue");
    const list = db.addField("Steps", "checklist");
    const ok = db.addField("OK", "checkbox");
    const note = db.addField("Note", "text");
    const rows: Array<{ id: string; row: Row }> = [];
    const ids = ["r1", "r2", "r3"];
    db.addRows("me", ids);
    for (const id of ids) rows.push({ id, row: new Row(new Y.Doc()) });
    const primary = db.primaryField()!;
    rows[0]!.row.setMany({ [primary.id]: "=cmd", [status.id]: status.options[2]!.id, [n]: -1.25, [tags]: [red, blue], [list]: ["x:one", "o:two"], [ok]: true, [note]: 'a "b", c\nd' });
    rows[1]!.row.setMany({ [primary.id]: "Second", [n]: 1e6 });
    rows[2]!.row.setMany({ [primary.id]: "Third", [status.id]: status.options[2]!.id, [tags]: [blue] });

    const fields = db.visibleFields(view);
    const byId = new Map(rows.map((r) => [r.id, r.row]));
    const table = db.rowOrder(view).map((id) => ({
      cells: Object.fromEntries(fields.map((f) => [f.id, db.cell(f, id, byId.get(id))])) as Record<string, CellValue>,
    }));
    const csv = tableToCsv(fields, table);

    const copy = new Database(new Y.Doc());
    const result = importCsv(copy, parseCsv(csv));
    const cf = copy.visibleFields(copy.viewIds()[0]!);
    expect(cf.map((f) => f.name)).toEqual(fields.map((f) => f.name));
    const read = (row: Record<string, CellValue>) =>
      Object.fromEntries(cf.map((f) => [f.name, csvText(copy.field(f.id)!, row[f.id] ?? null)]));
    expect(read(result.rows[0]!)).toEqual({
      Name: "=cmd",
      Status: "Done",
      Amount: "-1.25",
      Tags: "red, blue",
      Steps: "[x] one\n[ ] two",
      OK: "Yes",
      Note: 'a "b", c\nd',
    });
    expect(read(result.rows[1]!).Amount).toBe("1000000");
  });

  test("linked rows are written by their titles", () => {
    const projects = new Database(new Y.Doc());
    projects.init("me", { rows: 0 });
    projects.addRows("me", ["p1"]);
    const p1 = new Row(new Y.Doc());
    p1.set(projects.primaryField()!.id, "Apollo");
    const ctx: CellContext = { database: (id) => (id === "projects" ? { db: projects, row: (r) => (r === "p1" ? p1 : undefined) } : undefined) };
    const db = new Database(new Y.Doc());
    db.init("me", { rows: 0 });
    const rel = db.addField("Project", "relation");
    db.setRelation(rel, "projects");
    expect(csvText(db.field(rel)!, ["p1", "gone"], ctx)).toBe("Apollo, Untitled");
    expect(csvText(db.field(rel)!, ["p1"])).toBe("p1");
  });
});

describe("Database.addRows", () => {
  test("adds rows with the given ids at the end of every view, in one change", () => {
    const db = new Database(new Y.Doc());
    db.init("me", { rows: 1 });
    const second = db.addView("Board", "board");
    let changes = 0;
    db.doc.on("update", () => changes++);
    db.addRows("me", ["a", "b"]);
    expect(changes).toBe(1);
    for (const v of db.viewIds()) expect(db.rowOrder(v).slice(-2)).toEqual(["a", "b"]);
    expect(db.rowOrder(second)).toHaveLength(3);
    expect(db.rowCreated("a").by).toBe("me");
  });
});
