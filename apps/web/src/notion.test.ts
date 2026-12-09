import { expect, test } from "bun:test";
import { notionName, planNotion, resolvePath, rewriteLinks } from "./notion";

const ID = "0123456789abcdef0123456789abcdef";
const ID2 = "fedcba9876543210fedcba9876543210";

test("names lose Notion's ids, paths resolve like links", () => {
  expect(notionName(`Export/Trip plan ${ID}.md`)).toBe("Trip plan");
  expect(notionName(`Tasks ${ID}_all.csv`)).toBe("Tasks");
  expect(resolvePath(`A ${ID}/B.md`, `../Other%20${ID2}.md`)).toBe(`Other ${ID2}.md`);
  expect(resolvePath(`A ${ID}.md`, `A%20${ID}/pic.png`)).toBe(`A ${ID}/pic.png`);
  expect(resolvePath("A.md", "https://example.com")).toBeNull();
});

test("pages nest by folder; databases take their row pages", () => {
  const top = `Export-1/Trip ${ID}`;
  const tasks = `${top}/Tasks ${ID2}`;
  const texts = new Map([
    [`${top}.md`, "# Trip\n\nPlans.\n"],
    [`${top}/Packing ${"1".repeat(32)}.md`, "# Packing\n\nSocks.\n"],
    [`${tasks}.csv`, "Name,Status\nBook\n"],
    [`${tasks}_all.csv`, "Name,Status\nBook,Done\nPack,Todo\n"],
    [`${tasks}/Book ${"2".repeat(32)}.md`, "# Book\n\nStatus: Done\nDue: May 1\n\nCall the hotel.\n"],
    [`${tasks}/Book ${"2".repeat(32)}/Hotels ${"3".repeat(32)}.md`, "# Hotels\n\nList.\n"],
    [`Loose ${"4".repeat(32)}.md`, "No title line.\n"],
  ]);
  const plan = planNotion(texts);
  const brief = plan.map((p) => [p.name, p.kind, p.parent && plan.find((q) => q.path === p.parent)?.name]);
  expect(brief).toEqual([
    ["Trip", "document", null],
    ["Packing", "document", "Trip"],
    ["Tasks", "database", "Trip"],
    ["Hotels", "document", "Tasks"],
    ["Loose", "document", null],
  ]);
  const db = plan.find((p) => p.kind === "database")!;
  expect(db.csv).toContain("Pack,Todo");
  expect([...db.rows!]).toEqual([["Book", "Call the hotel.\n"]]);
  expect(plan[0]!.markdown).toBe("Plans.\n");
});

test("links to imported pages become mentions; pictures in the export are kept", () => {
  const from = `Trip ${ID}.md`;
  const ids = new Map([
    [`Trip ${ID}/Packing ${ID2}.md`, "p-1"],
    [`Trip ${ID}/Tasks ${"5".repeat(32)}_all.csv`, "d-1"],
  ]);
  const pictures: string[] = [];
  const md = [
    `See [Packing](Trip%20${ID}/Packing%20${ID2}.md) and [tasks](Trip%20${ID}/Tasks%20${"5".repeat(32)}.csv).`,
    `[Web](https://notion.so) [Missing](Gone%20${ID}.md)`,
    `![Map](Trip%20${ID}/map.png) ![Map again](<Trip ${ID}/map.png>) ![Nope](nope.png)`,
  ].join("\n\n");
  const out = rewriteLinks(from, md, ids, (p) => p.endsWith("map.png"), pictures);
  expect(out).toBe(
    [
      "See [Packing](page:p-1) and [tasks](page:d-1).",
      `[Web](https://notion.so) [Missing](Gone%20${ID}.md)`,
      "![Map](notion-file:0) ![Map again](notion-file:0) ![Nope](nope.png)",
    ].join("\n\n"),
  );
  expect(pictures).toEqual([`Trip ${ID}/map.png`]);
});
