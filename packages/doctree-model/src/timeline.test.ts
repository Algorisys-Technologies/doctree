import { describe, expect, test } from "bun:test";
import * as Y from "yjs";
import { Database } from "./database";
import { dayDate, dayNumber, moveBar, timelineBars } from "./timeline";

describe("timeline", () => {
  test("days count across months, years and daylight saving", () => {
    expect(dayNumber("1970-01-02")).toBe(1);
    expect(dayNumber("2026-03-30")! - dayNumber("2026-03-28")!).toBe(2); // EU clocks change on the 29th
    expect(dayNumber("2026-12-31T22:00")).toBe(dayNumber("2026-12-31"));
    expect(dayDate(dayNumber("2024-02-29")!)).toBe("2024-02-29");
    expect(dayNumber("soon")).toBeNull();
    expect(dayNumber(null)).toBeNull();
  });

  test("bars span start to end; no end is one day; a reversed span is turned round", () => {
    const rows = [
      { id: "a", cells: { s: "2026-01-05", e: "2026-01-09" } },
      { id: "b", cells: { s: "2026-01-05" } },
      { id: "c", cells: { s: "2026-01-09", e: "2026-01-05" } },
      { id: "d", cells: { e: "2026-01-05" } }, // no start: not on the timeline
    ];
    const d = dayNumber("2026-01-05")!;
    expect(timelineBars(rows, "s", "e")).toEqual([
      { id: "a", start: d, end: d + 4 },
      { id: "b", start: d, end: d },
      { id: "c", start: d, end: d + 4 },
    ]);
    expect(timelineBars(rows, "s").map((b) => b.end - b.start)).toEqual([0, 0, 0]);
  });

  test("moving a bar shifts both dates; dragging an end stops at the other", () => {
    const bar = { id: "a", start: dayNumber("2026-01-05")!, end: dayNumber("2026-01-09")! };
    expect(moveBar(bar, 3, "both")).toEqual({ start: "2026-01-08", end: "2026-01-12" });
    expect(moveBar(bar, -2, "end")).toEqual({ start: "2026-01-05", end: "2026-01-07" });
    expect(moveBar(bar, -9, "end")).toEqual({ start: "2026-01-05", end: "2026-01-05" });
    expect(moveBar(bar, 9, "start")).toEqual({ start: "2026-01-09", end: "2026-01-09" });
  });

  test("a timeline view starts with the first two date fields; a gallery with the first media field", () => {
    const db = new Database(new Y.Doc());
    db.init("me", { rows: 0 });
    const start = db.addField("Start", "date");
    const end = db.addField("End", "date");
    const pics = db.addField("Pictures", "media");
    const tl = db.addView("Timeline", "timeline");
    expect(db.view(tl)).toMatchObject({ layout: "timeline", dateField: start, endField: end });
    const gal = db.addView("Gallery", "gallery");
    expect(db.view(gal)).toMatchObject({ layout: "gallery", coverField: pics });
    db.setEndField(tl, null);
    expect(db.view(tl)?.endField).toBeUndefined();
    db.setEndField(tl, end);
    db.deleteField(end);
    db.deleteField(pics);
    expect(db.view(tl)?.endField).toBeUndefined();
    expect(db.view(gal)?.coverField).toBeUndefined();
    expect(db.view(db.addView("List", "list"))?.layout).toBe("list");
  });
});
